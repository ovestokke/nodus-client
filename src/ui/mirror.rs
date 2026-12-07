//! Native read-only paired library. No canonical snapshot enters the sample editor.
#[cfg(test)]
mod native_test;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use gpui::{
    AppContext as _, Context, FontWeight, IntoElement, Render, Task, Window, div, prelude::*, px,
    rgb,
};
use gpui_component::{
    Disableable as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Copy, Cut, Input, InputEvent, InputState},
};
use zeroize::Zeroizing;

use super::{Palette, preview};
use crate::{
    api::{Kind, Note},
    store::{CacheScope, Entry, Mirror, Status, SyncResult},
};

pub struct Library {
    mirror: Option<Arc<Mirror>>,
    status: Option<Status>,
    message: String,
    failed: bool,
    busy: bool,
    pause: Arc<AtomicBool>,
    origin: gpui::Entity<InputState>,
    code: gpui::Entity<InputState>,
    query: gpui::Entity<InputState>,
    hits: Vec<Entry>,
    more: bool,
    searching: bool,
    search_task: Option<Task<()>>,
    note_task: Option<Task<()>>,
    note_epoch: u64,
    loading_note: bool,
    pending_target: Option<(CacheScope, String)>,
    selected: Option<(String, Option<CacheScope>)>,
    note: Option<(Note, Option<preview::Preview>)>,
    note_message: &'static str,
}

