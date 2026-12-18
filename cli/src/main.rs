#![warn(clippy::pedantic)]

use std::{error::Error, fs, path::PathBuf, process, sync::Arc};

use banner_engine::{parse_pipeline, start, Engine, PragmasBuilder};
use clap::{Parser, Subcommand};
use local_engine::LocalEngine;
use log::{self, LevelFilter};
use std::process::ExitCode;
use test_engine::diagnostics::{render_diagnostic_auto, SourceDiagnostic};
use tokio::sync::broadcast;
use tui_logger::{self, init_logger, set_default_level, set_level_for_target, set_log_file};
use ui::terminal::create_terminal_ui;

mod ui;

/// The Banner CLI
#[derive(Parser)]
#[command(author, version, about, long_about = None)]
#[command(propagate_version = true)]
struct Args {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Clone, Debug)]
enum Commands {
    /// Runs the pipeline locally
    Local { file: PathBuf },
    /// Not yet implemented
    Remote {},
    /// Validates the pipeline so it can be checked without trying to load it.
    #[command(verbatim_doc_comment, visible_alias = "vp")]
    ValidatePipeline { file: PathBuf },
    /// Loads a pipeline into the local engine and the prints the internal respresentation of it.
    /// This is useful for debugging pipelines.
    /// The output consists of
    ///  * Tasks; and their tags, inputs, outputs, and dependencies
    ///  * EventHandlers; identifying the events they listen for.
    #[command(verbatim_doc_comment, visible_aliases = ["pp", "print-pipeline"])]
    PipelineRepresentation { file: PathBuf },
    /// Runs the `#pragma test` blocks of the given pipeline files (or every
    /// `.ban` file in the given directories) and reports the results.
    #[command(verbatim_doc_comment, visible_alias = "t")]
    Test {
        /// Pipeline files or directories to test. Defaults to ./test-pipelines
        /// when omitted.
        #[arg(default_value = "./test-pipelines")]
        paths: Vec<PathBuf>,
        /// Only print reports for failing pipelines.
        #[arg(short, long)]
        quiet: bool,
    },
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    // The `test` subcommand is a batch runner: it does not enter the
    // interactive orchestrator, so handle it up front and exit with its own
    // status code.
    let args = Args::parse();
    if let Commands::Test { paths, quiet } = args.command {
        init_logging();
        let code = test_engine::run_tests(&paths, quiet).await;
        // ExitCode is a NewType over the raw status; map it to an i32.
        let status: i32 = if code == ExitCode::SUCCESS {
            0
        } else if code == ExitCode::FAILURE {
            1
        } else {
            2
        };
        process::exit(status);
    }

    println!("Starting Banner CLI...");

    // install global collector configured based on RUST_LOG env var.
    // Set max_log_level to Trace
    init_logger(LevelFilter::Trace)?;

    // Set default level for unknown targets to Trace
    set_default_level(LevelFilter::Off);
    let log_level = match std::env::var("RUST_LOG") {
        Ok(level) => level.parse::<LevelFilter>()?,
        Err(_) => LevelFilter::Info,
    };
    set_level_for_target("task_log", log_level);
    set_level_for_target("event_log", log_level);

    match execute_command(args.command).await {
        Ok(result) => match result {
            Some(engine) => {
                log::info!(target: "task_log", "Starting orchestrator");
                println!("Starting orchestrator...");

                log::info!(target: "task_log", "Log level set to: {log_level}");
                let log_file = format!("{}/banner.log", engine.get_state_dir().to_str().unwrap());
                let _ = set_log_file(&log_file); // should probably handle the error that this could produce.
                log::debug!(target: "task_log", "Creating channels");
                let (tx, rx) = broadcast::channel(100);

                let engine: Arc<dyn Engine + Send + Sync> = Arc::new(engine);
                let se = engine.clone();

                tokio::select! {
                    _ = start(&se, rx, tx.clone()) => {},
                    _ = create_terminal_ui(&engine, tx.clone()) => {}
                };

                log::info!(target: "task_log", "Exiting orchestrator");
                Ok(())
            }
            None => Ok(()),
        },
        Err(e) => {
            eprintln!("{e}");
            process::exit(1);
        }
    }
}

async fn execute_command(command: Commands) -> Result<Option<LocalEngine>, Box<dyn Error + Send + Sync>> {
    match command {
        Commands::Local { file } => match execute_pipeline(file).await {
            Ok(engine) => Ok(engine),
            Err(e) => {
                eprintln!("{e}");
                Err(e)
            }
        },
        Commands::Remote {} => {
            log::info!("Hello World!");
            Ok(None)
        }
        Commands::ValidatePipeline { file } => {
            let name = file.display().to_string();
            let code = fs::read_to_string(&file)
                .map_err(|e| format!("Could not read `{name}`: {e}"))?;
            let parsed = parse_pipeline(&code);
            if parsed.is_ok() {
                println!("Pipeline validated successfully! 👍🏽 🎉 ✅");
                return Ok(None);
            }

            // Render one rustc-style diagnostic per parse error, pointing at
            // the offending token in the original source.
            let mut out = String::new();
            for error in parsed.errors() {
                let diag = SourceDiagnostic::new(
                    &name,
                    &code,
                    &error.message,
                    usize::from(error.range.start())..usize::from(error.range.end()),
                    error.help.clone(),
                    error.suggestion.clone(),
                );
                out.push_str(&render_diagnostic_auto(&diag));
                out.push('\n');
            }
            let count = parsed.errors().len();
            let plural = if count == 1 { "" } else { "s" };
            eprint!("{out}error: could not validate `{name}`: {count} problem{plural} found\n");
            // Signal failure without re-printing via the Box<dyn Error> path.
            process::exit(1);
        }
        Commands::PipelineRepresentation { file } => {
            let mut engine = LocalEngine::new();
            engine
                .with_pipeline_from_file(file, PragmasBuilder::new().register_context("local"))
                .await?;
            let pipeline = engine.get_pipelines()[0];
            println!("{pipeline:#?}");
            Ok(None)
        }
        Commands::Test { .. } => {
            // handled in main before the orchestrator starts
            Ok(None)
        }
    }
}

/// Install a stderr logger driven by `RUST_LOG` (default `warn`) so engine
/// and task logs can be inspected when debugging. Used by the batch `test`
/// subcommand, which does not start the interactive TUI logger.
fn init_logging() {
    env_logger::Builder::new()
        .parse_env(env_logger::Env::default().default_filter_or("warn"))
        .format_timestamp_millis()
        .init();
}

async fn execute_pipeline(
    filepath: PathBuf,
) -> Result<Option<LocalEngine>, Box<dyn Error + Send + Sync>> {
    println!("Loading pipeline from file: {filepath:?}");
    log::info!(target: "task_log", "Starting pipeline");
    let mut engine = LocalEngine::new();
    engine
        .with_pipeline_from_file(filepath, PragmasBuilder::new().register_context("local"))
        .await?;

    log::info!(target: "task_log", "Confirming requirements");
    println!("Confirming requirements...");
    engine.confirm_requirements().await?;

    log::info!(target: "task_log", "Prefetching Docker images");
    println!("Prefetching Docker images...");
    engine.prefetch_docker_images().await?;

    Ok(Some(engine))
}
