//! A hand-written lexer for the Banner DSL.
//!
//! Produces a token stream with byte spans over the original source text,
//! suitable for building a lossless [`rowan`] syntax tree.
//!
//! The token stream is *lossless*: every byte of the input is covered by
//! exactly one token (whitespace and comments included as trivia tokens),
//! so `source[span]` always reconstructs the input exactly.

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
    /// A word: identifier, keyword (`task`, `job`, ...) or image reference
    /// (`alpine`, `rustl3rs/banner-rust-build:latest`). The parser gives
    /// words their meaning from position, exactly as the PEST grammar did
    /// (its `identifier` and `image_def` rules share one character class).
    Word,
    /// A standard string literal, including the surrounding quotes.
    StandardString,
    /// A raw string literal, including `r`, hashes and quotes.
    RawString,
    /// `${name}` variable reference.
    Variable,
    /// A URI following `import ` (`file://./single_task.ban`).
    ImportUri,
    /// An image reference in an image position (`alpine`,
    /// `rustl3rs/banner-rust-build:latest`, `rust@sha256:...`).
    ImageIdentifier,

    // Punctuation
    LeftParen,
    RightParen,
    LeftBrace,
    RightBrace,
    LeftBracket,
    RightBracket,
    Comma,
    Semicolon,
    Colon,
    Equal,
    EqualsGreaterThan,
    Bang,
    At,

    /// A stray `#` that does not start a pragma.
    Error,
}

impl TokenKind {
    /// Whether this token is whitespace or a comment (i.e. trivia).
    #[must_use]
    pub fn is_trivia(self) -> bool {
        matches!(self, TokenKind::Whitespace | TokenKind::LineComment)
    }
}

/// A hand-written, lossless lexer for the Banner DSL.
pub struct Lexer<'src> {
    src: &'src str,
    pos: TextSize,
    /// Set after lexing the `import` keyword: the next token is a URI.
    expect_uri: bool,
    /// Set after lexing `image:` or `name=`: the next token is an image
    /// reference (which may contain `:` in its tag/digest).
    expect_image: bool,
}

impl<'src> Lexer<'src> {
    /// Tokenize the given source into a complete, lossless token stream.
    #[must_use]
    pub fn tokenize(src: &'src str) -> Vec<Token> {
        let mut lexer = Self {
            src,
            pos: TextSize::default(),
            expect_uri: false,
            expect_image: false,
        };
        let mut tokens = Vec::new();
        while lexer.pos < TextSize::of(src) {
            tokens.push(lexer.next_token());
        }
        tokens
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        let idx = usize::from(self.pos) + offset;
        self.src.get(idx..)?.chars().next()
    }

    fn bump(&mut self, len: usize) {
        self.pos += TextSize::try_from(len).expect("byte length fits in TextSize");
    }

    fn starts_with(&self, needle: &str) -> bool {
        self.src[usize::from(self.pos)..].starts_with(needle)
    }

    fn token(&self, kind: TokenKind, start: TextSize) -> Token {
        Token::new(kind, start, self.pos)
    }

    fn next_token(&mut self) -> Token {
        let start = self.pos;
        self.next_token_code()
            .unwrap_or_else(|| Token::new(TokenKind::Error, start, self.pos))
    }

