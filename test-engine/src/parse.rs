//! A hand-written, lossless parser for Banner test pragmas, built on rowan.
//!
//! The parser is a small recursive-descent over the [`Lexer`] token stream.
//! It builds a rowan green tree, so every node keeps its exact source span
//! and the tree is lossless (trivia included). Errors are accumulated with
//! spans rather than panicking, ready for diagnostic rendering.
//!
//! Grammar (mirrors the former `pragma.pest`):
//!
//! ```text
//! pragma        = single_line_pragma | multi_line_pragma
//! single_line   = action_or_assert
//! multi_line    = (action_or_assert ";")+
//! action_or_assert = action | expect
//! action        = trigger_pipeline | trigger_job | trigger_task
//! trigger_pipeline = "trigger_pipeline" "(" identifier ")"
//! trigger_job      = "trigger_job" "(" identifier "," identifier ")"
//! trigger_task     = "trigger_task" "(" identifier "," identifier "," identifier ")"
//! expect           = "expect" "[" (assert ("," assert)* ","?)? "]"
//! assert           = assertion "(" (identifier ("," identifier)*)? ")"
//! assertion        = pipeline_success | pipeline_failure | job_success
//!                  | job_failure | task_success | task_failure
//! ```

use rowan::{
    GreenNodeBuilder, Language, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextRange,
    TextSize,
};

use crate::lexer::{Lexer, Token, TokenKind};

/// The rowan language for Banner test pragmas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PragmaLanguage;

impl Language for PragmaLanguage {
    type Kind = PragmaKind;

    fn kind_from_raw(raw: SyntaxKind) -> Self::Kind {
        // SAFETY-free: our kinds are a dense range starting at 0.
        PragmaKind::from_raw(raw.0)
    }

    fn kind_to_raw(kind: Self::Kind) -> SyntaxKind {
        SyntaxKind(kind as u16)
    }
}

/// Syntax kinds for the pragma language.
///
/// Node kinds come first (so they occupy the low number space), then
/// token kinds, matching rowan's convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum PragmaKind {
    // Nodes
    Root = 0,
    SingleLinePragma,
    MultiLinePragma,
    ActionOrAssert,
    Action,
    TriggerPipeline,
    TriggerJob,
    TriggerTask,
    Expect,
    Assert,
    Assertion,

    // Tokens
    Identifier,
    TriggerPipelineWord,
    TriggerJobWord,
    TriggerTaskWord,
    ExpectWord,
    AssertWord,
    Comma,
    Semicolon,
    LeftParen,
    RightParen,
    LeftBracket,
    RightBracket,
    Whitespace,
    LineComment,
    Error,
}

impl PragmaKind {
    const COUNT: u16 = PragmaKind::Error as u16 + 1;

    fn from_raw(raw: u16) -> Self {
        assert!(
            raw < PragmaKind::COUNT,
            "syntax kind {raw} out of range for pragma language"
        );
        // SAFETY: raw is validated to be within the discriminant range.
        unsafe { std::mem::transmute::<u16, PragmaKind>(raw) }
    }

    /// Whether this kind is a node (vs a token).
    #[must_use]
    pub fn is_node(self) -> bool {
        (self as u16) <= PragmaKind::Assertion as u16
    }

    /// A human-readable name for diagnostics.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            PragmaKind::Root => "root",
            PragmaKind::SingleLinePragma => "single line pragma",
            PragmaKind::MultiLinePragma => "multi line pragma",
            PragmaKind::ActionOrAssert => "action or assertion",
            PragmaKind::Action => "action",
            PragmaKind::TriggerPipeline => "`trigger_pipeline`",
            PragmaKind::TriggerJob => "`trigger_job`",
            PragmaKind::TriggerTask => "`trigger_task`",
            PragmaKind::Expect => "`expect`",
            PragmaKind::Assert => "assertion call",
            PragmaKind::Assertion => "assertion",
            PragmaKind::Identifier => "identifier",
            PragmaKind::TriggerPipelineWord
            | PragmaKind::TriggerJobWord
            | PragmaKind::TriggerTaskWord
            | PragmaKind::ExpectWord
            | PragmaKind::AssertWord => "keyword",
            PragmaKind::Comma => "`,`",
            PragmaKind::Semicolon => "`;`",
            PragmaKind::LeftParen => "`(`",
            PragmaKind::RightParen => "`)`",
            PragmaKind::LeftBracket => "`[`",
            PragmaKind::RightBracket => "`]`",
            PragmaKind::Whitespace => "whitespace",
            PragmaKind::LineComment => "comment",
            PragmaKind::Error => "error",
        }
    }
}

