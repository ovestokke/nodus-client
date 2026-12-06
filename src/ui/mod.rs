#[cfg(test)]
pub(crate) mod conflicts;
#[cfg(test)]
mod ime_test;
mod mirror;
#[cfg(test)]
mod offline_editor_test;
mod preview;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    App, AppContext as _, ClipboardItem, Context, Div, Entity, EntityInputHandler, FocusHandle,
    Focusable as _, FontWeight, KeyBinding, ScrollHandle, SharedString, Subscription, Task, Window,
    actions, div, prelude::*, px, rgb,
};
use gpui_component::{
    Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState, Paste},
    theme::{Theme, ThemeMode},
};

use crate::editor::{self, Profile, Sample};

#[derive(Clone, Copy)]
pub(super) struct Palette {
    paper: u32,
    panel: u32,
    rule: u32,
    ink: u32,
    muted: u32,
    accent: u32,
    error: u32,
}

impl Palette {
    fn active(cx: &App) -> Self {
        if Theme::global(cx).mode.is_dark() {
            Self {
                paper: 0x20241f,
                panel: 0x282e29,
                rule: 0x414943,
                ink: 0xf1f2e9,
                muted: 0xb6c0b6,
                accent: 0x8bd3bc,
                error: 0xffb39e,
            }
        } else {
            Self {
                paper: 0xfbfaf6,
                panel: 0xf0f2ec,
                rule: 0xdaddd3,
                ink: 0x222a25,
                muted: 0x535e55,
                accent: 0x1b6e66,
                error: 0x9c3222,
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Source,
    Preview,
    Split,
}

actions!(
    workspace,
    [
        QuickOpen,
        CancelOpen,
        NextResult,
        PreviousResult,
        ToggleExplorer,
        Source,
        Preview,
        Split,
        SaveDraft,
        ExportSource,
        RecoverAttempt,
        ToggleMirror,
        ToggleAppearance
    ]
);

pub fn bind(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-o", QuickOpen, Some("Nodus")),
        KeyBinding::new("ctrl-b", ToggleExplorer, Some("Nodus")),
        KeyBinding::new("ctrl-1", Source, Some("Nodus")),
        KeyBinding::new("ctrl-2", Preview, Some("Nodus")),
        KeyBinding::new("ctrl-3", Split, Some("Nodus")),
        KeyBinding::new("ctrl-s", SaveDraft, Some("Nodus")),
        KeyBinding::new("ctrl-alt-e", ExportSource, Some("Nodus")),
        KeyBinding::new("ctrl-alt-r", RecoverAttempt, Some("Nodus")),
        KeyBinding::new("esc", CancelOpen, Some("NodusQuick > Input")),
        KeyBinding::new("up", PreviousResult, Some("NodusQuick > Input")),
        KeyBinding::new("down", NextResult, Some("NodusQuick > Input")),
        KeyBinding::new("ctrl-alt-l", ToggleAppearance, Some("Nodus")),
        KeyBinding::new("ctrl-shift-o", ToggleMirror, Some("Nodus")),
    ]);
}

struct Document {
    index: usize,
    input: Option<Entity<InputState>>,
    committed: Arc<str>,
    dirty: bool,
    blocked_edit: bool,
    _events: Vec<Subscription>,
}

impl Document {
    fn copy_source(&self) -> Option<(&'static str, &str)> {
        if self.blocked_edit {
            Some(("Copy last safe source", &self.committed))
        } else if self.input.is_none() {
            Some(("Copy source", &self.committed))
        } else {
            None
        }
    }
}

pub struct Workspace {
    mirror: Option<Entity<mirror::Library>>,
    library: Option<(Profile, Vec<Sample>)>,
    #[cfg(test)]
    offline_editor: Option<crate::store::journal::offline_editor::OfflineEditor>,
    #[cfg(test)]
    offline_snapshot_notice: Option<String>,
    #[cfg(test)]
    offline_sync: Option<offline_editor_test::SyncStatus>,
    #[cfg(test)]
    offline_recovery: bool,
    load_error: bool,
    document: Option<Document>,
    mode: Mode,
    explorer: bool,
    quick: bool,
    query: Entity<InputState>,
    results: Vec<usize>,
    result: usize,
    searching: bool,
    panel_focus: FocusHandle,
    explorer_scroll: ScrollHandle,
    preview_scroll: ScrollHandle,
    preview: Option<preview::Preview>,
    preview_task: Option<Task<()>>,
    search_task: Option<Task<()>>,
    save_task: Option<Task<()>>,
    message: &'static str,
    failed: bool,
    benchmark: bool,
}

impl Workspace {
    fn blank(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query =
            cx.new(|cx| InputState::new(window, cx).placeholder("Find a note by title or text"));
        let panel_focus = cx.focus_handle();
        panel_focus.focus(window);
        cx.subscribe_in(&query, window, |this, _, event, window, cx| match event {
            InputEvent::Change if this.quick => this.search(cx),
            InputEvent::PressEnter { .. } if this.quick && !this.searching => {
                if let Some(index) = this.results.get(this.result).copied() {
                    this.pick(index, window, cx);
                }
            }
            _ => (),
        })
        .detach();
        cx.observe_window_bounds(window, |_, _, cx| cx.notify())
            .detach();
        Self::guard_close(window, cx);
        Self {
            mirror: None,
            library: None,
            #[cfg(test)]
            offline_editor: None,
            #[cfg(test)]
            offline_snapshot_notice: None,
            #[cfg(test)]
            offline_sync: None,
            #[cfg(test)]
            offline_recovery: false,
            load_error: false,
            document: None,
            mode: Mode::Source,
            explorer: true,
            quick: false,
            query,
            results: vec![],
            result: 0,
            searching: false,
            panel_focus,
            explorer_scroll: ScrollHandle::new(),
            preview_scroll: ScrollHandle::new(),
            preview: None,
            preview_task: None,
            search_task: None,
            save_task: None,
            message: "",
            failed: false,
            benchmark: false,
        }
    }

