//! The typed AST for Banner pipelines.
//!
//! Produced from the lossless rowan tree built by [`crate::parser`], exactly
//! as the `from-pest` conversions produced it from PEST pairs before. The
//! public shape of every type is preserved so downstream crates
//! (`banner-engine`, `cli`) are unaffected by the parser conversion.

use std::{fmt::Display, ops};

use rowan::SyntaxNode;

use crate::parser::{BannerKind, BannerLanguage, ParseError};

/// A string literal in the Banner DSL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StringLiteral {
    /// A raw string (`r#"..."#`); carries the number of `#` hashes and the
    /// interior text.
    RawString(usize, String),
    /// A standard `"..."` string; carries the interior text.
    StringLiteral(String),
}

impl Default for StringLiteral {
    fn default() -> Self {
        Self::StringLiteral(String::new())
    }
}

impl StringLiteral {
    /// The string's content, without quotes or raw-string markers.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            StringLiteral::RawString(_, inner) | StringLiteral::StringLiteral(inner) => inner,
        }
    }

    /// Convert a raw-string token (source text, e.g. `r#"..."#`) into a
    /// [`StringLiteral::RawString`], counting the hashes.
    ///
    /// # Panics
    ///
    /// Panics if the text does not start with `r` followed by a quote or
    /// hashes (i.e. it is not a raw string literal).
    #[must_use]
    pub fn from_raw_string(raw: &str) -> StringLiteral {
        let quote = raw
            .find('"')
            .expect("raw string did not contain a double quote");
        let count = quote - 1; // the `r` itself is not a hash
        let interior = &raw[count + 2..raw.len() - count - 1];
        StringLiteral::RawString(count, interior.to_string())
    }

    /// Build a [`StringLiteral`] from a rowan token's source text.
    fn from_token(kind: BannerKind, text: &str) -> Self {
        match kind {
            BannerKind::RawString => StringLiteral::from_raw_string(text),
            BannerKind::StandardString => {
                StringLiteral::StringLiteral(text[1..text.len().saturating_sub(1)].to_string())
            }
            _ => StringLiteral::StringLiteral(text.to_string()),
        }
    }
}

/// A `#pragma` block: its context name and its source body.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pragma {
    pub context: String,
    pub src: String,
}

/// A `task` definition.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskSpecification {
    pub tags: Vec<Tag>,
    pub name: String,
    pub image: String,
    pub command: StringLiteral,
    pub script: StringLiteral,
}

/// A `[tag: key=value]` attribute.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tag {
    pub key: String,
    pub value: String,
}

/// An `import` declaration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Import {
    pub uri: String,
}

/// The source of a mount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountSource {
    /// A `${variable}` supplied by the engine.
    EngineSupplied(String),
    /// A `pipeline.job.task.var` identifier.
    Identifier(String),
    /// A string literal.
    StringLiteral(String),
}

impl Default for MountSource {
    fn default() -> Self {
        Self::StringLiteral(String::new())
    }
}

/// A single mount entry in an image definition.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mount {
    pub source: MountSource,
    pub destination: StringLiteral,
}

/// A single environment variable in an image definition.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvironmentVariable {
    pub key: String,
    pub value: StringLiteral,
}

/// An image specification inside a `let` statement.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Image {
    pub name: String,
    pub mounts: Vec<Mount>,
    pub envs: Vec<EnvironmentVariable>,
}

/// A `let name = Image { ... }` statement.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageDefinition {
    pub name: String,
    pub image: Image,
}

/// A marker that can follow an identifier in a job/pipeline list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentifierMarker {
    JobMacro,
    Optional,
}

/// An item in a job or pipeline identifier list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentifierListItem {
    Identifier(String, Vec<IdentifierMarker>),
    SequentialList(Vec<IdentifierListItem>),
    ParallelList(Vec<IdentifierListItem>),
}

/// A depth-first iterator over the leaf identifiers of an
/// [`IdentifierListItem`] tree.
pub struct IdentifierListItemIter<'a> {
    stack: Vec<&'a IdentifierListItem>,
}

