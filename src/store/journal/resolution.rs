//! Resolution intents live beside the original PATCH, never in place of it.
use super::*;
use anyhow::Context as _;

mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Choice {
    Apply,
    Discard,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    device_id: String,
    request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_revision: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Decision {
    Pending,
    Applied(i64),
    Discarded,
    Changed {
        child: String,
        revision: i64,
        reviewed_again: bool,
    },
    Blocked(Block),
}

#[derive(Serialize, Deserialize)]
struct Intent {
    parent: String,
    scope: Scope,
    choice: Choice,
    reviewed: i64,
    original_conflict_revision: i64,
    path: String,
    body: String,
    decision: Decision,
    receipt: Option<String>,
    child_evidence: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FileRef {
    pub id: String,
    pub blob_id: String,
    pub kind: String,
    pub file_name: String,
    pub description: String,
    pub deleted: bool,
}

#[derive(Deserialize)]
pub(crate) struct Version {
    id: String,
    pub revision: api::Revision,
    kind: Kind,
    state: NoteState,
    pub title: String,
    pub text: String,
    pub attachments: Vec<FileRef>,
}

pub(crate) struct Review {
    pub revision: i64,
    pub submitted_title: String,
    pub submitted_text: String,
    pub conflict_time_files: Vec<FileRef>,
    pub changes_title: bool,
    pub changes_text: bool,
    pub current: Version,
    pub newer: bool,
    pub decision: Option<Decision>,
    pub apply_allowed: bool,
}

pub(crate) struct Resolver {
    mirror: std::sync::Arc<Mirror>,
    note: String,
}

struct Context {
    request: Frozen,
    id: String,
    conflict_revision: i64,
    current: Version,
    should_apply: bool,
    newer: bool,
}

impl Resolver {
    pub(crate) fn new(mirror: std::sync::Arc<Mirror>, note: String) -> Result<Self> {
        checked(api::id(&note))?;
        mirror.db()?.execute_batch("CREATE TABLE IF NOT EXISTS edit_resolutions (
            sequence INTEGER PRIMARY KEY, request_id TEXT UNIQUE NOT NULL, original TEXT NOT NULL, intent TEXT NOT NULL
        );").map_err(db_error)?;
        Ok(Self { mirror, note })
    }

    fn context(&self, db: &Connection, scope: &Scope) -> Result<Context> {
        let request = pending(db, &self.note)?.ok_or_else(invalid)?;
        let draft = draft(db, &self.note)?.ok_or_else(invalid)?;
        request.check(&self.note, &draft, scope)?;
        let Outcome::Conflict { id, revision } = validate_receipt(
            request.status.ok_or_else(invalid)?,
            request.receipt.as_deref().ok_or_else(invalid)?,
            &self.note,
            request.base_revision,
        )?
        else {
            return Err(invalid());
        };
        let current: Version = decode(request.current.as_deref().ok_or_else(invalid)?)?;
        checked(current.id == self.note && current.revision.0 > 0)?;
        let should_apply = current.kind == Kind::Text && current.state == NoteState::Live;
        let newer = draft.generation > request.generation;
        Ok(Context {
            request,
            id,
            conflict_revision: revision.0,
            current,
            should_apply,
            newer,
        })
    }

    pub(crate) fn review(&self) -> Result<Review> {
        #[derive(Deserialize)]
        struct Evidence {
            snapshot: Option<Version>,
        }
        let scope = Scope::bound(self.mirror.profile()?)?;
        let db = self.mirror.db()?;
        let cx = self.context(&db, &scope)?;
        let evidence: Evidence = decode(cx.request.evidence.as_deref().ok_or_else(invalid)?)?;
        let decision = latest(&db, &cx.request.request_id)?.map(|(_, i)| i.decision);
        let patch: Patch = serde_json::from_slice(&cx.request.body).map_err(|_| invalid())?;
        Ok(Review {
            revision: cx.current.revision.0,
            submitted_title: cx.request.submitted.title,
            submitted_text: cx.request.submitted.text,
            conflict_time_files: evidence.snapshot.map(|s| s.attachments).unwrap_or_default(),
            changes_title: patch.title.is_some(),
            changes_text: patch.text.is_some(),
            current: cx.current,
            newer: cx.newer,
            decision,
            apply_allowed: cx.should_apply,
        })
    }

    /// `None` retries a retained decision, never creates one. `Some` is an
    /// explicit choice against the snapshot actually displayed by the caller.
    pub(crate) fn resolve(&self, choice: Option<(Choice, i64)>) -> Result<Decision> {
        self.resolve_with(choice, |profile| {
            Keyring::read(&profile.reference)?
                .ok_or_else(|| anyhow!("Original protected credential is missing."))
        })
    }

    pub(super) fn resolve_with(
        &self,
        choice: Option<(Choice, i64)>,
        read_secret: impl FnOnce(&Profile) -> Result<Secret>,
    ) -> Result<Decision> {
        let client = self
            .mirror
            .client
            .try_lock()
            .map_err(|_| anyhow!("A mirror operation is already running."))?;
        let profile = self.mirror.profile()?;
        // A hold already known to this shared client is definitely unsent.
        // Leave existing frozen/uncertain intents intact.
        client.ready()?;
        let protected = read_secret(&profile)?;
        let scope = Scope::bound(profile)?;
        scope.check_credential(&protected)?;
        let Secret::Paired { token, .. } = &protected else {
            return Err(invalid());
        };
        let (request_id, mut intent, original) = {
            let mut db = self.mirror.db()?;
            let tx = db.transaction().map_err(db_error)?;
            let cx = self.context(&tx, &scope)?;
            let previous = latest(&tx, &cx.request.request_id)?;
            let (request_id, intent) = match choice {
                None => {
                    let (request_id, intent) = previous.ok_or_else(invalid)?;
                    checked(intent.decision == Decision::Pending)?;
                    (request_id, intent)
                }
                Some((choice, reviewed)) => {
                    checked(
                        reviewed == cx.current.revision.0
                            && (choice == Choice::Discard || cx.should_apply)
                            && previous.as_ref().is_none_or(|(_, i)| {
                                matches!(
                                    i.decision,
                                    Decision::Changed {
                                        reviewed_again: true,
                                        ..
                                    }
                                )
                            }),
                    )?;
                    let request_id = api::random::<16>()?;
                    let input = Input {
                        device_id: scope.device.clone(),
                        request_id: request_id.clone(),
                        expected_revision: (choice == Choice::Apply).then(|| reviewed.to_string()),
                    };
                    let intent = Intent {
                        path: path(&cx.id, choice),
                        body: encode(&input)?,
                        parent: cx.id.clone(),
                        reviewed,
                        original_conflict_revision: cx.conflict_revision,
                        choice,
                        scope,
                        decision: Decision::Pending,
                        receipt: None,
                        child_evidence: None,
                    };
                    tx.execute(
                        "INSERT INTO edit_resolutions(request_id,original,intent) VALUES(?1,?2,?3)",
                        params![request_id, cx.request.request_id, encode(&intent)?],
                    )
                    .map_err(db_error)?;
                    (request_id, intent)
                }
            };
            checked(
                intent.parent == cx.id
                    && intent.reviewed == cx.current.revision.0
                    && intent.original_conflict_revision == cx.conflict_revision,
            )?;
            tx.commit().map_err(db_error)?;
            (request_id, intent, cx.request)
        };
        let scope = Scope::bound(self.mirror.profile()?)?;
        let input: Input = decode(&intent.body)?;
        checked(
            intent.scope == scope
                && intent.receipt.is_none()
                && intent.path == path(&intent.parent, intent.choice)
                && input.device_id == scope.device
                && input.request_id == request_id
                && api::id(&request_id)
                && input.expected_revision
                    == (intent.choice == Choice::Apply).then(|| intent.reviewed.to_string()),
        )?;
        ensure!(
            client
                .capabilities(&scope.origin, &token.credential)?
                .realm_id
                == scope.realm,
            "Authenticated realm changed; the choice was not sent."
        );
        let attempt = client.send_edit(
            ureq::http::Method::POST,
            &scope.origin,
            &token.credential,
            &intent.path,
            intent.body.as_bytes(),
        )?;
        match attempt {
            Attempt::Uncertain => return Ok(Decision::Pending),
            Attempt::Blocked(block) => intent.decision = Decision::Blocked(block),
            Attempt::Receipt { status, raw } => {
                match resolution_receipt(status, &raw, &self.note, &intent) {
                    Ok(decision) => {
                        intent.receipt = Some(String::from_utf8(raw).map_err(|_| invalid())?);
                        intent.decision = decision;
                    }
                    Err(_) => intent.decision = Decision::Blocked(invalid_receipt(status, &raw)),
                }
            }
        }
        let db = self.mirror.db()?;
        save(&db, &request_id, &original.request_id, &intent)?;
        // The rejected PATCH and any newer draft remain intact; a resolution
        // receipt never acknowledges or automatically sends newer typing.
        Ok(intent.decision)
    }

    pub(crate) fn rereview(&self) -> Result<()> {
        self.rereview_with(|profile| {
            Keyring::read(&profile.reference)?
                .ok_or_else(|| anyhow!("Original protected credential is missing."))
        })
    }

    pub(super) fn rereview_with(
        &self,
        read_secret: impl FnOnce(&Profile) -> Result<Secret>,
    ) -> Result<()> {
        let client = self
            .mirror
            .client
            .try_lock()
            .map_err(|_| anyhow!("A mirror operation is already running."))?;
        let profile = self.mirror.profile()?;
        client.ready()?;
        let secret = read_secret(&profile).context("Open the protected credential for review")?;
        let scope = Scope::bound(profile)?;
        scope.check_credential(&secret)?;
        let (cx, request_id, mut intent) = {
            let db = self.mirror.db()?;
            let cx = self
                .context(&db, &scope)
                .context("Load the original conflict")?;
            let (key, intent) = latest(&db, &cx.request.request_id)
                .and_then(|v| v.ok_or_else(invalid))
                .context("Load the retained resolution attempt")?;
            (cx, key, intent)
        };
        let Decision::Changed {
            child,
            revision,
            reviewed_again: false,
        } = &intent.decision
        else {
            bail!("There is no failed apply waiting for a fresh review.");
        };
        checked(
            intent.scope == scope
                && intent.parent == cx.id
                && intent.choice == Choice::Apply
                && intent.original_conflict_revision == cx.conflict_revision
                && intent.reviewed == cx.current.revision.0,
        )
        .context("Check the retained resolution scope")?;
        let Secret::Paired { token, .. } = &secret else {
            return Err(invalid());
        };
        ensure!(
            client
                .capabilities(&scope.origin, &token.credential)
                .context("Check server capabilities before review")?
                .realm_id
                == scope.realm,
            "Authenticated realm changed; evidence was not replaced."
        );
        let retained = intent
            .receipt
            .as_deref()
            .ok_or_else(|| anyhow!("The failed apply receipt is missing."))?;
        let receipt = resolution_receipt(409, retained.as_bytes(), &self.note, &intent)
            .context("Validate the retained failed-apply receipt")?;
        checked(receipt == intent.decision)
            .context("Match the retained receipt to the recorded decision")?;
        let child = child.clone();
        let revision = *revision;
        let evidence = match &intent.child_evidence {
            Some(raw) => raw.clone(),
            None => client
                .evidence(&scope.origin, &token.credential, &child)
                .context("Read evidence for the failed apply")?
                .get()
                .to_owned(),
        };
        let min_revision = check_child(&evidence, &child, revision, &cx, &intent)
            .context("Validate evidence for the failed apply")?;
        if intent.child_evidence.is_none() {
            // Commit validated evidence even when the following GET must wait.
            intent.child_evidence = Some(evidence);
            save(
                &*self.mirror.db()?,
                &request_id,
                &cx.request.request_id,
                &intent,
            )
            .context("Retain validated evidence before reading the note")?;
        }
        let current = client
            .current_note(&scope.origin, &token.credential, &self.note)
            .context("Read the current note after the failed apply")?;
        let parsed: Version = decode(current.get()).context("Decode the current note")?;
        checked(
            parsed.id == self.note
                && parsed.revision.0 >= min_revision
                && parsed.revision.0 >= cx.current.revision.0,
        )
        .context("Validate the current note identity and revision")?;
        intent.decision = Decision::Changed {
            child,
            revision,
            reviewed_again: true,
        };
        let mut db = self.mirror.db()?;
        let tx = db.transaction().map_err(db_error)?;
        checked(
            tx.execute(
                "UPDATE edit_requests SET current=?1 WHERE request_id=?2 AND status=409",
                params![current.get(), cx.request.request_id],
            )
            .map_err(db_error)?
                == 1,
        )?;
        save(&tx, &request_id, &cx.request.request_id, &intent)
            .context("Save the refreshed resolution evidence")?;
        tx.commit()
            .map_err(db_error)
            .context("Commit the refreshed conflict view")
    }
}

fn path(parent: &str, choice: Choice) -> String {
    let action = match choice {
        Choice::Apply => "apply",
        Choice::Discard => "discard",
    };
    format!("/api/v2/conflicts/{parent}/{action}")
}

fn latest(db: &Connection, original: &str) -> Result<Option<(String, Intent)>> {
    db.query_row("SELECT request_id,intent FROM edit_resolutions WHERE original=?1 ORDER BY sequence DESC LIMIT 1",
        [original], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .optional().map_err(db_error)?.map(|(key, value)| Ok((key, decode(&value)?))).transpose()
}

fn save(db: &Connection, id: &str, original: &str, intent: &Intent) -> Result<()> {
    checked(
        db.execute(
            "UPDATE edit_resolutions SET intent=?1 WHERE request_id=?2 AND original=?3",
            params![encode(intent)?, id, original],
        )
        .map_err(db_error)?
            == 1,
    )
}

fn resolution_receipt(status: u16, raw: &[u8], note: &str, intent: &Intent) -> Result<Decision> {
    if intent.choice == Choice::Discard {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Receipt {
            conflict_id: String,
            revision: api::Revision,
            state: String,
        }
        checked(status == 200)?;
        let receipt: Receipt = serde_json::from_slice(raw).map_err(|_| invalid())?;
        checked(
            receipt.conflict_id == intent.parent
                && receipt.state == "discarded"
                && receipt.revision.0 > intent.reviewed.max(intent.original_conflict_revision),
        )?;
        return Ok(Decision::Discarded);
    }
    match validate_receipt(
        status,
        raw,
        note,
        intent.reviewed.max(intent.original_conflict_revision),
    )? {
        Outcome::Saved(revision) => Ok(Decision::Applied(revision.0)),
        Outcome::Conflict { id, revision } if id != intent.parent => Ok(Decision::Changed {
            child: id,
            revision: revision.0,
            reviewed_again: false,
        }),
        _ => Err(invalid()),
    }
}

fn check_child(
    raw: &str,
    child: &str,
    revision: i64,
    cx: &Context,
    intent: &Intent,
) -> Result<i64> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Evidence {
        id: String,
        parent: String,
        state: String,
        reason: String,
        operation: Op,
        snapshot: Box<RawValue>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Op {
        api_version: String,
        method: String,
        path: String,
        input: Patch,
        submitted_body: String,
    }
    let evidence: Evidence = decode(raw)?;
    let input: Input = decode(&intent.body)?;
    let mut patch: Patch = serde_json::from_slice(&cx.request.body).map_err(|_| invalid())?;
    patch.device_id = input.device_id;
    patch.request_id = input.request_id;
    patch.expected_revision = intent.reviewed.to_string();
    let op = evidence.operation;
    checked(
        api::id(child)
            && child != cx.id
            && evidence.id == child
            && revision > intent.reviewed.max(cx.conflict_revision)
            && evidence.parent == cx.id
            && matches!(evidence.state.as_str(), "pending" | "applied" | "discarded")
            && !evidence.reason.trim().is_empty()
            && op.api_version == "v2"
            && op.method == cx.request.method
            && op.path == cx.request.path
            && op.input == patch
            && op.submitted_body == intent.body,
    )?;
    let snapshot: Option<Version> = decode(evidence.snapshot.get())?;
    if let Some(snapshot) = snapshot {
        checked(
            snapshot.id == cx.current.id
                && snapshot.revision.0 > 0
                && snapshot.revision.0 < revision
                && snapshot.revision.0 >= intent.reviewed
                && (evidence.reason != "revision_conflict"
                    || snapshot.revision.0 > intent.reviewed),
        )?;
        Ok(snapshot.revision.0)
    } else {
        checked(evidence.reason != "revision_conflict")?;
        Ok(0)
    }
}
