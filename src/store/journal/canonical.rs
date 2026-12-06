use super::*;
use crate::store::fixture_tests::{fixture_rpc, fresh_root, test_client};
use serde_json::{Value, json};
use std::os::unix::fs::FileTypeExt;

#[test]
#[ignore = "requires a newly authorized canonical fixture and private keyring; use tests/canonical-journal.sh"]
fn canonical_fixture_journal() -> Result<()> {
    let fixture = fresh_root("NODUS_F_FIXTURE_DIR");
    let root = fresh_root("NODUS_F_LOCAL_DIR");
    let profile_path = root.join("profile");
    let socket = fixture.join("control.sock");
    checked(!profile_path.exists() && std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some())?;
    checked(
        private_file_metadata(&fs::metadata(&fixture)?)
            && private_file_metadata(&fs::metadata(&root)?)
            && fs::symlink_metadata(&socket)?.file_type().is_socket(),
    )?;
    let manifest: Value = decode(&fs::read_to_string(fixture.join("runtime.json"))?)?;
    let fixture_id = std::env::var("NODUS_JOURNAL_FIXTURE_ID").map_err(|_| invalid())?;
    checked(
        api::id(&fixture_id)
            && manifest["fixtureId"] == fixture_id
            && manifest["schema"] == "nodus.android-fixture/v1"
            && manifest["caFile"] == "ca.pem"
            && manifest["control"] == "control.sock",
    )?;
    let origin = manifest["origin"].as_str().ok_or_else(invalid)?;
    let url = url::Url::parse(origin).map_err(|_| invalid())?;
    checked(
        url.host_str() == Some("127.0.0.1")
            && url.port().is_some()
            && api::origin(origin)? == origin,
    )?;
    let open = || Mirror::open(&profile_path, test_client(&fixture));
    let call = |id: &str, command: &str, fields: Value| {
        let mut request = json!({"id": id, "command": command});
        request
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        fixture_rpc(&socket, request)
    };
    let seed = call("journal_seed", "seed", json!({"scenario":"inline-assets"}));
    let note_id = seed["noteId"]
        .as_str()
        .filter(|id| api::id(id))
        .ok_or_else(invalid)?;
    let path = format!("/api/v2/notes/{note_id}");
    let verify = |id| call(id, "verify_note", json!({"noteId": note_id}))["note"].clone();
    let initial = verify("journal_initial");
    assert!(
        initial["revision"] == seed["revision"] && initial["text"] == seed["source"],
        "the seed note must be unchanged in this fresh dedicated run"
    );
    let base = serde_json::from_value::<api::Revision>(initial["revision"].clone())
        .map_err(|_| invalid())?
        .0;
    let mut pairing = call(
        "journal_pair",
        "issue_pairing",
        json!({"label":"Desktop synthetic journal acceptance"}),
    );
    let Value::String(code) = pairing["code"].take() else {
        return Err(invalid());
    };
    let mirror = open()?;
    assert!(matches!(
        mirror.refresh(
            Some((origin.into(), Zeroizing::new(code))),
            &AtomicBool::new(false)
        )?,
        SyncResult::Complete
    ));
    let profile = mirror.profile()?;
    let device = profile.device;
    let keyring = || Keyring::read(&profile.reference)?.ok_or_else(invalid);
    let observations = |id| {
        call(
            id,
            "observations",
            json!({"path":path,"method":"PATCH","deviceId":device}),
        )
    };
    let protected = keyring()?;
    let journal = Journal::open(&mirror)?;
    let first_title = "Synthetic journal acceptance — first";
    let second_title = "Synthetic journal acceptance — typed later";
    let body = "\u{feff}Ålesund\r\nSketch\rTail\t  ";
    assert_eq!(
        journal.edit(
            note_id,
            EditBase::Snapshot(base),
            Source {
                title: first_title.into(),
                text: body.into()
            }
        )?,
        1
    );
    mirror
        .client
        .lock()
        .map_err(|_| invalid())?
        .hide_next_patch_success();
    assert_eq!(journal.step(note_id, &protected)?, Step::Uncertain);
    let frozen = pending(&*mirror.db()?, note_id)?.ok_or_else(invalid)?;
    assert!(frozen.status.is_none() && frozen.receipt.is_none());
    let committed = verify("journal_committed_without_receipt");
    assert!(
        committed["title"] == first_title && committed["text"] == body,
        "independent CLI did not see exact first-generation title/body"
    );
    let revision = serde_json::from_value::<api::Revision>(committed["revision"].clone())
        .map_err(|_| invalid())?
        .0;
    assert!(revision > base);
    assert_eq!(
        journal.edit(
            note_id,
            EditBase::Draft(1),
            Source {
                title: second_title.into(),
                text: body.into()
            }
        )?,
        2
    );
    drop(protected);
    drop(mirror);

    let mirror = open()?;
    let journal = Journal::open(&mirror)?;
    let protected = keyring()?;
    let reopened = pending(&*mirror.db()?, note_id)?.ok_or_else(invalid)?;
    assert!(reopened.request_id == frozen.request_id && reopened.body == frozen.body);
    assert_eq!(
        journal.step(note_id, &protected)?,
        Step::Confirmed {
            generation: 1,
            revision
        }
    );
    assert!(
        verify("journal_replayed") == committed,
        "replay changed the CLI snapshot or its revision"
    );
    let later = draft(&*mirror.db()?, note_id)?.ok_or_else(invalid)?;
    assert_eq!(
        (
            later.generation,
            later.confirmed_generation,
            later.base_revision
        ),
        (2, Some(1), revision)
    );
    assert!(later.value.title == second_title && later.value.text == body);
    let Step::Confirmed {
        generation: 2,
        revision: followup,
    } = journal.step(note_id, &protected)?
    else {
        panic!("the newer generation was not confirmed separately");
    };
    let next = verify("journal_followup");
    assert!(
        next["title"] == second_title
            && next["text"] == body
            && next["revision"] == followup.to_string()
    );
    let seen = observations("journal_replay_observations");
    let requests = seen["requests"].as_array().ok_or_else(invalid)?;
    assert_eq!(requests.len(), 3);
    for request in requests {
        assert!(
            request["status"] == 200
                && request["method"] == "PATCH"
                && request["path"] == path
                && request["deviceId"] == device
                && request["responseDropped"] == false
        );
        let digest = request["bodySha256"].as_str().ok_or_else(invalid)?;
        assert!(digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    assert!(
        requests[0]["requestId"] == frozen.request_id && requests[0] == requests[1],
        "canonical server did not observe identical replay attempts"
    );
    assert!(
        requests[2]["requestId"] != requests[0]["requestId"]
            && requests[2]["bodySha256"] != requests[0]["bodySha256"]
    );
    eprintln!(
        "Canonical journal: first save revision {base} → {revision}; two observed PATCHes with identical identity/digest; CLI revision unchanged on replay; generation 2 confirmed separately at {followup}."
    );

    // Use the independent fixture CLI to advance the aggregate revision without
    // changing its text. The desktop must keep its reviewed expectedRevision.
    assert_eq!(
        journal.edit(
            note_id,
            EditBase::Draft(2),
            Source {
                title: second_title.into(),
                text: "Synthetic conflict proposal\r\n".into()
            }
        )?,
        3
    );
    let blob_id = seed["assets"][0]["blobId"]
        .as_str()
        .filter(|id| api::id(id))
        .ok_or_else(invalid)?;
    let changed = call(
        "journal_concurrent_cli",
        "attach_ref",
        json!({"noteId":note_id,"blobId":blob_id,
        "kind":"image","fileName":"journal-concurrent.png","description":"Synthetic concurrent revision"}),
    );
    let current = verify("journal_cli_after_concurrent");
    assert!(current["revision"] == changed["revision"] && current["revision"] != next["revision"]);
    assert_eq!(journal.step(note_id, &protected)?, Step::Review);
    let conflict = pending(&*mirror.db()?, note_id)?.ok_or_else(invalid)?;
    assert_eq!(
        (conflict.generation, conflict.base_revision, conflict.status),
        (3, followup, Some(409))
    );
    let evidence: Value = decode(conflict.evidence.as_deref().ok_or_else(invalid)?)?;
    let observed_current: Value = decode(conflict.current.as_deref().ok_or_else(invalid)?)?;
    assert!(
        evidence["reason"] == "revision_conflict"
            && evidence["operation"]["input"]["expectedRevision"] == followup.to_string()
            && evidence["snapshot"] == current
            && observed_current == current
    );
    assert!(
        verify("journal_cli_after_conflict") == current,
        "stale write changed the note"
    );
    let seen = observations("journal_conflict_observation");
    let requests = seen["requests"].as_array().ok_or_else(invalid)?;
    assert!(
        requests.len() == 4
            && requests[3]["status"] == 409
            && requests[3]["requestId"] == conflict.request_id
    );
    eprintln!(
        "Canonical journal: independent CLI advanced the note; stale expectedRevision {followup} returned a durable 409, and retained evidence/current matched the CLI snapshot without changing the note."
    );
    Ok(())
}
