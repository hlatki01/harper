//! Spelling in languages other than English, checked by the operating system's spell checker.
//!
//! Harper's dictionary and rules are English only, so a sentence in another language would be
//! underlined from start to end. Each sentence is assigned the language that knows most of its
//! words, and sentences in another language swap Harper's lints for the OS checker's.

use std::collections::{BTreeMap, HashMap};

use harper_core::linting::{Lint, LintKind, Suggestion};
use harper_core::spell::Dictionary;
use harper_core::{Document, Span, TokenStringExt};

/// How many guesses a misspelled word offers.
const MAX_GUESSES: usize = 3;

/// A spell checker for languages other than English.
pub trait Speller {
    /// Where the misspelled words of `text` are, in chars.
    fn misspelled(&mut self, text: &str, language: &str) -> Vec<Span<char>>;
    /// Likely spellings of a misspelled `word`, best first.
    fn guesses(&mut self, word: &str, language: &str) -> Vec<String>;
}

/// In every sentence written in one of `languages`, replaces Harper's lints with spelling lints
/// from `speller`, filed under Harper's `SpellCheck` rule.
///
/// A sentence belongs to the language that leaves the fewest words unknown, and English wins a
/// tie. English words are never unknown, so "deploy" in a Portuguese sentence is not a mistake.
/// Neither is a word of `user_words`, the ones the user added to `dictionary`.
pub fn lint_other_languages(
    doc: &Document,
    dictionary: &impl Dictionary,
    user_words: &impl Dictionary,
    languages: &[String],
    speller: &mut impl Speller,
    lints: &mut BTreeMap<String, Vec<Lint>>,
) {
    let source = doc.get_source();

    for sentence in doc.iter_sentences() {
        let (Some(first), Some(last)) = (sentence.first(), sentence.last()) else {
            continue;
        };
        let unknown_in_english = sentence
            .iter()
            .filter(|token| token.kind.is_word() && !dictionary.contains_word(token.get_ch(source)))
            .count();
        if unknown_in_english == 0 {
            continue;
        }

        let sentence_span = Span::new(first.span.start, last.span.end);
        let text = sentence_span.get_content_string(source);
        let best = languages
            .iter()
            .map(|language| {
                let (english, unknown): (Vec<_>, Vec<_>) = speller
                    .misspelled(&text, language)
                    .into_iter()
                    .map(|span| span.pushed_by(sentence_span.start))
                    .partition(|span| dictionary.contains_word(span.get_content(source)));
                (language, unknown, english)
            })
            .min_by_key(|(_, unknown, _)| unknown.len())
            .filter(|(_, unknown, _)| unknown.len() < unknown_in_english);
        let Some((language, unknown, english)) = best else {
            continue;
        };
        // A word English also has ("manana") is still a mistake when a guess only adds accents.
        let plain =
            |word: &str| -> String { word.to_lowercase().chars().map(unaccented).collect() };
        let misses_accent = |span: &Span<char>| {
            let word = span.get_content_string(source);
            !user_words.contains_word(span.get_content(source))
                && speller
                    .guesses(&word, language)
                    .iter()
                    .any(|guess| *guess != word && plain(guess) == plain(&word))
        };
        let mut flagged: Vec<Span<char>> = english.into_iter().filter(misses_accent).collect();
        flagged.extend(unknown);

        for rule_lints in lints.values_mut() {
            rule_lints.retain(|lint| !lint.span.overlaps_with(sentence_span));
        }
        lints
            .entry("SpellCheck".to_owned())
            .or_default()
            .extend(flagged.into_iter().map(|span| {
                let word = span.get_content_string(source);
                Lint {
                    span,
                    lint_kind: LintKind::Spelling,
                    suggestions: speller
                        .guesses(&word, language)
                        .iter()
                        .map(|guess| Suggestion::ReplaceWith(guess.chars().collect()))
                        .collect(),
                    message: format!("Did you mean to spell `{word}` this way?"),
                    priority: 63,
                }
            }));
    }
}

/// The letter without its accent, for the accents of Latin-script languages.
pub fn unaccented(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ç' => 'c',
        'ñ' => 'n',
        c => c,
    }
}

/// The operating system's spell checker. Only macOS has one here; elsewhere it knows no language.
#[derive(Default)]
pub struct OsSpeller {
    /// Guesses take about 10 ms a word, and a text is checked again on every change.
    guesses: HashMap<(String, String), Vec<String>>,
}

/// The languages the operating system can spell check, such as `pt_BR`.
pub fn available_languages() -> Vec<String> {
    os::available_languages()
}

