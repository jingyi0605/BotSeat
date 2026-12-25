//! Native macOS Contacts adapter (`FP-094`) with a strict 200-record ceiling,
//! broad E.164 telephone normalization, prompt-free permission enforcement, and
//! handle-to-name enrichment for Messages threads.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use botseat_core::CoreError;
use botseat_core::host_bridge::CONTACTS_MAX_RESULTS;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::messages::{DEFAULT_NATIVE_CMD_TIMEOUT, NativeCommandRunner, SystemCommandRunner};

/// BotSeat-authored JXA helper for querying macOS AddressBook via `Contacts.framework`.
/// Refuses to invoke `CNContactStore` unless macOS authorization is already granted
/// (statuses 3 or 4), except when `allowPrompt` is explicitly set by a user-initiated
/// permission button click.
const BOTSEAT_CONTACTS_LOOKUP_JXA: &str = r#"ObjC.import('Contacts');
ObjC.import('Foundation');

function unwrapOrEmpty(nsVal) {
  const v = ObjC.unwrap(nsVal);
  return v ? String(v) : '';
}

function buildDisplayName(entry) {
  const segments = [
    unwrapOrEmpty(entry.givenName),
    unwrapOrEmpty(entry.middleName),
    unwrapOrEmpty(entry.familyName),
  ].filter(function (s) { return s.length > 0; });
  if (segments.length > 0) return segments.join(' ');
  const nick = unwrapOrEmpty(entry.nickname);
  if (nick.length > 0) return nick;
  return unwrapOrEmpty(entry.organizationName);
}

function buildMatchers(spec) {
  if (Array.isArray(spec.handles)) {
    return spec.handles.map(function (addr) {
      if (addr.indexOf('@') !== -1) {
        return $.CNContact.predicateForContactsMatchingEmailAddress($(addr));
      }
      const phoneObj = $.CNPhoneNumber.phoneNumberWithString($(addr));
      return $.CNContact.predicateForContactsMatchingPhoneNumber(phoneObj);
    });
  }
  return [$.CNContact.predicateForContactsMatchingName($(String(spec.query || '')))];
}

function run(argv) {
  const spec = JSON.parse(argv[0]);
  const curLocale = $.NSLocale.currentLocale;
  const localeRegion = unwrapOrEmpty(curLocale.objectForKey($.NSLocaleCountryCode)) || null;
  const grantCode = Number($.CNContactStore.authorizationStatusForEntityType(0));
  const authorized = grantCode === 3 || grantCode === 4;

  if (!authorized && !spec.allowPrompt) {
    return JSON.stringify({
      kind: 'find-contacts',
      region: localeRegion,
      contacts: [],
      total: 0,
      permissionDenied: true,
    });
  }

  const contactStore = $.CNContactStore.alloc.init;
  const fetchErr = Ref();
  const fetchFields = $([
    $.CNContactIdentifierKey,
    $.CNContactGivenNameKey,
    $.CNContactMiddleNameKey,
    $.CNContactFamilyNameKey,
    $.CNContactNicknameKey,
    $.CNContactOrganizationNameKey,
    $.CNContactPhoneNumbersKey,
    $.CNContactEmailAddressesKey,
  ]);

  const collected = [];
  const dedupeMap = Object.create(null);
  let matchedCount = 0;

  const matchers = buildMatchers(spec);
  for (let mIdx = 0; mIdx < matchers.length; mIdx += 1) {
    const batch = contactStore.unifiedContactsMatchingPredicateKeysToFetchError(
      matchers[mIdx],
      fetchFields,
      fetchErr
    );
    if (!batch) {
      return JSON.stringify({
        kind: 'find-contacts',
        region: localeRegion,
        contacts: [],
        total: 0,
        permissionDenied: true,
      });
    }
    const batchLen = Number(batch.count);
    matchedCount += batchLen;
    const inspectLimit = Math.min(batchLen, 201);
    for (let idx = 0; idx < inspectLimit; idx += 1) {
      const record = batch.objectAtIndex(idx);
      const cid = unwrapOrEmpty(record.identifier);
      if (!cid || dedupeMap[cid]) continue;
      dedupeMap[cid] = true;

      const phoneList = [];
      const phoneCount = Number(record.phoneNumbers.count);
      for (let k = 0; k < phoneCount; k += 1) {
        const num = unwrapOrEmpty(record.phoneNumbers.objectAtIndex(k).value.stringValue);
        if (num) phoneList.push(num);
      }

      const emailList = [];
      const emailCount = Number(record.emailAddresses.count);
      for (let k = 0; k < emailCount; k += 1) {
        const mail = unwrapOrEmpty(record.emailAddresses.objectAtIndex(k).value);
        if (mail) emailList.push(mail);
      }

      collected.push({
        id: cid,
        name: buildDisplayName(record),
        phones: phoneList,
        emails: emailList,
      });
    }
  }

  const payload = {
    kind: 'find-contacts',
    region: localeRegion,
    contacts: collected.slice(0, 200),
    total: matchedCount,
  };
  if (matchedCount > 200) {
    payload.truncated = 'count';
  }
  return JSON.stringify(payload);
}"#;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactRecord {
    pub name: String,
    pub phones: Vec<String>,
    pub emails: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unresolved_phones: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindContactsResult {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    pub contacts: Vec<ContactRecord>,
    pub total: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<String>,
}

