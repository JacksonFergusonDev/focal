//! `ask`: route a plain-language question to the files that answer it with Apple's
//! on-device model, confirm them in the picker, and copy them like `files`.
//!
//! Built only for macOS on Apple silicon (`cfg(focal_ask)`, set by build.rs). The model
//! sees each candidate path with a one-line summary taken from the file itself
//! ([`summary`]), packed to fill its context window ([`listing`]), and its answer is
//! constrained to those paths, so it can never name a file that doesn't exist.

mod listing;
mod summary;

use crate::file::Noise;
use crate::local::{self, Selection};
use crate::output::fail;
use crate::{discovery, picker};
use foundation_models::{
    Availability, DynamicGenerationProperty, DynamicGenerationSchema, FMError, GenerationOptions,
    GenerationSchema, LanguageModelSession, SamplingMode, SystemLanguageModel, Unavailability,
};
use listing::{Candidate, Listing};
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

#[derive(clap::Args)]
pub struct Args {
    /// The question, e.g. 'where is the clipboard code'; omit it to type it at a prompt.
    #[arg(value_name = "QUESTION", trailing_var_arg = true)]
    question: Vec<String>,
    /// Copy the suggested files without confirming them in the picker.
    #[arg(short, long)]
    yes: bool,
    /// Print the file list the model would see, with its summaries, and exit.
    #[arg(long, conflicts_with = "yes")]
    print_listing: bool,
}

const INSTRUCTIONS: &str = "You route a developer's question about a code repository to the \
files most likely to answer it. Each line of the file list is a path, sometimes followed by \
'#' and a one-line summary of the file. Pick between 1 and 4 files, best match first. Prefer \
source files over tests, docs, and configuration unless the question is about those.";

const MAX_PICKS: usize = 4;
const RESPONSE_TOKENS: u32 = 160;
/// Context held back for the answer's JSON framing and tokenizer slack.
const MARGIN_TOKENS: usize = 512;
/// The window to assume when the OS does not report one.
const FALLBACK_CONTEXT: usize = 4096;
/// The share of the window the listing may fill. The on-device model picked best, and
/// roughly twice as fast, with listings near half its window than with full ones.
const LISTING_SHARE_PERCENT: usize = 50;
/// How much text the bytes-per-token calibration counts.
const CALIBRATION_BYTES: usize = 24 * 1024;

pub fn run(args: Args) -> io::Result<()> {
    let question = match args.question.join(" ").trim() {
        "" if args.print_listing => String::new(),
        "" => prompt_question()?,
        given => given.to_owned(),
    };
    if question.is_empty() && !args.print_listing {
        eprintln!("info: No question asked.");
        return Ok(());
    }
    ensure_model()?;

    let noise = Noise::load();
    let candidates: Vec<PathBuf> = discovery::walk(Path::new("."))?
        .into_iter()
        .filter(|path| {
            path.file_name()
                .is_none_or(|name| !noise.matches(&name.to_string_lossy()))
        })
        .collect();
    if candidates.is_empty() {
        eprintln!("info: No files to search.");
        return Ok(());
    }

    let Some(routed) = route(&question, &candidates, args.print_listing)? else {
        return Ok(());
    };
    if routed.is_empty() {
        eprintln!("info: The model suggested no files.");
        return Ok(());
    }
    for path in &routed {
        eprintln!("suggested: {}", crate::file::shown(path));
    }

    let paths = if args.yes {
        routed
    } else {
        let marked = routed.len();
        let mut ordered = routed.clone();
        ordered.extend(candidates.into_iter().filter(|path| !routed.contains(path)));
        let header = vec![
            "Suggested files are marked | TAB: toggle | ENTER: confirm".to_owned(),
            format!("Question: {question}"),
        ];
        picker::pick_paths_marked(ordered, marked, "Files: ", header)?.unwrap_or_default()
    };
    local::files(Selection::Paths(paths))
}

