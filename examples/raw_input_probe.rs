// Disposable native reproduction; deliberately has no draft or export path.
use gpui::{
    App, AppContext as _, Application, Context, Entity, IntoElement, Render, Window, WindowOptions,
};
use gpui_component::{
    Root,
    input::{Input, InputEvent, InputState},
};

struct Probe(Entity<InputState>);

impl Render for Probe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Input::new(&self.0).h_full()
    }
}

fn main() {
    Application::new().run(|cx: &mut App| {
        gpui_component::init(cx);
        cx.on_window_closed(|cx| cx.quit()).detach();
        cx.open_window(
            WindowOptions {
                app_id: Some("nodus-raw-probe".into()),
                ..Default::default()
            },
            |window, cx| {
                window.set_window_title("Nodus raw input probe");
                let source = "a\rb";
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .multi_line(true)
                        .default_value(source)
                });
                assert_eq!(input.read(cx).value().as_ref(), source);
                cx.subscribe(&input, |input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        let value = input.read(cx).value();
                        eprintln!("visible edit: {:?}", value.as_ref());
                    }
                })
                .detach();
                input.update(cx, |input, cx| input.focus(window, cx));
                let view = cx.new(|_| Probe(input));
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
        .unwrap();
        cx.activate(true);
    });
}