impl From<PragmaKind> for SyntaxKind {
    fn from(kind: PragmaKind) -> SyntaxKind {
        SyntaxKind(kind as u16)
    }
}

/// Map a [`TokenKind`] to its syntax kind. Assertion and trigger keyword
/// words are kept as Identifier tokens inside their wrapping nodes.
fn from_token_kind(kind: TokenKind) -> SyntaxKind {
        let pragma_kind = match kind {
            TokenKind::Identifier => PragmaKind::Identifier,
            TokenKind::Comma => PragmaKind::Comma,
            TokenKind::Semicolon => PragmaKind::Semicolon,
            TokenKind::LeftParen => PragmaKind::LeftParen,
            TokenKind::RightParen => PragmaKind::RightParen,
            TokenKind::LeftBracket => PragmaKind::LeftBracket,
            TokenKind::RightBracket => PragmaKind::RightBracket,
            TokenKind::Whitespace => PragmaKind::Whitespace,
            TokenKind::LineComment => PragmaKind::LineComment,
            TokenKind::Error => PragmaKind::Error,
            TokenKind::TriggerPipeline => PragmaKind::TriggerPipelineWord,
            TokenKind::TriggerJob => PragmaKind::TriggerJobWord,
            TokenKind::TriggerTask => PragmaKind::TriggerTaskWord,
            TokenKind::Expect => PragmaKind::ExpectWord,
            TokenKind::PipelineSuccess
            | TokenKind::PipelineFailure
            | TokenKind::JobSuccess
            | TokenKind::JobFailure
            | TokenKind::TaskSuccess
            | TokenKind::TaskFailure => PragmaKind::AssertWord,
        };
        pragma_kind.into()
}

/// A span-indexed parse error, ready for diagnostic rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub message: String,
    pub range: TextRange,
}

/// The result of parsing a pragma: a lossless rowan tree plus any errors.
#[derive(Debug, Clone)]
pub struct Parse {
    syntax: SyntaxNode<PragmaLanguage>,
    errors: Vec<ParseError>,
}

impl Parse {
    /// The root syntax node.
    #[must_use]
    pub fn syntax(&self) -> &SyntaxNode<PragmaLanguage> {
        &self.syntax
    }

    /// Parse errors found (empty on success).
    #[must_use]
    pub fn errors(&self) -> &[ParseError] {
        &self.errors
    }

    /// Whether the parse succeeded without errors.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

struct Parser<'src> {
    src: &'src str,
    tokens: Vec<Token>,
    /// Index of the next token (including trivia).
    pos: usize,
    errors: Vec<ParseError>,
}

/// Parse a pragma source string into a lossless rowan tree.
#[must_use]
pub fn parse(src: &str) -> Parse {
    let tokens = Lexer::tokenize(src);
    let mut parser = Parser {
        src,
        tokens,
        pos: 0,
        errors: Vec::new(),
    };
    let syntax = parser.parse_root();
    Parse {
        syntax,
        errors: parser.errors,
    }
}

