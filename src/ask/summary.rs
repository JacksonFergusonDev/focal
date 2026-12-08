//! One-line file summaries for `ask`: what a file says about itself in its header comment
//! or docstring, or failing that, the names it defines or the keys it holds.
//!
//! Only the head of each file is read, so summarising a large repository stays fast.

use regex::Regex;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

/// Longest summary kept, in characters.
pub const SUMMARY_CHARS: usize = 100;
const READ_BYTES: u64 = 8192;
const MAX_NAMES: usize = 6;

/// How a language writes line comments, which decides where its header comment is.
#[derive(Clone, Copy, PartialEq)]
enum Comments {
    /// `//` lines and `/* */` blocks.
    Slash,
    /// `#` lines.
    Hash,
    /// `--` lines.
    Dash,
    /// `/* */` blocks only.
    Block,
}

/// What kind of file this is, from its extension or well-known name.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Rust,
    Python,
    Elixir,
    Markdown,
    Rst,
    Html,
    Json,
    Toml,
    Yaml,
    Code(Comments),
}

fn kind(path: &Path) -> Option<Kind> {
    let name = path.file_name()?.to_str()?;
    let by_name = match name {
        "Makefile" | "makefile" | "GNUmakefile" | "Dockerfile" | "Containerfile" | "justfile"
        | "Justfile" | "Rakefile" | "Gemfile" | "Brewfile" | "Procfile" | "Vagrantfile"
        | "Podfile" | "BUILD" | "WORKSPACE" | "CMakeLists.txt" => Some(Kind::Code(Comments::Hash)),
        _ => None,
    };
    if by_name.is_some() {
        return by_name;
    }
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "rs" => Kind::Rust,
        "py" | "pyi" => Kind::Python,
        "ex" | "exs" => Kind::Elixir,
        "md" | "mdx" | "markdown" => Kind::Markdown,
        "rst" => Kind::Rst,
        "html" | "htm" => Kind::Html,
        "json" | "jsonc" | "json5" => Kind::Json,
        "toml" => Kind::Toml,
        "yaml" | "yml" => Kind::Yaml,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "m" | "mm" | "go" | "js" | "jsx"
        | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "java" | "kt" | "kts" | "scala"
        | "swift" | "cs" | "fs" | "dart" | "zig" | "php" | "groovy" | "gradle" | "proto"
        | "scss" | "less" | "vue" | "svelte" | "astro" | "sol" | "v" | "odin" => {
            Kind::Code(Comments::Slash)
        }
        "css" => Kind::Code(Comments::Block),
        "sh" | "bash" | "zsh" | "fish" | "rb" | "pl" | "pm" | "r" | "jl" | "nix" | "tf" | "hcl"
        | "cmake" | "ps1" | "cfg" | "conf" | "ini" | "mk" | "just" | "awk" | "tcl" | "cr"
        | "nim" | "coffee" | "dockerfile" => Kind::Code(Comments::Hash),
        "lua" | "sql" | "hs" | "elm" | "ada" | "adb" | "ads" | "purs" => Kind::Code(Comments::Dash),
        _ => return None,
    })
}

