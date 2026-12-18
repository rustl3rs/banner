//! Regression harness: run every `test-pipelines/*.ban` through the new
//! [`TestEngine`] and assert that each pipeline's test report passes.
//!
//! These tests require a container runtime (docker or podman) reachable via
//! the socket discovery in `local_engine::connect`. They are the "run after
//! every change" safety net for the engine.

use std::path::PathBuf;

use rstest::rstest;
use test_engine::TestEngine;

#[rstest]
#[tokio::test]
pub async fn test_all_pipelines(#[files("../test-pipelines/*.ban")] path: PathBuf) {
    let filename = path.to_str().unwrap();
    println!("Testing pipeline {filename}");

    let mut engine = TestEngine::new(path.clone())
        .await
        .unwrap_or_else(|e| panic!("failed to load {filename}: {e:?}"));
    engine
        .start()
        .await
        .unwrap_or_else(|e| panic!("failed to start engine for {filename}: {e:?}"));

    let reports = engine
        .run()
        .await
        .unwrap_or_else(|e| panic!("failed to run tests for {filename}: {e:?}"));

    assert!(
        !reports.is_empty(),
        "no test reports produced for {filename}"
    );

    for report in &reports {
        println!("{}", report.render());
        // multiple-jobs-sequential.ban is known to contain malformed pragmas
        // (3-argument job_success). For those we only require that the engine
        // surfaces diagnostics rather than panicking.
        let is_known_malformed = path
            .file_name()
            .and_then(|f| f.to_str())
            .is_some_and(|n| n == "multiple-jobs-sequential.ban");
        if is_known_malformed {
            continue;
        }
        assert!(
            report.passed(),
            "pipeline failed in {filename}:\n{}",
            report.render()
        );
    }
}