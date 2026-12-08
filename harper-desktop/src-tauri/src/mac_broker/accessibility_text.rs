use super::text_handler::{TextHandler, TextTarget};
use accessibility::attribute::{AXAttribute, AXUIElementAttributes};
use accessibility::ui_element::AXUIElement;
use accessibility::{Error, TreeVisitor, TreeWalker, TreeWalkerFlow};
use accessibility_sys::{
    AXUIElementCopyParameterizedAttributeValue, AXValueCreate, AXValueGetType, AXValueGetValue,
    AXValueRef, kAXBoundsForRangeParameterizedAttribute, kAXErrorIllegalArgument, kAXErrorNoValue,
    kAXErrorParameterizedAttributeUnsupported, kAXErrorSuccess, kAXSelectedTextAttribute,
    kAXValueTypeCFRange, kAXValueTypeCGRect,
};
use core::{ffi::c_void, mem::MaybeUninit};
use core_foundation::base::{CFRange, CFType, TCFType};
use core_foundation::string::CFString;
use harper_core::{Span, linting::Suggestion};
use objc2_foundation::NSRect;
use std::sync::Arc;
use std::{
    cell::{Cell, RefCell},
    ptr,
};

use crate::rect::{ActionableLint, Rect, TextSelection};

use super::LintCallback;

/// Outcome of asking macOS for the bounds of a text range.
pub enum TextRangeBoundsProbe {
    Success(Rect),
    Unavailable,
    InvalidRangeValue,
    AxError(i32),
}

impl TextRangeBoundsProbe {
    /// Returns true only when the probe produced non-zero text geometry.
    pub fn has_usable_text_metrics(self) -> bool {
        matches!(self, Self::Success(_))
    }
}

/// Converts a Core Foundation value to a Rust string when it is a `CFString`.
pub fn cf_type_to_string(value: &CFType) -> Option<String> {
    value
        .instance_of::<CFString>()
        .then(|| unsafe { CFString::wrap_under_get_rule(value.as_CFTypeRef() as _) }.to_string())
}

/// Reads the selection of a text element as a UTF-16 start offset and length. A length of zero
/// is a caret.
pub fn selected_text_range(element: &AXUIElement) -> Option<(usize, usize)> {
    let attr = CFString::new(accessibility_sys::kAXSelectedTextRangeAttribute);
    let mut value = ptr::null();
    let error = unsafe {
        accessibility_sys::AXUIElementCopyAttributeValue(
            element.as_concrete_TypeRef(),
            attr.as_concrete_TypeRef(),
            &mut value,
        )
    };
    if error != kAXErrorSuccess || value.is_null() {
        return None;
    }

    let value = unsafe { CFType::wrap_under_create_rule(value) };
    let ax_value = value.as_CFTypeRef() as AXValueRef;
    if unsafe { AXValueGetType(ax_value) } != kAXValueTypeCFRange {
        return None;
    }

    let mut range = MaybeUninit::<CFRange>::uninit();
    let ok = unsafe {
        AXValueGetValue(
            ax_value,
            kAXValueTypeCFRange,
            range.as_mut_ptr() as *mut c_void,
        )
    };
    if !ok {
        return None;
    }

    let range = unsafe { range.assume_init() };
    Some((
        usize::try_from(range.location).ok()?,
        usize::try_from(range.length).ok()?,
    ))
}

/// Where `selected` sits in `text`, as a char span: at the offset the app reports or, for apps
/// whose offsets do not count like their text (line breaks in Chromium editors), at its only
/// occurrence. `None` when the place cannot be told for sure.
fn selection_span(text: &str, selected: &str, utf16_start: usize) -> Option<Span<char>> {
    let length = selected.chars().count();
    let mut units = 0;
    let at_offset = text
        .char_indices()
        .enumerate()
        .find(|(_, (_, c))| {
            let here = units >= utf16_start;
            units += c.len_utf16();
            here
        })
        .filter(|(_, (byte, _))| text[*byte..].starts_with(selected))
        .map(|(start, _)| start);

    let start = at_offset.or_else(|| {
        let mut places = text.match_indices(selected);
        let (byte, _) = places.next().filter(|_| places.next().is_none())?;
        Some(text[..byte].chars().count())
    })?;
    Some(Span::new(start, start + length))
}

