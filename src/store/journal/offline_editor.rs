//! Test-only LF draft adapter. Only explicit test harnesses can enable sends.
use super::*;
use crate::editor;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) mod canonical;
mod history_test;
pub(crate) mod web;

pub(crate) const LF: &str = "lf-note";
pub(crate) const CR: &str = "cr-note";
pub(crate) const REVIEWED: &str = "\u{feff}aOLDz\n\tÅlesund 🧭  \nLast line  ";
pub(crate) const REMOTE_CR: &str = "Newer snapshot\r\nNot editable\rTail  ";
const TITLE: &str = "Synthetic LF journal note";

pub(crate) const READ_ONLY: &str = "Lone\rCR and\r\nCRLF  ";

pub(crate) struct OfflineEditor {
    mirror: Arc<Mirror>,
    scope: Scope,
    note: String,
    original_revision: i64,
    network: bool,
    recovery: bool,
    expected: EditBase,
    base_revision: i64,
    title: String,
}

pub(crate) struct LocalView {
    pub title: String,
    pub source: String,
    pub generation: Option<i64>,
    pub base_revision: i64,
    pub newer_cr: Option<(i64, String)>,
    pub sync_status: Option<SendResult>,
    pub recovery: bool,
}

impl OfflineEditor {
    pub(crate) fn open(root: &Path, initialize: bool) -> Result<(Self, LocalView)> {
        let mirror = Mirror::open(root, Client::new())?;
        if initialize {
            checked(mirror.profile()?.status.origin.is_none())?;
            mirror.db()?.execute("UPDATE profile SET origin='https://offline.invalid',realm='synthetic',generation='offline'", []).map_err(db_error)?;
            apply_synthetic_feed(&mirror, 2, REVIEWED, true)?;
        }
        Self::load(mirror, LF, false, None)
    }

    pub(crate) fn open_loopback(
        root: &Path,
        fixture: &Path,
        initial: bool,
    ) -> Result<(Self, LocalView)> {
        let origin = fs::read_to_string(fixture.join("origin"))?;
        let url = url::Url::parse(&origin).map_err(|_| invalid())?;
        checked(
            url.host_str() == Some("127.0.0.1")
                && url.port().is_some()
                && api::origin(&origin)? == origin,
        )?;
        let mirror = Mirror::open(root, crate::store::fixture_tests::test_client(fixture))?;
        if initial {
            checked(mirror.profile()?.status.origin.is_none())?;
            checked(matches!(
                mirror.refresh(
                    Some((origin.clone(), Zeroizing::new("ABCDE-FGHJK".into()))),
                    &AtomicBool::new(false)
                )?,
                SyncResult::Complete
            ))?;
        }
        checked(mirror.profile()?.status.origin.as_ref() == Some(&origin))?;
        Self::load(mirror, LF, true, None)
    }

