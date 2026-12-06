use super::*;
use crate::store::journal::offline_editor::canonical::Fixture;
use std::path::PathBuf;

#[test]
#[ignore = "owner-coordinated fresh fixture only; run via tests/canonical-journal.sh --editor"]
fn canonical_native_lf_roundtrip() {
    let base = PathBuf::from(std::env::var_os("NODUS_F_LOCAL_DIR").unwrap());
    let socket = PathBuf::from(std::env::var_os("NODUS_OFFLINE_TEST_WAYLAND").unwrap());
    assert!(
        socket.is_absolute()
            && std::env::var_os("WAYLAND_DISPLAY").as_deref() == Some(socket.as_os_str())
    );
    let phase = std::env::var("NODUS_EDITOR_SYNC_PHASE").unwrap();
    let (generation, prior, attempts) = match phase.as_str() {
        "first" => (None, None, 0),
        "submit" => (Some(1), Some("first"), 0),
        "retry" => (Some(2), Some("submit"), 1),
        "confirmed" => (Some(2), Some("retry"), 2),
        _ => panic!("invalid native acceptance phase"),
    };
    let pid = std::process::id();
    if let Some(prior) = prior {
        assert_ne!(
            std::fs::read_to_string(base.join(format!("canonical-{prior}.pid")))
                .unwrap()
                .parse::<u32>()
                .unwrap(),
            pid
        );
    }
    let fixture = Fixture::from_env().unwrap();
    let read_checkpoint = base.join("editor-read-count");
    let pre_open = prior.map(|_| {
        let observed = fixture.read_count().unwrap();
        assert_eq!(
            std::fs::read_to_string(&read_checkpoint)
                .unwrap()
                .parse::<usize>()
                .unwrap(),
            observed
        );
        observed
    });
    let (adapter, local, anchor) = fixture.open(&base, prior.is_none()).unwrap();
    if phase == "submit" {
        adapter.enable_reply_fault().unwrap();
    }
    // Initial provisioning requires HTTPS. Starting here the only desktop HTTP
    // is from explicit send/retry actions. Sanitized GET counts and PATCH attempts
    // bracket editing and the process boundaries; CLI checks are separate reads.
    let reads = fixture.read_count().unwrap();
    assert!(pre_open.is_none_or(|before| before == reads));
    fixture.verify_attempts(&anchor, attempts).unwrap();
    let original_revision = anchor.revision();
    let reviewed = fixture.reviewed_source(&anchor).to_owned();
    let first_prefix = "Native LF round trip — Ålesund\n\tField log  \n\n";
    let newer_prefix = "Newer local typing — ø\n";
    let first = format!("{first_prefix}{reviewed}");
    let newer = format!("{newer_prefix}{first}");
    let receipt_file = base.join("observed-commit-revision");
    let committed_revision = matches!(phase.as_str(), "retry" | "confirmed").then(|| {
        std::fs::read_to_string(&receipt_file)
            .unwrap()
            .parse::<i64>()
            .unwrap()
    });
    let phase_after = phase.clone();
    let first_after = first.clone();
    let eof = base.join(format!("canonical-{phase}.pid"));
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let finished = done.clone();
    Application::new().run(move |cx: &mut App| {
        gpui_component::init(cx);
        let window = mount(cx, &base, adapter, local, generation);
        cx.spawn(async move |cx| {
            let verify_editor = |cx: &mut gpui::AsyncApp,
                                 source: &str,
                                 status: Option<SendResult>,
                                 generation,
                                 confirmed,
                                 revision,
                                 requests| {
                window
                    .update(cx, |root, _, cx| {
                        let view = root.view().clone().downcast::<Workspace>().unwrap();
                        let view = view.read(cx);
                        let document = view.document.as_ref().unwrap();
                        assert_eq!(
                            document.input.as_ref().unwrap().read(cx).value().as_bytes(),
                            source.as_bytes()
                        );
                        assert_eq!(view.offline_sync, status.map(SyncStatus::Result));
                        view.offline_editor
                            .as_ref()
                            .unwrap()
                            .verify_network(
                                generation, confirmed, revision, source, requests, &reviewed,
                            )
                            .unwrap();
                    })
                    .unwrap();
            };
            let type_and_save = |cx: &mut gpui::AsyncApp, text: &str| {
                let mut input = window
                    .update(cx, |root, _, cx| {
                        widget(
                            root.view()
                                .clone()
                                .downcast::<Workspace>()
                                .unwrap()
                                .read(cx),
                        )
                    })
                    .unwrap();
                window
                    .update(cx, |_, window, cx| {
                        input.replace_text_in_range(Some(0..0), text, window, cx)
                    })
                    .unwrap();
                window
                    .update(cx, |root, window, cx| {
                        root.view()
                            .clone()
                            .downcast::<Workspace>()
                            .unwrap()
                            .update(cx, |view, cx| assert!(view.flush(window, cx)))
                    })
                    .unwrap();
            };
            let send = |cx: &mut gpui::AsyncApp| {
                window
                    .update(cx, |root, window, cx| {
                        root.view()
                            .clone()
                            .downcast::<Workspace>()
                            .unwrap()
                            .update(cx, |view, cx| view.send_offline(window, cx))
                    })
                    .unwrap()
            };
            match phase.as_str() {
                "first" => {
                    type_and_save(cx, first_prefix);
                    verify_editor(cx, &first, None, 1, None, original_revision, 0);
                }
                "submit" => {
                    verify_editor(cx, &first, None, 1, None, original_revision, 0);
                    send(cx);
                    assert_eq!(
                        settled(window, cx).await,
                        SyncStatus::Result(SendResult::Unknown(1))
                    );
                    type_and_save(cx, newer_prefix);
                    verify_editor(
                        cx,
                        &newer,
                        Some(SendResult::Unknown(1)),
                        2,
                        None,
                        original_revision,
                        1,
                    );
                }
                "retry" => {
                    verify_editor(
                        cx,
                        &newer,
                        Some(SendResult::Unknown(1)),
                        2,
                        None,
                        original_revision,
                        1,
                    );
                    send(cx);
                    let revision = committed_revision.unwrap();
                    let confirmed = SendResult::Confirmed {
                        generation: 1,
                        revision,
                        newer: true,
                    };
                    assert_eq!(settled(window, cx).await, SyncStatus::Result(confirmed));
                    verify_editor(cx, &newer, Some(confirmed), 2, Some(1), revision, 1);
                }
                "confirmed" => {
                    let revision = committed_revision.unwrap();
                    let confirmed = SendResult::Confirmed {
                        generation: 1,
                        revision,
                        newer: true,
                    };
                    verify_editor(cx, &newer, Some(confirmed), 2, Some(1), revision, 1);
                    cx.background_executor()
                        .timer(Duration::from_millis(800))
                        .await;
                }
                _ => unreachable!(),
            }
            window
                .update(cx, |_, window, _| window.remove_window())
                .unwrap();
            eprintln!("Canonical private native editor PID {pid}: {phase} passed.");
            finished.set(true);
            cx.update(|cx| cx.quit()).unwrap();
        })
        .detach();
    });
    assert!(done.get());
    let sent = matches!(phase_after.as_str(), "submit" | "retry");
    assert_eq!(fixture.read_count().unwrap(), reads + usize::from(sent));
    fixture
        .verify_attempts(&anchor, attempts + usize::from(sent))
        .unwrap();
    if phase_after == "submit" {
        let rev = fixture
            .verify_commit(&anchor, "after_submit", &first_after, None)
            .unwrap();
        std::fs::write(receipt_file, rev.to_string()).unwrap();
        eprintln!(
            "Independent CLI verified first-generation exact commit {original_revision} → {rev}; editor exited outcome unknown."
        );
    } else if phase_after == "retry" {
        let revision = committed_revision.unwrap();
        fixture
            .verify_commit(&anchor, "after_replay", &first_after, Some(revision))
            .unwrap();
        eprintln!(
            "Independent CLI revision stayed {revision}; two canonical 200 attempts matched path/device/request/body digest."
        );
    }
    std::fs::write(read_checkpoint, fixture.read_count().unwrap().to_string()).unwrap();
    std::fs::write(eof, pid.to_string()).unwrap();
}