struct RegionDialRule {
    regions: &'static [&'static str],
    country_code: &'static str,
    trunk_prefix: Option<&'static str>,
    min_national_len: usize,
    max_national_len: usize,
}

const REGION_DIAL_RULES: &[RegionDialRule] = &[
    // North America (NANP)
    RegionDialRule {
        regions: &["US", "CA"],
        country_code: "1",
        trunk_prefix: Some("1"),
        min_national_len: 10,
        max_national_len: 10,
    },
    // East & Southeast Asia
    RegionDialRule {
        regions: &["CN"],
        country_code: "86",
        trunk_prefix: Some("0"),
        min_national_len: 9,
        max_national_len: 11,
    },
    RegionDialRule {
        regions: &["HK"],
        country_code: "852",
        trunk_prefix: None,
        min_national_len: 8,
        max_national_len: 8,
    },
    RegionDialRule {
        regions: &["MO"],
        country_code: "853",
        trunk_prefix: None,
        min_national_len: 8,
        max_national_len: 8,
    },
    RegionDialRule {
        regions: &["TW"],
        country_code: "886",
        trunk_prefix: Some("0"),
        min_national_len: 8,
        max_national_len: 9,
    },
    RegionDialRule {
        regions: &["JP"],
        country_code: "81",
        trunk_prefix: Some("0"),
        min_national_len: 9,
        max_national_len: 10,
    },
    RegionDialRule {
        regions: &["KR"],
        country_code: "82",
        trunk_prefix: Some("0"),
        min_national_len: 8,
        max_national_len: 10,
    },
    RegionDialRule {
        regions: &["SG"],
        country_code: "65",
        trunk_prefix: None,
        min_national_len: 8,
        max_national_len: 8,
    },
    RegionDialRule {
        regions: &["MY"],
        country_code: "60",
        trunk_prefix: Some("0"),
        min_national_len: 8,
        max_national_len: 10,
    },
    RegionDialRule {
        regions: &["TH"],
        country_code: "66",
        trunk_prefix: Some("0"),
        min_national_len: 8,
        max_national_len: 9,
    },
    RegionDialRule {
        regions: &["VN"],
        country_code: "84",
        trunk_prefix: Some("0"),
        min_national_len: 8,
        max_national_len: 10,
    },
    RegionDialRule {
        regions: &["ID"],
        country_code: "62",
        trunk_prefix: Some("0"),
        min_national_len: 8,
        max_national_len: 12,
    },
    RegionDialRule {
        regions: &["PH"],
        country_code: "63",
        trunk_prefix: Some("0"),
        min_national_len: 9,
        max_national_len: 10,
    },
    RegionDialRule {
        regions: &["IN"],
        country_code: "91",
        trunk_prefix: Some("0"),
        min_national_len: 10,
        max_national_len: 10,
    },
    // Oceania
    RegionDialRule {
        regions: &["AU"],
        country_code: "61",
        trunk_prefix: Some("0"),
        min_national_len: 9,
        max_national_len: 9,
    },
    RegionDialRule {
        regions: &["NZ"],
        country_code: "64",
        trunk_prefix: Some("0"),
        min_national_len: 8,
        max_national_len: 10,
    },
    // Europe
    RegionDialRule {
        regions: &["GB", "UK"],
        country_code: "44",
        trunk_prefix: Some("0"),
        min_national_len: 9,
        max_national_len: 10,
    },
    RegionDialRule {
        regions: &["IE"],
        country_code: "353",
        trunk_prefix: Some("0"),
        min_national_len: 7,
        max_national_len: 9,
    },
    RegionDialRule {
        regions: &["DE"],
        country_code: "49",
        trunk_prefix: Some("0"),
        min_national_len: 9,
        max_national_len: 11,
    },
    RegionDialRule {
        regions: &["FR"],
        country_code: "33",
        trunk_prefix: Some("0"),
        min_national_len: 9,
        max_national_len: 9,
    },
    RegionDialRule {
        regions: &["ES"],
        country_code: "34",
        trunk_prefix: None,
        min_national_len: 9,
        max_national_len: 9,
    },
    RegionDialRule {
        regions: &["IT"],
        country_code: "39",
        trunk_prefix: None,
        min_national_len: 8,
        max_national_len: 11,
    },
    RegionDialRule {
        regions: &["NL"],
        country_code: "31",
        trunk_prefix: Some("0"),
        min_national_len: 9,
        max_national_len: 9,
    },
    RegionDialRule {
        regions: &["BE"],
        country_code: "32",
        trunk_prefix: Some("0"),
        min_national_len: 8,
        max_national_len: 9,
    },
    RegionDialRule {
        regions: &["CH"],
        country_code: "41",
        trunk_prefix: Some("0"),
        min_national_len: 9,
        max_national_len: 9,
    },
    RegionDialRule {
        regions: &["AT"],
        country_code: "43",
        trunk_prefix: Some("0"),
        min_national_len: 7,
        max_national_len: 12,
    },
    RegionDialRule {
        regions: &["PL"],
        country_code: "48",
        trunk_prefix: None,
        min_national_len: 9,
        max_national_len: 9,
    },
    RegionDialRule {
        regions: &["SE"],
        country_code: "46",
        trunk_prefix: Some("0"),
        min_national_len: 7,
        max_national_len: 10,
    },
    RegionDialRule {
        regions: &["NO"],
        country_code: "47",
        trunk_prefix: None,
        min_national_len: 8,
        max_national_len: 8,
    },
    RegionDialRule {
        regions: &["DK"],
        country_code: "45",
        trunk_prefix: None,
        min_national_len: 8,
        max_national_len: 8,
    },
    RegionDialRule {
        regions: &["FI"],
        country_code: "358",
        trunk_prefix: Some("0"),
        min_national_len: 7,
        max_national_len: 10,
    },
    RegionDialRule {
        regions: &["PT"],
        country_code: "351",
        trunk_prefix: None,
        min_national_len: 9,
        max_national_len: 9,
    },
    RegionDialRule {
        regions: &["TR"],
        country_code: "90",
        trunk_prefix: Some("0"),
        min_national_len: 10,
        max_national_len: 10,
    },
    RegionDialRule {
        regions: &["RU", "KZ"],
        country_code: "7",
        trunk_prefix: Some("8"),
        min_national_len: 10,
        max_national_len: 10,
    },
    // Americas, Middle East & Africa
    RegionDialRule {
        regions: &["BR"],
        country_code: "55",
        trunk_prefix: Some("0"),
        min_national_len: 10,
        max_national_len: 11,
    },
    RegionDialRule {
        regions: &["MX"],
        country_code: "52",
        trunk_prefix: None,
        min_national_len: 10,
        max_national_len: 10,
    },
    RegionDialRule {
        regions: &["AE"],
        country_code: "971",
        trunk_prefix: Some("0"),
        min_national_len: 8,
        max_national_len: 9,
    },
    RegionDialRule {
        regions: &["SA"],
        country_code: "966",
        trunk_prefix: Some("0"),
        min_national_len: 9,
        max_national_len: 9,
    },
    RegionDialRule {
        regions: &["IL"],
        country_code: "972",
        trunk_prefix: Some("0"),
        min_national_len: 8,
        max_national_len: 9,
    },
    RegionDialRule {
        regions: &["ZA"],
        country_code: "27",
        trunk_prefix: Some("0"),
        min_national_len: 9,
        max_national_len: 9,
    },
];

