//! A hand-written, lossless parser for the Banner DSL, built on rowan.
//!
//! The parser is a small recursive-descent over the [`Lexer`] token stream.
//! It builds a rowan green tree, so every node keeps its exact source span
//! and the tree is lossless (trivia included). This replaces the former
//! PEST grammar (`grammar/banner.pest`) one-for-one; the typed AST in
//! [`crate::ast`] is produced from the tree exactly as `from-pest` produced
//! it from PEST pairs.
//!
//! Grammar (mirrors the former `banner.pest`):
//!
//! ```text
//! pipeline_definition = (import | let | task | job | pipeline | pragma)* EOI
//! pragma        = "#pragma" identifier (inline_args ";" | NEWLINE body "#pragma end;")
//! let_statement = "let" identifier "=" "Image" "{" image_specification "}"
//! image_spec    = "name" "=" image ("," "mount" "[" mount* "]")? ("," "env" "[" env* "]")?
//! mount         = (variable | pipe_ident | string) "=>" string ","
//! env_var       = identifier "=" string ","
//! task          = tag* "task" identifier "(" "image" ":" image "," "execute" ":" string ")" block
//! block         = "{" raw_string "}"
//! job/pipeline  = kw identifier identifier_list
//! identifier_list = "[" (ident marker? | parallel_list) ("," ...)* ","? "]"
//! parallel_list = "{" (ident marker? | sequential_list) ("," ...)* ","? "}"
//! ```

use rowan::{GreenNodeBuilder, Language, SyntaxKind, SyntaxNode, TextRange, TextSize};

use crate::lexer::{Lexer, Token, TokenKind};

/// The rowan language for Banner pipeline definitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BannerLanguage;

impl Language for BannerLanguage {
    type Kind = BannerKind;

    fn kind_from_raw(raw: SyntaxKind) -> Self::Kind {
        BannerKind::from_raw(raw.0)
    }

    fn kind_to_raw(kind: Self::Kind) -> SyntaxKind {
        SyntaxKind(kind as u16)
    }
}

/// Syntax kinds for the Banner language.
///
/// Node kinds come first (so they occupy the low number space), then
/// token kinds, matching rowan's convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum BannerKind {
    // Nodes
    Root = 0,
    ImportDeclaration,
    LetStatement,
    TaskDefinition,
    JobSpecification,
    PipelineSpecification,
    Pragma,
    TagDefinition,
    Tag,
    ParameterList,
    Block,
    ImageSpecification,
    Mount,
    EnvironmentVariable,
    ImageDefinition,
    IdentifierListItem,
    SequentialIdentifierList,
    ParallelIdentifierList,

    // Tokens
    Word,
    ImageIdentifier,
    StandardString,
    RawString,
    Variable,
    Comma,
    Semicolon,
    Colon,
    Equal,
    EqualsGreaterThan,
    Bang,
    LeftParen,
    RightParen,
    LeftBrace,
    RightBrace,
    LeftBracket,
    RightBracket,
    Whitespace,
    LineComment,
    Error,
}

impl BannerKind {
    const COUNT: u16 = BannerKind::Error as u16 + 1;
    /// The first token kind; kinds below this are nodes.
    const FIRST_TOKEN: u16 = BannerKind::Word as u16;

    fn from_raw(raw: u16) -> Self {
        assert!(
            raw < BannerKind::COUNT,
            "syntax kind {raw} out of range for banner language"
        );
        // SAFETY: raw is validated to be within the discriminant range.
        unsafe { std::mem::transmute::<u16, BannerKind>(raw) }
    }

    /// Whether this kind is a node (vs a token).
    #[must_use]
    pub fn is_node(self) -> bool {
        (self as u16) < BannerKind::FIRST_TOKEN
    }

