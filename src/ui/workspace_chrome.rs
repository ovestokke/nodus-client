//! Presentation for the native sample workspace. No editor or library state.
use std::sync::{Arc, LazyLock};

use gpui::{
    App, ClickEvent, Div, ElementId, FontWeight, Image, ImageFormat, IntoElement, RenderOnce,
    SharedString, Window, div, img, prelude::*, px, rgb,
};
use gpui_component::theme::Theme;

use super::Palette;

pub(super) const COLUMN: f32 = 728.;

// The same mark as Nodus Web, embedded at build time; never loaded by URL.
static MARK: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        include_bytes!("assets/nodus-icon.png").to_vec(),
    ))
});

#[derive(Clone, Copy)]
pub(super) struct Chrome {
    pub palette: Palette,
    pub selected: u32,
    pub hover: u32,
}

impl Chrome {
    pub fn active(cx: &App) -> Self {
        super::appearance::choice(cx).chrome(Theme::global(cx).mode.is_dark())
    }
}

pub(super) fn mark(size: f32) -> impl IntoElement {
    img(MARK.clone()).size(px(size)).flex_shrink_0()
}

pub(super) fn column() -> Div {
    div().mx_auto().w_full().max_w(px(COLUMN)).min_w_0()
}

pub(super) fn title(title: String, split: bool, inset: f32, colors: Palette) -> Div {
    div()
        .flex_shrink_0()
        .px(px(inset))
        .pt(px(22.))
        .pb(px(15.))
        .child(
            div()
                .w_full()
                .when(!split, |el| el.mx_auto().max_w(px(COLUMN)))
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(28.))
                .line_height(px(34.))
                .text_color(rgb(colors.ink))
                .child(title),
        )
}

// A bounded, display-only excerpt from the actual Markdown. Never feeds edits.
pub(super) fn snippet(source: &str, title: &str) -> String {
    let mut first = None;
    for line in source.lines().take(32) {
        let text = line.trim_start_matches('\u{feff}').trim();
        let text = text.trim_start_matches(['#', '>', '-', '*']).trim_start();
        let text = text
            .strip_prefix("[ ] ")
            .or_else(|| text.strip_prefix("[x] "))
            .or_else(|| text.strip_prefix("[X] "))
            .unwrap_or(text);
        if text.is_empty() || text.starts_with("```") || text.starts_with('|') {
            continue;
        }
        first.get_or_insert(text);
        if !line
            .trim_start_matches('\u{feff}')
            .trim_start()
            .starts_with('#')
            && text != title
        {
            return text.chars().take(128).collect();
        }
    }
    first.map_or_else(
        || {
            if source.trim().is_empty() {
                "Empty note".into()
            } else {
                source
                    .trim_start_matches('\u{feff}')
                    .trim()
                    .chars()
                    .take(128)
                    .collect()
            }
        },
        |s| s.chars().take(128).collect(),
    )
}

type Click = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub(super) struct Control {
    id: ElementId,
    title: SharedString,
    detail: Option<String>,
    chrome: Chrome,
    selected: bool,
    on_click: Click,
    keep_focus: bool,
}

impl Control {
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        chrome: Chrome,
        selected: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            detail: None,
            chrome,
            selected,
            on_click: Box::new(on_click),
            keep_focus: false,
        }
    }

    pub fn detail(mut self, detail: String) -> Self {
        self.detail = Some(detail);
        self
    }

    pub fn keep_focus(mut self) -> Self {
        self.keep_focus = true;
        self
    }

    pub fn note(mut self, source: &str) -> Self {
        self.detail = Some(snippet(source, &self.title));
        self
    }
}

impl RenderOnce for Control {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = self.chrome.palette;
        let focus = window
            .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let row = self.detail.is_some();
        let selected = self.selected;
        let fill = self.chrome.selected;
        let hover = self.chrome.hover;
        div()
            .id(self.id)
            .relative()
            .when(!self.keep_focus, |el| el.track_focus(&focus.tab_stop(true)))
            .border_1()
            .border_color(gpui::rgba(0))
            .when(row, |el| el.w_full().min_w_0())
            .when(!row, |el| el.flex_shrink_0().rounded(px(4.)))
            .px(px(9.))
            .py(px(if row { 6. } else { 4. }))
            .text_size(px(13.))
            .line_height(px(18.))
            .when(selected, |el| el.bg(rgb(fill)))
            .hover(move |el| {
                if selected {
                    el.border_color(rgb(p.rule))
                } else {
                    el.bg(rgb(hover))
                }
            })
            .focus(move |el| el.border_color(rgb(p.accent)))
            .cursor_pointer()
            .when(self.keep_focus, |el| {
                el.on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                    window.prevent_default()
                })
            })
            .on_click(self.on_click)
            .when(selected && row, |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(5.))
                        .bottom(px(5.))
                        .w(px(2.))
                        .bg(rgb(p.accent)),
                )
            })
            .child(
                div()
                    .text_ellipsis()
                    .text_color(rgb(if selected && !row { p.accent } else { p.ink }))
                    .when(selected || row, |el| el.font_weight(FontWeight::MEDIUM))
                    .child(self.title),
            )
            .when_some(self.detail, |el, detail| {
                el.child(
                    div()
                        .text_ellipsis()
                        .text_size(px(12.))
                        .text_color(rgb(p.muted))
                        .child(detail),
                )
            })
    }
}
