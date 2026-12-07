mod appearance;
mod command_search;
#[cfg(test)]
pub(crate) mod conflicts;
#[cfg(test)]
mod ime_test;
mod mirror;
#[cfg(test)]
mod offline_editor_test;
mod preview;
#[cfg(test)]
mod search_native_test;
mod settings;
mod workspace_chrome;

use workspace_chrome::{Chrome, Control};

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
    Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState, Paste},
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
        Chrome::active(cx).palette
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
        CloseSettings,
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
        KeyBinding::new("ctrl-k", QuickOpen, Some("Nodus")),
        KeyBinding::new("ctrl-o", QuickOpen, Some("Nodus")),
        KeyBinding::new("ctrl-b", ToggleExplorer, Some("Nodus")),
        KeyBinding::new("ctrl-1", Source, Some("Nodus")),
        KeyBinding::new("ctrl-2", Preview, Some("Nodus")),
        KeyBinding::new("ctrl-3", Split, Some("Nodus")),
        KeyBinding::new("ctrl-s", SaveDraft, Some("Nodus")),
        KeyBinding::new("ctrl-alt-e", ExportSource, Some("Nodus")),
        KeyBinding::new("ctrl-alt-r", RecoverAttempt, Some("Nodus")),
        KeyBinding::new("escape", CloseSettings, Some("NodusSettings")),
        KeyBinding::new("escape", CancelOpen, Some("NodusQuick")),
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
    results: Vec<command_search::Hit>,
    query_epoch: u64,
    ranked_query: String,
    cache_failed: bool,
    quick_scroll: ScrollHandle,
    return_focus: Option<FocusHandle>,
    settings: Option<settings::Page>,
    theme_failed: bool,
    result: usize,
    searching: bool,
    panel_focus: FocusHandle,
    explorer_scroll: ScrollHandle,
    preview_scroll: ScrollHandle,
    preview: Option<(Arc<str>, preview::Preview)>,
    preview_task: Option<Task<()>>,
    search_task: Option<Task<()>>,
    save_task: Option<Task<()>>,
    message: &'static str,
    failed: bool,
    benchmark: bool,
}