/// A one-line description of the file at `path`, or `None` when it says nothing useful.
pub fn summary(path: &Path) -> Option<String> {
    let kind = kind(path)?;
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(READ_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.contains(&0) {
        return None;
    }
    let head = String::from_utf8_lossy(&bytes);
    describe(kind, &head).map(|text| clip(&text))
}

fn describe(kind: Kind, head: &str) -> Option<String> {
    let described = match kind {
        // `///` documents the item below it, so only `//!` speaks for a Rust file.
        Kind::Rust => rust_doc(head),
        Kind::Python => python_docstring(head).or_else(|| leading_comment(head, Comments::Hash)),
        Kind::Elixir => elixir_moduledoc(head).or_else(|| leading_comment(head, Comments::Hash)),
        Kind::Markdown => markdown_title(head),
        Kind::Rst => rst_title(head),
        Kind::Html => html_title(head),
        Kind::Json => return json_keys(head),
        Kind::Toml => leading_comment(head, Comments::Hash).or_else(|| toml_sections(head)),
        Kind::Yaml => leading_comment(head, Comments::Hash).or_else(|| yaml_keys(head)),
        Kind::Code(comments) => leading_comment(head, comments),
    };
    described.or_else(|| match kind {
        Kind::Rust | Kind::Python | Kind::Elixir | Kind::Code(_) => outline(head),
        _ => None,
    })
}

/// Collapses whitespace and cuts the text to [`SUMMARY_CHARS`] characters.
fn clip(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let joined = words.join(" ");
    if joined.chars().count() <= SUMMARY_CHARS {
        return joined;
    }
    let mut cut: String = joined.chars().take(SUMMARY_CHARS - 1).collect();
    cut.push('…');
    cut
}

/// The first sentence of a paragraph that a comment wrapped over several lines. A
/// period ends a sentence only before a capital, digit, or code span, so "e.g. the"
/// does not.
fn first_sentence(lines: &[String]) -> Option<String> {
    let text = lines.join(" ");
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    for (index, pair) in chars.windows(3).enumerate() {
        if matches!(pair[0], '.' | '!' | '?')
            && pair[1] == ' '
            && (pair[2].is_uppercase() || pair[2].is_ascii_digit() || pair[2] == '`')
        {
            return Some(chars[..=index].iter().collect());
        }
    }
    Some(text.to_owned())
}

/// Text that says nothing about what the file does: legal boilerplate, tool directives,
/// and decoration.
fn is_boilerplate(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const MARKERS: &[&str] = &[
        "copyright",
        "license",
        "licence",
        "spdx",
        "all rights reserved",
        "eslint",
        "prettier",
        "@ts-",
        "@flow",
        "noqa",
        "type: ignore",
        "pylint",
        "nolint",
        "go:build",
        "+build",
        "clang-format",
        "-*-",
        "vim:",
        "frozen_string_literal",
        "shellcheck",
        "@generated",
        "do not edit",
        "auto-generated",
        "autogenerated",
        "rumdl",
        "markdownlint",
        "yaml-language-server",
    ];
    text.chars().all(|c| !c.is_alphanumeric())
        || MARKERS.iter().any(|marker| lower.contains(marker))
}

/// Lines a file may open with before its header comment.
fn is_preamble(index: usize, line: &str) -> bool {
    (index == 0 && line.starts_with("#!"))
        || line.starts_with("<?php")
        || line == "---"
        || matches!(
            line.trim_end_matches(';').trim_matches(['\'', '"']),
            "use strict" | "use client" | "use server"
        )
}

/// Collects one comment paragraph: meaningful lines, ended by an empty comment line, a
/// blank line, or code once it has started. Boilerplate before it is skipped.
struct Paragraph {
    lines: Vec<String>,
    done: bool,
}

impl Paragraph {
    fn new() -> Self {
        Self {
            lines: Vec::new(),
            done: false,
        }
    }

    /// Feeds the text of one comment line.
    fn comment(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() || is_boilerplate(text) {
            self.done = !self.lines.is_empty();
        } else {
            self.lines.push(text.to_owned());
        }
    }

    fn summary(&self) -> Option<String> {
        first_sentence(&self.lines)
    }
}

/// The first paragraph of the comments before the first line of code.
fn leading_comment(head: &str, style: Comments) -> Option<String> {
    let mut paragraph = Paragraph::new();
    let mut in_block = false;
    for (index, raw) in head.lines().enumerate() {
        if paragraph.done {
            break;
        }
        let line = raw.trim();
        if in_block {
            let (text, closed) = match line.find("*/") {
                Some(end) => (&line[..end], true),
                None => (line, false),
            };
            paragraph.comment(text.trim_start_matches('*'));
            in_block = !closed;
            continue;
        }
        if line.is_empty() {
            paragraph.done = !paragraph.lines.is_empty();
            continue;
        }
        if is_preamble(index, line) {
            continue;
        }
        let comment = match style {
            Comments::Slash if line.starts_with("//") => Some(line.trim_start_matches(['/', '!'])),
            Comments::Hash if line.starts_with('#') && !line.starts_with("#[") => {
                Some(line.trim_start_matches('#'))
            }
            Comments::Dash if line.starts_with("--") => Some(line.trim_start_matches('-')),
            _ => None,
        };
        if let Some(text) = comment {
            paragraph.comment(text);
            continue;
        }
        if matches!(style, Comments::Slash | Comments::Block) && line.starts_with("/*") {
            let body = line.trim_start_matches("/*").trim_start_matches(['*', '!']);
            let (text, closed) = match body.find("*/") {
                Some(end) => (&body[..end], true),
                None => (body, false),
            };
            paragraph.comment(text);
            in_block = !closed;
            continue;
        }
        break;
    }
    paragraph.summary()
}

/// The first paragraph of the file's `//!` comment.
fn rust_doc(head: &str) -> Option<String> {
    let mut paragraph = Paragraph::new();
    for line in head.lines().map(str::trim) {
        if paragraph.done {
            break;
        }
        match line.strip_prefix("//!") {
            Some(text) => paragraph.comment(text),
            None if paragraph.lines.is_empty() => {}
            None => break,
        }
    }
    paragraph.summary()
}

fn python_docstring(head: &str) -> Option<String> {
    let mut lines = head
        .lines()
        .map(str::trim)
        .skip_while(|line| line.is_empty() || line.starts_with('#'));
    let first = lines.next()?;
    let first = first
        .strip_prefix(['r', 'R', 'u', 'U'])
        .filter(|rest| rest.starts_with(['"', '\'']))
        .unwrap_or(first);
    let quote = ["\"\"\"", "'''", "\"", "'"]
        .into_iter()
        .find(|quote| first.starts_with(quote))?;
    let mut paragraph = Paragraph::new();
    let mut line = &first[quote.len()..];
    loop {
        let closed = line.contains(quote);
        let text = line.split(quote).next().unwrap_or("");
        if text.trim().is_empty() && !paragraph.lines.is_empty() {
            break;
        }
        paragraph.comment(text);
        if closed || paragraph.done {
            break;
        }
        match lines.next() {
            Some(next) => line = next,
            None => break,
        }
    }
    paragraph.summary()
}

fn elixir_moduledoc(head: &str) -> Option<String> {
    let mut lines = head.lines().map(str::trim);
    lines.find(|line| line.starts_with("@moduledoc"))?;
    let text = lines.next()?.trim();
    (!text.is_empty() && !text.starts_with("\"\"\"")).then(|| text.to_owned())
}

/// A Markdown file's title: its front-matter `title`, its `#` heading, or, for a page
/// that opens with a banner instead, its first line of prose.
fn markdown_title(head: &str) -> Option<String> {
    let mut in_front_matter = false;
    let mut in_fence = false;
    let mut prose = None;
    let mut heading = None;
    for (index, line) in head.lines().enumerate() {
        let line = line.trim();
        if index == 0 && line == "---" {
            in_front_matter = true;
            continue;
        }
        if in_front_matter {
            if line == "---" {
                in_front_matter = false;
            } else if let Some(title) = line.strip_prefix("title:") {
                return Some(title.trim().trim_matches(['"', '\'']).to_owned());
            }
            continue;
        }
        if line.starts_with("```") || line.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some(title) = line.strip_prefix("# ") {
            return Some(title.trim().to_owned());
        }
        if let Some(title) = line.strip_prefix('#') {
            heading.get_or_insert_with(|| title.trim_start_matches('#').trim().to_owned());
            continue;
        }
        // Prose, not a banner's markup, badges, or a list.
        let is_prose = line.split_whitespace().count() >= 3
            && !line.starts_with(['<', '[', '!', '|', '>', '-', '+', '='])
            && !line.starts_with("* ")
            && !["=\"", "</", "/>", "](", "src=", "href="]
                .iter()
                .any(|markup| line.contains(markup));
        if is_prose && prose.is_none() {
            prose = Some(line.trim_matches(['*', '_']).trim().to_owned());
        }
    }
    prose.or(heading).filter(|text| !text.is_empty())
}

fn rst_title(head: &str) -> Option<String> {
    let lines: Vec<&str> = head.lines().map(str::trim).collect();
    lines.windows(2).find_map(|pair| {
        let underline = pair[1];
        (!pair[0].is_empty()
            && underline.len() >= 3
            && underline
                .chars()
                .all(|c| matches!(c, '=' | '-' | '~' | '*' | '#')))
        .then(|| pair[0].to_owned())
    })
}

fn html_title(head: &str) -> Option<String> {
    let lower = head.to_ascii_lowercase();
    let start = lower.find("<title>")? + "<title>".len();
    let end = start + lower[start..].find("</title>")?;
    let title = head[start..end].trim();
    (!title.is_empty()).then(|| title.to_owned())
}

/// Top-level definitions, whatever the language, matched at the start of a line.
static DEFINITIONS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        // Rust
        r"^(?:pub(?:\([^)]*\))?\s+)?(?:(?:async|const|unsafe|extern)\s+)*(?:fn|struct|enum|trait|union|type)\s+([A-Za-z_]\w*)",
        r"^macro_rules!\s*([A-Za-z_]\w*)",
        // Python, Ruby
        r"^(?:async\s+)?def\s+([A-Za-z_]\w*[?!]?)",
        r"^(?:class|module)\s+([A-Z]\w*(?:::\w+)*)",
        // JavaScript, TypeScript
        r"^export\s+(?:default\s+)?(?:declare\s+)?(?:abstract\s+)?(?:async\s+)?(?:function\*?|class|const|let|var|interface|type|enum|namespace)\s+([A-Za-z_$][\w$]*)",
        r"^(?:async\s+)?function\*?\s+([A-Za-z_$][\w$]*)",
        // Go
        r"^func\s+(?:\([^)]*\)\s*)?([A-Za-z_]\w*)",
        r"^type\s+([A-Za-z_]\w*)\s+(?:struct|interface)",
        // Java, Kotlin, Swift, C#, Scala, Dart
        r"^(?:(?:public|private|protected|internal|open|final|abstract|sealed|data|static|partial|export|actual|expect)\s+)*(?:class|interface|object|enum|struct|protocol|extension|record|trait|fun|func)\s+([A-Za-z_]\w*)",
        // Shell
        r"^(?:function\s+)?([A-Za-z_][\w-]*)\s*\(\)\s*\{",
        // Elixir
        r"^\s*defmodule\s+([A-Z][\w.]*)",
        r"^\s{2}defp?\s+([a-z_]\w*[?!]?)",
        // C, C++
        r"^(?:typedef\s+)?(?:struct|union|enum|class|namespace)\s+([A-Za-z_]\w*)\s*\{?\s*$",
    ]
    .iter()
    .map(|pattern| Regex::new(pattern).expect("valid definition pattern"))
    .collect()
});

