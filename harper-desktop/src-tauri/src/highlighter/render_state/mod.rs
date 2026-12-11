mod draw_highlight;
mod popup_layout;
mod render_lint_card;
mod tips;

use std::collections::HashMap;
use std::time::Instant;

use egui_commonmark::CommonMarkCache;
use harper_core::{
    Document, Span,
    linting::{LintKind, Suggestion},
};

use self::{
    draw_highlight::draw_highlight,
    popup_layout::{PopupLayout, approach},
    render_lint_card::{
        FIRST_ROW_OFFSET, LintCardAction, RewriteAction, TipLayout, popup_layout_for_lint,
        render_fix_all_card, render_lint_card, render_rewrite_modal, row_count, sidebar_target,
    },
};
use super::llm::Task;
use super::shortcuts::ShortcutAction;
use super::{AddToDictionary, DisableRule, IgnoreLint, OpenSettings};
use crate::{
    lint_kind_color::lint_kind_color,
    rect::{ActionableLint, Rect, TextSelection},
};

/// A lint marker, popup, or empty overlay region found during cursor hit-testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    Lint(usize),
    Popup,
    None,
}

/// Stores highlighter-specific drawing state and renders it into an egui frame.
///
/// `Window` owns the native window and GPU plumbing; `RenderState` owns the content we want to draw
/// into that plumbing. This keeps future highlight rectangles, styling, and animation state out of
/// the platform/rendering infrastructure.
pub struct RenderState {
    /// Last successful accessibility read, retained when a later read fails.
    last_lints: Option<Vec<ActionableLint>>,

    /// Index of the lint whose suggestion popup is currently visible.
    highlighted_lint: Option<usize>,

    /// Index of the suggestion row that the user hovered last in the visible popup.
    shown_suggestion: Option<usize>,

    /// The tip chosen when this popup opened. `None` is a retained decision not to show a tip,
    /// not a request to reroll on the next frame; `highlighted_lint` identifies the session.
    current_tip: Option<&'static str>,

    /// Actual card bounds from the owning window, translated into screen coordinates.
    rendered_popup: Option<PopupLayout>,

    /// The flyout card's drawn offset from the list card's top, in points.
    current_sidebar_position: f32,

    /// When `render` last ran, used to move the sidebar at a speed that follows real time.
    last_render: Option<Instant>,

    /// Cache for markdown-rendered lint messages so popup redraws do not repeatedly rebuild markdown
    /// resources from scratch.
    markdown_cache: CommonMarkCache,

    /// Called when the user dismisses a lint so app-level ignored-lint state can be updated.
    ignore_lint: IgnoreLint,

    /// Called when the user adds a spelling lint's source text to the local dictionary.
    add_to_dictionary: AddToDictionary,

    /// Called when the user disables the rule that produced the selected lint.
    disable_rule: DisableRule,

    open_settings: OpenSettings,

    /// The lint whose text gets the "whole text corrected" preview card: the one under the
    /// mouse or, once typing pauses, the last one.
    preview_lint: Option<usize>,

    /// The text whose preview was closed with Esc. It stays closed until the text changes.
    dismissed_preview: Option<String>,

    /// Answers from the local LLM, keyed by the exact text they answer and by whether a rewrite
    /// in the user's tone was asked for (instead of proofreading only).
    llm_fixes: HashMap<(String, Task), String>,

    /// Whether an LLM proofreads the texts. Its answer is awaited before a whole-text correction
    /// shows, so the card does not show Harper's correction first and the LLM's a moment later.
    llm_enabled: bool,

    /// Why the LLM's latest request failed (not logged in, no network), shown on the card so a
    /// correction by rules alone is not mistaken for the LLM's.
    llm_error: Option<String>,

    /// A whole-text correction was put in place and the window manager has not heard of it yet.
    accepted: bool,

    /// The text Tab was pressed on while its card was still waiting for the LLM: the answer is
    /// put in place when it arrives.
    accept_when_answered: Option<String>,

    /// The text selected in the editor, which the LLM reviews as a whole.
    selection: Option<TextSelection>,

    /// The selected text the user asked to rewrite in their tone.
    rewrite_selection: Option<(String, Task)>,

    /// Screen bounds of the selection card or rewrite modal as last drawn, for hit-testing their
    /// buttons. It outlives lint refreshes and counts only while one of them is showing.
    rendered_selection_card: Option<egui::Rect>,
}

/// What the LLM made of the selected text, as shown on the selection card.
#[derive(Debug, Clone, PartialEq)]
pub enum SelectionReview {
    /// The LLM has not answered yet.
    Pending,
    /// The LLM would change nothing, or its answer was not usable.
    Unchanged,
    /// The text that Tab puts in place of the selection.
    Suggestion(String),
}

/// The corrected version of a hovered text, as shown in the preview card.
#[derive(Debug, Clone, PartialEq)]
pub struct FixAllPreview {
    lint: usize,
    pub text: String,
    pub from_llm: bool,
}

/// Bound on remembered LLM corrections; reaching it clears them all.
const MAX_LLM_FIXES: usize = 32;

impl RenderState {
    /// Creates render state through `set_lints` so initial lint data gets the same stale-popup guard
    /// used by later accessibility refreshes.
    pub fn new(
        rects: Vec<ActionableLint>,
        ignore_lint: IgnoreLint,
        add_to_dictionary: AddToDictionary,
        disable_rule: DisableRule,
        open_settings: OpenSettings,
    ) -> Self {
        let mut state = Self {
            last_lints: None,
            highlighted_lint: None,
            shown_suggestion: None,
            current_tip: None,
            rendered_popup: None,
            current_sidebar_position: FIRST_ROW_OFFSET,
            last_render: None,
            markdown_cache: CommonMarkCache::default(),
            ignore_lint,
            add_to_dictionary,
            disable_rule,
            open_settings,
            preview_lint: None,
            dismissed_preview: None,
            llm_fixes: HashMap::new(),
            llm_enabled: false,
            llm_error: None,
            accepted: false,
            accept_when_answered: None,
            selection: None,
            rewrite_selection: None,
            rendered_selection_card: None,
        };
        state.set_lints(rects);
        state
    }

    /// Saves successful accessibility reads while retaining the previous lints after a failed read.
    ///
    /// Preserves the tip through geometry-only refreshes, but closes the popup if its index no
    /// longer refers to the same rule, span, and source text. Forget the shown suggestion when the
    /// refreshed lint has fewer rows. Conservatively closing on source changes prevents a popup
    /// (and its tip) from silently moving to another occurrence after an edit or lint reordering.
    ///
    /// Returns whether the display needs repainting. Compare data rather than callbacks: even an
    /// identical display must receive fresh suggestion actions targeting the latest OS element.
    pub fn set_lints(&mut self, lints: Vec<ActionableLint>) -> bool {
        let changed = !same_lint_display(self.lints(), &lints);
        if changed {
            self.invalidate_popup_bounds();
        }
        let popup_before = (self.highlighted_lint, self.shown_suggestion);
        let same_lint = self.highlighted_lint.is_some_and(|index| {
            self.lints()
                .get(index)
                .zip(lints.get(index))
                .is_some_and(|(old, new)| {
                    old.rule_name == new.rule_name
                        && old.lint.span == new.lint.span
                        && old.source_text == new.source_text
                })
        });
        if !same_lint {
            self.close_popup();
        }
        self.last_lints = Some(lints);

        let row_count = self
            .highlighted_lint
            .and_then(|index| self.lints().get(index))
            .map(|positioned_lint| row_count(&positioned_lint.lint));
        self.shown_suggestion = self
            .shown_suggestion
            .filter(|index| row_count.is_some_and(|row_count| *index < row_count));

        changed || popup_before != (self.highlighted_lint, self.shown_suggestion)
    }

    fn lints(&self) -> &[ActionableLint] {
        self.last_lints.as_deref().unwrap_or_default()
    }