    /// Lex one token in normal code context.
    fn next_token_code(&mut self) -> Option<Token> {
        let start = self.pos;
        let c = self.peek_at(0)?;

        // After `import `, the next non-trivia token is a URI.
        if self.expect_uri && !matches!(c, ' ' | '\t' | '\n' | '\r') {
            self.expect_uri = false;
            if let Some(end) = self.uri_end() {
                self.pos = end;
                return Some(self.token(TokenKind::ImportUri, start));
            }
            return Some(self.token(TokenKind::Error, start));
        }

        // After `image:` or `name=`, the next non-trivia token is an image
        // reference: it may contain `:` (tag/digest) and `/` (paths), but
        // never starts with `${` (that is a variable, handled below).
        if self.expect_image && !matches!(c, ' ' | '\t' | '\n' | '\r') {
            self.expect_image = false;
            if c != '$' {
                if let Some(end) = self.image_ref_end() {
                    self.pos = end;
                    return Some(self.token(TokenKind::ImageIdentifier, start));
                }
            }
            // fall through to normal lexing for `${...}` variables
        }

        // Whitespace run.
        if matches!(c, ' ' | '\t' | '\n' | '\r') {
            return Some(self.lex_whitespace(start));
        }

        // Line comment.
        if c == '/' && self.peek_at(1) == Some('/') {
            return Some(self.lex_line_comment(start));
        }

        // Standard string: `"` ... `"` (may not span lines, like the grammar).
        if c == '"' {
            self.bump(1);
            loop {
                match self.peek_at(0) {
                    None | Some('\n' | '\r') => break,
                    Some('"') => {
                        self.bump(1);
                        break;
                    }
                    Some(_) => self.bump(1),
                }
            }
            return Some(self.token(TokenKind::StandardString, start));
        }

        // Raw string: r#"..."#, r##"..."##, etc.
        if c == 'r' && self.peek_at(1).is_some_and(|ch| ch == '#' || ch == '"') {
            if let Some(end) = self.raw_string_end() {
                self.pos = end;
                return Some(self.token(TokenKind::RawString, start));
            }
            // Unterminated: consume the rest of input as one bad token.
            self.pos = TextSize::of(self.src);
            return Some(self.token(TokenKind::Error, start));
        }

        // Variable: `${name}`. The name uses the plain identifier class
        // (no `.`/`:`/`/`), so `${src}` never swallows trailing punctuation.
        if c == '$' && self.peek_at(1) == Some('{') {
            self.bump(2);
            let n = self.plain_ident_count();
            // After the name, the next char must be `}`.
            if n > 0 && self.peek_at(n) == Some('}') {
                self.bump(n + 1);
                return Some(self.token(TokenKind::Variable, start));
            }
            return Some(self.token(TokenKind::Error, start));
        }

        // Pragma keyword.
        if c == '#' && self.starts_with("#pragma") {
            let after = self.peek_at(7);
            if !after.is_some_and(is_ident_char) {
                self.bump(7);
                return Some(self.token(TokenKind::Word, start));
            }
        }

        // Word: identifiers, keywords and image references share one class.
        if is_ident_char(c) {
            let count = self.ident_char_count();
            self.bump(count);
            let text = &self.src[usize::from(start)..usize::from(self.pos)];
            if text == "import" {
                self.expect_uri = true;
            }
            return Some(self.token(TokenKind::Word, start));
        }

        // `image:` and `name=` put the lexer into image-reference mode.
        if c == ':' || c == '=' {
            // Look back: was the preceding non-trivia token `image` or `name`?
            if self.preceding_word_is_image_context() {
                self.expect_image = true;
            }
        }

        // Punctuation.
        let (kind, len) = match c {
            '(' => (TokenKind::LeftParen, 1),
            ')' => (TokenKind::RightParen, 1),
            '{' => (TokenKind::LeftBrace, 1),
            '}' => (TokenKind::RightBrace, 1),
            '[' => (TokenKind::LeftBracket, 1),
            ']' => (TokenKind::RightBracket, 1),
            ',' => (TokenKind::Comma, 1),
            ';' => (TokenKind::Semicolon, 1),
            ':' => (TokenKind::Colon, 1),
            '!' => (TokenKind::Bang, 1),
            '@' => (TokenKind::At, 1),
            '=' if self.peek_at(1) == Some('>') => (TokenKind::EqualsGreaterThan, 2),
            '=' => (TokenKind::Equal, 1),
            _ => (TokenKind::Error, 1),
        };
        self.bump(len);
        Some(self.token(kind, start))
    }

