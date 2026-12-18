//! The test runner: expands paths to `.ban` files, runs each through
//! [`TestEngine`], and reports the results. Shared by the `banner test` CLI
//! subcommand and any other consumer that wants a one-shot test run.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use owo_colors::OwoColorize;

use crate::{TestEngine, TestReport};

/// Run every test pragma in the given paths and print a report for each
/// pipeline. Returns the process exit code: [`ExitCode::SUCCESS`] only when
/// every report passed.
///
/// `quiet` suppresses the report for passing pipelines.
pub async fn run_tests(paths: &[PathBuf], quiet: bool) -> ExitCode {
    let files = expand_paths(paths);
    if files.is_empty() {
        eprintln!("error: no .ban files found in the given paths");
        return ExitCode::from(2);
    }

    let mut all_passed = true;
    for file in &files {
        match run_file(file).await {
            Ok(reports) => {
                for report in &reports {
                    if !report.passed() {
                        all_passed = false;
                    }
                    if !quiet || !report.passed() {
                        println!("{}", report.render());
                    }
                }
            }
            Err(e) => {
                all_passed = false;
                eprintln!("error running {}: {e:?}", file.display());
            }
        }
    }

    if all_passed {
        if !quiet {
            let msg = "\nAll test pipelines passed.";
            let msg = if crate::diagnostics::colour_enabled() {
                msg.fg_rgb::<85, 200, 120>().bold().to_string()
            } else {
                msg.to_string()
            };
            println!("{msg}");
        }
        ExitCode::SUCCESS
    } else {
        let msg = "\nSome test pipelines failed.";
        let msg = if crate::diagnostics::colour_enabled() {
            msg.fg_rgb::<230, 60, 60>().bold().to_string()
        } else {
            msg.to_string()
        };
        eprintln!("{msg}");
        ExitCode::FAILURE
    }
}

/// Expand each given path: a `.ban` file is used directly, a directory is
/// scanned for `*.ban` files (sorted for determinism).
fn expand_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for path in paths {
        if path.is_dir() {
            let mut dir_files: Vec<PathBuf> = std::fs::read_dir(path)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("ban"))
                .collect();
            dir_files.sort();
            files.extend(dir_files);
        } else if path.is_file() {
            files.push(path.clone());
        } else {
            eprintln!("warning: {} does not exist", path.display());
        }
    }
    files
}

async fn run_file(
    file: &Path,
) -> Result<Vec<TestReport>, Box<dyn std::error::Error + Send + Sync>> {
    let mut engine = TestEngine::new(file.to_path_buf()).await?;
    engine.start().await?;
    engine.run().await.map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e })
}