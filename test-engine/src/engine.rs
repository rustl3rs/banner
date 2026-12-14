//! The test engine: runs `#pragma test` blocks from Banner pipelines and
//! reports the results as structured [`TestReport`]s with rendered
//! diagnostics - never by panicking.

use std::{error::Error, path::PathBuf, sync::Arc, time::Duration};

use async_trait::async_trait;
use banner_engine::{
    start, Engine, Event, EventType, ExecutionResult, Metadata, Pipeline, PipelineSpecification,
    PragmasBuilder, SystemEventResult, SystemEventScope, SystemEventType, TaskDefinition,
    JOB_TAG, PIPELINE_TAG, TASK_TAG,
};
use local_engine::LocalEngine;
use tokio::sync::broadcast::{self, Sender};

use crate::{
    diagnostics::PragmaDiagnostic,
    parse::{self, AssertKind, PragmasAst, Statement, Trigger},
};

/// How long to wait for a pipeline's terminal event before failing a test.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(600);

/// The outcome of a single `expect [...]` assertion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssertionResult {
    /// A matching `Done` event with the expected outcome was observed.
    Passed,
    /// No event matching the target was observed at all.
    NoMatchingEvent,
    /// A matching event was observed but with a different outcome.
    WrongOutcome { observed: String },
    /// The assertion could not be evaluated (e.g. parse error).
    Invalid { reason: String },
}

/// One evaluated assertion, with its source for diagnostics.
#[derive(Debug, Clone)]
pub struct AssertionReport {
    pub source: String,
    pub target: String,
    pub expected: AssertKind,
    pub result: AssertionResult,
}

impl AssertionReport {
    #[must_use]
    pub fn passed(&self) -> bool {
        self.result == AssertionResult::Passed
    }
}

/// The outcome of one trigger action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TriggerResult {
    /// The pipeline ran to its terminal event.
    Completed,
    /// The trigger could not be completed (unknown target, timeout, ...).
    Failed(String),
    /// The trigger kind is not yet supported by this engine.
    Unsupported(String),
}

/// One evaluated trigger action.
#[derive(Debug, Clone)]
pub struct TriggerReport {
    pub source: String,
    pub target: String,
    pub result: TriggerResult,
}

/// A full test run for a single pipeline file.
#[derive(Debug, Clone)]
pub struct TestReport {
    pub file: PathBuf,
    pub pipeline: String,
    pub triggers: Vec<TriggerReport>,
    pub assertions: Vec<AssertionReport>,
    /// Parse diagnostics for pragmas that could not be parsed.
    pub parse_diagnostics: Vec<PragmaDiagnostic>,
}

impl TestReport {
    #[must_use]
    pub fn passed(&self) -> bool {
        self.parse_diagnostics.is_empty()
            && self
                .triggers
                .iter()
                .all(|t| t.result == TriggerResult::Completed)
            && self.assertions.iter().all(AssertionReport::passed)
    }

    /// Render a human-readable, rustc-style summary of this report, using
    /// colour when the output stream supports it (see
    /// [`crate::diagnostics::colour_enabled`]).
    #[must_use]
    pub fn render(&self) -> String {
        self.render_with(crate::diagnostics::colour_enabled())
    }