    /// Updates which lint owns the suggestion popup without exposing render-state internals.
    ///
    /// Window/input code decides what the user interacted with, while `RenderState` owns the popup
    /// selection. Filtering invalid indexes here keeps stale cursor state from selecting a lint that
    /// disappeared after the latest accessibility read.
    ///
    /// Like the Chrome extension, each new selection starts again from the first suggestion row
    /// and makes one tip decision. Clicking the already-open lint does not reroll its tip.
    pub fn set_highlighted_lint(&mut self, highlighted_lint: Option<usize>) {
        self.open_popup(highlighted_lint, || {
            tips::choose_tip(&mut fastrand::Rng::new())
        });
    }

    /// Applies a popup transition, invoking the supplied selector only for a new valid session.
    fn open_popup(
        &mut self,
        highlighted_lint: Option<usize>,
        choose_tip: impl FnOnce() -> Option<&'static str>,
    ) {
        let highlighted_lint = highlighted_lint.filter(|index| *index < self.lints().len());
        if highlighted_lint.is_none() {
            self.close_popup();
            return;
        }
        if self.highlighted_lint != highlighted_lint {
            self.current_tip = choose_tip();
        }
        self.invalidate_popup_bounds();
        self.highlighted_lint = highlighted_lint;
        self.shown_suggestion = None;
        self.current_sidebar_position = FIRST_ROW_OFFSET;
        self.last_render = None;
    }

    /// Clears all popup-session state, including a selected tip, for every close path.
    pub fn close_popup(&mut self) {
        self.invalidate_popup_bounds();
        self.highlighted_lint = None;
        self.shown_suggestion = None;
        self.current_tip = None;
        self.current_sidebar_position = FIRST_ROW_OFFSET;
    }

    /// The last lint whose editor accepts a whole-text replacement: the one nearest to what was
    /// typed last, where the preview opens by itself.
    pub fn last_replaceable_lint(&self) -> Option<usize> {
        self.lints()
            .iter()
            .rposition(ActionableLint::can_replace_text)
    }

    /// Sets the lint to preview (or none). Returns whether the preview card may have changed.
    pub fn set_preview_lint(&mut self, lint: Option<usize>) -> bool {
        let changed = self.preview_lint != lint;
        self.preview_lint = lint;
        // A held Tab is for the text it was pressed on, while its card is still up.
        let held = self.accept_when_answered.as_deref();
        if held != self.awaited_preview().map(|(_, text)| text) {
            self.accept_when_answered = None;
        }
        changed
    }

    /// Stores the LLM's answer for `source`. Returns whether a visible card may have changed.
    pub fn set_llm_fix(&mut self, source: String, task: Task, fixed: String) -> bool {
        if self.llm_fixes.len() >= MAX_LLM_FIXES {
            self.llm_fixes.clear();
        }
        let held = task == Task::Proofread && self.accept_when_answered.as_ref() == Some(&source);
        self.llm_fixes.insert((source, task), fixed);
        if held {
            self.accept_when_answered = None;
            self.apply_fix_all_preview();
        }
        held || self.preview_lint.is_some() || self.selection.is_some()
    }

    /// Says why the LLM's latest request failed, or that it worked. Returns whether a visible
    /// card may have changed.
    pub fn set_llm_error(&mut self, error: Option<String>) -> bool {
        let changed = self.llm_error != error;
        self.llm_error = error;
        changed
    }

    /// Says whether an LLM proofreads the texts. Returns whether a visible card may have changed.
    pub fn set_llm_enabled(&mut self, enabled: bool) -> bool {
        let changed = self.llm_enabled != enabled;
        self.llm_enabled = enabled;
        changed
    }

    /// Saves the editor's selection. Returns whether the selection card may have changed.
    ///
    /// A different selection starts over: proofreading first, and no card closed with Esc.
    pub fn set_selection(&mut self, selection: Option<TextSelection>) -> bool {
        let text = |selection: &Option<TextSelection>| selection.as_ref().map(|s| s.text.clone());
        let same_text = text(&self.selection) == text(&selection);
        let same_place =
            self.selection.as_ref().map(|s| s.rect) == selection.as_ref().map(|s| s.rect);
        if !same_text {
            self.rewrite_selection = None;
            if self.selection.is_some() && self.dismissed_preview == text(&self.selection) {
                self.dismissed_preview = None;
            }
        }
        self.selection = selection;
        !(same_text && same_place)
    }

    /// What to ask the LLM about the selected `text`: proofreading, or the rewrite the user chose.
    fn selection_task(&self, text: &str) -> Task {
        self.rewrite_selection
            .as_ref()
            .filter(|(selected, _)| selected == text)
            .map_or(Task::Proofread, |(_, task)| *task)
    }

    /// Asks for a rewrite of the selection; for the rewrite on screen, that is another version.
    fn rewrite_selection_as(&mut self, task: Task) {
        if let Some(text) = self.selection.as_ref().map(|s| s.text.clone()) {
            self.llm_fixes.remove(&(text.clone(), task));
            self.rewrite_selection = Some((text, task));
        }
    }

    /// What the LLM answered for the selection, unless a popup is open or the card was closed
    /// with Esc.
    fn selection_answer(&self) -> Option<SelectionReview> {
        let selection = self.selection.as_ref()?;
        if self.highlighted_lint.is_some()
            || self.dismissed_preview.as_ref() == Some(&selection.text)
        {
            return None;
        }
        let task = self.selection_task(&selection.text);
        Some(match self.llm_fixes.get(&(selection.text.clone(), task)) {
            None => SelectionReview::Pending,
            Some(answer) if *answer == selection.text => SelectionReview::Unchanged,
            Some(answer) => SelectionReview::Suggestion(answer.clone()),
        })
    }

    /// The selection card's content.
    ///
    /// Nothing shows while the first review is on its way, so a selection that is still being
    /// dragged does not flash a card. A rewrite was asked for with a click and shows its wait.
    pub fn selection_review(&self) -> Option<SelectionReview> {
        self.selection_answer().filter(|review| {
            *review != SelectionReview::Pending || self.rewrite_selection.is_some()
        })
    }

    /// Replaces the selection with the suggestion on its card.
    fn apply_selection_review(&mut self) -> bool {
        let Some(SelectionReview::Suggestion(text)) = self.selection_review() else {
            return false;
        };
        if let Some(mut selection) = self.selection.take() {
            if self.selection_task(&selection.text) == Task::Proofread {
                crate::learned::record(&selection.text, &text);
            }
            selection.replace(text);
        }
        true
    }

    /// Applies a suggestion to the lint at `index`, and counts it as an accepted correction.
    fn apply_lint_suggestion(&mut self, index: usize, suggestion: Suggestion) {
        let Some(actionable_lint) = self
            .last_lints
            .as_mut()
            .and_then(|lints| lints.get_mut(index))
        else {
            return;
        };
        let source: Vec<char> = actionable_lint.source_text.chars().collect();
        let wrong: String = actionable_lint
            .lint
            .span
            .try_get_content(&source)
            .unwrap_or_default()
            .iter()
            .collect();
        let right = match &suggestion {
            Suggestion::ReplaceWith(replacement) => replacement.iter().collect(),
            _ => String::new(),
        };
        crate::learned::record(&wrong, &right);
        actionable_lint.apply_suggestion(suggestion);
    }

    /// Whether Tab has a text to put in place, now or once the LLM answers.
    pub fn can_accept_preview(&self) -> bool {
        self.fix_all_preview().is_some()
            || self.awaited_preview().is_some()
            || matches!(
                self.selection_review(),
                Some(SelectionReview::Suggestion(_))
            )
    }

    /// Whether Esc has a card to close.
    pub fn can_cancel_preview(&self) -> bool {
        self.fix_all_preview().is_some()
            || self.awaited_preview().is_some()
            || self.selection_review().is_some()
    }

