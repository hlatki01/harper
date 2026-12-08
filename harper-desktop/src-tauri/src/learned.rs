//! What the corrections the user accepted add up to, for the settings to show.
//!
//! Kept on this machine only, next to the config. Rewrites are not counted: they change every
//! word, so they say nothing about which words the user gets wrong.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::Config;

#[derive(Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Learned {
    /// How many times each correction was accepted, keyed "wrong → right".
    pub words: BTreeMap<String, u32>,
    /// Corrections accepted per day, keyed by days since the Unix epoch.
    pub days: BTreeMap<u64, u32>,
}

impl Learned {
    /// Counts one accepted correction, made on `day`, that turned `source` into `fixed`.
    fn add(&mut self, source: &str, fixed: &str, day: u64) {
        *self.days.entry(day).or_default() += 1;
        for (wrong, right) in changed_words(source, fixed) {
            *self.words.entry(format!("{wrong} → {right}")).or_default() += 1;
        }
    }
}

/// The words a correction changed, as (wrong, right). A change of case or punctuation alone is
/// not a changed word.
fn changed_words(source: &str, fixed: &str) -> Vec<(String, String)> {
    let words = |text: &str| -> Vec<String> {
        text.split_whitespace()
            .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()).to_owned())
            .collect()
    };
    let (source, fixed) = (words(source), words(fixed));
    // shortcut: a correction that joins or splits a word ("alot" to "a lot") is counted without
    // its words, align the two texts if too many corrections go unlisted.
    if source.len() != fixed.len() {
        return Vec::new();
    }

    source
        .into_iter()
        .zip(fixed)
        .filter(|(wrong, right)| !wrong.is_empty() && !right.is_empty())
        .filter(|(wrong, right)| wrong.to_lowercase() != right.to_lowercase())
        .map(|(wrong, right)| (wrong.to_lowercase(), right))
        .collect()
}

fn path() -> Option<PathBuf> {
    // Tests accept corrections too, and must not write to the user's file.
    if cfg!(test) {
        return Some(std::env::temp_dir().join("harper-desktop-test-learned.json"));
    }
    Config::folder_path().map(|folder| folder.join("learned.json"))
}

pub fn load() -> Learned {
    path()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Counts a correction the user just accepted: `source` became `fixed`.
pub fn record(source: &str, fixed: &str) {
    // shortcut: days are UTC days, so a late evening counts as the next day; store the local
    // date if the chart needs to match the calendar.
    let day = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since_epoch| since_epoch.as_secs() / 86_400);
    let mut learned = load();
    learned.add(source, fixed, day);

    let saved = path()
        .ok_or("no config folder".to_owned())
        .and_then(|path| {
            let json = serde_json::to_vec_pretty(&learned).map_err(|error| error.to_string())?;
            std::fs::create_dir_all(path.parent().unwrap_or(&path))
                .and_then(|()| std::fs::write(&path, json))
                .map_err(|error| error.to_string())
        });
    if let Err(error) = saved {
        eprintln!("failed to save an accepted correction: {error}");
    }
}

/// Deletes everything counted so far.
pub fn forget() {
    if let Some(path) = path() {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_correction_counts_its_day_and_the_words_it_changed() {
        let mut learned = Learned::default();
        learned.add(
            "pra mim whitelabekl é isso, voces viu?",
            "Pra mim whitelabel é isso, vocês viram?",
            20_000,
        );
        learned.add("voces", "vocês", 20_000);
        // Joined words are counted, but not listed.
        learned.add("alot of work", "a lot of work", 20_001);

        assert_eq!(
            learned.words,
            BTreeMap::from([
                ("viu → viram".to_owned(), 1),
                ("voces → vocês".to_owned(), 2),
                ("whitelabekl → whitelabel".to_owned(), 1),
            ])
        );
        assert_eq!(learned.days, BTreeMap::from([(20_000, 2), (20_001, 1)]));
        // The file format survives a round trip, with its numeric day keys.
        let json = serde_json::to_string(&learned).unwrap();
        assert_eq!(serde_json::from_str::<Learned>(&json).unwrap(), learned);
    }
}