    fn guard_close(window: &mut Window, cx: &mut Context<Self>) {
        let me = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            me.update(cx, |view, cx| view.flush(window, cx))
                .unwrap_or(true)
        });
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>, launched: Instant) -> Self {
        let mut view = Self::blank(window, cx);
        view.benchmark = std::env::var_os("NODUS_BENCHMARK").is_some();
        let load = cx.background_executor().spawn(async { editor::load() });
        cx.spawn_in(window, async move |this, cx| {
            let result = load.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(library) => {
                        this.library = Some(library);
                        if this.mirror.is_none() && !this.samples().is_empty() {
                            this.open(0, window, cx, Some(("launch-to-editable", launched)));
                        }
                    }
                    Err(error) => {
                        eprintln!("Sample profile unavailable: {}", error.root_cause());
                        this.load_error = true;
                    }
                }
                cx.notify();
            });
        })
        .detach();
        view
    }

    fn offline_snapshot_notice(&self) -> Option<&str> {
        #[cfg(test)]
        return self.offline_snapshot_notice.as_deref();
        #[cfg(not(test))]
        None
    }

    fn isolated_offline(&self) -> bool {
        #[cfg(test)]
        if self.offline_editor.is_some() {
            return true;
        }
        false
    }

    fn samples(&self) -> &[Sample] {
        self.library.as_ref().map_or(&[], |(_, notes)| notes)
    }

    fn open(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
        timing: Option<(&'static str, Instant)>,
    ) {
        self.save_task = None;
        let note = &self.samples()[index];
        let source = note.source.clone();
        #[cfg(test)]
        let readonly = index == 0 && self.offline_recovery;
        #[cfg(not(test))]
        let readonly = false;
        let input = (!readonly)
            .then(|| Self::source_input(&source, window, cx))
            .flatten();
        self.message = if input.is_none() {
            "Exact source available to export"
        } else if note.reopened && self.isolated_offline() {
            "Draft saved locally; not sent to the server"
        } else if note.reopened {
            "Saved locally"
        } else if self.isolated_offline() {
            "Confirmed snapshot (synthetic); no local draft"
        } else {
            "Synthetic sample"
        };
        self.failed = false;
        let events = Self::source_events(input.as_ref(), window, cx);
        self.document = Some(Document {
            index,
            input,
            committed: source.clone(),
            dirty: false,
            blocked_edit: false,
            _events: events,
        });
        self.preview = None;
        self.preview_scroll = ScrollHandle::new();
        self.schedule_preview(cx);
        self.focus_document(window, cx);
        if let Some((label, start)) = timing.filter(|_| self.benchmark) {
            let notes = self.samples().len();
            let bytes = source.len();
            cx.on_next_frame(window, move |_, window, _| {
                eprintln!(
                    "{label}: {:.2} ms; notes={notes}; bytes={bytes}; scale={}; viewport={:?}",
                    start.elapsed().as_secs_f64() * 1000.,
                    window.scale_factor(),
                    window.viewport_size()
                );
            });
        }
        cx.notify();
    }

    fn source_input(
        source: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<InputState>> {
        editor::editable(source)
            .then(|| {
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .multi_line(true)
                        .soft_wrap(true)
                        .default_value(source.to_owned())
                })
            })
            .filter(|input| input.read(cx).value().as_ref() == source)
    }

    fn source_events(
        input: Option<&Entity<InputState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let Some(input) = input else {
            return vec![];
        };
        vec![
            cx.subscribe_in(input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.changed(window, cx);
                }
            }),
            // Preedit changes the widget and notifies observers but emits no Change.
            // Latch before subsequent ordinary typing can report the whole rope as a Change.
            cx.observe_in(input, window, |this, _, window, cx| {
                this.check_editor(window, cx);
            }),
        ]
    }

    fn focus_document(&self, window: &mut Window, cx: &App) {
        if self.mode != Mode::Preview
            && let Some(input) = self.document.as_ref().and_then(|doc| doc.input.as_ref())
        {
            input.focus_handle(cx).focus(window);
        } else {
            self.panel_focus.focus(window);
        }
    }

    fn paste_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .document
            .as_ref()
            .and_then(|doc| doc.input.as_ref())
            .is_none()
        {
            return;
        }
        // The pinned Wayland backend strips CR from CRLF before returning text.
        // Consume the action here (including the widget's menu) before it can edit
        // the selection. Only a string without either line break is unambiguous.
        cx.stop_propagation();
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        self.insert_paste(&text, window, cx);
    }

    fn insert_paste(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.document.as_ref().and_then(|doc| doc.input.clone()) else {
            return;
        };
        if text.contains(['\r', '\n']) {
            self.message = "Multiline paste blocked: the clipboard may change line endings. Your source and clipboard were not changed.";
            self.failed = true;
            cx.notify();
            return;
        }
        input.update(cx, |input, cx| {
            if input.marked_text_range(window, cx).is_none() {
                input.replace_text_in_range(None, text, window, cx);
            }
        });
    }

    fn block_edit(&mut self, cx: &mut Context<Self>) {
        let doc = self.document.as_mut().unwrap();
        if !doc.blocked_edit {
            doc.blocked_edit = true;
            self.save_task = None;
            self.failed = true;
            self.message =
                "Unverified input. Finish composing, then keep the attempt separately to resume.";
            cx.notify();
        }
    }

    fn check_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(doc) = &self.document else {
            return true;
        };
        if doc.blocked_edit {
            return false;
        }
        if let Some(input) = &doc.input {
            let marked = input.update(cx, |input, cx| {
                input.marked_text_range(window, cx).is_some()
            });
            if marked || input.read(cx).value().as_ref() != &*doc.committed {
                self.block_edit(cx);
                return false;
            }
        }
        true
    }

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let doc = self.document.as_mut().unwrap();
        if doc.blocked_edit {
            return;
        }
        let input = doc.input.as_ref().unwrap();
        let marked = input.update(cx, |input, cx| {
            input.marked_text_range(window, cx).is_some()
        });
        let value = input.read(cx).value();
        if marked || !editor::editable(&value) {
            self.block_edit(cx);
            return;
        }
        if value.as_ref() != &*doc.committed {
            doc.committed = Arc::from(value.as_ref());
            doc.dirty = true;
            self.schedule_preview(cx);
        }
        self.failed = false;
        self.message = if self.document.as_ref().unwrap().dirty {
            "Unsaved changes"
        } else {
            "Source unchanged"
        };
        let owner = self
            .document
            .as_ref()
            .unwrap()
            .input
            .as_ref()
            .unwrap()
            .downgrade();
        self.save_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(700))
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if owner.upgrade().is_some_and(|owner| {
                    this.document.as_ref().and_then(|doc| doc.input.as_ref()) == Some(&owner)
                }) {
                    this.flush(window, cx);
                }
            });
        }));
        cx.notify();
    }

    fn flush(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.check_editor(window, cx) {
            return false;
        }
        let Some(doc) = self.document.as_mut() else {
            return true;
        };
        if !doc.dirty {
            return true;
        }
        let (profile, notes) = self.library.as_mut().unwrap();
        let note = &mut notes[doc.index];
        let save_sample = || profile.save(note, &doc.committed);
        #[cfg(test)]
        let result = if let Some(journal) = &mut self.offline_editor {
            if doc.index == 0 {
                journal.save(&doc.committed).map_err(std::io::Error::other)
            } else {
                Err(std::io::Error::other("not a mutable journal note"))
            }
        } else {
            save_sample()
        };
        #[cfg(not(test))]
        let result = save_sample();
        match result {
            Ok(()) => {
                doc.dirty = false;
                note.reopened = true;
                note.source = doc.committed.clone();
                self.failed = false;
                self.message = if self.isolated_offline() {
                    "Draft saved locally; not sent to the server"
                } else {
                    "Saved locally"
                };
                cx.notify();
                true
            }
            Err(err) => {
                self.failed = true;
                self.message = "Draft not saved. Retry Ctrl+S or copy your source.";
                eprintln!("Local draft write failed: {:?}", err.kind());
                cx.notify();
                false
            }
        }
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved = self.flush(window, cx);
        let Some(doc) = &self.document else {
            return;
        };
        let (profile, notes) = self.library.as_ref().unwrap();
        match profile.export(&notes[doc.index], &doc.committed) {
            Ok(()) if saved => {
                self.failed = false;
                self.message = "Exported to the test profile’s exports folder";
            }
            Ok(()) => {
                self.failed = true;
                self.message = "Exported last exact source; the current edit was not saved";
            }
            Err(err) => {
                self.failed = true;
                self.message = "Export failed. Copy your source to keep a separate copy.";
                eprintln!("Local export failed: {:?}", err.kind());
            }
        }
        cx.notify();
    }

    fn recover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.check_editor(window, cx) {
            return;
        }
        let doc = self.document.as_ref().unwrap();
        let input = doc.input.as_ref().unwrap();
        if input.update(cx, |input, cx| {
            input.marked_text_range(window, cx).is_some()
        }) {
            self.message = "Finish or cancel composition, then keep the attempt separately.";
            cx.notify();
            return;
        }
        let value = input.read(cx).value();
        let (profile, notes) = self.library.as_ref().unwrap();
        let Some(new_input) = Self::source_input(&doc.committed, window, cx) else {
            return;
        };
        if profile.recover(&notes[doc.index], value.as_ref()).is_err() {
            self.message = "Recovery file could not be written. Your attempt is still in the editor; retry or copy it.";
            cx.notify();
            return;
        }
        let events = Self::source_events(Some(&new_input), window, cx);
        let doc = self.document.as_mut().unwrap();
        doc._events = events;
        doc.input = Some(new_input);
        doc.blocked_edit = false;
        self.mode = Mode::Source;
        self.focus_document(window, cx);
        if self.flush(window, cx) {
            self.failed = false;
            self.message = "Attempt kept separately in exports. Editing the last safe source.";
        }
        cx.notify();
    }

    fn pick(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let start = Instant::now();
        if !self.flush(window, cx) {
            self.close_quick(window, cx);
            return;
        }
        let timing = self.quick.then_some(("quick-confirm-to-document", start));
        self.quick = false;
        if self.document.as_ref().is_some_and(|doc| doc.index == index) {
            self.focus_document(window, cx);
            cx.notify();
        } else {
            self.open(index, window, cx, timing);
        }
    }

    fn show_quick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.library.is_none() {
            return;
        }
        if !self.quick {
            self.quick = true;
            self.query
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.search(cx);
        }
        self.query.focus_handle(cx).focus(window);
        cx.notify();
    }

    fn close_quick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick = false;
        self.search_task = None;
        self.focus_document(window, cx);
        cx.notify();
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).value().to_lowercase();
        let notes: Vec<_> = self
            .samples()
            .iter()
            .map(|note| (note.title.clone(), note.source.clone()))
            .collect();
        self.searching = true;
        let search = cx.background_executor().spawn(async move {
            let words: Vec<_> = query.split_whitespace().collect();
            let mut titles = Vec::new();
            let mut bodies = Vec::new();
            for (index, (title, source)) in notes.iter().enumerate() {
                let title = title.to_lowercase();
                if words.iter().all(|word| title.contains(word)) {
                    titles.push(index);
                } else {
                    let body = source.to_lowercase();
                    if words
                        .iter()
                        .all(|word| title.contains(word) || body.contains(word))
                    {
                        bodies.push(index);
                    }
                }
            }
            titles.extend(bodies);
            titles.truncate(8);
            titles
        });
        self.search_task = Some(cx.spawn(async move |this, cx| {
            let results = search.await;
            let _ = this.update(cx, |this, cx| {
                this.results = results;
                this.result = 0;
                this.searching = false;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn switch(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if !self.check_editor(window, cx) && mode != Mode::Source {
            return;
        }
        self.mode = mode;
        self.schedule_preview(cx);
        if !self.quick {
            self.focus_document(window, cx);
        }
        cx.notify();
    }

    fn schedule_preview(&mut self, cx: &mut Context<Self>) {
        if self.mode == Mode::Source {
            return;
        }
        let Some(doc) = &self.document else {
            return;
        };
        let source = doc.committed.clone();
        let render = cx
            .background_executor()
            .spawn(async move { preview::parse(&source) });
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            let preview = render.await;
            let _ = this.update(cx, |this, cx| {
                this.preview = Some(preview);
                cx.notify();
            });
        }));
    }

    fn source_pane(&self, colors: Palette, cx: &Context<Self>) -> Div {
        let pane = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .p_4()
            .bg(rgb(colors.paper));
        match &self.document {
            Some(doc) if doc.input.is_some() => pane.child(
                div()
                    .mx_auto()
                    .max_w(px(740.))
                    .size_full()
                    .font_family("monospace")
                    .text_size(px(15.))
                    .line_height(px(23.))
                    .capture_action(
                        cx.listener(|this, _: &Paste, window, cx| this.paste_source(window, cx)),
                    )
                    .child(
                        Input::new(doc.input.as_ref().unwrap())
                            .h_full()
                            .appearance(false),
                    ),
            ),
            Some(doc) => pane.flex().flex_col().gap_3()
                .child(div().text_color(rgb(colors.muted)).child("Read-only: this editor cannot safely edit these source bytes. Export keeps them unchanged."))
                .child(div()
                    .id("read-only-source")
                    .flex_1().min_h_0().w_full()
                    .overflow_y_scroll()
                    .mx_auto()
                    .max_w(px(740.))
                    .font_family("monospace")
                    .text_size(px(15.))
                    .line_height(px(23.))
                    .child(SharedString::from(doc.committed.to_string())),
            ),
            None => pane,
        }
    }

    fn preview_pane(&self, colors: Palette) -> impl IntoElement {
        div()
            .id("native-preview")
            .track_scroll(&self.preview_scroll)
            .overflow_y_scroll()
            .size_full()
            .bg(rgb(colors.paper))
            .px_6()
            .py_4()
            .child(div().mx_auto().w_full().max_w(px(680.)).map(|el| {
                if self.document.as_ref().is_some_and(|doc| doc.blocked_edit) {
                    el.text_color(rgb(colors.error))
                        .child("Preview paused until you recover unverified input.")
                } else if let Some(preview) = &self.preview {
                    el.child(preview.render(colors))
                } else {
                    el.child("Preparing preview…")
                }
            }))
    }

    fn tab(&self, label: &'static str, mode: Mode, cx: &Context<Self>) -> Button {
        Button::new(label)
            .ghost()
            .small()
            .label(label)
            .selected(self.mode == mode)
            .tab_stop(true)
            .on_click(cx.listener(move |this, _, window, cx| this.switch(mode, window, cx)))
    }

    fn quick_panel(&self, colors: Palette, cx: &Context<Self>) -> impl IntoElement {
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h_full()
            .occlude()
            .bg(gpui::rgba(0x101a1666))
            .flex()
            .justify_center()
            .items_start()
            .p_4()
            .child(
                div()
                    .key_context("NodusQuick")
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(480.))
                    .bg(rgb(colors.paper))
                    .border_1()
                    .border_color(rgb(colors.rule))
                    .rounded_md()
                    .p_3()
                    .gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Quick open"))
                    .child(Input::new(&self.query))
                    .when(self.searching || self.results.is_empty(), |el| {
                        el.child(div().p_2().child(if self.searching {
                            "Searching…"
                        } else {
                            "No matching notes"
                        }))
                    })
                    .when(!self.searching, |el| {
                        el.children(self.results.iter().enumerate().map(|(row, &index)| {
                            Button::new(("result", row))
                                .ghost()
                                .w_full()
                                .label(self.samples()[index].title.clone())
                                .selected(row == self.result)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.pick(index, window, cx)
                                }))
                        }))
                    })
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(colors.muted))
                            .child("↑ ↓ Select    Enter Open    Esc Close"),
                    ),
            )
    }

    fn toggle_mirror(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.isolated_offline() {
            return;
        }
        if let Some(mirror) = self.mirror.take() {
            mirror.update(cx, |view, _| view.pause());
            if self.document.is_none() && !self.samples().is_empty() {
                self.open(0, window, cx, None);
            } else {
                self.focus_document(window, cx);
            }
        } else {
            if !self.flush(window, cx) {
                return;
            }
            self.quick = false;
            self.mirror = Some(cx.new(|cx| mirror::Library::new(window, cx)));
        }
        cx.notify();
    }

    fn change_appearance(&self, window: &mut Window, cx: &mut App) {
        let mode = if Theme::global(cx).mode.is_dark() {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        Theme::change(mode, Some(window), cx);
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Palette::active(cx);
        if let Some(mirror) = &self.mirror {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(colors.paper))
                .text_color(rgb(colors.ink))
                .key_context("Nodus")
                .on_action(
                    cx.listener(|this, _: &ToggleMirror, window, cx| {
                        this.toggle_mirror(window, cx)
                    }),
                )
                .child(
                    div().px_3().py_2().bg(rgb(colors.panel)).child(
                        Button::new("back-to-samples")
                            .ghost()
                            .small()
                            .label("Back to samples")
                            .tab_stop(true)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.toggle_mirror(window, cx)),
                            ),
                    ),
                )
                .child(mirror.clone());
        }
        let width = window.viewport_size().width;
        let show_explorer = self.explorer && (width >= px(680.) || self.document.is_none());
        #[cfg(test)]
        let sync_controls = self.offline_sync_controls(cx);
        #[cfg(not(test))]
        let sync_controls = None::<Div>;
        let title = self
            .document
            .as_ref()
            .map(|doc| self.samples()[doc.index].title.clone());
        div().track_focus(&self.panel_focus).key_context("Nodus").relative().size_full().overflow_hidden()
            .flex().flex_col().bg(rgb(colors.paper)).text_color(rgb(colors.ink)).text_size(px(14.))
            .on_action(cx.listener(|this, _: &ToggleMirror, window, cx| this.toggle_mirror(window, cx)))
            .on_action(cx.listener(|this, _: &QuickOpen, window, cx| this.show_quick(window, cx)))
            .on_action(cx.listener(|this, _: &CancelOpen, window, cx| this.close_quick(window, cx)))
            .on_action(cx.listener(|this, _: &PreviousResult, _, cx| { this.result = this.result.saturating_sub(1); cx.notify(); }))
            .on_action(cx.listener(|this, _: &NextResult, _, cx| { this.result = (this.result + 1).min(this.results.len().saturating_sub(1)); cx.notify(); }))
            .on_action(cx.listener(|this, _: &ToggleExplorer, _, cx| { this.explorer = !this.explorer; cx.notify(); }))
            .on_action(cx.listener(|this, _: &Source, window, cx| this.switch(Mode::Source, window, cx)))
            .on_action(cx.listener(|this, _: &Preview, window, cx| this.switch(Mode::Preview, window, cx)))
            .on_action(cx.listener(|this, _: &Split, window, cx| this.switch(Mode::Split, window, cx)))
            .on_action(cx.listener(|this, _: &SaveDraft, window, cx| { this.flush(window, cx); }))
            .on_action(cx.listener(|this, _: &ExportSource, window, cx| this.export(window, cx)))
            .on_action(cx.listener(|this, _: &RecoverAttempt, window, cx| this.recover(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleAppearance, window, cx| this.change_appearance(window, cx)))
            .child(div().flex().flex_wrap().items_center().flex_shrink_0().gap_1().px_3().py_2().bg(rgb(colors.panel))
                .child(div().mr_2().font_weight(FontWeight::SEMIBOLD).child("Nodus"))
                .child(Button::new("explorer").ghost().small().label("Notes").tab_stop(true).selected(show_explorer)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if width < px(680.) { this.show_quick(window, cx); }
                        else { this.explorer = !this.explorer; cx.notify(); }
                    })))
                .child(Button::new("open").ghost().small().label("Open…").tab_stop(true)
                    .on_click(cx.listener(|this, _, window, cx| this.show_quick(window, cx))))
                .when(!self.isolated_offline(), |el| el.child(Button::new("paired-library").ghost().small().label("Paired library").tab_stop(true)
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_mirror(window, cx)))))
                .when(self.isolated_offline(), |el| el.child("Isolated synthetic notes · Offline journal · No server writes"))
                .child(div().flex_1())
                .when(self.document.is_some(), |el| el.child(self.tab("Source", Mode::Source, cx))
                    .child(self.tab("Preview", Mode::Preview, cx)).child(self.tab("Split", Mode::Split, cx))
                    .child(Button::new("export").ghost().small().label("Export").tab_stop(true)
                        .on_click(cx.listener(|this, _, window, cx| this.export(window, cx))))))
            .child(div().flex().flex_1().min_h_0().min_w_0()
                .when(show_explorer, |el| el.child(div().w(px(220.)).flex_shrink_0().flex().flex_col().bg(rgb(colors.panel))
                    .child(div().px_4().py_3().text_size(px(13.)).text_color(rgb(colors.muted)).child("Sample notes"))
                    .child(div().id("explorer-list").track_scroll(&self.explorer_scroll).flex_1().min_h_0().overflow_y_scroll().px_2()
                        .children(self.samples().iter().enumerate().map(|(index, sample)| {
                            div().id(("sample", index)).px_2().py_1().text_ellipsis().overflow_hidden().whitespace_nowrap().cursor_pointer()
                                .rounded_sm().hover(|style| style.bg(rgb(colors.rule)))
                                .when(self.document.as_ref().is_some_and(|doc| doc.index == index), |el| el.bg(rgb(colors.rule)))
                                .child(sample.title.clone())
                                .on_click(cx.listener(move |this, _, window, cx| this.pick(index, window, cx)))
                        })))))
                .child(div().flex().flex_col().flex_1().min_h_0().min_w_0()
                    .map(|el| if let Some(title) = title {
                        let split = self.mode == Mode::Split;
                        let stacked = split && width < px(800.);
                        el.child(div().flex_shrink_0().w_full().px_6().pt_3()
                            .when(!split, |el| el.mx_auto().max_w(px(772.)))
                            .font_weight(FontWeight::SEMIBOLD).text_size(px(22.)).child(title))
                            .when_some(self.document.as_ref().filter(|doc| doc.index == 0).and_then(|_| self.offline_snapshot_notice()), |el, text| el.child(div().px_6().py_1().text_sm().text_color(rgb(colors.muted)).child(text.to_owned())))
                            .child(div().relative().flex().flex_1().min_h_0().min_w_0()
                                .when(stacked, |el| el.flex_col())
                                .child(self.source_pane(colors, cx))
                                .when(split, |el| el.child(div().flex_1().min_h_0().min_w_0().overflow_hidden().border_color(rgb(colors.rule))
                                    .map(|el| if stacked { el.border_t_1() } else { el.border_l_1() })
                                    .child(self.preview_pane(colors))))
                                .when(self.mode == Mode::Preview, |el| el.child(div().absolute().inset_0().occlude().child(self.preview_pane(colors)))))
                    } else {
                        el.p_4().child(if self.load_error { "Could not open the private sample profile. Check its permissions or close the other window." }
                            else if self.library.is_some() { "No sample notes" } else { "Opening sample library…" })
                    })))
            .child(div().flex().items_center().flex_wrap().gap_2().px_3().py_1().border_t_1().border_color(rgb(colors.rule)).text_size(px(12.))
                .text_color(rgb(if self.failed { colors.error } else { colors.muted })).child(self.message)
                .when_some(self.document.as_ref().and_then(Document::copy_source), |el, (label, _)| el.child(Button::new("copy-exact").ghost().small().label(label).tab_stop(true)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some((_, source)) = this.document.as_ref().and_then(Document::copy_source) {
                            cx.write_to_clipboard(ClipboardItem::new_string(source.to_owned()));
                        }
                    }))))
                .when(self.document.as_ref().is_some_and(|d| d.blocked_edit), |el| el.child(Button::new("recover-attempt").ghost().small().label("Keep attempt and resume").tab_stop(true)
                    .on_click(cx.listener(|this, _, window, cx| this.recover(window, cx)))))
                .child(div().flex_1())
                .child(Button::new("appearance").ghost().small().label(if Theme::global(cx).mode.is_dark() { "Light" } else { "Dark" }).tab_stop(true)
                    .on_click(cx.listener(|this, _, window, cx| this.change_appearance(window, cx)))))
            .when_some(sync_controls, |el, controls| el.child(controls))
            .when(self.quick, |el| el.child(self.quick_panel(colors, cx)))
    }
}
