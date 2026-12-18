//! A hand-written lexer for Banner test pragmas.
//!
//! Produces a token stream with byte spans over the original source text,
//! suitable for building a lossless [`rowan`] syntax tree and for rendering
//! accurate diagnostics.
//!
//! The token stream is *lossless*: every byte of the input is covered by
//! exactly one token (whitespace and comments included as trivia tokens).

use rowan::{TextRange, TextSize};

/// A lexical token produced by the [`Lexer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub range: TextRange,
}

impl Token {
    #[must_use]
    pub fn new(kind: TokenKind, start: TextSize, end: TextSize) -> Self {
        Self {
            kind,
            range: TextRange::new(start, end),
        }
    }

    /// The source text this token spans (requires the original input).
    #[must_use]
    pub fn text<'src>(&self, src: &'src str) -> &'src str {
        &src[self.range]
    }
}

/// The kind of a lexical token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    // Trivia
    Whitespace,
    LineComment,

    // Literals / words
    Identifier,

    // Punctuation
    LeftParen,
    RightParen,
    LeftBracket,
    RightBracket,
    Comma,
    Semicolon,

    // Keywords
    TriggerPipeline,
    TriggerJob,
    TriggerTask,
    Expect,
    PipelineSuccess,
    PipelineFailure,
    JobSuccess,
    JobFailure,
    TaskSuccess,
    TaskFailure,

    /// Anything the lexer cannot classify.
    Error,
}

impl TokenKind {
    /// Whether this token is whitespace or a comment (i.e. trivia).
    #[must_use]
    pub fn is_trivia(self) -> bool {
        matches!(self, TokenKind::Whitespace | TokenKind::LineComment)
    }

    /// The keyword form of an identifier, if it is one.
    fn keyword(word: &str) -> Option<TokenKind> {
        Some(match word {
            "trigger_pipeline" => TokenKind::TriggerPipeline,
            "trigger_job" => TokenKind::TriggerJob,
            "trigger_task" => TokenKind::TriggerTask,
            "expect" => TokenKind::Expect,
            "pipeline_success" => TokenKind::PipelineSuccess,
            "pipeline_failure" => TokenKind::PipelineFailure,
            "job_success" => TokenKind::JobSuccess,
            "job_failure" => TokenKind::JobFailure,
            "task_success" => TokenKind::TaskSuccess,
            "task_failure" => TokenKind::TaskFailure,
            _ => return None,
        })
    }

    /// A human-readable description, for use in diagnostics.
    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            TokenKind::Whitespace => "whitespace",
            TokenKind::LineComment => "comment",
            TokenKind::Identifier => "identifier",
            TokenKind::LeftParen => "`(`",
            TokenKind::RightParen => "`)`",
            TokenKind::LeftBracket => "`[`",
            TokenKind::RightBracket => "`]`",
            TokenKind::Comma => "`,`",
            TokenKind::Semicolon => "`;`",
            TokenKind::TriggerPipeline => "`trigger_pipeline`",
            TokenKind::TriggerJob => "`trigger_job`",
            TokenKind::TriggerTask => "`trigger_task`",
            TokenKind::Expect => "`expect`",
            TokenKind::PipelineSuccess => "`pipeline_success`",
            TokenKind::PipelineFailure => "`pipeline_failure`",
            TokenKind::JobSuccess => "`job_success`",
            TokenKind::JobFailure => "`job_failure`",
            TokenKind::TaskSuccess => "`task_success`",
            TokenKind::TaskFailure => "`task_failure`",
            TokenKind::Error => "unexpected character",
        }
    }
}

/// Lexes pragma source text into a token stream.
#[derive(Debug, Default)]
pub struct Lexer {
    tokens: Vec<Token>,
}

impl Lexer {
    /// Tokenise `src` into a token stream.
    ///
    /// The returned stream is lossless: concatenating `token.text(src)` for
    /// every token reproduces `src` exactly.
    #[must_use]
    pub fn tokenize(src: &str) -> Vec<Token> {
        let mut lexer = Lexer::default();
        lexer.run(src);
        lexer.tokens
    }
}

