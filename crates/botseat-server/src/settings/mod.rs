//! System basic settings aggregation (`FP-025`): time zone, location sharing with optimistic
//! locking, feature settings with enterprise model redaction/blocking, and sidebar preferences.

pub mod features;
pub mod location;
pub mod preferences;
pub mod sidebar;
pub mod sidebar_layout;
pub mod time_zone;
pub(crate) mod webhooks;
