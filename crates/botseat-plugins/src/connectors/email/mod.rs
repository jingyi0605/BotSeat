//! Native IMAP/SMTP over TLS & STARTTLS email connector (`Spec 010.3`).

pub mod auth;
pub mod mailbox;
pub mod settings;

pub use auth::{header_values, sender_authenticated};
pub use mailbox::{
    ATTACHMENT_SAVE_LIMIT, ATTACHMENT_TEXT_LIMIT, EXTERNAL_SENDER, FolderKey, MailAttachmentInput,
    MailCursor, MailEvent, MailPollResult, Mailbox, MessageRef, OWNER_SENDER, ParsedMessageId,
    ReviewedSendInput, ReviewedSendResult, SearchMailInput, parse_attachment_id, parse_message_ref,
};
pub use settings::{
    DefaultMailServerLookup, EndpointKind, MailEndpoint, MailServerLookup, MailSettings,
    ServerPair, detect_servers, load_settings, load_settings_with_lookup, parse_endpoint,
    parse_ispdb, parse_owner_addresses,
};