    /// Forgets every LLM correction. Returns whether there were any.
    pub fn clear_llm_fixes(&mut self) -> bool {
        let had_fixes = !self.llm_fixes.is_empty();
        self.llm_fixes.clear();
        had_fixes
    }

    /// The next text to send to the LLM and what to ask about it: the selection first, then a
    /// text that has lints and no correction yet.
    pub fn next_llm_request(&self) -> Option<(&str, Task)> {
        if let Some(selection) = &self.selection
            && self.selection_answer() == Some(SelectionReview::Pending)
        {
            return Some((&selection.text, self.selection_task(&selection.text)));
        }

        self.lints()
            .iter()
            .filter(|lint| lint.can_replace_text())
            .map(|lint| lint.source_text.as_str())
            .find(|text| {
                !self
                    .llm_fixes
                    .contains_key(&((*text).to_owned(), Task::Proofread))
            })
            .map(|text| (text, Task::Proofread))
    }

    /// The lint whose text gets the whole-text card, and that text: none while a popup is open,
    /// a selection has the user's attention, or the card of this text was closed.
    fn previewed_text(&self) -> Option<(usize, &String)> {
        if self.highlighted_lint.is_some() || self.selection.is_some() {
            return None;
        }
        let lint = self.preview_lint?;
        let actionable_lint = self.lints().get(lint)?;
        let source = &actionable_lint.source_text;
        (actionable_lint.can_replace_text() && self.dismissed_preview.as_ref() != Some(source))
            .then_some((lint, source))
    }

    /// The lint and text of a whole-text card that is still waiting for the LLM's answer.
    ///
    /// The card is up and takes Tab from the moment typing pauses, so a Tab pressed before the
    /// answer does not go to the editor (where it would move the focus or type a tab).
    fn awaited_preview(&self) -> Option<(usize, &str)> {
        let (lint, source) = self.previewed_text()?;
        let answered = self
            .llm_fixes
            .contains_key(&(source.clone(), Task::Proofread));
        (self.llm_enabled && !answered).then_some((lint, source.as_str()))
    }

    /// The whole-text correction for the hovered lint's text.
    ///
    /// Prefers the LLM's correction of exactly this text. Harper's suggestions, all applied, are
    /// for a text the LLM left as it was, could not correct, or does not read at all.
    pub fn fix_all_preview(&self) -> Option<FixAllPreview> {
        let (lint, source) = self.previewed_text()?;
        match self.llm_fixes.get(&(source.clone(), Task::Proofread)) {
            Some(text) if text != source => {
                return Some(FixAllPreview {
                    lint,
                    text: text.clone(),
                    from_llm: true,
                });
            }
            None if self.llm_enabled => return None,
            _ => {}
        }

        Some(FixAllPreview {
            lint,
            text: fix_all_by_rules(self.lints(), lint)?,
            from_llm: false,
        })
    }

    /// Replaces the hovered text with exactly what the preview card shows.
    pub fn apply_fix_all_preview(&mut self) -> bool {
        let Some(preview) = self.fix_all_preview() else {
            return false;
        };
        if let Some(actionable_lint) = self
            .last_lints
            .as_mut()
            .and_then(|lints| lints.get_mut(preview.lint))
        {
            crate::learned::record(&actionable_lint.source_text, &preview.text);
            actionable_lint.replace_text(preview.text.clone());
        }
        if preview.from_llm {
            // The LLM already read this text: what Harper still underlines in it does not open
            // a second card, and the LLM is not asked again.
            self.llm_fixes.insert(
                (preview.text.clone(), Task::Proofread),
                preview.text.clone(),
            );
            self.dismissed_preview = Some(preview.text);
        }
        self.preview_lint = None;
        self.accepted = true;
        true
    }

    /// Whether a whole-text correction was put in place since the last call.
    pub fn take_accepted(&mut self) -> bool {
        std::mem::take(&mut self.accepted)
    }

    /// Whether any lint is on screen, i.e. whether a keyboard shortcut has something to act on.
    pub fn has_lints(&self) -> bool {
        !self.lints().is_empty()
    }

    /// Runs a keyboard shortcut on the open popup's lint or, failing that, the lint at the caret.
    ///
    /// `caret_utf16` is the editor's caret as macOS reports it (UTF-16 offset). Returns whether a
    /// lint was acted on.
    pub fn run_shortcut(&mut self, action: ShortcutAction, caret_utf16: Option<usize>) -> bool {
        match action {
            ShortcutAction::ApplyAll => {
                if self.apply_selection_review() || self.apply_fix_all_preview() {
                    return true;
                }
                // Tab came before the LLM's answer: hold it until the answer arrives.
                self.accept_when_answered = self.awaited_preview().map(|(_, text)| text.to_owned());
                return self.accept_when_answered.is_some();
            }
            ShortcutAction::CancelAll => {
                let shown = if self.selection_review().is_some() {
                    self.selection.as_ref().map(|s| s.text.clone())
                } else {
                    self.previewed_text()
                        .map(|(_, text)| text.clone())
                        .filter(|_| {
                            self.fix_all_preview().is_some() || self.awaited_preview().is_some()
                        })
                };
                self.accept_when_answered = None;
                let Some(text) = shown else {
                    return false;
                };
                self.dismissed_preview = Some(text);
                return true;
            }
            ShortcutAction::ApplyFirst | ShortcutAction::Dismiss => {}
        }
        let needs_suggestion = action == ShortcutAction::ApplyFirst;
        let Some(index) = target_lint(
            self.lints(),
            self.highlighted_lint,
            caret_utf16,
            needs_suggestion,
        ) else {
            return false;
        };

        match action {
            ShortcutAction::ApplyFirst => {
                if let Some(suggestion) = self
                    .lints()
                    .get(index)
                    .and_then(|actionable_lint| actionable_lint.lint.suggestions.first().cloned())
                {
                    self.apply_lint_suggestion(index, suggestion);
                }
            }
            ShortcutAction::Dismiss => {
                if let Some(actionable_lint) = self.lints().get(index) {
                    let lint = actionable_lint.lint.clone();
                    let document =
                        Document::new_markdown_default_curated(&actionable_lint.source_text);
                    (self.ignore_lint)(&lint, &document);
                }
            }
            ShortcutAction::ApplyAll | ShortcutAction::CancelAll => {}
        }

        self.close_popup();
        true
    }

    /// Checks if a given position touches a hit target.
    pub fn hit_target_at_pos(&self, pos: egui::Pos2) -> HitTarget {
        if self
            .popup_layout()
            .is_some_and(|layout| layout.contains(pos))
            || (self.selection_review().is_some()
                && self
                    .rendered_selection_card
                    .is_some_and(|card| card.contains(pos)))
        {
            return HitTarget::Popup;
        }

        self.lints()
            .iter()
            .position(|positioned_lint| {
                rect_bounds(&positioned_lint.rect.with_friendly_padding()).contains(pos)
            })
            .map_or(HitTarget::None, HitTarget::Lint)
    }

    /// Invalidates native hit regions before changed geometry is painted.
    pub fn invalidate_popup_bounds(&mut self) {
        self.rendered_popup = None;
    }

    /// Returns the visible card bounds from the most recent owner frame, not maximum layout sizes.
    pub fn popup_layout(&self) -> Option<PopupLayout> {
        self.rendered_popup
    }

