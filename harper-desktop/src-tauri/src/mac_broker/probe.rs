//! `ax-probe`: prints what an app exposes through Accessibility, to debug editors Harper cannot
//! read. Text content is printed only for the focused element and its descendants; every other
//! element is described by role, length and geometry alone.

use super::accessibility_activation::set_enhanced_user_interface_preserving_previous;
use super::accessibility_text::{
    TextRangeBoundsProbe, cf_type_to_string, changed_span,
    element_rect_for_text_range_with_fallback, is_supported_text_element,
    probe_element_rect_for_text_range,
};
use super::core_foundation_utilities::ax_element_attribute;
use super::text_handler::{RoutingTextHandler, TextHandler, TextTarget};
use accessibility::AXAttribute;
use accessibility::attribute::AXUIElementAttributes;
use accessibility::ui_element::AXUIElement;
use accessibility_sys::{
    AXUIElementCopyParameterizedAttributeNames, kAXErrorSuccess, kAXFocusedUIElementAttribute,
};
use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType};
use core_foundation::string::CFString;
use harper_core::linting::Suggestion;
use std::time::Duration;

/// Elements visited per walk, so a huge or cyclic tree cannot hang the probe.
const NODE_BUDGET: usize = 4000;

pub fn ax_probe(pid: i32, replace_with: Option<String>) {
    let app = AXUIElement::application(pid);
    println!(
        "activation: {:?}",
        set_enhanced_user_interface_preserving_previous(&app, true)
    );
    // Chromium builds its accessibility tree lazily after activation.
    std::thread::sleep(Duration::from_secs(3));

    match ax_element_attribute(&app, kAXFocusedUIElementAttribute) {
        Ok(focused) => {
            if let Some(new_text) = replace_with {
                return replace_focused_text(pid, focused, &new_text);
            }
            println!("== focused element (text shown)");
            println!("attributes: {}", names(focused.attribute_names().ok()));
            println!(
                "parameterized attributes: {}",
                names(parameterized_attribute_names(&focused))
            );
            for name in [
                "AXSelectedTextRange",
                "AXNumberOfCharacters",
                "AXVisibleCharacterRange",
                "AXFrame",
                "AXDOMClassList",
                "AXDOMIdentifier",
            ] {
                println!("{name}: {}", describe_attribute(&focused, name));
            }
            let mut budget = 200;
            describe_tree(&focused, 0, true, &mut budget);
        }
        Err(error) => println!("no focused element: {error}"),
    }

    println!("== editable text elements in the whole app (text hidden)");
    let mut budget = NODE_BUDGET;
    let mut found = 0;
    list_text_elements(&app, 0, &mut budget, &mut found);
    println!("found {found}; visited {} elements", NODE_BUDGET - budget);
}

/// Rewrites the focused editor the way applying a whole-text correction does, then reads it back.
fn replace_focused_text(pid: i32, element: AXUIElement, new_text: &str) {
    let bundle_id = super::bundle_identifier_for_pid(pid).ok().flatten();
    let target = TextTarget {
        pid,
        bundle_id: bundle_id.unwrap_or_default().into(),
        element,
    };
    let handler = RoutingTextHandler::default();
    let read = || {
        handler
            .read_text(&target)
            .map_err(|error| error.to_string())
    };

    let Ok(snapshot) = read() else {
        return println!("focused element has no text");
    };
    let (span, replacement) = changed_span(&snapshot, new_text);
    let written = handler.write_text(
        &target,
        &snapshot,
        span,
        &Suggestion::ReplaceWith(replacement),
    );
    println!("write: {:?}", written.map_err(|error| error.to_string()));
    std::thread::sleep(Duration::from_millis(500));
    println!("before: {snapshot:?}\nafter: {:?}", read());
}

fn describe_tree(element: &AXUIElement, depth: usize, show_text: bool, budget: &mut usize) {
    if *budget == 0 {
        return;
    }
    *budget -= 1;
    println!("{}{}", "  ".repeat(depth), summary(element, show_text));

    if let Ok(children) = element.children() {
        for child in children.iter() {
            describe_tree(&child, depth + 1, show_text, budget);
        }
    }
}

fn list_text_elements(element: &AXUIElement, depth: usize, budget: &mut usize, found: &mut usize) {
    if *budget == 0 || depth > 60 {
        return;
    }
    *budget -= 1;

    if is_supported_text_element(element) {
        *found += 1;
        println!("depth {depth}: {}", summary(element, false));
    }
    if let Ok(children) = element.children() {
        for child in children.iter() {
            list_text_elements(&child, depth + 1, budget, found);
        }
    }
}

/// One line: role, subrole, value length, frame and what the bounds-for-range queries answer.
fn summary(element: &AXUIElement, show_text: bool) -> String {
    let role = element.role().map(|r| r.to_string()).unwrap_or_default();
    let subrole = element.subrole().map(|r| r.to_string()).unwrap_or_default();
    let value = element.value().ok().and_then(|v| cf_type_to_string(&v));
    let length = value.as_ref().map(|v| v.chars().count());

    let mut line = format!("{role}/{subrole} len={length:?}");
    line.push_str(&format!(
        " frame={}",
        describe_attribute(element, "AXFrame")
    ));
    if let Some(text) = &value
        && !text.is_empty()
    {
        let all = text.chars().count() as isize;
        line.push_str(&format!(
            " bounds(0,1)={} bounds(0,{all})={} fallback(0,1)={}",
            probe(element, 0, 1),
            probe(element, 0, all),
            element_rect_for_text_range_with_fallback(element, text, 0, 1).is_some(),
        ));
        if show_text {
            line.push_str(&format!(" text={text:?}"));
        }
    }
    line
}

fn probe(element: &AXUIElement, start: isize, length: isize) -> String {
    match probe_element_rect_for_text_range(element, start, length) {
        TextRangeBoundsProbe::Success(rect) => format!(
            "ok({:.0},{:.0} {:.0}x{:.0})",
            rect.x, rect.y, rect.width, rect.height
        ),
        TextRangeBoundsProbe::Unavailable => "unavailable".to_owned(),
        TextRangeBoundsProbe::InvalidRangeValue => "invalid-range".to_owned(),
        TextRangeBoundsProbe::AxError(error) => format!("ax-error({error})"),
    }
}

/// Core Foundation's own description of an attribute value (never used for text content).
fn describe_attribute(element: &AXUIElement, name: &str) -> String {
    match element.attribute(&AXAttribute::<CFType>::new(&CFString::new(name))) {
        Ok(value) => {
            let description = format!("{value:?}");
            description
                .split_once("{value = ")
                .and_then(|(_, rest)| rest.split_once(" type =").map(|(v, _)| v.to_owned()))
                .unwrap_or(description)
        }
        Err(error) => format!("<{error}>"),
    }
}

fn parameterized_attribute_names(element: &AXUIElement) -> Option<CFArray<CFString>> {
    let mut names = std::ptr::null();
    let error = unsafe {
        AXUIElementCopyParameterizedAttributeNames(element.as_concrete_TypeRef(), &mut names)
    };
    (error == kAXErrorSuccess && !names.is_null())
        .then(|| unsafe { CFArray::wrap_under_create_rule(names) })
}

fn names(names: Option<CFArray<CFString>>) -> String {
    names
        .map(|names| {
            names
                .iter()
                .map(|name| name.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_else(|| "<unavailable>".to_owned())
}