/// "defines a, b, c" from the names a file declares at the top level.
fn outline(head: &str) -> Option<String> {
    let mut names: Vec<&str> = Vec::new();
    for line in head.lines() {
        if let Some(name) = DEFINITIONS.iter().find_map(|pattern| {
            pattern
                .captures(line)
                .and_then(|captures| captures.get(1))
                .map(|name| name.as_str())
        }) && !names.contains(&name)
            && !matches!(
                name,
                "main" | "new" | "init" | "__init__" | "test" | "tests"
            )
        {
            names.push(name);
            if names.len() == MAX_NAMES {
                break;
            }
        }
    }
    (!names.is_empty()).then(|| format!("defines {}", names.join(", ")))
}

static TOML_SECTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\[\[?\s*([^\]\s]+)\s*\]\]?").expect("valid pattern"));
static TOML_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([A-Za-z0-9_-]+)\s*=").expect("valid pattern"));

fn toml_sections(head: &str) -> Option<String> {
    let mut sections: Vec<String> = Vec::new();
    let mut keys: Vec<&str> = Vec::new();
    for line in head.lines() {
        if let Some(captures) = TOML_SECTION.captures(line) {
            // `[tool.ruff.lint]` and `[tool.ruff.format]` both read as `tool.ruff`.
            let full = captures.get(1).map_or("", |m| m.as_str());
            let name = full.split('.').take(2).collect::<Vec<_>>().join(".");
            if !sections.contains(&name) {
                sections.push(name);
            }
        } else if sections.is_empty()
            && let Some(key) = TOML_KEY.captures(line).and_then(|c| c.get(1))
            && !keys.contains(&key.as_str())
        {
            keys.push(key.as_str());
        }
    }
    if !sections.is_empty() {
        Some(format!("sections: {}", sections.join(", ")))
    } else if !keys.is_empty() {
        Some(format!("keys: {}", keys.join(", ")))
    } else {
        None
    }
}

