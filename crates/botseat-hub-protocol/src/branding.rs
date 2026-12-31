//! Shared wire contract for Enterprise Brand Management & Client Appearance Customization.
//!
//! Pure data types with zero IO or platform dependencies so BotSeat Hub, Desktop, and Mobile
//! clients can deserialize the exact same public branding payload cleanly and backward-compatibly.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct BrandingIdentity {
    #[serde(default)]
    pub brand_name: String,
    #[serde(default)]
    pub short_name: String,
    #[serde(default)]
    pub slogan: String,
    #[serde(default)]
    pub console_subtitle: String,
    #[serde(default)]
    pub copyright_text: String,
    #[serde(default)]
    pub hide_powered_by: bool,
    #[serde(default)]
    pub hide_public_links: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BrandingLogin {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default = "default_hero_mode")]
    pub hero_mode: String,
    #[serde(default = "default_true")]
    pub show_hero_chips: bool,
    #[serde(default)]
    pub notice: String,
    #[serde(default = "default_bg_fit")]
    pub background_fit: String,
    #[serde(default = "default_bg_overlay_opacity")]
    pub background_overlay_opacity: f64,
}

fn default_hero_mode() -> String {
    "default_matrix".to_owned()
}
fn default_bg_fit() -> String {
    "cover".to_owned()
}
fn default_bg_overlay_opacity() -> f64 {
    0.32
}
fn default_true() -> bool {
    true
}

impl Default for BrandingLogin {
    fn default() -> Self {
        Self {
            title: String::new(),
            subtitle: String::new(),
            hero_mode: default_hero_mode(),
            show_hero_chips: true,
            notice: String::new(),
            background_fit: default_bg_fit(),
            background_overlay_opacity: default_bg_overlay_opacity(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BrandingTheme {
    #[serde(default = "default_accent_color")]
    pub accent_color: String,
    #[serde(default = "default_appearance")]
    pub default_appearance: String,
    #[serde(default = "default_true")]
    pub allow_user_theme_override: bool,
}

fn default_accent_color() -> String {
    "black".to_owned()
}
fn default_appearance() -> String {
    "system".to_owned()
}

impl Default for BrandingTheme {
    fn default() -> Self {
        Self {
            accent_color: default_accent_color(),
            default_appearance: default_appearance(),
            allow_user_theme_override: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct BrandingWorkspace {
    #[serde(default)]
    pub welcome_title: String,
    #[serde(default)]
    pub welcome_subtitle: String,
    #[serde(default)]
    pub support_contact: String,
    #[serde(default)]
    pub help_center_url: String,
    #[serde(default)]
    pub privacy_policy_url: String,
    #[serde(default)]
    pub terms_of_service_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BrandingWatermark {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_watermark_template")]
    pub template: String,
    #[serde(default = "default_watermark_opacity")]
    pub opacity: f64,
    #[serde(default = "default_watermark_angle")]
    pub angle: i32,
}

fn default_watermark_template() -> String {
    "{displayName} · {email}".to_owned()
}
fn default_watermark_opacity() -> f64 {
    0.08
}
fn default_watermark_angle() -> i32 {
    -24
}

impl Default for BrandingWatermark {
    fn default() -> Self {
        Self {
            enabled: false,
            template: default_watermark_template(),
            opacity: default_watermark_opacity(),
            angle: default_watermark_angle(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BrandingClientOptions {
    #[serde(default = "default_true")]
    pub enable_runtime_app_icon: bool,
    #[serde(default = "default_true")]
    pub enable_runtime_tray_icon: bool,
    #[serde(default = "default_true")]
    pub enable_bot_dock_branding: bool,
}

impl Default for BrandingClientOptions {
    fn default() -> Self {
        Self {
            enable_runtime_app_icon: true,
            enable_runtime_tray_icon: true,
            enable_bot_dock_branding: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BrandingAssetRef {
    pub asset_id: String,
    pub slot: String,
    pub url: String,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub size_bytes: i64,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub width: Option<i32>,
    #[serde(default)]
    pub height: Option<i32>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EnterpriseBrandingProfile {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub identity: BrandingIdentity,
    #[serde(default)]
    pub login: BrandingLogin,
    #[serde(default)]
    pub theme: BrandingTheme,
    #[serde(default)]
    pub workspace: BrandingWorkspace,
    #[serde(default)]
    pub watermark: BrandingWatermark,
    #[serde(default)]
    pub client: BrandingClientOptions,
    #[serde(default)]
    pub assets: BTreeMap<String, Option<BrandingAssetRef>>,
}

fn default_schema_version() -> u32 {
    1
}

impl Default for EnterpriseBrandingProfile {
    fn default() -> Self {
        Self {
            schema_version: 1,
            enabled: false,
            revision: 0,
            updated_at: None,
            identity: BrandingIdentity::default(),
            login: BrandingLogin::default(),
            theme: BrandingTheme::default(),
            workspace: BrandingWorkspace::default(),
            watermark: BrandingWatermark::default(),
            client: BrandingClientOptions::default(),
            assets: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enterprise_branding_profile_deserializes_minimal_payload_with_safe_defaults() {
        let parsed: EnterpriseBrandingProfile = serde_json::from_str(
            r#"{"enabled":true,"revision":2,"identity":{"brandName":"Acme AI"}}"#,
        )
        .expect("deserialize minimal payload");
        assert_eq!(parsed.schema_version, 1);
        assert!(parsed.enabled);
        assert_eq!(parsed.revision, 2);
        assert_eq!(parsed.identity.brand_name, "Acme AI");
        assert_eq!(parsed.login.hero_mode, "default_matrix");
        assert_eq!(parsed.login.background_fit, "cover");
        assert_eq!(parsed.theme.accent_color, "black");
        assert!(parsed.client.enable_runtime_app_icon);
        assert!(!parsed.watermark.enabled);
    }
}
