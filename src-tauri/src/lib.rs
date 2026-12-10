use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, State, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use translateroute_core::{
    EventLog, LocalConfig, ProxyRuntime, RoutingMode, RuntimeStatus, SyncOutcome,
    TranslationResult, UsageSummary,
};

struct AppRuntime {
    runtime: Arc<ProxyRuntime>,
    quitting: AtomicBool,
}

#[derive(Debug, Serialize)]
struct Overview {
    status: RuntimeStatus,
    usage: UsageSummary,
    client_id: String,
    last_sync_at: Option<String>,
}

#[derive(Serialize)]
struct SettingsView {
    arm_base_url: String,
    edge_sync_token_configured: bool,
    edge_sync_token_masked: Option<String>,
    client_id: String,
    listen_port: u16,
    local_api_key_configured: bool,
    local_api_key_masked: Option<String>,
    routing_mode: RoutingMode,
    cache_enabled: bool,
    cache_ttl_days: u32,
    autostart: bool,
    sync_interval_secs: u64,
    data_dir: String,
}

/// Explicit secret update semantics for `save_settings`.
///
/// `keep` preserves the stored secret (the UI never receives it), `replace`
/// stores the supplied non-empty value, and `clear` removes it.
#[derive(Debug, Clone, Copy, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum SecretAction {
    #[default]
    Keep,
    Replace,
    Clear,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct SecretUpdate {
    #[serde(default)]
    action: SecretAction,
    #[serde(default)]
    value: Option<String>,
}

impl SecretUpdate {
    fn resolve(&self, current: &str) -> Result<String, String> {
        match self.action {
            SecretAction::Keep => Ok(current.to_string()),
            SecretAction::Clear => Ok(String::new()),
            SecretAction::Replace => {
                let value = self.value.as_deref().unwrap_or("").trim();
                if value.is_empty() {
                    return Err("新的密钥不能为空；如需删除请选择清除".to_string());
                }
                Ok(value.to_string())
            }
        }
    }

    fn resolve_optional(&self, current: Option<&str>) -> Result<Option<String>, String> {
        match self.action {
            SecretAction::Keep => Ok(current.map(str::to_string)),
            SecretAction::Clear => Ok(None),
            SecretAction::Replace => {
                let value = self.value.as_deref().unwrap_or("").trim();
                if value.is_empty() {
                    return Err("新的本地密钥不能为空；如需删除请选择清除".to_string());
                }
                Ok(Some(value.to_string()))
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct SettingsUpdate {
    arm_base_url: String,
    listen_port: u16,
    routing_mode: RoutingMode,
    cache_enabled: bool,
    cache_ttl_days: u32,
    autostart: bool,
    sync_interval_secs: u64,
    #[serde(default)]
    edge_sync_token: SecretUpdate,
    #[serde(default)]
    local_api_key: SecretUpdate,
}

/// Show only an existence indicator plus a short tail. Short secrets are
/// fully masked so a four-character hint cannot reveal most of the value.
fn mask_secret(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if value.chars().count() < 12 {
        return Some("••••••••".to_string());
    }
    let tail: String = value
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    Some(format!("••••{tail}"))
}

fn settings_view(config: &LocalConfig, data_dir: &str) -> SettingsView {
    SettingsView {
        arm_base_url: config.arm_base_url.clone(),
        edge_sync_token_configured: !config.edge_sync_token.trim().is_empty(),
        edge_sync_token_masked: mask_secret(&config.edge_sync_token),
        client_id: config.client_id.clone(),
        listen_port: config.listen_port,
        local_api_key_configured: config
            .local_api_key
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty()),
        local_api_key_masked: config.local_api_key.as_deref().and_then(mask_secret),
        routing_mode: config.routing_mode,
        cache_enabled: config.cache_enabled,
        cache_ttl_days: config.cache_ttl_days,
        autostart: config.autostart,
        sync_interval_secs: config.sync_interval_secs,
        data_dir: data_dir.to_string(),
    }
}

fn any_error(message: impl std::fmt::Display) -> Box<dyn std::error::Error> {
    Box::new(std::io::Error::other(message.to_string()))
}

fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn toggle_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        if window.is_visible().unwrap_or(false) {
            let _ = window.hide();
        } else {
            show_main_window(app);
        }
    }
}

fn spawn_sync(app: &AppHandle) {
    let runtime = app.state::<AppRuntime>().runtime.clone();
    tauri::async_runtime::spawn(async move {
        match runtime.sync_now().await {
            Ok(outcome) => tracing::info!(
                flushed_batches = outcome.flushed_batches,
                flushed_chars = outcome.flushed_chars,
                "manual sync finished"
            ),
            Err(error) => tracing::warn!(error = %error, "manual sync failed"),
        }
    });
}

fn build_tray(app: &tauri::App) -> tauri::Result<()> {
    let open_item = MenuItem::with_id(app, "open", "打开面板", true, None::<&str>)?;
    let sync_item = MenuItem::with_id(app, "sync", "立即同步", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open_item, &sync_item, &quit_item])?;
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/128x128.png"))?;

