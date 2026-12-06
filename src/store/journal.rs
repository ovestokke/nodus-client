//! Single-step text-save worker and durable journal. Test-only until an editor
//! can supply authoritative raw text and the canonical acceptance gates pass.
use super::*;
use crate::api::edits::{
    Attempt, Block, MAX_PATCH, Outcome, Patch, invalid_receipt, validate_receipt,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::value::RawValue;

mod canonical;
mod chooser_fixture;
pub(crate) mod offline_editor;
pub(crate) mod resolution;
mod tests;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS edit_drafts (
    note_id TEXT PRIMARY KEY NOT NULL,
    data TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS edit_requests (
    request_id TEXT PRIMARY KEY NOT NULL,
    note_id TEXT NOT NULL,
    scope TEXT NOT NULL,
    generation INTEGER NOT NULL,
    base_revision INTEGER NOT NULL,
    method TEXT NOT NULL,
    path TEXT NOT NULL,
    body BLOB NOT NULL,
    submitted TEXT NOT NULL,
    status INTEGER,
    receipt BLOB,
    blocked INTEGER NOT NULL DEFAULT 0,
    block_detail TEXT,
    evidence TEXT,
    current TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS edit_one_pending ON edit_requests(note_id)
WHERE status IS NULL OR status != 200;";

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Scope {
    origin: String,
    device: String,
    realm: String,
    credential_id: String,
}

impl Scope {
    fn bound(profile: Profile) -> Result<Self> {
        let invalid = || anyhow!("This edit needs a bound mirror profile.");
        let origin = profile.status.origin.ok_or_else(invalid)?;
        let realm = profile.realm.ok_or_else(invalid)?;
        let credential_id = profile.generation.ok_or_else(invalid)?;
        ensure!(
            api::origin(&origin)? == origin
                && [&profile.device, &realm, &credential_id]
                    .iter()
                    .all(|v| api::id(v)),
            invalid()
        );
        Ok(Self {
            origin,
            realm,
            credential_id,
            device: profile.device,
        })
    }

    fn check_credential(&self, secret: &Secret) -> Result<()> {
        // Server rotation always issues a new token ID; authentication checks the
        // secret for that ID. No bearer or secret is stored with the journal.
        ensure!(
            matches!(secret, Secret::Paired { origin, token }
            if *origin == self.origin && token.token_id == self.credential_id
                && token.credential.split_once('.').is_some_and(|(id, _)| id == self.credential_id)),
            "Original credential unavailable; the save was retained and not sent."
        );
        Ok(())
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Source {
    title: String,
    text: String,
}

#[derive(Serialize, Deserialize)]
struct Draft {
    scope: Scope,
    generation: i64,
    base_revision: i64,
    confirmed_generation: Option<i64>,
    // Missing on older rows: do not infer an untouched session from equal text.
    #[serde(default)]
    untouched: bool,
    base: Source,
    value: Source,
}

struct Frozen {
    request_id: String,
    scope: Scope,
    generation: i64,
    base_revision: i64,
    method: String,
    path: String,
    body: Vec<u8>,
    submitted: Source,
    status: Option<u16>,
    receipt: Option<Vec<u8>>,
    blocked: bool,
    block_detail: Option<Block>,
    evidence: Option<String>,
    current: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Idle,
    Uncertain,
    Confirmed { generation: i64, revision: i64 },
    Review,
}

struct Journal<'a>(&'a Mirror);

fn invalid() -> anyhow::Error {
    anyhow!("Local edit journal failed integrity checks; work was retained.")
}

fn encode(value: &impl Serialize) -> Result<String> {
    serde_json::to_string(value).map_err(|_| invalid())
}

fn decode<T: DeserializeOwned>(value: &str) -> Result<T> {
    serde_json::from_str(value).map_err(|_| invalid())
}

fn checked(condition: bool) -> Result<()> {
    ensure!(condition, invalid());
    Ok(())
}

fn draft(db: &Connection, note: &str) -> Result<Option<Draft>> {
    db.query_row(
        "SELECT data FROM edit_drafts WHERE note_id=?1",
        [note],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map_err(db_error)?
    .as_deref()
    .map(decode)
    .transpose()
}

fn put_draft(db: &Connection, note: &str, draft: &Draft) -> Result<()> {
    db.execute("INSERT INTO edit_drafts VALUES(?1,?2) ON CONFLICT(note_id) DO UPDATE SET data=excluded.data",
        params![note, encode(draft)?]).map_err(db_error)?;
    Ok(())
}

fn pending(db: &Connection, note: &str) -> Result<Option<Frozen>> {
    read_request(db, note, false)
}

fn read_request(db: &Connection, note: &str, confirmed: bool) -> Result<Option<Frozen>> {
    let mut query = db
        .prepare(
            "SELECT request_id,scope,generation,base_revision,method,path,body,
        submitted,status,receipt,blocked,block_detail,evidence,current FROM edit_requests
        WHERE note_id=?1 AND CASE WHEN ?2 THEN status=200 ELSE status IS NULL OR status != 200 END
        ORDER BY generation DESC LIMIT 1",
        )
        .map_err(db_error)?;
    let mut rows = query.query(params![note, confirmed]).map_err(db_error)?;
    let Some(row) = rows.next().map_err(db_error)? else {
        return Ok(None);
    };
    Ok(Some(Frozen {
        request_id: row.get(0).map_err(db_error)?,
        scope: decode(&row.get::<_, String>(1).map_err(db_error)?)?,
        generation: row.get(2).map_err(db_error)?,
        base_revision: row.get(3).map_err(db_error)?,
        method: row.get(4).map_err(db_error)?,
        path: row.get(5).map_err(db_error)?,
        body: row.get(6).map_err(db_error)?,
        submitted: decode(&row.get::<_, String>(7).map_err(db_error)?)?,
        status: row.get(8).map_err(db_error)?,
        receipt: row.get(9).map_err(db_error)?,
        blocked: row.get(10).map_err(db_error)?,
        block_detail: row
            .get::<_, Option<String>>(11)
            .map_err(db_error)?
            .as_deref()
            .map(decode)
            .transpose()?,
        evidence: row.get(12).map_err(db_error)?,
        current: row.get(13).map_err(db_error)?,
    }))
}

impl Frozen {
    fn check(&self, note: &str, draft: &Draft, scope: &Scope) -> Result<()> {
        let patch: Patch = serde_json::from_slice(&self.body).map_err(|_| invalid())?;
        checked(
            self.scope == *scope
                && draft.scope == *scope
                && self.generation > 0
                && self.generation <= draft.generation
                && self.generation > draft.confirmed_generation.unwrap_or(0)
                && self.base_revision == draft.base_revision
                && self.base_revision > 0
                && self.method == "PATCH"
                && self.path == format!("/api/v2/notes/{note}")
                && self.body.len() <= MAX_PATCH
                && api::id(&self.request_id)
                && self.request_id == patch.request_id
                && self.scope.device == patch.device_id
                && self.base_revision.to_string() == patch.expected_revision
                && (patch.text.is_some() || patch.title.is_some())
                && field(&self.submitted.title, &draft.base.title) == patch.title
                && field(&self.submitted.text, &draft.base.text) == patch.text,
        )
    }
}

fn field(value: &str, base: &str) -> Option<String> {
    (value != base).then(|| value.into())
}

impl<'a> Journal<'a> {
    fn open(mirror: &'a Mirror) -> Result<Self> {
        let mut db = mirror.db()?;
        let tx = db.transaction().map_err(db_error)?;
        tx.execute_batch(SCHEMA).map_err(db_error)?;
        let has_detail: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('edit_requests') WHERE name='block_detail')",
            [], |row| row.get(0),
        ).map_err(db_error)?;
        if !has_detail {
            tx.execute("ALTER TABLE edit_requests ADD COLUMN block_detail TEXT", [])
                .map_err(db_error)?;
        }
        tx.commit().map_err(db_error)?;
        Ok(Self(mirror))
    }

    /// `expected` is from the editor's loaded draft/confirmed note, not a fresh
    /// feed read at save time. Subsequent typing supplies the last generation,
    /// so a stale editor cannot replace a newer durable draft.
    fn edit(&self, note: &str, expected: EditBase, value: Source) -> Result<i64> {
        checked(api::id(note))?;
        let scope = Scope::bound(self.0.profile()?)?;
        let mut db = self.0.db()?;
        let tx = db.transaction().map_err(db_error)?;
        let draft = match (draft(&tx, note)?, expected) {
            (Some(mut existing), EditBase::Draft(generation)) => {
                checked(existing.scope == scope && existing.generation == generation)?;
                if existing.value != value {
                    existing.generation = generation.checked_add(1).ok_or_else(invalid)?;
                    existing.value = value;
                    existing.untouched = false;
                }
                existing
            }
            (existing, EditBase::Snapshot(reviewed)) => {
                checked(pending(&tx, note)?.is_none())?;
                let (last, confirmed) = if let Some(existing) = existing {
                    checked(
                        existing.scope == scope
                            && reviewed >= existing.base_revision
                            && existing.value == existing.base
                            && (existing.untouched
                                || existing.confirmed_generation == Some(existing.generation)),
                    )?;
                    (existing.generation, existing.confirmed_generation)
                } else {
                    (0, None)
                };
                let raw: String = tx
                    .query_row(
                        "SELECT raw FROM snapshots WHERE type='note' AND id=?1",
                        [note],
                        |r| r.get(0),
                    )
                    .map_err(db_error)?;
                let snapshot: Note = decode(&raw)?;
                checked(
                    snapshot.id == note
                        && snapshot.revision.0 == reviewed
                        && reviewed > 0
                        && snapshot.kind == Kind::Text
                        && snapshot.state == NoteState::Live,
                )?;
                let base = Source {
                    title: snapshot.title,
                    text: snapshot.text,
                };
                Draft {
                    scope,
                    generation: last.checked_add(1).ok_or_else(invalid)?,
                    confirmed_generation: confirmed,
                    base_revision: reviewed,
                    untouched: value == base,
                    value,
                    base,
                }
            }
            _ => return Err(invalid()),
        };
        put_draft(&tx, note, &draft)?;
        tx.commit().map_err(db_error)?;
        Ok(draft.generation)
    }

    /// Freeze once, durably, before the first network attempt. Do not hold the
    /// SQLite lock across I/O; typing can commit a later generation meanwhile.
    fn freeze(&self, note: &str, scope: &Scope) -> Result<Option<Frozen>> {
        let mut db = self.0.db()?;
        let tx = db.transaction().map_err(db_error)?;
        let Some(draft) = draft(&tx, note)? else {
            return Ok(None);
        };
        checked(draft.scope == *scope)?;
        if let Some(frozen) = pending(&tx, note)? {
            frozen.check(note, &draft, scope)?;
            return Ok(Some(frozen));
        }
        if draft.value == draft.base {
            return Ok(None);
        }
        let patch = Patch {
            device_id: scope.device.clone(),
            request_id: api::random::<16>()?,
            expected_revision: draft.base_revision.to_string(),
            title: field(&draft.value.title, &draft.base.title),
            text: field(&draft.value.text, &draft.base.text),
        };
        let body = encode(&patch)?.into_bytes();
        ensure!(
            body.len() <= MAX_PATCH,
            "Edit exceeds the v2 request limit; the draft is still saved locally."
        );
        tx.execute("INSERT INTO edit_requests(request_id,note_id,scope,generation,base_revision,method,path,body,submitted)
            VALUES(?1,?2,?3,?4,?5,'PATCH',?6,?7,?8)", params![patch.request_id, note, encode(scope)?,
            draft.generation, draft.base_revision, format!("/api/v2/notes/{note}"), body, encode(&draft.value)?]).map_err(db_error)?;
        let frozen = pending(&tx, note)?.ok_or_else(invalid)?;
        frozen.check(note, &draft, scope)?;
        tx.commit().map_err(db_error)?;
        Ok(Some(frozen))
    }

    /// Drive one save/reconciliation step, never an automatic retry loop. The
    /// same worker lock serializes transport with the existing mirror reader.
    fn step(&self, note: &str, protected: &Secret) -> Result<Step> {
        checked(api::id(note))?;
        let client = self
            .0
            .client
            .try_lock()
            .map_err(|_| anyhow!("A mirror operation is already running."))?;
        let scope = Scope::bound(self.0.profile()?)?;
        scope.check_credential(protected)?;
        let Some(frozen) = self.freeze(note, &scope)? else {
            return Ok(Step::Idle);
        };
        if let Some(block) = frozen.block_detail {
            bail!(
                "Save paused for review (HTTP {}, {:?}); the request was retained and not sent.",
                block.status,
                block.code
            );
        }
        ensure!(
            !frozen.blocked,
            "Save paused for review (legacy block); the request was retained and not sent."
        );
        let Secret::Paired { token, .. } = protected else {
            return Err(invalid());
        };
        let caps = client.capabilities(&scope.origin, &token.credential)?;
        ensure!(
            caps.realm_id == scope.realm,
            "Authenticated realm changed; the save was retained and not sent."
        );
        if let (Some(status), Some(raw)) = (frozen.status, &frozen.receipt) {
            let outcome = validate_receipt(status, raw, note, frozen.base_revision)?;
            return self.reconcile(&client, &token.credential, note, &frozen, outcome);
        }
        checked(frozen.status.is_none() && frozen.receipt.is_none())?;
        match client.send_patch(&scope.origin, &token.credential, &frozen.path, &frozen.body)? {
            Attempt::Uncertain => Ok(Step::Uncertain),
            Attempt::Blocked(block) => self.block(&frozen, block),
            Attempt::Receipt { status, raw } => {
                let Ok(outcome) = validate_receipt(status, &raw, note, frozen.base_revision) else {
                    return self.block(&frozen, invalid_receipt(status, &raw));
                };
                self.record(note, &frozen, status, &raw, &outcome)?;
                self.reconcile(&client, &token.credential, note, &frozen, outcome)
            }
        }
    }

    fn block(&self, frozen: &Frozen, block: Block) -> Result<Step> {
        checked(
            self.0
                .db()?
                .execute(
                    "UPDATE edit_requests SET blocked=1, block_detail=?1 WHERE request_id=?2 AND status IS NULL AND blocked=0",
                    params![encode(&block)?, frozen.request_id],
                )
                .map_err(db_error)?
                == 1,
        )?;
        bail!(
            "Save paused for review (HTTP {}, {:?}); the retained request was not confirmed.",
            block.status,
            block.code
        );
    }

    fn record(
        &self,
        note: &str,
        frozen: &Frozen,
        status: u16,
        raw: &[u8],
        outcome: &Outcome,
    ) -> Result<()> {
        let mut db = self.0.db()?;
        let tx = db.transaction().map_err(db_error)?;
        let mut draft = draft(&tx, note)?.ok_or_else(invalid)?;
        frozen.check(note, &draft, &frozen.scope)?;
        checked(tx.execute("UPDATE edit_requests SET status=?1,receipt=?2 WHERE request_id=?3 AND status IS NULL AND blocked=0",
            params![status, raw, frozen.request_id]).map_err(db_error)? == 1)?;
        if let Outcome::Saved(revision) = outcome {
            draft.base_revision = revision.0;
            draft.confirmed_generation = Some(frozen.generation);
            draft.base = Source {
                title: frozen.submitted.title.clone(),
                text: frozen.submitted.text.clone(),
            };
            // Preserve draft.value even if another generation committed while the reply was in flight.
            put_draft(&tx, note, &draft)?;
        }
        tx.commit().map_err(db_error)
    }

    fn reconcile(
        &self,
        client: &Client,
        credential: &str,
        note: &str,
        frozen: &Frozen,
        outcome: Outcome,
    ) -> Result<Step> {
        let (id, conflict_revision) = match outcome {
            Outcome::Saved(revision) => {
                return Ok(Step::Confirmed {
                    generation: frozen.generation,
                    revision: revision.0,
                });
            }
            Outcome::Conflict { id, revision } => (id, revision.0),
        };
        if frozen.current.is_some() {
            checked(frozen.evidence.is_some())?;
            return Ok(Step::Review);
        }
        let origin = &frozen.scope.origin;
        let raw = client.evidence(origin, credential, &id)?;
        let snapshot_revision = check_evidence(raw.get(), note, frozen, &id)?;
        checked(snapshot_revision < conflict_revision)?;
        checked(
            self.0
                .db()?
                .execute(
                    "UPDATE edit_requests SET evidence=?1 WHERE request_id=?2 AND status=409",
                    params![raw.get(), frozen.request_id],
                )
                .map_err(db_error)?
                == 1,
        )?;
        // Evidence remains available even if reading the current note fails.
        let raw = client.current_note(origin, credential, note)?;
        let current: Note = decode(raw.get())?;
        checked(
            current.id == note && current.revision.0 > 0 && current.revision.0 >= snapshot_revision,
        )?;
        checked(
            self.0
                .db()?
                .execute(
                    "UPDATE edit_requests SET current=?1 WHERE request_id=?2 AND status=409",
                    params![raw.get(), frozen.request_id],
                )
                .map_err(db_error)?
                == 1,
        )?;
        Ok(Step::Review)
    }
}

#[derive(Clone, Copy)]
enum EditBase {
    Snapshot(i64),
    Draft(i64),
}

fn check_evidence(raw: &str, note: &str, frozen: &Frozen, id: &str) -> Result<i64> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Evidence {
        id: String,
        state: String,
        parent: String,
        reason: String,
        operation: Operation,
        snapshot: Box<RawValue>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Operation {
        api_version: String,
        method: String,
        path: String,
        input: Patch,
        submitted_body: String,
    }
    let evidence: Evidence = decode(raw)?;
    let op = evidence.operation;
    let patch: Patch = serde_json::from_slice(&frozen.body).map_err(|_| invalid())?;
    checked(
        evidence.id == id
            && matches!(evidence.state.as_str(), "pending" | "applied" | "discarded")
            && evidence.parent.is_empty()
            && !evidence.reason.is_empty()
            && op.api_version == "v2"
            && op.method == frozen.method
            && op.path == frozen.path
            && op.input == patch
            && op.submitted_body.as_bytes() == frozen.body,
    )?;
    let snapshot: Option<Note> = decode(evidence.snapshot.get())?;
    if let Some(snapshot) = snapshot {
        checked(snapshot.id == note && snapshot.revision.0 > 0)?;
        Ok(snapshot.revision.0)
    } else {
        Ok(0)
    }
}
