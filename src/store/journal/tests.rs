use super::*;
use ureq::tls::{Certificate, RootCerts};

const NOTE: &str = "existing";
const BODY: &str = "\u{feff}Ålesund\r\nSketch\rTail\t  ";

fn source(title: &str, text: &str) -> Source {
    Source {
        title: title.into(),
        text: text.into(),
    }
}

fn protected(origin: &str, id: &str) -> Secret {
    Secret::Paired {
        origin: origin.into(),
        token: api::Credential {
            credential: format!("{id}.synthetic-only"),
            token_id: id.into(),
        },
    }
}

fn local_feed(mirror: &Mirror, origin: &str) {
    let before = mirror.status().unwrap();
    let page = mirror
        .client
        .lock()
        .unwrap()
        .changes(
            origin,
            "original.synthetic-only",
            before.cursor,
            before.until,
            5,
        )
        .unwrap();
    mirror.commit_page(&before, &page).unwrap();
}

fn read_draft(mirror: &Mirror) -> Draft {
    draft(&mirror.db().unwrap(), NOTE).unwrap().unwrap()
}

fn read_pending(mirror: &Mirror) -> Frozen {
    pending(&mirror.db().unwrap(), NOTE).unwrap().unwrap()
}

#[test]
#[ignore = "requires the fresh loopback HTTPS peer from tests/isolated-journal.sh"]
fn exact_replay_and_conflict() -> Result<()> {
    let fixture = PathBuf::from(std::env::var_os("NODUS_JOURNAL_TEST_DIR").ok_or_else(invalid)?);
    let origin = fs::read_to_string(fixture.join("origin"))?;
    // This entry cannot accept an external endpoint or an existing client store.
    let url = url::Url::parse(&origin)?;
    checked(
        url.host_str() == Some("127.0.0.1")
            && url.port().is_some()
            && api::origin(&origin)? == origin,
    )?;
    let local = tempfile::tempdir_in(&fixture)?;
    let root = local.path().join("profile");
    let pem = fs::read(fixture.join("ca.pem"))?;
    let open = || {
        let ca = Certificate::from_pem(&pem).unwrap();
        Mirror::open(&root, Client::with_roots(RootCerts::new_with_certs(&[ca])))
    };
    let mirror = open()?;
    mirror
        .db()?
        .execute(
            "UPDATE profile SET origin=?1,realm='first_realm',generation='original'",
            [&origin],
        )
        .map_err(db_error)?;
    local_feed(&mirror, &origin);
    let original = protected(&origin, "original");
    let journal = Journal::open(&mirror)?;
    // An editor must not start a proposal against a different revision than it reviewed.
    assert!(
        journal
            .edit(NOTE, EditBase::Snapshot(1), source("Initial", BODY))
            .is_err()
    );
    assert_eq!(
        journal.edit(NOTE, EditBase::Snapshot(2), source("Initial", BODY))?,
        1
    );
    assert_eq!(journal.step(NOTE, &original)?, Step::Uncertain);
    let frozen = read_pending(&mirror);
    assert_eq!(frozen.generation, 1);
    assert!(frozen.status.is_none());
    let patch: Patch = serde_json::from_slice(&frozen.body).unwrap();
    assert_eq!(patch.expected_revision, "2");
    assert_eq!(patch.text.as_deref(), Some(BODY));
    assert!(patch.title.is_none());
    assert_eq!(
        journal.edit(NOTE, EditBase::Draft(1), source("Typed later", BODY))?,
        2
    );
    assert!(
        journal
            .edit(NOTE, EditBase::Draft(1), source("Stale local editor", BODY))
            .is_err()
    );
    // A matching canonical snapshot is visible, but is not a save acknowledgment.
    local_feed(&mirror, &origin);
    assert_eq!(mirror.note(NOTE)?.unwrap().text, BODY);
    assert_eq!(read_draft(&mirror).confirmed_generation, None);
    drop(mirror);

    let mirror = open()?;
    let journal = Journal::open(&mirror)?;
    assert_eq!(read_pending(&mirror).body, frozen.body);
    assert_eq!(read_draft(&mirror).value.title, "Typed later");
    assert!(
        journal
            .step(NOTE, &protected(&origin, "replacement"))
            .unwrap_err()
            .to_string()
            .contains("Original credential")
    );
    let device = mirror.profile()?.device;
    mirror
        .db()?
        .execute("UPDATE profile SET device='other_device'", [])
        .map_err(db_error)?;
    assert!(journal.step(NOTE, &original).is_err());
    mirror
        .db()?
        .execute("UPDATE profile SET device=?1", [&device])
        .map_err(db_error)?;
    fs::write(fixture.join("replacement-realm"), [])?;
    assert!(
        journal
            .step(NOTE, &original)
            .unwrap_err()
            .to_string()
            .contains("realm changed")
    );
    fs::remove_file(fixture.join("replacement-realm"))?;
    assert_eq!(fs::read_to_string(fixture.join("patch-count"))?, "1");
    assert_eq!(
        journal.step(NOTE, &original)?,
        Step::Confirmed {
            generation: 1,
            revision: 3
        }
    );
    let draft = read_draft(&mirror);
    assert_eq!(
        (
            draft.generation,
            draft.confirmed_generation,
            draft.base_revision
        ),
        (2, Some(1), 3)
    );
    assert_eq!(draft.value.title, "Typed later");
    assert_eq!(draft.value.text, BODY);
    assert_eq!(draft.base.title, "Initial");
    assert_eq!(
        mirror
            .db()?
            .query_row(
                "SELECT status,receipt FROM edit_requests WHERE request_id=?1",
                [&frozen.request_id],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
            )
            .map_err(db_error)?,
        (
            200,
            br#"{"resourceType":"note","resourceId":"existing","revision":"3"}"#.to_vec()
        )
    );
    assert_eq!(
        journal.step(NOTE, &original)?,
        Step::Confirmed {
            generation: 2,
            revision: 4
        }
    );
    assert_eq!(journal.step(NOTE, &original)?, Step::Idle);

    // The server changes the note concurrently before evaluating this PATCH.
    // It returns a durable conflict, but the first evidence GET fails.
    assert_eq!(
        journal.edit(NOTE, EditBase::Draft(2), source("", "Local proposal\r\n"))?,
        3
    );
    assert!(journal.step(NOTE, &original).is_err());
    let conflict = read_pending(&mirror);
    assert_eq!(conflict.status, Some(409));
    assert!(conflict.evidence.is_none());
    assert_eq!(conflict.base_revision, 4);
    assert!(
        journal
            .edit(
                NOTE,
                EditBase::Snapshot(3),
                source("New session", "Not allowed")
            )
            .is_err()
    );
    assert_eq!(
        journal.edit(
            NOTE,
            EditBase::Draft(3),
            source("Next generation", "Local proposal\r\n")
        )?,
        4
    );
    drop(mirror);

    let mirror = open()?;
    let journal = Journal::open(&mirror)?;
    assert_eq!(journal.step(NOTE, &original)?, Step::Review);
    let retained = read_pending(&mirror);
    assert_eq!(retained.body, conflict.body);
    assert_eq!(retained.submitted.title, "");
    assert_eq!(retained.submitted.text, "Local proposal\r\n");
    let evidence: serde_json::Value = decode(retained.evidence.as_deref().unwrap())?;
    assert_eq!(evidence["reason"], "revision_conflict");
    assert_eq!(evidence["snapshot"]["revision"], "5");
    assert_eq!(
        evidence["snapshot"]["attachments"][0]["id"],
        "available-file"
    );
    let current: Note = decode(retained.current.as_deref().unwrap())?;
    assert_eq!(current.revision.0, 7);
    assert_eq!(current.text, "Remote edited again");
    assert_eq!(read_draft(&mirror).value.title, "Next generation");
    assert_eq!(read_draft(&mirror).confirmed_generation, Some(2));
    assert_eq!(journal.step(NOTE, &original)?, Step::Review);
    assert_eq!(fs::read_to_string(fixture.join("patch-count"))?, "4");
    assert_eq!(fs::read_to_string(fixture.join("accepted"))?, "2");

    // A real loopback 429 on the current-note GET after child evidence. The
    // chooser can retain its old view but may not send or authorize an apply.
    use resolution::{Choice, Decision, Resolver};
    let mirror = std::sync::Arc::new(mirror);
    let resolver = Resolver::new(mirror.clone(), NOTE.into())?;
    let get_secret = |_: &Profile| Ok(protected(&origin, "original"));
    assert!(matches!(
        resolver.resolve_with(Some((Choice::Apply, 7)), get_secret)?,
        Decision::Changed {
            reviewed_again: false,
            ..
        }
    ));
    let error = resolver.rereview_with(get_secret).unwrap_err();
    let hold = *error
        .downcast_ref::<api::RetryHold>()
        .expect("typed Retry-After");
    assert!(!hold.remaining().is_zero());
    let reads = fs::read_to_string(fixture.join("resolution-reads"))?;
    assert_eq!(reads, "3"); // capabilities, child evidence, and current-note GET
    assert!(
        resolver
            .rereview_with(get_secret)
            .unwrap_err()
            .is::<api::RetryHold>()
    );
    assert!(
        mirror
            .client
            .lock()
            .unwrap()
            .send_edit(
                ureq::http::Method::POST,
                &origin,
                "original.synthetic-only",
                "/api/v2/conflicts/save_conflict/apply",
                b"{}"
            )
            .err()
            .is_some_and(|err| err.is::<api::RetryHold>())
    );
    let old = resolver.review()?;
    assert_eq!(old.revision, 7);
    assert!(old.newer);
    assert!(
        resolver
            .resolve_with(Some((Choice::Apply, 7)), get_secret)
            .is_err()
    );
    assert_eq!(fs::read_to_string(fixture.join("resolution-reads"))?, reads);
    assert_eq!(fs::read_to_string(fixture.join("resolutions"))?, "1");
    std::thread::sleep(hold.remaining());
    resolver.rereview_with(get_secret)?;
    let latest = resolver.review()?;
    assert_eq!(latest.revision, 8);
    assert_eq!(latest.current.text, "Latest server body");
    assert!(matches!(
        latest.decision,
        Some(Decision::Changed {
            reviewed_again: true,
            ..
        })
    ));
    assert_eq!(fs::read_to_string(fixture.join("resolution-reads"))?, "5"); // cached child evidence; no replay
    assert!(
        resolver
            .resolve_with(Some((Choice::Apply, 7)), get_secret)
            .is_err()
    );
    assert_eq!(fs::read_to_string(fixture.join("resolutions"))?, "1");
    mirror.client.lock().unwrap().hide_next_patch_success();
    let error = resolver
        .resolve_with(Some((Choice::Apply, latest.revision)), get_secret)
        .unwrap_err();
    let hold = *error
        .downcast_ref::<api::RetryHold>()
        .expect("held resolution POST");
    assert_eq!(resolver.review()?.decision, Some(Decision::Pending));
    assert!(
        resolver
            .resolve_with(None, get_secret)
            .unwrap_err()
            .is::<api::RetryHold>()
    );
    assert_eq!(fs::read_to_string(fixture.join("resolutions"))?, "2");
    assert!(!fixture.join("resolution-committed").exists());
    while !hold.remaining().is_zero() {
        std::thread::sleep(hold.remaining());
    }
    // The first actual success is committed by the peer and hidden at the
    // client boundary. Pending now means unknown, not a live Retry-After hold.
    assert_eq!(resolver.resolve_with(None, get_secret)?, Decision::Pending);
    assert!(mirror.client.lock().unwrap().ready().is_ok());
    assert_eq!(fs::read_to_string(fixture.join("resolutions"))?, "3");
    assert_eq!(
        fs::read_to_string(fixture.join("resolution-committed"))?,
        "10"
    );
    assert_eq!(
        resolver.resolve_with(None, get_secret)?,
        Decision::Applied(10)
    );
    assert_eq!(fs::read_to_string(fixture.join("resolutions"))?, "4");
    assert_eq!(read_draft(&mirror).value.title, "Next generation");
    Ok(())
}

