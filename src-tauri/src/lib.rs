use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_updater::UpdaterExt;
use translateroute_core::{
    EventLog, LocalConfig, ProxyRuntime, RoutingMode, RuntimeStatus, SyncOutcome,
    DeepLxStatusView, DeepLxTranslation, TranslationResult, TrayIconMode, UsageSummary,
};

const MAIN_TRAY_ID: &str = "main-tray";
const RELEASE_LATEST_URL: &str = "https://github.com/FanCloudServer/TranslateRoute/releases/latest";
const UPDATE_PROGRESS_EVENT: &str = "update-progress";

/// Monochrome glyph for macOS menu bars / light taskbars.
const TRAY_ICON_TEMPLATE_BYTES: &[u8] = include_bytes!("../icons/tray-icon.png");
/// Monochrome glyph tuned for Windows dark taskbars.
const TRAY_ICON_LIGHT_BYTES: &[u8] = include_bytes!("../icons/tray-icon-light.png");
/// Full-bleed color icon for the `app` tray mode (crisp at Windows DPI scales).
const TRAY_ICON_APP_BYTES: &[u8] = include_bytes!("../icons/tray-icon-app.png");

/// Upper bound for a user-provided tray icon file.
const MAX_CUSTOM_TRAY_ICON_BYTES: u64 = 2 * 1024 * 1024;

struct AppRuntime {
    runtime: Arc<ProxyRuntime>,
    dlx: Arc<translateroute_core::dlx_supervisor::DlxSupervisor>,
    quitting: AtomicBool,
}

#[derive(Debug, Serialize)]
struct DeepLxPanelView {
    config: DeepLxStatusView,
    builtin_dlx: translateroute_core::dlx_supervisor::DlxStatus,
    local_endpoint: String,
    sync_configured: bool,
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
    show_tray_icon: bool,
    tray_icon_mode: TrayIconMode,
    custom_tray_icon_path: String,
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
    #[serde(default = "default_show_tray_icon")]
    show_tray_icon: bool,
    #[serde(default)]
    tray_icon_mode: TrayIconMode,
    #[serde(default)]
    custom_tray_icon_path: String,
    #[serde(default)]
    edge_sync_token: SecretUpdate,
    #[serde(default)]
    local_api_key: SecretUpdate,
}

fn default_show_tray_icon() -> bool {
    true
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
        show_tray_icon: config.show_tray_icon,
        tray_icon_mode: config.tray_icon_mode,
        custom_tray_icon_path: config.custom_tray_icon_path.clone(),
        data_dir: data_dir.to_string(),
    }
}

fn any_error(message: impl std::fmt::Display) -> Box<dyn std::error::Error> {
    Box::new(std::io::Error::other(message.to_string()))
}

fn show_main_window(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn hide_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
    #[cfg(target_os = "macos")]
    {
        // Always hide the Dock icon when the main window is closed on macOS;
        // the proxy keeps running in the background and can be reopened from
        // the menu bar tray icon, Launchpad, Spotlight, or /Applications.
        let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);
    }
}

