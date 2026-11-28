use serde::Serialize;
use tauri::{AppHandle, Emitter, Url};
use tauri_plugin_updater::UpdaterExt;

const DEFAULT_UPDATE_ENDPOINT: &str =
    "https://github.com/nchapman/tacet/releases/latest/download/latest.json";

/// Compile-time updater minisign public key, injected by CI from `TAURI_UPDATER_PUBKEY`
/// (or configured via `plugins.updater.pubkey` in `tauri.conf.json`).
const BUILD_UPDATER_PUBKEY: Option<&str> = option_env!("TAURI_UPDATER_PUBKEY");

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    pub current_version: String,
    pub body: Option<String>,
    pub date: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub configured: bool,
    pub current_version: String,
    pub update: Option<UpdateInfo>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateProgressEvent {
    downloaded: u64,
    total: Option<u64>,
}

fn configured_pubkey() -> Option<&'static str> {
    BUILD_UPDATER_PUBKEY
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn build_updater(app: &AppHandle) -> Result<Option<tauri_plugin_updater::Updater>, String> {
    let Some(pubkey) = configured_pubkey() else {
        return Ok(None);
    };
    let endpoint = Url::parse(DEFAULT_UPDATE_ENDPOINT)
        .map_err(|err| format!("Invalid update endpoint URL: {err}"))?;
    let updater = app
        .updater_builder()
        .pubkey(pubkey)
        .endpoints(vec![endpoint])
        .map_err(|err| format!("Failed to configure updater endpoint: {err}"))?
        .build()
        .map_err(|err| format!("Failed to initialize updater: {err}"))?;
    Ok(Some(updater))
}

pub async fn check(app: &AppHandle) -> Result<UpdateCheckResult, String> {
    let current_version = app.package_info().version.to_string();
    let Some(updater) = build_updater(app)? else {
        return Ok(UpdateCheckResult {
            configured: false,
            current_version,
            update: None,
        });
    };

    let found = updater
        .check()
        .await
        .map_err(|err| format!("Update check failed: {err}"))?;

    let update = found.map(|u| UpdateInfo {
        version: u.version.clone(),
        current_version: u.current_version.clone(),
        body: u.body.clone(),
        date: u.date.map(|d| d.to_string()),
    });

    Ok(UpdateCheckResult {
        configured: true,
        current_version,
        update,
    })
}

pub async fn download_and_install(app: &AppHandle) -> Result<(), String> {
    let Some(updater) = build_updater(app)? else {
        return Err("Auto-updates are not enabled in this build.".into());
    };

    let Some(update) = updater
        .check()
        .await
        .map_err(|err| format!("Update check failed: {err}"))?
    else {
        return Err("Tacet Desktop is already up to date.".into());
    };

    let handle = app.clone();
    let mut downloaded: u64 = 0;
    update
        .download_and_install(
            move |chunk_len, content_len| {
                downloaded = downloaded.saturating_add(chunk_len as u64);
                let _ = handle.emit(
                    "desktop:update-progress",
                    UpdateProgressEvent {
                        downloaded,
                        total: content_len,
                    },
                );
            },
            || {},
        )
        .await
        .map_err(|err| format!("Failed to install update: {err}"))?;

    app.restart();
}
