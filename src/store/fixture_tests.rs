use super::*;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    time::Duration,
};
use ureq::tls::{Certificate, RootCerts};

pub(super) fn test_client(directory: &Path) -> Client {
    let pem = fs::read(directory.join("ca.pem")).expect("read test CA");
    let cert = Certificate::from_pem(&pem).expect("parse test CA");
    Client::with_roots(RootCerts::new_with_certs(&[cert]))
}

pub(super) fn fresh_root(var: &str) -> PathBuf {
    let root = PathBuf::from(std::env::var_os(var).expect("explicit synthetic run directory"));
    assert!(root.is_absolute() && root.is_dir());
    root
}

fn assert_item_locked(mirror: &Mirror) {
    use secret_service::{EncryptionType, blocking::SecretService};
    let session = SecretService::connect(EncryptionType::Dh).expect("private session service");
    let collection = session.get_default_collection().expect("test keyring");
    collection.lock().expect("lock disposable keyring");
    let Err(error) = mirror.refresh(None, &AtomicBool::new(false)) else {
        panic!("locked keyring permitted refresh");
    };
    assert!(error.to_string().contains("Unlock your default keyring"));
}

#[test]
#[ignore = "run via tests/isolated-mirror.sh with a private keyring bus and loopback TLS peer"]
fn isolated_https_and_keyring() {
    let root = fresh_root("NODUS_F_LOCAL_DIR");
    let profile = root.join("profile");
    assert!(!profile.exists());
    assert!(std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some());
    let origin = fs::read_to_string(root.join("origin")).expect("test origin");
    assert!(origin.starts_with("https://127.0.0.1:"));
    let pause = AtomicBool::new(false);
    {
        let mirror = Mirror::open(&profile, test_client(&root)).unwrap();
        let Err(error) =
            mirror.refresh(Some((origin, Zeroizing::new("ABCDE-FGHJK".into()))), &pause)
        else {
            panic!("lost reply should leave unknown redemption");
        };
        assert!(error.to_string().contains("outcome not confirmed"));
        let data = mirror.profile().unwrap();
        let Some(Secret::Pending { request, .. }) = Keyring::read(&data.reference).unwrap() else {
            panic!("exact replay material was not protected");
        };
        let disk = fs::read(profile.join("mirror.sqlite3")).unwrap();
        for secret in [
            &request.code,
            &request.request_id,
            &request.credential_secret,
        ] {
            assert!(
                !disk
                    .windows(secret.len())
                    .any(|bytes| bytes == secret.as_bytes())
            );
        }
    }
    {
        let mirror = Mirror::open(&profile, test_client(&root)).unwrap();
        assert!(matches!(
            mirror
                .run(None, &pause, |status| {
                    assert_eq!((status.cursor, status.until), (2, Some(9)));
                    pause.store(true, Ordering::Relaxed);
                })
                .unwrap(),
            SyncResult::Paused
        ));
        assert_eq!(mirror.browse("Åles").unwrap().0.len(), 1);
    }
    let mirror = Mirror::open(&profile, test_client(&root)).unwrap();
    pause.store(false, Ordering::Relaxed);
    assert!(matches!(
        mirror.refresh(None, &pause).unwrap(),
        SyncResult::Complete
    ));
    assert_eq!(
        (
            mirror.status().unwrap().cursor,
            mirror.status().unwrap().until
        ),
        (9, None)
    );
    let data = mirror.profile().unwrap();
    let Some(Secret::Paired { token, .. }) = Keyring::read(&data.reference).unwrap() else {
        panic!("credential was not stored in Secret Service");
    };
    let disk = fs::read(profile.join("mirror.sqlite3")).unwrap();
    assert!(
        !disk
            .windows(token.credential.len())
            .any(|bytes| bytes == token.credential.as_bytes())
    );
    let Err(error) = mirror.refresh(None, &pause) else {
        panic!("replacement realm was accepted");
    };
    assert!(error.to_string().contains("realm changed"));
    assert_eq!(mirror.status().unwrap().cursor, 9);
    assert_item_locked(&mirror);
}

#[test]
#[ignore = "run after shutting down the synthetic HTTPS process"]
fn isolated_offline_reopen() {
    let root = fresh_root("NODUS_F_LOCAL_DIR");
    let mirror = Mirror::open(&root.join("profile"), Client::new()).unwrap();
    assert!(mirror.status().unwrap().complete);
    assert_eq!(mirror.browse("offline look").unwrap().0[0].id, "second");
    let note = mirror.note("first").unwrap().unwrap();
    assert!(note.text == "\u{feff}Ålesund\r\nSynthetic source\rTail  ");
}

