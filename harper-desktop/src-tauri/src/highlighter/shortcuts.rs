use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

/// A keyboard action on the lint at (or just before) the caret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutAction {
    /// Ctrl+E: apply the lint's first suggestion.
    ApplyFirst,
    /// Ctrl+D: ignore the lint.
    Dismiss,
    /// Tab while a corrected text is showing (whole text or selection): replace the text with it.
    ApplyAll,
    /// Esc while such a card is showing: close it until the text changes.
    CancelAll,
}

/// State shared between the global key tap and the event loop, both on the main thread.
///
/// `armed` is true only while lints are on screen, so Ctrl+E and Ctrl+D keep their normal
/// macOS text-editing meaning (end of line, forward delete) whenever Harper has nothing to act on.
///
/// `tab_armed` is true only while a card shows a text Tab can put in place, and `esc_armed` while
/// any such card is visible, so Tab and Esc keep their normal meaning everywhere else. `typing` and `last_key` are set by any key Harper does not
/// swallow; the event loop hides the preview until the mouse moves or the typing pauses, so a
/// Tab typed into the editor mid-sentence is never turned into a whole-text replacement.
#[derive(Default)]
pub struct ShortcutState {
    pub armed: Cell<bool>,
    pub tab_armed: Cell<bool>,
    pub esc_armed: Cell<bool>,
    /// The current Tab press was swallowed, so its autorepeats are swallowed too.
    pub tab_swallowed: Cell<bool>,
    pub typing: Cell<bool>,
    pub last_key: Cell<Option<Instant>>,
    pub pending: Cell<Option<ShortcutAction>>,
}

/// Runs `run` with a global key tap installed on the current (main) thread's run loop.
///
/// Swallowed keys are queued in `state.pending`, and `wake` asks the event loop to handle them.
/// If the tap cannot be created (Accessibility not granted), `run` still runs, without shortcuts.
#[cfg(target_os = "macos")]
pub fn with_shortcuts<R>(
    state: Rc<ShortcutState>,
    wake: impl Fn() + 'static,
    run: impl FnOnce() -> R,
) -> R {
    use core_foundation::base::TCFType;
    use core_foundation::mach_port::CFMachPortRef;
    use core_foundation::runloop::{CFRunLoop, kCFRunLoopCommonModes};
    use core_graphics::event::{
        CGEvent, CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
        CGEventType, CallbackResult, EventField,
    };

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
    }

    let port: Rc<Cell<CFMachPortRef>> = Rc::new(Cell::new(std::ptr::null_mut()));
    let callback = {
        let port = port.clone();
        move |_proxy, event_type, event: &CGEvent| {
            // macOS turns the tap off when this thread was too slow to answer a key (a slow app
            // being read, the Mac waking up) and never turns it on again; without this, every
            // Tab after that goes to the app.
            if matches!(
                event_type,
                CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput
            ) {
                eprintln!("Keyboard shortcut tap was turned off ({event_type:?}); turning it on.");
                // SAFETY: `port` is the live tap's port, set before the run loop first runs.
                unsafe { CGEventTapEnable(port.get(), true) };
                return CallbackResult::Keep;
            }
            let keycode = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE);
            let autorepeat =
                event.get_integer_value_field(EventField::KEYBOARD_EVENT_AUTOREPEAT) != 0;
            // A held Tab repeats after the preview is gone; the repeats belong to the same press
            // and must not be typed into the editor.
            if !autorepeat {
                state.tab_swallowed.set(false);
            } else if keycode == 0x30 && state.tab_swallowed.get() {
                return CallbackResult::Drop;
            }
            let action = action_for_key(keycode, event.get_flags().bits());
            let armed = match action {
                Some(ShortcutAction::ApplyAll) => state.tab_armed.get(),
                Some(ShortcutAction::CancelAll) => state.esc_armed.get(),
                Some(_) => state.armed.get(),
                None => false,
            };
            if !armed {
                // Diagnostic for "Tab went to the app": under a second since the last key means
                // the card was not up yet, more means there was nothing for Tab to accept.
                if action == Some(ShortcutAction::ApplyAll) && state.armed.get() {
                    let since_key = state.last_key.get().map(|at| at.elapsed());
                    eprintln!(
                        "Tab left to the app with lints on screen, {since_key:?} after the last key"
                    );
                }
                state.typing.set(true);
                state.last_key.set(Some(Instant::now()));
                return CallbackResult::Keep;
            }
            state
                .tab_swallowed
                .set(action == Some(ShortcutAction::ApplyAll));
            state.pending.set(action);
            wake();
            CallbackResult::Drop
        }
    };

    // SAFETY: as in `CGEventTap::with_enabled`, the tap is installed only on this thread's run
    // loop and dropped before this function returns, so the callback never outlives its state.
    let tap = unsafe {
        CGEventTap::new_unchecked(
            CGEventTapLocation::Session,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            vec![CGEventType::KeyDown],
            callback,
        )
    };
    let Ok(tap) = tap else {
        eprintln!("Unable to install keyboard shortcut tap; shortcuts are disabled.");
        return run();
    };
    port.set(tap.mach_port().as_concrete_TypeRef());
    let source = tap
        .mach_port()
        .create_runloop_source(0)
        .expect("Runloop source creation failed");
    CFRunLoop::get_current().add_source(&source, unsafe { kCFRunLoopCommonModes });
    tap.enable();
    run()
}

