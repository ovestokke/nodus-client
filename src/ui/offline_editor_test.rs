use super::*;

mod process;
mod sync;
use crate::store::journal::offline_editor::{CR, LF, OfflineEditor, READ_ONLY, REVIEWED};
use gpui::{
    Application, Bounds, ElementInputHandler, InputHandler as _, WindowOptions, point, size,
};
use gpui_component::Root;
use std::path::Path;
pub(super) use sync::SyncStatus;

fn open(
    cx: &mut App,
    root: &Path,
    initial: bool,
    generation: Option<i64>,
) -> gpui::WindowHandle<Root> {
    let (adapter, local) = OfflineEditor::open(&root.join("mirror"), initial).unwrap();
    mount(cx, root, adapter, local, generation)
}

fn mount(
    cx: &mut App,
    root: &Path,
    adapter: OfflineEditor,
    local: crate::store::journal::offline_editor::LocalView,
    generation: Option<i64>,
) -> gpui::WindowHandle<Root> {
    let mut lf_note = Sample::new(LF, &local.title, local.source);
    lf_note.reopened = local.generation.is_some();
    assert_eq!(local.generation, generation);
    let mut notes = vec![lf_note];
    if let Ok(cr) = adapter.cr_sample() {
        notes.push(Sample::new(CR, &cr.title, cr.text));
    }
    let notice = local.newer_cr.map(|(revision, source)| {
        notes.push(Sample::new("newer-cr", "Newer snapshot of LF note (read-only)", source));
        format!("Local draft is based on revision {}. Newer snapshot revision {revision} is read-only; open it separately from Notes.", local.base_revision)
    });
    let profile = Profile::open(root.join("recovery")).unwrap();
    cx.open_window(
        WindowOptions {
            app_id: Some("nodus-offline-journal-test".into()),
            ..Default::default()
        },
        move |window, cx| {
            window.set_window_title("Nodus Desktop · Isolated offline journal");
            let workspace = cx.new(|cx| {
                let mut view = Workspace::blank(window, cx);
                Workspace::guard_close(window, cx);
                view.library = Some((profile, notes));
                view.offline_snapshot_notice = if local.recovery { Some("Journal evidence could not be verified. Local source is read-only and can be exported; nothing will be sent.".into()) } else { notice };
                view.offline_recovery = local.recovery;
                view.offline_sync = local.sync_status.map(SyncStatus::Result);
                view.offline_editor = Some(adapter);
                view.open(0, window, cx, None);
                view
            });
            cx.new(|cx| Root::new(workspace, window, cx))
        },
    )
    .unwrap()
}

fn widget(view: &Workspace) -> ElementInputHandler<InputState> {
    ElementInputHandler::new(
        Bounds::new(point(px(0.), px(0.)), size(px(400.), px(300.))),
        view.document.as_ref().unwrap().input.clone().unwrap(),
    )
}