    /// A human-readable name for diagnostics.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            BannerKind::Root => "pipeline definition",
            BannerKind::ImportDeclaration => "import declaration",
            BannerKind::LetStatement => "`let` statement",
            BannerKind::TaskDefinition => "task definition",
            BannerKind::JobSpecification => "job specification",
            BannerKind::PipelineSpecification => "pipeline specification",
            BannerKind::Pragma => "`#pragma`",
            BannerKind::TagDefinition => "tag attribute",
            BannerKind::Tag => "tag",
            BannerKind::ParameterList => "parameter list",
            BannerKind::Block => "block",
            BannerKind::ImageSpecification => "image specification",
            BannerKind::Mount => "mount",
            BannerKind::EnvironmentVariable => "environment variable",
            BannerKind::ImageDefinition => "image definition",
            BannerKind::IdentifierListItem => "identifier",
            BannerKind::SequentialIdentifierList => "sequential list",
            BannerKind::ParallelIdentifierList => "parallel list",
            BannerKind::Word => "word",
            BannerKind::ImageIdentifier => "image reference",
            BannerKind::StandardString => "standard string",
            BannerKind::RawString => "raw string",
            BannerKind::Variable => "variable",
            BannerKind::Comma => "`,`",
            BannerKind::Semicolon => "`;`",
            BannerKind::Colon => "`:`",
            BannerKind::Equal => "`=`",
            BannerKind::EqualsGreaterThan => "`=>`",
            BannerKind::Bang => "`!`",
            BannerKind::LeftParen => "`(`",
            BannerKind::RightParen => "`)`",
            BannerKind::LeftBrace => "`{`",
            BannerKind::RightBrace => "`}`",
            BannerKind::LeftBracket => "`[`",
            BannerKind::RightBracket => "`]`",
            BannerKind::Whitespace => "whitespace",
            BannerKind::LineComment => "comment",
            BannerKind::Error => "error",
        }
    }
}

impl From<BannerKind> for SyntaxKind {
    fn from(kind: BannerKind) -> SyntaxKind {
        SyntaxKind(kind as u16)
    }
}

/// Map a [`TokenKind`] to its syntax kind.
fn from_token_kind(kind: TokenKind) -> SyntaxKind {
    let banner_kind = match kind {
        TokenKind::Word | TokenKind::ImportUri => BannerKind::Word,
        TokenKind::StandardString => BannerKind::StandardString,
        TokenKind::RawString => BannerKind::RawString,
        TokenKind::Variable => BannerKind::Variable,
        TokenKind::ImageIdentifier => BannerKind::ImageIdentifier,
        TokenKind::Comma => BannerKind::Comma,
        TokenKind::Semicolon => BannerKind::Semicolon,
        TokenKind::Colon => BannerKind::Colon,
        TokenKind::Equal => BannerKind::Equal,
        TokenKind::EqualsGreaterThan => BannerKind::EqualsGreaterThan,
        // `@` digests appear in image refs, not Banner syntax; reuse the slot.
        TokenKind::Bang | TokenKind::At => BannerKind::Bang,
        TokenKind::LeftParen => BannerKind::LeftParen,
        TokenKind::RightParen => BannerKind::RightParen,
        TokenKind::LeftBrace => BannerKind::LeftBrace,
        TokenKind::RightBrace => BannerKind::RightBrace,
        TokenKind::LeftBracket => BannerKind::LeftBracket,
        TokenKind::RightBracket => BannerKind::RightBracket,
        TokenKind::Whitespace => BannerKind::Whitespace,
        TokenKind::LineComment => BannerKind::LineComment,
        TokenKind::Error => BannerKind::Error,
    };
    banner_kind.into()
}

/// A span-indexed parse error, ready for diagnostic rendering.
///
/// Mirrors the shape of a `rustc` diagnostic: a primary `message` at a byte
/// range, an optional longer `help` note, and an optional did-you-mean
/// `suggestion` for near-miss words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub message: String,
    pub range: TextRange,
    /// Optional longer explanation / recovery note.
    pub help: Option<String>,
    /// Optional "did you mean `X`?" candidate.
    pub suggestion: Option<String>,
}

impl ParseError {
    /// A plain error with no help or suggestion.
    #[must_use]
    pub fn new(message: impl Into<String>, range: TextRange) -> Self {
        Self {
            message: message.into(),
            range,
            help: None,
            suggestion: None,
        }
    }

