//! The Claude API key and the Claude Code token. They live in the macOS Keychain, never in the
//! config file, and are never sent to the settings window.

const SERVICE: &str = "Harper Fork";
const API_KEY: &str = "claude-api-key";
const CLI_TOKEN: &str = "claude-cli-token";

/// The saved key. `ANTHROPIC_API_KEY` wins, so tests and terminals need no Keychain access.
pub fn claude_api_key() -> Option<String> {
    std::env::var("ANTHROPIC_API_KEY")
        .ok()
        .or_else(|| saved(API_KEY))
        .filter(|key| !key.is_empty())
}

/// Saves the key, or forgets it when `key` is empty.
pub fn set_claude_api_key(key: &str) -> Result<(), String> {
    save(API_KEY, key)
}

/// The saved long-lived token of `claude setup-token`, which the Claude Code CLI then uses in
/// place of its own login.
pub fn claude_cli_token() -> Option<String> {
    saved(CLI_TOKEN).filter(|token| !token.is_empty())
}

/// Saves the token, or forgets it when `token` is empty.
pub fn set_claude_cli_token(token: &str) -> Result<(), String> {
    save(CLI_TOKEN, token)
}

#[cfg(target_os = "macos")]
fn saved(account: &str) -> Option<String> {
    security_framework::passwords::get_generic_password(SERVICE, account)
        .ok()
        .and_then(|secret| String::from_utf8(secret).ok())
}

#[cfg(target_os = "macos")]
fn save(account: &str, secret: &str) -> Result<(), String> {
    use security_framework::passwords::{delete_generic_password, set_generic_password};

    if secret.is_empty() {
        // Deleting a secret that was never saved is not an error.
        let _ = delete_generic_password(SERVICE, account);
        return Ok(());
    }
    set_generic_password(SERVICE, account, secret.as_bytes()).map_err(|error| error.to_string())
}

// shortcut: secrets are only stored on macOS, add the platform's secret store before shipping
// the Claude providers elsewhere.
#[cfg(not(target_os = "macos"))]
fn saved(_account: &str) -> Option<String> {
    None
}

#[cfg(not(target_os = "macos"))]
fn save(_account: &str, _secret: &str) -> Result<(), String> {
    Err("Claude keys and tokens can only be saved on macOS.".to_owned())
}
