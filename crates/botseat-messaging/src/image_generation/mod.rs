//! Worker-side Image Generation & Edit service, 3 adapters (OpenAI / OpenRouter / Codex),
//! streaming input-image safety validator, and `GenerateImage` tool (`FP-064`).

pub mod adapters;
pub mod input_images;
pub mod tool;

pub use adapters::{
    ImageAdapterKind, ImageAdapterRequest, ImageCandidateModel, ImageGenerationResult,
    ImageProviderAuth, discover_image_models, generate_or_edit_image, is_likely_image_model,
    parse_openai_image_models_payload, resolve_adapter_kind,
};
pub use input_images::{ValidatedInputImage, read_validated_input_images};
pub use tool::{
    GenerateImageArgs, GenerateImageDeliveryContext, GenerateImageTool, GenerateImageToolOutput,
    TurnImageQuota,
};
