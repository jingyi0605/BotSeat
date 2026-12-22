//! Lightweight zero-dependency XML parsing and RFC 4918/4791 Multi-Status/Error builders for CalDAV (`FP-037`).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalDavCollectionKind {
    Events,
    Tasks,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalDavPropfindRequest {
    AllProp,
    PropNames(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalDavReportRequest {
    CalendarQuery {
        include_calendar_data: bool,
    },
    CalendarMultiget {
        hrefs: Vec<String>,
        include_calendar_data: bool,
    },
    Unsupported(String),
}

/// Escape text safely for XML content or attribute values.
pub fn xml_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// Parse a WebDAV `PROPFIND` request body (empty body is treated as `allprop` per RFC 4918 §9.1).
pub fn parse_propfind_request(body: &str) -> Result<CalDavPropfindRequest, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Ok(CalDavPropfindRequest::AllProp);
    }
    if !trimmed.contains('<') || !trimmed.contains('>') {
        return Err("Malformed XML body in PROPFIND".to_owned());
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.contains("propfind") {
        return Err("Missing propfind root element".to_owned());
    }
    if lower.contains("allprop") {
        return Ok(CalDavPropfindRequest::AllProp);
    }
    // Extract requested local tag names inside `<prop>...</prop>`
    let mut props = Vec::new();
    for known in [
        "resourcetype",
        "displayname",
        "current-user-principal",
        "principal-url",
        "calendar-home-set",
        "supported-calendar-component-set",
        "supported-report-set",
        "getctag",
        "getetag",
        "getcontenttype",
        "calendar-data",
        "current-user-privilege-set",
        "calendar-description",
    ] {
        if lower.contains(known) {
            props.push(known.to_owned());
        }
    }
    Ok(CalDavPropfindRequest::PropNames(props))
}

/// Parse a CalDAV `REPORT` request body (`calendar-query` or `calendar-multiget`).
pub fn parse_caldav_report(body: &str) -> Result<CalDavReportRequest, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() || !trimmed.contains('<') {
        return Err("Empty or malformed XML body in REPORT".to_owned());
    }
    let lower = trimmed.to_ascii_lowercase();
    let include_calendar_data = lower.contains("calendar-data");

    if lower.contains("calendar-multiget") {
        let hrefs = extract_xml_tag_values(trimmed, "href");
        return Ok(CalDavReportRequest::CalendarMultiget {
            hrefs,
            include_calendar_data,
        });
    }
    if lower.contains("calendar-query") {
        return Ok(CalDavReportRequest::CalendarQuery {
            include_calendar_data,
        });
    }
    if lower.contains("sync-collection") {
        return Ok(CalDavReportRequest::Unsupported(
            "sync-collection".to_owned(),
        ));
    }
    Ok(CalDavReportRequest::Unsupported(
        "unknown-report".to_owned(),
    ))
}

/// Extract text inside `<prefix:tag>...</prefix:tag>` or `<tag>...</tag>` elements.
fn extract_xml_tag_values(xml: &str, local_name: &str) -> Vec<String> {
    let mut results = Vec::new();
    let mut rest = xml;
    let needle_close = format!("{local_name}>");

    while let Some(open_lt) = rest.find('<') {
        let after_lt = &rest[open_lt + 1..];
        let Some(open_gt) = after_lt.find('>') else {
            break;
        };
        let tag_header = &after_lt[..open_gt];
        let is_closing = tag_header.starts_with('/');
        let is_self_closing = tag_header.ends_with('/');
        let tag_name = tag_header
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .trim_end_matches('/');
        let local = tag_name
            .rsplit_once(':')
            .map(|(_, l)| l)
            .unwrap_or(tag_name);

        rest = &after_lt[open_gt + 1..];
        if !is_closing && !is_self_closing && local.eq_ignore_ascii_case(local_name) {
            if let Some(close_pos) = find_closing_tag(rest, &needle_close) {
                let inner = rest[..close_pos].trim();
                if !inner.is_empty() {
                    results.push(inner.to_owned());
                }
                rest = &rest[close_pos..];
            }
        }
    }
    results
}

fn find_closing_tag(haystack: &str, local_close_suffix: &str) -> Option<usize> {
    let mut idx = 0usize;
    while let Some(rel) = haystack[idx..].find("</") {
        let pos = idx + rel;
        let after = &haystack[pos + 2..];
        if let Some(gt) = after.find('>') {
            let name = after[..gt].trim();
            let local = name.rsplit_once(':').map(|(_, l)| l).unwrap_or(name);
            let candidate = format!("{local}>");
            if candidate.eq_ignore_ascii_case(local_close_suffix) {
                return Some(pos);
            }
        }
        idx = pos + 2;
    }
    None
}

/// Build an RFC 4918 / RFC 4791 `<D:error>` XML response body.
pub fn build_caldav_error_xml(precondition_element: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<D:error xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav" xmlns:CS="http://calendarserver.org/ns/">
  <{precondition_element}/>
</D:error>"#
    )
}

/// Build an RFC 4918 `207 Multi-Status` XML envelope wrapping one or more `<D:response>` fragments.
pub fn build_multistatus_xml(responses: &[String]) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
         <D:multistatus xmlns:D=\"DAV:\" xmlns:C=\"urn:ietf:params:xml:ns:caldav\" xmlns:CS=\"http://calendarserver.org/ns/\">\n",
    );
    for r in responses {
        out.push_str(r);
        out.push('\n');
    }
    out.push_str("</D:multistatus>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_propfind_and_multiget_and_builds_multistatus() {
        assert_eq!(
            parse_propfind_request("").unwrap(),
            CalDavPropfindRequest::AllProp
        );
        let pf = parse_propfind_request(
            r#"<d:propfind xmlns:d="DAV:" xmlns:cs="http://calendarserver.org/ns/"><d:prop><d:displayname/><cs:getctag/></d:prop></d:propfind>"#,
        )
        .unwrap();
        assert!(
            matches!(pf, CalDavPropfindRequest::PropNames(ref v) if v.contains(&"getctag".to_owned()))
        );

        let mg = parse_caldav_report(
            r#"<C:calendar-multiget xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
                <D:prop><D:getetag/><C:calendar-data/></D:prop>
                <D:href>/caldav/calendars/acc1/events/a.ics</D:href>
                <D:href>/caldav/calendars/acc1/events/b.ics</D:href>
               </C:calendar-multiget>"#,
        )
        .unwrap();
        assert_eq!(
            mg,
            CalDavReportRequest::CalendarMultiget {
                hrefs: vec![
                    "/caldav/calendars/acc1/events/a.ics".to_owned(),
                    "/caldav/calendars/acc1/events/b.ics".to_owned(),
                ],
                include_calendar_data: true,
            }
        );
    }
}