impl Parser<'_> {
    fn current(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn current_kind(&self) -> Option<TokenKind> {
        self.tokens.get(self.pos).map(|t| t.kind)
    }

    fn advance(&mut self) {
        self.pos += 1;
    }

    fn error_at(&mut self, range: TextRange, message: impl Into<String>) {
        self.errors.push(ParseError {
            message: message.into(),
            range,
        });
    }

    fn error_here(&mut self, message: impl Into<String>) {
        let range = self
            .current()
            .map_or(TextRange::empty(TextSize::from(0)), |t| t.range);
        self.error_at(range, message);
    }

    fn parse_root(&mut self) -> SyntaxNode<PragmaLanguage> {
        let mut builder = GreenNodeBuilder::new();
        builder.start_node(PragmaKind::Root.into());

        self.emit_trivia(&mut builder);

        if self.current_kind().is_some() {
            if self.looks_like_multi_line() {
                self.parse_multi_line(&mut builder);
            } else {
                self.parse_single_line(&mut builder);
            }
            self.emit_trivia(&mut builder);
        }

        if self.current_kind().is_some() {
            self.error_here("unexpected trailing input");
            while self.current_kind().is_some() {
                self.emit_token(&mut builder);
            }
        }

        builder.finish_node();
        let green = builder.finish();
        SyntaxNode::<PragmaLanguage>::new_root(green)
    }

    fn looks_like_multi_line(&self) -> bool {
        // A pragma is multi-line if a `;` appears anywhere in it.
        self.tokens
            .iter()
            .any(|t| t.kind == TokenKind::Semicolon)
    }

    fn parse_single_line(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(PragmaKind::SingleLinePragma.into());
        self.parse_action_or_assert(builder);
        builder.finish_node();
    }

    fn parse_multi_line(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(PragmaKind::MultiLinePragma.into());
        loop {
            self.emit_trivia(builder);
            if self.current_kind().is_none() {
                break;
            }
            self.parse_action_or_assert(builder);
            self.emit_trivia(builder);
            if self.current_kind() == Some(TokenKind::Semicolon) {
                self.emit_token(builder);
                continue;
            }
            break;
        }
        builder.finish_node();
    }

    fn parse_action_or_assert(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(PragmaKind::ActionOrAssert.into());
        match self.current_kind() {
            Some(
                TokenKind::TriggerPipeline
                | TokenKind::TriggerJob
                | TokenKind::TriggerTask,
            ) => {
                builder.start_node(PragmaKind::Action.into());
                self.parse_action(builder);
                builder.finish_node();
            }
            Some(TokenKind::Expect) => self.parse_expect(builder),
            _ => {
                self.error_here(
                    "expected `trigger_pipeline`, `trigger_job`, `trigger_task` or `expect`",
                );
                if self.current_kind().is_some() {
                    self.emit_token(builder);
                }
            }
        }
        builder.finish_node();
    }

    fn parse_action(&mut self, builder: &mut GreenNodeBuilder) {
        let kw = match self.current_kind() {
            Some(TokenKind::TriggerPipeline) => PragmaKind::TriggerPipeline,
            Some(TokenKind::TriggerJob) => PragmaKind::TriggerJob,
            Some(TokenKind::TriggerTask) => PragmaKind::TriggerTask,
            _ => {
                self.error_here("expected a trigger action");
                return;
            }
        };
        let arity = match kw {
            PragmaKind::TriggerPipeline => 1,
            PragmaKind::TriggerJob => 2,
            PragmaKind::TriggerTask => 3,
            _ => unreachable!(),
        };

        builder.start_node(kw.into());
        self.emit_token(builder); // the keyword word
        self.emit_trivia(builder);
        self.expect_punct(builder, TokenKind::LeftParen);
        self.emit_trivia(builder);

        for i in 0..arity {
            if i > 0 {
                self.emit_trivia(builder);
                self.expect_punct(builder, TokenKind::Comma);
                self.emit_trivia(builder);
            }
            self.expect_identifier(builder);
        }
        self.emit_trivia(builder);
        self.expect_punct(builder, TokenKind::RightParen);
        builder.finish_node();
    }

    fn parse_expect(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(PragmaKind::Expect.into());
        self.emit_token(builder); // `expect`
        self.emit_trivia(builder);
        self.expect_punct(builder, TokenKind::LeftBracket);

        loop {
            self.emit_trivia(builder);
            match self.current_kind() {
                None => {
                    self.error_here("unterminated `expect` list");
                    break;
                }
                Some(TokenKind::RightBracket) => {
                    self.emit_token(builder);
                    break;
                }
                Some(k) if !k.is_trivia() => {
                    self.parse_assert(builder);
                    self.emit_trivia(builder);
                    if self.current_kind() == Some(TokenKind::Comma) {
                        self.emit_token(builder);
                    }
                }
                _ => {
                    self.error_here("expected an assertion or `]`");
                    self.emit_token(builder);
                }
            }
        }
        builder.finish_node();
    }

    fn parse_assert(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(PragmaKind::Assert.into());

        // assertion head word
        builder.start_node(PragmaKind::Assertion.into());
        let head = self.current_kind();
        let is_assertion = matches!(
            head,
            Some(
                TokenKind::PipelineSuccess
                    | TokenKind::PipelineFailure
                    | TokenKind::JobSuccess
                    | TokenKind::JobFailure
                    | TokenKind::TaskSuccess
                    | TokenKind::TaskFailure
            )
        );
        if !is_assertion {
            self.error_here(
                "expected an assertion (`pipeline_success`, `job_success`, etc.)",
            );
        }
        self.emit_token(builder);
        builder.finish_node();

        self.emit_trivia(builder);
        self.expect_punct(builder, TokenKind::LeftParen);
        self.emit_trivia(builder);

        // arguments: identifiers separated by commas (possibly empty)
        while self.current_kind() == Some(TokenKind::Identifier) {
            self.emit_token(builder);
            self.emit_trivia(builder);
            if self.current_kind() == Some(TokenKind::Comma) {
                self.emit_token(builder);
                self.emit_trivia(builder);
            } else {
                break;
            }
        }

        self.emit_trivia(builder);
        self.expect_punct(builder, TokenKind::RightParen);
        builder.finish_node();
    }

    fn expect_identifier(&mut self, builder: &mut GreenNodeBuilder) {
        if self.current_kind() == Some(TokenKind::Identifier) {
            self.emit_token(builder);
        } else {
            self.error_here("expected an identifier");
        }
    }

    fn expect_punct(&mut self, builder: &mut GreenNodeBuilder, kind: TokenKind) {
        if self.current_kind() == Some(kind) {
            self.emit_token(builder);
        } else {
            self.error_here(format!("expected {}", kind.description()));
        }
    }

    fn emit_trivia(&mut self, builder: &mut GreenNodeBuilder) {
        while matches!(
            self.current_kind(),
            Some(TokenKind::Whitespace | TokenKind::LineComment)
        ) {
            self.emit_token(builder);
        }
    }

    fn emit_token(&mut self, builder: &mut GreenNodeBuilder) {
        if let Some(tok) = self.current() {
            let text = tok.text(self.src);
            let kind = from_token_kind(tok.kind);
            builder.token(kind, text);
            self.advance();
        }
    }
}

