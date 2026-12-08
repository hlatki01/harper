use super::super::accessibility_text::{cf_type_to_string, changed_span};
use super::{DefaultTextHandler, TextHandler, TextResult, TextTarget};
use accessibility::{attribute::AXUIElementAttributes, ui_element::AXUIElement};
use accessibility_sys::{
    AXUIElementCopyParameterizedAttributeValue, AXValueCreate, AXValueGetValue, AXValueRef,
    kAXErrorSuccess, kAXValueTypeCFRange,
};
use core_foundation::{
    base::{CFRange, CFType, TCFType},
    string::CFString,
};
use harper_core::{Span, linting::Suggestion};
use std::ptr;
/// Reads Discord's AX text but commits edits through native input to update its draft model.
pub struct DiscordTextHandler;
impl TextHandler for DiscordTextHandler {
    fn read_text(&self, target: &TextTarget) -> TextResult<String> {
        DefaultTextHandler.read_text(target)
    }
    fn write_text(
        &self,
        target: &TextTarget,
        snapshot: &str,
        span: Span<char>,
        suggestion: &Suggestion,
    ) -> TextResult<()> {
        let edits = line_edits(snapshot, span.start..span.end, suggestion)
            .ok_or("replacement adds or removes line breaks")?;
        let mut current: Vec<char> = snapshot.chars().collect();
        for (index, (range, edit)) in edits.into_iter().enumerate() {
            let text: String = current.iter().collect();
            if index > 0 {
                wait_for_text(&target.element, &text)?;
            }
            apply_discord_edit(target.pid, &target.element, &text, range.clone(), &edit)?;
            edit.apply(Span::new(range.start, range.end), &mut current);
        }
        Ok(())
    }
}

/// Splits an edit so that no piece types a line break: Enter sends the message in chat apps.
///
/// A replacement that keeps the line breaks of the text it replaces becomes one edit per changed
/// line, last line first, so each edit leaves the offsets of the ones after it untouched. `None`
/// when the replacement adds or removes line breaks.
fn line_edits(
    snapshot: &str,
    span: std::ops::Range<usize>,
    suggestion: &Suggestion,
) -> Option<Vec<(std::ops::Range<usize>, Suggestion)>> {
    let new: String = match suggestion {
        Suggestion::ReplaceWith(new) if new.contains(&'\n') => new.iter().collect(),
        _ => return Some(vec![(span, suggestion.clone())]),
    };
    let old: String = snapshot
        .chars()
        .skip(span.start)
        .take(span.end.saturating_sub(span.start))
        .collect();
    if old.matches('\n').count() != new.matches('\n').count() {
        return None;
    }

    let mut line_start = span.start;
    let mut edits = Vec::new();
    for (old_line, new_line) in old.split('\n').zip(new.split('\n')) {
        if old_line != new_line {
            let (changed, replacement) = changed_span(old_line, new_line);
            edits.push((
                line_start + changed.start..line_start + changed.end,
                Suggestion::ReplaceWith(replacement),
            ));
        }
        line_start += old_line.chars().count() + 1;
    }
    edits.reverse();
    Some(edits)
}

