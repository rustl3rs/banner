#![warn(clippy::pedantic)]

use std::{
    error::Error, fs, io::Write, path::{Path, PathBuf}, process, sync::Arc, time::Duration,
};

use banner_engine::{
    parse_pipeline, start, Engine, Event, EventType, Metadata, PragmasBuilder, SystemEventResult,
    SystemEventScope, SystemEventType, JOB_TAG, PIPELINE_TAG, TASK_TAG,
};
use clap::{Parser, Subcommand};
use owo_colors::OwoColorize;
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
    /// Runs the pipeline in the interactive terminal UI.
    Tui { file: PathBuf },
    /// Runs the pipeline locally as a plain CLI: no TUI, output goes to
    /// stdout/stderr and the process exits with the pipeline's result.
    /// Handy for scripting and agentic use.
    #[command(verbatim_doc_comment)]
    Local {
        file: PathBuf,
        /// How many seconds to wait for the pipeline to finish before
        /// giving up. Defaults to 600.
        #[arg(long, default_value_t = DEFAULT_LOCAL_TIMEOUT_SECS)]
        timeout: u64,
    },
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

/// The default number of seconds the CLI-only `local` subcommand waits for
/// a pipeline to finish before giving up.
const DEFAULT_LOCAL_TIMEOUT_SECS: u64 = 600;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args = Args::parse();

    // Batch subcommands never enter the interactive orchestrator; handle
    // them up front and exit with their own status code.
    let command = args.command.clone();
    if let Some(status) = run_batch_command(command).await {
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
        Ok(engine) => {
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
        Err(e) => {
            eprintln!("{e}");
            process::exit(1);
        }
    }
}

/// Run a batch subcommand (one that never enters the interactive TUI).
/// Returns the process exit status, or `None` for commands that need the
/// interactive orchestrator.
async fn run_batch_command(command: Commands) -> Option<i32> {
    match command {
        Commands::Local { file, timeout } => {
            init_local_logging();
            match run_local(file, Duration::from_secs(timeout)).await {
                Ok(true) => Some(0),
                Ok(false) => Some(1),
                Err(e) => {
                    eprintln!("{e}");
                    Some(2)
                }
            }
        }
        Commands::Test { paths, quiet } => {
            init_logging();
            let code = test_engine::run_tests(&paths, quiet).await;
            // ExitCode is a NewType over the raw status; map it to an i32.
            Some(if code == ExitCode::SUCCESS {
                0
            } else if code == ExitCode::FAILURE {
                1
            } else {
                2
            })
        }
        Commands::ValidatePipeline { file } => {
            init_logging();
            Some(validate_pipeline(&file))
        }
        Commands::PipelineRepresentation { file } => {
            init_logging();
            match print_pipeline_representation(file).await {
                Ok(()) => Some(0),
                Err(e) => {
                    eprintln!("{e}");
                    Some(1)
                }
            }
        }
        Commands::Tui { .. } | Commands::Remote {} => None,
    }
}

/// The interactive command: load the pipeline and return the engine for the
/// orchestrator and TUI to drive.
async fn execute_command(command: Commands) -> Result<LocalEngine, Box<dyn Error + Send + Sync>> {
    match command {
        Commands::Tui { file } => execute_pipeline(file).await,
        Commands::Remote {} => {
            log::info!("Hello World!");
            Err("Remote is not yet implemented".into())
        }
        _ => unreachable!("batch commands are handled by run_batch_command"),
    }
}

/// Validate the pipeline at `file`, printing rustc-style diagnostics for any
/// parse errors. Returns the process exit status.
fn validate_pipeline(file: &Path) -> i32 {
    let name = file.display().to_string();
    let code = match fs::read_to_string(file) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: could not read `{name}`: {e}");
            return 1;
        }
    };
    let parsed = parse_pipeline(&code);
    if parsed.is_ok() {
        println!("Pipeline validated successfully! 👍🏽 🎉 ✅");
        return 0;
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
    1
}

