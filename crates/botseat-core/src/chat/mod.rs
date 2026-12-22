//! Pure chat rules: context compaction, silent-reply sanitization, question card lifecycle,
//! user forms validation/receipt allowlisting, process secret names, and rich presentation cards.

pub mod compaction;
pub mod presentation;
pub mod process_secrets;
pub mod question;
pub mod silent_reply;
pub mod user_forms;

pub use compaction::{
    CompactionConfig, CompactionEntry, CompactionTurnInput, DEFAULT_COMPACTION_THRESHOLD_PERCENT,
    MAX_COMPACTION_THRESHOLD_PERCENT, MIN_COMPACTION_THRESHOLD_PERCENT, build_compaction_summary,
    estimate_tokens, should_trigger_compaction,
};
pub use presentation::{
    MAX_PRESENTATION_BLOCKS, MAX_PRESENTATION_PLACES, MAX_ROUTE_LEGS, MAX_ROUTE_VERTICES,
    PlaceReferenceIndex, PresentationBlock, PresentationPayload, PresentationPlace,
    PresentationRoute, extract_place_references_from_plugin_json, presentation_fallback_text,
    resolve_and_validate_presentation,
};
pub use process_secrets::validate_process_secret_name;
pub use question::{
    QuestionCardState, QuestionDismissalReason, QuestionMutationOutcome, evaluate_question_dismiss,
    evaluate_question_response,
};
pub use silent_reply::{
    MAX_REPLY_PREVIEW_CHARS, SilentReplyResult, may_be_silent_reply_prefix,
    sanitize_silent_reply_text, truncate_reply_preview,
};
pub use user_forms::{
    MAX_USER_FORM_FIELDS, MAX_USER_FORM_SELECT_OPTIONS, UserFormField, UserFormFieldType,
    UserFormReceipt, UserFormReceiptField, UserFormReceiptStatus, UserFormSpec,
    UserFormTargetRemap, parse_user_form_receipt, validate_user_form_remap,
    validate_user_form_spec,
};