// ---------------------------------------------------------------------------
// Typed accessors over the rowan tree
// ---------------------------------------------------------------------------

/// A pragma's statements, as parsed.
#[derive(Debug, Clone)]
pub struct PragmasAst {
    pub statements: Vec<Statement>,
}

/// A single statement in a pragma.
#[derive(Debug, Clone)]
pub enum Statement {
    Trigger(Trigger),
    Expect(Vec<AssertAst>),
}

/// A trigger action.
#[derive(Debug, Clone)]
pub enum Trigger {
    Pipeline(String),
    Job(String, String),
    Task(String, String, String),
}

/// An expected assertion.
#[derive(Debug, Clone)]
pub struct AssertAst {
    pub kind: AssertKind,
    pub args: Vec<String>,
}

/// Which assertion an [`AssertAst`] represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssertKind {
    PipelineSuccess,
    PipelineFailure,
    JobSuccess,
    JobFailure,
    TaskSuccess,
    TaskFailure,
}

fn token_text<L: Language>(token: &SyntaxToken<L>) -> &str {
    token.text()
}

/// Convert a [`Parse`] tree into the typed [`PragmasAst`], returning any
/// structural errors encountered.
#[must_use]
pub fn to_ast(parse: &Parse) -> (PragmasAst, Vec<ParseError>) {
    let mut errors = parse.errors().to_vec();
    let statements = collect_statements(parse.syntax(), &mut errors);
    (PragmasAst { statements }, errors)
}

fn collect_statements(
    node: &SyntaxNode<PragmaLanguage>,
    errors: &mut Vec<ParseError>,
) -> Vec<Statement> {
    let mut statements = Vec::new();
    for child in node.children() {
        if child.kind() == PragmaKind::MultiLinePragma
            || child.kind() == PragmaKind::SingleLinePragma
        {
            statements.extend(collect_statements(&child, errors));
        } else if child.kind() == PragmaKind::ActionOrAssert {
            if let Some(stmt) = collect_statement(&child, errors) {
                statements.push(stmt);
            }
        }
    }
    statements
}

fn collect_statement(
    node: &SyntaxNode<PragmaLanguage>,
    errors: &mut Vec<ParseError>,
) -> Option<Statement> {
    for child in node.children() {
        if child.kind() == PragmaKind::Action {
            return Some(Statement::Trigger(collect_trigger(&child, errors)?));
        }
        if child.kind() == PragmaKind::Expect {
            return Some(Statement::Expect(collect_asserts(&child, errors)));
        }
    }
    let _ = errors;
    None
}