fn toggle_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        if window.is_visible().unwrap_or(false) {
            hide_main_window(app);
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

/// Resolve the tray image for `mode`, returning the decoded image and whether
/// it should be drawn as a macOS template (system-recolored) image.
fn resolve_tray_icon(
    mode: TrayIconMode,
    custom_path: &str,
) -> Result<(Image<'static>, bool), String> {
    match mode {
        TrayIconMode::Template => {
            #[cfg(target_os = "macos")]
            {
                let image = Image::from_bytes(TRAY_ICON_TEMPLATE_BYTES)
                    .map_err(|error| format!("内置托盘图标解码失败：{error}"))?;
                Ok((image, true))
            }
            #[cfg(not(target_os = "macos"))]
            {
                let image = Image::from_bytes(TRAY_ICON_LIGHT_BYTES)
                    .map_err(|error| format!("内置托盘图标解码失败：{error}"))?;
                Ok((image, false))
            }
        }
        TrayIconMode::Dark => {
            let image = Image::from_bytes(TRAY_ICON_TEMPLATE_BYTES)
                .map_err(|error| format!("内置托盘图标解码失败：{error}"))?;
            Ok((image, false))
        }
        TrayIconMode::App => {
            let image = Image::from_bytes(TRAY_ICON_APP_BYTES)
                .map_err(|error| format!("应用图标解码失败：{error}"))?;
            Ok((image, false))
        }
        TrayIconMode::Custom => resolve_custom_tray_icon(custom_path),
    }
}

fn resolve_custom_tray_icon(custom_path: &str) -> Result<(Image<'static>, bool), String> {
    let path = custom_path.trim();
    if path.is_empty() {
        return Err("自定义托盘图标路径不能为空".to_string());
    }
    if path.contains('\0') {
        return Err("自定义托盘图标路径不能包含 NUL 字符".to_string());
    }
    let path = std::path::Path::new(path);
    let metadata = std::fs::metadata(path)
        .map_err(|error| format!("无法读取自定义托盘图标 {}：{error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("自定义托盘图标路径不是文件：{}", path.display()));
    }
    if metadata.len() > MAX_CUSTOM_TRAY_ICON_BYTES {
        return Err("自定义托盘图标不能超过 2 MB".to_string());
    }
    let image = Image::from_path(path).map_err(|error| {
        format!(
            "自定义托盘图标无法解码（仅支持 PNG / ICO）：{}：{error}",
            path.display()
        )
    })?;
    Ok((image, false))
}

/// Push an already resolved tray icon (and visibility) to the live tray without
/// recreating it, so the settings change is visible immediately.
fn apply_tray_settings(app: &AppHandle, resolved: Option<(Image<'static>, bool)>, visible: bool) {
    let Some(tray) = app.tray_by_id(MAIN_TRAY_ID) else {
        tracing::warn!("tray icon '{}' is not available", MAIN_TRAY_ID);
        return;
    };
    if let Some((image, is_template)) = resolved {
        #[cfg(target_os = "macos")]
        {
            // `set_icon_templated` sets icon + template flag atomically (no flicker).
            let result = if is_template {
                tray.set_icon_templated(Some(image))
            } else {
                tray.set_icon(Some(image))
            };
            if let Err(error) = result {
                tracing::warn!(%error, "failed to update tray icon");
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = is_template;
            if let Err(error) = tray.set_icon(Some(image)) {
                tracing::warn!(%error, "failed to update tray icon");
            }
        }
    }
    if let Err(error) = tray.set_visible(visible) {
        tracing::warn!(%error, "failed to update tray visibility");
    }
}

fn build_tray(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let config = app.state::<AppRuntime>().runtime.config();
    let open_item = MenuItem::with_id(app, "open", "打开面板", true, None::<&str>)?;
    let sync_item = MenuItem::with_id(app, "sync", "立即同步", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open_item, &sync_item, &quit_item])?;

    let (icon, is_template) =
        match resolve_tray_icon(config.tray_icon_mode, &config.custom_tray_icon_path) {
            Ok(resolved) => resolved,
            Err(error) => {
                tracing::warn!(
                    %error,
                    mode = %config.tray_icon_mode,
                    "failed to load configured tray icon; falling back to the template icon"
                );
                resolve_tray_icon(TrayIconMode::Template, "").map_err(any_error)?
            }
        };

    let builder = TrayIconBuilder::with_id(MAIN_TRAY_ID)
        .tooltip("TranslateRoute")
        .menu(&menu)
        .show_menu_on_left_click(false);

    #[cfg(target_os = "macos")]
    let builder = if is_template {
        builder.icon_templated(icon)
    } else {
        builder.icon(icon)
    };
    #[cfg(not(target_os = "macos"))]
    let builder = {
        let _ = is_template;
        builder.icon(icon)
    };

    let tray = builder
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_main_window(app),
            "sync" => spawn_sync(app),
            "quit" => {
                let state = app.state::<AppRuntime>();
                state.quitting.store(true, Ordering::SeqCst);
                let runtime = state.runtime.clone();
                let dlx = state.dlx.clone();
                let app_handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    dlx.shutdown();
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

    // Keep the tray around with a stable id; later settings changes toggle
    // visibility through `app.tray_by_id(MAIN_TRAY_ID)`.
    tray.set_visible(config.show_tray_icon)?;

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
        show_tray_icon: config.show_tray_icon,
        tray_icon_mode: config.tray_icon_mode,
        custom_tray_icon_path: config.custom_tray_icon_path,
    };

    // Resolve the requested tray icon *before* persisting so a bad custom path
    // fails the save instead of leaving an unusable config behind.
    let resolved_tray_icon =
        match resolve_tray_icon(updated.tray_icon_mode, &updated.custom_tray_icon_path) {
            Ok(resolved) => Some(resolved),
            Err(error) => {
                if updated.show_tray_icon && updated.tray_icon_mode == TrayIconMode::Custom {
                    return Err(format!("自定义托盘图标无效：{error}"));
                }
                tracing::warn!(
                    %error,
                    mode = %updated.tray_icon_mode,
                    "custom tray icon could not be loaded; keeping the current tray icon"
                );
                None
            }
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

    apply_tray_settings(&app, resolved_tray_icon, updated.show_tray_icon);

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


#[tauri::command]
fn get_deeplx_status(state: State<'_, AppRuntime>) -> DeepLxPanelView {
    let status = state.runtime.status();
    DeepLxPanelView {
        config: state.runtime.deeplx_status(),
        builtin_dlx: state.dlx.status(),
        local_endpoint: format!("http://127.0.0.1:{}/translate", status.port),
        sync_configured: status.sync_configured,
    }
}

#[tauri::command]
fn set_builtin_dlx(state: State<'_, AppRuntime>, enabled: bool) -> Result<(), String> {
    state.dlx.set_enabled(enabled)
}

#[tauri::command(rename_all = "snake_case")]
async fn test_deeplx(
    state: State<'_, AppRuntime>,
    text: String,
    source_lang: String,
    target_lang: String,
) -> Result<DeepLxTranslation, String> {
    state.runtime
        .test_deeplx(&text, &source_lang, &target_lang)
        .await
        .map_err(|error| error.to_string())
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

#[derive(Debug, Clone, Serialize)]
struct UpdateCheckResult {
    current_version: String,
    available: bool,
    latest_version: Option<String>,
    notes: Option<String>,
    pub_date: Option<String>,
    can_auto_install: bool,
    release_url: String,
    fallback_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct UpdateProgressEvent {
    stage: String,
    downloaded: u64,
    total: Option<u64>,
    percent: Option<u8>,
}

fn normalize_version(raw: &str) -> &str {
    raw.trim().trim_start_matches(['v', 'V']).trim()
}

fn parse_version(raw: &str) -> Option<semver::Version> {
    semver::Version::parse(normalize_version(raw)).ok()
}

/// Whether `latest` is a newer release than `current`.
///
/// Falls back to a plain inequality when either side is not strict semver
/// (for example a hand-written tag), so a genuinely different release tag is
/// still surfaced to the user.
fn is_newer_version(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => normalize_version(latest) != normalize_version(current),
    }
}

fn emit_update_progress(
    app: &AppHandle,
    stage: &str,
    downloaded: u64,
    total: Option<u64>,
    percent: Option<u8>,
) {
    let payload = UpdateProgressEvent {
        stage: stage.to_string(),
        downloaded,
        total,
        percent,
    };
    if let Err(error) = app.emit(UPDATE_PROGRESS_EVENT, payload) {
        tracing::warn!(%error, "failed to emit update progress");
    }
}

/// Second-chance check against the public GitHub Releases redirect URL.
///
/// Uses `github.com/.../releases/latest` instead of `api.github.com` to avoid
/// anonymous 60 req/hour IP rate limits. Used when the signed updater manifest
/// (`latest.json`) is missing or unreachable; such checks cannot auto-install
/// because there is no signed artifact metadata.
async fn check_update_via_github(current_version: &str) -> Result<UpdateCheckResult, String> {
    let client = reqwest::Client::builder()
        .user_agent(format!("TranslateRoute/{current_version}"))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|error| format!("无法初始化更新检查：{error}"))?;

    let response = client
        .head(RELEASE_LATEST_URL)
        .send()
        .await
        .map_err(|error| format!("无法连接 GitHub Releases：{error}"))?;

    if !response.status().is_success() {
        return Err(format!(
            "GitHub Releases 返回 HTTP {}",
            response.status().as_u16()
        ));
    }

    let final_url = response.url().clone();
    let tag = final_url
        .path()
        .rsplit("/releases/tag/")
        .next()
        .filter(|segment| *segment != final_url.path())
        .map(|segment| segment.trim_matches('/'))
        .map(normalize_version)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "GitHub Releases 未返回有效版本号".to_string())?
        .to_string();

    let available = is_newer_version(&tag, current_version);
    let release_url = if final_url.scheme() == "https" {
        final_url.into()
    } else {
        RELEASE_LATEST_URL.to_string()
    };

    Ok(UpdateCheckResult {
        current_version: current_version.to_string(),
        available,
        latest_version: Some(tag),
        notes: None,
        pub_date: None,
        can_auto_install: false,
        release_url,
        fallback_reason: available
            .then(|| "自动更新通道暂不可用，请前往 Release 页面下载".to_string()),
    })
}

#[tauri::command(rename_all = "snake_case")]
fn open_external_url(url: String) -> Result<(), String> {
    let validated = validate_external_url(&url)?;
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut cmd = std::process::Command::new("open");
        cmd.arg(&validated);
        cmd
    };
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut cmd = std::process::Command::new("rundll32");
        cmd.args(["url.dll,FileProtocolHandler", &validated]);
        cmd
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = {
        let mut cmd = std::process::Command::new("xdg-open");
        cmd.arg(&validated);
        cmd
    };

    command
        .spawn()
        .map_err(|error| format!("无法打开系统浏览器：{error}"))?;
    Ok(())
}

fn validate_external_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return Err("无效的外部链接".to_string());
    }
    let parsed = reqwest::Url::parse(trimmed).map_err(|_| "无效的外部链接".to_string())?;
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return Err("仅支持打开 http/https 链接".to_string());
    }
    if parsed.host_str().is_none() {
        return Err("无效的外部链接".to_string());
    }
    Ok(parsed.into())
}

