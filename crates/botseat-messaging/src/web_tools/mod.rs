//! Worker-side Web Search (7 providers) & Web Fetch (5 providers including anti-SSRF `builtin`) (`FP-063`).

pub mod builtin_fetch;
pub mod fetch;
pub mod search;

pub use builtin_fetch::{
    BuiltinFetchOptions, BuiltinFetchResult, builtin_web_fetch, html_to_markdown,
};
pub use fetch::{
    WebFetchEndpoints, WebFetchProviderInput, WebFetchResult, execute_web_fetch_schedule,
    fetch_with_provider,
};
pub use search::{
    WebSearchEndpoints, WebSearchItem, WebSearchProviderInput, WebSearchResult,
    execute_web_search_schedule, search_with_provider,
};
