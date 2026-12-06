//! Explicit two-process test handoff. No fixture control or browser session access.
use super::*;
use std::{
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
};
use ureq::tls::{Certificate, RootCerts};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DesignatedNote {
    origin: String,
    realm_id: String,
    note_id: String,
    revision: api::Revision,
}

fn private_dir(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    checked(path.is_absolute() && meta.is_dir() && private_file_metadata(&meta))
}

// Open first, then check the actual descriptor. O_NONBLOCK prevents hanging on
// an attacker-substituted FIFO; symlinks, hardlinks and non-regular files fail.
fn private_file(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    checked(
        meta.is_file()
            && meta.nlink() == 1
            && meta.mode() & 0o777 == 0o600
            && private_file_metadata(&meta),
    )?;
    Ok(file)
}

fn bounded(path: &Path, max: u64) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    let file = private_file(path)?;
    checked(file.metadata()?.len() <= max)?;
    file.take(max + 1).read_to_end(&mut data)?;
    checked(data.len() as u64 <= max)?;
    Ok(data)
}

fn pair_code(input: &Path) -> Result<Zeroizing<String>> {
    let file = private_file(&input.join("pairing-code"))?;
    // Claim before consuming; even malformed contents must not remain on disk.
    // Compare the named entry with the already-validated open descriptor before
    // unlinking. The handoff directory must stay private and quiescent.
    private_output(input, "pairing.claimed", b"claimed\n")?;
    let path = input.join("pairing-code");
    let opened = file.metadata()?;
    let named = fs::symlink_metadata(&path)?;
    checked(
        named.is_file()
            && named.dev() == opened.dev()
            && named.ino() == opened.ino()
            && named.nlink() == 1
            && named.mode() & 0o777 == 0o600
            && private_file_metadata(&named),
    )?;
    fs::remove_file(path)?;
    File::open(input)?.sync_all()?;
    let mut value = Zeroizing::new(String::new());
    file.take(14)
        .read_to_string(&mut value)
        .map_err(|_| invalid())?;
    let code = value.trim();
    checked(
        value.len() <= 13
            && code.len() == 11
            && code.as_bytes()[5] == b'-'
            && code
                .bytes()
                .enumerate()
                .all(|(i, b)| i == 5 || b.is_ascii_uppercase() || b.is_ascii_digit()),
    )?;
    Ok(value)
}

pub(crate) fn private_output(root: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(root.join(name))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    File::open(root)?.sync_all()?;
    Ok(())
}

pub(crate) fn open(
    input: &Path,
    run: &Path,
    initial: bool,
) -> Result<(OfflineEditor, LocalView, String, i64)> {
    private_dir(input)?;
    private_dir(run)?;
    checked(input != run && std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some())?;
    let manifest: DesignatedNote =
        serde_json::from_slice(&bounded(&input.join("note.json"), 4096)?).map_err(|_| invalid())?;
    let url = url::Url::parse(&manifest.origin).map_err(|_| invalid())?;
    checked(
        api::origin(&manifest.origin)? == manifest.origin
            && url.host_str() == Some("127.0.0.1")
            && url.port().is_some()
            && api::id(&manifest.realm_id)
            && api::id(&manifest.note_id)
            && manifest.revision.0 > 0,
    )?;
    let ca =
        Certificate::from_pem(&bounded(&input.join("ca.pem"), 65536)?).map_err(|_| invalid())?;
    let client = Client::with_roots(RootCerts::new_with_certs(&[ca]));
    let path = run.join("mirror");
    checked(path.exists() != initial)?;
    let mirror = Mirror::open(&path, client)?;
    let anchor_path = run.join("editor-anchor.json");
    let anchor = if initial {
        let code = pair_code(input)?;
        checked(matches!(
            mirror.run_scoped(
                Some((manifest.origin.clone(), code)),
                &AtomicBool::new(false),
                |_| {},
                Some(&manifest.realm_id)
            )?,
            SyncResult::Complete
        ))?;
        let snap = mirror
            .note(&manifest.note_id)?
            .ok_or_else(|| anyhow!("Designated note was not in the completed feed."))?;
        checked(
            snap.id == manifest.note_id
                && snap.revision == manifest.revision
                && snap.kind == Kind::Text
                && snap.state == NoteState::Live
                && editor::editable(&snap.text),
        )?;
        let anchor = canonical::Anchor {
            fixture_id: "shared-web".into(),
            scope: Scope::bound(mirror.profile()?)?,
            note: snap.id,
            revision: snap.revision.0,
            title: snap.title,
            text: snap.text,
        };
        private_output(run, "editor-anchor.json", encode(&anchor)?.as_bytes())?;
        anchor
    } else {
        serde_json::from_slice(&bounded(&anchor_path, 4 * 1024 * 1024)?).map_err(|_| invalid())?
    };
    checked(
        anchor.fixture_id == "shared-web"
            && anchor.scope.origin == manifest.origin
            && anchor.scope.realm == manifest.realm_id
            && anchor.note == manifest.note_id
            && anchor.revision == manifest.revision.0,
    )?;
    let (adapter, view) = OfflineEditor::load(mirror, &anchor.note, true, Some(&anchor))?;
    checked(!view.recovery)?;
    Ok((adapter, view, anchor.text, anchor.revision))
}

#[test]
fn pairing_handoff_is_private_and_single_use() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let p = dir.path();
    std::os::unix::fs::symlink("missing", p.join("pairing-code"))?;
    assert!(pair_code(p).is_err());
    fs::remove_file(p.join("pairing-code"))?;
    private_output(p, "pairing-code", b"ABCDE-FGHJK\n")?;
    assert!(pair_code(p).is_ok());
    assert!(!p.join("pairing-code").exists());
    assert!(p.join("pairing.claimed").is_file());
    private_output(p, "pairing-code", b"ABCDE-FGHJK\n")?;
    assert!(pair_code(p).is_err()); // marker refusal, not a missing source
    assert!(p.join("pairing-code").is_file());

    for malformed in [
        b"".as_slice(),
        b"invalid\n",
        b"oversized malformed content\n",
    ] {
        let invalid_handoff = tempfile::tempdir()?;
        let p = invalid_handoff.path();
        private_output(p, "pairing-code", malformed)?;
        assert!(pair_code(p).is_err());
        assert!(!p.join("pairing-code").exists());
        assert!(p.join("pairing.claimed").is_file());
    }
    Ok(())
}