#[tauri::command(rename_all = "snake_case")]
async fn check_update(app: AppHandle) -> Result<UpdateCheckResult, String> {
    let current_version = app.package_info().version.to_string();

    let updater_outcome = match app.updater() {
        Ok(updater) => Some(updater.check().await),
        Err(error) => {
            tracing::warn!(%error, "updater plugin unavailable; using GitHub fallback");
            None
        }
    };

    match updater_outcome {
        Some(Ok(Some(update))) => Ok(UpdateCheckResult {
            current_version,
            available: true,
            latest_version: Some(update.version.clone()),
            notes: update.body.clone(),
            pub_date: update.date.map(|date| date.to_string()),
            can_auto_install: true,
            release_url: RELEASE_LATEST_URL.to_string(),
            fallback_reason: None,
        }),
        Some(Ok(None)) => Ok(UpdateCheckResult {
            current_version: current_version.clone(),
            available: false,
            latest_version: Some(current_version),
            notes: None,
            pub_date: None,
            can_auto_install: false,
            release_url: RELEASE_LATEST_URL.to_string(),
            fallback_reason: None,
        }),
        Some(Err(error)) => {
            tracing::warn!(
                %error,
                "signed update manifest unavailable; using GitHub fallback"
            );
            check_update_via_github(&current_version).await.map_err(|fallback_error| {
                format!(
                    "更新检查失败：暂时无法连接更新服务（{error}）；GitHub Releases 亦不可用（{fallback_error}）。请稍后重试或前往 {RELEASE_LATEST_URL} 手动下载。"
                )
            })
        }
        None => check_update_via_github(&current_version).await.map_err(|fallback_error| {
            format!(
                "更新检查失败：内置更新器不可用；GitHub Releases 亦不可用（{fallback_error}）。请稍后重试或前往 {RELEASE_LATEST_URL} 手动下载。"
            )
        }),
    }
}

