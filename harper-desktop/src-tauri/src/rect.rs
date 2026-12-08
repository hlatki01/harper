use crate::color::Color;
use harper_core::linting::{Lint, Suggestion};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Constructs a copy of the Rect, with the given amount of padding around the original.
    pub fn with_padding(&self, n: f64) -> Self {
        Self {
            x: self.x - n,
            y: self.y - n,
            width: self.width + 2.0 * n,
            height: self.height + 2.0 * n,
        }
    }

    /// Similar to [`Self::with_padding`], but preconfigured to a value that is forgiving to the
    /// user.
    pub fn with_friendly_padding(&self) -> Self {
        self.with_padding(2.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColoredRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub color: Color,
}

/// A Harper lint paired with the screen-space rectangle where it should be rendered.
///
/// Harper owns the lint details and accessibility owns the geometry; this type keeps both pieces
/// together without duplicating lint fields into highlighter-specific strings.
#[derive(Debug, Clone, PartialEq)]
pub struct PositionedLint {
    pub rect: Rect,
    pub lint: Lint,
}

/// A Harper lint paired with geometry, source context, and an OS-specific suggestion action.
///
/// The highlighter owns rendering and interaction, but the OS broker is the only layer that knows how
/// to mutate the underlying text element. Storing a one-shot callback here keeps those responsibilities
/// connected without teaching rendering code about Accessibility APIs.
pub struct ActionableLint {
    pub rect: Rect,
    pub rule_name: String,
    pub lint: Lint,
    pub source_text: String,
    apply_suggestion: Option<Box<dyn FnOnce(Suggestion)>>,
    /// Replaces the whole text of the editor this lint came from. `None` when unsupported.
    replace_text: Option<Box<dyn FnOnce(String)>>,
}

/// The text the user selected in an editor, with the OS-specific action that replaces it.
pub struct TextSelection {
    /// Where the selection starts on screen.
    pub rect: Rect,
    pub text: String,
    replace: Option<Box<dyn FnOnce(String)>>,
}

impl TextSelection {
    pub fn new(rect: Rect, text: String, replace: impl FnOnce(String) + 'static) -> Self {
        Self {
            rect,
            text,
            replace: Some(Box::new(replace)),
        }
    }

    /// Puts `new_text` in place of the selected text. Only the first call does anything.
    pub fn replace(&mut self, new_text: String) {
        if let Some(replace) = self.replace.take() {
            replace(new_text);
        }
    }
}

impl PositionedLint {
    pub fn new(rect: Rect, lint: Lint) -> Self {
        Self { rect, lint }
    }
}

impl ActionableLint {
    pub fn new(
        rect: Rect,
        rule_name: String,
        lint: Lint,
        source_text: String,
        apply_suggestion: impl FnOnce(Suggestion) + 'static,
    ) -> Self {
        Self {
            rect,
            rule_name,
            lint,
            source_text,
            apply_suggestion: Some(Box::new(apply_suggestion)),
            replace_text: None,
        }
    }

    /// Adds the action that replaces the editor's whole text, used to fix every lint at once.
    pub fn with_replace_text(mut self, replace_text: impl FnOnce(String) + 'static) -> Self {
        self.replace_text = Some(Box::new(replace_text));
        self
    }

    pub fn can_replace_text(&self) -> bool {
        self.replace_text.is_some()
    }

    pub fn replace_text(&mut self, new_text: String) {
        if let Some(replace_text) = self.replace_text.take() {
            replace_text(new_text);
        }
    }

    pub fn apply_suggestion(&mut self, suggestion: Suggestion) {
        if let Some(apply_suggestion) = self.apply_suggestion.take() {
            apply_suggestion(suggestion);
        }
    }
}

impl ColoredRect {
    pub fn new(x: f64, y: f64, width: f64, height: f64, color: Color) -> Self {
        Self {
            x,
            y,
            width,
            height,
            color,
        }
    }
}
