//! `GenerateImage` tool with atomic per-turn call quota (`1..=100`), pre-flight validation
//! (never consuming quota on local errors), workspace output naming, and context-aware delivery hints (`FP-064`).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use botseat_core::image_generation::{
    IMAGE_TOOL_TIMEOUT_SECS, ImageMagicFormat, sanitize_image_filename_stem, validate_image_prompt,
    validate_image_size,
};
use chrono::Utc;
use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::image_generation::adapters::{
    ImageAdapterKind, ImageAdapterRequest, ImageProviderAuth, generate_or_edit_image,
};
use crate::image_generation::input_images::read_validated_input_images;

/// Concurrent-safe per-turn merged call counter (generate + edit combined).
#[derive(Debug, Clone)]
pub struct TurnImageQuota {
    max_calls: Option<usize>,
    used: Arc<AtomicUsize>,
}

impl TurnImageQuota {
    pub fn new(max_calls: Option<usize>) -> Self {
        Self {
            max_calls,
            used: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn used_calls(&self) -> usize {
        self.used.load(Ordering::SeqCst)
    }

    /// Atomically reserve 1 call slot before issuing an upstream network request.
    pub fn try_reserve(&self) -> Result<usize, String> {
        let Some(limit) = self.max_calls else {
            return Ok(self.used.fetch_add(1, Ordering::SeqCst) + 1);
        };
        let mut current = self.used.load(Ordering::SeqCst);
        loop {
            if current >= limit {
                return Err(format!(
                    "Image generation limit reached for this turn ({limit} calls)"
                ));
            }
            match self.used.compare_exchange(
                current,
                current + 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return Ok(current + 1),
                Err(actual) => current = actual,
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GenerateImageDeliveryContext {
    DirectChat,
    RichMessage,
    RoutineAutomation,
    SubagentReturn,
}

#[derive(Debug, Clone)]
pub struct GenerateImageArgs {
    pub prompt: String,
    pub input_images: Vec<PathBuf>,
    pub filename: Option<String>,
    pub size: Option<String>,
}

#[derive(Debug, Clone)]
pub struct GenerateImageToolOutput {
    pub output_path: Option<PathBuf>,
    pub file_name: String,
    pub format: ImageMagicFormat,
    pub bytes: Vec<u8>,
    pub revised_prompt: Option<String>,
    pub delivery_hint: String,
    pub turn_call_number: usize,
}

#[derive(Debug, Clone)]
pub struct GenerateImageTool {
    client: reqwest::Client,
    adapter: ImageAdapterKind,
    base_url: String,
    generate_model_id: String,
    edit_model_id: String,
    supports_editing: bool,
    max_input_images: Option<usize>,
    auth: ImageProviderAuth,
    workspace_dir: Option<PathBuf>,
    allowed_input_roots: Vec<PathBuf>,
    delivery_context: GenerateImageDeliveryContext,
    quota: TurnImageQuota,
}

impl GenerateImageTool {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        client: reqwest::Client,
        adapter: ImageAdapterKind,
        base_url: String,
        generate_model_id: String,
        edit_model_id: Option<String>,
        supports_editing: bool,
        max_input_images: Option<usize>,
        auth: ImageProviderAuth,
        workspace_dir: Option<PathBuf>,
        allowed_input_roots: Vec<PathBuf>,
        delivery_context: GenerateImageDeliveryContext,
        quota: TurnImageQuota,
    ) -> Self {
        let effective_edit = edit_model_id.unwrap_or_else(|| generate_model_id.clone());
        Self {
            client,
            adapter,
            base_url,
            generate_model_id,
            edit_model_id: effective_edit,
            supports_editing,
            max_input_images,
            auth,
            workspace_dir,
            allowed_input_roots,
            delivery_context,
            quota,
        }
    }

    pub async fn execute(
        &self,
        args: GenerateImageArgs,
    ) -> Result<GenerateImageToolOutput, String> {
        // 1. Pre-flight local validations (DO NOT consume quota on failure!)
        let prompt = validate_image_prompt(&args.prompt).map_err(|e| e.to_string())?;
        if let Some(sz) = args.size.as_deref() {
            validate_image_size(sz).map_err(|e| e.to_string())?;
        }
        let validated_inputs =
            read_validated_input_images(&args.input_images, &self.allowed_input_roots).await?;
        let is_edit = !validated_inputs.is_empty();
        if is_edit && !self.supports_editing {
            return Err(format!(
                "Model '{}' does not support image editing",
                self.edit_model_id
            ));
        }
        if let Some(max_in) = self.max_input_images
            && validated_inputs.len() > max_in
        {
            return Err(format!(
                "Input image count {} exceeds model maximum {}",
                validated_inputs.len(),
                max_in
            ));
        }

        // 2. Atomically reserve 1 call slot BEFORE hitting upstream network
        let call_num = self.quota.try_reserve()?;

        // 3. Call upstream adapter (300s timeout, ZERO auto-retry!)
        let model_id = if is_edit {
            self.edit_model_id.clone()
        } else {
            self.generate_model_id.clone()
        };
        let result = generate_or_edit_image(
            &self.client,
            &ImageAdapterRequest {
                adapter: self.adapter,
                base_url: self.base_url.clone(),
                model_id,
                prompt,
                size: args.size,
                input_images: validated_inputs,
                auth: self.auth.clone(),
                timeout_secs: IMAGE_TOOL_TIMEOUT_SECS,
                supports_editing: self.supports_editing,
                max_input_images: self.max_input_images,
            },
        )
        .await?;

        // 4. Write to `workspace/generated-images/<clean-stem>-<UTC>-<rand8>.<ext>` when workspace exists
        let stem = sanitize_image_filename_stem(args.filename.as_deref());
        let ts = Utc::now().format("%Y%m%dT%H%M%SZ");
        let mut rand_bytes = [0u8; 4];
        rand::rng().fill_bytes(&mut rand_bytes);
        let rand8 = hex::encode(rand_bytes);
        let file_name = format!("{stem}-{ts}-{rand8}.{}", result.format.extension());

        let output_path = if let Some(ws) = &self.workspace_dir {
            let dir = ws.join("generated-images");
            tokio::fs::create_dir_all(&dir)
                .await
                .map_err(|e| format!("Failed creating generated-images directory: {e}"))?;
            let full_path = dir.join(&file_name);
            tokio::fs::write(&full_path, &result.bytes)
                .await
                .map_err(|e| format!("Failed writing generated image: {e}"))?;
            Some(full_path)
        } else {
            None
        };

        let path_hint = output_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| file_name.clone());

        let delivery_hint = match self.delivery_context {
            GenerateImageDeliveryContext::DirectChat => format!(
                "Image saved to {path_hint}. Attach this file directly when replying in chat."
            ),
            GenerateImageDeliveryContext::RichMessage => {
                format!("Image saved to {path_hint}. Include it as a rich message attachment.")
            }
            GenerateImageDeliveryContext::RoutineAutomation => format!(
                "Image saved to {path_hint}. Pass this path via WakeParent to deliver the routine artifact."
            ),
            GenerateImageDeliveryContext::SubagentReturn => format!(
                "Image saved to {path_hint}. Return this exact path to the parent agent for delivery."
            ),
        };

        Ok(GenerateImageToolOutput {
            output_path,
            file_name,
            format: result.format,
            bytes: result.bytes,
            revised_prompt: result.revised_prompt,
            delivery_hint,
            turn_call_number: call_num,
        })
    }
}
