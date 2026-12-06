use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{App, Application, WindowOptions};
use gpui_component::Root;

use super::super::{self as ui, Workspace};
use super::*;

#[test]
#[ignore = "Wayland, a fresh sample directory and a previously seeded synthetic mirror required"]
fn cached_read_only_workspace() {
    let sample = PathBuf::from(
        std::env::var_os("NODUS_PROFILE_DIR").expect("fresh sample directory required"),
    );
    assert!(sample.is_absolute() && !sample.exists());
    assert!(
        PathBuf::from(std::env::var_os("NODUS_MIRROR_DIR").expect("synthetic mirror required"))
            .join("mirror.sqlite3")
            .is_file()
    );
    let query = std::env::var("NODUS_F_NATIVE_QUERY").expect("synthetic search term");
    let finished = Rc::new(Cell::new(false));
    let observed = finished.clone();
    Application::new().run(move |cx: &mut App| {
        gpui_component::init(cx);
        ui::bind(cx);
        let window = cx
            .open_window(
                WindowOptions {
                    app_id: Some("nodus-mirror-test".into()),
                    ..Default::default()
                },
                |window, cx| {
                    let workspace = cx.new(|cx| Workspace::new(window, cx, Instant::now()));
                    cx.new(|cx| Root::new(workspace, window, cx))
                },
            )
            .unwrap();
        cx.spawn(async move |cx| {
            let mut opened_mirror = false;
            let mut ran_search = false;
            let mut opened_note = false;
            for _ in 0..100 {
                cx.background_executor()
                    .timer(Duration::from_millis(40))
                    .await;
                let done = window
                    .update(cx, |root, window, cx| {
                        let workspace = root.view().clone().downcast::<Workspace>().unwrap();
                        if !opened_mirror && workspace.read(cx).document.is_some() {
                            workspace.update(cx, |view, cx| view.toggle_mirror(window, cx));
                            opened_mirror = true;
                        }
                        let Some(library) = workspace.read(cx).mirror.clone() else {
                            return false;
                        };
                        library.update(cx, |library, cx| {
                            if !ran_search && library.status.as_ref().is_some_and(|s| s.bound) {
                                library.query.update(cx, |input, cx| {
                                    input.set_value(query.clone(), window, cx)
                                });
                                library.search(cx);
                                ran_search = true;
                            }
                            if ran_search && !opened_note && !library.searching {
                                let entry = library.hits.first().expect("synthetic search result");
                                library.open(entry.id.clone(), cx);
                                opened_note = true;
                            }
                            library.note.as_ref().is_some_and(|(note, _)| {
                                note.kind == Kind::Text && note.text.contains('\n')
                            })
                        })
                    })
                    .unwrap();
                if done {
                    // Allow the native surface to render the selected note across several frames.
                    cx.background_executor()
                        .timer(Duration::from_millis(650))
                        .await;
                    observed.set(true);
                    break;
                }
            }
            cx.update(|cx| cx.quit()).unwrap();
        })
        .detach();
    });
    assert!(finished.get(), "native cached note did not open");
    assert!(std::fs::read_dir(sample).unwrap().all(|entry| {
        entry
            .unwrap()
            .path()
            .extension()
            .is_none_or(|ext| ext != "draft")
    }));
}