    /// Render this report with colour forced on or off.
    #[must_use]
    pub fn render_with(&self, colour: bool) -> String {
        use std::fmt::Write;
        use owo_colors::{OwoColorize, Style};

        let mut out = String::new();
        let _ = write!(out, "{}", self.file.display());
        let _ = writeln!(out);
        for diag in &self.parse_diagnostics {
            let rendered = if colour {
                crate::diagnostics::render_diagnostic_auto(diag)
            } else {
                crate::diagnostics::render_diagnostic(diag)
            };
            let _ = write!(out, "{rendered}");
        }
        for trigger in &self.triggers {
            match &trigger.result {
                TriggerResult::Completed => {
                    let _ = writeln!(out, "  {} trigger {}", tick(colour), trigger.target);
                }
                TriggerResult::Failed(reason) => {
                    let _ = writeln!(
                        out,
                        "  {} trigger {} - {reason}",
                        cross(colour),
                        trigger.target
                    );
                }
                TriggerResult::Unsupported(reason) => {
                    let _ = writeln!(
                        out,
                        "  - trigger {} skipped ({reason})",
                        trigger.target
                    );
                }
            }
        }
        for assertion in &self.assertions {
            match &assertion.result {
                AssertionResult::Passed => {
                    let _ = writeln!(out, "  {} {}", tick(colour), assertion.source);
                }
                AssertionResult::NoMatchingEvent => {
                    let _ = writeln!(
                        out,
                        "  {} {} - no matching event observed",
                        cross(colour),
                        assertion.source
                    );
                }
                AssertionResult::WrongOutcome { observed } => {
                    let _ = writeln!(
                        out,
                        "  {} {} - expected {:?}, observed {observed}",
                        cross(colour),
                        assertion.source,
                        assertion.expected
                    );
                }
                AssertionResult::Invalid { reason } => {
                    let _ = writeln!(
                        out,
                        "  {} {} - {reason}",
                        cross(colour),
                        assertion.source
                    );
                }
            }
        }
        let passed = self.passed();
        let status = if passed { "PASS" } else { "FAIL" };
        let status = if colour {
            let style = if passed {
                Style::new().fg_rgb::<85, 200, 120>().bold()
            } else {
                Style::new().fg_rgb::<230, 60, 60>().bold()
            };
            status.style(style).to_string()
        } else {
            status.to_string()
        };
        let _ = writeln!(
            out,
            "  [{status}] {} - {} assertions, {} triggers",
            self.pipeline,
            self.assertions.len(),
            self.triggers.len()
        );
        out
    }
}

/// A green tick, optionally coloured.
fn tick(colour: bool) -> String {
    use owo_colors::OwoColorize;
    if colour {
        "✓".style(owo_colors::Style::new().fg_rgb::<85, 200, 120>()).to_string()
    } else {
        "✓".to_string()
    }
}

/// Print which pipeline file is about to be run, in light blue when the
/// output supports colour.
fn print_running(filepath: &std::path::Path) {
    use owo_colors::OwoColorize;
    let msg = format!("Running: {}", filepath.display());
    if crate::diagnostics::colour_enabled() {
        println!("{}", msg.fg_rgb::<98, 196, 255>());
    } else {
        println!("{msg}");
    }
}

/// A red cross, optionally coloured.
fn cross(colour: bool) -> String {
    use owo_colors::OwoColorize;
    if colour {
        "x".style(owo_colors::Style::new().fg_rgb::<230, 60, 60>()).to_string()
    } else {
        "x".to_string()
    }
}

/// A test engine that runs the `#pragma test` blocks of Banner pipelines.
#[allow(clippy::module_name_repetitions)]
pub struct TestEngine {
    local_engine: Arc<dyn Engine + Send + Sync>,
    tx: Option<Sender<Event>>,
    timeout: Duration,
}