impl Library {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_target(None, window, cx)
    }

    pub fn with_target(
        target: Option<(CacheScope, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let origin =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://your-nodus.example"));
        let code = Self::code_input(window, cx);
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search cached notes"));
        cx.subscribe_in(&query, window, |this, _, event, _, cx| match event {
            InputEvent::Change => this.search(cx),
            InputEvent::PressEnter { .. } if !this.searching => {
                if let Some(first) = this.hits.first() {
                    this.open(first.id.clone(), cx);
                }
            }
            _ => (),
        })
        .detach();
        let mut view = Self {
            mirror: None,
            status: None,
            message: String::new(),
            failed: false,
            busy: false,
            pause: Arc::new(AtomicBool::new(false)),
            origin,
            code,
            query,
            hits: vec![],
            more: false,
            searching: false,
            search_task: None,
            note_task: None,
            note_epoch: 0,
            loading_note: false,
            pending_target: target,
            selected: None,
            note: None,
            note_message: "Select a note to read.",
        };
        view.load(window, cx);
        view
    }

    fn code_input(window: &mut Window, cx: &mut Context<Self>) -> gpui::Entity<InputState> {
        let field = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Pairing code (XXXXX-XXXXX)")
                .masked(true)
        });
        cx.subscribe_in(&field, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.refresh(true, window, cx);
            }
        })
        .detach();
        field
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let cached_only = self.pending_target.is_some();
        self.busy = true;
        self.failed = false;
        self.message = "Opening private mirror…".into();
        let work = cx.background_executor().spawn(async move {
            let mirror = Arc::new(if cached_only {
                Mirror::open_cached()?
            } else {
                Mirror::open_default()?
            });
            let status = mirror.status()?;
            Ok::<_, anyhow::Error>((mirror, status))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok((mirror, status)) => {
                        let target = this.pending_target.take();
                        this.message = if status.bound {
                            "Opened local mirror. Refresh to check for server changes."
                        } else {
                            "Pair this desktop to read your library."
                        }
                        .into();
                        let field = if status.bound {
                            &this.query
                        } else {
                            &this.origin
                        };
                        field.update(cx, |input, cx| input.focus(window, cx));
                        this.mirror = Some(mirror);
                        this.status = Some(status);
                        this.search(cx);
                        if let Some((scope, id)) = target {
                            this.open_scoped(id, Some(scope), cx);
                        }
                    }
                    Err(_) if cached_only && this.pending_target.is_none() => {
                        // Settings requested a normal open while the cached open was in flight.
                        this.load(window, cx);
                    }
                    Err(error) => {
                        this.failed = true;
                        this.message = error.to_string();
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn load_succeeded(&self) -> Option<bool> {
        (!self.busy).then(|| self.status.is_some() && !self.failed)
    }

    pub fn open_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_target = None;
        if self.mirror.is_none() {
            self.load(window, cx);
        } else {
            self.focus(window, cx);
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &gpui::App) {
        use gpui::Focusable as _;
        let field = if self.status.as_ref().is_some_and(|s| s.bound) {
            &self.query
        } else {
            &self.origin
        };
        field.focus_handle(cx).focus(window);
    }

    pub fn open_from_search(
        &mut self,
        scope: CacheScope,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mirror.is_some() {
            self.open_scoped(id, Some(scope), cx);
        } else {
            // The in-flight load consumes the latest scoped target. On a failed
            // load the target stays queued for an explicitly scoped retry.
            self.pending_target = Some((scope, id));
            self.load(window, cx);
        }
    }

    pub fn pause(&self) {
        self.pause.store(true, Ordering::Relaxed);
    }

    fn refresh(&mut self, pair: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mirror) = self.mirror.clone().filter(|_| !self.busy) else {
            return;
        };
        let input = pair.then(|| {
            let origin = self.origin.read(cx).value().to_string();
            let code = Zeroizing::new(self.code.read(cx).text().to_string());
            // Drop the input entity (including its undo stack) after handing off the code.
            self.code = Self::code_input(window, cx);
            (origin, code)
        });
        self.busy = true;
        self.failed = false;
        self.message = "Connecting and reading changes…".into();
        let pause = Arc::new(AtomicBool::new(false));
        self.pause = pause.clone();
        let work = cx
            .background_executor()
            .spawn(async move { (mirror.refresh(input, &pause), mirror.status()) });
        cx.spawn_in(window, async move |this, cx| {
            let (result, status) = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                this.message = match result {
                    Ok(SyncResult::Complete) => {
                        "Mirror caught up to the server watermark. Notes are read-only.".into()
                    }
                    Ok(SyncResult::Paused) => {
                        "Paused. Refresh resumes from the last committed page.".into()
                    }
                    Err(error) => {
                        this.failed = true;
                        error.to_string()
                    }
                };
                match status {
                    Ok(status) => {
                        if status.bound && !this.status.as_ref().is_some_and(|old| old.bound) {
                            this.query.update(cx, |input, cx| input.focus(window, cx));
                        }
                        this.status = Some(status);
                    }
                    Err(error) => {
                        this.failed = true;
                        this.message = error.to_string();
                    }
                }
                this.search(cx);
                if !this.loading_note
                    && let Some((id, scope)) = this.selected.clone()
                {
                    this.open_scoped(id, scope, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let Some(mirror) = self.mirror.clone() else {
            return;
        };
        let query = self.query.read(cx).value();
        self.searching = true;
        let work = cx
            .background_executor()
            .spawn(async move { mirror.browse(&query) });
        self.search_task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.searching = false;
                match result {
                    Ok((hits, more)) => {
                        this.hits = hits;
                        this.more = more;
                    }
                    Err(error) => {
                        this.failed = true;
                        this.message = error.to_string();
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn open(&mut self, id: String, cx: &mut Context<Self>) {
        self.open_scoped(id, None, cx);
    }

    fn open_scoped(&mut self, id: String, scope: Option<CacheScope>, cx: &mut Context<Self>) {
        let Some(mirror) = self.mirror.clone() else {
            return;
        };
        self.note_epoch = self.note_epoch.wrapping_add(1);
        let epoch = self.note_epoch;
        self.loading_note = true;
        let selection = (id.clone(), scope.clone());
        self.note_message = "Opening cached note…";
        let work = cx.background_executor().spawn(async move {
            Ok::<_, anyhow::Error>(mirror.scoped_note(&id, scope.as_ref())?.map(|note| {
                let parsed = (note.kind == Kind::Text && note.markdown_enabled)
                    .then(|| preview::parse(&note.text));
                (note, parsed)
            }))
        });
        self.note_task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.note_epoch != epoch {
                    return;
                }
                this.loading_note = false;
                match result {
                    Ok(Some(note)) => {
                        this.selected = Some(selection);
                        this.note = Some(note);
                    }
                    Ok(None) => {
                        this.selected = None;
                        this.note = None;
                        this.note_message = "This note is not in the live cached library.";
                    }
                    Err(_) => {
                        this.selected = None;
                        this.note = None;
                        this.note_message = "Could not open this cached note. Search again.";
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        self.pause();
    }
}

fn title(value: &str) -> &str {
    if value.is_empty() { "Untitled" } else { value }
}

impl Render for Library {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Palette::active(cx);
        let narrow = window.viewport_size().width < px(600.);
        let bound = self.status.as_ref().is_some_and(|status| status.bound);
        let state = self.status.as_ref().map(|status| {
            match (status.bound, status.complete, status.until) {
                (true, _, Some(until)) => {
                    format!("Partial mirror · cursor {} of {until}", status.cursor)
                }
                (true, true, None) => format!("Cached library · cursor {}", status.cursor),
                (true, false, None) => "Paired · initial read not complete".into(),
                _ => "Not paired".into(),
            }
        });
        div().id("paired-view").flex().flex_col().flex_1().min_h_0().min_w_0().overflow_hidden()
            .child(div().px_4().py_2().flex().flex_wrap().items_center().gap_2()
                .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).child("Paired library"))
                .when_some(state, |el, state| el.child(div().text_size(px(12.)).text_color(rgb(colors.muted)).child(state)))
                .child(div().flex_1())
                .when(bound && !self.busy, |el| el.child(Button::new("refresh-mirror").label("Refresh").small().tab_stop(true)
                    .on_click(cx.listener(|this, _, window, cx| this.refresh(false, window, cx)))))
                .when(self.busy && self.mirror.is_some(), |el| el.child(Button::new("pause-mirror").label("Pause after current request").small().tab_stop(true)
                    .on_click(cx.listener(|this, _, _, cx| { this.pause(); this.message = "Finishing the current request before pausing…".into(); cx.notify(); })))))
            .child(div().px_4().pb_2().text_size(px(13.)).text_color(rgb(if self.failed { colors.error } else { colors.muted })).child(self.message.clone()))
            .when(self.mirror.is_none() && !self.busy, |el| el.child(Button::new("retry-mirror").label(if self.pending_target.is_some() { "Retry opening cached result" } else { "Reopen profile" }).small().tab_stop(true)
                .on_click(cx.listener(|this, _, window, cx| this.load(window, cx)))))
            .when(!bound && self.mirror.is_some(), |el| el.child(div().flex().flex_1().min_h_0().flex_col().gap_3().max_w(px(620.)).px_4().py_3().id("pair-form").overflow_y_scroll()
                .child("Enter the HTTPS origin and a code issued in Nodus Web. The keyring must be unlocked. This desktop only reads paired notes.")
                .when_some(self.status.as_ref().and_then(|status| status.origin.clone()), |el, origin| el.child(div().child(format!("Profile origin: {origin}"))))
                .child(Input::new(&self.origin).disabled(self.busy))
                .child(div().capture_action(|_: &Copy, _, cx| cx.stop_propagation())
                    .capture_action(|_: &Cut, _, cx| cx.stop_propagation())
                    .child(Input::new(&self.code).disabled(self.busy)))
                .child(div().flex().flex_wrap().gap_2()
                    .child(Button::new("pair-now").primary().label("Pair and read").disabled(self.busy).tab_stop(true)
                        .on_click(cx.listener(|this, _, window, cx| this.refresh(true, window, cx))))
                    .child(Button::new("retry-pair").label("Retry pairing").disabled(self.busy).tab_stop(true)
                        .on_click(cx.listener(|this, _, window, cx| this.refresh(false, window, cx)))))))
            .when(bound, |el| el.child(div().flex().flex_1().min_h_0().min_w_0().when(narrow, |el| el.flex_col())
                .child(div().flex().flex_col().min_h_0().min_w_0().flex_shrink_0().bg(rgb(colors.panel)).p_3().gap_2()
                    .map(|el| if narrow { el.h(px(150.)) } else { el.w(px(240.)) })
                    .child(Input::new(&self.query))
                    .child(div().id("cached-hits").flex().flex_col().flex_1().min_h_0().overflow_y_scroll()
                        .when(self.hits.is_empty(), |el| el.child(div().text_size(px(13.)).child(if self.searching { "Searching…" }
                            else if !self.query.read(cx).value().trim().is_empty() { "No matching cached notes." }
                            else if self.status.as_ref().is_some_and(|s| s.complete) { "No live notes in the cached library." }
                            else { "No notes cached yet. Refresh to continue reading." })))
                        .children(self.hits.iter().map(|hit| {
                            let id = hit.id.clone();
                            Button::new(gpui::SharedString::from(id.clone())).small().label(title(&hit.title).to_owned())
                                .ghost().tab_stop(true).selected(self.selected.as_ref().is_some_and(|(selected, _)| selected == &id))
                                .on_click(cx.listener(move |this, _, _, cx| this.open(id.clone(), cx)))
                        }))
                        .when(self.more, |el| el.child("Showing the first 200. Search to narrow results."))))
                .child(div().id("cached-note").flex_1().min_h_0().min_w_0().overflow_y_scroll().px_5().py_3()
                    .map(|el| match &self.note {
                        _ if self.loading_note => el.child("Opening cached note…"),
                        None => el.child(self.note_message),
                        Some((note, parsed)) => {
                            let el = el.child(div().text_size(px(22.)).font_weight(FontWeight::SEMIBOLD).child(title(&note.title).to_owned()))
                                .child(div().pb_3().text_size(px(12.)).text_color(rgb(colors.muted)).child(format!("Read-only · revision {}", note.revision.0)));
                            match note.kind {
                                Kind::Text => match parsed {
                                    Some(parsed) => el.child(parsed.render(colors, |_| None)),
                                    None => el.child(div().whitespace_normal().child(note.text.clone())),
                                },
                                Kind::Checklist => {
                                    let mut items: Vec<_> = note.items.iter().filter(|item| !item.deleted).collect();
                                    items.sort_by_key(|item| (item.checked, item.position));
                                    el.when(items.is_empty(), |el| el.child("Empty checklist"))
                                        .children(items.into_iter().map(|item| div().py_1().child(format!("{}  {}", if item.checked { "☑" } else { "☐" }, item.text))))
                                }
                                Kind::Unsupported => el.child("This note type is not supported. Its snapshot is retained in the mirror."),
                            }
                        }
                    }))))
    }
}
