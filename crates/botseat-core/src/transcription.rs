//! Pure validation for offline voice-note transcription (`FP-065`), MIME whitelist,
//! endpoint-change secret isolation, and API key suffix masking.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::CoreError;

pub const MIN_VOICE_NOTE_BYTES: usize = 44;
pub const MAX_VOICE_NOTE_BYTES: usize = 25 * 1024 * 1024;
pub const MAX_VOICE_NOTE_DURATION_MS: u64 = 300_000;
pub const MAX_TRANSCRIPTION_CONCURRENCY: usize = 2;
pub const TRANSCRIPTION_TIMEOUT_SECS: u64 = 120;
pub const MAX_TRANSCRIPT_CHARS: usize = 100_000;
pub const FFMPEG_SEGMENT_SECS: u64 = 60;
pub const FFMPEG_MAX_DURATION_SECS: u64 = 301;

pub const OPENAI_TRANSCRIPTION_BASE_URL: &str = "https://api.openai.com/v1";
pub const DEEPGRAM_TRANSCRIPTION_BASE_URL: &str = "https://api.deepgram.com/v1";

pub const ALLOWED_AUDIO_MIME_TYPES: &[&str] = &[
    "audio/webm",
    "audio/wav",
    "audio/x-wav",
    "audio/wave",
    "audio/mp4",
    "audio/m4a",
    "audio/x-m4a",
    "video/mp4",
    "audio/mpeg",
    "audio/mp3",
    "audio/ogg",
    "audio/flac",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TranscriptionProviderKind {
    Openai,
    Deepgram,
    OpenaiCompatible,
}

impl TranscriptionProviderKind {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::Deepgram => "deepgram",
            Self::OpenaiCompatible => "openai-compatible",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "openai" => Ok(Self::Openai),
            "deepgram" => Ok(Self::Deepgram),
            "openai-compatible" => Ok(Self::OpenaiCompatible),
            other => Err(CoreError::validation(
                "invalid_transcription_settings",
                format!("Unsupported transcription provider '{other}'"),
            )),
        }
    }
}

/// Normalize MIME type (strip `;codecs=...` parameters) and check against allowlist.
pub fn validate_audio_mime(raw_mime: &str) -> Result<String, CoreError> {
    let base = raw_mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if ALLOWED_AUDIO_MIME_TYPES.contains(&base.as_str()) {
        Ok(base)
    } else {
        Err(CoreError::validation(
            "unsupported_audio",
            format!("Unsupported audio MIME type '{base}'"),
        ))
    }
}

/// Mask API key: returns `Some(last_4_chars)` ONLY when plaintext length `> 4`.
pub fn api_key_suffix(plain_key: &str) -> Option<String> {
    let trimmed = plain_key.trim();
    let count = trimmed.chars().count();
    if count > 4 {
        Some(trimmed.chars().skip(count - 4).collect())
    } else {
        None
    }
}