    /// Was the preceding non-trivia token the word `image` or `name`?
    /// (Used to decide whether `:` / `=` opens an image-reference position.)
    fn preceding_word_is_image_context(&self) -> bool {
        let bytes = self.src.as_bytes();
        let mut end = usize::from(self.pos);
        // Walk backwards over whitespace AND comments (the grammar allows
        // `image :` with inline whitespace between them).
        loop {
            while end > 0 && (bytes[end - 1] as char).is_whitespace() {
                end -= 1;
            }
            if end == 0 {
                return false;
            }
            // If we stopped at a `/`, it may be the end of a line comment:
            // skip the whole comment line.
            if bytes[end - 1] == b'/' && end >= 2 && bytes[end - 2] == b'/' {
                // find the start of the comment (previous newline)
                let mut s = end;
                while s > 0 && bytes[s - 1] != b'\n' {
                    s -= 1;
                }
                end = s;
                continue;
            }
            break;
        }
        let mut start = end;
        while start > 0 && is_ident_char(bytes[start - 1] as char) {
            start -= 1;
        }
        matches!(&self.src[start..end], "image" | "name")
    }

    /// Find the end (exclusive) of an image reference at the current
    /// position. Mirrors the former PEST `image_def` rule:
    /// `(alnum | _ - / :)+` but not starting with `${`.
    fn image_ref_end(&self) -> Option<TextSize> {
        let bytes = self.src.as_bytes();
        let mut idx = usize::from(self.pos);
        while idx < bytes.len() {
            let b = bytes[idx] as char;
            if b.is_ascii_alphanumeric() || matches!(b, '_' | '-' | '/' | ':' | '.') {
                idx += 1;
            } else {
                break;
            }
        }
        if idx == usize::from(self.pos) {
            return None;
        }
        Some(TextSize::try_from(idx).expect("byte index fits in TextSize"))
    }

    /// Find the end (exclusive) of an import URI at the current position:
    /// `scheme://` followed by the URI charset, up to (not including) the
    /// newline. Mirrors the former PEST `URI` rule.
    fn uri_end(&self) -> Option<TextSize> {
        let bytes = self.src.as_bytes();
        let mut idx = usize::from(self.pos);

        // scheme
        if idx >= bytes.len() || !bytes[idx].is_ascii_alphabetic() {
            return None;
        }
        idx += 1;
        while idx < bytes.len()
            && (bytes[idx].is_ascii_alphanumeric() || matches!(bytes[idx], b'+' | b'-' | b'.'))
        {
            idx += 1;
        }
        if bytes.get(idx) != Some(&b':') || bytes.get(idx + 1) != Some(&b'/') || bytes.get(idx + 2) != Some(&b'/')
        {
            return None;
        }
        idx += 3;

        // heir_query_fragment: the PEST charset, up to a newline.
        while idx < bytes.len() {
            let b = bytes[idx];
            let ok = b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'-' | b'.' | b'_' | b'~' | b':' | b'/' | b'?' | b'#' | b'[' | b']' | b'@'
                        | b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'='
                );
            if !ok || b == b'\n' || b == b'\r' {
                break;
            }
            idx += 1;
        }
        if idx == usize::from(self.pos) + 3 {
            // nothing after scheme://
            return None;
        }
        Some(TextSize::try_from(idx).expect("byte index fits in TextSize"))
    }

    /// Lex a run of whitespace.
    fn lex_whitespace(&mut self, start: TextSize) -> Token {
        while matches!(self.peek_at(0), Some(' ' | '\t' | '\n' | '\r')) {
            self.bump(1);
        }
        self.token(TokenKind::Whitespace, start)
    }

    /// Lex a `//` line comment (not including the newline).
    fn lex_line_comment(&mut self, start: TextSize) -> Token {
        while self.peek_at(0).is_some_and(|ch| ch != '\n') {
            self.bump(1);
        }
        self.token(TokenKind::LineComment, start)
    }

    /// Find the end (exclusive) of a raw string starting at the current
    /// position (`r`), or `None` if it is unterminated.
    fn raw_string_end(&self) -> Option<TextSize> {
        let bytes = self.src.as_bytes();
        let mut idx = usize::from(self.pos) + 1; // skip 'r'
        // Banner raw strings are `r` + hashes + `"` ... `"` + hashes, e.g.
        // `r#"..."#` and `r####"..."####`. The opening quote comes AFTER the
        // hashes.
        let mut hashes = 0usize;
        while bytes.get(idx) == Some(&b'#') {
            idx += 1;
            hashes += 1;
        }
        if bytes.get(idx) != Some(&b'"') {
            return None;
        }
        idx += 1; // opening quote
        while idx < bytes.len() {
            if bytes[idx] == b'"' {
                let mut ahead = idx + 1;
                let mut matched = 0;
                while matched < hashes && bytes.get(ahead) == Some(&b'#') {
                    ahead += 1;
                    matched += 1;
                }
                if matched == hashes {
                    return Some(TextSize::try_from(ahead).expect("byte index fits in TextSize"));
                }
                idx = ahead;
                continue;
            }
            idx += 1; // UTF-8 continuation-safe enough: `"` and `#` are ASCII
        }
        None
    }

    /// Count plain identifier characters `[A-Za-z0-9_-]` at the current
    /// position (used for variable names and pragma contexts).
    fn plain_ident_count(&self) -> usize {
        let mut count = 0usize;
        while self
            .peek_at(count)
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            count += 1;
        }
        count
    }

    /// Count identifier characters `[A-Za-z0-9_.:-]` at the current position,
    /// allowing `/` when it continues an image reference (`a/b/c`).
    fn ident_char_count(&self) -> usize {
        let mut count = 0usize;
        loop {
            let c = self.peek_at(count);
            if c.is_some_and(is_ident_char) {
                count += 1;
                continue;
            }
            // `/` continues the word only between word characters.
            if c == Some('/') && count > 0 {
                let prev = self.peek_at(count - 1).expect("count > 0");
                let next = self.peek_at(count + 1);
                if is_image_sep(prev, next.unwrap_or(' ')) {
                    count += 1;
                    continue;
                }
            }
            break;
        }
        count
    }
}