impl Speller for OsSpeller {
    fn misspelled(&mut self, text: &str, language: &str) -> Vec<Span<char>> {
        os::misspelled(text, language)
    }

    fn guesses(&mut self, word: &str, language: &str) -> Vec<String> {
        if self.guesses.len() >= 2000 {
            self.guesses.clear();
        }
        self.guesses
            .entry((language.to_owned(), word.to_owned()))
            .or_insert_with(|| os::guesses(word, language))
            .clone()
    }
}

#[cfg(target_os = "macos")]
mod os {
    use super::MAX_GUESSES;
    use harper_core::Span;
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::NSSpellChecker;
    use objc2_foundation::{NSRange, NSString};

    pub fn available_languages() -> Vec<String> {
        autoreleasepool(|_| {
            NSSpellChecker::sharedSpellChecker()
                .availableLanguages()
                .iter()
                .map(|language| language.to_string())
                .collect()
        })
    }

    pub fn misspelled(text: &str, language: &str) -> Vec<Span<char>> {
        // The checker counts in UTF-16 units and Harper in chars.
        let char_index = |utf16: usize| {
            text.chars()
                .scan(0, |units, c| {
                    let at = *units;
                    *units += c.len_utf16();
                    Some(at)
                })
                .take_while(|at| *at < utf16)
                .count()
        };

        autoreleasepool(|_| {
            let checker = NSSpellChecker::sharedSpellChecker();
            let (string, language) = (NSString::from_str(text), NSString::from_str(language));
            let mut found = Vec::new();
            let mut start = 0;

            while start < string.length() {
                // SAFETY: a null word count is allowed.
                let range = unsafe {
                    checker
                        .checkSpellingOfString_startingAt_language_wrap_inSpellDocumentWithTag_wordCount(
                            &string,
                            start as isize,
                            Some(&language),
                            false,
                            0,
                            std::ptr::null_mut(),
                        )
                };
                // Nothing more to report is a range without length.
                if range.length == 0 {
                    break;
                }
                start = range.location + range.length;
                found.push(Span::new(char_index(range.location), char_index(start)));
            }
            found
        })
    }

    pub fn guesses(word: &str, language: &str) -> Vec<String> {
        autoreleasepool(|_| {
            let string = NSString::from_str(word);
            NSSpellChecker::sharedSpellChecker()
                .guessesForWordRange_inString_language_inSpellDocumentWithTag(
                    NSRange::new(0, string.length()),
                    &string,
                    Some(&NSString::from_str(language)),
                    0,
                )
                .map(|guesses| {
                    guesses
                        .iter()
                        .take(MAX_GUESSES)
                        .map(|guess| guess.to_string())
                        .collect()
                })
                .unwrap_or_default()
        })
    }
}

#[cfg(not(target_os = "macos"))]
mod os {
    use harper_core::Span;

    pub fn available_languages() -> Vec<String> {
        Vec::new()
    }

    pub fn misspelled(_text: &str, _language: &str) -> Vec<Span<char>> {
        Vec::new()
    }

    pub fn guesses(_word: &str, _language: &str) -> Vec<String> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use harper_core::Dialect;
    use harper_core::DictWordMetadata;
    use harper_core::linting::LintGroup;
    use harper_core::spell::{FstDictionary, MutableDictionary};

    /// Knows a few Portuguese and Spanish words; any other word is misspelled.
    struct FakeSpeller;

    const KNOWN: [(&str, &[&str]); 2] = [
        (
            "pt_BR",
            &[
                "bom", "dia", "pessoal", "o", "falhou", "ontem", "eu", "vou", "revisar",
            ],
        ),
        ("es", &["hola", "equipo", "el", "ayer", "voy"]),
    ];

    impl Speller for FakeSpeller {
        fn misspelled(&mut self, text: &str, language: &str) -> Vec<Span<char>> {
            let known = KNOWN.iter().find(|(name, _)| *name == language).unwrap().1;
            let dict = FstDictionary::curated();
            let doc = Document::new_plain_english(text, &dict);
            let source = doc.get_source();
            doc.iter_words()
                .filter(|word| !known.contains(&word.get_str(source).to_lowercase().as_str()))
                .map(|word| word.span)
                .collect()
        }

        fn guesses(&mut self, word: &str, _language: &str) -> Vec<String> {
            vec![format!("{word}!")]
        }
    }

