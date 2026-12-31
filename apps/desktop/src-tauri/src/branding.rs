//! Runtime Enterprise Branding Chrome (Spec 018):
//! Dynamically downloads & caches enterprise icons per `enterprise_id + sha256`,
//! updates the running app icon (macOS Dock/Cmd+Tab, Windows/Linux window & taskbar),
//! main window title, system tray icon & tooltip, and BotDock floating mascot when
//! signed into an Enterprise Space, and cleanly resets everything back to BotSeat
//! defaults on sign-out or switching back to Personal Space.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::error::DesktopResult;

const MAX_REMOTE_BRAND_ICON_BYTES: usize = 4 * 1024 * 1024;
const BRANDING_EVENT_NAME: &str = "botseat:branding-updated";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrandingChromeApplyPayload {
    pub enterprise_id: String,
    pub revision: u64,
    pub brand_name: String,
    pub short_name: String,
    pub app_icon_url: Option<String>,
    pub app_icon_sha256: Option<String>,
    pub tray_icon_url: Option<String>,
    pub tray_icon_sha256: Option<String>,
    pub bot_dock_mascot_url: Option<String>,
    pub bot_dock_mascot_sha256: Option<String>,
    #[serde(default = "default_true")]
    pub enable_runtime_app_icon: bool,
    #[serde(default = "default_true")]
    pub enable_runtime_tray_icon: bool,
    #[serde(default = "default_true")]
    pub enable_bot_dock_branding: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BotDockBrandingState {
    pub mascot_data_url: Option<String>,
    pub short_name: Option<String>,
}

#[derive(Default)]
pub struct DesktopBrandingState {
    botdock: Mutex<BotDockBrandingState>,
    generation: AtomicU64,
}

impl DesktopBrandingState {
    fn next_generation(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn is_current(&self, generation: u64) -> bool {
        self.generation.load(Ordering::SeqCst) == generation
    }

    fn set_botdock(&self, next: BotDockBrandingState) {
        if let Ok(mut guard) = self.botdock.lock() {
            *guard = next;
        }
    }

    fn get_botdock(&self) -> BotDockBrandingState {
        self.botdock.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

fn sanitize_segment(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "enterprise".to_owned()
    } else {
        cleaned
    }
}

fn branding_cache_dir(app: &AppHandle, enterprise_id: &str) -> Option<PathBuf> {
    let base = app.path().app_cache_dir().ok()?;
    Some(
        base.join("enterprise-branding")
            .join(sanitize_segment(enterprise_id)),
    )
}

fn is_allowed_http_url(raw: &str) -> bool {
    url::Url::parse(raw)
        .map(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
        .unwrap_or(false)
}

async fn fetch_or_load_cached_icon(
    app: &AppHandle,
    enterprise_id: &str,
    slot: &str,
    url: &str,
    expected_sha256: Option<&str>,
) -> Option<Vec<u8>> {
    if !is_allowed_http_url(url) {
        return None;
    }
    let key = expected_sha256
        .map(sanitize_segment)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| hex::encode(Sha256::digest(url.as_bytes())));
    let cache_path = branding_cache_dir(app, enterprise_id)
        .map(|dir| dir.join(format!("{slot}-{}.bin", &key[..key.len().min(24)])));

    let expected_norm = expected_sha256
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()));

    if let Some(ref path) = cache_path
        && let Ok(cached) = tokio::fs::read(path).await
        && !cached.is_empty()
        && cached.len() <= MAX_REMOTE_BRAND_ICON_BYTES
        && expected_norm
            .as_deref()
            .is_none_or(|exp| hex::encode(Sha256::digest(&cached)) == exp)
    {
        return Some(cached);
    }

    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(6))
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .ok()?;
    let resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    if bytes.is_empty() || bytes.len() > MAX_REMOTE_BRAND_ICON_BYTES {
        return None;
    }
    let raw = bytes.to_vec();
    if let Some(ref exp) = expected_norm
        && hex::encode(Sha256::digest(&raw)) != *exp
    {
        tracing::warn!(slot, "Discarding branding asset due to SHA-256 mismatch");
        return None;
    }

    if let Some(ref path) = cache_path {
        if let Some(parent) = path.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        let _ = tokio::fs::write(path, &raw).await;
    }
    Some(raw)
}

