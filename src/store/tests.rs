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

#[test]
fn cache_scan_covers_live_notes_beyond_the_browse_cap_without_creating_a_profile() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("mirror");
    scan_cache_at(&root, &mut |_, _, _, _| {
        panic!("missing cache yielded a note")
    })
    .unwrap();
    assert!(!root.exists());
    let mirror = Mirror::open(&root, Client::new()).unwrap();
    scan_cache_at(&root, &mut |_, _, _, _| {
        panic!("unbound cache yielded a note")
    })
    .unwrap();
    mirror
        .db()
        .unwrap()
        .execute("UPDATE profile SET realm='fixture_realm'", [])
        .unwrap();
    let mut events: Vec<_> = (1..=215)
        .map(|i| note(&i.to_string(), &format!("a{i:03}"), "plain", "live"))
        .collect();
    events.push(note("216", "z-note", "Unique final cache body", "live"));
    events.push(note("217", "a001", "Archived as a tombstone", "trash"));
    mirror
        .commit_page(
            &mirror.status().unwrap(),
            &page(events, "217", "217", false),
        )
        .unwrap();
    let (display, more) = mirror.browse("").unwrap();
    assert!(more && !display.iter().any(|entry| entry.id == "z-note"));
    let mut count = 0;
    let mut found = None;
    scan_cache_at(&root, &mut |scope, id, _, body| {
        assert_eq!(scope.1, "fixture_realm");
        assert_ne!(id, "a001");
        if id == "z-note" {
            assert_eq!(body, "Unique final cache body");
            found = Some(scope.clone());
        }
        count += 1;
    })
    .unwrap();
    let scope = found.expect("215th cached result");
    assert_eq!(count, 215);
    assert!(
        mirror
            .scoped_note("z-note", Some(&scope))
            .unwrap()
            .is_some()
    );
    assert!(mirror.scoped_note("a001", Some(&scope)).unwrap().is_none());
    mirror
        .db()
        .unwrap()
        .execute("UPDATE profile SET realm='other_realm'", [])
        .unwrap();
    assert!(mirror.scoped_note("z-note", Some(&scope)).is_err());
    mirror
        .db()
        .unwrap()
        .execute_batch("PRAGMA user_version=2;")
        .unwrap();
    assert!(
        scan_cache_at(&root, &mut |_, _, _, _| panic!(
            "unsupported version yielded a result"
        ))
        .is_err()
    );
}