    TrayIconBuilder::with_id("main-tray")
        .icon(icon)
        .tooltip("TranslateRoute")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_main_window(app),
            "sync" => spawn_sync(app),
            "quit" => {
                let state = app.state::<AppRuntime>();
                state.quitting.store(true, Ordering::SeqCst);
                let runtime = state.runtime.clone();
                let app_handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    runtime.stop().await;
                    app_handle.exit(0);
                });
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                toggle_main_window(tray.app_handle());
            }
        })
        .build(app)?;

    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
async fn get_overview(state: State<'_, AppRuntime>) -> Result<Overview, String> {
    let status = state.runtime.status();
    let usage = state.runtime.usage();
    let last_sync_at = status
        .sync
        .last_usage_flush_at
        .clone()
        .or_else(|| status.sync.last_bootstrap_at.clone());
    Ok(Overview {
        client_id: status.client_id.clone(),
        status,
        usage,
        last_sync_at,
    })
}

#[tauri::command(rename_all = "snake_case")]
async fn get_settings(state: State<'_, AppRuntime>) -> Result<SettingsView, String> {
    let config = state.runtime.config();
    Ok(settings_view(
        &config,
        &state.runtime.data_dir().display().to_string(),
    ))
}

#[tauri::command(rename_all = "snake_case")]
async fn save_settings(
    app: AppHandle,
    state: State<'_, AppRuntime>,
    config: SettingsUpdate,
) -> Result<RuntimeStatus, String> {
    let previous = state.runtime.config();
    let updated = LocalConfig {
        arm_base_url: config.arm_base_url,
        edge_sync_token: config.edge_sync_token.resolve(&previous.edge_sync_token)?,
        // `client_id` identifies this installation for idempotent usage
        // batches; the core runtime preserves the generated value regardless,
        // so do not echo a caller-supplied replacement back to the UI.
        client_id: previous.client_id.clone(),
        listen_port: config.listen_port,
        local_api_key: config
            .local_api_key
            .resolve_optional(previous.local_api_key.as_deref())?,
        routing_mode: config.routing_mode,
        cache_enabled: config.cache_enabled,
        cache_ttl_days: config.cache_ttl_days,
        autostart: config.autostart,
        sync_interval_secs: config.sync_interval_secs,
    };
    let mut status = match state.runtime.update_config(updated).await {
        Ok(status) => status,
        Err(error) => {
            // `update_config` persists before restarting the listener. If the
            // new port cannot be bound, restore the last known-good config so
            // the next launch is not left with an unusable port.
            let _ = state.runtime.update_config(previous.clone()).await;
            if !state.runtime.status().running {
                let _ = state.runtime.start().await;
            }
            return Err(error.to_string());
        }
    };
    let updated = state.runtime.config();

    let port_changed = previous.listen_port != updated.listen_port;
    let endpoint_changed = previous.arm_base_url != updated.arm_base_url
        || previous.edge_sync_token != updated.edge_sync_token;
    let sync_changed =
        endpoint_changed || previous.sync_interval_secs != updated.sync_interval_secs;
    let key_changed = previous.local_api_key != updated.local_api_key;

    if key_changed && !port_changed && !sync_changed && status.running {
        status = state
            .runtime
            .restart()
            .await
            .map_err(|error| error.to_string())?;
    }

    let manager = app.autolaunch();
    let autostart_result = if updated.autostart {
        manager.enable()
    } else {
        manager.disable()
    };
    if let Err(error) = autostart_result {
        tracing::warn!(error = %error, "failed to update autostart registration");
    }

    if endpoint_changed && updated.sync_endpoint().is_some() {
        let runtime = state.runtime.clone();
        tauri::async_runtime::spawn(async move {
            match runtime.sync_now().await {
                Ok(outcome) => tracing::info!(
                    flushed_chars = outcome.flushed_chars,
                    "settings change sync finished"
                ),
                Err(error) => tracing::warn!(error = %error, "settings change sync failed"),
            }
        });
    }

    Ok(status)
}

