//! Built-in catalog and native Rust implementations for the 14 core connector families
//! plus `T3 Code` personal-mode integration (`FP-074`, `FP-099`).

pub mod bitwarden;
pub mod catalog;
pub mod codex_host;
pub mod comm;
pub mod dispatcher;
pub mod email;
pub mod home_assistant;
mod locales;
pub mod maps;
pub mod notify_shared;
pub mod onepassword;
pub mod productivity;
pub mod signal;
pub mod siyuan;
pub mod slack;
pub mod whatsapp;

pub use bitwarden::{
    BitwardenFetchedCredential, BitwardenKdfParams, BitwardenLoginItemMeta, BitwardenVaultClient,
    BitwardenVaultConfig, BitwardenVerifyResult, SymmetricKey, decrypt_enc_string_bytes,
    decrypt_enc_string_utf8, decrypt_symmetric_key, derive_master_key, encrypt_enc_string_type2,
    extract_normalized_hostname, generate_totp_code, generate_totp_code_at, stretch_master_key,
};
pub use catalog::{
    ALL_BUILTIN_PLUGIN_KEYS, ALL_NOTIFICATION_PLUGIN_KEYS, FEATURED_PLUGIN_KEYS, PLUGIN_CATEGORIES,
    PluginUsageTip, builtin_plugin_catalog, builtin_plugin_package_files,
    builtin_plugin_usage_tips, builtin_tool_display_text, find_builtin_manifest, plugin_category,
    validate_builtin_catalog,
};
pub use codex_host::{
    CodexHostClient, CodexHostConfig, CodexHostMode, ResolvedThreadRef, codex_host_tool_defs,
    parse_codex_host_login_link, resolve_codex_host_config, resolve_thread_ref,
};
pub use comm::{
    DingTalkClient, EmailConnectorClient, FeishuClient, WechatDiskQueue, WechatIlinkClient,
    WechatRateLimiter, inject_observed_peers, list_external_peers, pick_notification_peer,
    wechat_aes128_ecb_decrypt, wechat_aes128_ecb_encrypt, wechat_split_chunks,
};
pub use dispatcher::{
    build_connector_env_map, builtin_connector_tools, dispatch_builtin_connector_tool,
    native_connection_tools,
};
pub use home_assistant::{
    HaAccessProfile, HaConfig, HaEventBridge, HaWatchRule, HomeAssistantClient,
    assert_service_call_allowed, home_assistant_tool_defs, parse_watch_rules,
};
pub use maps::{
    AmapClient, OsmClient, amap_tool_defs, gcj02_to_wgs84, osm_tool_defs, wgs84_to_gcj02,
};
pub use notify_shared::{
    NotificationChannelKind, NotificationChannelRequest, build_notification_channel_request,
    deliver_outbound_notification,
};
pub use onepassword::{
    OnePasswordClient, OnePasswordConfig, OnePasswordFetchedCredential, OnePasswordLoginItemMeta,
    OnePasswordVerifyResult,
};
pub use productivity::{T3CodeClient, WebDavClient};
pub use siyuan::{
    SiYuanClient, guard_siyuan_readonly_sql, siyuan_tool_defs, validate_siyuan_readonly_sql,
};