/// Load the pipeline at `file` and print its internal representation.
/// Useful for debugging pipelines.
async fn print_pipeline_representation(
    file: PathBuf,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let mut engine = LocalEngine::new();
    engine
        .with_pipeline_from_file(file, PragmasBuilder::new().register_context("local"))
        .await?;
    let pipeline = engine.get_pipelines()[0];
    println!("{pipeline:#?}");
    Ok(())
}

/// Install a stderr logger driven by `RUST_LOG` (default `warn`) so engine
/// and task logs can be inspected when debugging. Used by the batch
/// subcommands, which do not start the interactive TUI logger.
fn init_logging() {
    env_logger::Builder::new()
        .parse_env(env_logger::Env::default().default_filter_or("warn"))
        .format_timestamp_millis()
        .init();
}

/// Install the logger used by the CLI-only `local` subcommand.
///
/// Container output is logged by the engine under the `task_output` target
/// and is routed to stdout as raw lines, so task output stays clean for
/// scripting and agentic use. Everything else (engine logs) goes to stderr
/// with timestamps, driven by `RUST_LOG` (default `warn`).
fn init_local_logging() {
    let router = LocalOutputRouter {
        task_output: env_logger::Builder::new()
            .filter_module("task_output", log::LevelFilter::Info)
            .filter(None, log::LevelFilter::Off)
            .target(env_logger::Target::Stdout)
            // Indent task output to the depth of the currently executing
            // pipeline/job/task, matching the progress lines.
            .format(|f, record| {
                let depth = progress_depth();
                write!(f, "{}", " ".repeat(depth * 2))?;
                writeln!(f, "{}", record.args())
            })
            .build(),
        engine: env_logger::Builder::new()
            .parse_filters(&std::env::var("RUST_LOG").unwrap_or_else(|_| "warn".to_string()))
            .target(env_logger::Target::Stderr)
            // Indent engine log lines to the depth of the currently
            // executing pipeline/job/task, so they line up with the
            // progress lines printed by `print_progress`.
            .format(|f, record| {
                let depth = progress_depth();
                write!(f, "{}", " ".repeat(depth * 2))?;
                writeln!(f, "{} {}", record.level(), record.args())
            })
            .build(),
    };
    // The router accepts everything; the per-target loggers do the filtering.
    log::set_max_level(log::LevelFilter::Trace);
    log::set_boxed_logger(Box::new(router)).ok();
}

/// Routes `task_output` log records to a stdout logger and everything else
/// to a stderr logger. Only one global logger can be installed, so task
/// output and engine logs are separated inside a single `log::Log` impl.
struct LocalOutputRouter {
    task_output: env_logger::Logger,
    engine: env_logger::Logger,
}

impl log::Log for LocalOutputRouter {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.target() == "task_output" || self.engine.enabled(metadata)
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        if record.target() == "task_output" {
            self.task_output.log(record);
        } else {
            self.engine.log(record);
        }
    }

    fn flush(&self) {
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
    }
}