    /// Attach a help note.
    #[must_use]
    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// Attach a did-you-mean suggestion.
    #[must_use]
    pub fn with_suggestion(mut self, suggestion: impl Into<String>) -> Self {
        self.suggestion = Some(suggestion.into());
        self
    }
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

/// The top-level keywords that can start a definition in a Banner file.
const TOP_LEVEL_DEFINITIONS: &[&str] = &[
    "import",
    "let",
    "task",
    "job",
    "pipeline",
    "#pragma",
];

/// Classic Levenshtein distance over `char`s.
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

/// If `word` is a near-miss of a top-level definition keyword, return the
/// closest one ("did you mean `task`?").
fn suggest_definition(word: &str) -> Option<String> {
    // Only suggest for word-like tokens.
    if word.is_empty() || !word.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let mut best: Option<(&str, usize)> = None;
    for candidate in TOP_LEVEL_DEFINITIONS {
        let d = levenshtein(word, candidate);
        if d <= 3 && best.is_none_or(|(_, bd)| d < bd) {
            best = Some((candidate, d));
        }
    }
    best.map(|(candidate, _)| format!("did you mean `{candidate}`?"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_task_for_tesk() {
        assert_eq!(suggest_definition("tesk"), Some("did you mean `task`?".to_string()));
    }

    #[test]
    fn parse_error_carries_suggestion() {
        // `tesk` at top level should produce a did-you-mean for `task`.
        let parsed = parse("tesk\n");
        let err = parsed.errors().first().expect("expected an error");
        assert_eq!(err.suggestion.as_deref(), Some("did you mean `task`?"));
        assert!(err.help.is_some());
    }

    #[test]
    fn no_suggestion_for_far_words() {
        // "There" is far from every keyword.
        assert_eq!(suggest_definition("There"), None);
        // Non-word-like tokens get no suggestion.
        assert_eq!(suggest_definition("42!"), None);
    }

    #[test]
    fn levenshtein_basics() {
        assert_eq!(levenshtein("task", "tesk"), 1);
        assert_eq!(levenshtein("job", "jbp"), 2);
        assert_eq!(levenshtein("pipeline", "pipelin"), 1);
        assert_eq!(levenshtein("task", "task"), 0);
    }
}

/// The result of parsing a pipeline file: a lossless rowan tree plus any
/// errors.
#[derive(Debug, Clone)]
pub struct Parse {
    syntax: SyntaxNode<BannerLanguage>,
    errors: Vec<ParseError>,
}

impl Parse {
    /// The root syntax node.
    #[must_use]
    pub fn syntax(&self) -> &SyntaxNode<BannerLanguage> {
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

/// Parse a pipeline source string into a lossless rowan tree.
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

    fn error_at(&mut self, range: TextRange, message: impl Into<String>) {
        self.errors.push(ParseError::new(message, range));
    }

    fn error_here(&mut self, message: impl Into<String>) {
        let range = self
            .current()
            .map_or(TextRange::empty(TextSize::from(0)), |t| t.range);
        self.error_at(range, message);
    }

    /// The next non-trivia token, without consuming.
    fn peek_significant(&self) -> Option<&Token> {
        self.tokens[self.pos..].iter().find(|t| !t.kind.is_trivia())
    }

    /// Emit the current token (trivia or not) and advance.
    fn emit_token(&mut self, builder: &mut GreenNodeBuilder) {
        if let Some(token) = self.tokens.get(self.pos) {
            builder.token(from_token_kind(token.kind), token.text(self.src));
            self.pos += 1;
        }
    }

    /// Emit all trivia at the current position.
    fn emit_trivia(&mut self, builder: &mut GreenNodeBuilder) {
        while self.current_kind().is_some_and(TokenKind::is_trivia) {
            self.emit_token(builder);
        }
    }

    /// Consume the current token if it is a word with the given text.
    fn expect_word(&mut self, text: &str, builder: &mut GreenNodeBuilder) -> bool {
        self.emit_trivia(builder);
        match self.current_kind() {
            Some(TokenKind::Word) if self.current().is_some_and(|t| t.text(self.src) == text) => {
                self.emit_token(builder);
                true
            }
            _ => {
                self.error_here(format!("expected `{text}`"));
                false
            }
        }
    }

    /// Consume the current token if it has the given kind.
    fn expect_kind(&mut self, kind: TokenKind, what: &str, builder: &mut GreenNodeBuilder) -> bool {
        self.emit_trivia(builder);
        if self.current_kind() == Some(kind) {
            self.emit_token(builder);
            true
        } else {
            self.error_here(format!("expected {what}"));
            false
        }
    }

    /// Consume any word token (identifiers, keywords, image refs, pragma
    /// identifiers). Used for positions where any word is valid.
    fn expect_any_word(&mut self, what: &str, builder: &mut GreenNodeBuilder) -> bool {
        self.emit_trivia(builder);
        if matches!(
            self.current_kind(),
            Some(TokenKind::Word | TokenKind::ImportUri | TokenKind::ImageIdentifier)
        ) {
            self.emit_token(builder);
            true
        } else {
            self.error_here(format!("expected {what}"));
            false
        }
    }

    fn parse_root(&mut self) -> SyntaxNode<BannerLanguage> {
        let mut builder = GreenNodeBuilder::new();
        builder.start_node(BannerKind::Root.into());

        loop {
            self.emit_trivia(&mut builder);
            match self.peek_significant() {
                None => break,
                Some(token) => match token.text(self.src) {
                    // A `[tag: ...]` attribute starts a task definition.
                    "[" if token.kind == TokenKind::LeftBracket => {
                        self.parse_task_definition(&mut builder);
                    }
                    "import" if token.kind == TokenKind::Word => {
                        self.parse_import_declaration(&mut builder);
                    }
                    "let" if token.kind == TokenKind::Word => {
                        self.parse_let_statement(&mut builder);
                    }
                    "task" if token.kind == TokenKind::Word => {
                        self.parse_task_definition(&mut builder);
                    }
                    "job" if token.kind == TokenKind::Word => {
                        self.parse_job_specification(&mut builder);
                    }
                    "pipeline" if token.kind == TokenKind::Word => {
                        self.parse_pipeline_specification(&mut builder);
                    }
                    "#pragma" if token.kind == TokenKind::Word => {
                        self.parse_pragma(&mut builder);
                    }
                    _ => {
                        self.recover_unknown_definition(&mut builder);
                    }
                },
            }
        }

        builder.finish_node();
        let green = builder.finish();
        SyntaxNode::<BannerLanguage>::new_root(green)
    }

    /// `import` URI + newline.
    fn parse_import_declaration(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(BannerKind::ImportDeclaration.into());
        self.expect_word("import", builder);
        self.emit_trivia(builder);
        self.expect_any_word("an import URI", builder);
        // The URI must end at a newline.
        match self.current_kind() {
            Some(TokenKind::Whitespace) if self.current().is_some_and(|t| t.text(self.src).contains('\n')) => {
                self.emit_token(builder);
            }
            _ => self.error_here("expected a newline after the import URI"),
        }
        builder.finish_node();
    }

    /// `let name = Image { image_specification }`
    fn parse_let_statement(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(BannerKind::LetStatement.into());
        self.expect_word("let", builder);
        self.emit_trivia(builder);
        self.expect_any_word("an image name", builder);
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::Equal, "`=`", builder);
        self.emit_trivia(builder);
        self.expect_word("Image", builder);
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::LeftBrace, "`{`", builder);

        builder.start_node(BannerKind::ImageDefinition.into());
        self.parse_image_specification(builder);
        builder.finish_node();

        self.emit_trivia(builder);
        self.expect_kind(TokenKind::RightBrace, "`}`", builder);
        builder.finish_node();
    }

    /// `name=image (, mount=[...])? (, env=[...])?`
    fn parse_image_specification(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(BannerKind::ImageSpecification.into());
        self.expect_word("name", builder);
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::Equal, "`=`", builder);
        self.emit_trivia(builder);
        self.expect_any_word("an image reference", builder);

        // , mount=[ ... ]
        if self.looks_like_comma_then_word("mount") {
            self.emit_comma(builder);
            self.emit_trivia(builder);
            self.expect_word("mount", builder);
            self.emit_trivia(builder);
            self.expect_kind(TokenKind::Equal, "`=`", builder);
            self.emit_trivia(builder);
            self.expect_kind(TokenKind::LeftBracket, "`[`", builder);
            loop {
                self.emit_trivia(builder);
                match self.peek_significant_kind() {
                    None | Some(TokenKind::RightBracket) => break,
                    _ => self.parse_mount(builder),
                }
            }
            self.emit_trivia(builder);
            self.expect_kind(TokenKind::RightBracket, "`]`", builder);
        }

        // , env=[ ... ]
        if self.looks_like_comma_then_word("env") {
            self.emit_comma(builder);
            self.emit_trivia(builder);
            self.expect_word("env", builder);
            self.emit_trivia(builder);
            self.expect_kind(TokenKind::Equal, "`=`", builder);
            self.emit_trivia(builder);
            self.expect_kind(TokenKind::LeftBracket, "`[`", builder);
            loop {
                self.emit_trivia(builder);
                match self.peek_significant_kind() {
                    None | Some(TokenKind::RightBracket) => break,
                    _ => self.parse_env_var(builder),
                }
            }
            self.emit_trivia(builder);
            self.expect_kind(TokenKind::RightBracket, "`]`", builder);
        }

        builder.finish_node();
    }

    fn peek_significant_kind(&self) -> Option<TokenKind> {
        self.peek_significant().map(|t| t.kind)
    }

    /// Does the next significant token start `,` followed by `word`?
    fn looks_like_comma_then_word(&self, word: &str) -> bool {
        let mut idx = self.pos;
        // optional trivia, then comma
        while let Some(token) = self.tokens.get(idx) {
            match token.kind {
                TokenKind::Whitespace | TokenKind::LineComment => {
                    idx += 1;
                }
                TokenKind::Comma => {
                    idx += 1;
                    break;
                }
                _ => return false,
            }
        }
        // optional trivia, then the word
        while let Some(token) = self.tokens.get(idx) {
            match token.kind {
                TokenKind::Whitespace | TokenKind::LineComment => {
                    idx += 1;
                }
                TokenKind::Word => return token.text(self.src) == word,
                _ => return false,
            }
        }
        false
    }

    fn emit_comma(&mut self, builder: &mut GreenNodeBuilder) {
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::Comma, "`,`", builder);
    }

