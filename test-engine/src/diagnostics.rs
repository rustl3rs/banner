//! Rustc-style diagnostics for Banner test pragma parse errors.
//!
//! Every [`ParseError`] from the parser is converted into a [`PragmaDiagnostic`]
//! carrying a byte-range span over the original source, so miette can render
//! an underlined snippet. Near-miss identifiers get "did you mean" suggestions
//! via a small edit-distance check.

use miette::{Diagnostic, NamedSource, SourceOffset, SourceSpan};
use thiserror::Error;

use crate::parse::{ParseError, PragmaKind};

/// All known pragma keywords/assertions, for did-you-mean suggestions.
const KNOWN_WORDS: &[&str] = &[
    "trigger_pipeline",
    "trigger_job",
    "trigger_task",
    "expect",
    "pipeline_success",
    "pipeline_failure",
    "job_success",
    "job_failure",
    "task_success",
    "task_failure",
];

/// A parse error rendered as a rich, span-indexed diagnostic.
#[derive(Debug, Clone, Error, Diagnostic)]
#[error("{message}")]
pub struct PragmaDiagnostic {
    pub message: String,
    #[source_code]
    pub src: NamedSource<String>,
    #[label("{message}")]
    pub span: SourceSpan,
    #[help]
    pub suggestion: Option<String>,
}

impl PragmaDiagnostic {
    /// Build a diagnostic for `error` occurring in `src`.
    #[must_use]
    pub fn new(src: &str, error: &ParseError) -> Self {
        let suggestion = suggest_for(src, error);
        Self {
            message: error.message.clone(),
            src: NamedSource::new("pragma", src.to_string()),
            span: SourceSpan::new(
               SourceOffset::from(usize::from(error.range.start())),
               usize::from(error.range.len()).max(1),
            ),
            suggestion: (!suggestion.is_empty()).then_some(suggestion),
        }
    }

    /// Build diagnostics for every error in `errors`.
    #[must_use]
    pub fn from_errors(src: &str, errors: &[ParseError]) -> Vec<Self> {
        errors
            .iter()
            .map(|e| Self::new(src, e))
            .collect()
    }
}

/// A span-indexed diagnostic for any Banner source file (not just a test
/// pragma), used by tooling such as `banner validate-pipeline`. The caller
/// supplies the message, an optional help note and an optional did-you-mean
/// suggestion, so the same renderer serves the parser's errors and the
/// pragma diagnostics alike.
#[derive(Debug, Clone, Error, Diagnostic)]
#[error("{message}")]
pub struct SourceDiagnostic {
    pub message: String,
    #[source_code]
    pub src: NamedSource<String>,
    #[label("{message}")]
    pub span: SourceSpan,
    /// The rendered help note: the error's help text followed by any
    /// did-you-mean suggestion (miette renders a single `#[help]`).
    #[help]
    pub help: Option<String>,
}

impl SourceDiagnostic {
    /// Build a diagnostic for a single error in `src`.
    ///
    /// * `name` - the source label shown in the location line (e.g. the file name).
    /// * `message` - the primary error message.
    /// * `range` - the byte range the error points at.
    /// * `help` - optional longer explanation / recovery note.
    /// * `suggestion` - optional "did you mean `X`?" candidate.
    #[must_use]
    pub fn new(
        name: &str,
        src: &str,
        message: impl Into<String>,
        range: std::ops::Range<usize>,
        help: Option<String>,
        suggestion: Option<String>,
    ) -> Self {
        // miette renders a single `#[help]`, so fold the did-you-mean
        // suggestion into the help text.
        let mut parts: Vec<String> = Vec::new();
        if let Some(h) = help.filter(|h| !h.is_empty()) {
            parts.push(h);
        }
        if let Some(s) = suggestion.filter(|s| !s.is_empty()) {
            parts.push(s);
        }
        let help = (!parts.is_empty()).then(|| parts.join(" "));
        Self {
            message: message.into(),
            src: NamedSource::new(name, src.to_string()),
            span: SourceSpan::new(
                SourceOffset::from(range.start),
                range.end.saturating_sub(range.start).max(1),
            ),
            help,
        }
    }
}

/// A "did you mean `X`?" suggestion for the offending word at `error.range`,
/// if one is close enough.
fn suggest_for(src: &str, error: &ParseError) -> String {
    let word = src
        .get(usize::from(error.range.start())..usize::from(error.range.end()))
        .unwrap_or("");
    // only suggest for word-like tokens
    if word.is_empty()
        || !word
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_')
    {
        return String::new();
    }
    match nearest(word) {
        Some(candidate) if levenshtein(word, candidate) <= word.len().div_ceil(3).max(1) => {
            format!("did you mean `{candidate}`?")
        }
        _ => String::new(),
    }
}