    /// Draws highlights and the active popup from the same state used by hit-testing so visible
    /// regions and clickable regions do not drift apart.
    ///
    /// Each monitor has its own window. `screen_rects` holds the bounds of every window, in the
    /// screen coordinates that lints and hit-testing use, and `window` is the index of the one being
    /// drawn. Lints are moved into that window's coordinates, and only one window draws the popup.
    ///
    /// Only the popup's owning window advances the sidebar animation and requests further frames.
    /// Once it reaches its target, an unchanged popup needs no ongoing repaint.
    pub fn render(&mut self, ui: &mut egui::Ui, screen_rects: &[egui::Rect], window: usize) {
        let window_rect = screen_rects[window];
        for positioned_lint in self.lints() {
            draw_highlight(
                ui,
                &to_window_space(&positioned_lint.rect, window_rect),
                &positioned_lint.lint,
            );
        }

        if let Some(index) = self.highlighted_lint
            && let Some(positioned_lint) = self.lints().get(index)
            && popup_window(screen_rects, &positioned_lint.rect) == Some(window)
        {
            // Only this window's fonts and DPI may determine popup measurements.
            let tip_layout = self
                .current_tip
                .map(|tip| TipLayout::new(ui.painter(), tip));
            let target = sidebar_target(&self.lints()[index].lint, self.shown_suggestion);
            let now = Instant::now();
            let dt = self
                .last_render
                .map_or(0.0, |last| (now - last).as_secs_f32());
            self.last_render = Some(now);
            self.current_sidebar_position = approach(self.current_sidebar_position, target, dt);

            let positioned_lint = &self.lints()[index];
            let rect = to_window_space(&positioned_lint.rect, window_rect);
            let layout = popup_layout_for_lint(
                &rect,
                egui::Rect::from_min_size(egui::Pos2::ZERO, window_rect.size()),
                &positioned_lint.lint,
                self.current_sidebar_position,
                tip_layout.as_ref().map_or(0.0, TipLayout::height),
            );
            let lint = positioned_lint.lint.clone();
            let source_text = positioned_lint.source_text.clone();
            let popup_before = (self.highlighted_lint, self.shown_suggestion);

            let (action, rendered) = render_lint_card(
                ui,
                layout,
                &lint,
                &source_text,
                self.shown_suggestion,
                tip_layout.as_ref(),
                &mut self.markdown_cache,
            );
            // Save before actions: closing must not resurrect the just-painted bounds.
            self.rendered_popup = Some(PopupLayout {
                list: rendered.list.translate(window_rect.min.to_vec2()),
                flyout: rendered.flyout.translate(window_rect.min.to_vec2()),
            });
            match action {
                Some(LintCardAction::Close) => self.close_popup(),
                Some(LintCardAction::OpenSettings) => {
                    (self.open_settings)();
                    self.close_popup();
                }
                Some(LintCardAction::HoverSuggestion(suggestion)) => {
                    self.shown_suggestion = Some(suggestion);
                }
                Some(LintCardAction::ApplySuggestion(suggestion)) => {
                    self.apply_lint_suggestion(index, suggestion);
                    self.close_popup();
                }
                Some(LintCardAction::IgnoreLint) => {
                    if let Some((lint, source_text)) =
                        self.lints().get(index).map(|actionable_lint| {
                            (
                                actionable_lint.lint.clone(),
                                actionable_lint.source_text.clone(),
                            )
                        })
                    {
                        let document = Document::new_markdown_default_curated(&source_text);
                        (self.ignore_lint)(&lint, &document);
                    }

                    self.close_popup();
                }
                Some(LintCardAction::AddToDictionary) => {
                    if let Some((lint, source_text)) =
                        self.lints().get(index).map(|actionable_lint| {
                            (
                                actionable_lint.lint.clone(),
                                actionable_lint.source_text.clone(),
                            )
                        })
                    {
                        let document = Document::new_markdown_default_curated(&source_text);
                        let word = lint.get_str(document.get_source());
                        (self.add_to_dictionary)(&word);
                    }

                    self.close_popup();
                }
                Some(LintCardAction::DisableRule) => {
                    if let Some(rule_name) = self
                        .lints()
                        .get(index)
                        .map(|actionable_lint| actionable_lint.rule_name.clone())
                    {
                        (self.disable_rule)(&rule_name);
                    }

                    self.close_popup();
                }
                None => {}
            }

            // Actions happen after painting. Draw their result (including a cleared popup) on the
            // next frame, and keep the custom flyout animation alive only until it reaches target.
            let animating = self.highlighted_lint.is_some_and(|index| {
                self.current_sidebar_position
                    != sidebar_target(&self.lints()[index].lint, self.shown_suggestion)
            });
            if animating || popup_before != (self.highlighted_lint, self.shown_suggestion) {
                ui.ctx().request_repaint();
            }
        }

        if let Some(preview) = self.fix_all_preview()
            && let Some(actionable_lint) = self.lints().get(preview.lint)
            && popup_window(screen_rects, &actionable_lint.rect) == Some(window)
        {
            let hint = match (&self.llm_error, preview.from_llm) {
                (_, true) => "Tab to accept · Esc to cancel · LLM".to_owned(),
                (Some(error), false) => {
                    format!("Tab to accept · Esc to cancel · Harper rules. The LLM failed: {error}")
                }
                (None, false) => "Tab to accept · Esc to cancel · Harper rules".to_owned(),
            };
            render_fix_all_card(
                ui,
                &to_window_space(&actionable_lint.rect, window_rect),
                &preview.text,
                &hint,
                None,
            );
        } else if let Some((lint, _)) = self.awaited_preview()
            && let Some(actionable_lint) = self.lints().get(lint)
            && popup_window(screen_rects, &actionable_lint.rect) == Some(window)
        {
            let (text, hint) = if self.accept_when_answered.is_some() {
                ("Correcting…", "Esc to cancel · LLM")
            } else {
                (
                    "Checking this text…",
                    "Tab to accept when ready · Esc to cancel · LLM",
                )
            };
            render_fix_all_card(
                ui,
                &to_window_space(&actionable_lint.rect, window_rect),
                text,
                hint,
                None,
            );
        }

        if let Some(review) = self.selection_review()
            && let Some((rect, selected)) =
                self.selection.as_ref().map(|s| (s.rect, s.text.clone()))
            && popup_window(screen_rects, &rect) == Some(window)
        {
            let to_screen = window_rect.min.to_vec2();
            if let Some(task) = self.rewrite_selection.as_ref().map(|(_, task)| *task) {
                let (modal, action) = render_rewrite_modal(ui, &selected, &review, task);
                self.rendered_selection_card = Some(modal.translate(to_screen));
                match action {
                    Some(RewriteAction::Rewrite(task)) => self.rewrite_selection_as(task),
                    Some(RewriteAction::Accept) => {
                        self.apply_selection_review();
                    }
                    None => {}
                }
                if action.is_some() {
                    ui.ctx().request_repaint();
                }
            } else {
                let (text, hint) = match &review {
                    SelectionReview::Suggestion(text) => {
                        (text.as_str(), "Tab to accept · Esc to cancel")
                    }
                    _ => ("No mistakes found.", "Esc to close"),
                };
                let (card, rewrite_clicked) = render_fix_all_card(
                    ui,
                    &to_window_space(&rect, window_rect),
                    text,
                    hint,
                    Some("Rewrite"),
                );
                self.rendered_selection_card = Some(card.translate(to_screen));
                if rewrite_clicked {
                    self.rewrite_selection_as(Task::MyTone);
                    ui.ctx().request_repaint();
                }
            }
        }
    }
}

/// Applies the first suggestion of every lint in the same text as `lints[index]`.
///
/// Overlapping lints keep only the first one, so two fixes never rewrite the same characters.
/// Returns `None` when nothing would change.
fn fix_all_by_rules(lints: &[ActionableLint], index: usize) -> Option<String> {
    let source = &lints.get(index)?.source_text;
    let mut edits: Vec<(Span<char>, &Suggestion)> = lints
        .iter()
        .filter(|lint| &lint.source_text == source)
        .filter_map(|lint| Some((lint.lint.span, lint.lint.suggestions.first()?)))
        .collect();
    edits.sort_by_key(|(span, _)| (span.start, span.end));

    let mut kept: Vec<(Span<char>, &Suggestion)> = Vec::new();
    for edit in edits {
        if kept
            .last()
            .is_none_or(|(previous, _)| edit.0.start >= previous.end)
        {
            kept.push(edit);
        }
    }

    // Apply from the end so earlier spans keep their offsets.
    let mut chars: Vec<char> = source.chars().collect();
    for (span, suggestion) in kept.into_iter().rev() {
        suggestion.apply(span, &mut chars);
    }

    let fixed: String = chars.into_iter().collect();
    (fixed != *source).then_some(fixed)
}