/// Reads the question from the terminal, so it needs no shell quoting (`?` is a glob).
fn prompt_question() -> io::Result<String> {
    let mut tty = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .map_err(|error| {
            fail(
                format!("no question given and no terminal to ask on ({error})"),
                "pass the question as an argument, e.g. focal ask 'where is the config loaded'",
            )
        })?;
    write!(tty, "Ask: ")?;
    tty.flush()?;
    let mut line = String::new();
    BufReader::new(tty).read_line(&mut line)?;
    Ok(line.trim().to_owned())
}

/// Fails with a fix the user can apply when the on-device model cannot run.
fn ensure_model() -> io::Result<()> {
    // The framework is weak-linked and its bridge assumes macOS 26, so nothing may call
    // into it on an older release.
    if os_major().is_some_and(|major| major < 26) {
        return Err(fail(
            "focal ask needs macOS 26 or later",
            "update macOS to use Apple's on-device model",
        ));
    }
    let reason = match SystemLanguageModel::availability() {
        Availability::Available => return Ok(()),
        Availability::Unavailable(reason) => reason,
        _ => Unavailability::Unknown,
    };
    let (message, hint) = match reason {
        Unavailability::DeviceNotEligible => (
            "this Mac does not support Apple Intelligence",
            "Apple's on-device model needs a supported Mac with Apple silicon",
        ),
        Unavailability::AppleIntelligenceNotEnabled => (
            "Apple Intelligence is turned off",
            "turn it on in System Settings (on macOS 27, turning on Siri enables it)",
        ),
        Unavailability::ModelNotReady => (
            "Apple's on-device model is not ready",
            "it may still be downloading; it downloads only while Siri is on, Siri's \
             language matches the system language, and there is free disk space",
        ),
        _ => (
            "Apple's on-device model is unavailable",
            "check that Siri is on and its language matches the system language",
        ),
    };
    Err(fail(message, hint))
}

/// The running macOS major version, or `None` when it cannot be read.
fn os_major() -> Option<u32> {
    let plist = fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist").ok()?;
    let after_key = plist.split("<key>ProductVersion</key>").nth(1)?;
    let value = after_key
        .split("<string>")
        .nth(1)?
        .split("</string>")
        .next()?;
    value.trim().split('.').next()?.parse().ok()
}

/// The model's own token count for `text`, or a conservative estimate when the OS cannot
/// count (bare paths run about 3.3 bytes a token, prose summaries more).
fn count_tokens(text: &str) -> usize {
    pollster::block_on(SystemLanguageModel::token_count(text)).unwrap_or(text.len() / 3)
}

fn prompt(listing: &str, question: &str) -> String {
    format!("Files:\n{listing}\nQuestion: {question}")
}

/// Bytes per token for this repository's listing, measured on an evenly spread sample so
/// prose-heavy and path-heavy repositories are both estimated well.
fn bytes_per_token(candidates: &[Candidate]) -> f64 {
    let lines: Vec<String> = candidates
        .iter()
        .map(|candidate| match &candidate.summary {
            Some(summary) => format!("{}  # {summary}\n", candidate.label),
            None => format!("{}\n", candidate.label),
        })
        .collect();
    let total: usize = lines.iter().map(String::len).sum();
    let stride = total.div_ceil(CALIBRATION_BYTES).max(1);
    let sample: String = lines.into_iter().step_by(stride).collect();
    let tokens = count_tokens(&sample).max(1);
    (sample.len() as f64 / tokens as f64).clamp(2.0, 6.0)
}