fn seeded_mirror(root: &Path) -> Result<Mirror> {
    let mirror = Mirror::open(root, Client::new())?;
    mirror.db()?.execute("UPDATE profile SET origin='https://example.invalid',realm='first_realm',generation='original'", []).map_err(db_error)?;
    advance(&mirror, "2", "Initial")?;
    Ok(mirror)
}

fn advance(mirror: &Mirror, revision: &str, text: &str) -> Result<()> {
    use super::super::tests::{note, page};
    mirror.commit_page(
        &mirror.status()?,
        &page(
            vec![note(revision, NOTE, text, "live")],
            revision,
            revision,
            false,
        ),
    )
}

const TITLE: &str = "Synthetic note";
const RECEIPT: &[u8] = br#"{"resourceType":"note","resourceId":"existing","revision":"3"}"#;

#[test]
fn fresh_reviewed_session_after_confirmation_and_reopen() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("profile");
    let mirror = seeded_mirror(&root)?;
    let journal = Journal::open(&mirror)?;
    let first = journal.edit(NOTE, EditBase::Snapshot(2), source(TITLE, "First edit"))?;
    let scope = Scope::bound(mirror.profile()?)?;
    let frozen = journal.freeze(NOTE, &scope)?.unwrap();
    assert!(
        journal
            .edit(NOTE, EditBase::Snapshot(2), source(TITLE, "Initial"))
            .is_err()
    );
    let result = validate_receipt(200, RECEIPT, NOTE, 2)?;
    journal.record(NOTE, &frozen, 200, RECEIPT, &result)?;
    // A cached feed can still lag behind our confirmed write.
    assert!(
        journal
            .edit(NOTE, EditBase::Snapshot(2), source(TITLE, "Initial"))
            .is_err()
    );
    advance(&mirror, "4", "Remote edit")?;
    drop(mirror);

    let mirror = Mirror::open(&root, Client::new())?;
    let journal = Journal::open(&mirror)?;
    let unchanged = journal.edit(NOTE, EditBase::Snapshot(4), source(TITLE, "Remote edit"))?;
    assert!(unchanged > first);
    assert_eq!(
        journal.edit(
            NOTE,
            EditBase::Draft(unchanged),
            source(TITLE, "Remote edit")
        )?,
        unchanged
    );
    assert!(
        journal
            .edit(NOTE, EditBase::Draft(first), source(TITLE, "Remote edit"))
            .is_err()
    );
    assert_eq!(
        journal.step(NOTE, &protected("https://example.invalid", "original"))?,
        Step::Idle
    );
    assert_eq!(read_draft(&mirror).confirmed_generation, Some(first));
    assert!(read_draft(&mirror).untouched);
    advance(&mirror, "5", "Second remote edit")?;
    let next = journal.edit(NOTE, EditBase::Snapshot(5), source(TITLE, "Follow-on edit"))?;
    assert!(next > unchanged);
    assert!(
        journal
            .edit(
                NOTE,
                EditBase::Draft(unchanged),
                source(TITLE, "Follow-on edit")
            )
            .is_err()
    );
    let reverted = journal.edit(
        NOTE,
        EditBase::Draft(next),
        source(TITLE, "Second remote edit"),
    )?;
    assert!(reverted > next);
    assert!(!read_draft(&mirror).untouched);
    // Same bytes as the base are not proof that this newer generation was confirmed.
    advance(&mirror, "6", "Third remote edit")?;
    assert!(
        journal
            .edit(
                NOTE,
                EditBase::Snapshot(6),
                source(TITLE, "Do not replace newer work")
            )
            .is_err()
    );
    assert_eq!(read_draft(&mirror).generation, reverted);
    // New edits in the same current session still freeze against its reviewed revision.
    let edited = journal.edit(
        NOTE,
        EditBase::Draft(reverted),
        source(TITLE, "Resume current draft"),
    )?;
    let next_frozen = journal.freeze(NOTE, &scope)?.unwrap();
    assert_eq!(
        (next_frozen.generation, next_frozen.base_revision),
        (edited, 5)
    );
    let retained: Vec<u8> = mirror
        .db()?
        .query_row(
            "SELECT receipt FROM edit_requests WHERE request_id=?1 AND status=200",
            [&frozen.request_id],
            |r| r.get(0),
        )
        .map_err(db_error)?;
    assert!(retained == RECEIPT);
    Ok(())
}