/// Picks the lint a keyboard shortcut should act on.
///
/// Order: the open popup's lint; a lint containing or touching the caret; the closest lint ending
/// before the caret; with no caret, the last lint in the text. A lint after the caret is never
/// picked, so a shortcut cannot change text the user has not reached yet.
fn target_lint(
    lints: &[ActionableLint],
    highlighted: Option<usize>,
    caret_utf16: Option<usize>,
    needs_suggestion: bool,
) -> Option<usize> {
    let eligible = |index: &usize| !needs_suggestion || !lints[*index].lint.suggestions.is_empty();

    if let Some(index) = highlighted
        .filter(|index| *index < lints.len())
        .filter(eligible)
    {
        return Some(index);
    }

    let candidates = (0..lints.len()).filter(eligible);

    let Some(caret_utf16) = caret_utf16 else {
        return candidates.max_by_key(|index| lints[*index].lint.span.start);
    };

    let mut best: Option<(usize, usize)> = None; // (index, span end)
    for index in candidates {
        let span = lints[index].lint.span;
        let caret = utf16_to_char_offset(&lints[index].source_text, caret_utf16);
        if span.start <= caret && caret <= span.end {
            return Some(index);
        }
        if span.end <= caret && best.is_none_or(|(_, end)| span.end > end) {
            best = Some((index, span.end));
        }
    }
    best.map(|(index, _)| index)
}

/// Converts a UTF-16 offset (what macOS Accessibility reports) into a char offset (what Harper
/// spans use). Offsets past the end clamp to the text's length.
fn utf16_to_char_offset(text: &str, utf16_offset: usize) -> usize {
    let mut utf16_seen = 0;
    for (chars_seen, ch) in text.chars().enumerate() {
        if utf16_seen >= utf16_offset {
            return chars_seen;
        }
        utf16_seen += ch.len_utf16();
    }
    text.chars().count()
}

/// Compares the ordered, display-relevant lint data without comparing OS suggestion callbacks.
/// Source text and rule identity also affect popup validity even when rectangles have not moved.
fn same_lint_display(old: &[ActionableLint], new: &[ActionableLint]) -> bool {
    old.len() == new.len()
        && old.iter().zip(new).all(|(old, new)| {
            old.rect == new.rect
                && old.lint == new.lint
                && old.rule_name == new.rule_name
                && old.source_text == new.source_text
        })
}

/// Converts accessibility rectangles into egui rectangles so rendering and hit-testing use the same
/// screen-space geometry.
fn rect_bounds(rect: &Rect) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(rect.x as f32, rect.y as f32),
        egui::vec2(rect.width as f32, rect.height as f32),
    )
}

/// Moves a screen-space rectangle into the coordinates of the window at `window_rect`, whose
/// top-left corner egui draws at the origin.
fn to_window_space(rect: &Rect, window_rect: egui::Rect) -> Rect {
    Rect::new(
        rect.x - window_rect.min.x as f64,
        rect.y - window_rect.min.y as f64,
        rect.width,
        rect.height,
    )
}

/// Picks the index of the window that draws the popup for the lint at `lint_rect`: the window that
/// contains the lint's center, or the nearest window when the center is outside all of them.
///
/// Exactly one window lays out and draws both cards within its viewport. When the center is on
/// the edge between two windows, the first one is picked.
fn popup_window(screen_rects: &[egui::Rect], lint_rect: &Rect) -> Option<usize> {
    let center = rect_bounds(lint_rect).center();

    screen_rects
        .iter()
        .map(|screen_rect| screen_rect.distance_sq_to_pos(center))
        .enumerate()
        .min_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(index, _)| index)
}