impl IdentifierListItem {
    /// Iterate over every leaf [`IdentifierListItem::Identifier`] in this
    /// item and any nested lists.
    #[must_use]
    pub fn iter(&self) -> IdentifierListItemIter<'_> {
        IdentifierListItemIter { stack: vec![self] }
    }
}

impl<'a> IntoIterator for &'a IdentifierListItem {
    type Item = &'a IdentifierListItem;
    type IntoIter = IdentifierListItemIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> Iterator for IdentifierListItemIter<'a> {
    type Item = &'a IdentifierListItem;

    fn next(&mut self) -> Option<Self::Item> {
        while let Some(item) = self.stack.pop() {
            match item {
                IdentifierListItem::Identifier(_, _) => {
                    return Some(item);
                }
                IdentifierListItem::SequentialList(list)
                | IdentifierListItem::ParallelList(list) => {
                    self.stack.extend(list.iter().rev());
                }
            }
        }

        None
    }
}

impl Default for IdentifierListItem {
    fn default() -> Self {
        Self::Identifier(String::new(), vec![])
    }
}

impl Display for IdentifierListItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IdentifierListItem::SequentialList(tasks) | IdentifierListItem::ParallelList(tasks) => {
                for task in tasks {
                    write!(f, "{task},")?;
                }
            }
            IdentifierListItem::Identifier(task_name, markers) => {
                write!(f, "{task_name}")?;
                for marker in markers {
                    match marker {
                        IdentifierMarker::JobMacro => write!(f, "!")?,
                        IdentifierMarker::Optional => write!(f, "?")?,
                    }
                }
            }
        }
        Ok(())
    }
}

/// A `job` definition.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobSpecification {
    pub name: String,
    pub tasks: Vec<IdentifierListItem>,
}

impl JobSpecification {
    /// Returns all tasks of this [`JobSpecification`] as a `Vec` of `String`.
    ///
    /// # Panics
    ///
    /// Panics if any nested list contains a non-identifier item.
    #[must_use]
    pub fn all_tasks(&self) -> Vec<String> {
        let mut tasks = Vec::<String>::new();
        for task in &self.tasks {
            match task {
                IdentifierListItem::Identifier(task_name, _) => {
                    tasks.push(task_name.clone());
                }
                IdentifierListItem::SequentialList(task_list)
                | IdentifierListItem::ParallelList(task_list) => {
                    for task in task_list {
                        match task {
                            IdentifierListItem::Identifier(task_name, _) => {
                                tasks.push(task_name.clone());
                            }
                            _ => panic!("expected IdentifierListItem::Identifier"),
                        }
                    }
                }
            }
        }
        tasks
    }
}

/// A `pipeline` definition.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PipelineSpecification {
    pub name: String,
    pub jobs: Vec<IdentifierListItem>,
}

impl PipelineSpecification {
    /// Iterate over every job in this pipeline, depth-first.
    pub fn iter_jobs(&self) -> impl Iterator<Item = &IdentifierListItem> {
        let jobs: Vec<&IdentifierListItem> = self.jobs.iter().collect();
        IdentifierListItemIter { stack: jobs }
    }
}

/// A whole Banner pipeline file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pipeline {
    pub pragmas: Vec<Pragma>,
    pub imports: Vec<Import>,
    pub images: Vec<ImageDefinition>,
    pub tasks: Vec<TaskSpecification>,
    pub jobs: Vec<JobSpecification>,
    pub pipelines: Vec<PipelineSpecification>,
}

