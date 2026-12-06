//! Explicit synthetic-only sync control mounted in the real Workspace.
use super::*;
use crate::store::journal::offline_editor::SendResult;
use gpui_component::Disableable as _;

mod canonical;
mod web;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) enum SyncStatus {
    Sending,
    Result(SendResult),
    Paused { unknown: bool, message: String },
}

impl Workspace {
    pub(in crate::ui) fn offline_sync_controls(&self, cx: &Context<Self>) -> Option<Div> {
        if self.offline_recovery {
            return None;
        }
        if !self
            .offline_editor
            .as_ref()
            .is_some_and(OfflineEditor::sync_enabled)
            || !self.document.as_ref().is_some_and(|d| d.index == 0)
        {
            return None;
        }
        let (label, status) = match &self.offline_sync {
            Some(SyncStatus::Sending) => ("Sending…", "Contacting the isolated peer".into()),
            Some(SyncStatus::Result(SendResult::Unknown(generation))) => (
                "Retry exact save",
                format!(
                    "Generation {generation}: outcome unknown. Local text is safe; retry the same request."
                ),
            ),
            Some(SyncStatus::Result(SendResult::Confirmed {
                generation,
                revision,
                newer,
            })) => (
                "Submission complete",
                format!(
                    "Generation {generation} confirmed at revision {revision}.{}",
                    if *newer {
                        " Newer draft saved locally; not sent."
                    } else {
                        ""
                    }
                ),
            ),
            Some(SyncStatus::Result(SendResult::Review)) => (
                "Review required",
                "Conflict retained; this editor does not resolve it.".into(),
            ),
            Some(SyncStatus::Result(SendResult::Idle)) => {
                ("Send saved draft", "No pending draft to send.".into())
            }
            Some(SyncStatus::Paused {
                unknown: true,
                message,
            }) => (
                "Retry exact save",
                format!("Outcome still unknown. {message}"),
            ),
            Some(SyncStatus::Paused {
                unknown: false,
                message,
            }) => ("Try again", message.clone()),
            None => (
                "Reconnect and send",
                "Isolated HTTPS peer · No automatic sends".into(),
            ),
        };
        Some(
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap_2()
                .px_3()
                .py_1()
                .text_sm()
                .child(status)
                .child(
                    Button::new("offline-send")
                        .small()
                        .outline()
                        .label(label)
                        .disabled(matches!(
                            self.offline_sync,
                            Some(
                                SyncStatus::Sending
                                    | SyncStatus::Result(
                                        SendResult::Review | SendResult::Confirmed { .. }
                                    )
                            )
                        ))
                        .on_click(cx.listener(|view, _, window, cx| view.send_offline(window, cx))),
                ),
        )
    }

