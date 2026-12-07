//! Packs the candidate files into a listing sized to the model's context budget.
//!
//! Every line is a file's path and, when it has one, its summary. A file is kept or
//! dropped whole, because a bare path tells a small model little: in testing, listings
//! padded with bare paths, or filled to the whole window, picked worse and answered more
//! slowly than shorter listings where every line was summarised.
//!
//! Files are chosen in priority order until the budget is spent:
//!
//! 1. files whose path or summary shares a distinctive word with the question;
//! 2. primary files (outside tests, docs, and the like) with a summary;
//! 3. primary files without one;
//! 4. secondary files with a summary (a secondary file without one is never listed).
//!
//! Within a rank, more matching words come first, then shallower files. Kept lines stay
//! in path order, so the listing still reads like a tree.

use std::collections::HashSet;
use std::path::Path;

/// Directories whose files rank last, and are listed only with a summary.
const SECONDARY_DIRS: &[&str] = &[
    "tests",
    "test",
    "__tests__",
    "spec",
    "specs",
    "docs",
    "doc",
    "examples",
    "example",
    "benches",
    "benchmarks",
    "fixtures",
    "snapshots",
    "__snapshots__",
    "testdata",
    "assets",
    "static",
    "public",
    "vendor",
    "third_party",
    "generated",
    "migrations",
];

/// Question words that say nothing about which file is meant.
const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "code", "do", "does", "file", "files",
    "find", "for", "from", "get", "gets", "how", "i", "in", "into", "is", "it", "its", "logic",
    "me", "my", "of", "on", "or", "our", "that", "the", "their", "them", "then", "there", "this",
    "to", "use", "used", "uses", "was", "we", "what", "when", "where", "which", "who", "why",
    "with", "work", "works", "you",
];

/// A word in this share of files or more is too common to point at any one of them.
const COMMON_SHARE: f64 = 0.2;

pub struct Candidate {
    pub label: String,
    pub summary: Option<String>,
}

pub struct Listing {
    /// Indices into the candidates, in path order.
    pub ids: Vec<usize>,
    /// How many of the kept lines carry a summary.
    pub summarized: usize,
    pub text: String,
}

pub fn is_secondary(label: &str) -> bool {
    Path::new(label).parent().is_some_and(|parent| {
        parent.components().any(|part| {
            SECONDARY_DIRS
                .iter()
                .any(|dir| part.as_os_str().eq_ignore_ascii_case(dir))
        })
    })
}

fn depth(label: &str) -> usize {
    label.matches('/').count()
}

fn line(candidate: &Candidate) -> String {
    match &candidate.summary {
        Some(summary) => format!("{}  # {summary}\n", candidate.label),
        None => format!("{}\n", candidate.label),
    }
}

/// Lowercase word stems: splits on punctuation, `snake_case`, and `camelCase`, and
/// trims common English endings so "caching" meets "cache" and "conflicts" "conflict".
fn stems(text: &str) -> HashSet<String> {
    let mut words = Vec::new();
    for chunk in text.split(|c: char| !c.is_alphanumeric()) {
        let chars: Vec<char> = chunk.chars().collect();
        let mut word = String::new();
        for (index, &c) in chars.iter().enumerate() {
            // A word starts at `aB`, and at the `Fa` of `CIFailures`.
            let previous = index.checked_sub(1).map(|i| chars[i]);
            let next = chars.get(index + 1);
            let boundary = c.is_uppercase()
                && previous.is_some_and(|p| {
                    p.is_lowercase() || (p.is_uppercase() && next.is_some_and(|n| n.is_lowercase()))
                });
            if boundary {
                words.push(std::mem::take(&mut word));
            }
            word.extend(c.to_lowercase());
        }
        words.push(word);
    }
    words
        .into_iter()
        .filter(|word| word.len() >= 3 && !STOPWORDS.contains(&word.as_str()))
        .map(|word| stem(&word))
        .collect()
}

fn stem(word: &str) -> String {
    for suffix in ["ing", "ed", "es", "s", "e"] {
        if let Some(root) = word.strip_suffix(suffix)
            && root.len() >= 3
        {
            return root.to_owned();
        }
    }
    word.to_owned()
}

