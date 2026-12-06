//! Dedicated owner-fixture bootstrap and sanitized CLI/observation checks.
use super::*;
use crate::store::fixture_tests::{fixture_rpc, test_client};
use std::io::Write as _;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};

#[derive(Serialize, Deserialize)]
pub(crate) struct Anchor {
    pub(super) fixture_id: String,
    pub(super) scope: Scope,
    pub(super) note: String,
    pub(super) revision: i64,
    pub(super) title: String,
    pub(super) text: String,
}

impl Anchor {
    pub(super) fn matches(&self, note: &Note) -> bool {
        note.id == self.note
            && note.revision.0 == self.revision
            && note.title == self.title
            && note.text == self.text
            && note.kind == Kind::Text
            && note.state == NoteState::Live
            && editor::editable(&note.text)
    }

    pub(super) fn scope(&self, mirror: &Mirror) -> Result<Scope> {
        let scope = Scope::bound(mirror.profile()?)?;
        checked(scope == self.scope)?;
        Ok(scope)
    }

    pub(crate) fn revision(&self) -> i64 {
        self.revision
    }
}

pub(crate) struct Fixture {
    path: PathBuf,
    id: String,
    origin: String,
}

impl Fixture {
    pub(crate) fn from_env() -> Result<Self> {
        let path = PathBuf::from(std::env::var_os("NODUS_F_FIXTURE_DIR").ok_or_else(invalid)?);
        let id = std::env::var("NODUS_JOURNAL_FIXTURE_ID").map_err(|_| invalid())?;
        checked(
            path.is_absolute()
                && api::id(&id)
                && private_file_metadata(&fs::metadata(&path)?)
                && fs::symlink_metadata(path.join("control.sock"))?
                    .file_type()
                    .is_socket(),
        )?;
        let manifest: Value = decode(&fs::read_to_string(path.join("runtime.json"))?)?;
        checked(
            manifest["fixtureId"] == id
                && manifest["schema"] == "nodus.android-fixture/v1"
                && manifest["caFile"] == "ca.pem"
                && manifest["control"] == "control.sock",
        )?;
        let origin = manifest["origin"].as_str().ok_or_else(invalid)?.to_owned();
        let url = url::Url::parse(&origin).map_err(|_| invalid())?;
        checked(
            api::origin(&origin)? == origin
                && url.host_str() == Some("127.0.0.1")
                && url.port().is_some(),
        )?;
        Ok(Self { path, id, origin })
    }

    fn rpc(&self, call: Value) -> Value {
        fixture_rpc(&self.path.join("control.sock"), call)
    }