impl TestEngine {
    /// Create a new [`TestEngine`] from a pipeline file.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be read or the pipeline cannot be
    /// loaded.
    pub async fn new(filepath: PathBuf) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let mut engine = LocalEngine::new();
        print_running(filepath.as_path());
        engine
            .with_pipeline_from_file(
                filepath.clone(),
                PragmasBuilder::new().register_context("test"),
            )
            .await?;
        Ok(Self {
            local_engine: Arc::new(engine),
            tx: None,
            timeout: DEFAULT_TIMEOUT,
        })
    }

    /// Override the timeout used when waiting for terminal events.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Initialise the underlying engine and start the event loop.
    ///
    /// # Errors
    ///
    /// Returns an error if requirements are not confirmed or initialisation
    /// fails.
    pub async fn start(&mut self) -> Result<(), Box<dyn Error + Send + Sync>> {
        self.local_engine.confirm_requirements().await?;
        self.local_engine.initialise().await?;

        let (tx, rx) = broadcast::channel(100);
        self.tx = Some(tx.clone());
        let engine = self.local_engine.clone();
        tokio::spawn(async move {
            if let Err(e) = start(&engine, rx, tx).await {
                tracing::error!("event loop failed: {e:?}");
            }
        });
        Ok(())
    }

    /// Run every test-context pragma of every loaded pipeline and return one
    /// [`TestReport`] per pipeline.
    ///
    /// # Errors
    ///
    /// Returns an error if the engine has not been started.
    pub async fn run(&mut self) -> Result<Vec<TestReport>, Box<dyn Error + Send + Sync>> {
        let tx = self
            .tx
            .as_ref()
            .ok_or("TestEngine::start must be called before run")?
            .clone();

        let mut reports = Vec::new();
        for pipeline in self.local_engine.get_pipelines() {
            let name = pipeline.name.clone();
            let mut report = TestReport {
                file: PathBuf::from(&name),
                pipeline: name.clone(),
                triggers: Vec::new(),
                assertions: Vec::new(),
                parse_diagnostics: Vec::new(),
            };

            for test_pragma in pipeline
                .pragmas
                .iter()
                .filter(|pragma| pragma.context == "test")
            {
                let src = test_pragma.src.trim();
                let parsed = parse::parse(src);
                // to_ast already seeds its error list with the parse errors,
                // so use only the ast_errors to avoid reporting each error twice.
                let (ast, all_errors) = parse::to_ast(&parsed);
                if !all_errors.is_empty() {
                    report
                        .parse_diagnostics
                        .extend(PragmaDiagnostic::from_errors(src, &all_errors));
                    continue;
                }

                self.run_statements(&ast, &tx, &mut report).await;
            }
            reports.push(report);
        }
        Ok(reports)
    }

    async fn run_statements(
        &self,
        ast: &PragmasAst,
        tx: &Sender<Event>,
        report: &mut TestReport,
    ) {
        let mut captured: Vec<Event> = Vec::new();

        for statement in &ast.statements {
            match statement {
                Statement::Trigger(trigger) => {
                    let target = describe_trigger(trigger);
                    let result = self.trigger(tx, trigger, &mut captured).await;
                    report.triggers.push(TriggerReport {
                        source: format!("{trigger:?}"),
                        target,
                        result,
                    });
                }
                Statement::Expect(asserts) => {
                    for assert in asserts {
                        let source = format_assert(assert.kind, &assert.args);
                        let target = describe_assert(assert.kind, &assert.args);
                        let result = evaluate(&captured, assert.kind, &assert.args);
                        report.assertions.push(AssertionReport {
                            source,
                            target,
                            expected: assert.kind,
                            result,
                        });
                    }
                }
            }
        }
    }

    /// Trigger a pipeline (or job/task) and capture events until its terminal
    /// `Done` event arrives.
    async fn trigger(
        &self,
        tx: &Sender<Event>,
        trigger: &Trigger,
        captured: &mut Vec<Event>,
    ) -> TriggerResult {
        let (scope, pipeline, job, task) = match trigger {
            Trigger::Pipeline(p) => (SystemEventScope::Pipeline, p.clone(), None, None),
            Trigger::Job(p, j) => (SystemEventScope::Job, p.clone(), Some(j.clone()), None),
            Trigger::Task(p, j, t) => (
                SystemEventScope::Task,
                p.clone(),
                Some(j.clone()),
                Some(t.clone()),
            ),
        };

        // Job and task triggers are not yet wired into the event system.
        if job.is_some() || task.is_some() {
            return TriggerResult::Unsupported(
                "job/task triggers are not yet implemented".to_string(),
            );
        }

        let mut rx = tx.subscribe();
        Event::new_builder(EventType::System(SystemEventType::Trigger(scope)))
            .with_pipeline_name(&pipeline)
            .send_from(tx);

        match capture_until_done(&mut rx, scope, self.timeout).await {
            Ok(events) => {
                captured.extend(events);
                TriggerResult::Completed
            }
            Err(e) => TriggerResult::Failed(e),
        }
    }
}

/// Receive events until a `Done` event for `scope` arrives, or time out.
async fn capture_until_done(
    rx: &mut tokio::sync::broadcast::Receiver<Event>,
    scope: SystemEventScope,
    timeout: Duration,
) -> Result<Vec<Event>, String> {
    let mut events = Vec::new();
    let deadline = tokio::time::Instant::now() + timeout;

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "timed out after {}s waiting for {scope:?} completion",
                timeout.as_secs()
            ));
        }
        match tokio::time::timeout(remaining, rx.recv()).await {
            Err(_) => {
                return Err(format!(
                    "timed out after {}s waiting for {scope:?} completion",
                    timeout.as_secs()
                ));
            }
            Ok(Ok(event)) => {
                let is_terminal = matches!(
                    event.get_type(),
                    EventType::System(SystemEventType::Done(s, _)) if s == scope
                );
                events.push(event);
                if is_terminal {
                    return Ok(events);
                }
            }
            Ok(Err(broadcast::error::RecvError::Closed)) => {
                return Err("event channel closed".to_string());
            }
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
        }
    }
}