pub(super) fn fixture_rpc(socket: &Path, command: Value) -> Value {
    let mut conn = UnixStream::connect(socket).expect("coordinator's fixture socket");
    conn.set_read_timeout(Some(Duration::from_secs(95)))
        .unwrap();
    serde_json::to_writer(&mut conn, &command).expect("write fixture command");
    conn.write_all(b"\n").expect("end fixture command");
    let mut reply = String::new();
    BufReader::new(conn)
        .read_line(&mut reply)
        .expect("read fixture reply");
    let mut value: Value = serde_json::from_str(&reply).expect("decode fixture reply");
    assert!(
        value["ok"] == true && value["id"] == command["id"],
        "fixture command failed; check the owner’s run status"
    );
    value["data"].take()
}

#[test]
#[ignore = "requires a fresh server-owner-coordinated fixture and private keyring session"]
fn canonical_fixture_read() {
    let fixture = fresh_root("NODUS_F_FIXTURE_DIR");
    let root = fresh_root("NODUS_F_LOCAL_DIR");
    let profile = root.join("profile");
    assert!(!profile.exists() && std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some());
    let manifest: Value = serde_json::from_slice(&fs::read(fixture.join("runtime.json")).unwrap())
        .expect("decode fixture manifest");
    assert!(
        manifest["schema"] == "nodus.android-fixture/v1"
            && manifest["caFile"] == "ca.pem"
            && manifest["control"] == "control.sock"
    );
    let origin = manifest["origin"].as_str().expect("fixture origin");
    assert!(origin.starts_with("https://127.0.0.1:"));
    let socket = fixture.join("control.sock");
    let seeded = fixture_rpc(
        &socket,
        json!({"id":"desktop_seed", "command":"seed", "scenario":"inline-assets"}),
    );
    let note_id = seeded["noteId"].as_str().expect("CLI seed note ID");
    let mut pairing = fixture_rpc(
        &socket,
        json!({"id":"desktop_pair", "command":"issue_pairing", "label":"Desktop read-only synthetic acceptance"}),
    );
    let Value::String(code) = pairing["code"].take() else {
        panic!("fixture supplied no code");
    };
    let pause = AtomicBool::new(false);
    let first = {
        let mirror = Mirror::open(&profile, test_client(&fixture)).unwrap();
        let result = mirror
            .run(
                Some((origin.to_owned(), Zeroizing::new(code))),
                &pause,
                |_| {
                    pause.store(true, Ordering::Relaxed);
                },
            )
            .unwrap();
        assert!(
            matches!(result, SyncResult::Paused),
            "expected multiple canonical pages"
        );
        let first = mirror.status().unwrap();
        assert!(first.until.is_some() && first.cursor > 0 && !first.complete);
        first
    };
    pause.store(false, Ordering::Relaxed);
    let mirror = Mirror::open(&profile, test_client(&fixture)).unwrap();
    let reopened = mirror.status().unwrap();
    assert_eq!(
        (reopened.cursor, reopened.until),
        (first.cursor, first.until)
    );
    assert!(matches!(
        mirror.refresh(None, &pause).unwrap(),
        SyncResult::Complete
    ));
    assert_eq!(Some(mirror.status().unwrap().cursor), first.until);
    let verified = fixture_rpc(
        &socket,
        json!({"id":"desktop_verify", "command":"verify_note", "noteId":note_id}),
    );
    let raw: String = mirror
        .db()
        .unwrap()
        .query_row(
            "SELECT raw FROM snapshots WHERE type='note' AND id=?1",
            [note_id],
            |r| r.get(0),
        )
        .unwrap();
    let raw: Value = serde_json::from_str(&raw).unwrap();
    assert!(
        raw == verified["note"],
        "completed desktop snapshot differs from independent CLI snapshot"
    );
    assert!(raw["text"] == seeded["source"] && raw["revision"] == seeded["revision"]);
    eprintln!(
        "Canonical desktop pairing, interrupted watermark and restart/resume, and independent CLI snapshot match passed (cursor {} → {}).",
        first.cursor,
        first.until.unwrap()
    );
    assert_item_locked(&mirror);
    drop(mirror);
    let cached = Mirror::open(&profile, Client::new()).unwrap();
    assert!(
        cached
            .browse("canonical fixture")
            .unwrap()
            .0
            .iter()
            .any(|entry| entry.id == note_id)
    );
    assert!(cached.note(note_id).unwrap().is_some());
    eprintln!(
        "Locked private keyring produced an actionable error; local reopen/read/search did not need the credential."
    );
}