fn is_ident_char(c: char) -> bool {
    // Mirrors the former PEST `identifier` rule: identifiers never contain
    // `:` (that is punctuation). Image references are lexed separately.
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
}

/// Whether `/` may continue the current word (an image reference such as
/// `rustl3rs/banner-rust-build`). Only valid between two word characters.
fn is_image_sep(prev: char, next: char) -> bool {
    prev.is_ascii_alphanumeric() && next.is_ascii_alphanumeric()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Concatenate token spans; losslessness means this equals the input.
    fn assert_lossless(src: &str, tokens: &[Token]) {
        let mut covered = 0usize;
        for token in tokens {
            assert_eq!(usize::from(token.range.start()), covered, "gap before {:?}", token.kind);
            covered = usize::from(token.range.end());
        }
        assert_eq!(covered, src.len(), "token stream does not cover input");
    }

    #[test]
    fn tokenization_is_lossless() {
        let src = "// a comment\n\
[tag: banner.io/owner=me]\n\
task unit-test(image: rustl3rs/banner-rust-build, execute: \"/bin/bash -c\") {\n\
    r\"#bash\n\
    echo \"// not a comment inside a raw string\"\n\
    \"#\n\
}\n\
let build_image = Image {\n\
    name=rancher/alpine-git:latest,\n\
    mount=[\n\
        ${src} => \"/source\",\n\
    ],\n\
    env=[FOO=\"bar\",]\n\
}\n\
import file://./single_task.ban\n\
pipeline test [unit-test!, {other, [nested]}]\n\
#pragma test assert(success);\n\
#pragma test\n\
assert_order(\n\
    pipeline_trigger(test),\n\
);\n\
#pragma end;\n";
        let tokens = Lexer::tokenize(src);
        assert_lossless(src, &tokens);
    }

    #[test]
    fn tokenizes_raw_strings_with_hashes() {
        // Banner raw string with 4 hashes whose interior contains a quote-hash.
        // Layout: r #### " echo "#hash" done " ####
        let src = [
            "r".to_string(),
            "####".to_string(), // 4 hashes
            "\"".to_string(),   // opening quote
            "echo ".to_string(),
            "\"#hash\"".to_string(), // interior contains "# and "
            " done".to_string(),
            "\"".to_string(),   // close quote
            "####".to_string(), // 4 closing hashes
        ]
        .concat();
        let tokens = Lexer::tokenize(&src);
        assert!(
            tokens.iter().any(|t| t.kind == TokenKind::RawString),
            "tokens: {tokens:?}"
        );
        assert_eq!(tokens[0].text(&src), src);
    }

    #[test]
    fn tokenizes_variables() {
        let src = "${build_image}";
        let tokens = Lexer::tokenize(src);
        for t in &tokens {
            eprintln!("{:?} {:?}", t.kind, t.text(src));
        }
        assert_eq!(tokens[0].kind, TokenKind::Variable);
        assert_eq!(tokens[0].text(src), "${build_image}");
    }

    #[test]
    fn tokenizes_words() {
        let tokens = Lexer::tokenize("task unit-test");
        assert_eq!(tokens[0].kind, TokenKind::Word);
        assert_eq!(tokens[0].text("task unit-test"), "task");
        assert_eq!(tokens[1].kind, TokenKind::Whitespace);
        assert_eq!(tokens[2].text("task unit-test"), "unit-test");
    }

    #[test]
    fn tokenizes_image_references() {
        // Outside an image position, `alpine` is a plain word.
        let tokens = Lexer::tokenize("alpine");
        assert_eq!(tokens[0].kind, TokenKind::Word);

        // After `image:`, the reference (including its tag) is one token.
        let src = "image: rustl3rs/banner-rust-build:latest";
        let tokens = Lexer::tokenize(src);
        let image = tokens
            .iter()
            .find(|t| t.kind == TokenKind::ImageIdentifier)
            .expect("image identifier token");
        assert_eq!(image.text(src), "rustl3rs/banner-rust-build:latest");
    }

    #[test]
    fn tokenizes_raw_string_in_task_block() {
        // The exact shape from can_parse_job_macro: a task whose block
        // contains a raw string with a comment and an inner quoted string.
        let src = "task unit-test(image: alpine, execute: \"/bin/sh -c\") {\n    r#\"\n    // this is a comment\n    echo -n \"testing!\"\n    \"#\n}\n";
        let tokens = Lexer::tokenize(src);
        // Lossless.
        let mut covered = 0usize;
        for t in &tokens {
            assert_eq!(usize::from(t.range.start()), covered);
            covered = usize::from(t.range.end());
        }
        assert_eq!(covered, src.len());
        // The block raw string must be one RawString token spanning the
        // whole r#"..."# including the inner quotes.
        let raws: Vec<_> = tokens
            .iter()
            .filter(|t| t.kind == TokenKind::RawString)
            .collect();
        assert_eq!(raws.len(), 1, "tokens: {tokens:?}");
        let text = raws[0].text(src);
        assert!(text.starts_with("r#\""), "got {text:?}");
        assert!(text.ends_with("\"#"), "got {text:?}");
    }

    #[test]
    fn dbg_exact() {
        let src = "\n                task unit-test(image: alpine, execute: \"/bin/sh -c\") {\n                    r#\"\n                    // this is a comment\n                    echo -n \"testing, testing, 1, 2, 3!\"\n                    \"#\n                }\n\n                pipeline test [\n                    unit-test!,\n                ]\n            ";
        let tokens = Lexer::tokenize(src);
        for (i, t) in tokens.iter().enumerate() {
            if i > 20 { break; }
            eprintln!("{i:?} {:?} {:?}", t.kind, t.text(src));
        }
    }

    #[test]
    fn tokenizes_import_uri() {
        let src = "import file://./single_task.ban\n";
        let tokens = Lexer::tokenize(src);
        assert_eq!(tokens[0].kind, TokenKind::Word);
        assert_eq!(tokens[0].text(src), "import");
    }

    #[test]
    fn tokenizes_multi_line_pragma() {
        let src = "#pragma test\nassert(success);\n#pragma end;";
        let tokens = Lexer::tokenize(src);
        assert_lossless(src, &tokens);
        assert_eq!(tokens[0].text(src), "#pragma");
    }

    #[test]
    fn unterminated_raw_string_is_an_error_token() {
        let tokens = Lexer::tokenize("r#\"unterminated");
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Error));
    }
}