/// Convert a raw phone string into strict E.164 (`+[1-9][0-9]{6,14}`) using an optional ISO-3166
/// alpha-2 region code. Numbers containing extensions, alphabetic characters, or belonging to
/// unsupported national formats return `None` so they remain visible in `unresolvedPhones`.
pub fn normalize_phone_e164(raw: &str, region: Option<&str>) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("ext")
        || lower.contains('x')
        || trimmed.contains([';', ',', '#'])
        || trimmed.chars().any(|c| c.is_ascii_alphabetic())
    {
        return None;
    }

    let has_plus = trimmed.starts_with('+');
    let digits: String = trimmed.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }

    let candidate = if has_plus {
        format!("+{digits}")
    } else if let Some(rest) = digits.strip_prefix("00") {
        format!("+{rest}")
    } else {
        let reg = region.unwrap_or("").trim().to_ascii_uppercase();
        let rule = REGION_DIAL_RULES
            .iter()
            .find(|r| r.regions.contains(&reg.as_str()))?;

        // Check national number with trunk prefix stripped, bare national number, or explicit country code prefix.
        let national = if let Some(tp) = rule.trunk_prefix
            && let Some(stripped) = digits.strip_prefix(tp)
            && (rule.min_national_len..=rule.max_national_len).contains(&stripped.len())
        {
            Some(stripped)
        } else if (rule.min_national_len..=rule.max_national_len).contains(&digits.len())
            && rule
                .trunk_prefix
                .is_none_or(|tp| !digits.starts_with(tp) || reg == "CN")
        {
            Some(digits.as_str())
        } else if let Some(after_cc) = digits.strip_prefix(rule.country_code)
            && (rule.min_national_len..=rule.max_national_len).contains(&after_cc.len())
        {
            Some(after_cc)
        } else {
            None
        }?;
        format!("+{}{}", rule.country_code, national)
    };

    if botseat_core::host_bridge::is_valid_e164(&candidate) {
        Some(candidate)
    } else {
        None
    }
}