/// Waits until the editor shows `expected`: the native input of the previous edit lands later.
fn wait_for_text(element: &AXUIElement, expected: &str) -> TextResult<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    loop {
        if cf_type_to_string(&element.value()?).as_deref() == Some(expected) {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err("editor did not take the previous edit".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}
/// Maps Harper's character span to the UTF-16 selection and text a native editor needs.
/// Rejects stale snapshots rather than editing whatever now occupies the same offsets.
fn discord_edit(
    snapshot: &str,
    current: &str,
    span: std::ops::Range<usize>,
    suggestion: &Suggestion,
) -> Option<(CFRange, String)> {
    if snapshot != current || span.start > span.end || span.end > snapshot.chars().count() {
        return None;
    }
    let (start, replacement) = match suggestion {
        Suggestion::InsertAfter(text) => (span.end, text.iter().collect()),
        Suggestion::Remove => (span.start, String::new()),
        Suggestion::ReplaceWith(text) => (span.start, text.iter().collect()),
    };
    let units = |n| snapshot.chars().take(n).map(char::len_utf16).sum::<usize>() as isize;
    let location = units(start);
    Some((
        CFRange {
            location,
            length: units(span.end) - location,
        },
        replacement,
    ))
}

/// Discord may expose layout newlines around inline emoji in AXValue but omit them
/// from selectable text. Confirm the entire prefix against AXStringForRange before
/// using either coordinate system; do not guess when neither representation matches.
fn discord_prefix_offset(element: &AXUIElement, prefix: &str) -> Option<isize> {
    for candidate in [prefix.to_owned(), prefix.replace('\n', "")] {
        let length = candidate.encode_utf16().count() as isize;
        if length == 0 {
            return Some(0);
        }
        let range = CFRange {
            location: 0,
            length,
        };
        let raw = unsafe { AXValueCreate(kAXValueTypeCFRange, (&range as *const CFRange).cast()) };
        if raw.is_null() {
            return None;
        }
        let parameter = unsafe { CFType::wrap_under_create_rule(raw.cast()) };
        let mut result = ptr::null();
        let status = unsafe {
            AXUIElementCopyParameterizedAttributeValue(
                element.as_concrete_TypeRef(),
                CFString::new(accessibility_sys::kAXStringForRangeParameterizedAttribute)
                    .as_concrete_TypeRef(),
                parameter.as_CFTypeRef(),
                &mut result,
            )
        };
        if status == kAXErrorSuccess && !result.is_null() {
            let text = unsafe { CFType::wrap_under_create_rule(result) };
            if cf_type_to_string(&text).as_deref() == Some(&candidate) {
                return Some(length);
            }
        }
        if !prefix.contains('\n') {
            break;
        }
    }
    None
}

/// Returns focus from Harper's popup, verifies the original editor and its selection,
/// then delivers native keyboard input. Never fall back to writing AXValue: it changes
/// Discord's rendered text without committing the corresponding draft edit.
fn apply_discord_edit(
    pid: i32,
    element: &AXUIElement,
    snapshot: &str,
    span: std::ops::Range<usize>,
    suggestion: &Suggestion,
) -> Result<(), Box<dyn std::error::Error>> {
    use super::super::{ax_element_attribute, focused_window_pid::focused_window_pid};
    use accessibility::attribute::AXAttribute;
    use accessibility_sys::{kAXFocusedUIElementAttribute, kAXSelectedTextRangeAttribute};
    use core_graphics::{
        event::CGEvent,
        event_source::{CGEventSource, CGEventSourceStateID},
    };
    let app = AXUIElement::application(pid);
    let front = focused_window_pid()?;
    if front == std::process::id() as i32 {
        app.set_frontmost(true)?;
        // Chromium restores AXFocusedUIElement asynchronously after activation.
        for _ in 0..15 {
            let front = focused_window_pid()?;
            if front != std::process::id() as i32 && front != pid {
                break;
            }
            if front == pid && ax_element_attribute(&app, kAXFocusedUIElementAttribute).is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    if focused_window_pid()? != pid
        || ax_element_attribute(&app, kAXFocusedUIElementAttribute)? != *element
    {
        return Err("target is not focused".into());
    }
    let current = cf_type_to_string(&element.value()?).ok_or("not text")?;
    let (mut range, text) =
        discord_edit(snapshot, &current, span.clone(), suggestion).ok_or("stale suggestion")?;
    let start = if matches!(suggestion, Suggestion::InsertAfter(_)) {
        span.end
    } else {
        span.start
    };
    // A typed line break is Enter, which sends the message in chat apps.
    if text.contains(['\n', '\r']) {
        return Err("replacement spans several lines".into());
    }
    let prefix = |n| current.chars().take(n).collect::<String>();
    let location =
        discord_prefix_offset(element, &prefix(start)).ok_or("unmapped selection start")?;
    let end = discord_prefix_offset(element, &prefix(span.end)).ok_or("unmapped selection end")?;
    if end - location != range.length {
        return Err("non-text content inside edit".into());
    }
    range.location = location;
    if range.length == 0 && text.is_empty() {
        return Ok(());
    }
    let raw = unsafe { AXValueCreate(kAXValueTypeCFRange, (&range as *const CFRange).cast()) };
    if raw.is_null() {
        return Err("invalid selection".into());
    }
    let value = unsafe { CFType::wrap_under_create_rule(raw.cast()) };
    let selection = AXAttribute::new(&CFString::new(kAXSelectedTextRangeAttribute));
    element.set_attribute(&selection, value)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
    loop {
        let selected = element.attribute(&selection)?;
        let mut actual = CFRange {
            location: 0,
            length: 0,
        };
        if !unsafe {
            AXValueGetValue(
                selected.as_CFTypeRef() as AXValueRef,
                kAXValueTypeCFRange,
                (&mut actual as *mut CFRange).cast(),
            )
        } {
            return Err("invalid selection readback".into());
        }
        if actual == range {
            break;
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!("selection {actual:?} did not settle to {range:?}").into());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if focused_window_pid()? != pid
        || ax_element_attribute(&app, kAXFocusedUIElementAttribute)? != *element
    {
        return Err("editor focus changed".into());
    }
    let source =
        CGEventSource::new(CGEventSourceStateID::Private).map_err(|_| "keyboard unavailable")?;
    let key = if text.is_empty() { 51 } else { 0 };
    let event = |down| {
        CGEvent::new_keyboard_event(source.clone(), key, down)
            .map_err(|_| "keyboard event unavailable")
    };
    let down = event(true)?;
    let up = event(false)?;
    if !text.is_empty() {
        down.set_string(&text);
        up.set_string(&text);
    }
    down.post_to_pid(pid);
    up.post_to_pid(pid);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_line_replacement_becomes_one_edit_per_changed_line_last_first() {
        let replace = |text: &str| Suggestion::ReplaceWith(text.chars().collect());
        let edits = |snapshot: &str, span, text: &str| {
            line_edits(snapshot, span, &replace(text)).map(|edits| {
                edits
                    .into_iter()
                    .map(|(range, edit)| match edit {
                        Suggestion::ReplaceWith(text) => (range, text.into_iter().collect()),
                        _ => unreachable!(),
                    })
                    .collect::<Vec<(_, String)>>()
            })
        };

        // "hi\n" stays; the three selected lines start at 3, 11 and 16.
        let snapshot = "hi\nteh cat\nsame\nis hear";
        assert_eq!(
            edits(snapshot, 3..23, "the cat\nsame\nis here"),
            Some(vec![(21..23, "re".to_owned()), (4..6, "he".to_owned())])
        );
        // A single-line edit is passed through untouched.
        assert_eq!(
            edits(snapshot, 3..6, "the"),
            Some(vec![(3..6, "the".to_owned())])
        );
        // Joining or splitting lines would need a typed line break.
        assert_eq!(edits(snapshot, 3..23, "the cat same\nis here"), None);
        assert_eq!(edits(snapshot, 3..10, "the\ncat"), None);
    }
}
