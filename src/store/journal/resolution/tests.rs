use super::*;
use crate::api::edits::BlockCode;
use serde_json::json;

fn scope() -> Scope {
    Scope {
        origin: "https://example.invalid".into(),
        device: "device".into(),
        realm: "realm".into(),
        credential_id: "token".into(),
    }
}

fn intent(choice: Choice) -> Intent {
    Intent {
        parent: "parent".into(),
        scope: scope(),
        choice,
        reviewed: 8,
        original_conflict_revision: 9,
        path: path("parent", choice),
        body: r#"{"deviceId":"device","requestId":"resolve","expectedRevision":"8"}"#.into(),
        decision: Decision::Pending,
        receipt: None,
        child_evidence: None,
    }
}

#[test]
fn resolution_receipts_require_matching_resource_and_fresh_revision() {
    let discard = intent(Choice::Discard);
    for (id, rev, state) in [
        ("parent", "8", "discarded"),
        ("parent", "9", "discarded"),
        ("other", "10", "discarded"),
        ("parent", "10", "applied"),
    ] {
        let raw = json!({"conflictId": id, "revision":rev, "state":state});
        assert!(resolution_receipt(200, raw.to_string().as_bytes(), "note", &discard).is_err());
    }
    let accepted = br#"{"conflictId":"parent","revision":"10","state":"discarded"}"#;
    assert_eq!(
        resolution_receipt(200, accepted, "note", &discard).unwrap(),
        Decision::Discarded
    );
    let apply = intent(Choice::Apply);
    for (id, rev) in [("note", "9"), ("other", "10")] {
        let raw = json!({"resourceId":id,"revision":rev,"resourceType":"note"});
        assert!(resolution_receipt(200, raw.to_string().as_bytes(), "note", &apply).is_err());
    }
    let changed =
        br#"{"error":"conflict","code":"durable_conflict","conflictId":"child","revision":"12"}"#;
    assert_eq!(
        resolution_receipt(409, changed, "note", &apply).unwrap(),
        Decision::Changed {
            child: "child".into(),
            revision: 12,
            reviewed_again: false
        }
    );
    let terminal = br#"{"error":"conflict","code":"terminal_conflict","conflictId":"parent"}"#;
    assert!(resolution_receipt(409, terminal, "note", &apply).is_err());
    assert_eq!(
        invalid_receipt(409, terminal).code,
        BlockCode::TerminalConflict
    );
    assert_eq!(
        invalid_receipt(409, br#"{"code":"idempotency_key_reuse"}"#).code,
        BlockCode::IdempotencyKeyReuse
    );
}

#[test]
fn child_evidence_must_explain_the_frozen_resolution() {
    let apply = intent(Choice::Apply);
    let path = "/api/v2/notes/note";
    let snapshot = |revision| json!({"id":"note","revision":revision,"kind":"text","state":"live","title":"Current","text":"Body","attachments":[]});
    let cx = Context { request: Frozen { request_id: "patch".into(), scope: scope(), generation: 1, base_revision: 7,
        method: "PATCH".into(), path: path.into(), body: br#"{"deviceId":"device","requestId":"patch","expectedRevision":"7","text":"Exact\r\n"}"#.to_vec(),
        submitted: Source { title:"Current".into(), text:"Exact\r\n".into() }, status: Some(409), receipt: None, blocked: false, block_detail: None,
        evidence: None, current: None }, id:"parent".into(), conflict_revision: 9,
        current: serde_json::from_value(snapshot("8")).unwrap(), should_apply: true, newer: false };
    let evidence = json!({"id":"child","parent":"parent","state":"pending","reason":"revision_conflict","snapshot":snapshot("11"),
        "operation":{"apiVersion":"v2","path":path,"method":"PATCH","submittedBody":apply.body,
            "input":{"deviceId":"device","requestId":"resolve","expectedRevision":"8","text":"Exact\r\n"}}});
    assert_eq!(
        check_child(&evidence.to_string(), "child", 12, &cx, &apply).unwrap(),
        11
    );
    for (pointer, bad) in [
        ("/id", json!("invented")),
        ("/parent", json!("other")),
        ("/state", json!("unknown")),
        ("/reason", json!("")),
        ("/operation/path", json!("/api/v2/notes/other")),
        ("/operation/input/text", json!("changed")),
        ("/operation/submittedBody", json!("{}")),
        ("/snapshot/revision", json!("12")),
        ("/snapshot/revision", json!("8")),
        ("/snapshot", json!(null)),
    ] {
        let mut altered = evidence.clone();
        *altered.pointer_mut(pointer).unwrap() = bad;
        assert!(
            check_child(&altered.to_string(), "child", 12, &cx, &apply).is_err(),
            "accepted mismatched {pointer}"
        );
    }
}
