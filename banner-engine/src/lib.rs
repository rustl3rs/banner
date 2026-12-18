#![warn(clippy::pedantic)]

mod engine;
mod event_handler;
mod event_handlers;
mod events;
mod execution_status;
mod listen_for_events;
mod metadata;
mod pipeline;
mod pragma;
mod rune_engine;
mod select;
mod tasks;

// re-export
pub use crate::engine::*;
pub use crate::events::*;
pub use crate::execution_status::*;
pub use crate::listen_for_events::*;
pub use crate::metadata::*;
pub use crate::pipeline::*;
pub use crate::pragma::*;
pub use crate::select::*;
pub use crate::tasks::*;
pub use banner_parser::ast::{IdentifierListItem, JobSpecification, PipelineSpecification};

/// Parses a pipeline file's code, returning `Ok(())` when it is valid.
///
/// # Errors
///
/// Returns an error when the pipeline code cannot be parsed.
pub fn parse_file(code: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let parsed = banner_parser::parser::parse(code);
    if !parsed.is_ok() {
        return Err(format!("{:#?}", parsed.errors()).into());
    }
    banner_parser::ast::Pipeline::from_syntax(parsed.syntax(), code)
        .map(|_| ())
        .map_err(|errors| format!("{errors:#?}").into())
}

/// Parses pipeline source and returns the lossless syntax tree together with
/// any span-indexed parse errors, without building the typed AST.
///
/// This is the entry point for tooling that needs to render rich diagnostics
/// (e.g. `banner validate-pipeline`): the caller gets both the tree and the
/// [`banner_parser::parser::ParseError`] spans, and decides how to present
/// them.
#[must_use]
pub fn parse_pipeline(code: &str) -> banner_parser::parser::Parse {
    banner_parser::parser::parse(code)
}