#[tauri::command(rename_all = "snake_case")]
async fn install_update(app: AppHandle, state: State<'_, AppRuntime>) -> Result<(), String> {
    let updater = app
        .updater()
        .map_err(|error| format!("更新器不可用：{error}"))?;
    let Some(update) = updater
        .check()
        .await
        .map_err(|error| format!("检查更新失败：{error}"))?
    else {
        return Err("当前已是最新版本".to_string());
    };

    emit_update_progress(&app, "downloading", 0, None, Some(0));

    let progress_app = app.clone();
    let downloaded = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let downloaded_progress = downloaded.clone();
    let downloaded_finish = downloaded.clone();
    let mut last_emitted_bytes: u64 = 0;
    let mut last_percent: Option<u8> = Some(0);

    let download_result = update
        .download_and_install(
            move |chunk_len, content_len| {
                let downloaded = downloaded_progress.fetch_add(chunk_len as u64, Ordering::Relaxed)
                    + chunk_len as u64;
                let percent = content_len
                    .filter(|total| *total > 0)
                    .map(|total| ((downloaded.min(total) * 100) / total).min(100) as u8);
                let should_emit = percent != last_percent
                    || (percent.is_none() && downloaded - last_emitted_bytes >= 512 * 1024);
                if should_emit {
                    last_percent = percent;
                    last_emitted_bytes = downloaded;
                    emit_update_progress(
                        &progress_app,
                        "downloading",
                        downloaded,
                        content_len,
                        percent,
                    );
                }
            },
            {
                let finish_app = app.clone();
                move || {
                    emit_update_progress(
                        &finish_app,
                        "installing",
                        downloaded_finish.load(Ordering::Relaxed),
                        None,
                        Some(100),
                    );
                }
            },
        )
        .await;

    download_result.map_err(|error| format!("更新下载或安装失败：{error}"))?;

    // Release the local 127.0.0.1 listener before the new build starts so the
    // fresh process can bind the same port immediately.
    state.quitting.store(true, Ordering::SeqCst);
    state.dlx.shutdown();
    state.runtime.stop().await;

    app.restart()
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
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            let runtime = Arc::new(ProxyRuntime::new(&data_dir).map_err(any_error)?);
            tauri::async_runtime::block_on(runtime.start()).map_err(any_error)?;

            if runtime.config().autostart {
                if let Err(error) = app.autolaunch().enable() {
                    tracing::warn!(error = %error, "failed to enable autostart at launch");
                }
            }

            let binary = std::env::current_exe()?.with_file_name(if cfg!(windows) {
                "translateroute-dlx.exe"
            } else {
                "translateroute-dlx"
            });
            let dlx = Arc::new(translateroute_core::dlx_supervisor::DlxSupervisor::new(
                runtime.state().shared.clone(), binary, data_dir,
            ));
            app.manage(AppRuntime {
                runtime, dlx,
                quitting: AtomicBool::new(false),
            });

            build_tray(app)?;

            if let Some(window) = app.get_webview_window("main") {
                let window_for_event = window.clone();
                window.on_window_event(move |event| {
                    if let WindowEvent::CloseRequested { api, .. } = event {
                        let app_handle = window_for_event.app_handle();
                        let state = app_handle.state::<AppRuntime>();
                        if state.quitting.load(Ordering::SeqCst) {
                            return;
                        }
                        if state.runtime.config().show_tray_icon {
                            // Minimize to the tray (and hide the macOS Dock icon);
                            // quitting goes through the tray menu.
                            api.prevent_close();
                            hide_main_window(app_handle);
                        } else {
                            // Without a tray icon a hidden window would strand an
                            // invisible background proxy on Linux/Windows, so
                            // closing there shuts the app down gracefully.
                            // macOS keeps the Dock icon so clicking it reopens the window.
                            #[cfg(target_os = "macos")]
                            {
                                api.prevent_close();
                                hide_main_window(app_handle);
                            }
                            #[cfg(not(target_os = "macos"))]
                            {
                                api.prevent_close();
                                state.quitting.store(true, Ordering::SeqCst);
                                let runtime = state.runtime.clone();
                                let dlx = state.dlx.clone();
                                let app_handle = app_handle.clone();
                                tauri::async_runtime::spawn(async move {
                                    dlx.shutdown();
                                    runtime.stop().await;
                                    app_handle.exit(0);
                                });
                            }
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
            get_deeplx_status,
            set_builtin_dlx,
            test_deeplx,
            quick_translate,
            check_update,
            install_update,
            open_external_url
        ])
        .build(tauri::generate_context!())
        .expect("error while building TranslateRoute")
        .run(|_app_handle, _event| {
            if matches!(&_event, tauri::RunEvent::Exit) {
                _app_handle.state::<AppRuntime>().dlx.shutdown();
            }
            // macOS keeps running without a tray icon; the Dock icon reopens
            // the (hidden) main window.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = _event {
                show_main_window(_app_handle);
            }
        });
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
    fn settings_view_exposes_tray_settings() {
        let config = LocalConfig {
            show_tray_icon: false,
            tray_icon_mode: TrayIconMode::Dark,
            custom_tray_icon_path: "/tmp/custom-tray.png".to_string(),
            ..LocalConfig::default()
        };
        let view = settings_view(&config, "/tmp");
        assert!(!view.show_tray_icon);
        assert_eq!(view.tray_icon_mode, TrayIconMode::Dark);
        assert_eq!(view.custom_tray_icon_path, "/tmp/custom-tray.png");

        let rendered = serde_json::to_string(&view).unwrap();
        assert!(rendered.contains("\"show_tray_icon\":false"));
        assert!(rendered.contains("\"tray_icon_mode\":\"dark\""));
    }

    #[test]
    fn builtin_tray_modes_resolve() {
        let (_, template_is_template) = resolve_tray_icon(TrayIconMode::Template, "").unwrap();
        #[cfg(target_os = "macos")]
        assert!(template_is_template);
        #[cfg(not(target_os = "macos"))]
        assert!(!template_is_template);
        assert!(!resolve_tray_icon(TrayIconMode::Dark, "").unwrap().1);
        assert!(!resolve_tray_icon(TrayIconMode::App, "").unwrap().1);
    }

    #[test]
    fn custom_tray_icon_requires_a_readable_png_or_ico() {
        assert!(resolve_tray_icon(TrayIconMode::Custom, "   ").is_err());
        assert!(resolve_tray_icon(TrayIconMode::Custom, "").is_err());
        assert!(resolve_tray_icon(TrayIconMode::Custom, "/definitely/missing/tray.png").is_err());

        let path = std::env::temp_dir().join(format!(
            "translateroute-tray-test-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, TRAY_ICON_TEMPLATE_BYTES).unwrap();
        let resolved = resolve_tray_icon(TrayIconMode::Custom, &path.display().to_string());
        let _ = std::fs::remove_file(&path);
        assert!(resolved.is_ok(), "custom PNG should decode");
        assert!(!resolved.unwrap().1);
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

    #[test]
    fn version_comparison_handles_patch_bumps() {
        assert!(is_newer_version("0.1.3", "0.1.2"));
        assert!(!is_newer_version("0.1.2", "0.1.2"));
        assert!(is_newer_version("0.1.10", "0.1.2"));
        assert!(!is_newer_version("0.1.2", "0.1.10"));
    }

    #[test]
    fn version_comparison_handles_minor_major_and_prefixes() {
        assert!(is_newer_version("0.2.0", "0.1.9"));
        assert!(is_newer_version("1.0.0", "0.99.99"));
        assert!(!is_newer_version("0.9.9", "1.0.0"));
        assert!(is_newer_version("v0.1.3", "0.1.2"));
        assert!(is_newer_version("  V0.2.0  ", "v0.1.2"));
        assert!(!is_newer_version("v0.1.2", "0.1.2"));
    }

    #[test]
    fn version_comparison_uses_calver_style_fallbacks() {
        // Non-semver tags still surface as an available update when different.
        assert!(is_newer_version("2026.12.01", "0.1.2"));
        assert!(!is_newer_version("nightly", "nightly"));
    }

    #[test]
    fn update_check_result_serializes_snake_case_fields() {
        let result = UpdateCheckResult {
            current_version: "0.1.2".to_string(),
            available: true,
            latest_version: Some("0.1.3".to_string()),
            notes: Some("notes".to_string()),
            pub_date: Some("2026-12-10T00:00:00Z".to_string()),
            can_auto_install: false,
            release_url: RELEASE_LATEST_URL.to_string(),
            fallback_reason: Some("fallback".to_string()),
        };
        let rendered = serde_json::to_value(&result).unwrap();
        assert_eq!(rendered["current_version"], "0.1.2");
        assert_eq!(rendered["available"], true);
        assert_eq!(rendered["can_auto_install"], false);
        assert_eq!(rendered["fallback_reason"], "fallback");
    }
}