/// Evaluate an expected assertion against captured events.
fn evaluate(
    events: &[Event],
    kind: AssertKind,
    args: &[String],
) -> AssertionResult {
    let (scope, required) = match kind {
        AssertKind::PipelineSuccess => (SystemEventScope::Pipeline, SystemEventResult::Success),
        AssertKind::PipelineFailure => (SystemEventScope::Pipeline, SystemEventResult::Failed),
        AssertKind::JobSuccess => (SystemEventScope::Job, SystemEventResult::Success),
        AssertKind::JobFailure => (SystemEventScope::Job, SystemEventResult::Failed),
        AssertKind::TaskSuccess => (SystemEventScope::Task, SystemEventResult::Success),
        AssertKind::TaskFailure => (SystemEventScope::Task, SystemEventResult::Failed),
    };

    let matching = events.iter().find(|event| {
        matches!(
            event.get_type(),
            EventType::System(SystemEventType::Done(s, _result)) if s == scope
        ) && metadata_matches(event.metadata(), kind, args)
    });

    match matching {
        None => AssertionResult::NoMatchingEvent,
        Some(event) => {
            let observed = match event.get_type() {
                EventType::System(SystemEventType::Done(_, result)) => format!("{result:?}"),
                _ => "unknown".to_string(),
            };
            if done_result(event) == Some(required) {
                AssertionResult::Passed
            } else {
                AssertionResult::WrongOutcome { observed }
            }
        }
    }
}

fn done_result(event: &Event) -> Option<SystemEventResult> {
    match event.get_type() {
        EventType::System(SystemEventType::Done(_, result)) => Some(result),
        _ => None,
    }
}

/// Whether an event's metadata identifies the target named by `args`.
fn metadata_matches(metadata: &[Metadata], kind: AssertKind, args: &[String]) -> bool {
    let has = |tag: &str, value: &str| {
        metadata.iter().any(|m| m.key() == tag && m.value() == value)
    };
    match kind {
        AssertKind::PipelineSuccess | AssertKind::PipelineFailure => {
            args.first().is_some_and(|p| has(PIPELINE_TAG, p))
        }
        AssertKind::JobSuccess | AssertKind::JobFailure => {
            match (args.first(), args.get(1)) {
                (Some(p), Some(j)) => has(PIPELINE_TAG, p) && has(JOB_TAG, j),
                _ => false,
            }
        }
        AssertKind::TaskSuccess | AssertKind::TaskFailure => {
            match (args.first(), args.get(1), args.get(2)) {
                (Some(p), Some(j), Some(t)) => {
                    has(PIPELINE_TAG, p) && has(JOB_TAG, j) && has(TASK_TAG, t)
                }
                _ => false,
            }
        }
    }
}

fn describe_trigger(trigger: &Trigger) -> String {
    match trigger {
        Trigger::Pipeline(p) => format!("pipeline {p}"),
        Trigger::Job(p, j) => format!("job {p}/{j}"),
        Trigger::Task(p, j, t) => format!("task {p}/{j}/{t}"),
    }
}

fn describe_assert(kind: AssertKind, args: &[String]) -> String {
    let name = match kind {
        AssertKind::PipelineSuccess | AssertKind::PipelineFailure => "pipeline",
        AssertKind::JobSuccess | AssertKind::JobFailure => "job",
        AssertKind::TaskSuccess | AssertKind::TaskFailure => "task",
    };
    format!("{name} {}", args.join("/"))
}

fn format_assert(kind: AssertKind, args: &[String]) -> String {
    let name = match kind {
        AssertKind::PipelineSuccess => "pipeline_success",
        AssertKind::PipelineFailure => "pipeline_failure",
        AssertKind::JobSuccess => "job_success",
        AssertKind::JobFailure => "job_failure",
        AssertKind::TaskSuccess => "task_success",
        AssertKind::TaskFailure => "task_failure",
    };
    format!("{name}({})", args.join(", "))
}

