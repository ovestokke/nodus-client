use super::*;

#[test]
fn confirmed_base_ahead_of_mirror_requires_the_matching_frozen_receipt() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mirror = Mirror::open(&root.path().join("mirror"), Client::new())?;
    mirror.db()?.execute("UPDATE profile SET origin='https://127.0.0.1:9', realm='editor_fixture', generation='test'", []).map_err(db_error)?;
    apply_synthetic_feed(&mirror, 2, REVIEWED, true)?;
    let scope = editor_scope(&mirror, true)?;
    let journal = Journal::open(&mirror)?;
    journal.edit(
        LF,
        EditBase::Snapshot(2),
        Source {
            title: TITLE.into(),
            text: "Submitted\n".into(),
        },
    )?;
    let request = journal.freeze(LF, &scope)?.ok_or_else(invalid)?;
    journal.edit(
        LF,
        EditBase::Draft(1),
        Source {
            title: TITLE.into(),
            text: "Newer\n".into(),
        },
    )?;
    let receipt = br#"{"resourceType":"note","resourceId":"lf-note","revision":"3"}"#;
    let outcome = validate_receipt(200, receipt, LF, 2)?;
    journal.record(LF, &request, 200, receipt, &outcome)?;
    mirror
        .db()?
        .execute(
            "UPDATE edit_requests SET receipt=?1",
            [br#"{"resourceType":"note","resourceId":"lf-note","revision":"4"}"#.as_slice()],
        )
        .map_err(db_error)?;
    let (editor, view) = OfflineEditor::load(mirror, LF, true, None)?;
    assert!(view.recovery && view.sync_status.is_none());
    assert_eq!(view.source, "Newer\n");
    assert!(editor.work().is_none());
    Ok(())
}
