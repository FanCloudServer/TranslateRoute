//! Headless verification against a deployed sync server and temporary DeepLX nodes.
//! Reads credentials as JSON from stdin; uses an automatically removed private data directory.
use serde::Deserialize;
use serde_json::{json, Value};
use translateroute_core::{server::start_server, ProxyRuntime};

#[derive(Deserialize)]
struct Input {
    base_url: String,
    sync_token: String,
    local_key: String,
    revision: i64,
    failed_node: String,
    successful_node: String,
    expected_translation: String,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let input: Input = serde_json::from_reader(std::io::stdin().lock())?;
    let directory = tempfile::tempdir()?;
    let runtime = ProxyRuntime::new(directory.path())?;
    let mut config = runtime.config();
    config.arm_base_url = input.base_url;
    config.edge_sync_token = input.sync_token;
    config.local_api_key = Some(input.local_key.clone());
    runtime.update_config(config).await?;

    // Bootstrap only: do not submit usage or start a periodic sync task.
    let bootstrap = runtime.state().sync.bootstrap().await?;
    assert!(bootstrap.changed);
    assert_eq!(runtime.deeplx_status().revision, input.revision);
    assert!(runtime.state().sync.bootstrap().await?.not_modified);

    // Select a free loopback port without touching the production proxy listener.
    let server = start_server(runtime.state(), 0).await?;
    assert!(server.local_addr().ip().is_loopback());
    let base = format!("http://{}", server.local_addr());
    let client = reqwest::Client::new();
    let payload = json!({
        "text": "Hello, local DeepLX!",
        "source_lang": "EN",
        "target_lang": "ZH",
    });
    let unauthorized = client.post(format!("{base}/translate"))
        .json(&payload).send().await?;
    assert_eq!(unauthorized.status(), reqwest::StatusCode::UNAUTHORIZED);
    for path in ["/translate", "/deeplx/translate"] {
        let response = client.post(format!("{base}{path}"))
            .bearer_auth(&input.local_key)
            .json(&payload).send().await?;
        assert!(response.status().is_success());
        assert_eq!(
            response.headers()["x-translateroute-deeplx-node"],
            input.successful_node,
        );
        let body: Value = response.json().await?;
        assert_eq!(body["data"], input.expected_translation);
    }
    let status = runtime.deeplx_status();
    let failed = status.nodes.iter().find(|node| node.id == input.failed_node).unwrap();
    let successful = status.nodes.iter().find(|node| node.id == input.successful_node).unwrap();
    assert_eq!(failed.failure_count, 1);
    assert!(failed.cooldown_until.is_some());
    assert_eq!(successful.success_count, 2);
    server.stop().await;
    println!("{}", json!({
        "ok": true,
        "revision": status.revision,
        "etag_304": true,
        "local_auth": true,
        "loopback_only": true,
        "failover": true,
        "cooldown_skipped_failed_node": true,
        "successful_requests": successful.success_count,
    }));
    Ok(())
}
