use banner_engine::Engine;
use test_engine::TestEngine;

#[tokio::test]
#[cfg(feature = "docker")]
async fn passes_requirements_check() {
    use std::path::PathBuf;

    let filepath = format!(
        "{}/../test-pipelines/get-only.ban",
        env!("CARGO_MANIFEST_DIR")
    );
    let path = PathBuf::from(filepath);
    let engine = TestEngine::new(path).await.unwrap();
    engine.confirm_requirements().await.unwrap();
}