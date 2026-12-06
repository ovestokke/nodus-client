mod api;
mod editor;
mod platform;
mod store;
mod ui;

use std::time::Instant;

use gpui::{App, Application, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_component::Root;

fn main() {
    let launched = Instant::now();
    Application::new().run(move |cx: &mut App| {
        gpui_component::init(cx);
        ui::bind(cx);
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1040.), px(680.)), cx);
        cx.open_window(
            WindowOptions {
                app_id: Some("nodus-desktop".into()),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(360.), px(300.))),
                ..Default::default()
            },
            |window, cx| {
                window.set_window_title("Nodus Desktop");
                let workspace = cx.new(|cx| ui::Workspace::new(window, cx, launched));
                cx.new(|cx| Root::new(workspace, window, cx))
            },
        )
        .expect("could not open the Nodus Desktop window");
        cx.activate(true);
    });
}
