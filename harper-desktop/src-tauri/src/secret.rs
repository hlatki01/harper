//! The Claude API key. It lives in the macOS Keychain, never in the config file, and is never
//! sent to the settings window.

const SERVICE: &str = "Harper Fork";
const ACCOUNT: &str = "claude-api-key";

/// The saved key. `ANTHROPIC_API_KEY` wins, so tests and terminals need no Keychain access.
pub fn claude_api_key() -> Option<String> {
    std::env::var("ANTHROPIC_API_KEY")
        .ok()
        .or_else(saved_key)
        .filter(|key| !key.is_empty())
}

#[cfg(target_os = "macos")]
fn saved_key() -> Option<String> {
    security_framework::passwords::get_generic_password(SERVICE, ACCOUNT)
        .ok()
        .and_then(|key| String::from_utf8(key).ok())
}

/// Saves the key, or forgets it when `key` is empty.
#[cfg(target_os = "macos")]
pub fn set_claude_api_key(key: &str) -> Result<(), String> {
    use security_framework::passwords::{delete_generic_password, set_generic_password};

    if key.is_empty() {
        // Deleting a key that was never saved is not an error.
        let _ = delete_generic_password(SERVICE, ACCOUNT);
        return Ok(());
    }
    set_generic_password(SERVICE, ACCOUNT, key.as_bytes()).map_err(|error| error.to_string())
}

// shortcut: the key is only stored on macOS, add the platform's secret store before shipping the
// Claude provider elsewhere.
#[cfg(not(target_os = "macos"))]
fn saved_key() -> Option<String> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn set_claude_api_key(_key: &str) -> Result<(), String> {
    Err("The Claude API key can only be saved on macOS.".to_owned())
}
