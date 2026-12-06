use super::*;
use gpui::{
    Application, Bounds, ElementInputHandler, InputHandler as _, WindowOptions, point, size,
};
use gpui_component::Root;

// Uses the pinned widget's real ElementInputHandler and the workspace's actual subscriptions.
// No system input method or clipboard is involved.
#[test]
#[ignore = "needs a Wayland session and a fresh NODUS_PROFILE_DIR"]
fn unmark_then_type_keeps_attempt_out_of_draft() {
    let path = std::path::PathBuf::from(
        std::env::var_os("NODUS_PROFILE_DIR").expect("set a fresh NODUS_PROFILE_DIR"),
    );
    assert!(!path.exists(), "use a fresh test profile");
    let completed = std::rc::Rc::new(std::cell::Cell::new(false));
    let ok = completed.clone();
    Application::new().run(move |cx: &mut App| {
        gpui_component::init(cx);
        let window = cx
            .open_window(
                WindowOptions {
                    app_id: Some("nodus-ime-test".into()),
                    ..Default::default()
                },
                |window, cx| {
                    let workspace = cx.new(|cx| Workspace::new(window, cx, Instant::now()));
                    cx.new(|cx| Root::new(workspace, window, cx))
                },
            )
            .unwrap();
        cx.spawn(async move |cx| {
            let (workspace, mut handler) = loop {
                let loaded = window
                    .update(cx, |root, window, cx| {
                        let workspace = root.view().clone().downcast::<Workspace>().unwrap();
                        if workspace.read(cx).document.is_none() {
                            return None;
                        }
                        let input = workspace.update(cx, |view, cx| {
                            view.pick(1, window, cx);
                            view.switch(Mode::Split, window, cx);
                            view.document.as_ref().unwrap().input.clone().unwrap()
                        });
                        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(320.), px(240.)));
                        Some((workspace, ElementInputHandler::new(bounds, input)))
                    })
                    .unwrap();
                if let Some(loaded) = loaded {
                    break loaded;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(20))
                    .await;
            };
            window
                .update(cx, |_, window, cx| {
                    handler.replace_text_in_range(Some(0..0), "aOLDz\n", window, cx)
                })
                .unwrap();
            let safe = window
                .update(cx, |_, _, cx| {
                    let view = workspace.read(cx);
                    let doc = view.document.as_ref().unwrap();
                    assert!(doc.committed.starts_with("aOLDz\n"));
                    assert!(view.save_task.is_some());
                    doc.committed.clone()
                })
                .unwrap();
            let changes = std::rc::Rc::new(std::cell::Cell::new(0));
            let _events = window
                .update(cx, |_, _, cx| {
                    let input = workspace
                        .read(cx)
                        .document
                        .as_ref()
                        .unwrap()
                        .input
                        .clone()
                        .unwrap();
                    let changes = changes.clone();
                    cx.subscribe(&input, move |_, _, event: &InputEvent, _| {
                        if matches!(event, InputEvent::Change) {
                            changes.set(changes.get() + 1);
                        }
                    })
                })
                .unwrap();
            window
                .update(cx, |_, window, cx| {
                    handler.replace_and_mark_text_in_range(Some(1..4), "ø", None, window, cx);
                    assert!(handler.marked_text_range(window, cx).is_some());
                    handler.unmark_text(window, cx);
                    assert!(handler.marked_text_range(window, cx).is_none());
                    let doc = workspace.read(cx).document.as_ref().unwrap();
                    assert!(
                        doc.input
                            .as_ref()
                            .unwrap()
                            .read(cx)
                            .value()
                            .starts_with("aøz\n")
                    );
                })
                .unwrap();
            window
                .update(cx, |_, window, cx| {
                    workspace.update(cx, |view, cx| {
                        assert_eq!(changes.get(), 0, "preedit and unmark emit no Change");
                        assert!(view.document.as_ref().unwrap().blocked_edit);
                        assert!(view.save_task.is_none());
                        assert!(!view.flush(window, cx)); // Ctrl+S and window-close share this gate.
                        view.switch(Mode::Preview, window, cx);
                        assert!(view.mode == Mode::Split);
                        view.pick(2, window, cx);
                        assert_eq!(view.document.as_ref().unwrap().index, 1);
                        assert!(!path.join("works-list.draft").exists());
                    })
                })
                .unwrap();
            window
                .update(cx, |_, window, cx| {
                    handler.replace_text_in_range(None, "!", window, cx)
                })
                .unwrap();
            window
                .update(cx, |_, window, cx| {
                    workspace.update(cx, |view, cx| {
                        let doc = view.document.as_ref().unwrap();
                        assert_eq!(changes.get(), 1, "later typing does emit a Change");
                        assert!(doc.blocked_edit);
                        assert_eq!(doc.committed, safe);
                        assert!(
                            doc.input
                                .as_ref()
                                .unwrap()
                                .read(cx)
                                .value()
                                .starts_with("aø!z\n")
                        );
                        // A file in place of the directory makes recovery fail even as root.
                        let exports = path.join("exports");
                        let parked = path.join("exports-parked");
                        std::fs::rename(&exports, &parked).unwrap();
                        std::fs::File::create_new(&exports).unwrap();
                        view.recover(window, cx);
                        assert!(!view.flush(window, cx)); // Closing must still be refused.
                        let doc = view.document.as_ref().unwrap();
                        assert!(doc.blocked_edit && doc.dirty);
                        assert_eq!(
                            doc.copy_source(),
                            Some(("Copy last safe source", safe.as_ref()))
                        );
                        assert_eq!(
                            doc.input.as_ref().unwrap().read(cx).value().as_ref(),
                            format!("aø!z{}", &safe[5..])
                        );
                        assert!(!path.join("works-list.draft").exists());
                        std::fs::rename(&exports, path.join("failed-destination")).unwrap();
                        std::fs::rename(parked, &exports).unwrap();
                        view.recover(window, cx);
                        assert!(!view.document.as_ref().unwrap().blocked_edit);
                        assert!(view.mode == Mode::Source);
                        assert_eq!(
                            std::fs::read(path.join("works-list.draft")).unwrap(),
                            safe.as_bytes()
                        );
                        let attempt = std::fs::read_dir(path.join("exports"))
                            .unwrap()
                            .next()
                            .unwrap()
                            .unwrap()
                            .path();
                        assert!(
                            attempt
                                .file_name()
                                .unwrap()
                                .to_str()
                                .unwrap()
                                .starts_with("works-list.attempt-")
                        );
                        assert_eq!(
                            std::fs::read(attempt).unwrap(),
                            format!("aø!z{}", &safe[5..]).as_bytes()
                        );
                    })
                })
                .unwrap();
            let new_input = window
                .update(cx, |_, _, cx| {
                    workspace
                        .read(cx)
                        .document
                        .as_ref()
                        .unwrap()
                        .input
                        .clone()
                        .unwrap()
                })
                .unwrap();
            let mut new_handler = ElementInputHandler::new(Bounds::default(), new_input);
            window
                .update(cx, |_, window, cx| {
                    new_handler.replace_text_in_range(Some(0..0), "resumed\n", window, cx)
                })
                .unwrap();
            window
                .update(cx, |_, window, cx| {
                    workspace.update(cx, |view, cx| {
                        assert!(view.save_task.is_some());
                        view.pick(2, window, cx);
                        assert_eq!(view.document.as_ref().unwrap().index, 2);
                        assert!(view.save_task.is_none());
                        assert_eq!(
                            std::fs::read(path.join("works-list.draft")).unwrap(),
                            format!("resumed\n{safe}").as_bytes()
                        );
                    })
                })
                .unwrap();
            ok.set(true);
            cx.update(|cx| cx.quit()).unwrap();
        })
        .detach();
    });
    assert!(completed.get());
}