fn decode_rgba_icon(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let img = image::load_from_memory(bytes).ok()?;
    let resized = if img.width() > 256 || img.height() > 256 {
        img.resize(256, 256, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    let rgba = resized.to_rgba8();
    let (w, h) = rgba.dimensions();
    Some((rgba.into_raw(), w, h))
}

fn sniff_data_url(bytes: &[u8]) -> Option<String> {
    let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        "image/jpeg"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        return None;
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    Some(format!("data:{mime};base64,{b64}"))
}

#[cfg(target_os = "macos")]
fn set_macos_application_icon(app: &AppHandle, png_or_img_bytes: Option<Vec<u8>>) {
    use objc2::AnyThread;
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::{MainThreadMarker, NSData};

    let _ = app.run_on_main_thread(move || {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let ns_app = NSApplication::sharedApplication(mtm);
        match png_or_img_bytes {
            Some(raw) => {
                let data = NSData::with_bytes(&raw);
                if let Some(img) = NSImage::initWithData(NSImage::alloc(), &data) {
                    unsafe {
                        ns_app.setApplicationIconImage(Some(&img));
                    }
                }
            }
            None => unsafe {
                ns_app.setApplicationIconImage(None);
            },
        }
    });
}

#[tauri::command]
pub async fn branding_apply_chrome(
    window: tauri::WebviewWindow,
    state: State<'_, DesktopBrandingState>,
    payload: BrandingChromeApplyPayload,
) -> DesktopResult<()> {
    crate::window::ensure_main_window(&window, "branding_apply_chrome")?;
    let my_gen = state.next_generation();
    let app = window.app_handle().clone();

    let title = if payload.brand_name.trim().is_empty() {
        "BotSeat"
    } else {
        payload.brand_name.trim()
    };

    // Fetch all required assets up front, aborting if a newer apply/reset superseded us.
    let app_icon_rgba = if payload.enable_runtime_app_icon {
        if let Some(ref icon_url) = payload.app_icon_url {
            fetch_or_load_cached_icon(
                &app,
                &payload.enterprise_id,
                "app_icon",
                icon_url,
                payload.app_icon_sha256.as_deref(),
            )
            .await
            .and_then(|bytes| decode_rgba_icon(&bytes))
        } else {
            None
        }
    } else {
        None
    };
    if !state.is_current(my_gen) {
        return Ok(());
    }

    let tray_rgba = if payload.enable_runtime_tray_icon {
        if let Some(ref tray_url) = payload.tray_icon_url {
            fetch_or_load_cached_icon(
                &app,
                &payload.enterprise_id,
                "tray_icon",
                tray_url,
                payload.tray_icon_sha256.as_deref(),
            )
            .await
            .and_then(|bytes| decode_rgba_icon(&bytes))
        } else {
            None
        }
    } else {
        None
    };
    if !state.is_current(my_gen) {
        return Ok(());
    }

    let mascot_data_url = if payload.enable_bot_dock_branding {
        if let Some(ref dock_url) = payload.bot_dock_mascot_url {
            fetch_or_load_cached_icon(
                &app,
                &payload.enterprise_id,
                "botdock",
                dock_url,
                payload.bot_dock_mascot_sha256.as_deref(),
            )
            .await
            .and_then(|bytes| sniff_data_url(&bytes))
        } else {
            None
        }
    } else {
        None
    };
    if !state.is_current(my_gen) {
        return Ok(());
    }

    let _ = window.set_title(title);

    // 1. Runtime application icon (always reset to default when URL is None or disabled)
    if let Some((rgba, w, h)) = app_icon_rgba {
        #[cfg(target_os = "macos")]
        {
            let mut png_buf = std::io::Cursor::new(Vec::new());
            if let Some(img_buf) = image::RgbaImage::from_raw(w, h, rgba.clone()) {
                let dyn_img = image::DynamicImage::ImageRgba8(img_buf);
                if dyn_img
                    .write_to(&mut png_buf, image::ImageFormat::Png)
                    .is_ok()
                {
                    set_macos_application_icon(&app, Some(png_buf.into_inner()));
                }
            }
        }
        let tauri_img = tauri::image::Image::new_owned(rgba, w, h);
        let _ = window.set_icon(tauri_img);
    } else {
        #[cfg(target_os = "macos")]
        set_macos_application_icon(&app, None);
        if let Some(default_icon) = app.default_window_icon().cloned() {
            let _ = window.set_icon(default_icon);
        }
    }

    // 2. Runtime system tray icon & tooltip
    if payload.enable_runtime_tray_icon {
        let tooltip = if payload.short_name.trim().is_empty() {
            title
        } else {
            payload.short_name.trim()
        };
        crate::tray::apply_branding_tray(&app, tray_rgba, Some(tooltip));
    } else {
        crate::tray::reset_branding_tray(&app);
    }

    // 3. Runtime BotDock mascot branding
    let next_botdock = if payload.enable_bot_dock_branding {
        BotDockBrandingState {
            mascot_data_url,
            short_name: Some(if payload.short_name.trim().is_empty() {
                title.to_owned()
            } else {
                payload.short_name.trim().to_owned()
            }),
        }
    } else {
        BotDockBrandingState::default()
    };
    state.set_botdock(next_botdock.clone());
    let _ = app.emit(BRANDING_EVENT_NAME, &next_botdock);

    Ok(())
}

#[tauri::command]
pub fn branding_reset_chrome(
    window: tauri::WebviewWindow,
    state: State<'_, DesktopBrandingState>,
) -> DesktopResult<()> {
    crate::window::ensure_main_window(&window, "branding_reset_chrome")?;
    let _ = state.next_generation();
    let app = window.app_handle();
    let default_title = app.config().product_name.as_deref().unwrap_or("BotSeat");
    let _ = window.set_title(default_title);

    #[cfg(target_os = "macos")]
    set_macos_application_icon(app, None);

    if let Some(default_icon) = app.default_window_icon().cloned() {
        let _ = window.set_icon(default_icon);
    }

    crate::tray::reset_branding_tray(app);

    let cleared = BotDockBrandingState::default();
    state.set_botdock(cleared.clone());
    let _ = app.emit(BRANDING_EVENT_NAME, &cleared);
    Ok(())
}

#[tauri::command]
pub fn branding_get_botdock_state(
    state: State<'_, DesktopBrandingState>,
) -> DesktopResult<BotDockBrandingState> {
    Ok(state.get_botdock())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_segment_strips_path_traversal() {
        assert_eq!(sanitize_segment("../etc/passwd"), "etcpasswd");
        assert_eq!(sanitize_segment("ent-123_abc"), "ent-123_abc");
        assert_eq!(sanitize_segment(""), "enterprise");
    }

    #[test]
    fn allowed_http_url_rejects_file_and_javascript() {
        assert!(is_allowed_http_url(
            "https://hub.corp.com/api/v1/public/branding/assets/1"
        ));
        assert!(!is_allowed_http_url("file:///etc/passwd"));
        assert!(!is_allowed_http_url("javascript:alert(1)"));
    }
}