/// Reads the text selected in `target`'s editor, whose whole text is `text`.
///
/// Selections of a single word are left alone: there is nothing to review in them.
fn read_selection(
    target: &TextTarget,
    text: &str,
    handler: Arc<dyn TextHandler>,
) -> Option<TextSelection> {
    let (utf16_start, utf16_length) = selected_text_range(&target.element)?;
    if utf16_length == 0 {
        return None;
    }
    let attribute = AXAttribute::<CFType>::new(&CFString::new(kAXSelectedTextAttribute));
    let selected = target
        .element
        .attribute(&attribute)
        .ok()
        .and_then(|value| cf_type_to_string(&value))
        .unwrap_or_else(|| {
            let units: Vec<u16> = text
                .encode_utf16()
                .skip(utf16_start)
                .take(utf16_length)
                .collect();
            String::from_utf16_lossy(&units)
        });
    selected.split_whitespace().nth(1)?;

    let span = selection_span(text, &selected, utf16_start)?;
    let rect = element_rect_for_text_range_with_fallback(&target.element, text, span.start, 1)?;
    let (target, source) = (target.clone(), text.to_owned());
    Some(TextSelection::new(rect, selected, move |new_text| {
        let chars: Vec<char> = source.chars().collect();
        let replaced: String = chars[..span.start]
            .iter()
            .copied()
            .chain(new_text.chars())
            .chain(chars[span.end..].iter().copied())
            .collect();
        let (span, replacement) = changed_span(&source, &replaced);
        if let Err(error) = handler.write_text(
            &target,
            &source,
            span,
            &Suggestion::ReplaceWith(replacement),
        ) {
            eprintln!("Unable to replace the selection: {error}");
        }
    }))
}

pub fn probe_element_rect_for_text_range(
    element: &AXUIElement,
    start_index: isize,
    length: isize,
) -> TextRangeBoundsProbe {
    let range = CFRange {
        location: start_index,
        length,
    };

    let range_value_ref = unsafe {
        AXValueCreate(
            kAXValueTypeCFRange,
            &range as *const CFRange as *const c_void,
        )
    };

    if range_value_ref.is_null() {
        return TextRangeBoundsProbe::InvalidRangeValue;
    }

    let range_value = unsafe { CFType::wrap_under_create_rule(range_value_ref as _) };
    let attr = CFString::new(kAXBoundsForRangeParameterizedAttribute);
    let mut value = ptr::null();

    let error = unsafe {
        AXUIElementCopyParameterizedAttributeValue(
            element.as_concrete_TypeRef(),
            attr.as_concrete_TypeRef(),
            range_value.as_CFTypeRef(),
            &mut value,
        )
    };

    if error == kAXErrorNoValue || error == kAXErrorParameterizedAttributeUnsupported {
        return TextRangeBoundsProbe::Unavailable;
    }

    if error != kAXErrorSuccess {
        return TextRangeBoundsProbe::AxError(error);
    }

    if value.is_null() {
        return TextRangeBoundsProbe::Unavailable;
    }

    let value = unsafe { CFType::wrap_under_create_rule(value) };
    let ax_value = value.as_CFTypeRef() as AXValueRef;
    let value_type = unsafe { AXValueGetType(ax_value) };

    if value_type != kAXValueTypeCGRect {
        return TextRangeBoundsProbe::Unavailable;
    }

    let mut rect = MaybeUninit::<NSRect>::uninit();

    let ok = unsafe {
        AXValueGetValue(
            ax_value,
            kAXValueTypeCGRect,
            rect.as_mut_ptr() as *mut c_void,
        )
    };

    if !ok {
        return TextRangeBoundsProbe::Unavailable;
    }

    let rect = unsafe { rect.assume_init() };

    let rect = Rect {
        x: rect.origin.x,
        y: rect.origin.y,
        width: rect.size.width,
        height: rect.size.height,
    };

    if rect_has_usable_text_metrics(rect) {
        TextRangeBoundsProbe::Success(rect)
    } else {
        TextRangeBoundsProbe::Unavailable
    }
}

