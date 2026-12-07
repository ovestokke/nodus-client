use super::*;
use gpui::{Application, Keystroke, WindowOptions};
use gpui_component::Root;

#[test]
#[ignore = "requires a private Wayland socket and fresh XDG config/data directories"]
fn enter_opens_the_current_search_result() {
    let socket = std::env::var("NODUS_SEARCH_TEST_SOCKET").expect("private socket required");
    assert!(std::path::Path::new(&socket).is_absolute());
    assert_eq!(
        std::env::var("WAYLAND_DISPLAY").as_deref(),
        Ok(socket.as_str())
    );
    assert!(std::env::var_os("NODUS_PROFILE_DIR").is_some());
    assert!(std::env::var_os("NODUS_MIRROR_DIR").is_none());
    let data = std::path::PathBuf::from(
        std::env::var_os("XDG_DATA_HOME").expect("private data directory"),
    );
    assert!(data.is_absolute() && data.is_dir() && !data.join("nodus-desktop-mirror").exists());
    let profile = tempfile::tempdir().unwrap();
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let finished = done.clone();
    Application::new().run(move |cx: &mut App| {
        gpui_component::init(cx);
        bind(cx);
        let window = cx
            .open_window(WindowOptions::default(), |window, cx| {
                let workspace = cx.new(|cx| {
                    let mut view = Workspace::blank(window, cx);
                    view.library = Some((
                        Profile::open(profile.path().join("samples")).unwrap(),
                        vec![
                            Sample::new("initial", "Initial note", "Initial source"),
                            Sample::new(
                                "zephyr",
                                "Zonal instrumentation — Zephyr uplink",
                                "Synthetic source",
                            ),
                        ],
                    ));
                    view.open(0, window, cx, None);
                    view
                });
                cx.new(|cx| Root::new(workspace, window, cx))
            })
            .unwrap();
        cx.spawn(async move |cx| {
            let untyped: gpui::AnyWindowHandle = window.into();
            let key = |cx: &mut gpui::AsyncApp, name: &str| {
                untyped
                    .update(cx, |_, window, cx| {
                        let stroke = Keystroke::parse(name).unwrap();
                        window.dispatch_keystroke(stroke, cx);
                    })
                    .unwrap()
            };
            let wait = cx.background_executor().clone();
            wait.timer(Duration::from_millis(120)).await;
            for (word, settings) in [("zphr", false), ("app", true)] {
                key(cx, "ctrl-k");
                for letter in word.chars() {
                    key(cx, &letter.to_string());
                }
                for _ in 0..50 {
                    if window
                        .update(cx, |root, _, cx| {
                            let view = root.view().clone().downcast::<Workspace>().unwrap();
                            let view = view.read(cx);
                            view.quick
                                && !view.searching
                                && view.query.read(cx).value().as_ref() == word
                                && !view.results.is_empty()
                        })
                        .unwrap()
                    {
                        break;
                    }
                    wait.timer(Duration::from_millis(20)).await;
                }
                window
                    .update(cx, |root, _, cx| {
                        let view = root.view().clone().downcast::<Workspace>().unwrap();
                        let view = view.read(cx);
                        assert!(view.quick && !view.searching && !view.results.is_empty());
                        assert_eq!(view.query.read(cx).value().as_ref(), word);
                    })
                    .unwrap();
                if !settings {
                    use gpui::ElementInputHandler;
                    use gpui::InputHandler as _;
                    let mut handler = window
                        .update(cx, |root, _, cx| {
                            let view = root.view().clone().downcast::<Workspace>().unwrap();
                            ElementInputHandler::new(
                                gpui::Bounds::default(),
                                view.read(cx).query.clone(),
                            )
                        })
                        .unwrap();
                    window
                        .update(cx, |_, window, cx| {
                            handler.replace_and_mark_text_in_range(
                                Some(0..0),
                                "x",
                                None,
                                window,
                                cx,
                            )
                        })
                        .unwrap();
                    key(cx, "enter");
                    window
                        .update(cx, |root, window, cx| {
                            let view = root.view().clone().downcast::<Workspace>().unwrap();
                            assert_eq!(view.read(cx).document.as_ref().unwrap().index, 0);
                            handler.unmark_text(window, cx);
                        })
                        .unwrap();
                    key(cx, "enter"); // Unmark did not publish Change: old rows are stale.
                    window
                        .update(cx, |root, _, cx| {
                            let view = root.view().clone().downcast::<Workspace>().unwrap();
                            assert_eq!(view.read(cx).document.as_ref().unwrap().index, 0);
                        })
                        .unwrap();
                    window
                        .update(cx, |_, window, cx| {
                            handler.replace_text_in_range(Some(0..1), "", window, cx)
                        })
                        .unwrap();
                    for _ in 0..50 {
                        if window
                            .update(cx, |root, _, cx| {
                                let view = root.view().clone().downcast::<Workspace>().unwrap();
                                !view.read(cx).searching && !view.read(cx).results.is_empty()
                            })
                            .unwrap()
                        {
                            break;
                        }
                        wait.timer(Duration::from_millis(20)).await;
                    }
                }
                key(cx, "enter");
                window
                    .update(cx, |root, _, cx| {
                        let view = root.view().clone().downcast::<Workspace>().unwrap();
                        let view = view.read(cx);
                        assert!(!view.quick, "Enter did not activate the result for {word}");
                        assert_eq!(view.settings.is_some(), settings);
                        assert_eq!(view.document.as_ref().unwrap().index, 1);
                        assert!(view.query.read(cx).value().is_empty());
                    })
                    .unwrap();
            }
            key(cx, "tab");
            key(cx, "tab");
            let control = window
                .update(cx, |root, window, cx| {
                    let view = root.view().clone().downcast::<Workspace>().unwrap();
                    let view = view.read(cx);
                    assert!(view.settings.is_some() && !view.quick);
                    let focused = window.focused(cx).expect("focused Settings control");
                    assert_ne!(focused, view.panel_focus);
                    focused
                })
                .unwrap();
            key(cx, "ctrl-k");
            key(cx, "escape");
            window
                .update(cx, |root, window, cx| {
                    let view = root.view().clone().downcast::<Workspace>().unwrap();
                    assert!(view.read(cx).settings.is_some() && !view.read(cx).quick);
                    assert!(control.is_focused(window));
                })
                .unwrap();
            key(cx, "escape");
            window
                .update(cx, |root, _, cx| {
                    let view = root.view().clone().downcast::<Workspace>().unwrap();
                    assert!(view.read(cx).settings.is_none());
                    assert!(!data.join("nodus-desktop-mirror").exists());
                })
                .unwrap();
            window
                .update(cx, |root, window, cx| {
                    root.view()
                        .clone()
                        .downcast::<Workspace>()
                        .unwrap()
                        .update(cx, |view, cx| {
                            view.switch(Mode::Preview, window, cx);
                            view.switch(Mode::Source, window, cx);
                            view.open(0, window, cx, None);
                            // Simulate a ranked hit whose cache disappeared before activation.
                            view.quick = true;
                            view.ranked_query.clear();
                            view.activate(
                                command_search::Target::Paired(
                                    crate::store::CacheScope::synthetic(),
                                    "missing".into(),
                                ),
                                window,
                                cx,
                            );
                        });
                })
                .unwrap();
            let load_result = |cx: &mut gpui::AsyncApp| {
                window
                    .update(cx, |root, _, cx| {
                        let view = root.view().clone().downcast::<Workspace>().unwrap();
                        view.read(cx)
                            .mirror
                            .as_ref()
                            .unwrap()
                            .read(cx)
                            .load_succeeded()
                    })
                    .unwrap()
            };
            for _ in 0..100 {
                if load_result(cx).is_some() {
                    break;
                }
                wait.timer(Duration::from_millis(20)).await;
            }
            assert_eq!(load_result(cx), Some(false));
            window
                .update(cx, |root, window, cx| {
                    root.view()
                        .clone()
                        .downcast::<Workspace>()
                        .unwrap()
                        .update(cx, |view, cx| {
                            assert!(
                                view.preview.is_none(),
                                "previous note's preview survived the switch"
                            );
                            assert!(!data.join("nodus-desktop-mirror").exists());
                            let library = view.mirror.clone().unwrap();
                            view.open_settings(settings::Page::Settings, window, cx);
                            view.open_mirror(window, cx);
                            assert!(
                                view.settings.is_none() && view.mirror.as_ref() == Some(&library)
                            );
                        });
                })
                .unwrap();
            for _ in 0..100 {
                if load_result(cx).is_some() {
                    break;
                }
                wait.timer(Duration::from_millis(20)).await;
            }
            assert_eq!(
                load_result(cx),
                Some(true),
                "explicit profile open did not recover"
            );
            assert!(data.join("nodus-desktop-mirror/mirror.sqlite3").is_file());
            window
                .update(cx, |root, window, cx| {
                    root.view()
                        .clone()
                        .downcast::<Workspace>()
                        .unwrap()
                        .update(cx, |view, cx| {
                            view.toggle_mirror(window, cx);
                            assert!(view.mirror.is_none());
                            assert_eq!(view.document.as_ref().unwrap().index, 0);
                        });
                })
                .unwrap();
            finished.set(true);
            cx.update(|cx| cx.quit()).unwrap();
        })
        .detach();
    });
    assert!(done.get());
}