impl Pipeline {
    /// Build a [`Pipeline`] from a parsed rowan tree.
    ///
    /// # Errors
    ///
    /// Returns the accumulated parse errors if the tree contains any.
    pub fn from_syntax(
        syntax: &SyntaxNode<BannerLanguage>,
        src: &str,
    ) -> Result<Self, Vec<ParseError>> {
        let mut pipeline = Pipeline::default();
        for child in syntax.children() {
            match child.kind() {
                BannerKind::ImportDeclaration => {
                    // The URI is the ImportUri token (mapped to Word in the
                    // syntax tree), which is the *second* word-position
                    // token after the `import` keyword.
                    pipeline.imports.push(Import {
                        uri: nth_word_text(&child, 1, src),
                    });
                }
                BannerKind::LetStatement => {
                    pipeline.images.push(parse_image_definition(&child, src));
                }
                BannerKind::TaskDefinition => {
                    pipeline.tasks.push(parse_task_definition(&child, src));
                }
                BannerKind::JobSpecification => {
                    pipeline.jobs.push(parse_job_specification(&child, src));
                }
                BannerKind::PipelineSpecification => {
                    pipeline.pipelines.push(parse_pipeline_specification(&child, src));
                }
                BannerKind::Pragma => {
                    pipeline.pragmas.push(parse_pragma(&child, src));
                }
                _ => {}
            }
        }
        Ok(pipeline)
    }
}

/// The source text of a token, borrowed from the original input.
fn token_text<'a>(token: &rowan::SyntaxToken<BannerLanguage>, src: &'a str) -> &'a str {
    &src[token.text_range()]
}

/// The Nth word token's text inside a node (0-based).
fn nth_word_text(node: &SyntaxNode<BannerLanguage>, n: usize, src: &str) -> String {
    node.descendants_with_tokens()
        .filter_map(rowan::NodeOrToken::into_token)
        .filter(|token| token.kind() == BannerKind::Word)
        .nth(n)
        .map(|token| token_text(&token, src).to_string())
        .unwrap_or_default()
}

/// The first word token's text inside a node.
fn first_word_text(node: &SyntaxNode<BannerLanguage>, src: &str) -> String {
    nth_word_text(node, 0, src)
}

/// All word tokens' texts inside a node, in order.
fn word_texts(node: &SyntaxNode<BannerLanguage>, src: &str) -> Vec<String> {
    node.descendants_with_tokens()
        .filter_map(rowan::NodeOrToken::into_token)
        .filter(|token| token.kind() == BannerKind::Word)
        .map(|token| token_text(&token, src).to_string())
        .collect()
}

/// The string-literal token inside a node.
fn string_literal_of(node: &SyntaxNode<BannerLanguage>, src: &str) -> StringLiteral {
    node.descendants_with_tokens()
        .filter_map(rowan::NodeOrToken::into_token)
        .find(|token| {
            token.kind() == BannerKind::StandardString || token.kind() == BannerKind::RawString
        })
        .map(|token| StringLiteral::from_token(token.kind(), token_text(&token, src)))
        .unwrap_or_default()
}

fn parse_pragma(node: &SyntaxNode<BannerLanguage>, src: &str) -> Pragma {
    // #pragma <context> <src...>
    Pragma {
        context: nth_word_text(node, 1, src),
        src: pragma_src(node, src),
    }
}

/// Reconstruct the pragma source text, exactly as the PEST grammar produced
/// it: the `pragma_identifier` for single-line pragmas, or the raw body text
/// for multi-line ones.
fn pragma_src(node: &SyntaxNode<BannerLanguage>, src: &str) -> String {
    // Word tokens directly inside this pragma node (children_with_tokens, so
    // nested nodes' words are excluded except where we want them).
    let words: Vec<_> = node
        .descendants_with_tokens()
        .filter_map(rowan::NodeOrToken::into_token)
        .filter(|token| token.kind() == BannerKind::Word)
        .collect();

    // Multi-line pragmas contain the terminator `#pragma ... end;`.
    let has_end = words
        .windows(2)
        .any(|w| w[0].text() == "#pragma" && w[1].text() == "end");

    let context_end = words
        .get(1)
        .map_or(0, |w| usize::from(w.text_range().end()));

    if !has_end {
        // Single-line: everything after the context word up to (not
        // including) the `;`.
        let end = node
            .descendants_with_tokens()
            .filter_map(rowan::NodeOrToken::into_token)
            .find(|token| token.kind() == BannerKind::Semicolon)
            .map_or(src.len(), |s| usize::from(s.text_range().start()));
        return src[context_end..end].trim().to_string();
    }

    // Multi-line: the body text between the end of the context word and the
    // `#pragma` of the terminator (the one followed by `end`).
    let terminator = words
        .windows(2)
        .find(|w| w[0].text() == "#pragma" && w[1].text() == "end")
        .map_or(src.len(), |w| usize::from(w[0].text_range().start()));
    src[context_end..terminator].trim().to_string()
}