/// Returns whether a text rectangle has enough geometry to render a highlight.
fn rect_has_usable_text_metrics(rect: Rect) -> bool {
    rect.width > 0.0 && rect.height > 0.0
}

/// Collects lint rectangles while walking supported text elements in an AX tree.
pub struct RectCollector<'a> {
    rects: RefCell<Vec<ActionableLint>>,
    /// The selection of the first text element that has one.
    selection: RefCell<Option<TextSelection>>,
    pid: i32,
    bundle_id: Arc<str>,
    handler: Arc<dyn TextHandler>,
    expected_rect_count: Cell<usize>,
    read_failed: Cell<bool>,
    lint_text: RefCell<&'a mut LintCallback<'a>>,
}

impl TreeVisitor for RectCollector<'_> {
    fn enter_element(&self, element: &AXUIElement) -> TreeWalkerFlow {
        if !is_supported_text_element(element) {
            return TreeWalkerFlow::Continue;
        }

        let target = TextTarget {
            pid: self.pid,
            bundle_id: self.bundle_id.clone(),
            element: element.clone(),
        };
        let Ok(string) = self.handler.read_text(&target) else {
            self.read_failed.set(true);
            return TreeWalkerFlow::Continue;
        };

        let mut selection = self.selection.borrow_mut();
        if selection.is_none() {
            *selection = read_selection(&target, &string, self.handler.clone());
        }

        let mut rects = self.rects.borrow_mut();
        let organized_lints = (self.lint_text.borrow_mut())(&string);

        for (rule_name, lints) in organized_lints {
            for lint in lints {
                self.expected_rect_count
                    .set(self.expected_rect_count.get() + 1);

                if let Some(rect) = element_rect_for_text_range_with_fallback(
                    element,
                    &string,
                    lint.span.start,
                    lint.span.len(),
                ) {
                    let target = target.clone();
                    let source_text = string.clone();
                    let suggestion_source_text = string.clone();
                    let span = lint.span;
                    let handler = self.handler.clone();
                    let replace_target = target.clone();
                    let replace_source_text = string.clone();
                    let replace_handler = self.handler.clone();

                    rects.push(
                        ActionableLint::new(
                            rect,
                            rule_name.clone(),
                            lint,
                            source_text,
                            move |suggestion| {
                                if let Err(error) = handler.write_text(
                                    &target,
                                    &suggestion_source_text,
                                    span,
                                    &suggestion,
                                ) {
                                    eprintln!("Unable to apply suggestion: {error}");
                                }
                            },
                        )
                        // A whole-text replacement is one suggestion over the part that changed,
                        // so every app-specific handler supports it without new code.
                        .with_replace_text(move |new_text| {
                            let (span, replacement) = changed_span(&replace_source_text, &new_text);
                            if let Err(error) = replace_handler.write_text(
                                &replace_target,
                                &replace_source_text,
                                span,
                                &Suggestion::ReplaceWith(replacement),
                            ) {
                                eprintln!("Unable to replace text: {error}");
                            }
                        }),
                    );
                }
            }
        }

        TreeWalkerFlow::Continue
    }
    fn exit_element(&self, _element: &AXUIElement) {}
}

/// The smallest edit that turns `old` into `new`: the span of `old` between their common prefix
/// and suffix, and what replaces it. Editing only that part keeps mentions, formatting and line
/// breaks outside it untouched in rich editors.
pub(super) fn changed_span(old: &str, new: &str) -> (Span<char>, Vec<char>) {
    let old: Vec<char> = old.chars().collect();
    let new: Vec<char> = new.chars().collect();
    let shortest = old.len().min(new.len());
    let prefix = (0..shortest).take_while(|&i| old[i] == new[i]).count();
    let suffix = (0..shortest - prefix)
        .take_while(|&i| old[old.len() - 1 - i] == new[new.len() - 1 - i])
        .count();

    (
        Span::new(prefix, old.len() - suffix),
        new[prefix..new.len() - suffix].to_vec(),
    )
}

