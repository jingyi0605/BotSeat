//! Pure Rust OpenAPI 3.x (JSON / YAML) zero-code connector (`FP-075`, Requirement 9.2).

pub mod executor;
pub mod parser;

pub use executor::{OpenApiAuthConfig, OpenApiExecuteResult, OpenApiExecutor};
pub use parser::{
    MAX_OPENAPI_DOC_BYTES, MAX_REF_DEPTH, OpenApiOperation, OpenApiParamIn, OpenApiParamSpec,
    OpenApiParsedSpec, parse_openapi_3x,
};