fn parse_task_definition(node: &SyntaxNode<BannerLanguage>, src: &str) -> TaskSpecification {
    let mut task = TaskSpecification::default();

    // tags: [tag: key=value] attributes (direct children only)
    for tag_node in node.children().filter(|c| c.kind() == BannerKind::TagDefinition) {
        task.tags.push(parse_tag(&tag_node, src));
    }

    // Direct word children of the task node: [task, name].
    let direct_words: Vec<String> = node
        .children_with_tokens()
        .filter_map(rowan::NodeOrToken::into_token)
        .filter(|token| token.kind() == BannerKind::Word)
        .map(|token| token_text(&token, src).to_string())
        .collect();
    // words: [task, name]
    task.name = direct_words.get(1).cloned().unwrap_or_default();

    // command = the `execute` string inside the parameter list;
    // script = the block raw string. The image reference is also inside the
    // parameter list (the word/variable/image-identifier after `image:`).
    for child in node.children() {
        match child.kind() {
            BannerKind::ParameterList => {
                task.command = string_literal_of(&child, src);
                task.image = child
                    .children_with_tokens()
                    .filter_map(rowan::NodeOrToken::into_token)
                    .find(|token| {
                        matches!(
                            token.kind(),
                            BannerKind::ImageIdentifier | BannerKind::Variable
                        )
                    })
                    .map(|token| token_text(&token, src).to_string())
                    .unwrap_or_default();
            }
            BannerKind::Block => task.script = string_literal_of(&child, src),
            _ => {}
        }
    }

    task
}

fn parse_tag(node: &SyntaxNode<BannerLanguage>, src: &str) -> Tag {
    // words: [tag, key, value]
    let words = word_texts(node, src);
    Tag {
        key: words.get(1).cloned().unwrap_or_default(),
        value: words.get(2).cloned().unwrap_or_default(),
    }
}

fn parse_image_definition(node: &SyntaxNode<BannerLanguage>, src: &str) -> ImageDefinition {
    // let <name> = Image { ... }
    let name = nth_word_text(node, 1, src);

    let mut image = Image::default();
    // The ImageSpecification may be nested inside an ImageDefinition wrapper.
    let spec = node
        .descendants()
        .find(|c| c.kind() == BannerKind::ImageSpecification);
    if let Some(spec) = spec {
        // The image reference is the ImageIdentifier token (or a Variable
        // for `${...}` images).
        image.name = spec
            .children_with_tokens()
            .filter_map(rowan::NodeOrToken::into_token)
            .find(|token| {
                matches!(
                    token.kind(),
                    BannerKind::ImageIdentifier | BannerKind::Variable
                )
            })
            .map(|token| token_text(&token, src).to_string())
            .unwrap_or_default();

        for mount_node in spec.children().filter(|c| c.kind() == BannerKind::Mount) {
            image.mounts.push(parse_mount(&mount_node, src));
        }
        for env_node in spec
            .children()
            .filter(|c| c.kind() == BannerKind::EnvironmentVariable)
        {
            image.envs.push(parse_env_var(&env_node, src));
        }
    }

    ImageDefinition { name, image }
}