/// Picks the files that answer `question`, best first. With `print_only`, prints the
/// listing the model would see instead and returns `None`.
fn route(question: &str, paths: &[PathBuf], print_only: bool) -> io::Result<Option<Vec<PathBuf>>> {
    let candidates: Vec<Candidate> = paths
        .iter()
        .map(|path| Candidate {
            label: path.to_string_lossy().into_owned(),
            summary: summary::summary(path),
        })
        .collect();
    let window = match SystemLanguageModel::context_size() {
        0 => FALLBACK_CONTEXT,
        size => size,
    };
    let overhead = count_tokens(INSTRUCTIONS) + count_tokens(&prompt("", question));
    let room = window.saturating_sub(overhead + RESPONSE_TOKENS as usize + MARGIN_TOKENS);
    let mut limit = room.min(window * LISTING_SHARE_PERCENT / 100);
    let ratio = bytes_per_token(&candidates);
    let estimate = move |text: &str| (text.len() as f64 / ratio).ceil() as usize;
    let too_many = || {
        fail(
            format!(
                "this directory has too many files ({}) for the on-device model",
                candidates.len()
            ),
            "run focal ask from the subdirectory the question is about",
        )
    };

    // Pack by estimate, then check the real count and repack smaller when it overshoots.
    let mut target = limit;
    for _ in 0..4 {
        let Some(Listing {
            ids,
            summarized,
            text,
        }) = listing::pack(&candidates, question, target, &estimate)
        else {
            return Err(too_many());
        };
        let tokens = count_tokens(&text);
        if tokens > limit {
            target = target * limit / tokens * 95 / 100;
            continue;
        }
        let files = if ids.len() == candidates.len() {
            format!("{} files", ids.len())
        } else {
            format!("{} of {} files", ids.len(), candidates.len())
        };
        let shape = format!("{files}, {summarized} summarized, ~{tokens} of {window} tokens");
        if print_only {
            io::stdout().lock().write_all(text.as_bytes())?;
            eprintln!("info: Listing for Apple's on-device model ({shape}).");
            return Ok(None);
        }
        eprintln!("info: Asking Apple's on-device model ({shape})...");
        let labels: Vec<String> = ids.iter().map(|&id| candidates[id].label.clone()).collect();
        match ask_model(question, &text, &labels) {
            Ok(picked) => {
                let mut routed: Vec<PathBuf> = Vec::new();
                for label in picked {
                    if let Some(&id) = ids.iter().find(|&&id| candidates[id].label == label)
                        && !routed.contains(&paths[id])
                    {
                        routed.push(paths[id].clone());
                    }
                }
                return Ok(Some(routed));
            }
            // The window held less than counted (the schema or tokenizer took more).
            Err(FMError::ContextWindowExceeded(_)) => {
                limit = limit * 85 / 100;
                target = target.min(limit);
            }
            Err(error) => return Err(model_error(error)),
        }
    }
    Err(too_many())
}

/// One constrained generation: up to [`MAX_PICKS`] labels, each one of `labels`.
fn ask_model(question: &str, listing: &str, labels: &[String]) -> Result<Vec<String>, FMError> {
    let schema = GenerationSchema::from_dynamic(
        DynamicGenerationSchema::object("Route").with_property(
            "files",
            DynamicGenerationProperty::new(
                DynamicGenerationSchema::array_of(DynamicGenerationSchema::any_of_strings(
                    "Path",
                    labels.iter().cloned(),
                ))
                .with_element_bounds(Some(1), Some(MAX_PICKS)),
            ),
        ),
        [],
    )?;
    let session = LanguageModelSession::with_instructions(INSTRUCTIONS)?;
    let prompt = prompt(listing, question);
    let options = GenerationOptions::new()
        .with_sampling(SamplingMode::Greedy)
        .with_maximum_response_tokens(RESPONSE_TOKENS);
    let response = session.respond_generated_with(prompt.as_str(), &schema, false, options)?;
    let value = response.content.into_raw_value();
    Ok(value["files"]
        .as_array()
        .map(|files| {
            files
                .iter()
                .filter_map(|file| file.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default())
}

fn model_error(error: FMError) -> io::Error {
    match error {
        FMError::AssetsUnavailable(_) => fail(
            "Apple's on-device model is not ready",
            "it may still be downloading; check that Siri is on and there is free disk space",
        ),
        FMError::UnsupportedLanguage(_) => fail(
            "the on-device model does not support this language",
            "make Siri's language match the system language, or ask in English",
        ),
        FMError::GuardrailViolation(_) | FMError::Refusal(_) => fail(
            "the on-device model declined the question",
            "rephrase the question",
        ),
        error => io::Error::other(format!("the on-device model failed: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_version_is_read_from_the_system() {
        assert!(os_major().is_some_and(|major| major >= 11));
    }
}