#[tauri::command(rename_all = "snake_case")]
async fn trigger_sync(state: State<'_, AppRuntime>) -> Result<SyncOutcome, String> {
    state
        .runtime
        .sync_now()
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
async fn clear_cache(state: State<'_, AppRuntime>) -> Result<usize, String> {
    state
        .runtime
        .clear_cache()
        .map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
async fn get_logs(
    state: State<'_, AppRuntime>,
    level: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<EventLog>, String> {
    let limit = limit.unwrap_or(200).clamp(1, 500);
    let logs = state
        .runtime
        .logs(limit)
        .map_err(|error| error.to_string())?;
    let level = level
        .map(|value| value.trim().to_ascii_uppercase())
        .filter(|value| !value.is_empty() && value != "ALL");
    Ok(match level {
        Some(level) => logs
            .into_iter()
            .filter(|log| log.level.eq_ignore_ascii_case(&level))
            .collect(),
        None => logs,
    })
}

#[tauri::command(rename_all = "snake_case")]
async fn quick_translate(
    state: State<'_, AppRuntime>,
    text: String,
    target_lang: Option<String>,
    model: Option<String>,
) -> Result<TranslationResult, String> {
    if text.trim().is_empty() {
        return Err("text must not be empty".to_string());
    }
    let target = target_lang.unwrap_or_else(|| "zh-Hans".to_string());
    let model = model.filter(|value| !value.trim().is_empty());
    state
        .runtime
        .translate_quick(&text, &target, model.as_deref())
        .await
        .map_err(|error| format!("{}: {}", error.code, error.message))
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            show_main_window(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            None,
        ))
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            let runtime = Arc::new(ProxyRuntime::new(&data_dir).map_err(any_error)?);
            tauri::async_runtime::block_on(runtime.start()).map_err(any_error)?;

            if runtime.config().autostart {
                if let Err(error) = app.autolaunch().enable() {
                    tracing::warn!(error = %error, "failed to enable autostart at launch");
                }
            }

            app.manage(AppRuntime {
                runtime,
                quitting: AtomicBool::new(false),
            });

            build_tray(app)?;

            if let Some(window) = app.get_webview_window("main") {
                let window_for_event = window.clone();
                window.on_window_event(move |event| {
                    if let WindowEvent::CloseRequested { api, .. } = event {
                        let state = window_for_event.app_handle().state::<AppRuntime>();
                        if !state.quitting.load(Ordering::SeqCst) {
                            api.prevent_close();
                            let _ = window_for_event.hide();
                        }
                    }
                });
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_overview,
            get_settings,
            save_settings,
            trigger_sync,
            clear_cache,
            get_logs,
            quick_translate
        ])
        .run(tauri::generate_context!())
        .expect("error while running TranslateRoute");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_view_never_serializes_secret_values() {
        let config = LocalConfig {
            edge_sync_token: "SECRET_SYNC_TOKEN_CANARY_999".to_string(),
            local_api_key: Some("SECRET_LOCAL_KEY_CANARY_999".to_string()),
            ..LocalConfig::default()
        };
        let view = settings_view(&config, "/tmp/translateroute-test");
        let rendered = serde_json::to_string(&view).unwrap();
        assert!(!rendered.contains("SECRET_SYNC_TOKEN_CANARY_999"));
        assert!(!rendered.contains("SECRET_LOCAL_KEY_CANARY_999"));
        assert!(view.edge_sync_token_configured);
        assert!(view.local_api_key_configured);
        assert_eq!(view.edge_sync_token_masked.as_deref(), Some("••••_999"));
        assert!(view
            .local_api_key_masked
            .as_deref()
            .unwrap()
            .starts_with("••••"));

        let empty = settings_view(&LocalConfig::default(), "/tmp");
        assert!(!empty.edge_sync_token_configured);
        assert_eq!(empty.edge_sync_token_masked, None);
        assert!(!empty.local_api_key_configured);
    }

    #[test]
    fn short_secrets_are_fully_masked() {
        assert_eq!(mask_secret("short-token").as_deref(), Some("••••••••"));
        assert_eq!(mask_secret(""), None);
        assert_eq!(mask_secret("   "), None);
        assert_eq!(
            mask_secret("tr-sync-1234567890").as_deref(),
            Some("••••7890")
        );
    }

    #[test]
    fn secret_updates_keep_replace_and_clear() {
        let keep = SecretUpdate::default();
        assert_eq!(keep.resolve("existing").unwrap(), "existing");
        assert_eq!(
            keep.resolve_optional(Some("existing")).unwrap().as_deref(),
            Some("existing")
        );
        assert_eq!(keep.resolve_optional(None).unwrap(), None);

        let replace = SecretUpdate {
            action: SecretAction::Replace,
            value: Some("  replacement  ".to_string()),
        };
        assert_eq!(replace.resolve("existing").unwrap(), "replacement");
        assert_eq!(
            replace
                .resolve_optional(None)
                .unwrap()
                .as_deref()
                .map(str::to_owned)
                .as_deref(),
            Some("replacement")
        );
        let empty = SecretUpdate {
            action: SecretAction::Replace,
            value: Some("  ".to_string()),
        };
        assert!(empty.resolve("existing").is_err());

        let clear = SecretUpdate {
            action: SecretAction::Clear,
            value: None,
        };
        assert_eq!(clear.resolve("existing").unwrap(), "");
        assert_eq!(clear.resolve_optional(Some("existing")).unwrap(), None);
    }
}
