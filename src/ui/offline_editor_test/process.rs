use super::*;
use crate::store::journal::offline_editor::REMOTE_CR;
use serde_json::Value;

fn niri(args: &[&str]) -> Vec<u8> {
    let reply = std::process::Command::new("niri")
        .arg("msg")
        .args(args)
        .output()
        .unwrap();
    assert!(reply.status.success(), "private Niri command failed");
    reply.stdout
}

fn candidate_window() -> Option<u64> {
    let windows: Vec<Value> = serde_json::from_slice(&niri(&["--json", "windows"])).unwrap();
    if windows.is_empty() {
        return None;
    }
    assert_eq!(windows.len(), 1, "private compositor must be dedicated");
    let view = &windows[0];
    assert_eq!(view["app_id"], "nodus-offline-journal-test");
    assert_eq!(view["pid"].as_u64(), Some(u64::from(std::process::id())));
    view["id"].as_u64()
}

#[test]
#[ignore = "run both independent processes via tests/offline-editor-restart.sh"]
fn process_exit_and_restart() {
    let root = std::path::PathBuf::from(std::env::var_os("NODUS_OFFLINE_PROCESS_ROOT").unwrap());
    let phase = std::env::var("NODUS_OFFLINE_PROCESS_PHASE").unwrap();
    assert!(root.is_absolute() && matches!(phase.as_str(), "first" | "restart"));
    let display = std::path::PathBuf::from(std::env::var_os("NODUS_OFFLINE_TEST_WAYLAND").unwrap());
    let niri_socket = std::path::PathBuf::from(std::env::var_os("NIRI_SOCKET").unwrap());
    assert!(display.is_absolute() && display.parent() == niri_socket.parent());
    assert_eq!(
        std::env::var_os("WAYLAND_DISPLAY").as_deref(),
        Some(display.as_os_str())
    );
    assert!(candidate_window().is_none());
    let initial = phase == "first";
    let own_pid = std::process::id();
    if initial {
        assert!(!root.join("mirror").exists());
    } else {
        let first_pid: u32 = std::fs::read_to_string(root.join("first-exit.pid"))
            .unwrap()
            .parse()
            .unwrap();
        assert_ne!(first_pid, own_pid);
    }
    let marker = root.join("first-exit.pid");
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let checks = done.clone();
    Application::new().run(move |cx: &mut App| {
        gpui_component::init(cx);
        cx.on_window_closed(|cx| { if cx.windows().is_empty() { cx.quit(); } }).detach();
        let window = open(cx, &root, initial, (!initial).then_some(1));
        cx.spawn(async move |cx| {
            let delay = cx.background_executor().clone();
            let id = loop {
                if let Some(id) = candidate_window() { break id.to_string(); }
                delay.timer(Duration::from_millis(25)).await;
            };
            let source = format!("Process draft\n{REVIEWED}");
            let recovery = root.join("recovery/exports/lf-note.md");
            if initial {
                let mut input = window.update(cx, |root, _, cx| {
                    let workspace = root.view().clone().downcast::<Workspace>().unwrap();
                    let view = workspace.read(cx);
                    view.offline_editor.as_ref().unwrap().set_save_fault(true).unwrap();
                    widget(view)
                }).unwrap();
                window.update(cx, |_, window, cx| input.replace_text_in_range(Some(0..0), "Process draft\n", window, cx)).unwrap();
                niri(&["action", "close-window", "--id", &id]);
                // Wait specifically for the platform close callback to reject the write.
                loop {
                    if window.update(cx, |root, _, cx| root.view().clone().downcast::<Workspace>().unwrap().read(cx).message.starts_with("Draft not saved")).unwrap() { break; }
                    delay.timer(Duration::from_millis(20)).await;
                }
                window.update(cx, |root, window, cx| {
                    root.view().clone().downcast::<Workspace>().unwrap().update(cx, |view, cx| {
                        view.pick(1, window, cx);
                        let doc = view.document.as_ref().unwrap();
                        assert!(doc.index == 0 && doc.dirty);
                        assert_eq!(doc.committed.as_bytes(), source.as_bytes());
                        assert_eq!(doc.input.as_ref().unwrap().read(cx).value().as_bytes(), source.as_bytes());
                        view.offline_editor.as_ref().unwrap().verify(None, REVIEWED).unwrap();
                        view.export(window, cx);
                        assert!(view.message.contains("current edit was not saved"));
                        assert_eq!(std::fs::read(&recovery).unwrap(), source.as_bytes());
                        view.offline_editor.as_ref().unwrap().set_save_fault(false).unwrap();
                        assert!(view.flush(window, cx));
                        assert_eq!(view.message, "Draft saved locally; not sent to the server");
                        let adapter = view.offline_editor.as_ref().unwrap();
                        adapter.verify(Some(1), &source).unwrap();
                        adapter.advance_cr_for_test().unwrap();
                    });
                }).unwrap();
                eprintln!("PID {own_pid}: platform close and note switch refused failed SQLite save; exact export recovered, then generation 1 saved on base 2.");
            } else {
                let mut input = window.update(cx, |root, window, cx| {
                    root.view().clone().downcast::<Workspace>().unwrap().update(cx, |view, cx| {
                        assert_eq!(view.message, "Draft saved locally; not sent to the server");
                        let notice = view.offline_snapshot_notice().unwrap();
                        assert!(notice.contains("revision 2") && notice.contains("revision 4 is read-only"));
                        assert_eq!(view.document.as_ref().unwrap().input.as_ref().unwrap().read(cx).value().as_bytes(), source.as_bytes());
                        view.offline_editor.as_ref().unwrap().verify(Some(1), &source).unwrap();
                        view.pick(2, window, cx);
                        let remote = view.document.as_ref().unwrap();
                        assert_eq!(remote.index, 2);
                        assert!(remote.input.is_none());
                        assert_eq!(remote.committed.as_bytes(), REMOTE_CR.as_bytes());
                        view.pick(0, window, cx);
                        widget(view)
                    })
                }).unwrap();
                window.update(cx, |_, window, cx| input.replace_text_in_range(Some(0..0), "After restart\n", window, cx)).unwrap();
                window.update(cx, |root, window, cx| {
                    root.view().clone().downcast::<Workspace>().unwrap().update(cx, |view, cx| {
                        assert!(view.flush(window, cx));
                        view.offline_editor.as_ref().unwrap().verify(Some(2), &format!("After restart\n{source}")).unwrap();
                    });
                }).unwrap();
                eprintln!("PID {own_pid}: reopened exact generation 1/base 2, separately viewed CR revision 4, saved generation 2/base 2 with no receipt or queued request.");
            }
            assert_eq!(candidate_window().unwrap().to_string(), id);
            checks.set(true);
            niri(&["action", "close-window", "--id", &id]);
        }).detach();
    });
    assert!(done.get() && candidate_window().is_none());
    if initial {
        std::fs::write(marker, own_pid.to_string()).unwrap();
    }
    eprintln!("PID {own_pid}: clean platform close ({phase}).");
}