/// Normalize phone numbers and deduplicate phone/email arrays on a contact record.
pub fn normalize_contact(
    name: String,
    raw_phones: &[String],
    raw_emails: &[String],
    region: Option<&str>,
) -> ContactRecord {
    let mut phones_seen = BTreeSet::new();
    let mut phones = Vec::new();
    let mut unresolved_phones = Vec::new();

    for raw in raw_phones {
        if let Some(e164) = normalize_phone_e164(raw, region) {
            if phones_seen.insert(e164.clone()) {
                phones.push(e164);
            }
        } else if !raw.trim().is_empty() {
            unresolved_phones.push(raw.clone());
        }
    }

    let mut emails_seen = BTreeSet::new();
    let mut emails = Vec::new();
    for raw in raw_emails {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && emails_seen.insert(trimmed.to_ascii_lowercase()) {
            emails.push(trimmed.to_owned());
        }
    }

    ContactRecord {
        name,
        phones,
        emails,
        unresolved_phones,
    }
}

/// Native macOS Contacts adapter.
pub struct MacContacts {
    runner: Arc<dyn NativeCommandRunner>,
}

impl MacContacts {
    pub fn new(runner: Arc<dyn NativeCommandRunner>) -> Self {
        Self { runner }
    }

    pub fn system_default() -> Self {
        Self::new(Arc::new(SystemCommandRunner::default()))
    }