fn lint_kind_color32(lint_kind: LintKind) -> egui::Color32 {
    let color = lint_kind_color(lint_kind);

    egui::Color32::from_rgb(color.r, color.g, color.b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use harper_core::{
        Span,
        linting::{Lint, Suggestion},
    };
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        time::Duration,
    };

    fn lint_at(x: f64) -> ActionableLint {
        ActionableLint::new(
            Rect::new(x, 100.0, 40.0, 20.0),
            "ExampleRule".to_owned(),
            Lint {
                span: Span::new(0, 3),
                message: "Example message".to_owned(),
                suggestions: vec![
                    Suggestion::Remove,
                    Suggestion::ReplaceWith("the".chars().collect()),
                ],
                ..Lint::default()
            },
            "teh word".to_owned(),
            |_| {},
        )
    }

    fn state(lints: Vec<ActionableLint>) -> RenderState {
        RenderState::new(
            lints,
            Box::new(|_, _| {}),
            Box::new(|_| {}),
            Box::new(|_| {}),
            Box::new(|| {}),
        )
    }

    fn paint_frame(
        state: &mut RenderState,
        context: &egui::Context,
        window: usize,
        events: Vec<egui::Event>,
    ) -> Duration {
        // Advance the custom animation deterministically without sleeping in tests.
        state.last_render = Some(Instant::now() - Duration::from_millis(16));
        let output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    SCREENS[window].size(),
                )),
                events,
                ..Default::default()
            },
            |ui| state.render(ui, &SCREENS, window),
        );
        output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
    }

    #[test]
    fn unchanged_empty_lints_do_not_repaint() {
        let mut state = state(Vec::new());
        assert!(!state.set_lints(Vec::new()));
    }

    #[test]
    fn identical_lints_do_not_repaint_or_close_popup() {
        let mut state = state(vec![lint_at(100.0)]);
        state.open_popup(Some(0), || Some("Keep this tip"));
        assert!(!state.set_lints(vec![lint_at(100.0)]));
        assert_eq!(state.highlighted_lint, Some(0));
        assert_eq!(state.current_tip, Some("Keep this tip"));
    }

    #[test]
    fn changed_lint_data_repaints() {
        let changes: [fn(&mut ActionableLint); 11] = [
            |lint| lint.rect.x += 1.0,
            |lint| lint.rect.y += 1.0,
            |lint| lint.rect.width += 1.0,
            |lint| lint.rect.height += 1.0,
            |lint| lint.rule_name.push('!'),
            |lint| lint.source_text.push('!'),
            |lint| lint.lint.message.push('!'),
            |lint| lint.lint.span = Span::new(4, 8),
            |lint| lint.lint.lint_kind = LintKind::Spelling,
            |lint| lint.lint.suggestions.clear(),
            |lint| lint.lint.priority = 1,
        ];
        for change in changes {
            let mut state = state(vec![lint_at(100.0)]);
            let mut changed = lint_at(100.0);
            change(&mut changed);
            assert!(state.set_lints(vec![changed]));
        }
    }

    #[test]
    fn adding_removing_and_reordering_lints_repaints() {
        let mut state = state(Vec::new());
        assert!(state.set_lints(vec![lint_at(100.0)]));
        assert!(state.set_lints(vec![lint_at(100.0), lint_at(200.0)]));
        assert!(state.set_lints(vec![lint_at(200.0), lint_at(100.0)]));
        assert!(state.set_lints(vec![lint_at(100.0)]));
        assert!(state.set_lints(Vec::new()));
        assert!(!state.set_lints(Vec::new()));
    }

    #[test]
    fn unchanged_display_still_replaces_suggestion_callback() {
        let applied = Rc::new(Cell::new(false));
        let mut state = state(vec![lint_at(100.0)]);
        let lint = lint_at(100.0);
        let callback_applied = applied.clone();
        let updated = ActionableLint::new(
            lint.rect,
            lint.rule_name,
            lint.lint,
            lint.source_text,
            move |_| callback_applied.set(true),
        );
        assert!(!state.set_lints(vec![updated]));
        state.last_lints.as_mut().unwrap()[0].apply_suggestion(Suggestion::Remove);
        assert!(applied.get());
    }

    #[test]
    fn moving_lint_preserves_popup_but_repaints() {
        let mut state = state(vec![lint_at(100.0)]);
        state.open_popup(Some(0), || None);
        assert!(state.set_lints(vec![lint_at(200.0)]));
        assert_eq!(state.highlighted_lint, Some(0));
    }

    #[test]
    fn changed_source_closes_popup_and_repaints() {
        let mut state = state(vec![lint_at(100.0)]);
        state.open_popup(Some(0), || None);
        let mut changed = lint_at(100.0);
        changed.source_text.push('!');
        assert!(state.set_lints(vec![changed]));
        assert_eq!(state.highlighted_lint, None);
    }

    #[test]
    fn removed_lint_closes_popup_and_repaints() {
        let mut state = state(vec![lint_at(100.0)]);
        state.open_popup(Some(0), || None);
        assert!(state.set_lints(Vec::new()));
        assert_eq!(state.highlighted_lint, None);
    }

    #[test]
    fn removed_suggestion_clears_selected_row_and_repaints() {
        let mut state = state(vec![lint_at(100.0)]);
        state.open_popup(Some(0), || None);
        state.shown_suggestion = Some(1);
        let mut changed = lint_at(100.0);
        changed.lint.suggestions.pop();
        assert!(state.set_lints(vec![changed]));
        assert_eq!(state.highlighted_lint, Some(0));
        assert_eq!(state.shown_suggestion, None);
    }

    #[test]
    fn static_overlay_stops_requesting_frames() {
        let context = egui::Context::default();
        let mut state = state(vec![lint_at(100.0)]);
        for _ in 0..5 {
            paint_frame(&mut state, &context, 0, Vec::new());
        }
        assert_eq!(
            paint_frame(&mut state, &context, 0, Vec::new()),
            Duration::MAX
        );
    }

    #[test]
    fn sidebar_animation_requests_frames_then_stops() {
        let context = egui::Context::default();
        let mut state = state(vec![lint_at(100.0)]);
        state.open_popup(Some(0), || None);
        for _ in 0..30 {
            paint_frame(&mut state, &context, 0, Vec::new());
        }
        state.shown_suggestion = Some(1);
        assert_eq!(
            paint_frame(&mut state, &context, 0, Vec::new()),
            Duration::ZERO
        );
        for _ in 0..100 {
            paint_frame(&mut state, &context, 0, Vec::new());
        }
        assert_eq!(
            state.current_sidebar_position,
            sidebar_target(&state.lints()[0].lint, Some(1))
        );
        assert_eq!(
            paint_frame(&mut state, &context, 0, Vec::new()),
            Duration::MAX
        );
    }

    #[test]
    fn popup_animation_does_not_repaint_other_monitors() {
        let context = egui::Context::default();
        let mut state = state(vec![lint_at(100.0)]);
        state.open_popup(Some(0), || None);
        state.shown_suggestion = Some(1);
        for _ in 0..5 {
            paint_frame(&mut state, &context, 1, Vec::new());
        }
        assert_eq!(state.current_sidebar_position, FIRST_ROW_OFFSET);
        assert_eq!(
            paint_frame(&mut state, &context, 1, Vec::new()),
            Duration::MAX
        );
    }

    #[test]
    fn applying_suggestion_requests_frame_to_clear_popup() {
        let context = egui::Context::default();
        let mut state = state(vec![lint_at(100.0)]);
        state.open_popup(Some(0), || None);
        for _ in 0..30 {
            paint_frame(&mut state, &context, 0, Vec::new());
        }
        let pos = state.popup_layout().unwrap().list.min + egui::vec2(80.0, 20.0);
        for pressed in [true, false] {
            let delay = paint_frame(
                &mut state,
                &context,
                0,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            assert_eq!(delay, Duration::ZERO);
        }
        assert_eq!(state.highlighted_lint, None);
        for _ in 0..30 {
            paint_frame(&mut state, &context, 0, Vec::new());
        }
        assert_eq!(
            paint_frame(&mut state, &context, 0, Vec::new()),
            Duration::MAX
        );
    }

    /// A built-in display at the origin, with an external display to its left and above it.
    const BUILT_IN: egui::Rect =
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1512.0, 982.0));
    const EXTERNAL: egui::Rect =
        egui::Rect::from_min_max(egui::pos2(-3008.0, -392.0), egui::pos2(0.0, 1300.0));
    const SCREENS: [egui::Rect; 2] = [BUILT_IN, EXTERNAL];

    #[test]
    fn to_window_space_moves_rect_by_window_origin() {
        let rect = Rect::new(-2900.0, -300.0, 30.0, 12.0);

        assert_eq!(
            to_window_space(&rect, EXTERNAL),
            Rect::new(108.0, 92.0, 30.0, 12.0)
        );
        assert_eq!(to_window_space(&rect, BUILT_IN), rect);
    }

    #[test]
    fn popup_with_tip_uses_window_coordinates_and_preserves_hit_test_size() {
        let rect = Rect::new(-2900.0, -300.0, 30.0, 12.0);
        let lint = harper_core::linting::Lint::default();

        for tip_height in [0.0, 80.0] {
            let screen_layout =
                popup_layout_for_lint(&rect, EXTERNAL, &lint, FIRST_ROW_OFFSET, tip_height);
            let window_layout = popup_layout_for_lint(
                &to_window_space(&rect, EXTERNAL),
                egui::Rect::from_min_size(egui::Pos2::ZERO, EXTERNAL.size()),
                &lint,
                FIRST_ROW_OFFSET,
                tip_height,
            );

            assert_eq!(
                window_layout.list,
                screen_layout.list.translate(-EXTERNAL.min.to_vec2())
            );
            assert_eq!(
                window_layout.flyout,
                screen_layout.flyout.translate(-EXTERNAL.min.to_vec2())
            );
        }
    }

    #[test]
    fn popup_window_contains_lint() {
        let on_built_in = Rect::new(100.0, 100.0, 30.0, 12.0);
        let on_external = Rect::new(-2900.0, -300.0, 30.0, 12.0);

        assert_eq!(popup_window(&SCREENS, &on_built_in), Some(0));
        assert_eq!(popup_window(&SCREENS, &on_external), Some(1));
    }

    #[test]
    fn popup_window_is_nearest_when_lint_center_is_off_screen() {
        let below_built_in = Rect::new(100.0, 975.0, 30.0, 20.0);
        let left_of_external = Rect::new(-3030.0, 100.0, 30.0, 12.0);

        assert_eq!(popup_window(&SCREENS, &below_built_in), Some(0));
        assert_eq!(popup_window(&SCREENS, &left_of_external), Some(1));
        assert_eq!(popup_window(&[BUILT_IN], &left_of_external), Some(0));
    }

    #[test]
    fn popup_window_picks_one_window_for_lint_on_shared_edge() {
        let on_edge = Rect::new(-15.0, 100.0, 30.0, 12.0);

        assert_eq!(popup_window(&SCREENS, &on_edge), Some(0));
        assert_eq!(popup_window(&[EXTERNAL, BUILT_IN], &on_edge), Some(0));
    }

    /// "teh cat sat on teh mat": lints on both "teh" (chars 0..3 and 15..18).
    fn two_lints(applied: Rc<Cell<Option<usize>>>) -> Vec<ActionableLint> {
        let source = "teh cat sat on teh mat";
        [(0, 3), (15, 18)]
            .into_iter()
            .enumerate()
            .map(|(index, (start, end))| {
                let applied = applied.clone();
                ActionableLint::new(
                    Rect::new(index as f64 * 100.0, 100.0, 40.0, 20.0),
                    "SpellCheck".to_owned(),
                    Lint {
                        span: Span::new(start, end),
                        suggestions: vec![Suggestion::ReplaceWith("the".chars().collect())],
                        ..Lint::default()
                    },
                    source.to_owned(),
                    move |_| applied.set(Some(index)),
                )
            })
            .collect()
    }

    /// `two_lints`, each able to replace the whole text; `replaced` records what was written.
    fn two_replaceable_lints(replaced: Rc<RefCell<Option<String>>>) -> Vec<ActionableLint> {
        two_lints(Rc::default())
            .into_iter()
            .map(|lint| {
                let replaced = replaced.clone();
                lint.with_replace_text(move |text| *replaced.borrow_mut() = Some(text))
            })
            .collect()
    }

    #[test]
    fn fix_all_by_rules_applies_every_first_suggestion() {
        let lints = two_lints(Rc::default());
        assert_eq!(
            fix_all_by_rules(&lints, 0).as_deref(),
            Some("the cat sat on the mat")
        );
    }

    #[test]
    fn fix_all_by_rules_keeps_first_of_overlapping_lints_and_handles_length_changes() {
        let mut lints = two_lints(Rc::default());
        // Overlaps the first lint (0..3) and would rewrite the same characters.
        lints.push(ActionableLint::new(
            Rect::new(0.0, 0.0, 1.0, 1.0),
            "Other".to_owned(),
            Lint {
                span: Span::new(2, 7),
                suggestions: vec![Suggestion::Remove],
                ..Lint::default()
            },
            "teh cat sat on teh mat".to_owned(),
            |_| {},
        ));
        lints[0].lint.suggestions = vec![Suggestion::ReplaceWith("that".chars().collect())];

        assert_eq!(
            fix_all_by_rules(&lints, 1).as_deref(),
            Some("that cat sat on the mat")
        );
    }

    #[test]
    fn fix_all_by_rules_is_none_without_suggestions() {
        let mut lints = two_lints(Rc::default());
        for lint in &mut lints {
            lint.lint.suggestions.clear();
        }
        assert_eq!(fix_all_by_rules(&lints, 0), None);
    }

    #[test]
    fn preview_needs_hover_and_closed_popup_then_tab_replaces_whole_text() {
        let replaced = Rc::new(RefCell::new(None));
        let mut state = state(two_replaceable_lints(replaced.clone()));
        assert_eq!(state.fix_all_preview(), None);
        assert!(!state.apply_fix_all_preview());

        state.set_preview_lint(Some(1));
        state.set_highlighted_lint(Some(0));
        assert_eq!(state.fix_all_preview(), None);
        state.close_popup();

        let preview = state.fix_all_preview().unwrap();
        assert_eq!(preview.text, "the cat sat on the mat");
        assert!(!preview.from_llm);

        assert!(state.apply_fix_all_preview());
        assert_eq!(replaced.borrow().as_deref(), Some("the cat sat on the mat"));
        assert_eq!(state.fix_all_preview(), None);
    }

    #[test]
    fn escape_closes_the_preview_of_this_text_only() {
        let mut state = state(two_replaceable_lints(Rc::default()));
        assert_eq!(state.last_replaceable_lint(), Some(1));
        assert!(!state.run_shortcut(ShortcutAction::CancelAll, None));

        state.set_preview_lint(state.last_replaceable_lint());
        assert!(state.run_shortcut(ShortcutAction::CancelAll, None));
        assert_eq!(state.fix_all_preview(), None);
        assert!(!state.run_shortcut(ShortcutAction::ApplyAll, None));

        state.dismissed_preview = Some("an older text".to_owned());
        assert!(state.fix_all_preview().is_some());
    }

    #[test]
    fn preview_prefers_llm_fix_for_the_exact_text_only() {
        let mut state = state(two_replaceable_lints(Rc::default()));
        state.set_preview_lint(Some(0));
        assert_eq!(
            state.next_llm_request(),
            Some(("teh cat sat on teh mat", Task::Proofread))
        );

        state.set_llm_fix(
            "another text".to_owned(),
            Task::Proofread,
            "nope".to_owned(),
        );
        assert!(!state.fix_all_preview().unwrap().from_llm);

        state.set_llm_fix(
            "teh cat sat on teh mat".to_owned(),
            Task::Proofread,
            "The cat sat on the mat.".to_owned(),
        );
        let preview = state.fix_all_preview().unwrap();
        assert_eq!(preview.text, "The cat sat on the mat.");
        assert!(preview.from_llm);
        assert_eq!(state.next_llm_request(), None);
    }

    #[test]
    fn with_an_llm_the_preview_waits_for_its_answer_and_one_tab_is_enough() {
        let text = "teh cat sat on teh mat";
        let mut state = state(two_replaceable_lints(Rc::default()));
        state.set_preview_lint(Some(0));
        assert!(state.set_llm_enabled(true));
        assert_eq!(state.fix_all_preview(), None);

        // The LLM changed nothing (or failed): Harper's suggestions show.
        state.set_llm_fix(text.to_owned(), Task::Proofread, text.to_owned());
        assert!(!state.fix_all_preview().unwrap().from_llm);

        state.set_llm_fix(text.to_owned(), Task::Proofread, "teh cat sat.".to_owned());
        assert!(state.fix_all_preview().unwrap().from_llm);
        assert!(!state.take_accepted());
        assert!(state.apply_fix_all_preview());
        assert!(state.take_accepted() && !state.take_accepted());

        // The accepted text still has a lint ("teh"), and gets no second card or request.
        let mut accepted = two_replaceable_lints(Rc::default());
        accepted.truncate(1);
        accepted[0].source_text = "teh cat sat.".to_owned();
        state.set_lints(accepted);
        state.set_preview_lint(Some(0));
        assert_eq!(state.fix_all_preview(), None);
        assert_eq!(state.next_llm_request(), None);
    }

    #[test]
    fn tab_before_the_llm_answers_is_held_until_esc_or_more_typing() {
        let text = "teh cat sat on teh mat";
        for given_up in [
            None,
            Some(ShortcutAction::CancelAll),
            Some(ShortcutAction::Dismiss),
        ] {
            let replaced = Rc::new(RefCell::new(None));
            let mut state = state(two_replaceable_lints(replaced.clone()));
            state.set_llm_enabled(true);
            state.set_preview_lint(Some(0));
            // The card is up, without a text yet, and takes Tab and Esc.
            assert_eq!(state.fix_all_preview(), None);
            assert!(state.can_accept_preview() && state.can_cancel_preview());
            assert!(state.run_shortcut(ShortcutAction::ApplyAll, None));
            assert_eq!(*replaced.borrow(), None);

            match given_up {
                Some(ShortcutAction::CancelAll) => {
                    assert!(state.run_shortcut(ShortcutAction::CancelAll, None));
                }
                // Typing on hides the card.
                Some(_) => {
                    state.set_preview_lint(None);
                    state.set_preview_lint(Some(0));
                }
                None => {}
            }
            state.set_llm_fix(text.to_owned(), Task::Proofread, "The cat sat.".to_owned());
            let expected = given_up.is_none().then_some("The cat sat.");
            assert_eq!(replaced.borrow().as_deref(), expected);
        }
    }

    fn selection(text: &str, replaced: Rc<RefCell<Option<String>>>) -> Option<TextSelection> {
        Some(TextSelection::new(
            Rect::new(10.0, 500.0, 8.0, 16.0),
            text.to_owned(),
            move |new_text| *replaced.borrow_mut() = Some(new_text),
        ))
    }

    #[test]
    fn selection_is_reviewed_then_rewritten_on_request_and_tab_replaces_it() {
        let replaced = Rc::new(RefCell::new(None));
        let mut state = state(two_replaceable_lints(Rc::default()));
        state.set_preview_lint(Some(0));

        // The selection goes to the LLM first and hides the whole-text preview.
        assert!(state.set_selection(selection("see you tomorow", replaced.clone())));
        assert_eq!(state.fix_all_preview(), None);
        assert_eq!(
            state.next_llm_request(),
            Some(("see you tomorow", Task::Proofread))
        );
        // No card, and no swallowed key, until the LLM answers.
        assert_eq!(state.selection_review(), None);
        assert!(!state.can_cancel_preview() && !state.can_accept_preview());

        state.set_llm_fix(
            "see you tomorow".to_owned(),
            Task::Proofread,
            "see you tomorrow".to_owned(),
        );
        assert_eq!(
            state.selection_review(),
            Some(SelectionReview::Suggestion("see you tomorrow".to_owned()))
        );
        assert!(state.can_accept_preview());

        // The drawn card takes the mouse, so its button can be clicked.
        paint_frame(&mut state, &egui::Context::default(), 0, Vec::new());
        // Every OS poll refreshes the lints; the card must keep taking the mouse after it.
        state.set_lints(Vec::new());
        assert_eq!(
            state.hit_target_at_pos(egui::pos2(20.0, 480.0)),
            HitTarget::Popup
        );
        assert_eq!(
            state.hit_target_at_pos(egui::pos2(20.0, 300.0)),
            HitTarget::None
        );

        // The button asks for the rewrite of the same selection.
        state.rewrite_selection_as(Task::MyTone);
        assert_eq!(state.selection_review(), Some(SelectionReview::Pending));
        assert_eq!(
            state.next_llm_request(),
            Some(("see you tomorow", Task::MyTone))
        );
        state.set_llm_fix(
            "see you tomorow".to_owned(),
            Task::MyTone,
            "Catch you tomorrow!".to_owned(),
        );
        assert!(state.can_accept_preview());

        // Another option asks again, and so does the option already on screen.
        for _ in 0..2 {
            state.rewrite_selection_as(Task::Shorter);
            assert_eq!(state.selection_review(), Some(SelectionReview::Pending));
            assert_eq!(
                state.next_llm_request(),
                Some(("see you tomorow", Task::Shorter))
            );
            state.set_llm_fix(
                "see you tomorow".to_owned(),
                Task::Shorter,
                "See you then!".to_owned(),
            );
        }

        // The rewrite shows in a modal in the middle of the screen, which also takes the mouse.
        // egui measures a centered area on its first frame and places it on the second.
        let context = egui::Context::default();
        assert_eq!(
            paint_frame(&mut state, &context, 0, Vec::new()),
            Duration::ZERO
        );
        paint_frame(&mut state, &context, 0, Vec::new());
        assert_eq!(
            state.hit_target_at_pos(SCREENS[0].center()),
            HitTarget::Popup
        );
        assert_eq!(
            state.hit_target_at_pos(egui::pos2(20.0, 480.0)),
            HitTarget::None
        );

        assert!(state.run_shortcut(ShortcutAction::ApplyAll, None));
        assert_eq!(replaced.borrow().as_deref(), Some("See you then!"));
        assert_eq!(state.selection_review(), None);
    }

    #[test]
    fn selection_card_and_rewrite_modal_stop_requesting_frames() {
        let mut state = state(Vec::new());
        state.set_selection(selection("all good here", Rc::default()));
        state.set_llm_fix(
            "all good here".to_owned(),
            Task::Proofread,
            "All good.".to_owned(),
        );
        let context = egui::Context::default();
        let delays: Vec<_> = (0..12)
            .map(|_| paint_frame(&mut state, &context, 0, Vec::new()))
            .collect();
        assert_eq!(delays[11], Duration::MAX);

        state.rewrite_selection_as(Task::MyTone);
        state.set_llm_fix(
            "all good here".to_owned(),
            Task::MyTone,
            "Everything is fine.".to_owned(),
        );
        let delays: Vec<_> = (0..12)
            .map(|_| paint_frame(&mut state, &context, 0, Vec::new()))
            .collect();
        assert_eq!(delays[11], Duration::MAX);
    }

    #[test]
    fn escape_closes_the_selection_card_until_the_selection_changes() {
        let mut state = state(Vec::new());
        state.set_selection(selection("all good here", Rc::default()));
        state.set_llm_fix(
            "all good here".to_owned(),
            Task::Proofread,
            "all good here".to_owned(),
        );
        assert_eq!(state.selection_review(), Some(SelectionReview::Unchanged));

        assert!(state.run_shortcut(ShortcutAction::CancelAll, None));
        assert_eq!(state.selection_review(), None);
        assert!(!state.set_selection(selection("all good here", Rc::default())));
        assert_eq!(state.selection_review(), None);

        // Selecting something else and coming back starts over.
        state.set_selection(None);
        state.set_selection(selection("all good here", Rc::default()));
        assert_eq!(state.selection_review(), Some(SelectionReview::Unchanged));
    }

    #[test]
    fn preview_is_absent_when_editor_cannot_replace_text() {
        let mut state = state(two_lints(Rc::default()));
        state.set_preview_lint(Some(0));
        assert_eq!(state.fix_all_preview(), None);
    }

    #[test]
    fn shortcut_target_prefers_lint_touching_caret() {
        let lints = two_lints(Rc::default());
        assert_eq!(target_lint(&lints, None, Some(16), true), Some(1));
        assert_eq!(target_lint(&lints, None, Some(18), true), Some(1));
        assert_eq!(target_lint(&lints, None, Some(0), true), Some(0));
    }

    #[test]
    fn shortcut_target_falls_back_to_closest_lint_before_caret() {
        let lints = two_lints(Rc::default());
        assert_eq!(target_lint(&lints, None, Some(10), true), Some(0));
        assert_eq!(target_lint(&lints, None, Some(22), true), Some(1));
    }

    #[test]
    fn shortcut_target_without_caret_is_last_lint_and_popup_wins() {
        let lints = two_lints(Rc::default());
        assert_eq!(target_lint(&lints, None, None, true), Some(1));
        assert_eq!(target_lint(&lints, Some(0), Some(22), true), Some(0));
    }

    #[test]
    fn shortcut_target_skips_lints_without_suggestions_only_when_applying() {
        let mut lints = two_lints(Rc::default());
        lints[1].lint.suggestions.clear();
        assert_eq!(target_lint(&lints, None, Some(18), true), Some(0));
        assert_eq!(target_lint(&lints, None, Some(18), false), Some(1));
    }

    #[test]
    fn utf16_offsets_convert_to_char_offsets() {
        // "😀" is one char but two UTF-16 units.
        assert_eq!(utf16_to_char_offset("😀 teh", 3), 2);
        assert_eq!(utf16_to_char_offset("abc", 99), 3);
    }

    #[test]
    fn apply_shortcut_applies_first_suggestion_and_closes_popup() {
        let applied = Rc::new(Cell::new(None));
        let mut state = state(two_lints(applied.clone()));
        state.set_highlighted_lint(Some(0));

        assert!(state.run_shortcut(ShortcutAction::ApplyFirst, Some(18)));
        assert_eq!(applied.get(), Some(0));
        assert_eq!(state.highlighted_lint, None);
    }

    #[test]
    fn dismiss_shortcut_ignores_lint_at_caret() {
        let ignored = Rc::new(Cell::new(None));
        let ignored_in_callback = ignored.clone();
        let mut state = RenderState::new(
            two_lints(Rc::default()),
            Box::new(move |lint: &Lint, _: &Document| {
                ignored_in_callback.set(Some(lint.span.start))
            }),
            Box::new(|_| {}),
            Box::new(|_| {}),
            Box::new(|| {}),
        );

        assert!(state.run_shortcut(ShortcutAction::Dismiss, Some(17)));
        assert_eq!(ignored.get(), Some(15));
    }

    #[test]
    fn shortcut_with_no_lint_before_caret_does_nothing() {
        let applied = Rc::new(Cell::new(None));
        let mut lints = two_lints(applied.clone());
        lints.remove(0);
        let mut state = state(lints);

        assert!(!state.run_shortcut(ShortcutAction::ApplyFirst, Some(5)));
        assert_eq!(applied.get(), None);
    }
}