    fn load(
        mirror: Mirror,
        note: &str,
        network: bool,
        canonical: Option<&canonical::Anchor>,
    ) -> Result<(Self, LocalView)> {
        Journal::open(&mirror)?;
        let snap = mirror.note(note)?.ok_or_else(invalid)?;
        let editable_snapshot = editor::editable(&snap.text);
        checked(
            snap.kind == Kind::Text
                && canonical.map_or(snap.title == TITLE, |anchor| anchor.matches(&snap)),
        )?;
        let stored = draft(&*mirror.db()?, note)?;
        let scope = if let Some(anchor) = canonical {
            anchor.scope(&mirror)?
        } else {
            editor_scope(&mirror, network)?
        };
        let history = if network {
            check_history(&*mirror.db()?, stored.as_ref(), &snap, &scope)
        } else {
            checked(pending(&*mirror.db()?, LF)?.is_none()).map(|_| None)
        };
        let recovery = network && history.is_err();
        let sync_status = if network {
            history.unwrap_or(None)
        } else {
            history?
        };
        if let Some(record) = &stored {
            checked(
                record.scope == scope
                    && (network || record.confirmed_generation.is_none())
                    && editor::editable(&record.base.text)
                    && editor::editable(&record.value.text)
                    && record.base.title == snap.title
                    && record.value.title == snap.title
                    && (network || record.base_revision <= snap.revision.0)
                    && (editable_snapshot || record.base_revision < snap.revision.0),
            )?;
        } else {
            checked(editable_snapshot)?;
        }
        let newer_cr = (!editable_snapshot).then(|| (snap.revision.0, snap.text.clone()));
        let generation = stored.as_ref().map(|d| d.generation);
        let base_revision = stored.as_ref().map_or(snap.revision.0, |d| d.base_revision);
        let expected = generation.map_or(EditBase::Snapshot(base_revision), EditBase::Draft);
        let (title, source) =
            stored.map_or((snap.title, snap.text), |d| (d.value.title, d.value.text));
        let adapter = Self {
            mirror: Arc::new(mirror),
            scope,
            note: note.into(),
            original_revision: snap.revision.0,
            network,
            recovery,
            expected,
            base_revision,
            title: title.clone(),
        };
        Ok((
            adapter,
            LocalView {
                title,
                source,
                generation,
                base_revision,
                newer_cr,
                sync_status,
                recovery,
            },
        ))
    }

    pub(crate) fn save(&mut self, text: &str) -> Result<()> {
        checked(!self.recovery && Scope::bound(self.mirror.profile()?)? == self.scope)?;
        let snap = self.mirror.note(&self.note)?.ok_or_else(invalid)?;
        checked(snap.kind == Kind::Text && snap.title == self.title && editor::editable(text))?;
        let generation = Journal(&self.mirror).edit(
            &self.note,
            self.expected,
            Source {
                title: self.title.clone(),
                text: text.into(),
            },
        )?;
        self.expected = EditBase::Draft(generation);
        Ok(())
    }

    pub(crate) fn sync_enabled(&self) -> bool {
        self.network && !self.recovery
    }