    pub(crate) fn open(
        &self,
        local: &Path,
        initial: bool,
    ) -> Result<(OfflineEditor, LocalView, Anchor)> {
        checked(
            local.is_absolute()
                && private_file_metadata(&fs::metadata(local)?)
                && std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some(),
        )?;
        let path = local.join("mirror");
        checked(path.exists() != initial)?;
        let mirror = Mirror::open(&path, test_client(&self.path))?;
        let anchor_path = local.join("editor-anchor.json");
        let anchor: Anchor = if initial {
            let seed =
                self.rpc(json!({"id":"editor_seed","command":"seed","scenario":"inline-assets"}));
            let note = seed["noteId"]
                .as_str()
                .filter(|s| api::id(s))
                .ok_or_else(invalid)?
                .to_owned();
            // The only selected note is this run's explicitly designated CLI seed.
            let cli = self.rpc(json!({"id":"editor_review","command":"verify_note","noteId":note}));
            let reviewed: Note =
                serde_json::from_value(cli["note"].clone()).map_err(|_| invalid())?;
            checked(
                reviewed.id == note
                    && reviewed.kind == Kind::Text
                    && reviewed.state == NoteState::Live
                    && reviewed.revision.0 > 0
                    && editor::editable(&reviewed.text)
                    && seed["source"] == reviewed.text
                    && seed["revision"] == reviewed.revision.0.to_string(),
            )?;
            let mut pair = self.rpc(json!({"id":"editor_pair","command":"issue_pairing","label":"Isolated native LF journal acceptance"}));
            let Value::String(code) = pair["code"].take() else {
                return Err(invalid());
            };
            checked(matches!(
                mirror.refresh(
                    Some((self.origin.clone(), Zeroizing::new(code))),
                    &AtomicBool::new(false)
                )?,
                SyncResult::Complete
            ))?;
            let scope = Scope::bound(mirror.profile()?)?;
            checked(scope.origin == self.origin)?;
            let anchor = Anchor {
                fixture_id: self.id.clone(),
                scope,
                note,
                revision: reviewed.revision.0,
                title: reviewed.title,
                text: reviewed.text,
            };
            checked(anchor.matches(&mirror.note(&anchor.note)?.ok_or_else(invalid)?))?;
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(anchor_path)?;
            file.write_all(encode(&anchor)?.as_bytes())?;
            file.sync_all()?;
            File::open(local)?.sync_all()?;
            anchor
        } else {
            checked(
                private_file_metadata(&fs::symlink_metadata(&anchor_path)?)
                    && fs::symlink_metadata(&anchor_path)?.is_file(),
            )?;
            decode(&fs::read_to_string(anchor_path)?)?
        };
        checked(
            anchor.fixture_id == self.id
                && anchor.scope.origin == self.origin
                && api::id(&anchor.note),
        )?;
        let (editor, view) = OfflineEditor::load(mirror, &anchor.note, true, Some(&anchor))?;
        checked(!view.recovery)?;
        Ok((editor, view, anchor))
    }

    pub(crate) fn reviewed_source<'a>(&self, anchor: &'a Anchor) -> &'a str {
        &anchor.text
    }

    pub(crate) fn verify_commit(
        &self,
        anchor: &Anchor,
        phase: &str,
        source: &str,
        expected: Option<i64>,
    ) -> Result<i64> {
        let value = self.rpc(json!({"id":format!("editor_cli_{phase}"),"command":"verify_note","noteId":anchor.note}));
        let snapshot: Note =
            serde_json::from_value(value["note"].clone()).map_err(|_| invalid())?;
        checked(
            snapshot.id == anchor.note
                && snapshot.title == anchor.title
                && snapshot.text.as_bytes() == source.as_bytes()
                && snapshot.kind == Kind::Text
                && snapshot.state == NoteState::Live
                && snapshot.revision.0 > anchor.revision
                && expected.is_none_or(|rev| snapshot.revision.0 == rev),
        )?;
        Ok(snapshot.revision.0)
    }

    pub(crate) fn verify_attempts(&self, anchor: &Anchor, attempts: usize) -> Result<()> {
        let path = format!("/api/v2/notes/{}", anchor.note);
        let seen = self.rpc(json!({"id":format!("editor_observe_{attempts}"),"command":"observations","method":"PATCH","path":path,"deviceId":anchor.scope.device}));
        let requests = seen["requests"].as_array().ok_or_else(invalid)?;
        checked(
            requests.len() == attempts
                && requests.iter().all(|r| {
                    r["path"] == path
                        && r["method"] == "PATCH"
                        && r["deviceId"] == anchor.scope.device
                        && r["status"] == 200
                        && r["responseDropped"] == false
                        && r["requestId"].as_str().is_some_and(api::id)
                        && r["bodySha256"].as_str().is_some_and(|s| {
                            s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                })
                && requests.windows(2).all(|w| w[0] == w[1]),
        )
    }

    pub(crate) fn read_count(&self) -> Result<usize> {
        // Fresh, low-traffic run; IPC does not hit HTTP. Avoid a device filter
        // because GETs carry no JSON device identifier.
        let seen = self.rpc(json!({"id":"editor_reads","command":"observations","method":"GET"}));
        let count = seen["requests"].as_array().ok_or_else(invalid)?.len();
        checked(count < 96)?;
        Ok(count)
    }
}
