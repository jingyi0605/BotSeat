//! Strongly-typed PostgreSQL 17 repositories across all 8 data domains.

pub mod automation;
pub mod bot;
pub mod channel;
pub mod enterprise;
pub mod identity;
pub mod outcome;
pub mod plugin;
pub mod runtime;

pub use automation::AutomationRepo;
pub use bot::BotRepo;
pub use channel::ChannelRepo;
pub use enterprise::EnterpriseRepo;
pub use identity::IdentityRepo;
pub use outcome::OutcomeRepo;
pub use plugin::PluginRepo;
pub use runtime::RuntimeRepo;
