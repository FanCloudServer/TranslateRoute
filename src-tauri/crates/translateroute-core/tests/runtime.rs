use std::sync::Arc;

use chrono::Utc;
use serde_json::json;
use translateroute_core::db::month_key;
use translateroute_core::providers::testing::MockTransport;
use translateroute_core::providers::{HttpResponse, ProviderSnapshot};
use translateroute_core::{ConfigStore, LocalConfig, ProxyRuntime};

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.local_addr().unwrap().port()
}

fn azure_provider() -> ProviderSnapshot {
    serde_json::from_value(json!({
        "id": "azure",
        "name": "Azure Translator",
        "enabled": true,
        "priority": 1,
        "monthly_limit": 2000000,
        "warn_ratio": 0.8,
        "block_ratio": 0.98,
        "reset_timezone": "UTC",
        "credentials": {"api_key": "k-1"},
        "usage": {
            "effective_used": 0,
            "month_key": month_key("UTC", Utc::now()),
            "status": "normal"
        }
    }))
    .unwrap()
}

fn azure_ok() -> HttpResponse {
    HttpResponse::json(200, &json!([{"translations": [{"text": "Hello"}]}]))
}

fn volcengine_provider() -> ProviderSnapshot {
    serde_json::from_value(json!({
        "id": "volcengine",
        "name": "Volcengine",
        "enabled": true,
        "priority": 2,
        "monthly_limit": 2000000,
        "warn_ratio": 0.8,
        "block_ratio": 0.98,
        "reset_timezone": "UTC",
        "credentials": {
            "access_key_id": "dummy-access-key",
            "secret_access_key": "sk-1"
        },
        "usage": {
            "effective_used": 0,
            "month_key": month_key("UTC", Utc::now()),
            "status": "normal"
        }
    }))
    .unwrap()
}

#[test]
fn runtime_types_are_send_and_sync_for_tauri_state() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ProxyRuntime>();
    assert_send_sync::<translateroute_core::AppState>();
}

#[tokio::test]
async fn runtime_start_stop_restart_and_quick_translate() {
    let dir = tempfile::tempdir().unwrap();
    let port = free_port();
    let store = ConfigStore::new(dir.path());
    let config = LocalConfig {
        listen_port: port,
        arm_base_url: String::new(),
        edge_sync_token: String::new(),
        ..LocalConfig::default()
    };
    store.save(&config).unwrap();

    let transport = Arc::new(MockTransport::new(|_| async { Ok(azure_ok()) }));
    let runtime = ProxyRuntime::with_transport(dir.path(), transport).unwrap();
    assert_eq!(runtime.config().client_id, config.client_id);
    assert!(!runtime.status().running);
    runtime
        .state()
        .shared
        .replace_providers(vec![azure_provider()]);

    let status = runtime.start().await.unwrap();
    assert!(status.running);
    assert_eq!(status.port, port);
    let expected_addr = format!("127.0.0.1:{port}");
    assert_eq!(status.listen_addr.as_deref(), Some(expected_addr.as_str()));
    let health = reqwest::get(format!("http://127.0.0.1:{port}/healthz"))
        .await
        .unwrap();
    assert_eq!(health.status(), 200);

    let translated = runtime
        .translate_quick("你好", "English", Some("azure"))
        .await
        .unwrap();
    assert_eq!(translated.translated_text, "Hello");
    assert_eq!(runtime.usage().total_remote_effective_used, 0);
    assert_eq!(runtime.status().cache.entries, 1);
    assert_eq!(runtime.clear_cache().unwrap(), 1);

    let new_port = free_port();
    let mut updated = runtime.config();
    updated.listen_port = new_port;
    let status = runtime.update_config(updated).await.unwrap();
    assert!(status.running);
    assert_eq!(status.port, new_port);
    let health = reqwest::get(format!("http://127.0.0.1:{new_port}/healthz"))
        .await
        .unwrap();
    assert_eq!(health.status(), 200);

    runtime.stop().await;
    assert!(!runtime.status().running);
    drop(runtime);

    let transport = Arc::new(MockTransport::new(|_| async { Ok(azure_ok()) }));
    let reopened = ProxyRuntime::with_transport(dir.path(), transport).unwrap();
    assert_eq!(reopened.config().client_id, config.client_id);
    assert_eq!(reopened.config().listen_port, new_port);
}

#[tokio::test]
async fn update_config_never_changes_the_generated_client_id() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigStore::new(dir.path());
    let config = LocalConfig {
        arm_base_url: String::new(),
        edge_sync_token: String::new(),
        ..LocalConfig::default()
    };
    store.save(&config).unwrap();
    let transport = Arc::new(MockTransport::new(|_| async { Ok(azure_ok()) }));
    let runtime = ProxyRuntime::with_transport(dir.path(), transport).unwrap();
    let original = runtime.config().client_id.clone();
    assert_eq!(original, config.client_id);

    let mut mutated = runtime.config();
    mutated.client_id = "desktop-replacement".to_string();
    let status = runtime.update_config(mutated).await.unwrap();
    assert_eq!(status.client_id, original);
    assert_eq!(runtime.config().client_id, original);

    drop(runtime);
    let transport = Arc::new(MockTransport::new(|_| async { Ok(azure_ok()) }));
    let reopened = ProxyRuntime::with_transport(dir.path(), transport).unwrap();
    assert_eq!(
        reopened.config().client_id,
        original,
        "the persisted identity must stay stable across restarts"
    );
}

#[tokio::test]
async fn overview_debt_total_tracks_retained_debt_for_removed_providers_and_old_months() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigStore::new(dir.path());
    let config = LocalConfig {
        arm_base_url: String::new(),
        edge_sync_token: String::new(),
        ..LocalConfig::default()
    };
    store.save(&config).unwrap();
    let transport = Arc::new(MockTransport::new(|_| async {
        Ok(
            HttpResponse::json(200, &json!([{"translations": [{"text": "ok"}]}]))
                .with_header("X-Metered-Usage", "250"),
        )
    }));
    let runtime = ProxyRuntime::with_transport(dir.path(), transport).unwrap();
    let state = runtime.state();
    state
        .shared
        .replace_providers(vec![azure_provider(), volcengine_provider()]);
    state
        .db
        .execute_batch(
            "CREATE TRIGGER fail_pending_usage BEFORE INSERT ON pending_usage \
             BEGIN SELECT RAISE(ABORT, 'simulated disk failure'); END;",
        )
        .unwrap();

    let first = runtime
        .translate_quick("persist me", "English", Some("azure"))
        .await
        .unwrap();
    assert_eq!(first.billed_chars, 250);
    assert_eq!(
        state
            .shared
            .unpersisted_debt_chars("azure", &month_key("UTC", Utc::now())),
        250
    );

    // A rolled-over month view hides the old entry from the active-provider
    // summary, but the debt is still retained and blocks admissions.
    state.shared.add_unpersisted_debt("azure", "2000-01", 75);
    assert_eq!(runtime.usage().total_unpersisted_debt_chars, 325);

    // Removing the provider must not make the retained debt disappear.
    state.shared.replace_providers(vec![volcengine_provider()]);
    assert_eq!(runtime.usage().total_unpersisted_debt_chars, 325);
    let blocked = runtime
        .translate_quick("still blocked", "English", Some("volcengine"))
        .await
        .unwrap_err();
    assert_eq!(blocked.code, "usage_accounting_unavailable");
    assert_eq!(blocked.status, 503);
    assert_eq!(
        blocked.details.unwrap()["unpersisted_debt_chars"],
        json!(325)
    );
}