impl Workspace {
    fn blank(window: &mut Window, cx: &mut Context<Self>) -> Self {
        appearance::initialize(window, cx);
        window
            .observe_window_appearance(|window, cx| {
                if appearance::choice(cx) == appearance::Choice::System {
                    appearance::apply(window, cx);
                } else {
                    window.refresh(); // Refresh the System preview, not the chosen theme.
                }
            })
            .detach();
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search notes or type >"));
        let panel_focus = cx.focus_handle();
        panel_focus.focus(window);
        cx.subscribe_in(&query, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::Change) && this.quick {
                this.search(cx);
            }
        })
        .detach();
        let search_focus = query.focus_handle(cx);
        cx.on_focus(&search_focus, window, |this, window, cx| {
            this.show_quick(window, cx)
        })
        .detach();
        cx.on_blur(&search_focus, window, |this, window, cx| {
            this.reset_quick(window, cx);
            this.return_focus = None;
            cx.notify();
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
            query_epoch: 0,
            ranked_query: String::new(),
            cache_failed: false,
            quick_scroll: ScrollHandle::new(),
            return_focus: None,
            settings: None,
            theme_failed: false,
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
                            if this.quick || this.settings.is_some() {
                                this.search_if_open(cx);
                            } else {
                                this.open(0, window, cx, Some(("launch-to-editable", launched)));
                            }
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
        self.reset_quick(window, cx);
        self.return_focus = None;
        if self.document.as_ref().is_some_and(|doc| doc.index == index) {
            self.focus_document(window, cx);
            cx.notify();
        } else {
            self.open(index, window, cx, timing);
        }
    }

    fn show_quick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.quick {
            let handle = self.query.focus_handle(cx);
            if let Some(current) = window.focused(cx).filter(|focused| *focused != handle) {
                self.return_focus = Some(current);
            }
            self.quick = true;
            self.query
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.search(cx);
        }
        self.query.focus_handle(cx).focus(window);
        cx.notify();
    }

    fn reset_quick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick = false;
        self.query_epoch = self.query_epoch.wrapping_add(1);
        self.search_task = None;
        self.results.clear();
        self.searching = false;
        if !self.query.read(cx).value().is_empty() {
            self.query
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    fn restore_focus(&self, window: &mut Window, cx: &App) {
        if self.settings.is_some() {
            self.panel_focus.focus(window);
        } else if let Some(mirror) = &self.mirror {
            mirror.read(cx).focus(window, cx);
        } else {
            self.focus_document(window, cx);
        }
    }

    fn close_quick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_quick(window, cx);
        if self.settings.is_none()
            && self.mirror.is_none()
            && self.document.is_none()
            && !self.samples().is_empty()
        {
            self.return_focus = None;
            self.open(0, window, cx, None);
        } else if let Some(focus) = self.return_focus.take() {
            focus.focus(window);
        } else {
            self.restore_focus(window, cx);
        }
        cx.notify();
    }

    fn activate(
        &mut self,
        target: command_search::Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.quick || self.searching {
            return;
        }
        let composing = self.query.update(cx, |input, cx| {
            input.marked_text_range(window, cx).is_some()
        });
        if composing || self.query.read(cx).value().as_ref() != self.ranked_query {
            if !composing {
                self.search(cx);
            }
            return;
        }
        use command_search::Target;
        match target {
            Target::Settings => self.open_settings(settings::Page::Settings, window, cx),
            Target::Appearance => self.open_settings(settings::Page::Appearance, window, cx),
            Target::Sample(index) if index < self.samples().len() => {
                if !self.flush(window, cx) {
                    self.close_quick(window, cx);
                    return;
                }
                self.settings = None;
                if let Some(mirror) = self.mirror.take() {
                    mirror.update(cx, |view, _| view.pause());
                }
                self.pick(index, window, cx);
            }
            Target::Paired(scope, id) if !self.isolated_offline() => {
                if !self.flush(window, cx) {
                    self.close_quick(window, cx);
                    return;
                }
                self.reset_quick(window, cx);
                self.return_focus = None;
                self.settings = None;
                if let Some(mirror) = &self.mirror {
                    mirror.update(cx, |view, cx| view.open_from_search(scope, id, window, cx));
                    mirror.read(cx).focus(window, cx);
                } else {
                    self.panel_focus.focus(window);
                    self.mirror = Some(
                        cx.new(|cx| mirror::Library::with_target(Some((scope, id)), window, cx)),
                    );
                }
                cx.notify();
            }
            _ => (),
        }
    }

    fn search_if_open(&mut self, cx: &mut Context<Self>) {
        if self.quick {
            self.search(cx);
        }
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).value().to_string();
        self.ranked_query.clone_from(&query);
        let notes = self
            .samples()
            .iter()
            .enumerate()
            .map(|(index, note)| {
                let source = self
                    .document
                    .as_ref()
                    .filter(|doc| doc.index == index)
                    .map_or(&note.source, |doc| &doc.committed);
                (note.title.clone(), source.clone())
            })
            .collect();
        let include_cache = !self.isolated_offline()
            && command_search::allow_paired_cache(
                std::env::var_os("NODUS_PROFILE_DIR").is_some(),
                std::env::var_os("NODUS_CORPUS").is_some(),
                std::env::var_os("NODUS_MIRROR_DIR").is_some(),
            );
        self.query_epoch = self.query_epoch.wrapping_add(1);
        let epoch = self.query_epoch;
        self.results.clear();
        self.searching = true;
        let search = cx
            .background_executor()
            .spawn(async move { command_search::search(&query, notes, include_cache) });
        self.search_task = Some(cx.spawn(async move |this, cx| {
            let (results, failed) = search.await;
            let _ = this.update(cx, |this, cx| {
                if !this.quick || this.query_epoch != epoch {
                    return;
                }
                this.results = results;
                this.result = 0;
                this.quick_scroll = ScrollHandle::new();
                this.cache_failed = failed;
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
            self.preview_task = None;
            return;
        }
        let Some(doc) = &self.document else {
            return;
        };
        let source = doc.committed.clone();
        let render = cx.background_executor().spawn(async move {
            let parsed = preview::parse(&source);
            (source, parsed)
        });
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            let preview = render.await;
            let _ = this.update(cx, |this, cx| {
                this.preview = Some(preview);
                cx.notify();
            });
        }));
    }

    fn source_pane(&self, colors: Palette, inset: f32, cx: &Context<Self>) -> Div {
        let pane = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .px(px(inset))
            .pb_4()
            .bg(rgb(colors.paper));
        match &self.document {
            Some(doc) if doc.input.is_some() => pane.child(
                workspace_chrome::column()
                    .h_full()
                    .font_family("JetBrains Mono")
                    .text_size(px(14.))
                    .line_height(px(23.))
                    .capture_action(
                        cx.listener(|this, _: &Paste, window, cx| this.paste_source(window, cx)),
                    )
                    .child(
                        Input::new(doc.input.as_ref().unwrap())
                            .h_full()
                            .appearance(false)
                            .px_0()
                            .text_size(px(14.))
                            .line_height(px(23.)),
                    ),
            ),
            Some(doc) => pane.flex().flex_col().gap_3()
                .child(div().text_color(rgb(colors.muted)).child("Read-only: this editor cannot safely edit these source bytes. Export keeps them unchanged."))
                .child(div()
                    .id("read-only-source")
                    .flex_1().min_h_0().w_full()
                    .overflow_y_scroll()
                    .mx_auto()
                    .max_w(px(workspace_chrome::COLUMN))
                    .font_family("JetBrains Mono")
                    .text_size(px(14.))
                    .line_height(px(23.))
                    .child(SharedString::from(doc.committed.to_string())),
            ),
            None => pane,
        }
    }

    fn toggle_task(
        &mut self,
        task: preview::TaskMarker,
        index: usize,
        rendered: &Arc<str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = &self.document else { return };
        if doc.index != index || !Arc::ptr_eq(&doc.committed, rendered) || doc.blocked_edit {
            return;
        }
        let Some(input) = doc.input.clone() else {
            return;
        };
        if !self.check_editor(window, cx) {
            return;
        }
        if let Some((range, replacement)) = task.replacement(rendered) {
            input.update(cx, |state, cx| {
                state.replace_text_in_range(Some(range), replacement, window, cx)
            });
        }
    }

    fn preview_pane(&self, colors: Palette, inset: f32, cx: &Context<Self>) -> impl IntoElement {
        div()
            .id("native-preview")
            .track_scroll(&self.preview_scroll)
            .overflow_y_scroll()
            .size_full()
            .bg(rgb(colors.paper))
            .px(px(inset))
            .pb_6()
            .child(workspace_chrome::column().map(|el| {
                if self.document.as_ref().is_some_and(|doc| doc.blocked_edit) {
                    el.text_color(rgb(colors.error))
                        .child("Preview paused until you recover unverified input.")
                } else if let Some((source, preview)) = &self.preview {
                    el.child(preview.render(colors, |task| {
                        let doc = self.document.as_ref()?;
                        if doc.input.is_none() || !Arc::ptr_eq(source, &doc.committed) {
                            return None;
                        }
                        let (index, rendered) = (doc.index, source.clone());
                        Some(
                            Button::new(("markdown-task", task.byte))
                                .small()
                                .ghost()
                                .compact()
                                .w(px(24.))
                                .text_color(rgb(colors.accent))
                                .tab_stop(true)
                                .label(if task.checked { "☑" } else { "☐" })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.toggle_task(task, index, &rendered, window, cx)
                                })),
                        )
                    }))
                } else {
                    el.child("Preparing preview…")
                }
            }))
    }

    fn tab(&self, label: &'static str, mode: Mode, chrome: Chrome, cx: &Context<Self>) -> Control {
        Control::new(
            label,
            label,
            chrome,
            self.mode == mode,
            cx.listener(move |this, _, window, cx| this.switch(mode, window, cx)),
        )
    }

    fn search_bar(&self, chrome: Chrome, height: f32, cx: &Context<Self>) -> Div {
        let colors = chrome.palette;
        div()
            .relative()
            .w_full()
            .flex_shrink()
            .min_w(px(148.))
            .max_w(px(480.))
            .key_context("NodusQuick")
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.quick {
                        this.return_focus = window.focused(cx);
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &CancelOpen, window, cx| this.close_quick(window, cx)))
            .on_action(cx.listener(|this, _: &PreviousResult, _, cx| this.move_result(false, cx)))
            .on_action(cx.listener(|this, _: &NextResult, _, cx| this.move_result(true, cx)))
            .capture_action(cx.listener(
                |this, action: &gpui_component::input::Enter, window, cx| {
                    if this.quick && !action.secondary {
                        cx.stop_propagation();
                        if let Some(hit) = this.results.get(this.result) {
                            this.activate(hit.target.clone(), window, cx);
                        }
                    }
                },
            ))
            .capture_action(
                cx.listener(|this, _: &gpui_component::input::Escape, window, cx| {
                    if this.quick {
                        cx.stop_propagation();
                        this.close_quick(window, cx);
                    }
                }),
            )
            .child(Input::new(&self.query).small())
            .when(self.quick, |el| {
                el.child(gpui::deferred(
                    div().absolute().top_full().left_0().w_full().pt_1().child(
                        div()
                            .occlude()
                            .flex()
                            .flex_col()
                            .w_full()
                            .max_h(px((height - 86.).clamp(140., 450.)))
                            .bg(rgb(colors.paper))
                            .border_1()
                            .border_color(rgb(colors.rule))
                            .rounded(px(6.))
                            .shadow_md()
                            .child(
                                div()
                                    .id("quick-results")
                                    .track_scroll(&self.quick_scroll)
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .p_1()
                                    .when(self.searching || self.results.is_empty(), |el| {
                                        el.child(div().p_2().text_color(rgb(colors.muted)).child(
                                            if self.searching {
                                                "Searching…"
                                            } else {
                                                "No matching notes or commands"
                                            },
                                        ))
                                    })
                                    .when(!self.searching, |el| {
                                        el.children(self.results.iter().enumerate().flat_map(
                                            |(row, hit)| {
                                                let title = hit.title.clone();
                                                let detail = hit.detail.clone();
                                                let target = hit.target.clone();
                                                let epoch = self.query_epoch;
                                                let header = (row == 0
                                                    || self.results[row - 1].group != hit.group)
                                                    .then(|| {
                                                        div()
                                                            .px_2()
                                                            .pt_2()
                                                            .pb_1()
                                                            .text_xs()
                                                            .text_color(rgb(colors.muted))
                                                            .child(hit.group.label())
                                                            .into_any_element()
                                                    });
                                                let hit = Control::new(
                                                    ("result", row),
                                                    title,
                                                    chrome,
                                                    self.result == row,
                                                    cx.listener(move |this, _, window, cx| {
                                                        if this.query_epoch == epoch {
                                                            this.activate(
                                                                target.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        }
                                                    }),
                                                )
                                                .detail(detail)
                                                .keep_focus()
                                                .into_any_element();
                                                header.into_iter().chain(std::iter::once(hit))
                                            },
                                        ))
                                    }),
                            )
                            .when(self.cache_failed && !self.searching, |el| {
                                el.child(
                                    div()
                                        .px_3()
                                        .py_1()
                                        .text_xs()
                                        .text_color(rgb(colors.error))
                                        .child("Paired cache unavailable"),
                                )
                            })
                            .child(
                                div()
                                    .px_3()
                                    .py_1()
                                    .border_t_1()
                                    .border_color(rgb(colors.rule))
                                    .text_xs()
                                    .text_color(rgb(colors.muted))
                                    .child("↑ ↓ Select   Enter Open   Esc Close"),
                            ),
                    ),
                ))
            })
    }

    fn move_result(&mut self, down: bool, cx: &mut Context<Self>) {
        if self.searching || self.results.is_empty() {
            return;
        }
        self.result = if down {
            (self.result + 1).min(self.results.len() - 1)
        } else {
            self.result.saturating_sub(1)
        };
        let headers = (0..=self.result)
            .filter(|&i| i == 0 || self.results[i - 1].group != self.results[i].group)
            .count();
        self.quick_scroll.scroll_to_item(self.result + headers);
        cx.notify();
    }

    fn navigation(&self, chrome: Chrome, height: f32, cx: &Context<Self>) -> Div {
        let p = chrome.palette;
        div()
            .flex()
            .items_center()
            .gap_2()
            .flex_shrink_0()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(rgb(p.rule))
            .bg(rgb(p.panel))
            // Equal, flexible rails center the input and its anchored results
            // even when the controls at the two edges have different widths.
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(84.))
                    .child(workspace_chrome::mark(24.)),
            )
            .child(self.search_bar(chrome, height, cx))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .flex_1()
                    .min_w(px(84.))
                    .child(Control::new(
                        "desktop-settings",
                        "Settings",
                        chrome,
                        self.settings.is_some(),
                        cx.listener(|view, _, window, cx| {
                            view.open_settings(settings::Page::Settings, window, cx)
                        }),
                    )),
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
            self.open_mirror(window, cx);
        }
        cx.notify();
    }

    fn open_mirror(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.isolated_offline() || !self.flush(window, cx) {
            return;
        }
        self.reset_quick(window, cx);
        self.return_focus = None;
        self.settings = None;
        self.panel_focus.focus(window);
        if let Some(library) = &self.mirror {
            library.update(cx, |view, cx| view.open_profile(window, cx));
        } else {
            self.mirror = Some(cx.new(|cx| mirror::Library::new(window, cx)));
        }
        cx.notify();
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chrome = Chrome::active(cx);
        let colors = chrome.palette;
        let viewport = window.viewport_size();
        let height = f32::from(viewport.height);
        let width = viewport.width;
        let inset = if width < px(680.) { 18. } else { 28. };
        if self.settings.is_some() || self.mirror.is_some() {
            return div()
                .track_focus(&self.panel_focus)
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(colors.paper))
                .text_color(rgb(colors.ink))
                .key_context("Nodus")
                .on_action(
                    cx.listener(|this, _: &QuickOpen, window, cx| this.show_quick(window, cx)),
                )
                .on_action(cx.listener(|this, _: &ToggleAppearance, window, cx| {
                    this.open_settings(settings::Page::Appearance, window, cx)
                }))
                .child(self.navigation(chrome, height, cx))
                .map(|el| {
                    if self.settings.is_some() {
                        el.key_context("Nodus NodusSettings")
                            .on_action(cx.listener(|this, _: &CloseSettings, window, cx| {
                                if this.quick {
                                    this.close_quick(window, cx);
                                } else {
                                    this.back_settings(window, cx);
                                }
                            }))
                            .child(self.settings_pane(chrome, window, cx))
                    } else if let Some(mirror) = &self.mirror {
                        el.on_action(cx.listener(|this, _: &ToggleMirror, window, cx| {
                            this.toggle_mirror(window, cx)
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .py_1()
                                .flex_shrink_0()
                                .bg(rgb(colors.panel))
                                .child(
                                    Button::new("back-to-samples")
                                        .outline()
                                        .small()
                                        .label("Back to samples")
                                        .tab_stop(true)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.toggle_mirror(window, cx)
                                        })),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(colors.muted))
                                        .child("Ctrl+Shift+O"),
                                ),
                        )
                        .child(mirror.clone())
                    } else {
                        el
                    }
                });
        }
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
            .flex().flex_col().bg(rgb(colors.paper)).text_color(rgb(colors.ink)).font_family("Roboto").text_size(px(14.))
            .on_action(cx.listener(|this, _: &ToggleMirror, window, cx| this.toggle_mirror(window, cx)))
            .on_action(cx.listener(|this, _: &QuickOpen, window, cx| this.show_quick(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleExplorer, _, cx| { this.explorer = !this.explorer; cx.notify(); }))
            .on_action(cx.listener(|this, _: &Source, window, cx| this.switch(Mode::Source, window, cx)))
            .on_action(cx.listener(|this, _: &Preview, window, cx| this.switch(Mode::Preview, window, cx)))
            .on_action(cx.listener(|this, _: &Split, window, cx| this.switch(Mode::Split, window, cx)))
            .on_action(cx.listener(|this, _: &SaveDraft, window, cx| { this.flush(window, cx); }))
            .on_action(cx.listener(|this, _: &ExportSource, window, cx| this.export(window, cx)))
            .on_action(cx.listener(|this, _: &RecoverAttempt, window, cx| this.recover(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleAppearance, window, cx| this.open_settings(settings::Page::Appearance, window, cx)))
            .child(self.navigation(chrome, height, cx))
            .child(div().flex().flex_wrap().items_center().flex_shrink_0().gap_x_3().gap_y_1().px_3().py_2()
                .border_b_1().border_color(rgb(colors.rule)).bg(rgb(colors.panel))
                .child(div().flex().items_center().gap_1()
                    .child(Control::new("explorer", "Notes", chrome, show_explorer, cx.listener(move |this, _, window, cx| {
                        if width < px(680.) { this.show_quick(window, cx); }
                        else { this.explorer = !this.explorer; cx.notify(); }
                    }))))
                .when(self.isolated_offline(), |el| el.child("Isolated synthetic notes · Offline journal · No server writes"))
                .child(div().flex_1())
                .when(self.document.is_some(), |el| el.child(div().flex().items_center().flex_shrink_0().gap_2()
                    .child(div().flex().items_center().gap_px().p(px(2.)).rounded(px(6.)).border_1().border_color(rgb(colors.rule)).bg(rgb(colors.paper))
                        .child(self.tab("Source", Mode::Source, chrome, cx))
                        .child(self.tab("Preview", Mode::Preview, chrome, cx))
                        .child(self.tab("Split", Mode::Split, chrome, cx)))
                    .child(Control::new("export", "Export", chrome, false,
                        cx.listener(|this, _, window, cx| this.export(window, cx)))))))
            .child(div().flex().flex_1().min_h_0().min_w_0()
                .when(show_explorer, |el| el.child(div().w(px(236.)).flex_shrink_0().flex().flex_col().bg(rgb(colors.panel))
                    .border_r_1().border_color(rgb(colors.rule))
                    .child(div().flex().items_baseline().justify_between().gap_2().px_4().pt_4().pb_3()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("Sample notes"))
                        .when(self.library.is_some(), |el| {
                            let count = self.samples().len();
                            el.child(div().text_size(px(12.)).text_color(rgb(colors.muted)).child(format!("{count} {}", if count == 1 { "note" } else { "notes" })))
                        }))
                    .child(div().id("explorer-list").track_scroll(&self.explorer_scroll).flex_1().min_h_0().overflow_y_scroll().px_2()
                        .children(self.samples().iter().enumerate().map(|(index, sample)| {
                            Control::new(("sample", index), sample.title.clone(), chrome,
                                self.document.as_ref().is_some_and(|doc| doc.index == index),
                                cx.listener(move |this, _, window, cx| this.pick(index, window, cx)))
                                .note(&sample.source)
                        })))))
                .child(div().flex().flex_col().flex_1().min_h_0().min_w_0()
                    .map(|el| if let Some(title) = title {
                        let split = self.mode == Mode::Split;
                        let stacked = split && width < px(800.);
                        el.child(workspace_chrome::title(title, split, inset, colors))
                            .when_some(self.document.as_ref().filter(|doc| doc.index == 0).and_then(|_| self.offline_snapshot_notice()), |el, text| el.child(div().px_6().py_1().text_sm().text_color(rgb(colors.muted)).child(text.to_owned())))
                            .child(div().relative().flex().flex_1().min_h_0().min_w_0()
                                .when(stacked, |el| el.flex_col())
                                .child(self.source_pane(colors, inset, cx))
                                .when(split, |el| el.child(div().flex_1().min_h_0().min_w_0().overflow_hidden().border_color(rgb(colors.rule))
                                    .map(|el| if stacked { el.border_t_1() } else { el.border_l_1() })
                                    .child(self.preview_pane(colors, inset, cx))))
                                .when(self.mode == Mode::Preview, |el| el.child(div().absolute().inset_0().occlude().child(self.preview_pane(colors, inset, cx)))))
                    } else {
                        el.p_4().child(if self.load_error { "Could not open the private sample profile. Check its permissions or close the other window." }
                            else if self.library.is_some() { "No sample notes" } else { "Opening sample library…" })
                    })))
            .child(div().flex().items_center().flex_wrap().gap_2().px_3().py_1().border_t_1().border_color(rgb(colors.rule)).text_size(px(12.))
                .bg(rgb(colors.panel)).text_color(rgb(if self.failed { colors.error } else { colors.muted })).child(self.message)
                .when_some(self.document.as_ref().and_then(Document::copy_source), |el, (label, _)| el.child(Button::new("copy-exact").ghost().small().label(label).tab_stop(true)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some((_, source)) = this.document.as_ref().and_then(Document::copy_source) {
                            cx.write_to_clipboard(ClipboardItem::new_string(source.to_owned()));
                        }
                    }))))
                .when(self.document.as_ref().is_some_and(|d| d.blocked_edit), |el| el.child(Button::new("recover-attempt").ghost().small().label("Keep attempt and resume").tab_stop(true)
                    .on_click(cx.listener(|this, _, window, cx| this.recover(window, cx)))))
                .child(div().flex_1()))
            .when_some(sync_controls, |el, controls| el.child(controls))
    }
}