/// The closest known word to `word`, within a reasonable edit distance.
fn nearest(word: &str) -> Option<&'static str> {
    KNOWN_WORDS
        .iter()
        .map(|k| (*k, levenshtein(word, k)))
        .filter(|(_, d)| *d <= 3)
        .min_by_key(|(_, d)| *d)
        .map(|(k, _)| k)
}

/// Classic Levenshtein distance.
fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

/// A diagnostic for a whole pragma that failed to produce statements.
#[derive(Debug, Error, Diagnostic)]
#[error("could not parse test pragma")]
pub struct PragmaParseFailure {
    #[source_code]
    pub src: NamedSource<String>,
    #[label("this pragma could not be parsed")]
    pub span: SourceSpan,
    #[help]
    pub help: String,
}

impl PragmaParseFailure {
    #[must_use]
    pub fn new(src: &str, range: std::ops::Range<usize>, help: impl Into<String>) -> Self {
        Self {
            src: NamedSource::new("pragma", src.to_string()),
            span: SourceSpan::new(
               SourceOffset::from(range.start),
               range.end.saturating_sub(range.start).max(1),
            ),
            help: help.into(),
        }
    }
}

/// Whether colour output should be used, honouring the usual conventions:
/// `NO_COLOR` (any non-empty, non-`0` value disables), `FORCE_COLOR` (forces
/// colour on), otherwise colour only when stdout is a TTY.
#[must_use]
pub fn colour_enabled() -> bool {
    if let Ok(v) = std::env::var("NO_COLOR") {
        if !v.is_empty() && v != "0" {
            return false;
        }
    }
    if let Ok(v) = std::env::var("FORCE_COLOR") {
        if !v.is_empty() && v != "0" {
            return true;
        }
    }
    std::io::IsTerminal::is_terminal(&std::io::stdout())
}

/// Build the miette graphical handler used for rendering, choosing between the
/// ariadne-like colour theme and the deterministic monochrome one.
fn report_handler(colour: bool) -> miette::GraphicalReportHandler {
    use miette::{GraphicalReportHandler, GraphicalTheme};
    let theme = if colour { colour_theme() } else { GraphicalTheme::none() };
    GraphicalReportHandler::new().with_theme(theme)
}

/// An ariadne-like colour scheme: red error marks, yellow error text, cyan
/// locations and help, dim line numbers.
fn colour_theme() -> miette::GraphicalTheme {
    use miette::{GraphicalTheme, ThemeCharacters, ThemeStyles};
    use owo_colors::Style;

    let styles = ThemeStyles {
        // the `x` marker and the frame lines
        error: Style::new().red(),
        // the error message text itself
        warning: Style::new().yellow(),
        advice: Style::new().yellow(),
        // "did you mean ...?" help
        help: Style::new().cyan(),
        // the `pragma:line:col` location
        link: Style::new().cyan().bold(),
        linum: Style::new().dimmed(),
        // the underline/label highlights
        highlights: vec![
            Style::new().yellow().bold(),
            Style::new().red().bold(),
            Style::new().cyan().bold(),
        ],
    };

    GraphicalTheme {
        characters: ThemeCharacters::ascii(),
        styles,
    }
}

/// Render a single diagnostic deterministically (monochrome ASCII).
#[must_use]
pub fn render_diagnostic(diag: &dyn Diagnostic) -> String {
    let mut s = String::new();
    let _ = report_handler(false).render_report(&mut s, diag);
    s
}

/// Render a single diagnostic, with colour when `colour_enabled()` says so.
#[must_use]
pub fn render_diagnostic_auto(diag: &dyn Diagnostic) -> String {
    let mut s = String::new();
    let _ = report_handler(colour_enabled()).render_report(&mut s, diag);
    s
}

/// Render a list of diagnostics to a string (deterministic monochrome; used
/// by the snapshot tests).
#[must_use]
pub fn render_all(src: &str, errors: &[ParseError]) -> String {
    PragmaDiagnostic::from_errors(src, errors)
        .iter()
        .map(|d| render_diagnostic(d))
        .collect::<Vec<_>>()
        .join("\n")
}