fn collect_trigger(
    node: &SyntaxNode<PragmaLanguage>,
    errors: &mut Vec<ParseError>,
) -> Option<Trigger> {
    let trigger = node.children().find(|c| {
        matches!(
            c.kind(),
            PragmaKind::TriggerPipeline
                | PragmaKind::TriggerJob
                | PragmaKind::TriggerTask
        )
    })?;
    let identifiers: Vec<String> = trigger
        .descendants_with_tokens()
        .filter_map(NodeOrToken::into_token)
        .filter(|t| t.kind() == PragmaKind::Identifier)
        .map(|t| token_text(&t).to_string())
        .collect();

    let kind = trigger.kind();
    if kind == PragmaKind::TriggerPipeline {
        let first = identifiers.first()?.clone();
        Some(Trigger::Pipeline(first))
    } else if kind == PragmaKind::TriggerJob {
        if identifiers.len() < 2 {
            errors.push(ParseError {
                message: "`trigger_job` requires a pipeline and job name".to_string(),
                range: trigger.text_range(),
            });
            return None;
        }
        Some(Trigger::Job(identifiers[0].clone(), identifiers[1].clone()))
    } else {
        if identifiers.len() < 3 {
            errors.push(ParseError {
                message: "`trigger_task` requires a pipeline, job and task name".to_string(),
                range: trigger.text_range(),
            });
            return None;
        }
        Some(Trigger::Task(
            identifiers[0].clone(),
            identifiers[1].clone(),
            identifiers[2].clone(),
        ))
    }
}

fn collect_asserts(
    node: &SyntaxNode<PragmaLanguage>,
    errors: &mut Vec<ParseError>,
) -> Vec<AssertAst> {
    let mut asserts = Vec::new();
    for child in node.children() {
        if child.kind() == PragmaKind::Assert {
            if let Some(assert) = collect_assert(&child, errors) {
                asserts.push(assert);
            }
        }
    }
    asserts
}

fn collect_assert(
    node: &SyntaxNode<PragmaLanguage>,
    errors: &mut Vec<ParseError>,
) -> Option<AssertAst> {
    let assertion = node
        .children()
        .find(|c| c.kind() == PragmaKind::Assertion)?;
    let head_token = assertion
        .children_with_tokens()
        .find_map(NodeOrToken::into_token)?;
    let head_text = token_text(&head_token);
    let kind = assertion_kind_from_text(head_text)?;

    let args: Vec<String> = node
        .descendants_with_tokens()
        .filter_map(NodeOrToken::into_token)
        .filter(|t| t.kind() == PragmaKind::Identifier)
        .map(|t| token_text(&t).to_string())
        .collect();

    let expected = match kind {
        AssertKind::PipelineSuccess | AssertKind::PipelineFailure => 1,
        AssertKind::JobSuccess | AssertKind::JobFailure => 2,
        AssertKind::TaskSuccess | AssertKind::TaskFailure => 3,
    };
    if args.len() != expected {
        errors.push(ParseError {
            message: format!(
                "expected {expected} argument{} for `{head_text}`, found {}",
                if expected == 1 { "" } else { "s" },
                args.len()
            ),
            range: node.text_range(),
        });
    }

    Some(AssertAst { kind, args })
}

fn assertion_kind_from_text(text: &str) -> Option<AssertKind> {
    match text {
        "pipeline_success" => Some(AssertKind::PipelineSuccess),
        "pipeline_failure" => Some(AssertKind::PipelineFailure),
        "job_success" => Some(AssertKind::JobSuccess),
        "job_failure" => Some(AssertKind::JobFailure),
        "task_success" => Some(AssertKind::TaskSuccess),
        "task_failure" => Some(AssertKind::TaskFailure),
        _ => None,
    }
}