/// The largest listing whose estimated cost fits `budget`, or `None` when not even one
/// file fits. `cost` estimates the tokens of a piece of text.
pub fn pack(
    candidates: &[Candidate],
    question: &str,
    budget: usize,
    cost: &dyn Fn(&str) -> usize,
) -> Option<Listing> {
    let words: Vec<HashSet<String>> = candidates
        .iter()
        .map(|candidate| {
            let mut words = stems(&candidate.label);
            if let Some(summary) = &candidate.summary {
                words.extend(stems(summary));
            }
            words
        })
        .collect();
    // Only distinctive question words count: a repository's own name, or "src", is in
    // most of its files and would favour them all equally.
    let common = (candidates.len() as f64 * COMMON_SHARE).max(2.0);
    let asked: Vec<String> = stems(question)
        .into_iter()
        .filter(|word| words.iter().filter(|set| set.contains(word)).count() as f64 <= common)
        .collect();

    let all_secondary = candidates
        .iter()
        .all(|candidate| is_secondary(&candidate.label));
    let mut ranked: Vec<(usize, usize, usize, usize)> = Vec::new();
    for (id, candidate) in candidates.iter().enumerate() {
        let hits = asked
            .iter()
            .filter(|word| words[id].contains(*word))
            .count();
        let secondary = is_secondary(&candidate.label) && !all_secondary;
        let summarized = candidate.summary.is_some();
        let rank = match (hits > 0, secondary, summarized) {
            (true, _, _) => 0,
            (false, false, true) => 1,
            (false, false, false) => 2,
            (false, true, true) => 3,
            (false, true, false) => continue,
        };
        ranked.push((rank, usize::MAX - hits, depth(&candidate.label), id));
    }
    ranked.sort_unstable();

    let mut keep = vec![false; candidates.len()];
    let mut used = 0;
    for &(.., id) in &ranked {
        let price = cost(&line(&candidates[id]));
        if used + price <= budget {
            used += price;
            keep[id] = true;
        }
    }
    let ids: Vec<usize> = (0..candidates.len()).filter(|&id| keep[id]).collect();
    if ids.is_empty() {
        return None;
    }
    let text: String = ids.iter().map(|&id| line(&candidates[id])).collect();
    let summarized = ids
        .iter()
        .filter(|&&id| candidates[id].summary.is_some())
        .count();
    Some(Listing {
        ids,
        summarized,
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(label: &str, summary: Option<&str>) -> Candidate {
        Candidate {
            label: label.to_owned(),
            summary: summary.map(str::to_owned),
        }
    }

    fn bytes(text: &str) -> usize {
        text.len()
    }

    fn repo() -> Vec<Candidate> {
        vec![
            candidate("README.md", Some("Focal")),
            candidate("src/deep/inner.rs", Some("inner module")),
            candidate("src/main.rs", Some("entry point")),
            candidate("tests/cli.rs", Some("cli tests")),
        ]
    }

    fn kept(listing: &Listing, candidates: &[Candidate]) -> Vec<String> {
        listing
            .ids
            .iter()
            .map(|&id| candidates[id].label.clone())
            .collect()
    }

    #[test]
    fn everything_fits_with_room() {
        let listing = pack(&repo(), "anything", 10_000, &bytes).unwrap();
        assert_eq!(listing.ids, vec![0, 1, 2, 3]);
        assert_eq!(listing.summarized, 4);
        assert_eq!(
            listing.text,
            "README.md  # Focal\nsrc/deep/inner.rs  # inner module\nsrc/main.rs  # entry point\ntests/cli.rs  # cli tests\n"
        );
    }

    #[test]
    fn files_are_kept_whole_and_shallow_first() {
        let candidates = repo();
        let room = "README.md  # Focal\n".len() + "src/main.rs  # entry point\n".len();
        let listing = pack(&candidates, "anything", room, &bytes).unwrap();
        assert_eq!(
            listing.text,
            "README.md  # Focal\nsrc/main.rs  # entry point\n"
        );
    }

    #[test]
    fn files_matching_the_question_come_first() {
        let candidates = repo();
        let room = "src/deep/inner.rs  # inner module\n".len();
        let listing = pack(&candidates, "Where are the inner modules?", room, &bytes).unwrap();
        assert_eq!(kept(&listing, &candidates), ["src/deep/inner.rs"]);
        let room = "tests/cli.rs  # cli tests\n".len();
        let listing = pack(&candidates, "how is the CLI tested", room, &bytes).unwrap();
        assert_eq!(kept(&listing, &candidates), ["tests/cli.rs"]);
    }

    #[test]
    fn words_in_most_files_do_not_count() {
        let candidates: Vec<Candidate> = (0..10)
            .map(|n| candidate(&format!("src/focal_{n}.rs"), Some("part of focal")))
            .chain([candidate("zz/cache.rs", Some("the cache"))])
            .collect();
        let room = "zz/cache.rs  # the cache\n".len();
        let listing = pack(&candidates, "focal cache", room, &bytes).unwrap();
        assert_eq!(kept(&listing, &candidates), ["zz/cache.rs"]);
    }

    #[test]
    fn secondary_files_without_a_summary_are_left_out() {
        let candidates = vec![
            candidate("src/main.rs", None),
            candidate("tests/a.rs", None),
            candidate("tests/b.rs", Some("b tests")),
        ];
        let listing = pack(&candidates, "anything", 10_000, &bytes).unwrap();
        assert_eq!(listing.text, "src/main.rs\ntests/b.rs  # b tests\n");
    }

    #[test]
    fn a_repository_of_only_secondary_files_still_packs() {
        let candidates = vec![candidate("docs/a.md", None), candidate("docs/b.md", None)];
        let listing = pack(&candidates, "anything", 100, &bytes).unwrap();
        assert_eq!(listing.ids, vec![0, 1]);
    }

    #[test]
    fn nothing_fits_in_no_room() {
        assert!(pack(&repo(), "anything", 3, &bytes).is_none());
    }

    #[test]
    fn stems_split_identifiers_and_trim_endings() {
        let words = stems("fetchCIFailures in ci_fail/logs.rs, caching");
        for word in ["fetch", "failur", "fail", "log", "cach"] {
            assert!(words.contains(word), "{word}: {words:?}");
        }
        assert!(!words.contains("in"));
    }

    #[test]
    fn secondary_directories_are_recognised_at_any_depth() {
        assert!(is_secondary("tests/cli.rs"));
        assert!(is_secondary("crates/core/Tests/cli.rs"));
        assert!(is_secondary("docs/usage.md"));
        assert!(!is_secondary("src/test_utils.rs"));
        assert!(!is_secondary("tests.rs"));
    }
}