    async fn query_raw(
        &self,
        input: Value,
        cancel: &CancellationToken,
    ) -> Result<FindContactsResult, CoreError> {
        let payload = serde_json::to_string(&input)
            .map_err(|e| CoreError::validation("contacts_invalid_input", e.to_string()))?;
        let stdout = self
            .runner
            .run(
                "/usr/bin/osascript",
                &[
                    "-l".to_owned(),
                    "JavaScript".to_owned(),
                    "-e".to_owned(),
                    BOTSEAT_CONTACTS_LOOKUP_JXA.to_owned(),
                    payload,
                ],
                None,
                DEFAULT_NATIVE_CMD_TIMEOUT,
                cancel,
            )
            .await
            .map_err(|e| CoreError::forbidden("permission_denied", e.message))?;

        let raw: Value = serde_json::from_str(stdout.trim()).map_err(|_| {
            CoreError::unavailable(
                "contacts_parse_failed",
                "Contacts bridge returned an unreadable response.",
            )
        })?;

        if raw.get("permissionDenied").and_then(Value::as_bool) == Some(true) {
            return Err(CoreError::forbidden(
                "permission_denied",
                "Contacts access is not granted on this Mac. Enable Contacts permission in BotSeat Settings -> Computer -> Messages.",
            ));
        }

        let region = raw.get("region").and_then(Value::as_str).map(str::to_owned);
        let total = raw.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
        let raw_contacts = raw
            .get("contacts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut contacts = Vec::with_capacity(raw_contacts.len().min(CONTACTS_MAX_RESULTS));
        for entry in raw_contacts.into_iter().take(CONTACTS_MAX_RESULTS) {
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let phones: Vec<String> = entry
                .get("phones")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let emails: Vec<String> = entry
                .get("emails")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            contacts.push(normalize_contact(name, &phones, &emails, region.as_deref()));
        }

        let effective_total = total.max(contacts.len());
        let truncated = if effective_total > CONTACTS_MAX_RESULTS
            || raw.get("truncated").and_then(Value::as_str) == Some("count")
        {
            Some("count".to_owned())
        } else {
            None
        };

        Ok(FindContactsResult {
            kind: "find-contacts".to_owned(),
            region,
            contacts,
            total: effective_total,
            truncated,
        })
    }

    /// Find people in macOS Contacts by name (capped strictly at 200 records; never prompts TCC).
    pub async fn find(
        &self,
        query: &str,
        cancel: &CancellationToken,
    ) -> Result<FindContactsResult, CoreError> {
        let trimmed = query.trim();
        if trimmed.is_empty() || trimmed.len() > 16_000 {
            return Err(CoreError::validation(
                "invalid_arguments",
                "Search query must be non-empty and at most 16000 characters.",
            ));
        }
        self.query_raw(json!({ "query": query, "allowPrompt": false }), cancel)
            .await
    }

    /// Explicit user-initiated permission trigger called ONLY from the desktop settings dialog.
    pub async fn trigger_permission_prompt(
        &self,
        cancel: &CancellationToken,
    ) -> Result<FindContactsResult, CoreError> {
        self.query_raw(json!({ "query": "a", "allowPrompt": true }), cancel)
            .await
    }

    /// Prompt-free handle -> display-name enrichment for Messages results (up to 200 distinct handles).
    pub async fn people(
        &self,
        handles: &[String],
        cancel: &CancellationToken,
    ) -> BTreeMap<String, String> {
        let mut requested = Vec::new();
        let mut seen = BTreeSet::new();
        for h in handles {
            if !h.is_empty() && seen.insert(h.clone()) {
                requested.push(h.clone());
                if requested.len() >= CONTACTS_MAX_RESULTS {
                    break;
                }
            }
        }
        if requested.is_empty() {
            return BTreeMap::new();
        }
        let Ok(res) = self
            .query_raw(
                json!({ "handles": requested, "allowPrompt": false }),
                cancel,
            )
            .await
        else {
            return BTreeMap::new();
        };

        let mut people = BTreeMap::new();
        for handle in requested {
            let mut names = Vec::new();
            let mut seen_names = BTreeSet::new();
            for contact in &res.contacts {
                if contact.name.is_empty() {
                    continue;
                }
                let matched = contact
                    .phones
                    .iter()
                    .chain(contact.emails.iter())
                    .any(|v| v.eq_ignore_ascii_case(&handle));
                if matched && seen_names.insert(contact.name.clone()) {
                    names.push(contact.name.clone());
                }
            }
            if !names.is_empty() {
                people.insert(handle, names.join(" / "));
            }
        }
        people
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::NativeCmdError;
    use std::time::Duration;

    struct FakeContactsRunner {
        stdout: String,
    }

    #[async_trait::async_trait]
    impl NativeCommandRunner for FakeContactsRunner {
        async fn run(
            &self,
            _program: &str,
            _args: &[String],
            _stdin: Option<&[u8]>,
            _timeout: Duration,
            _cancel: &CancellationToken,
        ) -> Result<String, NativeCmdError> {
            Ok(self.stdout.clone())
        }
    }

    #[test]
    fn normalizes_phones_and_collects_unresolved() {
        let rec = normalize_contact(
            "Maya Chen".to_owned(),
            &[
                "(415) 555-0134".to_owned(),
                "+1 415-555-0134".to_owned(),
                "555-0199 ext 42".to_owned(),
            ],
            &["Maya@Example.com".to_owned(), "maya@example.com".to_owned()],
            Some("US"),
        );
        assert_eq!(rec.phones, vec!["+14155550134"]);
        assert_eq!(rec.unresolved_phones, vec!["555-0199 ext 42"]);
        assert_eq!(rec.emails, vec!["Maya@Example.com"]);
    }

    #[test]
    fn normalizes_extended_international_regions() {
        assert_eq!(
            normalize_phone_e164("010-1234-5678", Some("KR")).as_deref(),
            Some("+821012345678")
        );
        assert_eq!(
            normalize_phone_e164("09876543210", Some("IN")).as_deref(),
            Some("+919876543210")
        );
        assert_eq!(
            normalize_phone_e164("(11) 91234-5678", Some("BR")).as_deref(),
            Some("+5511912345678")
        );
        assert_eq!(
            normalize_phone_e164("612 345 678", Some("ES")).as_deref(),
            Some("+34612345678")
        );
        assert_eq!(
            normalize_phone_e164("06-12345678", Some("NL")).as_deref(),
            Some("+31612345678")
        );
        assert_eq!(
            normalize_phone_e164("050 123 4567", Some("AE")).as_deref(),
            Some("+971501234567")
        );
        assert_eq!(
            normalize_phone_e164("13800138000", Some("CN")).as_deref(),
            Some("+8613800138000")
        );
        assert_eq!(normalize_phone_e164("12345", Some("ZZ")), None);
    }

    #[tokio::test]
    async fn find_contacts_caps_at_200_and_marks_truncated() {
        let mut fake_list = Vec::new();
        for i in 0..205 {
            fake_list.push(json!({
                "id": format!("c-{i}"),
                "name": format!("User {i}"),
                "phones": [format!("+1555000{:04}", i)],
                "emails": []
            }));
        }
        let runner = Arc::new(FakeContactsRunner {
            stdout: json!({
                "kind": "find-contacts",
                "region": "US",
                "contacts": fake_list,
                "total": 205
            })
            .to_string(),
        });
        let contacts = MacContacts::new(runner);
        let res = contacts
            .find("User", &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(res.contacts.len(), 200);
        assert_eq!(res.total, 205);
        assert_eq!(res.truncated.as_deref(), Some("count"));
    }
}
