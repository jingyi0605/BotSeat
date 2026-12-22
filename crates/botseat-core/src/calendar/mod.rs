//! Pure calendar schedule projections (`TimeItem`), RFC 5545 iCalendar codec,
//! CalDAV write-back matrix, and zero-dependency WebDAV/CalDAV XML helpers (`FP-037`).

pub mod caldav_xml;
pub mod icalendar;
pub mod time_item;
pub mod writeback;

pub use caldav_xml::{
    CalDavCollectionKind, CalDavPropfindRequest, CalDavReportRequest, build_caldav_error_xml,
    build_multistatus_xml, parse_caldav_report, parse_propfind_request, xml_escape,
};
pub use icalendar::{
    CLIENT_EXTRAS_MAX_BYTES, ParsedCalendarComponent, ParsedIcalTime, compute_collection_ctag,
    compute_resource_etag, escape_ical_text, extract_client_extras, fold_ical_line,
    parse_icalendar, render_icalendar_feed, render_single_component_ics, unescape_ical_text,
};
pub use time_item::{
    CALDAV_MAX_WINDOW_ITEMS, ICS_WINDOW_FUTURE_DAYS, ICS_WINDOW_PAST_DAYS, TimeItem, TimeItemKind,
    stable_ical_uid,
};
pub use writeback::{
    CalDavWriteBackCommand, CalDavWriteBackOutcome, CalDavWriteBackTarget, evaluate_caldav_delete,
    evaluate_caldav_put,
};