#[async_trait]
impl Engine for TestEngine {
    async fn confirm_requirements(&self) -> Result<(), Box<dyn Error + Send + Sync>> {
        self.local_engine.confirm_requirements().await
    }

    async fn initialise(&self) -> Result<(), Box<dyn Error + Send + Sync>> {
        self.local_engine.initialise().await
    }

    async fn execute(
        &self,
        task: &TaskDefinition,
    ) -> Result<ExecutionResult, Box<dyn Error + Send + Sync>> {
        self.local_engine.execute(task).await
    }

    async fn execute_task_name_in_scope(
        &self,
        scope_name: &str,
        pipeline_name: &str,
        job_name: &str,
        task_name: &str,
    ) -> Result<ExecutionResult, Box<dyn Error + Send + Sync>> {
        self.local_engine
            .execute_task_name_in_scope(scope_name, pipeline_name, job_name, task_name)
            .await
    }

    fn get_pipelines(&self) -> Vec<&Pipeline> {
        self.local_engine.get_pipelines()
    }

    fn get_pipeline_specification(&self) -> &Vec<PipelineSpecification> {
        self.local_engine.get_pipeline_specification()
    }

    async fn get_state_for_id(&self, key: &str) -> Option<String> {
        self.local_engine.get_state_for_id(key).await
    }

    async fn set_state_for_id(
        &self,
        key: &str,
        value: String,
    ) -> Result<(), Box<dyn Error + Send + Sync>> {
        self.local_engine.set_state_for_id(key, value).await
    }
}

#[cfg(test)]
mod report_tests {
    use super::*;

    fn assertion(passed: bool) -> AssertionReport {
        AssertionReport {
            source: "task_success(p, j, t)".to_string(),
            target: "task p/j/t".to_string(),
            expected: AssertKind::TaskSuccess,
            result: if passed {
                AssertionResult::Passed
            } else {
                AssertionResult::NoMatchingEvent
            },
        }
    }

    #[test]
    fn report_passes_when_everything_passes() {
        let report = TestReport {
            file: PathBuf::from("x.ban"),
            pipeline: "x".to_string(),
            triggers: vec![TriggerReport {
                source: "trigger".to_string(),
                target: "pipeline x".to_string(),
                result: TriggerResult::Completed,
            }],
            assertions: vec![assertion(true)],
            parse_diagnostics: vec![],
        };
        assert!(report.passed());
        assert!(report.render().contains("PASS"));
    }

    #[test]
    fn report_fails_on_failed_assertion() {
        let report = TestReport {
            file: PathBuf::from("x.ban"),
            pipeline: "x".to_string(),
            triggers: vec![],
            assertions: vec![assertion(false)],
            parse_diagnostics: vec![],
        };
        assert!(!report.passed());
        assert!(report.render().contains("FAIL"));
    }

    #[test]
    fn parse_errors_are_reported_once() {
        // Regression: to_ast seeds its error list with the parse errors; the
        // engine must not chain them again or every diagnostic is emitted twice.
        let src = "trigger_pipelin(mini_pipeline);";
        let parsed = crate::parse::parse(src);
        let (_ast, errors) = crate::parse::to_ast(&parsed);
        assert!(!errors.is_empty(), "expected parse errors for {src:?}");

        let diags = crate::diagnostics::PragmaDiagnostic::from_errors(src, &errors);
        // one diagnostic per error: the duplicate-emission bug doubled this list
        assert_eq!(
            diags.len(),
            errors.len(),
            "expected one diagnostic per parse error, got {} for {} errors",
            diags.len(),
            errors.len()
        );

        let rendered = diags
            .iter()
            .map(|d| crate::diagnostics::render_diagnostic(d))
            .collect::<Vec<_>>()
            .join("\n");

        // each diagnostic block starts with the severity marker
        assert_eq!(
            rendered.matches("  x ").count(),
            errors.len(),
            "expected {} diagnostic blocks:\n{rendered}",
            errors.len()
        );
        assert!(
            rendered.contains("did you mean `trigger_pipeline`?"),
            "expected a did-you-mean suggestion:\n{rendered}"
        );
    }
}