#[cfg(not(target_os = "macos"))]
pub fn with_shortcuts<R>(
    _state: Rc<ShortcutState>,
    _wake: impl Fn() + 'static,
    run: impl FnOnce() -> R,
) -> R {
    run()
}

/// Maps a key-down to an action. Only plain Control (no Shift, Option or Command) counts, so
/// Ctrl+Shift+E and the like pass through untouched. Tab and Esc count only with no modifier.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn action_for_key(keycode: i64, flags: u64) -> Option<ShortcutAction> {
    // CGEventFlags: Shift, Control, Option (Alternate), Command.
    const SHIFT: u64 = 0x0002_0000;
    const CONTROL: u64 = 0x0004_0000;
    const OPTION: u64 = 0x0008_0000;
    const COMMAND: u64 = 0x0010_0000;
    // ANSI virtual keycodes.
    const KEY_E: i64 = 0x0E;
    const KEY_D: i64 = 0x02;
    const KEY_TAB: i64 = 0x30;
    const KEY_ESCAPE: i64 = 0x35;

    let modifiers = flags & (SHIFT | CONTROL | OPTION | COMMAND);
    if modifiers == 0 {
        match keycode {
            KEY_TAB => return Some(ShortcutAction::ApplyAll),
            KEY_ESCAPE => return Some(ShortcutAction::CancelAll),
            _ => {}
        }
    }
    if modifiers != CONTROL {
        return None;
    }

    match keycode {
        KEY_E => Some(ShortcutAction::ApplyFirst),
        KEY_D => Some(ShortcutAction::Dismiss),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTROL: u64 = 0x0004_0000;
    const SHIFT: u64 = 0x0002_0000;
    const COMMAND: u64 = 0x0010_0000;
    const CAPS_LOCK: u64 = 0x0001_0000;

    #[test]
    fn plain_control_e_and_d_map_to_actions() {
        assert_eq!(
            action_for_key(0x0E, CONTROL),
            Some(ShortcutAction::ApplyFirst)
        );
        assert_eq!(action_for_key(0x02, CONTROL), Some(ShortcutAction::Dismiss));
    }

    #[test]
    fn only_unmodified_tab_applies_all() {
        assert_eq!(action_for_key(0x30, 0), Some(ShortcutAction::ApplyAll));
        assert_eq!(action_for_key(0x35, 0), Some(ShortcutAction::CancelAll));
        assert_eq!(action_for_key(0x35, SHIFT), None);
        assert_eq!(action_for_key(0x30, SHIFT), None);
        assert_eq!(action_for_key(0x30, COMMAND), None);
        assert_eq!(action_for_key(0x30, CONTROL), None);
    }

    #[test]
    fn caps_lock_does_not_block_the_shortcut() {
        assert_eq!(
            action_for_key(0x0E, CONTROL | CAPS_LOCK),
            Some(ShortcutAction::ApplyFirst)
        );
    }

    #[test]
    fn other_modifiers_and_keys_pass_through() {
        assert_eq!(action_for_key(0x0E, 0), None);
        assert_eq!(action_for_key(0x0E, CONTROL | SHIFT), None);
        assert_eq!(action_for_key(0x0E, CONTROL | COMMAND), None);
        assert_eq!(action_for_key(0x00, CONTROL), None);
    }
}
