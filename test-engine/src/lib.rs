#![warn(clippy::pedantic)]

pub mod diagnostics;
mod engine;
mod lexer;
mod parse;
mod runner;

pub use diagnostics::{
    colour_enabled, render_all, render_diagnostic, render_diagnostic_auto, PragmaDiagnostic,
    PragmaParseFailure, SourceDiagnostic,
};
pub use engine::{
    AssertionReport, AssertionResult, TestEngine, TestReport, TriggerReport, TriggerResult,
};
pub use lexer::{Lexer, Token, TokenKind};
pub use parse::{parse, parse_pragmas, to_ast, Parse, PragmasAst, Statement, Trigger};
pub use runner::run_tests;