use super::*;
use serde_json::{Value, json};

pub(super) fn note(revision: &str, id: &str, text: &str, state: &str) -> Value {
    json!({"revision": revision, "resourceType": "note", "resource": {
        "revision": revision, "id": id, "state": state, "kind": "text", "title": "Synthetic note",
        "text": text, "items": [], "markdownEnabled": true, "attachments": [{"deleted": true}], "notebookId": "folder"
    }})
}

pub(super) fn page(events: Vec<Value>, cursor: &str, until: &str, more: bool) -> Page {
    serde_json::from_value(
        json!({"events": events, "cursor": cursor, "until": until, "hasMore": more}),
    )
    .unwrap()
}

#[test]
fn interrupted_pages_and_search_reopen_atomically() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("mirror");
    let mirror = Mirror::open(&root, Client::new()).unwrap();
    assert!(Mirror::open(&root, Client::new()).is_err());
    mirror.db().unwrap().execute("UPDATE profile SET realm='realm', origin='https://example.invalid', generation='token'", []).unwrap();
    let source = "\u{feff}Ålesund\r\nSketch\r\n  ";
    mirror
        .commit_page(
            &mirror.status().unwrap(),
            &page(vec![note("2", "first", source, "live")], "2", "9", true),
        )
        .unwrap();
    drop(mirror);

    let mirror = Mirror::open(&root, Client::new()).unwrap();
    let before = mirror.status().unwrap();
    assert_eq!(
        (before.cursor, before.until, before.complete),
        (2, Some(9), false)
    );
    assert_eq!(mirror.browse("Åles ske").unwrap().0[0].id, "first");
    assert_eq!(mirror.note("first").unwrap().unwrap().text, source);
    assert!(
        mirror
            .commit_page(
                &before,
                &page(
                    vec![note("3", "later", "uncommitted", "live")],
                    "10",
                    "10",
                    false
                )
            )
            .is_err()
    );
    let mut invalid = note("8", "bad", "bad", "live");
    invalid["resource"]["revision"] = json!("08");
    assert!(
        mirror
            .commit_page(
                &before,
                &page(
                    vec![note("3", "later", "uncommitted", "live"), invalid],
                    "9",
                    "9",
                    false
                )
            )
            .is_err()
    );
    assert!(mirror.browse("uncommitted").unwrap().0.is_empty());
    assert_eq!(mirror.status().unwrap().cursor, 2);

    let tombstone = json!({"resourceType":"notebook", "revision":"7", "resource": {"revision":"7", "id":"folder", "name":"Synthetic", "deleted":true}});
    mirror
        .commit_page(
            &before,
            &page(
                vec![
                    note("3", "later", "incoming", "live"),
                    tombstone,
                    note("8", "first", source, "trash"),
                ],
                "9",
                "9",
                false,
            ),
        )
        .unwrap();
    let end = mirror.status().unwrap();
    assert_eq!((end.cursor, end.until, end.complete), (9, None, true));
    assert_eq!(mirror.browse("incoming").unwrap().0[0].id, "later");
    assert!(mirror.browse("Sketch").unwrap().0.is_empty());
    assert!(mirror.note("first").unwrap().is_none());
    let db = mirror.db().unwrap();
    let retained: String = db
        .query_row(
            "SELECT raw FROM snapshots WHERE type='note' AND id='first'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let retained: Value = serde_json::from_str(&retained).unwrap();
    assert_eq!(retained["attachments"][0]["deleted"], true);
    assert_eq!(retained["notebookId"], "folder");
    assert_eq!(retained["text"], source);
    let orgs: i64 = db
        .query_row(
            "SELECT count(*) FROM snapshots WHERE type='notebook'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(orgs, 1);
}
