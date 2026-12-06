//! Positive save only. Web verification is independent and is not simulated here.
use super::*;
use crate::store::journal::offline_editor::web;
use std::path::PathBuf;

#[test]
#[ignore = "explicit private handoff; run via tests/shared-web-editor.sh"]
fn designated_web_note_positive_save() {
    let input = PathBuf::from(std::env::var_os("NODUS_WEB_EDITOR_HANDOFF").unwrap());
    let run = PathBuf::from(std::env::var_os("NODUS_WEB_EDITOR_RUN").unwrap());
    let socket = PathBuf::from(std::env::var_os("NODUS_OFFLINE_TEST_WAYLAND").unwrap());
    assert!(
        socket.is_absolute()
            && std::env::var_os("WAYLAND_DISPLAY").as_deref() == Some(socket.as_os_str())
    );
    let phase = std::env::var("NODUS_EDITOR_SYNC_PHASE").unwrap();
    assert!(matches!(phase.as_str(), "offline" | "submit"));
    let initial = phase == "offline";
    let pid = std::process::id();
    if !initial {
        let prior = std::fs::read_to_string(run.join("offline.pid"))
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap();
        assert_ne!(prior, pid);
    }
    let (adapter, local, reviewed, base) = web::open(&input, &run, initial).unwrap();
    let expect = format!("Native offline edit — Ålesund\n\tField notes  \n\n{reviewed}");
    let exact_for_web = expect.clone();
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let finished = done.clone();
    Application::new().run(move |cx: &mut App| {
        gpui_component::init(cx);
        let window = mount(cx, &run, adapter, local, (!initial).then_some(1));
        cx.spawn(async move |cx| {
            if initial {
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
                        input.replace_text_in_range(
                            Some(0..0),
                            "Native offline edit — Ålesund\n\tField notes  \n\n",
                            window,
                            cx,
                        )
                    })
                    .unwrap();
            }
            window
                .update(cx, |root, window, cx| {
                    root.view()
                        .clone()
                        .downcast::<Workspace>()
                        .unwrap()
                        .update(cx, |view, cx| {
                            assert!(view.flush(window, cx));
                            assert_eq!(view.message, "Draft saved locally; not sent to the server");
                            assert_eq!(
                                view.document
                                    .as_ref()
                                    .unwrap()
                                    .input
                                    .as_ref()
                                    .unwrap()
                                    .read(cx)
                                    .value()
                                    .as_bytes(),
                                expect.as_bytes()
                            );
                            assert!(view.offline_sync.is_none());
                            view.offline_editor
                                .as_ref()
                                .unwrap()
                                .verify_network(1, None, base, &expect, 0, &reviewed)
                                .unwrap();
                            if !initial {
                                view.send_offline(window, cx);
                            } // exact native button callback
                        })
                })
                .unwrap();
            let receipt = if initial {
                None
            } else {
                let SyncStatus::Result(SendResult::Confirmed {
                    generation: 1,
                    revision,
                    newer: false,
                }) = settled(window, cx).await
                else {
                    panic!("Explicit positive save did not confirm; retained profile, no retry.");
                };
                window
                    .update(cx, |root, _, cx| {
                        let view = root.view().clone().downcast::<Workspace>().unwrap();
                        let view = view.read(cx);
                        assert_eq!(view.message, "Saved locally; server receipt confirmed");
                        view.offline_editor
                            .as_ref()
                            .unwrap()
                            .verify_network(1, Some(1), revision, &expect, 1, &reviewed)
                            .unwrap();
                    })
                    .unwrap();
                Some(revision)
            };
            window
                .update(cx, |_, window, _| window.remove_window())
                .unwrap();
            finished.set(Some(receipt));
            cx.update(|cx| cx.quit()).unwrap();
        })
        .detach();
    });
    let receipt = done.get().expect("native phase did not finish");
    let run = PathBuf::from(std::env::var_os("NODUS_WEB_EDITOR_RUN").unwrap());
    if let Some(revision) = receipt {
        // Expected exact source is for local comparison by the Web observer;
        // keep it in the private run folder and do not print it.
        web::private_output(&run, "expected-web-source.md", exact_for_web.as_bytes()).unwrap();
        web::private_output(&run, "receipt-revision", format!("{revision}\n").as_bytes()).unwrap();
        eprintln!(
            "PID {pid}: explicit native save confirmed revision {revision}; independent Web observation pending."
        );
    } else {
        web::private_output(&run, "offline.pid", format!("{pid}\n").as_bytes()).unwrap();
        eprintln!(
            "PID {pid}: guarded offline draft saved and closed at reviewed revision {base}; no request frozen."
        );
    }
}
