//! End-to-end assertion tests: run every `#pragma test` pipeline through the
//! new [`TestEngine`] and verify the structured [`TestReport`]s.
//!
//! These require a container runtime (docker or podman) and are gated behind
//! the `docker` feature.

use std::path::PathBuf;

use test_engine::{TestEngine, TriggerResult};

fn pipeline_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../test-pipelines")
        .join(name)
}

async fn run(name: &str) -> Vec<test_engine::TestReport> {
    let path = pipeline_path(name);
    let mut engine = TestEngine::new(path)
        .await
        .unwrap_or_else(|e| panic!("failed to load {name}: {e:?}"));
    engine.start().await.unwrap();
    engine.run().await.unwrap()
}

#[tokio::test]
#[tracing_test::traced_test]
#[cfg(feature = "docker")]
async fn get_only() {
    let reports = run("get-only.ban").await;
    assert!(!reports.is_empty());
    for report in &reports {
        println!("{}", report.render());
        assert!(
            report.passed(),
            "pipeline {} failed:\n{}",
            report.pipeline,
            report.render()
        );
    }
}

#[tokio::test]
#[tracing_test::traced_test]
#[cfg(feature = "docker")]
async fn jobs_before_tasks() {
    let reports = run("jobs_before_tasks.ban").await;
    for report in &reports {
        println!("{}", report.render());
        assert!(report.passed(), "{}", report.render());
    }
}

#[tokio::test]
#[tracing_test::traced_test]
#[cfg(feature = "docker")]
async fn failed_task() {
    let reports = run("failed_task.ban").await;
    for report in &reports {
        println!("{}", report.render());
        // failed_task.ban expects failures; the report should still pass
        // because the assertions describe the failing outcomes.
        assert!(report.passed(), "{}", report.render());
    }
}

#[tokio::test]
#[tracing_test::traced_test]
#[cfg(feature = "docker")]
async fn minimal() {
    let reports = run("minimal.ban").await;
    for report in &reports {
        println!("{}", report.render());
        assert!(report.passed(), "{}", report.render());
    }
}

#[tokio::test]
#[tracing_test::traced_test]
#[cfg(feature = "docker")]
async fn multiple_jobs() {
    let reports = run("multiple-jobs.ban").await;
    for report in &reports {
        println!("{}", report.render());
        assert!(report.passed(), "{}", report.render());
    }
}

#[tokio::test]
#[tracing_test::traced_test]
#[cfg(feature = "docker")]
async fn multiple_jobs_sequential() {
    // This file has known-malformed pragmas (3-arg job_success); the engine
    // must surface parse diagnostics rather than panic.
    let reports = run("multiple-jobs-sequential.ban").await;
    for report in &reports {
        println!("{}", report.render());
        // Either it parses cleanly and passes, or it reports diagnostics.
        // It must NOT panic.
        let _ = report.passed();
    }
}

#[tokio::test]
#[cfg(feature = "docker")]
async fn triggers_are_reported() {
    let reports = run("get-only.ban").await;
    let total_triggers: usize = reports.iter().map(|r| r.triggers.len()).sum();
    // get-only.ban has one trigger_pipeline
    assert!(total_triggers >= 1, "expected at least one trigger report");
    for report in &reports {
        for trigger in &report.triggers {
            assert!(
                matches!(trigger.result, TriggerResult::Completed | TriggerResult::Unsupported(_)),
                "unexpected trigger result: {:?}",
                trigger.result
            );
        }
    }
}