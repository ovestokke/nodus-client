//! Standalone local preferences surface, with reusable sections.
use super::{
    appearance::{self, Choice},
    workspace_chrome::{Chrome, Control},
    *,
};
use gpui_component::theme::ThemeMode;

#[derive(Clone, Copy)]
pub(super) enum Page {
    Settings,
    Appearance,
}

fn section(title: &'static str, hint: &'static str, colors: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .pb_5()
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(div().text_sm().text_color(rgb(colors.muted)).child(hint))
}

impl Workspace {
    pub(super) fn open_settings(
        &mut self,
        page: Page,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.flush(window, cx) {
            self.close_quick(window, cx);
            return;
        }
        self.reset_quick(window, cx);
        self.return_focus = None;
        self.settings = Some(page);
        self.panel_focus.focus(window);
        cx.notify();
    }

    pub(super) fn back_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
        self.reset_quick(window, cx);
        if self.mirror.is_none() && self.document.is_none() && !self.samples().is_empty() {
            self.open(0, window, cx, None);
        }
        self.restore_focus(window, cx);
        cx.notify();
    }

    pub(super) fn settings_pane(
        &self,
        chrome: Chrome,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let p = chrome.palette;
        let active = appearance::choice(cx);
        div()
            .id("settings-pane")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_4()
            .py_3()
            .child(
                div()
                    .mx_auto()
                    .max_w(px(620.))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(Control::new(
                                "settings-back",
                                "← Back",
                                chrome,
                                false,
                                cx.listener(|view, _, window, cx| view.back_settings(window, cx)),
                            ))
                            .child(
                                div()
                                    .text_size(px(24.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Settings"),
                            ),
                    )
                    .child(
                        section(
                            "Appearance",
                            "Applies to the entire app. Saved on this device.",
                            p,
                        )
                        .when(self.theme_failed, |el| {
                            el.child(
                                div().text_color(rgb(p.error)).child(
                                    "Applied for this session. Could not save the preference.",
                                ),
                            )
                        })
                        .children(Choice::ALL.into_iter().map(|choice| {
                            let preview =
                                choice.chrome(ThemeMode::from(window.appearance()).is_dark());
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .border_b_1()
                                .border_color(rgb(p.rule))
                                .pb_1()
                                .child(
                                    div()
                                        .flex()
                                        .gap_px()
                                        .flex_shrink_0()
                                        .border_1()
                                        .border_color(rgb(p.rule))
                                        .children(
                                            [
                                                preview.palette.panel,
                                                preview.palette.paper,
                                                preview.palette.accent,
                                            ]
                                            .map(|color| div().size(px(15.)).bg(rgb(color))),
                                        ),
                                )
                                .child(Control::new(
                                    choice.label(),
                                    choice.label(),
                                    chrome,
                                    active == choice,
                                    cx.listener(move |view, _, window, cx| {
                                        view.theme_failed =
                                            appearance::select(choice, window, cx).is_err();
                                        cx.notify();
                                    }),
                                ))
                                .when(active == choice, |el| {
                                    el.child(
                                        div().text_xs().text_color(rgb(p.muted)).child("Selected"),
                                    )
                                })
                        })),
                    )
                    .when(!self.isolated_offline(), |el| {
                        el.child(section("Paired library", "Browse locally cached notes or pair this desktop from the library.", p)
                            .child(div().flex().child(Control::new("settings-paired-library", "Open paired library", chrome, false,
                                cx.listener(|view, _, window, cx| view.open_mirror(window, cx))))))
                    }),
            )
    }
}