/// Run the pipeline at `file` to completion without the TUI.
///
/// Logs from the engine (targets `task_log` and `event_log`) go to stderr and
/// task output to stdout. Returns `Ok(true)` when the pipeline reports
/// success, `Ok(false)` when it reports any other terminal outcome, or an
/// error when the pipeline cannot be loaded or does not finish within
/// `timeout`.
async fn run_local(
    file: PathBuf,
    timeout: Duration,
) -> Result<bool, Box<dyn Error + Send + Sync>> {
    let (tx, channel_rx) = broadcast::channel(100);

    log::info!(target: "task_log", "Loading pipeline from file: {}", file.display());
    let mut engine = LocalEngine::new();
    engine
        .with_pipeline_from_file(file, PragmasBuilder::new().register_context("local"))
        .await?;
    engine.confirm_requirements().await?;
    engine.prefetch_docker_images().await?;
    engine.initialise().await?;

    let pipeline_name = engine
        .get_pipelines()
        .first()
        .map(|p| p.name.clone())
        .ok_or("pipeline file did not define any pipelines")?;

    log::info!(target: "task_log", "Starting event loop");
    let engine: Arc<dyn Engine + Send + Sync> = Arc::new(engine);
    let se = engine.clone();
    // Observe events on our own subscription, so the event loop keeps the
    // channel's own receiver. Subscribe before cloning `tx` into the loop task.
    let mut rx = tx.subscribe();
    let tx_for_loop = tx.clone();
    let event_loop = tokio::spawn(async move {
        if let Err(e) = start(&se, channel_rx, tx_for_loop).await {
            log::error!(target: "task_log", "event loop failed: {e:?}");
        }
    });

    // Trigger the pipeline after we are subscribed, so we cannot miss the
    // Done event.
    log::info!(target: "task_log", "Triggering pipeline: {pipeline_name}");
    Event::new_builder(EventType::System(SystemEventType::Trigger(SystemEventScope::Pipeline)))
        .with_pipeline_name(&pipeline_name)
        .send_from(&tx);

    let outcome = tokio::time::timeout(timeout, async {
        loop {
            match rx.recv().await {
                Ok(event) => {
                    print_progress(&event);
                    if let EventType::System(SystemEventType::Done(SystemEventScope::Pipeline, result)) =
                        event.get_type()
                    {
                        break result;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break SystemEventResult::Failed,
                Err(broadcast::error::RecvError::Lagged(_)) => {}
            }
        }
    })
    .await;

    let result = if let Ok(result) = outcome {
        log::info!(target: "task_log", "Pipeline finished: {result:?}");
        result == SystemEventResult::Success
    } else {
        log::error!(
            target: "task_log",
            "Pipeline did not finish within {}s",
            timeout.as_secs()
        );
        false
    };

    event_loop.abort();
    Ok(result)
}

// Tracks how deep the current pipeline/job/task execution is, so engine log
// records can be indented to line up with the progress lines. An atomic
// because log records are emitted from the event loop and from spawned
// task-handler threads alike.
static PROGRESS_DEPTH: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn set_progress_depth(depth: usize) {
    PROGRESS_DEPTH.store(depth, std::sync::atomic::Ordering::Relaxed);
}

fn progress_depth() -> usize {
    PROGRESS_DEPTH.load(std::sync::atomic::Ordering::Relaxed)
}

/// Print a one-line progress message to stderr for pipeline/job/task system
/// events, so `banner local` shows what is executing without needing
/// `RUST_LOG`. Task output itself stays on stdout. Engine log records are
/// indented to the current depth by [`LocalOutputRouter`].
///
/// Names are colour-coded when stderr supports colour: pipelines cyan, jobs
/// yellow, tasks green. Marks are green for success, red otherwise.
fn print_progress(event: &Event) {
    let tag_value = |key: &str| {
        event
            .metadata()
            .iter()
            .find(|md| md.key() == key)
            .map(Metadata::value)
    };
    let pipeline = tag_value(PIPELINE_TAG);
    let job = tag_value(JOB_TAG);
    let task = tag_value(TASK_TAG);

    match event.get_type() {
        EventType::System(SystemEventType::Trigger(SystemEventScope::Pipeline)) => {
            if let Some(p) = pipeline {
                eprintln!(
                    "{} {}",
                    colour("▶".cyan()),
                    colour(format!("pipeline {p}").cyan())
                );
                set_progress_depth(1);
            }
        }
        EventType::System(SystemEventType::Trigger(SystemEventScope::Job)) => {
            match (pipeline, job) {
                (Some(p), Some(j)) => eprintln!(
                    "  {} {}",
                    colour("▶".yellow()),
                    colour(format!("job {p}/{j}").yellow())
                ),
                (Some(p), None) => eprintln!(
                    "  {} {}",
                    colour("▶".yellow()),
                    colour(format!("job {p}").yellow())
                ),
                _ => {}
            }
            set_progress_depth(2);
        }
        EventType::System(SystemEventType::Trigger(SystemEventScope::Task)) => {
            match (pipeline, job, task) {
                (Some(p), Some(j), Some(t)) => eprintln!(
                    "    {} {}",
                    colour("▶".green()),
                    colour(format!("task {p}/{j}/{t}").green())
                ),
                (Some(p), Some(j), None) => eprintln!(
                    "    {} {}",
                    colour("▶".green()),
                    colour(format!("task {p}/{j}").green())
                ),
                _ => {}
            }
            set_progress_depth(3);
        }
        EventType::System(SystemEventType::Done(SystemEventScope::Task, result)) => {
            if let (Some(p), Some(j), Some(t)) = (pipeline, job, task) {
                eprintln!(
                    "    {} {} {p}/{j}/{t}: {}",
                    colour(result_mark(result)),
                    colour(kind("task", result)),
                    colour(result_label(result))
                );
            }
            set_progress_depth(2);
        }
        EventType::System(SystemEventType::Done(SystemEventScope::Job, result)) => {
            if let (Some(p), Some(j)) = (pipeline, job) {
                eprintln!(
                    "  {} {} {p}/{j}: {}",
                    colour(result_mark(result)),
                    colour(kind("job", result)),
                    colour(result_label(result))
                );
            }
            set_progress_depth(1);
        }
        EventType::System(SystemEventType::Done(SystemEventScope::Pipeline, result)) => {
            if let Some(p) = pipeline {
                eprintln!(
                    "{} {} {p}: {}",
                    colour(result_mark(result)),
                    colour(kind("pipeline", result)),
                    colour(result_label(result))
                );
            }
            set_progress_depth(0);
        }
        _ => {}
    }
}

/// ✓ for success, ✗ for anything else, coloured green/red when supported.
fn result_mark(result: SystemEventResult) -> String {
    match result {
        SystemEventResult::Success => "✓".green().to_string(),
        _ => "✗".red().to_string(),
    }
}

/// The result as a short coloured label.
fn result_label(result: SystemEventResult) -> String {
    match result {
        SystemEventResult::Success => "Success".green().to_string(),
        SystemEventResult::Failed => "Failed".red().to_string(),
        SystemEventResult::Aborted => "Aborted".yellow().to_string(),
        SystemEventResult::Errored => "Errored".red().to_string(),
    }
}

/// Colour the kind word (`pipeline`/`job`/`task`) by outcome, so a failure
/// reads red even at a glance.
fn kind(kind: &str, result: SystemEventResult) -> String {
    match result {
        SystemEventResult::Success => kind.green().to_string(),
        _ => kind.red().to_string(),
    }
}

/// Whether `banner local` should colourise its progress output.
///
/// Colour only when stderr is a terminal and the user has not asked for
/// plain output via `NO_COLOR`. `FORCE_COLOR` (non-empty, not "0") forces
/// colour on regardless.
fn colour_enabled() -> bool {
    if let Ok(v) = std::env::var("FORCE_COLOR") {
        if !v.is_empty() && v != "0" {
            return true;
        }
    }
    if let Ok(v) = std::env::var("NO_COLOR") {
        if !v.is_empty() && v != "0" {
            return false;
        }
    }
    std::io::IsTerminal::is_terminal(&std::io::stderr())
}

thread_local! {
    static COLOUR: bool = colour_enabled();
}

/// Render a styled value, dropping the escape codes when colour is off, so
/// piped/agentic output stays clean.
fn colour<D: std::fmt::Display>(value: D) -> String {
    let out = value.to_string();
    if COLOUR.with(|c| *c) {
        out
    } else {
        strip_ansi(&out)
    }
}

/// Remove ANSI escape sequences from a string.
fn strip_ansi(s: &str) -> String {
    let mut cleaned = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            cleaned.push(c);
        }
    }
    cleaned
}

async fn execute_pipeline(
    filepath: PathBuf,
) -> Result<LocalEngine, Box<dyn Error + Send + Sync>> {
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

    Ok(engine)
}