    pub(crate) fn work(&self) -> Option<impl FnOnce() -> Result<SendResult> + Send + 'static> {
        if !self.sync_enabled() {
            return None;
        }
        let mirror = self.mirror.clone();
        let original_scope = self.scope.clone();
        let note = self.note.clone();
        let title = self.title.clone();
        let original_revision = self.original_revision;
        Some(move || {
            checked(Scope::bound(mirror.profile()?)? == original_scope)?;
            let snap = mirror.note(&note)?.ok_or_else(invalid)?;
            checked(
                snap.kind == Kind::Text
                    && snap.title == title
                    && snap.revision.0 == original_revision
                    && editor::editable(&snap.text),
            )?;
            let db = mirror.db()?;
            let status = check_history(&db, draft(&db, &note)?.as_ref(), &snap, &original_scope)?;
            checked(!matches!(status, Some(SendResult::Confirmed { .. })))?;
            drop(db);
            let secret = Keyring::read(&mirror.profile()?.reference)?.ok_or_else(invalid)?;
            let result = Journal(&mirror).step(&note, &secret)?;
            match result {
                Step::Uncertain => Ok(SendResult::Unknown(
                    pending(&*mirror.db()?, &note)?
                        .ok_or_else(invalid)?
                        .generation,
                )),
                Step::Confirmed {
                    generation,
                    revision,
                } => {
                    let latest = draft(&*mirror.db()?, &note)?.ok_or_else(invalid)?;
                    Ok(SendResult::Confirmed {
                        generation,
                        revision,
                        newer: latest.generation != generation,
                    })
                }
                Step::Idle => Ok(SendResult::Idle),
                Step::Review => Ok(SendResult::Review),
            }
        })
    }

    pub(crate) fn replace_credential_for_test(
        &self,
    ) -> Result<impl FnOnce() -> Result<()> + use<>> {
        checked(self.network)?;
        let reference = self.mirror.profile()?.reference;
        let original = Keyring::read(&reference)?.ok_or_else(invalid)?;
        let replacement = Secret::Paired {
            origin: self.scope.origin.clone(),
            token: api::Credential {
                credential: format!("replacement.{}", api::random::<32>()?),
                token_id: "replacement".into(),
            },
        };
        Keyring::write(&reference, &replacement)?;
        Ok(move || Keyring::write(&reference, &original))
    }

    pub(crate) fn enable_reply_fault(&self) -> Result<()> {
        checked(self.network)?;
        self.mirror
            .client
            .lock()
            .map_err(|_| invalid())?
            .hide_next_patch_success();
        Ok(())
    }

    pub(crate) fn verify_loopback(
        &self,
        generation: i64,
        confirmed: Option<i64>,
        base: i64,
        text: &str,
        requests: i64,
    ) -> Result<()> {
        self.verify_network(generation, confirmed, base, text, requests, REVIEWED)
    }

    pub(crate) fn verify_network(
        &self,
        generation: i64,
        confirmed: Option<i64>,
        base: i64,
        text: &str,
        requests: i64,
        reviewed: &str,
    ) -> Result<()> {
        let db = self.mirror.db()?;
        let record = draft(&db, &self.note)?.ok_or_else(invalid)?;
        checked(
            record.generation == generation
                && record.confirmed_generation == confirmed
                && record.base_revision == base
                && record.value.text == text
                && record.value.title == self.title
                && db
                    .query_row("SELECT count(*) FROM edit_requests", [], |r| {
                        r.get::<_, i64>(0)
                    })
                    .map_err(db_error)?
                    == requests,
        )?;
        drop(db);
        let cached = self.mirror.note(&self.note)?.ok_or_else(invalid)?;
        checked(cached.revision.0 == self.original_revision && cached.text == reviewed)
    }

    pub(crate) fn cr_sample(&self) -> Result<Note> {
        let note = self.mirror.note(CR)?.ok_or_else(invalid)?;
        checked(note.kind == Kind::Text && !editor::editable(&note.text))?;
        Ok(note)
    }

    pub(crate) fn advance_mirror_for_test(&self) -> Result<()> {
        apply_synthetic_feed(
            &self.mirror,
            4,
            "Synthetic intervening remote bytes\n",
            false,
        )
    }

    pub(crate) fn set_save_fault(&self, on: bool) -> Result<()> {
        // Fail the real INSERT in Journal::edit, after opening its transaction.
        let sql = if on {
            "CREATE TEMP TRIGGER fail_editor_save BEFORE INSERT ON edit_drafts
            BEGIN SELECT RAISE(ABORT, 'synthetic save failure'); END;"
        } else {
            "DROP TRIGGER temp.fail_editor_save;"
        };
        self.mirror.db()?.execute_batch(sql).map_err(db_error)
    }

    pub(crate) fn advance_cr_for_test(&self) -> Result<()> {
        apply_synthetic_feed(&self.mirror, 4, REMOTE_CR, false)
    }

    pub(crate) fn verify(&self, generation: Option<i64>, text: &str) -> Result<()> {
        let db = self.mirror.db()?;
        checked(
            db.query_row("SELECT count(*) FROM edit_requests", [], |r| {
                r.get::<_, i64>(0)
            })
            .map_err(db_error)?
                == 0
                && draft(&db, CR)?.is_none(),
        )?;
        let saved = draft(&db, LF)?;
        checked(saved.as_ref().map(|d| d.generation) == generation)?;
        if let Some(saved) = saved {
            checked(
                saved.base_revision == self.base_revision
                    && saved.value.text.as_bytes() == text.as_bytes()
                    && saved.value.title == self.title
                    && saved.confirmed_generation.is_none(),
            )?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SendResult {
    Idle,
    Unknown(i64),
    Confirmed {
        generation: i64,
        revision: i64,
        newer: bool,
    },
    Review,
}

// This harness covers one submitted LF generation and its later local draft.
// The still-older mirror anchors that request; only its validated receipt may
// account for a draft baseline ahead of the mirror. No inference from text equality.
fn check_history(
    db: &Connection,
    local: Option<&Draft>,
    snap: &Note,
    scope: &Scope,
) -> Result<Option<SendResult>> {
    let count: i64 = db
        .query_row("SELECT count(*) FROM edit_requests", [], |r| r.get(0))
        .map_err(db_error)?;
    checked(snap.kind == Kind::Text && editor::editable(&snap.text) && snap.revision.0 > 0)?;
    let Some(local) = local else {
        checked(count == 0)?;
        return Ok(None);
    };
    checked(
        local.scope == *scope
            && local.generation > 0
            && local.base.title == snap.title
            && local.value.title == snap.title
            && editor::editable(&local.base.text)
            && editor::editable(&local.value.text),
    )?;
    let anchor = || Draft {
        scope: scope.clone(),
        generation: local.generation,
        base_revision: snap.revision.0,
        confirmed_generation: None,
        untouched: false,
        base: Source {
            title: snap.title.clone(),
            text: snap.text.clone(),
        },
        value: Source {
            title: local.value.title.clone(),
            text: local.value.text.clone(),
        },
    };
    if count == 0 {
        checked(
            local.confirmed_generation.is_none()
                && local.base_revision == snap.revision.0
                && local.base == anchor().base,
        )?;
        return Ok(None);
    }
    checked(count == 1)?;
    let confirmed = local.confirmed_generation.is_some();
    let request = read_request(db, &snap.id, confirmed)?.ok_or_else(invalid)?;
    request.check(&snap.id, &anchor(), scope)?;
    checked(
        request.submitted.title == snap.title
            && editor::editable(&request.submitted.text)
            && !request.blocked
            && request.block_detail.is_none()
            && request.evidence.is_none()
            && request.current.is_none()
            && (local.generation != request.generation || local.value == request.submitted),
    )?;
    if confirmed {
        let receipt = request.receipt.as_deref().ok_or_else(invalid)?;
        let Outcome::Saved(revision) =
            validate_receipt(200, receipt, &snap.id, request.base_revision)?
        else {
            return Err(invalid());
        };
        checked(
            request.status == Some(200)
                && local.confirmed_generation == Some(request.generation)
                && local.base_revision == revision.0
                && local.base == request.submitted,
        )?;
        Ok(Some(SendResult::Confirmed {
            generation: request.generation,
            revision: revision.0,
            newer: local.generation != request.generation,
        }))
    } else {
        checked(
            request.status.is_none()
                && request.receipt.is_none()
                && local.base_revision == snap.revision.0
                && local.base == anchor().base,
        )?;
        Ok(Some(SendResult::Unknown(request.generation)))
    }
}

fn editor_scope(mirror: &Mirror, loopback: bool) -> Result<Scope> {
    let scope = Scope::bound(mirror.profile()?)?;
    if loopback {
        checked(scope.origin.starts_with("https://127.0.0.1:") && scope.realm == "editor_fixture")?;
        return Ok(scope);
    }
    checked(
        scope.origin == "https://offline.invalid"
            && scope.realm == "synthetic"
            && scope.credential_id == "offline",
    )?;
    Ok(scope)
}

fn apply_synthetic_feed(mirror: &Mirror, revision: i64, text: &str, initial: bool) -> Result<()> {
    let event = |id, revision: i64, text| {
        json!({"revision":revision.to_string(), "resourceType":"note", "resource":{
        "id":id,"revision":revision.to_string(),"kind":"text","state":"live", "text":text,
        "title": if id == LF { TITLE } else { "Mixed line endings (read-only)" },
        "items":[],"markdownEnabled":true}})
    };
    let mut events: Vec<Value> = vec![event(LF, revision, text)];
    let cursor = if initial {
        events.push(event(CR, 3, READ_ONLY));
        3
    } else {
        revision
    }
    .to_string();
    let page = serde_json::from_value(
        json!({"cursor":cursor,"until":cursor,"hasMore":false,"events":events}),
    )
    .map_err(|_| invalid())?;
    mirror.commit_page(&mirror.status()?, &page)
}