// The actual widget and its Change/observe subscribers run in native GPUI windows.
// The test supplies input-handler actions, not physical input or the OS clipboard.
#[test]
#[ignore = "requires a private Wayland display and fresh disposable profile"]
fn guarded_source_reopens_offline_journal_without_sending() {
    let display = std::env::var("NODUS_OFFLINE_TEST_WAYLAND")
        .expect("pass the private Wayland socket explicitly");
    assert!(
        Path::new(&display).is_absolute()
            && std::env::var("WAYLAND_DISPLAY").as_deref() == Ok(&display)
    );
    let root = tempfile::tempdir().unwrap();
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let finished = done.clone();
    Application::new().run(move |cx: &mut App| {
        gpui_component::init(cx);
        let window = open(cx, root.path(), true, None);
        cx.spawn(async move |cx| {
            let mut input = window
                .update(cx, |root, _, cx| {
                    let view = root.view().clone().downcast::<Workspace>().unwrap();
                    let view = view.read(cx);
                    assert!(view.message.starts_with("Confirmed snapshot (synthetic)"));
                    assert_eq!(view.document.as_ref().unwrap().committed.as_ref(), REVIEWED);
                    view.offline_editor
                        .as_ref()
                        .unwrap()
                        .verify(None, REVIEWED)
                        .unwrap();
                    widget(view)
                })
                .unwrap();
            window
                .update(cx, |_, window, cx| {
                    input.replace_text_in_range(Some(0..0), "First LF edit\n", window, cx)
                })
                .unwrap();
            let first = format!("First LF edit\n{REVIEWED}");
            window
                .update(cx, |root, window, cx| {
                    root.view()
                        .clone()
                        .downcast::<Workspace>()
                        .unwrap()
                        .update(cx, |view, cx| {
                            assert_eq!(view.message, "Unsaved changes");
                            assert!(view.save_task.is_some());
                            view.pick(1, window, cx); // flushes A before selecting read-only B
                            assert!(view.save_task.is_none());
                            let doc = view.document.as_ref().unwrap();
                            assert_eq!(doc.index, 1);
                            assert!(doc.input.is_none());
                            assert_eq!(doc.committed.as_ref(), READ_ONLY);
                            view.offline_editor
                                .as_ref()
                                .unwrap()
                                .verify(Some(1), &first)
                                .unwrap();
                        });
                })
                .unwrap();
            // Drive the old widget after unmounting it. Its notification must
            // not affect the new note, including after the old idle timeout.
            window
                .update(cx, |_, window, cx| {
                    input.replace_text_in_range(Some(0..0), "Detached widget", window, cx)
                })
                .unwrap();
            cx.background_executor()
                .timer(Duration::from_millis(780))
                .await;
            let mut input = window
                .update(cx, |root, window, cx| {
                    root.view()
                        .clone()
                        .downcast::<Workspace>()
                        .unwrap()
                        .update(cx, |view, cx| {
                            assert_eq!(
                                view.document.as_ref().unwrap().committed.as_ref(),
                                READ_ONLY
                            );
                            view.offline_editor
                                .as_ref()
                                .unwrap()
                                .verify(Some(1), &first)
                                .unwrap();
                            view.pick(0, window, cx);
                            assert_eq!(view.message, "Draft saved locally; not sent to the server");
                            view.insert_paste("ambiguous\nclipboard", window, cx); // text as delivered by the backend
                            assert!(
                                view.failed && view.message.starts_with("Multiline paste blocked")
                            );
                            assert_eq!(view.document.as_ref().unwrap().committed.as_ref(), first);
                            widget(view)
                        })
                })
                .unwrap();
            window
                .update(cx, |_, window, cx| {
                    input.replace_and_mark_text_in_range(Some(0..5), "ø", None, window, cx);
                    input.unmark_text(window, cx);
                })
                .unwrap();
            window
                .update(cx, |root, window, cx| {
                    root.view()
                        .clone()
                        .downcast::<Workspace>()
                        .unwrap()
                        .update(cx, |view, cx| {
                            assert!(view.document.as_ref().unwrap().blocked_edit);
                            assert!(!view.flush(window, cx)); // the shared window-close/Ctrl+S gate
                            view.pick(1, window, cx);
                            assert_eq!(view.document.as_ref().unwrap().index, 0);
                            view.offline_editor
                                .as_ref()
                                .unwrap()
                                .verify(Some(1), &first)
                                .unwrap();
                            view.recover(window, cx);
                            assert!(!view.document.as_ref().unwrap().blocked_edit);
                            assert_eq!(view.document.as_ref().unwrap().committed.as_ref(), first);
                        });
                })
                .unwrap();
            let exports = root.path().join("recovery/exports");
            let mut files = std::fs::read_dir(exports).unwrap();
            let attempt = files.next().unwrap().unwrap().path();
            assert!(files.next().is_none());
            assert_eq!(
                std::fs::read(attempt).unwrap(),
                format!("ø{}", &first[5..]).as_bytes()
            );
            let second = format!("Next\t  \n{first}");
            let mut latest = window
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
                    latest.replace_text_in_range(Some(0..0), "Next\t  \n", window, cx)
                })
                .unwrap();
            window
                .update(cx, |root, window, cx| {
                    root.view()
                        .clone()
                        .downcast::<Workspace>()
                        .unwrap()
                        .update(cx, |view, cx| {
                            let journal = view.offline_editor.as_ref().unwrap();
                            journal.verify(Some(1), &first).unwrap();
                            journal.advance_mirror_for_test().unwrap();
                            assert!(view.flush(window, cx));
                            assert_eq!(view.message, "Draft saved locally; not sent to the server");
                            view.offline_editor
                                .as_ref()
                                .unwrap()
                                .verify(Some(2), &second)
                                .unwrap();
                        });
                    window.remove_window();
                })
                .unwrap();
            let reopened = cx
                .update(|cx| open(cx, root.path(), false, Some(2)))
                .unwrap();
            let mut reopened_input = reopened
                .update(cx, |root, window, cx| {
                    root.view()
                        .clone()
                        .downcast::<Workspace>()
                        .unwrap()
                        .update(cx, |view, cx| {
                            let doc = view.document.as_ref().unwrap();
                            assert!(doc.input.is_some());
                            assert_eq!(
                                doc.input.as_ref().unwrap().read(cx).value().as_bytes(),
                                second.as_bytes()
                            );
                            assert_eq!(view.message, "Draft saved locally; not sent to the server");
                            view.offline_editor
                                .as_ref()
                                .unwrap()
                                .verify(Some(2), &second)
                                .unwrap();
                            assert!(view.flush(window, cx));
                            widget(view)
                        })
                })
                .unwrap();
            reopened
                .update(cx, |_, window, cx| {
                    reopened_input.replace_text_in_range(Some(0..0), "Reopened\n", window, cx)
                })
                .unwrap();
            reopened
                .update(cx, |root, window, cx| {
                    root.view()
                        .clone()
                        .downcast::<Workspace>()
                        .unwrap()
                        .update(cx, |view, cx| {
                            assert!(view.flush(window, cx));
                            view.offline_editor
                                .as_ref()
                                .unwrap()
                                .verify(Some(3), &format!("Reopened\n{second}"))
                                .unwrap();
                        });
                    window.remove_window();
                })
                .unwrap();
            assert!(!root.path().join("recovery/lf-note.draft").exists());
            finished.set(true);
            cx.update(|cx| cx.quit()).unwrap();
        })
        .detach();
    });
    assert!(done.get());
}