#[test]
fn blocked_attempts_reopen_for_review_without_receipts() -> Result<()> {
    use crate::api::edits::{BlockCode, rejected_status};
    let input = br#"{"code":"idempotency_key_reuse","error":"do not store this"}"#;
    let invalid = br#"{"code":"arbitrary echoed value"}"#;
    for (index, (block, code)) in [
        (invalid_receipt(409, input), BlockCode::IdempotencyKeyReuse),
        (rejected_status(400), BlockCode::Rejected),
        (rejected_status(413), BlockCode::RequestTooLarge),
        (invalid_receipt(200, invalid), BlockCode::UnreadableReply),
        (rejected_status(307), BlockCode::Redirect),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(block.code, code);
        let dir = tempfile::tempdir()?;
        let root = dir.path().join(format!("profile-{index}"));
        let mirror = seeded_mirror(&root)?;
        let journal = Journal::open(&mirror)?;
        journal.edit(NOTE, EditBase::Snapshot(2), source(TITLE, "Submitted"))?;
        let frozen = journal
            .freeze(NOTE, &Scope::bound(mirror.profile()?)?)?
            .unwrap();
        assert!(journal.block(&frozen, block).is_err());
        drop(mirror);
        let mirror = Mirror::open(&root, Client::new())?;
        let journal = Journal::open(&mirror)?;
        let retained = pending(&*mirror.db()?, NOTE)?.unwrap();
        assert_eq!(retained.block_detail, Some(block));
        assert!(
            retained.body == frozen.body && retained.receipt.is_none() && retained.status.is_none()
        );
        let error = journal
            .step(NOTE, &protected("https://example.invalid", "original"))
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("the request was retained and not sent")
        );
        let disk = fs::read(root.join("mirror.sqlite3"))?;
        for marker in [b"do not store this".as_slice(), b"arbitrary echoed value"] {
            assert!(!disk.windows(marker.len()).any(|data| data == marker));
        }
    }
    Ok(())
}

#[test]
fn receipts_must_match_the_operation() {
    for bytes in [
        br#"{"resourceType":"note","resourceId":"other","revision":"3"}"#.as_slice(),
        br#"{"resourceType":"tag","resourceId":"existing","revision":"3"}"#,
        br#"{"resourceType":"note","resourceId":"existing","revision":"2"}"#,
        br#"{"resourceType":"note","resourceId":"existing","revision":"03"}"#,
        br#"{"resourceType":"note","resourceId":"existing","revision":"3","revision":"4"}"#,
    ] {
        assert!(validate_receipt(200, bytes, NOTE, 2).is_err());
    }
    for code in [
        "idempotency_key_reuse",
        "terminal_conflict",
        "blob_not_ready",
    ] {
        let body =
            format!(r#"{{"error":"conflict","code":"{code}","conflictId":"fake","revision":"3"}}"#);
        assert!(validate_receipt(409, body.as_bytes(), NOTE, 2).is_err());
    }
}
