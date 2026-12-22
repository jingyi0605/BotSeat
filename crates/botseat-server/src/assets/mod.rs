//! SHA-256 content-addressed asset store and Range-enabled HTTP download/upload (`FP-021`).

pub mod http;
pub mod store;

pub use store::AssetStore;
