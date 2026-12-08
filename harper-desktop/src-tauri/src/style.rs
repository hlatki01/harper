//! Learns how the user writes, for the "My tone" rewrite.
//!
//! A text box that is emptied was most likely sent, so what it held is kept as a sample of the
//! user's writing, filed under its language. A rewrite then shows the model the latest samples in
//! the language of the text.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::config::Config;

/// How many samples are kept per language; older ones are dropped.
const MAX_SAMPLES: usize = 10;
/// Shorter texts ("ok, thanks") say little about a style.
const MIN_WORDS: usize = 8;
/// Longer texts would crowd the prompt.
const MAX_CHARS: usize = 600;
/// How many samples a rewrite is shown.
const MAX_EXAMPLES: usize = 3;

/// Watches the text of the box being edited and spots the texts worth keeping.
#[derive(Default)]
pub struct Learner {
    last_text: String,
    last_sample: String,
}

impl Learner {
    /// Takes the text now in the box. Returns the text it replaced when the box was just emptied
    /// and that text is a new sample.
    pub fn observe(&mut self, text: &str) -> Option<&str> {
        if text == self.last_text {
            return None;
        }
        let previous = std::mem::replace(&mut self.last_text, text.to_owned());
        let is_sample = text.trim().is_empty()
            && previous != self.last_sample
            && previous.split_whitespace().count() >= MIN_WORDS
            && previous.chars().count() <= MAX_CHARS;
        if !is_sample {
            return None;
        }
        self.last_sample = previous;
        Some(&self.last_sample)
    }
}

fn path() -> Option<PathBuf> {
    Config::folder_path().map(|folder| folder.join("style-samples.json"))
}

/// The saved samples, by language.
pub fn load() -> BTreeMap<String, Vec<String>> {
    path()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Saves `sample` with the others in its language, on this machine only.
pub fn remember(sample: &str) {
    let mut samples = load();
    let in_language = samples.entry(language_of(sample)).or_default();
    in_language.retain(|saved| saved != sample.trim());
    in_language.push(sample.trim().to_owned());
    in_language.drain(..in_language.len().saturating_sub(MAX_SAMPLES));

    let saved = path()
        .ok_or("no config folder".to_owned())
        .and_then(|path| {
            let json = serde_json::to_vec_pretty(&samples).map_err(|error| error.to_string())?;
            std::fs::create_dir_all(path.parent().unwrap_or(&path))
                .and_then(|()| std::fs::write(&path, json))
                .map_err(|error| error.to_string())
        });
    if let Err(error) = saved {
        eprintln!("failed to save a writing sample: {error}");
    }
}

/// Deletes every saved sample.
pub fn forget() {
    if let Some(path) = path() {
        let _ = std::fs::remove_file(path);
    }
}

/// The saved samples to show the model when it rewrites `text`: the latest in its language.
pub fn examples_for(text: &str) -> Vec<String> {
    load()
        .remove(&language_of(text))
        .unwrap_or_default()
        .into_iter()
        .rev()
        .filter(|sample| sample != text.trim())
        .take(MAX_EXAMPLES)
        .collect()
}

/// The language `text` is mostly written in, such as "pt"; empty when the OS cannot tell.
#[cfg(target_os = "macos")]
fn language_of(text: &str) -> String {
    use core_foundation::base::{CFRange, TCFType};
    use core_foundation::string::{CFString, CFStringRef};

    unsafe extern "C" {
        fn CFStringTokenizerCopyBestStringLanguage(
            string: CFStringRef,
            range: CFRange,
        ) -> CFStringRef;
    }

    let string = CFString::new(text);
    let range = CFRange::init(0, string.char_len());
    // SAFETY: `string` is a live CFString and `range` is inside it; a non-null result is owned
    // by the caller, which `wrap_under_create_rule` takes over.
    unsafe {
        let language = CFStringTokenizerCopyBestStringLanguage(string.as_concrete_TypeRef(), range);
        if language.is_null() {
            String::new()
        } else {
            CFString::wrap_under_create_rule(language).to_string()
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn language_of(_text: &str) -> String {
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MESSAGE: &str = "oi pessoal, o deploy de ontem falhou e eu vou revisar hoje";

    #[test]
    fn an_emptied_box_gives_one_sample() {
        let mut learner = Learner::default();
        assert_eq!(learner.observe(MESSAGE), None);
        assert_eq!(learner.observe(""), Some(MESSAGE));
        // The same text again is not a new sample, and neither is a short one.
        assert_eq!(learner.observe(MESSAGE), None);
        assert_eq!(learner.observe("\n"), None);
        assert_eq!(learner.observe("ok valeu"), None);
        assert_eq!(learner.observe(""), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn examples_are_the_latest_samples_in_the_language_of_the_text() {
        let english = "I will review the pull request and the deploy tomorrow morning";
        let older = "bom dia pessoal, alguém consegue olhar o meu PR ainda hoje?";
        forget();
        for sample in [older, english, MESSAGE] {
            remember(sample);
        }

        assert_eq!(
            examples_for("galera, vou subir a correção do login agora de tarde"),
            [MESSAGE, older]
        );
        assert_eq!(examples_for("can someone take a look at this?"), [english]);
        // A text is never its own example, and a language without samples has none.
        assert_eq!(examples_for(MESSAGE), [older]);
        assert!(examples_for("hola equipo, mañana reviso el despliegue").is_empty());
        forget();
    }
}