    /// `(variable | pipe_ident | string) => string ,`
    fn parse_mount(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(BannerKind::Mount.into());
        match self.peek_significant_kind() {
            Some(TokenKind::Variable | TokenKind::StandardString | TokenKind::Word) => {
                self.emit_token(builder);
            }
            _ => {
                self.error_here("expected a mount source (variable, identifier or string)");
            }
        }
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::EqualsGreaterThan, "`=>`", builder);
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::StandardString, "a string literal", builder);
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::Comma, "`,`", builder);
        builder.finish_node();
    }

    /// `identifier = string ,`
    fn parse_env_var(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(BannerKind::EnvironmentVariable.into());
        self.expect_any_word("an environment variable name", builder);
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::Equal, "`=`", builder);
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::StandardString, "a string literal", builder);
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::Comma, "`,`", builder);
        builder.finish_node();
    }

    /// `tag* "task" identifier parameter_list block`
    fn parse_task_definition(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(BannerKind::TaskDefinition.into());

        // tag attributes
        while self.looks_like_tag_attribute() {
            self.parse_tag_definition(builder);
            self.emit_trivia(builder);
        }

        self.expect_word("task", builder);
        self.emit_trivia(builder);
        self.expect_any_word("a task name", builder);
        self.parse_parameter_list(builder);
        self.parse_block(builder);
        builder.finish_node();
    }

    fn looks_like_tag_attribute(&self) -> bool {
        // `[` ws* `tag` ws* `:`
        let mut idx = self.pos;
        while let Some(token) = self.tokens.get(idx) {
            match token.kind {
                TokenKind::Whitespace | TokenKind::LineComment => {
                    idx += 1;
                }
                TokenKind::LeftBracket => {
                    idx += 1;
                    break;
                }
                _ => return false,
            }
        }
        while let Some(token) = self.tokens.get(idx) {
            match token.kind {
                TokenKind::Whitespace | TokenKind::LineComment => {
                    idx += 1;
                }
                TokenKind::Word => return token.text(self.src) == "tag",
                _ => return false,
            }
        }
        false
    }

    /// `[tag: key=value]`
    fn parse_tag_definition(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(BannerKind::TagDefinition.into());
        self.expect_kind(TokenKind::LeftBracket, "`[`", builder);
        self.emit_trivia(builder);
        self.expect_word("tag", builder);
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::Colon, "`:`", builder);
        self.emit_trivia(builder);
        builder.start_node(BannerKind::Tag.into());
        self.expect_any_word("a tag key", builder);
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::Equal, "`=`", builder);
        self.emit_trivia(builder);
        self.expect_any_word("a tag value", builder);
        builder.finish_node();
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::RightBracket, "`]`", builder);
        builder.finish_node();
    }

    /// `(image: image_identifier , execute: string_literal)`
    fn parse_parameter_list(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(BannerKind::ParameterList.into());
        self.expect_kind(TokenKind::LeftParen, "`(`", builder);
        self.emit_trivia(builder);
        self.expect_word("image", builder);
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::Colon, "`:`", builder);
        self.emit_trivia(builder);
        self.emit_parameter_value(builder); // image identifier or variable
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::Comma, "`,`", builder);
        self.emit_trivia(builder);
        self.expect_word("execute", builder);
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::Colon, "`:`", builder);
        self.emit_trivia(builder);
        self.emit_string_literal(builder);
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::RightParen, "`)`", builder);
        builder.finish_node();
    }

    /// An image position accepts a word (image reference) or a variable.
    fn emit_parameter_value(&mut self, builder: &mut GreenNodeBuilder) {
        match self.current_kind() {
            Some(TokenKind::Word | TokenKind::Variable | TokenKind::ImageIdentifier) => self.emit_token(builder),
            _ => {
                self.error_here("expected an image reference or variable");
            }
        }
    }

    /// A string position accepts a standard or raw string.
    fn emit_string_literal(&mut self, builder: &mut GreenNodeBuilder) {
        match self.current_kind() {
            Some(TokenKind::StandardString | TokenKind::RawString) => self.emit_token(builder),
            _ => {
                self.error_here("expected a string literal");
            }
        }
    }

    /// `{ raw_string }`
    fn parse_block(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(BannerKind::Block.into());
        self.expect_kind(TokenKind::LeftBrace, "`{`", builder);
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::RawString, "a raw string", builder);
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::RightBrace, "`}`", builder);
        builder.finish_node();
    }

    /// `job identifier identifier_list`
    fn parse_job_specification(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(BannerKind::JobSpecification.into());
        self.expect_word("job", builder);
        self.emit_trivia(builder);
        self.expect_any_word("a job name", builder);
        self.parse_sequential_list(builder);
        builder.finish_node();
    }

    /// `pipeline identifier identifier_list`
    fn parse_pipeline_specification(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(BannerKind::PipelineSpecification.into());
        self.expect_word("pipeline", builder);
        self.emit_trivia(builder);
        self.expect_any_word("a pipeline name", builder);
        self.parse_sequential_list(builder);
        builder.finish_node();
    }

    /// `[ ident marker? | parallel_list , ... ]`
    fn parse_sequential_list(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(BannerKind::SequentialIdentifierList.into());
        self.expect_kind(TokenKind::LeftBracket, "`[`", builder);
        self.parse_list_items(builder);
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::RightBracket, "`]`", builder);
        builder.finish_node();
    }

    /// `{ ident marker? | sequential_list , ... }`
    fn parse_parallel_list(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(BannerKind::ParallelIdentifierList.into());
        self.expect_kind(TokenKind::LeftBrace, "`{`", builder);
        self.parse_list_items(builder);
        self.emit_trivia(builder);
        self.expect_kind(TokenKind::RightBrace, "`}`", builder);
        builder.finish_node();
    }

    /// Shared body of both list kinds: items separated by commas, trailing
    /// comma allowed.
    fn parse_list_items(&mut self, builder: &mut GreenNodeBuilder) {
        loop {
            self.emit_trivia(builder);
            match self.peek_significant_kind() {
                None | Some(TokenKind::RightBracket | TokenKind::RightBrace) => break,
                Some(TokenKind::LeftBracket) => {
                    self.parse_sequential_list(builder);
                }
                Some(TokenKind::LeftBrace) => {
                    self.parse_parallel_list(builder);
                }
                Some(TokenKind::Word) => {
                    builder.start_node(BannerKind::IdentifierListItem.into());
                    self.emit_token(builder);
                    self.emit_trivia(builder);
                    if self.current_kind() == Some(TokenKind::Bang) {
                        self.emit_token(builder);
                    }
                    builder.finish_node();
                }
                _ => {
                    self.error_here("expected an identifier, `[...]` or `{...}`");
                    self.emit_token(builder);
                }
            }

            self.emit_trivia(builder);
            if self.current_kind() == Some(TokenKind::Comma) {
                self.emit_token(builder);
                continue;
            }
            break;
        }
    }

    /// `#pragma` forms:
    ///
    /// * single line: `#pragma identifier pragma_identifier ";"`
    /// * multi line:  `#pragma identifier NEWLINE body "#pragma" ws "end;"`
    ///
    /// The multi-line body is scanned as a raw source range (up to the
    /// terminator) rather than tokenised, because its contents are opaque
    /// to the Banner grammar — exactly as the PEST `pragma_body` rule did.
    fn parse_pragma(&mut self, builder: &mut GreenNodeBuilder) {
        builder.start_node(BannerKind::Pragma.into());

        self.expect_word("#pragma", builder);
        // Record the position right after `#pragma` so we can tell whether a
        // newline separates the context from the next significant token
        // (expect_word/expect_any_word consume trivia internally).
        let after_pragma = self.pos;
        self.expect_any_word("a pragma context", builder);
        let after_context = self.pos;

        // Multi-line form: a newline separates the context word from the
        // next significant token. Single-line form: pragma_identifier run
        // then `;` with no newline.
        let multiline = self.trivia_between(after_context).contains('\n');
        let _ = after_pragma;

        if !multiline && self.looks_like_single_line_pragma(after_context) {
            loop {
                self.emit_trivia(builder);
                match self.current_kind() {
                    Some(TokenKind::Word) => {
                        self.emit_token(builder);
                    }
                    _ => break,
                }
            }
            self.emit_trivia(builder);
            self.expect_kind(TokenKind::Semicolon, "`;`", builder);
            builder.finish_node();
            return;
        }

        if !multiline {
            // Neither form: the grammar requires a newline or `;` here.
            self.error_here("expected a newline or `;` after the pragma context");
            builder.finish_node();
            return;
        }

        // Multi-line form: newline, then body, then `#pragma` ws `end;`.
        // Emit trivia (which includes the separating newline) as part of the
        // pragma node.
        self.emit_trivia(builder);

        // Find the terminator `#pragma` ... `end;` in the token stream.
        let terminator = self.find_pragma_terminator();
        if let Some(terminator_idx) = terminator {
            // Emit everything between here and the terminator as body
            // trivia (lossless: the spans are preserved exactly).
            while self.pos < terminator_idx {
                self.emit_token(builder);
            }
            // Emit the terminator: `#pragma`, ws, `end`, `;`.
            self.emit_token(builder); // `#pragma`
            self.emit_trivia(builder);
            self.expect_word("end", builder);
            self.expect_kind(TokenKind::Semicolon, "`;`", builder);
        } else {
            self.error_here("unterminated multi-line pragma; expected `#pragma end;`");
            while self.current_kind().is_some() {
                self.emit_token(builder);
            }
        }

        builder.finish_node();
    }

    /// Error recovery for a token that cannot start a top-level definition:
    /// consume the run of unexpected tokens (up to the next newline or a
    /// known definition keyword) as a single error, so a malformed file
    /// produces one diagnostic per stray region rather than one per token.
    /// Near-miss words get a did-you-mean suggestion.
    fn recover_unknown_definition(&mut self, builder: &mut GreenNodeBuilder) {
        // Did-you-mean for a near-miss keyword (e.g. `tesk` -> `task`).
        let suggestion = match self.peek_significant() {
            Some(t) if t.kind == TokenKind::Word => suggest_definition(t.text(self.src)),
            _ => None,
        };

        // Span the contiguous run of unexpected significant tokens.
        let start = self
            .peek_significant()
            .map_or(TextSize::from(0), |t| t.range.start());
        let mut end = start;
        loop {
            match self.peek_significant() {
                // Stop before a newline (statements are line-oriented here)
                // or a token that could start a definition.
                Some(t)
                    if t.text(self.src).contains('\n')
                        || matches!(
                            t.text(self.src),
                            "import" | "let" | "task" | "job" | "pipeline" | "#pragma"
                        ) =>
                {
                    break;
                }
                Some(t) => {
                    end = t.range.end();
                    self.emit_token(builder);
                    self.emit_trivia(builder);
                }
                None => break,
            }
        }
        if end <= start {
            end = start + TextSize::from(1);
        }

        let mut error = ParseError::new(
            "expected a definition (`task`, `job`, `pipeline`, `let`, `import` or `#pragma`)",
            TextRange::new(start, end),
        );
        if let Some(suggestion) = suggestion {
            error = error.with_suggestion(suggestion);
        }
        error = error.with_help(
            "Banner files start every region with `import`, `let`, `task`, `job`, `pipeline` or `#pragma`; \
             free-standing text is not valid. Wrap executable logic in a `task` with a `{ r#\"...\"# }` block.",
        );
        self.errors.push(error);
    }

    /// The trivia tokens between `from` (inclusive) and the next significant
    /// token (exclusive), as their combined text.
    fn trivia_between(&self, from: usize) -> String {
        let mut text = String::new();
        let mut idx = from;
        while let Some(token) = self.tokens.get(idx) {
            if !token.kind.is_trivia() {
                break;
            }
            text.push_str(token.text(self.src));
            idx += 1;
        }
        text
    }

    /// Index of the `#pragma` token that terminates a multi-line pragma
    /// body (the one followed by `end;`), or `None` if there is none.
    fn find_pragma_terminator(&self) -> Option<usize> {
        let mut idx = self.pos;
        while let Some(token) = self.tokens.get(idx) {
            if token.kind == TokenKind::Word && token.text(self.src) == "#pragma" {
                // Check that `end;` follows (ignoring inline whitespace).
                let mut after = idx + 1;
                while let Some(t) = self.tokens.get(after) {
                    if t.kind.is_trivia() && !t.text(self.src).contains('\n') {
                        after += 1;
                        continue;
                    }
                    break;
                }
                if let Some(t) = self.tokens.get(after) {
                    if t.kind == TokenKind::Word && t.text(self.src) == "end" {
                        return Some(idx);
                    }
                }
            }
            idx += 1;
        }
        None
    }

    /// Is the pragma at `from` a single-line one (`pragma_identifier` run
    /// then `;`, with no newline in between)?
    fn looks_like_single_line_pragma(&self, from: usize) -> bool {
        let mut idx = from;
        // skip trivia without newlines
        while let Some(token) = self.tokens.get(idx) {
            match token.kind {
                TokenKind::Whitespace => {
                    if token.text(self.src).contains('\n') {
                        return false;
                    }
                    idx += 1;
                }
                TokenKind::LineComment => return false,
                _ => break,
            }
        }
        // expect a pragma_identifier run then `;`
        let mut seen_word = false;
        while let Some(token) = self.tokens.get(idx) {
            match token.kind {
                TokenKind::Word => {
                    seen_word = true;
                    idx += 1;
                }
                TokenKind::Whitespace => {
                    if token.text(self.src).contains('\n') {
                        return false;
                    }
                    idx += 1;
                }
                TokenKind::Semicolon => return seen_word,
                _ => return false,
            }
        }
        false
    }

}