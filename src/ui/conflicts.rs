//! Native conflict review surface. Only the isolated acceptance launcher mounts it.
use gpui::{
    App, ClipboardItem, Context, FocusHandle, FontWeight, IntoElement, KeyBinding, Render, Window,
    actions, div, prelude::*, px, rgb,
};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
};
use std::{sync::Arc, time::Duration};

use super::Palette;
use crate::{
    api::{RetryHold, edits::BlockCode},
    store::journal::resolution::{Choice, Decision, FileRef, Resolver, Review},
};

actions!(
    conflict_review,
    [
        ChooseSubmitted,
        ChooseCurrent,
        ConfirmCurrent,
        CancelCurrent,
        RetryChoice,
        ReviewUpdate,
        NextConflict
    ]
);

pub(crate) fn bind(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-1", ChooseSubmitted, Some("ConflictReview")),
        KeyBinding::new("ctrl-2", ChooseCurrent, Some("ConflictReview")),
        KeyBinding::new("ctrl-enter", ConfirmCurrent, Some("ConflictReview")),
        KeyBinding::new("esc", CancelCurrent, Some("ConflictReview")),
        KeyBinding::new("ctrl-r", RetryChoice, Some("ConflictReview")),
        KeyBinding::new("ctrl-u", ReviewUpdate, Some("ConflictReview")),
        KeyBinding::new("ctrl-n", NextConflict, Some("ConflictReview")),
    ]);
}

pub(crate) struct Chooser {
    profiles: Vec<(String, Arc<Resolver>)>,
    selected: Option<usize>,
    synthetic: bool,
    focus: FocusHandle,
    review: Option<Review>,
    busy: bool,
    hold: Option<RetryHold>,
    confirm: bool,
    message: String,
}

#[derive(Clone, Copy)]
enum Work {
    Load,
    Choose(Choice, i64),
    Retry,
    Refresh,
}

impl Chooser {
    pub(crate) fn acceptance_state(&self) -> (Option<usize>, bool, bool, Option<Decision>) {
        (
            self.selected,
            self.busy,
            self.confirm,
            self.review.as_ref().and_then(|r| r.decision.clone()),
        )
    }

    pub(crate) fn acceptance_hold(&self) -> Option<RetryHold> {
        self.hold
    }

    pub(crate) fn acceptance_error(&self) -> Option<&str> {
        (!self.busy && !self.message.is_empty()).then_some(self.message.as_str())
    }

    pub(crate) fn has_review(&self) -> bool {
        self.review.is_some()
    }