    /// The text of every lint left after sorting sentences by language.
    fn flagged(text: &str, speller: &mut impl Speller) -> Vec<String> {
        let dict = FstDictionary::curated();
        let doc = Document::new_markdown_default(text, &dict);
        let mut lints =
            LintGroup::new_curated(dict.clone(), Dialect::American).organized_lints(&doc);
        let languages = ["pt_BR".to_owned(), "es".to_owned()];

        lint_other_languages(
            &doc,
            &dict,
            &MutableDictionary::new(),
            &languages,
            speller,
            &mut lints,
        );

        let mut spans: Vec<_> = lints.values().flatten().map(|lint| lint.span).collect();
        spans.sort_by_key(|span| span.start);
        spans
            .iter()
            .map(|span| span.get_content_string(doc.get_source()))
            .collect()
    }

    /// Like `FakeSpeller`, but its guess for "manana" adds the accent.
    struct AccentSpeller;

    impl Speller for AccentSpeller {
        fn misspelled(&mut self, text: &str, language: &str) -> Vec<Span<char>> {
            FakeSpeller.misspelled(text, language)
        }

        fn guesses(&mut self, _word: &str, _language: &str) -> Vec<String> {
            vec!["mañana".to_owned()]
        }
    }

    #[test]
    fn a_word_the_user_added_is_never_flagged() {
        let dict = FstDictionary::curated();
        let doc = Document::new_markdown_default("Hola equipo, voy manana.", &dict);
        let languages = ["es".to_owned()];
        let flagged = |user_words: &MutableDictionary| {
            let mut lints = BTreeMap::new();
            lint_other_languages(
                &doc,
                &dict,
                user_words,
                &languages,
                &mut AccentSpeller,
                &mut lints,
            );
            lints.values().flatten().count()
        };

        let mut user_words = MutableDictionary::new();
        assert_eq!(flagged(&user_words), 1);
        user_words.append_word_str("manana", DictWordMetadata::default());
        assert_eq!(flagged(&user_words), 0);
    }

    #[test]
    fn each_sentence_is_checked_in_its_own_language() {
        // English keeps Harper's lints, typos included.
        assert_eq!(
            flagged("I will reveiw it tomorow.", &mut FakeSpeller),
            ["reveiw", "tomorow"]
        );
        // Portuguese: only the word no language knows, and English words are fine.
        assert_eq!(
            flagged("Bom dia pessoal, o deploy falhou ontemm.", &mut FakeSpeller),
            ["ontemm"]
        );
        // Each sentence on its own.
        assert_eq!(
            flagged(
                "Hola equipo, el deploy falló ayer. I will reveiw it. Eu vou revisar.",
                &mut FakeSpeller
            ),
            ["falló", "reveiw"]
        );
    }

    #[test]
    fn guesses_become_suggestions_under_the_spell_check_rule() {
        let dict = FstDictionary::curated();
        let doc = Document::new_markdown_default("Bom dia pessoall.", &dict);
        let mut lints = BTreeMap::new();

        lint_other_languages(
            &doc,
            &dict,
            &MutableDictionary::new(),
            &["pt_BR".to_owned()],
            &mut FakeSpeller,
            &mut lints,
        );

        let lint = &lints["SpellCheck"][0];
        assert_eq!(lint.lint_kind, LintKind::Spelling);
        assert_eq!(
            lint.suggestions,
            [Suggestion::ReplaceWith("pessoall!".chars().collect())]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_macos_checker_finds_and_fixes_missing_accents() {
        let mut speller = OsSpeller::default();
        let text = "voces viram 🎉 o deploy? nao";

        let words: Vec<String> = speller
            .misspelled(text, "pt_BR")
            .iter()
            .map(|span| span.get_content_string(&text.chars().collect::<Vec<_>>()))
            .collect();
        assert!(words.contains(&"voces".to_owned()) && words.contains(&"nao".to_owned()));
        assert!(
            speller
                .guesses("voces", "pt_BR")
                .contains(&"vocês".to_owned())
        );
        assert!(
            speller
                .guesses("manana", "es")
                .contains(&"mañana".to_owned())
        );
        assert!(available_languages().contains(&"es".to_owned()));

        // Real sentences land in their own language.
        assert_eq!(
            flagged(
                "Oi pessoal, voces pode revisar o PR amanha? Can you reveiw the deploy tomorow? \
                 Hola equipo, no pude terminar el deploy manana.",
                &mut speller
            ),
            // "amanha" is a Portuguese word of its own, so only the LLM corrects it.
            ["voces", "reveiw", "tomorow", "manana"]
        );
    }
}