impl<'a> RectCollector<'a> {
    pub fn new(
        lint_text: &'a mut LintCallback,
        pid: i32,
        bundle_id: Arc<str>,
        handler: Arc<dyn TextHandler>,
    ) -> Self {
        Self {
            pid,
            bundle_id,
            handler,
            rects: RefCell::new(Vec::new()),
            selection: RefCell::new(None),
            expected_rect_count: Cell::new(0),
            read_failed: Cell::new(false),
            lint_text: RefCell::new(lint_text),
        }
    }

    pub fn take_selection(&self) -> Option<TextSelection> {
        self.selection.take()
    }

    pub fn unwrap_rects(self) -> Option<Vec<ActionableLint>> {
        let rects = self.rects.into_inner();

        if rects.is_empty() && (self.expected_rect_count.get() > 0 || self.read_failed.get()) {
            None
        } else {
            Some(rects)
        }
    }
}

/// Returns whether an accessibility element has a text role Harper can lint.
pub fn is_supported_text_element(el: &AXUIElement) -> bool {
    if let Ok(role) = el.role() {
        return is_supported_text_role(&role.to_string());
    }

    false
}

/// Returns whether an AX role represents editable text supported by the highlighter.
fn is_supported_text_role(role: &str) -> bool {
    matches!(role, "AXTextArea" | "AXTextField")
}

/// Collects `AXStaticText` descendants with their string values.
///
/// Chromium-based apps (e.g. Slack) report degenerate `AXBoundsForRange`
/// rects on the editable `AXTextArea` wrapper but expose usable bounds on the
/// `AXStaticText` leaf nodes inside it.
struct StaticTextCollector {
    texts: RefCell<Vec<(AXUIElement, String)>>,
}

impl StaticTextCollector {
    fn new() -> Self {
        Self {
            texts: RefCell::new(Vec::new()),
        }
    }

    fn into_texts(self) -> Vec<(AXUIElement, String)> {
        self.texts.into_inner()
    }
}

impl TreeVisitor for StaticTextCollector {
    fn enter_element(&self, element: &AXUIElement) -> TreeWalkerFlow {
        if let Ok(role) = element.role()
            && role == "AXStaticText"
            && let Ok(value) = element.value()
            && let Some(string) = cf_type_to_string(&value)
            && !string.is_empty()
        {
            self.texts.borrow_mut().push((element.clone(), string));
        }

        TreeWalkerFlow::Continue
    }

    fn exit_element(&self, _element: &AXUIElement) {}
}

/// Finds `needle` within `haystack` starting at char offset `from`.
fn find_char_subslice(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }

    let end = haystack.len() - needle.len();
    (from..=end).find(|&i| haystack[i..i + needle.len()] == *needle)
}

/// Resolves text-range bounds, falling back to `AXStaticText` descendants
/// when the element itself reports unusable bounds (Chromium-based apps).
pub fn element_rect_for_text_range_with_fallback(
    element: &AXUIElement,
    full_text: &str,
    start_index: usize,
    length: usize,
) -> Option<Rect> {
    if let Ok(Some(rect)) =
        element_rect_for_text_range(element, start_index as isize, length as isize)
    {
        return Some(rect);
    }

    let walker = TreeWalker::new();
    let collector = StaticTextCollector::new();
    walker.walk(element, &collector);

    let full_chars: Vec<char> = full_text.chars().collect();
    let mut cursor = 0usize;

    for (child, child_text) in collector.into_texts() {
        let child_chars: Vec<char> = child_text.chars().collect();
        // Locate this child's text within the parent value, starting at the
        // cursor, to absorb any separators the parent inserts between children.
        let Some(child_start) = find_char_subslice(&full_chars, &child_chars, cursor) else {
            continue;
        };
        let child_end = child_start + child_chars.len();

        if start_index >= child_start
            && start_index + length <= child_end
            && let Ok(Some(rect)) = element_rect_for_text_range(
                &child,
                (start_index - child_start) as isize,
                length as isize,
            )
        {
            return Some(rect);
        }

        cursor = child_end;
    }

    None
}