/// Validate transcription language (empty = auto-detect, ISO 639-1/BCP-47 short code, or Deepgram `multi`).
pub fn validate_transcription_language(
    provider: TranscriptionProviderKind,
    language: &str,
) -> Result<String, CoreError> {
    let trimmed = language.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.eq_ignore_ascii_case("multi") {
        if provider == TranscriptionProviderKind::Deepgram {
            return Ok("multi".to_owned());
        }
        return Err(CoreError::validation(
            "invalid_transcription_settings",
            "Language 'multi' is only supported by Deepgram",
        ));
    }
    let valid = (2..=12).contains(&trimmed.len())
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !valid {
        return Err(CoreError::validation(
            "invalid_transcription_settings",
            format!("Invalid transcription language code '{trimmed}'"),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Resolve and validate the effective base URL for a transcription provider.
pub fn resolve_transcription_base_url(
    provider: TranscriptionProviderKind,
    custom_base_url: Option<&str>,
) -> Result<String, CoreError> {
    match provider {
        TranscriptionProviderKind::Openai => Ok(OPENAI_TRANSCRIPTION_BASE_URL.to_owned()),
        TranscriptionProviderKind::Deepgram => Ok(DEEPGRAM_TRANSCRIPTION_BASE_URL.to_owned()),
        TranscriptionProviderKind::OpenaiCompatible => {
            let raw = custom_base_url.unwrap_or_default().trim();
            let (scheme, rest) = if let Some(r) = raw.strip_prefix("https://") {
                ("https", r)
            } else if let Some(r) = raw.strip_prefix("http://") {
                ("http", r)
            } else {
                return Err(CoreError::validation(
                    "invalid_transcription_settings",
                    "openai-compatible baseUrl must start with http:// or https://",
                ));
            };
            if rest.contains('?') || rest.contains('#') || rest.chars().any(char::is_whitespace) {
                return Err(CoreError::validation(
                    "invalid_transcription_settings",
                    "baseUrl must not contain query string, fragment, or whitespace",
                ));
            }
            let authority = rest.split('/').next().unwrap_or_default();
            if authority.is_empty() || authority.contains('@') {
                return Err(CoreError::validation(
                    "invalid_transcription_settings",
                    "baseUrl must include a host and must not embed credentials",
                ));
            }
            Ok(format!("{scheme}://{}", rest.trim_end_matches('/')))
        }
    }
}

/// Prevent implicitly carrying an old stored API key onto a changed provider or baseUrl (`FP-065`).
pub fn enforce_endpoint_change_secret_isolation(
    prev_provider: Option<TranscriptionProviderKind>,
    prev_base_url: Option<&str>,
    prev_has_key: bool,
    new_provider: TranscriptionProviderKind,
    new_base_url: &str,
    supplied_new_key: Option<&str>,
    explicitly_cleared_key: bool,
) -> Result<(), CoreError> {
    if !prev_has_key {
        return Ok(());
    }
    let provider_changed = prev_provider.is_some_and(|p| p != new_provider);
    let base_url_changed = prev_base_url
        .map(|u| u.trim_end_matches('/'))
        .is_some_and(|prev| prev != new_base_url.trim_end_matches('/'));

    if (provider_changed || base_url_changed)
        && supplied_new_key.is_none_or(|k| k.trim().is_empty())
        && !explicitly_cleared_key
    {
        return Err(CoreError::validation(
            "transcription_secret_endpoint_mismatch",
            "Changing transcription provider or baseUrl requires explicitly providing a new API key or clearing the stored API key",
        ));
    }
    Ok(())
}

/// Detect whether an OpenAI model uses the `gpt-transcribe*` parameter conventions
/// (uses `languages[]` and omits `response_format`).
pub fn is_gpt_transcribe_model(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    lower == "gpt-transcribe" || lower.starts_with("gpt-transcribe-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_secret_isolation_on_endpoint_change() {
        // Same endpoint can keep existing secret
        assert!(
            enforce_endpoint_change_secret_isolation(
                Some(TranscriptionProviderKind::Openai),
                Some(OPENAI_TRANSCRIPTION_BASE_URL),
                true,
                TranscriptionProviderKind::Openai,
                OPENAI_TRANSCRIPTION_BASE_URL,
                None,
                false,
            )
            .is_ok()
        );

        // Changing baseUrl without new key or explicit clear MUST fail
        assert!(
            enforce_endpoint_change_secret_isolation(
                Some(TranscriptionProviderKind::OpenaiCompatible),
                Some("https://a.example/v1"),
                true,
                TranscriptionProviderKind::OpenaiCompatible,
                "https://b.example/v1",
                None,
                false,
            )
            .is_err()
        );

        // Explicitly clearing key or supplying replacement succeeds
        assert!(
            enforce_endpoint_change_secret_isolation(
                Some(TranscriptionProviderKind::OpenaiCompatible),
                Some("https://a.example/v1"),
                true,
                TranscriptionProviderKind::OpenaiCompatible,
                "https://b.example/v1",
                None,
                true,
            )
            .is_ok()
        );
        assert!(
            enforce_endpoint_change_secret_isolation(
                Some(TranscriptionProviderKind::Openai),
                Some(OPENAI_TRANSCRIPTION_BASE_URL),
                true,
                TranscriptionProviderKind::Deepgram,
                DEEPGRAM_TRANSCRIPTION_BASE_URL,
                Some("dg-new-key"),
                false,
            )
            .is_ok()
        );

        assert_eq!(api_key_suffix("1234"), None);
        assert_eq!(api_key_suffix("12345"), Some("2345".to_owned()));
        assert!(is_gpt_transcribe_model("gpt-transcribe"));
        assert!(is_gpt_transcribe_model("gpt-transcribe-mini"));
        assert!(!is_gpt_transcribe_model("whisper-1"));
        assert_eq!(
            validate_audio_mime("audio/webm; codecs=opus").unwrap(),
            "audio/webm"
        );
        assert!(validate_audio_mime("application/pdf").is_err());
    }
}
