#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod discovery;
mod endpoint;
mod media;
mod updater;

use tauri::{webview::NewWindowResponse, Manager, Url, WebviewWindowBuilder};
use tauri_plugin_window_state::StateFlags;

#[tauri::command]
async fn discover_servers(app: tauri::AppHandle) -> Result<discovery::DiscoverySummary, String> {
    app.state::<discovery::DiscoveryManager>()
        .discover(app.clone())
        .await
}

#[tauri::command]
fn cancel_server_discovery(app: tauri::AppHandle) {
    app.state::<discovery::DiscoveryManager>().cancel();
}

#[tauri::command]
async fn endpoint_list_devices(
    app: tauri::AppHandle,
) -> Result<Vec<endpoint::AudioDevice>, String> {
    app.state::<endpoint::EndpointManager>()
        .list_devices()
        .await
}

#[tauri::command]
async fn endpoint_start(
    app: tauri::AppHandle,
    req: endpoint::EndpointStartRequest,
) -> Result<endpoint::EndpointStartResult, String> {
    app.state::<endpoint::EndpointManager>().start(req).await
}

#[tauri::command]
async fn endpoint_stop(app: tauri::AppHandle) -> Result<(), String> {
    app.state::<endpoint::EndpointManager>().stop().await;
    Ok(())
}

#[tauri::command]
fn media_update_state(app: tauri::AppHandle, state: media::MediaStateUpdate) {
    app.state::<media::MediaController>().update(state);
}

/// OS hostname of the machine running the desktop app. The web layer sends this on
/// player registration so the server can show a stable, machine-meaningful device
/// name (browsers can't read it and fall back to reverse-DNS / UA).
#[tauri::command]
fn hostname() -> String {
    #[cfg(windows)]
    {
        std::env::var("COMPUTERNAME").unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("hostname")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().trim_end_matches('.').to_string())
            .unwrap_or_default()
    }
}

#[tauri::command]
async fn desktop_check_update(app: tauri::AppHandle) -> Result<updater::UpdateCheckResult, String> {
    updater::check(&app).await
}

#[tauri::command]
async fn desktop_install_update(app: tauri::AppHandle) -> Result<(), String> {
    updater::download_and_install(&app).await
}

fn is_local_page(url: &Url, dev_origin: Option<&Url>) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    if let Some(dev) = dev_origin {
        return url.origin() == dev.origin();
    }
    url.port().is_none()
        && if cfg!(target_os = "windows") {
            url.scheme() == "http" && url.host_str() == Some("tauri.localhost")
        } else {
            url.scheme() == "tauri" && url.host_str() == Some("localhost")
        }
}

fn main() {
    tauri::Builder::default()
        .manage(discovery::DiscoveryManager::default())
        .manage(endpoint::EndpointManager::default())
        .manage(media::MediaController::default())
        .invoke_handler(tauri::generate_handler![
            discover_servers,
            cancel_server_discovery,
            endpoint_list_devices,
            endpoint_start,
            endpoint_stop,
            media_update_state,
            hostname,
            desktop_check_update,
            desktop_install_update,
        ])
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(StateFlags::SIZE | StateFlags::POSITION | StateFlags::MAXIMIZED)
                .build(),
        )
        .setup(|app| {
            let dev_origin = if tauri::is_dev() {
                app.config().build.dev_url.clone()
            } else {
                None
            };
            let window = WebviewWindowBuilder::from_config(app, &app.config().app.windows[0])?
                // Start dragging before the webview regains focus after clicking an unfocused window.
                .accept_first_mouse(true);
            #[cfg(target_os = "macos")]
            let (window, chrome) = (
                window
                    .title_bar_style(tauri::TitleBarStyle::Overlay)
                    .hidden_title(true)
                    // Wry sizes the AppKit titlebar container; y isn't the button's top inset.
                    // 26pt places the native button centers on our 48pt toolbar's midline.
                    .traffic_light_position(tauri::LogicalPosition::new(14., 26.)),
                "traffic-lights",
            );
            #[cfg(not(target_os = "macos"))]
            let (window, chrome) = (window.decorations(false), "window-buttons");

            // The bundled UI can use the titlebar slot without guessing the OS from its user agent.
            let window = window
                .initialization_script(format!(
                    "Object.defineProperty(window, '__TACET_TITLEBAR__', {{ value: '{chrome}' }})"
                ))
                .on_navigation(move |url| is_local_page(url, dev_origin.as_ref()))
                .on_new_window(|_, _| NewWindowResponse::Deny)
                .build()?;
            app.state::<media::MediaController>()
                .init(app.handle(), &window);
            #[cfg(target_os = "macos")]
            {
                let win = window.clone();
                window.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        let _ = win.hide();
                    }
                });
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("unable to build Tacet Desktop")
        .run(|app, event| match event {
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen {
                has_visible_windows: false,
                ..
            } => {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            tauri::RunEvent::Exit => {
                app.state::<media::MediaController>().shutdown();
                app.state::<endpoint::EndpointManager>().stop_blocking();
            }
            _ => {}
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_stays_in_the_embedded_app() {
        let local = if cfg!(target_os = "windows") {
            "http://tauri.localhost/settings"
        } else {
            "tauri://localhost/settings"
        };
        assert!(is_local_page(&Url::parse(local).unwrap(), None));
        let dev = Url::parse("http://127.0.0.1:1420").unwrap();
        assert!(is_local_page(&dev.join("/settings").unwrap(), Some(&dev)));
        assert!(!is_local_page(&dev, None));
        for other in [
            "tauri://localhost.example",
            "http://tauri.localhost:8888",
            "http://nas.local:4320",
            "file:///tmp/test",
        ] {
            let other = Url::parse(other).unwrap();
            assert!(!is_local_page(&other, None));
            assert!(!is_local_page(&other, Some(&dev)));
        }
    }
}