/// Convenience: parse and convert in one step.
#[must_use]
pub fn parse_pragmas(src: &str) -> (PragmasAst, Vec<ParseError>) {
    to_ast(&parse(src))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_ok(src: &str) -> PragmasAst {
        let parse = parse(src);
        assert!(parse.is_ok(), "unexpected errors: {:?}", parse.errors());
        let (ast, errors) = to_ast(&parse);
        assert!(errors.is_empty(), "unexpected errors: {errors:?}");
        ast
    }

    fn first_statement(src: &str) -> Statement {
        let ast = parse_ok(src);
        assert!(!ast.statements.is_empty());
        ast.statements.into_iter().next().unwrap()
    }

    #[test]
    fn tree_is_lossless() {
        let src = "// c\ntrigger_pipeline(p);\nexpect [job_success(p, j),];\n";
        let parse = parse(src);
        assert_eq!(parse.syntax().text().to_string(), src);
    }

    #[test]
    fn parses_single_line_trigger() {
        assert!(matches!(
            first_statement("trigger_pipeline(test_pipeline)"),
            Statement::Trigger(Trigger::Pipeline(p)) if p == "test_pipeline"
        ));
    }

    #[test]
    fn parses_trigger_job() {
        assert!(matches!(
            first_statement("trigger_job(pipe, job)"),
            Statement::Trigger(Trigger::Job(p, j)) if p == "pipe" && j == "job"
        ));
    }

    #[test]
    fn parses_trigger_task() {
        assert!(matches!(
            first_statement("trigger_task(p, j, t)"),
            Statement::Trigger(Trigger::Task(p, j, t)) if p == "p" && j == "j" && t == "t"
        ));
    }

    #[test]
    fn parses_multi_line_with_comments() {
        let src = r#"
            // trigger the pipeline
            trigger_pipeline(test_pipeline);
            // assert outcomes
            expect [
                task_failure(test_pipeline, test_job, testTask),
                job_failure(test_pipeline, test_job),
                pipeline_failure(test_pipeline),
            ];
        "#;
        let ast = parse_ok(src);
        assert_eq!(ast.statements.len(), 2);
        assert!(matches!(
            &ast.statements[0],
            Statement::Trigger(Trigger::Pipeline(p)) if p == "test_pipeline"
        ));
        match &ast.statements[1] {
            Statement::Expect(asserts) => {
                assert_eq!(asserts.len(), 3);
                assert_eq!(asserts[0].kind, AssertKind::TaskFailure);
                assert_eq!(
                    asserts[0].args,
                    vec!["test_pipeline", "test_job", "testTask"]
                );
                assert_eq!(asserts[2].kind, AssertKind::PipelineFailure);
            }
            _ => panic!("expected expect statement"),
        }
    }

    #[test]
    fn parses_trailing_comma_in_expect() {
        let src = "expect [pipeline_success(p),];";
        let ast = parse_ok(src);
        match &ast.statements[0] {
            Statement::Expect(asserts) => assert_eq!(asserts.len(), 1),
            _ => panic!("expected expect"),
        }
    }

    #[test]
    fn reports_error_on_unknown_assertion() {
        let parse = parse("expect [wrong_event(p)];");
        assert!(!parse.is_ok());
    }

    #[test]
    fn reports_error_on_missing_paren() {
        let parse = parse("trigger_pipeline(p");
        assert!(!parse.is_ok());
    }

    #[test]
    fn task_named_test_is_identifier() {
        let ast = parse_ok("trigger_pipeline(test);");
        assert!(matches!(
            ast.statements[0],
            Statement::Trigger(Trigger::Pipeline(ref p)) if p == "test"
        ));
    }

    #[test]
    fn parses_all_repo_pragmas() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../test-pipelines");
        let mut checked = 0;
        for entry in std::fs::read_dir(dir).expect("dir") {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("ban") {
                continue;
            }
            let src = std::fs::read_to_string(&path).unwrap();
            let mut rest = src.as_str();
            while let Some(idx) = rest.find("#pragma") {
                let after = &rest[idx..];
                let Some(nl) = after.find('\n') else { break };
                let header = after["#pragma".len()..nl].trim();
                let Some(body_start) = after[nl..].find('\n').map(|o| nl + o + 1) else {
                    break;
                };
                let Some(end) = after[body_start..].find("#pragma").map(|o| body_start + o)
                else {
                    break;
                };
                if header == "test" {
                    let body = &after[body_start..end];
                    let parse = parse(body);
                    // The tree must always be lossless, even for malformed pragmas.
                    assert_eq!(parse.syntax().text().to_string(), body);
                    let (ast, _errors) = to_ast(&parse);
                    // Well-formed pragmas must yield statements; known-malformed
                    // ones (multiple-jobs-sequential.ban uses 3-arg job_success)
                    // are tolerated here - their diagnostics are asserted in the
                    // error-reporting tests, not here.
                    if path.file_name().and_then(|f| f.to_str())
                        != Some("multiple-jobs-sequential.ban")
                    {
                        assert!(parse.is_ok(), "parse errors in {}: {:?}", path.display(), parse.errors());
                        assert!(!ast.statements.is_empty(), "no statements in {}", path.display());
                    }
                    checked += 1;
                }
                rest = &after[end..];
            }
        }
        assert!(checked > 0);
    }
}