impl Lexer {
    fn run(&mut self, src: &str) {
        let bytes = src.as_bytes();
        let mut pos = TextSize::from(0);
        // Depth of `[` ... `]` nesting. Inside an expect list, words directly
        // inside the brackets are always assertion functions (`task_success`
        // etc.); words inside `(...)` are plain identifier arguments - so a
        // task literally named `test` in a pipeline file cannot confuse the
        // lexer here.
        let mut bracket_depth = 0usize;
        let mut paren_depth = 0usize;

        while u32::from(pos) < u32::try_from(bytes.len()).expect("source fits in u32") {
            let ch = src[u32::from(pos) as usize..].chars().next().unwrap();
            let start = pos;

            let kind = match ch {
                ' ' | '\t' | '\n' | '\r' => {
                    while u32::from(pos) < u32::try_from(bytes.len()).expect("source fits in u32") {
                        let c = src[u32::from(pos) as usize..].chars().next().unwrap();
                        if matches!(c, ' ' | '\t' | '\n' | '\r') {
                            pos += TextSize::of(c);
                        } else {
                            break;
                        }
                    }
                    TokenKind::Whitespace
                }
                '/' if src[u32::from(pos) as usize..].starts_with("//") => {
                    while u32::from(pos) < u32::try_from(bytes.len()).expect("source fits in u32") {
                        let c = src[u32::from(pos) as usize..].chars().next().unwrap();
                        if c == '\n' {
                            break;
                        }
                        pos += TextSize::of(c);
                    }
                    TokenKind::LineComment
                }
                '(' => {
                    paren_depth += 1;
                    pos += TextSize::of(ch);
                    TokenKind::LeftParen
                }
                ')' => {
                    paren_depth = paren_depth.saturating_sub(1);
                    pos += TextSize::of(ch);
                    TokenKind::RightParen
                }
                '[' => {
                    bracket_depth += 1;
                    pos += TextSize::of(ch);
                    TokenKind::LeftBracket
                }
                ']' => {
                    bracket_depth = bracket_depth.saturating_sub(1);
                    pos += TextSize::of(ch);
                    TokenKind::RightBracket
                }
                ',' => {
                    pos += TextSize::of(ch);
                    TokenKind::Comma
                }
                ';' => {
                    pos += TextSize::of(ch);
                    TokenKind::Semicolon
                }
                c if c.is_alphanumeric() || c == '_' || c == '-' => {
                    while u32::from(pos) < u32::try_from(bytes.len()).expect("source fits in u32") {
                        let c = src[u32::from(pos) as usize..].chars().next().unwrap();
                        if c.is_alphanumeric() || c == '_' || c == '-' {
                            pos += TextSize::of(c);
                        } else {
                            break;
                        }
                    }
                    let word = &src[u32::from(start) as usize..u32::from(pos) as usize];
                    let in_assert_head = bracket_depth > 0 && paren_depth == 0;
                    if in_assert_head {
                        // Head word inside an expect list: an assertion function.
                        TokenKind::keyword(word).unwrap_or(TokenKind::Error)
                    } else {
                        TokenKind::keyword(word).unwrap_or(TokenKind::Identifier)
                    }
                }
                _ => {
                    pos += TextSize::of(ch);
                    TokenKind::Error
                }
            };

            self.tokens.push(Token::new(kind, start, pos));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<TokenKind> {
        Lexer::tokenize(src)
            .into_iter()
            .map(|t| t.kind)
            .collect()
    }

    /// The token stream must reproduce the input exactly.
    fn assert_lossless(src: &str) {
        let tokens = Lexer::tokenize(src);
        let reconstructed: String = tokens.iter().map(|t| t.text(src)).collect();
        assert_eq!(reconstructed, src, "token stream is not lossless");
    }

    #[test]
    fn tokenizes_trigger_pipeline() {
        assert_eq!(
            kinds("trigger_pipeline(test)"),
            vec![
                TokenKind::TriggerPipeline,
                TokenKind::LeftParen,
                TokenKind::Identifier,
                TokenKind::RightParen,
            ]
        );
    }

    #[test]
    fn tokenizes_trigger_job() {
        assert_eq!(
            kinds("trigger_job(a, b)"),
            vec![
                TokenKind::TriggerJob,
                TokenKind::LeftParen,
                TokenKind::Identifier,
                TokenKind::Comma,
                TokenKind::Whitespace,
                TokenKind::Identifier,
                TokenKind::RightParen,
            ]
        );
    }

    #[test]
    fn tokenizes_trigger_task() {
        assert_eq!(
            kinds("trigger_task(pipe, job, task)"),
            vec![
                TokenKind::TriggerTask,
                TokenKind::LeftParen,
                TokenKind::Identifier,
                TokenKind::Comma,
                TokenKind::Whitespace,
                TokenKind::Identifier,
                TokenKind::Comma,
                TokenKind::Whitespace,
                TokenKind::Identifier,
                TokenKind::RightParen,
            ]
        );
    }

    #[test]
    fn tokenizes_expect_block() {
        let src = r#"expect [
            task_success(p, j, t),
            job_success(p, j),
            pipeline_failure(p),
        ];"#;
        assert_eq!(
            kinds(src),
            vec![
                TokenKind::Expect,
                TokenKind::Whitespace,
                TokenKind::LeftBracket,
                TokenKind::Whitespace,
                TokenKind::TaskSuccess,
                TokenKind::LeftParen,
                TokenKind::Identifier,
                TokenKind::Comma,
                TokenKind::Whitespace,
                TokenKind::Identifier,
                TokenKind::Comma,
                TokenKind::Whitespace,
                TokenKind::Identifier,
                TokenKind::RightParen,
                TokenKind::Comma,
                TokenKind::Whitespace,
                TokenKind::JobSuccess,
                TokenKind::LeftParen,
                TokenKind::Identifier,
                TokenKind::Comma,
                TokenKind::Whitespace,
                TokenKind::Identifier,
                TokenKind::RightParen,
                TokenKind::Comma,
                TokenKind::Whitespace,
                TokenKind::PipelineFailure,
                TokenKind::LeftParen,
                TokenKind::Identifier,
                TokenKind::RightParen,
                TokenKind::Comma,
                TokenKind::Whitespace,
                TokenKind::RightBracket,
                TokenKind::Semicolon,
            ]
        );
        assert_lossless(src);
    }

    #[test]
    fn tokenizes_comments() {
        let src = "// trigger it\ntrigger_pipeline(x);";
        assert_eq!(
            kinds(src),
            vec![
                TokenKind::LineComment,
                TokenKind::Whitespace,
                TokenKind::TriggerPipeline,
                TokenKind::LeftParen,
                TokenKind::Identifier,
                TokenKind::RightParen,
                TokenKind::Semicolon,
            ]
        );
        assert_lossless(src);
    }

    #[test]
    fn tokenizes_trailing_comma_in_expect() {
        let src = "expect [pipeline_success(p),];";
        assert!(kinds(src).contains(&TokenKind::Comma));
        assert_lossless(src);
    }

    #[test]
    fn unknown_words_outside_brackets_are_identifiers() {
        // Outside an expect list, `test` is just an identifier (a task may be
        // called `test`); only words inside `[...]` are assertion functions.
        assert_eq!(
            kinds("trigger_pipeline(test)"),
            vec![
                TokenKind::TriggerPipeline,
                TokenKind::LeftParen,
                TokenKind::Identifier,
                TokenKind::RightParen,
            ]
        );
    }

    #[test]
    fn unknown_words_inside_brackets_are_errors() {
        assert!(kinds("expect [bogus(p)];").contains(&TokenKind::Error));
    }

    #[test]
    fn hyphenated_identifiers() {
        assert_eq!(
            kinds("trigger_pipeline(my-pipeline_1)"),
            vec![
                TokenKind::TriggerPipeline,
                TokenKind::LeftParen,
                TokenKind::Identifier,
                TokenKind::RightParen,
            ]
        );
    }

    /// Every pragma body found in the repo's test pipelines must lex without
    /// error tokens and must be lossless.
    #[test]
    fn tokenizes_all_repo_pragmas() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../test-pipelines");
        let entries = std::fs::read_dir(dir).expect("test-pipelines dir");
        let mut checked = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("ban") {
                continue;
            }
            let src = std::fs::read_to_string(&path).unwrap();
            // extract pragma bodies: "#pragma test\n ... \n#pragma end;"
            let mut rest = src.as_str();
            while let Some(idx) = rest.find("#pragma") {
                let after = &rest[idx..];
                // the header runs from "#pragma" to the first newline
                let Some(nl) = after.find('\n') else { break };
                let header = after["#pragma".len()..nl].trim();
                let Some(body_start_rel) = after[nl..].find('\n').map(|o| nl + o + 1) else {
                    break;
                };
                let Some(end_rel) = after[body_start_rel..]
                    .find("#pragma")
                    .map(|o| body_start_rel + o)
                else {
                    break;
                };
                if header != "test" {
                    // skip to the next #pragma after this header
                    rest = &after[body_start_rel..];
                    continue;
                }
                let body = &after[body_start_rel..end_rel];
                let tokens = Lexer::tokenize(body);
                let reconstructed: String = tokens
                    .iter()
                    .map(|t| &body[usize::from(t.range.start())..usize::from(t.range.end())])
                    .collect::<Vec<_>>()
                    .concat();
                assert_eq!(reconstructed, body, "token stream is not lossless");
                assert!(
                    !tokens.iter().any(|t| t.kind == TokenKind::Error),
                    "error token in {}: {:?}",
                    path.display(),
                    tokens.iter().filter(|t| t.kind == TokenKind::Error).collect::<Vec<_>>()
                );
                checked += 1;
                rest = &after[end_rel..];
            }
        }
        assert!(checked > 0, "no pragma bodies were checked");
    }
}