    pub(crate) fn acceptance_focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub(crate) fn new(
        profiles: Vec<(String, Arc<Resolver>)>,
        synthetic: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window);
        Self {
            profiles,
            selected: None,
            synthetic,
            focus,
            review: None,
            busy: false,
            hold: None,
            confirm: false,
            message: String::new(),
        }
    }

    fn pick(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.busy || !self.waiting().is_zero() {
            return;
        }
        self.selected = Some(index);
        self.review = None;
        self.hold = None;
        self.confirm = false;
        self.work(Work::Load, cx);
    }

    fn waiting(&self) -> Duration {
        self.hold.map_or(Duration::ZERO, RetryHold::remaining)
    }

    fn eligible(&self) -> Option<&Review> {
        if self.busy || !self.waiting().is_zero() {
            return None;
        }
        self.review.as_ref().filter(|r| {
            r.decision.as_ref().is_none_or(|d| {
                matches!(
                    d,
                    Decision::Changed {
                        reviewed_again: true,
                        ..
                    }
                )
            })
        })
    }

    fn choose(&mut self, choice: Choice, cx: &mut Context<Self>) {
        let Some(r) = self.eligible() else {
            return;
        };
        match choice {
            Choice::Apply if !self.confirm && r.apply_allowed => {
                self.work(Work::Choose(choice, r.revision), cx)
            }
            Choice::Discard => {
                self.confirm = true;
                cx.notify();
            }
            _ => (),
        }
    }

    fn discard(&mut self, cx: &mut Context<Self>) {
        if self.confirm
            && let Some(revision) = self.eligible().map(|r| r.revision)
        {
            self.confirm = false;
            self.work(Work::Choose(Choice::Discard, revision), cx);
        }
    }

    fn work(&mut self, op: Work, cx: &mut Context<Self>) {
        if self.busy || !self.waiting().is_zero() {
            return;
        }
        let Some(index) = self.selected else {
            return;
        };
        let d = self.review.as_ref().and_then(|r| r.decision.as_ref());
        if matches!(op, Work::Retry) && !matches!(d, Some(Decision::Pending)) {
            return;
        }
        if matches!(op, Work::Refresh)
            && !matches!(
                d,
                Some(Decision::Changed {
                    reviewed_again: false,
                    ..
                })
            )
        {
            return;
        }
        let resolver = self.profiles[index].1.clone();
        self.busy = true;
        self.hold = None;
        self.message.clear();
        let worker = cx.background_executor().spawn(async move {
            let result = match op {
                Work::Load => Ok(()),
                Work::Choose(choice, rev) => resolver.resolve(Some((choice, rev))).map(|_| ()),
                Work::Retry => resolver.resolve(None).map(|_| ()),
                Work::Refresh => resolver.rereview(),
            };
            (result, resolver.review())
        });
        cx.spawn(async move |weak, cx| {
            let (result, review) = worker.await;
            let _ = weak.update(cx, |this, cx| {
                this.busy = false;
                if let Ok(review) = review {
                    this.review = Some(review);
                }
                this.hold = result
                    .as_ref()
                    .err()
                    .and_then(|err| err.downcast_ref::<RetryHold>().copied());
                if let Some(hold) = this.hold {
                    let executor = cx.background_executor().clone();
                    cx.spawn(async move |view, cx| {
                        // Repaint until the retry button unlocks. This sends no requests.
                        loop {
                            let wait = hold.remaining();
                            if wait.is_zero() {
                                break;
                            }
                            executor.timer(wait.min(Duration::from_secs(1))).await;
                            if view.update(cx, |_, cx| cx.notify()).is_err() {
                                break;
                            }
                        }
                    })
                    .detach();
                }
                this.message = match result {
                    Ok(()) if this.review.is_some() => String::new(),
                    Ok(()) => "Could not load the retained conflict.".into(),
                    // The resolver exposes only fixed stage labels and sanitized errors.
                    Err(_) if this.hold.is_some() => String::new(),
                    Err(err) => format!("{err:#}"),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

fn decision(d: Option<&Decision>) -> String {
    match d {
        None => "Review both versions before choosing.".into(),
        Some(Decision::Pending) => {
            "Outcome unknown. Retry the same choice to check its result.".into()
        }
        Some(Decision::Applied(rev)) => {
            format!("Submitted changes applied. Confirmed at revision {rev}.")
        }
        Some(Decision::Discarded) => {
            "Current version kept. The submitted changes were discarded on the server.".into()
        }
        Some(Decision::Changed {
            reviewed_again: false,
            ..
        }) => "The note changed again. Nothing was overwritten. Review the latest version.".into(),
        Some(Decision::Changed {
            reviewed_again: true,
            ..
        }) => "The latest version is shown. Review it before making a new choice.".into(),
        Some(Decision::Blocked(block)) => match block.code {
            BlockCode::TerminalConflict => {
                "This conflict is no longer open on the server. This choice was not confirmed."
                    .into()
            }
            BlockCode::IdempotencyKeyReuse => {
                "The server rejected a reused request key. The choice is paused for review.".into()
            }
            _ => format!(
                "The choice is paused for review (HTTP {}, {:?}).",
                block.status, block.code
            ),
        },
    }
}

// Display control characters and spaces without letting the text renderer hide
// byte differences. Copy actions always use the original, unprojected strings.
fn visible(source: &str) -> String {
    let mut out = String::new();
    for c in source.chars() {
        match c {
            '\n' => out.push_str("\\n\n"),
            ' ' => out.push('·'),
            '·' | '\u{feff}' => out.extend(c.escape_unicode()),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.extend(c.escape_debug()),
            c => out.push(c),
        }
    }
    if out.is_empty() {
        "(empty)".into()
    } else {
        out
    }
}

fn pane(
    id: &'static str,
    heading: String,
    title: &str,
    source: &str,
    file_label: &'static str,
    files: &[FileRef],
    colors: Palette,
) -> impl IntoElement {
    let (exact_title, exact_source) = (title.to_owned(), source.to_owned());
    div()
        .flex_1()
        .min_w_0()
        .min_h(px(160.))
        .flex()
        .flex_col()
        .border_1()
        .border_color(rgb(colors.rule))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(rgb(colors.rule))
                .child(
                    div()
                        .flex_1()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(heading),
                )
                .child(
                    Button::new((id, 0u32))
                        .label("Copy title")
                        .ghost()
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(exact_title.clone()))
                        }),
                )
                .child(
                    Button::new((id, 1u32))
                        .label("Copy source")
                        .ghost()
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(exact_source.clone()))
                        }),
                ),
        )
        .child(
            div()
                .id(id)
                .min_h_0()
                .flex_1()
                .overflow_y_scroll()
                .p_3()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Title"),
                )
                .child(div().font_family("monospace").child(visible(title)))
                .child(
                    div()
                        .mt_3()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Markdown source"),
                )
                .child(div().font_family("monospace").child(visible(source)))
                .child(
                    div()
                        .mt_4()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(file_label),
                )
                .when(files.is_empty(), |el| {
                    el.child("No retained file references.")
                })
                .children(files.iter().map(|file| {
                    div()
                        .py_1()
                        .border_b_1()
                        .border_color(rgb(colors.rule))
                        .child(format!(
                            "{} ({}){}",
                            if file.file_name.is_empty() {
                                "Unnamed file"
                            } else {
                                &file.file_name
                            },
                            file.kind,
                            if file.deleted { " · removed" } else { "" }
                        ))
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(colors.muted))
                                .child(format!("{}  /  {}", file.id, file.blob_id)),
                        )
                        .when(!file.description.is_empty(), |el| {
                            el.child(file.description.clone())
                        })
                })),
        )
}