    fn send_offline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self
            .document
            .as_ref()
            .is_some_and(|d| d.index == 0 && d.input.is_some())
            || matches!(
                self.offline_sync,
                Some(
                    SyncStatus::Sending
                        | SyncStatus::Result(SendResult::Review | SendResult::Confirmed { .. })
                )
            )
            || !self.flush(window, cx)
        {
            return;
        }
        let Some(work) = self.offline_editor.as_ref().and_then(OfflineEditor::work) else {
            return;
        };
        let unknown = matches!(
            self.offline_sync,
            Some(
                SyncStatus::Result(SendResult::Unknown(_))
                    | SyncStatus::Paused { unknown: true, .. }
            )
        );
        self.offline_sync = Some(SyncStatus::Sending);
        let task = cx.background_executor().spawn(async move { work() });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                if let Ok(SendResult::Confirmed { newer: false, .. }) = &result
                    && view
                        .document
                        .as_ref()
                        .is_some_and(|d| d.index == 0 && !d.dirty && !d.blocked_edit)
                {
                    view.message = "Saved locally; server receipt confirmed";
                }
                view.offline_sync = Some(match result {
                    Ok(result) => SyncStatus::Result(result),
                    Err(error) => SyncStatus::Paused {
                        unknown,
                        message: error.to_string(),
                    },
                });
                // A receipt does not replace the widget, move focus or mark its
                // newer source clean. The local draft status stays separate.
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

#[test]
#[ignore = "use tests/isolated-journal.sh --editor with private Wayland and keyring"]
fn guarded_source_reconnect_exact_replay() {
    let base = std::path::PathBuf::from(std::env::var_os("NODUS_JOURNAL_TEST_DIR").unwrap());
    let private = std::env::var("NODUS_OFFLINE_TEST_WAYLAND").unwrap();
    assert!(
        Path::new(&private).is_absolute()
            && std::env::var("WAYLAND_DISPLAY").as_deref() == Ok(&private)
    );
    let phase = std::env::var("NODUS_EDITOR_SYNC_PHASE").unwrap();
    let prior = match phase.as_str() {
        "first" => None,
        "submit" => Some("first"),
        "retry" => Some("submit"),
        "confirmed" => Some("retry"),
        _ => panic!("invalid private phase"),
    };
    let first = phase == "first";
    let pid = std::process::id();
    let exited = base.join(format!("editor-{phase}.pid"));
    if let Some(prior) = prior {
        assert_ne!(
            std::fs::read_to_string(base.join(format!("editor-{prior}.pid")))
                .unwrap()
                .parse::<u32>()
                .unwrap(),
            pid
        );
    }
    let traffic_before = std::fs::read_to_string(base.join("http-count")).ok();
    let (adapter, local) =
        OfflineEditor::open_loopback(&base.join("mirror"), &base, first).unwrap();
    if first {
        std::fs::write(base.join("peer-offline"), []).unwrap();
    } else {
        assert_eq!(
            std::fs::read_to_string(base.join("http-count")).ok(),
            traffic_before
        );
        if phase == "submit" {
            adapter.enable_reply_fault().unwrap();
        }
    }
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let finished = done.clone();
    Application::new().run(move |cx: &mut App| {
        gpui_component::init(cx);
        let generation = match phase.as_str() {
            "first" => None,
            "submit" => Some(1),
            _ => Some(2),
        };
        let window = mount(cx, &base, adapter, local, generation);
        cx.spawn(async move |cx| {
            let source = format!("First native LF edit\n{REVIEWED}");
            let newer = format!("Second local edit\n{source}");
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
            if first {
                window
                    .update(cx, |_, window, cx| {
                        input.replace_text_in_range(
                            Some(0..0),
                            "First native LF edit\n",
                            window,
                            cx,
                        )
                    })
                    .unwrap();
                window
                    .update(cx, |root, window, cx| {
                        root.view().clone().downcast::<Workspace>().unwrap().update(
                            cx,
                            |view, cx| {
                                assert!(view.flush(window, cx));
                                assert_eq!(
                                    view.message,
                                    "Draft saved locally; not sent to the server"
                                );
                                view.offline_editor
                                    .as_ref()
                                    .unwrap()
                                    .verify_loopback(1, None, 2, &source, 0)
                                    .unwrap();
                            },
                        )
                    })
                    .unwrap();
                assert!(!base.join("mutations").exists() && !base.join("offline-hit").exists());
            } else {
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
                if phase == "submit" {
                    window
                        .update(cx, |root, _, cx| {
                            let root = root.view().clone().downcast::<Workspace>().unwrap();
                            let view = root.read(cx);
                            assert_eq!(
                                view.document
                                    .as_ref()
                                    .unwrap()
                                    .input
                                    .as_ref()
                                    .unwrap()
                                    .read(cx)
                                    .value()
                                    .as_ref(),
                                source
                            );
                            assert_eq!(view.message, "Draft saved locally; not sent to the server");
                            view.offline_editor
                                .as_ref()
                                .unwrap()
                                .verify_loopback(1, None, 2, &source, 0)
                                .unwrap();
                        })
                        .unwrap();
                    std::fs::remove_file(base.join("peer-offline")).unwrap();
                    send(cx); // same callback as the native Reconnect and send button
                    assert_eq!(
                        settled(window, cx).await,
                        SyncStatus::Result(SendResult::Unknown(1))
                    );
                    assert_eq!(
                        std::fs::read_to_string(base.join("mutations")).unwrap(),
                        "1"
                    );
                    window
                        .update(cx, |_, window, cx| {
                            input.replace_text_in_range(
                                Some(0..0),
                                "Second local edit\n",
                                window,
                                cx,
                            )
                        })
                        .unwrap();
                    window
                        .update(cx, |root, window, cx| {
                            root.view().clone().downcast::<Workspace>().unwrap().update(
                                cx,
                                |view, cx| {
                                    assert!(view.flush(window, cx));
                                    view.offline_editor
                                        .as_ref()
                                        .unwrap()
                                        .verify_loopback(2, None, 2, &newer, 1)
                                        .unwrap();
                                },
                            )
                        })
                        .unwrap();
                } else {
                    let expected = if phase == "retry" {
                        SendResult::Unknown(1)
                    } else {
                        SendResult::Confirmed {
                            generation: 1,
                            revision: 3,
                            newer: true,
                        }
                    };
                    window
                        .update(cx, |root, _, cx| {
                            let view = root.view().clone().downcast::<Workspace>().unwrap();
                            let view = view.read(cx);
                            assert_eq!(view.offline_sync, Some(SyncStatus::Result(expected)));
                            assert_eq!(
                                view.document
                                    .as_ref()
                                    .unwrap()
                                    .input
                                    .as_ref()
                                    .unwrap()
                                    .read(cx)
                                    .value()
                                    .as_ref(),
                                newer
                            );
                            let (confirmed, rev) = if phase == "retry" {
                                (None, 2)
                            } else {
                                (Some(1), 3)
                            };
                            view.offline_editor
                                .as_ref()
                                .unwrap()
                                .verify_loopback(2, confirmed, rev, &newer, 1)
                                .unwrap();
                        })
                        .unwrap();
                    assert_eq!(
                        std::fs::read_to_string(base.join("http-count")).ok(),
                        traffic_before
                    );
                    if phase == "retry" {
                        let restore = window
                            .update(cx, |root, _, cx| {
                                root.view()
                                    .clone()
                                    .downcast::<Workspace>()
                                    .unwrap()
                                    .read(cx)
                                    .offline_editor
                                    .as_ref()
                                    .unwrap()
                                    .replace_credential_for_test()
                                    .unwrap()
                            })
                            .unwrap();
                        send(cx);
                        let SyncStatus::Paused {
                            unknown: true,
                            message,
                        } = settled(window, cx).await
                        else {
                            panic!("replacement credential did not fence retry")
                        };
                        assert!(message.contains("Original credential"));
                        assert_eq!(
                            std::fs::read_to_string(base.join("http-count")).ok(),
                            traffic_before
                        );
                        restore().unwrap();
                        std::fs::write(base.join("other-realm"), []).unwrap();
                        send(cx);
                        let SyncStatus::Paused {
                            unknown: true,
                            message,
                        } = settled(window, cx).await
                        else {
                            panic!("realm change did not fence retry")
                        };
                        assert!(message.contains("realm changed"));
                        assert_eq!(std::fs::read_to_string(base.join("attempts")).unwrap(), "1");
                        std::fs::remove_file(base.join("other-realm")).unwrap();
                        send(cx);
                        assert_eq!(
                            settled(window, cx).await,
                            SyncStatus::Result(SendResult::Confirmed {
                                generation: 1,
                                revision: 3,
                                newer: true
                            })
                        );
                        window
                            .update(cx, |root, _, cx| {
                                let root = root.view().clone().downcast::<Workspace>().unwrap();
                                let view = root.read(cx);
                                assert_eq!(
                                    view.document
                                        .as_ref()
                                        .unwrap()
                                        .input
                                        .as_ref()
                                        .unwrap()
                                        .read(cx)
                                        .value()
                                        .as_ref(),
                                    newer
                                );
                                view.offline_editor
                                    .as_ref()
                                    .unwrap()
                                    .verify_loopback(2, Some(1), 3, &newer, 1)
                                    .unwrap();
                            })
                            .unwrap();
                        cx.background_executor()
                            .timer(Duration::from_millis(800))
                            .await;
                        assert_eq!(std::fs::read_to_string(base.join("attempts")).unwrap(), "2");
                        assert_eq!(
                            std::fs::read_to_string(base.join("mutations")).unwrap(),
                            "1"
                        );
                        assert_eq!(std::fs::read_to_string(base.join("revision")).unwrap(), "3");
                        assert_eq!(
                            std::fs::read(base.join("peer-source")).unwrap(),
                            source.as_bytes()
                        );
                    } else {
                        send(cx);
                        cx.background_executor()
                            .timer(Duration::from_millis(800))
                            .await;
                        assert_eq!(
                            std::fs::read_to_string(base.join("http-count")).ok(),
                            traffic_before
                        );
                    }
                }
            }
            assert!(!base.join("offline-hit").exists());
            window
                .update(cx, |_, window, _| window.remove_window())
                .unwrap();
            eprintln!("Private native editor process {pid}: {phase} passed.");
            finished.set(true);
            cx.update(|cx| cx.quit()).unwrap();
        })
        .detach();
    });
    assert!(done.get());
    std::fs::write(exited, pid.to_string()).unwrap();
}

async fn settled(window: gpui::WindowHandle<Root>, cx: &mut gpui::AsyncApp) -> SyncStatus {
    for _ in 0..280 {
        let status = window
            .update(cx, |root, _, cx| {
                root.view()
                    .clone()
                    .downcast::<Workspace>()
                    .unwrap()
                    .read(cx)
                    .offline_sync
                    .clone()
            })
            .unwrap();
        if let Some(status) = status.filter(|s| *s != SyncStatus::Sending) {
            return status;
        }
        cx.background_executor()
            .timer(Duration::from_millis(50))
            .await;
    }
    panic!("isolated native sync action did not settle");
}