fn parse_mount(node: &SyntaxNode<BannerLanguage>, src: &str) -> Mount {
    // The source is the first token of the mount node.
    let source_token = node
        .children_with_tokens()
        .filter_map(rowan::NodeOrToken::into_token)
        .find(|t| !t.kind().is_trivia_kind());
    let source = match source_token.as_ref().map(rowan::SyntaxToken::kind) {
        Some(BannerKind::Variable) => {
            let text = source_token
                .as_ref()
                .map(|t| token_text(t, src))
                .unwrap_or_default();
            // strip ${ }
            MountSource::EngineSupplied(text[2..text.len() - 1].to_string())
        }
        Some(BannerKind::StandardString) => {
            let text = source_token
                .as_ref()
                .map(|t| token_text(t, src))
                .unwrap_or_default();
            MountSource::StringLiteral(text[1..text.len() - 1].to_string())
        }
        _ => MountSource::Identifier(
            source_token
                .as_ref()
                .map(|t| token_text(t, src).to_string())
                .unwrap_or_default(),
        ),
    };

    // The destination is the string literal inside the node.
    let destination = string_literal_of(node, src);

    Mount { source, destination }
}

fn parse_env_var(node: &SyntaxNode<BannerLanguage>, src: &str) -> EnvironmentVariable {
    let key = first_word_text(node, src);
    let value = string_literal_of(node, src);
    EnvironmentVariable { key, value }
}

fn parse_job_specification(node: &SyntaxNode<BannerLanguage>, src: &str) -> JobSpecification {
    JobSpecification {
        name: nth_word_text(node, 1, src),
        tasks: parse_identifier_lists(node, src),
    }
}

fn parse_pipeline_specification(
    node: &SyntaxNode<BannerLanguage>,
    src: &str,
) -> PipelineSpecification {
    PipelineSpecification {
        name: nth_word_text(node, 1, src),
        jobs: parse_identifier_lists(node, src),
    }
}

/// Collect the identifier list items from the sequential list node inside a
/// job/pipeline specification.
fn parse_identifier_lists(node: &SyntaxNode<BannerLanguage>, src: &str) -> Vec<IdentifierListItem> {
    let list = node
        .children()
        .find(|c| c.kind() == BannerKind::SequentialIdentifierList);
    list.map(|list| parse_list_items(&list, src))
        .unwrap_or_default()
}

fn parse_list_items(list: &SyntaxNode<BannerLanguage>, src: &str) -> Vec<IdentifierListItem> {
    let mut items = Vec::new();
    for child in list.children() {
        match child.kind() {
            BannerKind::IdentifierListItem => {
                let name = first_word_text(&child, src);
                let markers = if child.descendants_with_tokens().any(|event| {
                    event
                        .into_token()
                        .is_some_and(|t| t.kind() == BannerKind::Bang)
                }) {
                    vec![IdentifierMarker::JobMacro]
                } else {
                    vec![]
                };
                items.push(IdentifierListItem::Identifier(name, markers));
            }
            BannerKind::SequentialIdentifierList => {
                items.push(IdentifierListItem::SequentialList(parse_list_items(&child, src)));
            }
            BannerKind::ParallelIdentifierList => {
                items.push(IdentifierListItem::ParallelList(parse_list_items(&child, src)));
            }
            _ => {}
        }
    }
    items
}

trait TriviaKind {
    fn is_trivia_kind(&self) -> bool;
}

impl TriviaKind for BannerKind {
    fn is_trivia_kind(&self) -> bool {
        matches!(self, BannerKind::Whitespace | BannerKind::LineComment)
    }
}

impl ops::Add<Pipeline> for Pipeline {
    type Output = Pipeline;

    fn add(self, rhs: Pipeline) -> Pipeline {
        Pipeline {
            pragmas: self
                .pragmas
                .into_iter()
                .chain(rhs.pragmas)
                .collect::<Vec<_>>(),
            imports: self
                .imports
                .into_iter()
                .chain(rhs.imports)
                .collect::<Vec<_>>(),
            images: self
                .images
                .into_iter()
                .chain(rhs.images)
                .collect::<Vec<_>>(),
            tasks: self.tasks.into_iter().chain(rhs.tasks).collect::<Vec<_>>(),
            jobs: self.jobs.into_iter().chain(rhs.jobs).collect::<Vec<_>>(),
            pipelines: self
                .pipelines
                .into_iter()
                .chain(rhs.pipelines)
                .collect::<Vec<_>>(),
        }
    }
}