impl Render for Chooser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Palette::active(cx);
        let narrow = window.viewport_size().width < px(700.);
        let review = self.review.as_ref();
        let status = review.and_then(|r| r.decision.as_ref());
        let choose = self.eligible().is_some();
        let wait = self.waiting();
        let waiting = !wait.is_zero();
        div().size_full().flex().flex_col().gap_3().p_4().bg(rgb(colors.paper)).text_color(rgb(colors.ink))
            .key_context("ConflictReview").track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &ChooseSubmitted, _, cx| this.choose(Choice::Apply, cx)))
            .on_action(cx.listener(|this, _: &ChooseCurrent, _, cx| this.choose(Choice::Discard, cx)))
            .on_action(cx.listener(|this, _: &ConfirmCurrent, _, cx| this.discard(cx)))
            .on_action(cx.listener(|this, _: &CancelCurrent, _, cx| { this.confirm = false; cx.notify(); }))
            .on_action(cx.listener(|this, _: &RetryChoice, _, cx| this.work(Work::Retry, cx)))
            .on_action(cx.listener(|this, _: &ReviewUpdate, _, cx| this.work(Work::Refresh, cx)))
            .on_action(cx.listener(|this, _: &NextConflict, _, cx| this.pick(this.selected.map_or(0, |i| (i + 1) % this.profiles.len()), cx)))
            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Nodus Desktop · Review changes"))
            .when(self.synthetic, |el| el.child(div().text_sm().text_color(rgb(colors.muted)).child("Isolated synthetic fixture. Your paired library is not connected.")))
            .child(div().flex().flex_wrap().gap_2().children(self.profiles.iter().enumerate().map(|(index, (label, _))| {
                Button::new(("profile", index)).label(label.clone()).outline().disabled(self.busy || waiting || self.selected == Some(index))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick(index, cx)))
            })))
            .when(self.selected.is_none(), |el| el.child("Select an isolated profile to review its conflict."))
            .when(!self.message.is_empty(), |el| el.child(div().text_sm().child(self.message.clone())))
            .when(self.busy, |el| el.child("Working…"))
            .when(waiting, |el| el.child(format!("Server asked us to wait. Retry in {} seconds. The versions below are unchanged.", wait.as_secs().saturating_add(u64::from(wait.subsec_nanos() != 0)))))
            .when_some(review, |el, r| el
                .child(div().flex().gap_2().flex_1().min_h_0().when(narrow, |el| el.flex_col())
                    .child(pane("submitted", "Submitted version".into(), &r.submitted_title, &r.submitted_text, "Server file metadata at time of conflict", &r.conflict_time_files, colors))
                    .child(pane("current", format!("Current version · revision {}", r.revision), &r.current.title, &r.current.text, "Current server file metadata", &r.current.attachments, colors)))
                .child(div().text_xs().text_color(rgb(colors.muted)).child("Spaces appear as ·. Line endings and other controls are escaped. Copy returns exact text."))
                .child(div().text_xs().text_color(rgb(colors.muted)).child(match (r.changes_title, r.changes_text) {
                    (true, true) => "Use submitted changes the title and source only. Current file references stay intact.",
                    (true, false) => "The proposal changes only the title. Source and file references stay current.",
                    (false, true) => "The proposal changes only the source. Title and file references stay current.",
                    _ => "The proposal has no text field changes.",
                }))
                .when(r.newer, |el| el.child(div().text_sm().child("Newer local typing is retained separately. This choice does not send or discard it.")))
                .child(div().text_sm().child(if self.confirm { "Keep the server version and discard the submitted changes?".into() } else { decision(status) }))
                .child(div().flex().flex_wrap().gap_2()
                    .when(choose && !self.confirm, |el| el
                        .child(Button::new("apply").label("Use submitted version").primary().disabled(!r.apply_allowed)
                            .on_click(cx.listener(|this, _, _, cx| this.choose(Choice::Apply, cx))))
                        .child(Button::new("keep").label("Keep current version").outline()
                            .on_click(cx.listener(|this, _, _, cx| this.choose(Choice::Discard, cx)))))
                    .when(self.confirm, |el| el
                        .child(Button::new("confirm").label("Confirm keep current").outline().on_click(cx.listener(|this, _, _, cx| this.discard(cx))))
                        .child(Button::new("cancel").label("Cancel").ghost().on_click(cx.listener(|this, _, _, cx| {this.confirm = false; cx.notify();}))))
                    .when(matches!(status, Some(Decision::Pending)), |el| el.child(Button::new("retry").label("Retry same choice").outline().disabled(self.busy || waiting)
                        .on_click(cx.listener(|this, _, _, cx| this.work(Work::Retry, cx)))))
                    .when(matches!(status, Some(Decision::Changed { reviewed_again: false, .. })), |el| el.child(Button::new("review-latest").label("Review latest version").outline().disabled(self.busy || waiting)
                        .on_click(cx.listener(|this, _, _, cx| this.work(Work::Refresh, cx)))))))
    }
}