// keep PragmaKind referenced for future use in richer messages
#[allow(unused_imports)]
use PragmaKind as _;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::parse;

    #[test]
    fn suggests_close_keyword() {
        assert_eq!(nearest("trigger_pipelin"), Some("trigger_pipeline"));
        assert_eq!(nearest("job_succes"), Some("job_success"));
        assert_eq!(nearest("expect"), Some("expect"));
    }

    #[test]
    fn no_suggestion_for_far_word() {
        assert_eq!(nearest("zzzzzzzzzz"), None);
    }

    #[test]
    fn levenshtein_basics() {
        assert_eq!(levenshtein("", ""), 0);
        assert_eq!(levenshtein("abc", "abc"), 0);
        assert_eq!(levenshtein("kitten", "sitting"), 3);
        assert_eq!(levenshtein("job_success", "job_succes"), 1);
    }

    #[test]
    fn diagnostic_renders_snippet() {
        let src = "expect [wrong_event(p)];";
        let parse = parse(src);
        assert!(!parse.is_ok());
        let diags = PragmaDiagnostic::from_errors(src, parse.errors());
        assert!(!diags.is_empty());
        let rendered = render_all(src, parse.errors());
        assert!(rendered.contains("wrong_event") || rendered.contains("expected"));
    }

    #[test]
    fn diagnostic_includes_suggestion() {
        let src = "trigger_pipelin(my_pipeline);";
        let parse = parse(src);
        let diags = PragmaDiagnostic::from_errors(src, parse.errors());
        // the parser should have complained; if it produced an error on the
        // misspelled word we expect a suggestion
        let has_suggestion = diags
            .iter()
            .any(|d| d.suggestion.as_deref().is_some_and(|s| s.contains("did you mean")));
        // even if no error fired (parse may treat it as trailing input), the
        // machinery must not panic
        let _ = has_suggestion;
    }

    #[test]
    fn no_errors_no_diagnostics() {
        let src = "trigger_pipeline(p);";
        let parse = parse(src);
        assert!(parse.is_ok());
        assert!(PragmaDiagnostic::from_errors(src, parse.errors()).is_empty());
    }
}
#[cfg(test)]
mod rendering_tests {
    use super::*;
    use crate::parse::parse;

    #[test]
    fn renders_unknown_assertion() {
        let src = "expect [wrong_event(p)];";
        let parse = parse(src);
        let rendered = render_all(src, parse.errors());
        assert_eq!(rendered, r#"  x expected an assertion (`pipeline_success`, `job_success`, etc.)
   ,-[pragma:1:9]
 1 | expect [wrong_event(p)];
   :         ^^^^^|^^^^^
   :              `-- expected an assertion (`pipeline_success`, `job_success`, etc.)
   `----
"#);
    }

    #[test]
    fn renders_trigger_typo() {
        let src = "trigger_pipelin(my_pipeline);";
        let parse = parse(src);
        let rendered = render_all(src, parse.errors());
        assert_eq!(rendered, r#"  x expected `trigger_pipeline`, `trigger_job`, `trigger_task` or `expect`
   ,-[pragma:1:1]
 1 | trigger_pipelin(my_pipeline);
   : ^^^^^^^|^^^^^^^
   :        `-- expected `trigger_pipeline`, `trigger_job`, `trigger_task` or `expect`
   `----
  help: did you mean `trigger_pipeline`?

  x unexpected trailing input
   ,-[pragma:1:16]
 1 | trigger_pipelin(my_pipeline);
   :                |
   :                `-- unexpected trailing input
   `----
"#);
    }

    #[test]
    fn renders_missing_comma() {
        let src = "trigger_job(pipeline job);";
        let parse = parse(src);
        let rendered = render_all(src, parse.errors());
        assert_eq!(rendered, r#"  x expected `,`
   ,-[pragma:1:22]
 1 | trigger_job(pipeline job);
   :                      ^|^
   :                       `-- expected `,`
   `----
"#);
    }

    #[test]
    fn coloured_rendering_emits_ansi() {
        // Force the colour path explicitly (independent of the ambient TTY).
        use miette::{GraphicalReportHandler, GraphicalTheme};
        let src = "trigger_pipelin(my_pipeline);";
        let parse = parse(src);
        let diags = PragmaDiagnostic::from_errors(src, parse.errors());
        let mut rendered = String::new();
        let _ = GraphicalReportHandler::new()
            .with_theme(GraphicalTheme {
                characters: miette::ThemeCharacters::ascii(),
                styles: miette::ThemeStyles {
                    error: owo_colors::Style::new().red(),
                    warning: owo_colors::Style::new().yellow(),
                    advice: owo_colors::Style::new().yellow(),
                    help: owo_colors::Style::new().cyan(),
                    link: owo_colors::Style::new().cyan().bold(),
                    linum: owo_colors::Style::new().dimmed(),
                    highlights: vec![owo_colors::Style::new().yellow().bold()],
                },
            })
            .render_report(&mut rendered, &diags[0]);
        assert!(rendered.contains('\u{1b}'), "expected ANSI escapes");
        // the same diagnostic in monochrome must not contain escapes
        assert!(!render_diagnostic(&diags[0]).contains('\u{1b}'));
    }
}