static YAML_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^["']?([A-Za-z_$][\w.$-]*)["']?\s*:(?:\s+(.*))?$"#).expect("valid pattern")
});

fn yaml_keys(head: &str) -> Option<String> {
    let mut name = None;
    let mut keys: Vec<&str> = Vec::new();
    for line in head.lines() {
        let Some(captures) = YAML_KEY.captures(line) else {
            continue;
        };
        let key = captures.get(1).map_or("", |m| m.as_str());
        if key == "name"
            && let Some(value) = captures.get(2)
        {
            name.get_or_insert(value.as_str().trim().trim_matches(['"', '\'']));
        } else if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let keys = (!keys.is_empty()).then(|| format!("keys: {}", keys.join(", ")));
    match (name, keys) {
        (Some(name), Some(keys)) => Some(format!("{name}; {keys}")),
        (Some(name), None) => Some(name.to_owned()),
        (None, keys) => keys,
    }
}

static JSON_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^(\s*)"([^"]+)"\s*:"#).expect("valid pattern"));

/// The top-level keys of a JSON object, plus its `description` when it has one.
fn json_keys(head: &str) -> Option<String> {
    if let Ok(serde_json::Value::Object(map)) = serde_json::from_str(head) {
        let keys: Vec<&str> = map.keys().map(String::as_str).collect();
        if keys.is_empty() {
            return None;
        }
        let listed = format!("keys: {}", keys.join(", "));
        return Some(match map.get("description").and_then(|v| v.as_str()) {
            Some(description) => format!("{description}; {listed}"),
            None => listed,
        });
    }
    // Truncated or commented JSON: the keys with the shallowest indent are the top level.
    let found: Vec<(usize, &str)> = head
        .lines()
        .filter_map(|line| JSON_KEY.captures(line))
        .map(|c| (c[1].len(), c.get(2).map_or("", |m| m.as_str())))
        .collect();
    let top = found.iter().map(|(indent, _)| *indent).min()?;
    let mut keys: Vec<&str> = Vec::new();
    for (indent, key) in found {
        if indent == top && !keys.contains(&key) {
            keys.push(key);
        }
    }
    Some(format!("keys: {}", keys.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn summary_of(name: &str, text: &str) -> Option<String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        fs::write(&path, text).unwrap();
        summary(&path)
    }

    fn check(name: &str, text: &str, expected: Option<&str>) {
        assert_eq!(
            summary_of(name, text).as_deref(),
            expected,
            "{name}: {text:?}"
        );
    }

    #[test]
    fn doc_comments_and_docstrings() {
        check(
            "a.rs",
            "//! Copies payloads.\n//! More.\nfn main() {}\n",
            Some("Copies payloads."),
        );
        check("a.rs", "#![allow(x)]\n//! Late doc.\n", Some("Late doc."));
        check(
            "a.py",
            "#!/usr/bin/env python\n\"\"\"Atomic writes.\"\"\"\n",
            Some("Atomic writes."),
        );
        check(
            "a.py",
            "'''\nThe journal of a run.\n\nMore.\n'''\n",
            Some("The journal of a run."),
        );
        check(
            "a.py",
            "# Helpers for the CLI.\nimport os\n",
            Some("Helpers for the CLI."),
        );
        check(
            "a.ex",
            "defmodule A do\n  @moduledoc \"\"\"\n  Parses feeds.\n",
            Some("Parses feeds."),
        );
    }

    #[test]
    fn leading_comments_in_each_comment_style() {
        check(
            "main.go",
            "// Package main runs the server.\npackage main\n",
            Some("Package main runs the server."),
        );
        check(
            "a.ts",
            "/**\n * Copyright 2024 X\n * Routes requests to handlers.\n */\nexport {}\n",
            Some("Routes requests to handlers."),
        );
        check(
            "a.js",
            "'use strict';\n/* Formats dates. */\n",
            Some("Formats dates."),
        );
        check(
            "a.css",
            "/* Layout for the docs site */\nbody {}\n",
            Some("Layout for the docs site"),
        );
        check(
            "run.sh",
            "#!/bin/sh\n# shellcheck disable=SC2086\n# Builds the release.\nset -e\n",
            Some("Builds the release."),
        );
        check(
            "Makefile",
            "# Developer tasks\nall:\n",
            Some("Developer tasks"),
        );
        check(
            "q.sql",
            "-- Monthly revenue by region\nSELECT 1;\n",
            Some("Monthly revenue by region"),
        );
        check(
            "a.php",
            "<?php\n// Handles login.\n",
            Some("Handles login."),
        );
    }

    #[test]
    fn code_without_a_header_is_outlined() {
        check(
            "a.ts",
            "import x from 'y';\nexport function parse() {}\nexport class Router {}\nexport const LIMIT = 3;\n",
            Some("defines parse, Router, LIMIT"),
        );
        check(
            "a.go",
            "package x\n\nfunc (s *Server) Serve() {}\ntype Config struct {\n",
            Some("defines Serve, Config"),
        );
        check(
            "a.py",
            "import os\n\nclass Journal:\n    def write(self): ...\n\ndef replay(): ...\n",
            Some("defines Journal, replay"),
        );
        check(
            "a.rs",
            "use std::io;\npub(crate) struct Cache;\npub fn load() {}\nfn main() {}\n",
            Some("defines Cache, load"),
        );
        check(
            "a.rb",
            "class Invoice\n  def total\n  end\nend\n",
            Some("defines Invoice, total"),
        );
        check("a.sh", "build() {\n  :\n}\n", Some("defines build"));
    }

    #[test]
    fn data_files_show_their_shape() {
        check(
            "pyproject.toml",
            "[project]\nname = 'x'\n[tool.ruff.lint]\n[tool.ruff.format]\n[tool.mypy]\n",
            Some("sections: project, tool.ruff, tool.mypy"),
        );
        check(
            "ci.yml",
            "name: Release\non:\n  push:\njobs:\n  build:\n",
            Some("Release; keys: on, jobs"),
        );
        check(
            "package.json",
            "{\"name\": \"x\", \"description\": \"A tool\", \"scripts\": {}}",
            Some("A tool; keys: name, description, scripts"),
        );
        check(
            "big.json",
            "{\n  \"a\": {\n    \"b\": 1\n  },\n  \"c\": [",
            Some("keys: a, c"),
        );
        check("README.md", "<!-- x -->\n# Focal\n", Some("Focal"));
        check(
            "doc.md",
            "---\ntitle: \"Usage\"\n---\n# Other\n",
            Some("Usage"),
        );
        check("index.rst", "Protostar\n=========\n", Some("Protostar"));
        check(
            "index.html",
            "<html><head><TITLE> Docs </TITLE>",
            Some("Docs"),
        );
    }

    #[test]
    fn boilerplate_binaries_and_unknown_files_have_no_summary() {
        check(
            "a.ts",
            "// Copyright 2024 Someone\n// SPDX-License-Identifier: MIT\n",
            None,
        );
        check("a.go", "package main\n// later comment\n", None);
        check("data.bin.txt", "anything", None);
        check("blob.rs", "//! looks like rust\0\0", None);
        check("empty.toml", "", None);
    }

    #[test]
    fn wrapped_comments_read_to_the_end_of_their_first_sentence() {
        check(
            "a.rs",
            "//! Enables `ask` on macOS, the one target that links\n//! the model. Other targets skip it.\n",
            Some("Enables `ask` on macOS, the one target that links the model."),
        );
        check(
            "a.py",
            "\"\"\"Reads config, e.g. the user's\nfile, and merges it.\n\nDetails.\n\"\"\"\n",
            Some("Reads config, e.g. the user's file, and merges it."),
        );
        check(
            "a.go",
            "// Copyright 2024 X\n\n// Package cache keeps\n// entries on disk.\npackage cache\n",
            Some("Package cache keeps entries on disk."),
        );
    }

    #[test]
    fn rust_item_docs_do_not_describe_the_file() {
        check(
            "main.rs",
            "/// Shadows the std macro.\nmacro_rules! eprintln {}\nfn dispatch() {}\n",
            Some("defines eprintln, dispatch"),
        );
    }

    #[test]
    fn readme_banners_give_way_to_the_tagline() {
        check(
            "README.md",
            "<div align=\"center\">\n<img alt=\"Logo\"\n     src=\"logo.svg\"\n     width=\"320\">\n\n**One command, formatted context.**\n\n## Quick Start\n",
            Some("One command, formatted context."),
        );
        check("CHANGES.md", "## 1.0\n- first\n", Some("1.0"));
    }

    #[test]
    fn long_summaries_are_cut() {
        let long = format!("//! {}\n", "word ".repeat(200));
        let text = summary_of("a.rs", &long).unwrap();
        assert_eq!(text.chars().count(), SUMMARY_CHARS);
        assert!(text.ends_with('…'));
    }
}