fn element_rect_for_text_range(
    element: &AXUIElement,
    start_index: isize,
    length: isize,
) -> Result<Option<Rect>, Error> {
    match probe_element_rect_for_text_range(element, start_index, length) {
        TextRangeBoundsProbe::Success(rect) => Ok(Some(rect)),
        TextRangeBoundsProbe::InvalidRangeValue => Err(Error::Ax(kAXErrorIllegalArgument)),
        TextRangeBoundsProbe::AxError(error) => Err(Error::Ax(error)),
        TextRangeBoundsProbe::Unavailable => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rect::Rect;

    #[test]
    fn changed_span_covers_only_the_edited_middle() {
        let edit = |old, new| {
            let (span, text) = changed_span(old, new);
            (span.start, span.end, text.into_iter().collect::<String>())
        };

        assert_eq!(
            edit("hi @bob teh end\nok", "hi @bob the end\nok"),
            (9, 11, "he".to_owned())
        );
        assert_eq!(edit("aa", "a"), (1, 2, String::new()));
        assert_eq!(edit("a", "aa"), (1, 1, "a".to_owned()));
        assert_eq!(edit("same", "same"), (4, 4, String::new()));
    }

    #[test]
    fn selection_is_found_at_its_offset_or_at_its_only_occurrence() {
        let span = |text, selected, start| {
            selection_span(text, selected, start).map(|span| (span.start, span.end))
        };

        // "😀" is one char and two UTF-16 units.
        assert_eq!(span("😀 see you soon", "you soon", 7), Some((6, 14)));
        // The app left the line break out of its offsets: the only occurrence is used.
        assert_eq!(span("hi all\nsee you soon", "you soon", 10), Some((11, 19)));
        // Two candidates and none at the offset: no guessing.
        assert_eq!(span("see you\nsee you", "see you", 3), None);
        assert_eq!(span("see you", "gone", 0), None);
    }

    #[test]
    fn supported_text_roles_include_text_area_and_text_field() {
        assert!(is_supported_text_role("AXTextArea"));
        assert!(is_supported_text_role("AXTextField"));
    }

    #[test]
    fn supported_text_roles_reject_unrelated_roles() {
        assert!(!is_supported_text_role("AXButton"));
        assert!(!is_supported_text_role("AXStaticText"));
        assert!(!is_supported_text_role(""));
    }

    #[test]
    fn finds_char_subslice_respecting_offset() {
        let haystack: Vec<char> = "one\ntwo two".chars().collect();
        let needle: Vec<char> = "two".chars().collect();

        assert_eq!(find_char_subslice(&haystack, &needle, 0), Some(4));
        assert_eq!(find_char_subslice(&haystack, &needle, 5), Some(8));
        assert_eq!(find_char_subslice(&haystack, &needle, 9), None);
        assert_eq!(find_char_subslice(&haystack, &[], 0), None);
        assert_eq!(find_char_subslice(&[], &needle, 0), None);
    }

    #[test]
    fn text_range_bounds_probe_requires_non_zero_geometry() {
        let usable = TextRangeBoundsProbe::Success(Rect {
            x: 10.0,
            y: 20.0,
            width: 1.0,
            height: 12.0,
        });
        let unavailable = TextRangeBoundsProbe::Unavailable;

        assert!(usable.has_usable_text_metrics());
        assert!(!unavailable.has_usable_text_metrics());
        assert!(rect_has_usable_text_metrics(Rect {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        }));
        assert!(!rect_has_usable_text_metrics(Rect {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 1.0,
        }));
    }
}
