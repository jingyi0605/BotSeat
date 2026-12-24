//! Built-in catalog and native Rust implementations for the 14 core connector families
//! plus `T3 Code` personal-mode integration (`FP-074`, `FP-099`).

pub mod bitwarden;
pub mod catalog;
pub mod comm;
pub mod dispatcher;
pub mod email;
mod locales;
pub mod notify_shared;
pub mod productivity;

pub use bitwarden::{BitwardenFetchedCredential, BitwardenVaultClient, BitwardenVaultConfig};
pub use catalog::{
    ALL_BUILTIN_PLUGIN_KEYS, ALL_NOTIFICATION_PLUGIN_KEYS, FEATURED_PLUGIN_KEYS, PLUGIN_CATEGORIES,
    PluginUsageTip, builtin_plugin_catalog, builtin_plugin_package_files,
    builtin_plugin_usage_tips, find_builtin_manifest, plugin_category, validate_builtin_catalog,
};
pub use comm::{
    DingTalkClient, EmailConnectorClient, FeishuClient, WechatDiskQueue, WechatIlinkClient,
    WechatRateLimiter, wechat_aes128_ecb_decrypt, wechat_aes128_ecb_encrypt, wechat_split_chunks,
};
pub use dispatcher::{
    build_connector_env_map, builtin_connector_tools, dispatch_builtin_connector_tool,
};
pub use notify_shared::{
    NotificationChannelKind, NotificationChannelRequest, build_notification_channel_request,
    deliver_outbound_notification,
};
pub use productivity::{
    AmapClient, CodexHostClient, HomeAssistantClient, OsmClient, SiYuanClient, T3CodeClient,
    WebDavClient, gcj02_to_wgs84, validate_siyuan_readonly_sql, wgs84_to_gcj02,
};
