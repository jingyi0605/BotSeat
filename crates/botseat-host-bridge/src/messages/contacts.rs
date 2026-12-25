//! Native macOS Contacts lookup (`FP-094`) with strict 200-result cap, E.164 phone normalization,
//! and prompt-free handle-to-name enrichment for Messages queries.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use botseat_core::CoreError;
use botseat_core::host_bridge::CONTACTS_MAX_RESULTS;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::messages::{DEFAULT_NATIVE_CMD_TIMEOUT, NativeCommandRunner, SystemCommandRunner};

const CONTACTS_JXA_SCRIPT: &str = r#"ObjC.import('Contacts'); ObjC.import('Foundation');
function run(argv) {
  const input = JSON.parse(argv[0]);
  const store = $.CNContactStore.alloc.init;
  const error = Ref();
  const keys = $([
    $.CNContactIdentifierKey,
    $.CNContactGivenNameKey,
    $.CNContactFamilyNameKey,
    $.CNContactMiddleNameKey,
    $.CNContactNicknameKey,
    $.CNContactOrganizationNameKey,
    $.CNContactPhoneNumbersKey,
    $.CNContactEmailAddressesKey
  ]);
  const result = [];
  const seen = {};
  let total = 0;
  const region = ObjC.unwrap($.NSLocale.currentLocale.objectForKey($.NSLocaleCountryCode)) || null;
  const authStatus = Number($.CNContactStore.authorizationStatusForEntityType(0));
  if (input.handles && authStatus !== 3 && authStatus !== 4) {
    return JSON.stringify({ kind: 'find-contacts', region: region, contacts: [], total: 0 });
  }
  const predicates = input.handles
    ? input.handles.map(function(handle) {
        return handle.indexOf('@') >= 0
          ? $.CNContact.predicateForContactsMatchingEmailAddress($(handle))
          : $.CNContact.predicateForContactsMatchingPhoneNumber($.CNPhoneNumber.phoneNumberWithString($(handle)));
      })
    : [$.CNContact.predicateForContactsMatchingName($(input.query))];
  for (let p = 0; p < predicates.length; p++) {
    const contacts = store.unifiedContactsMatchingPredicateKeysToFetchError(predicates[p], keys, error);
    if (!contacts) throw Error('Contacts access unavailable');
    const count = Number(contacts.count);
    total += count;
    const cap = Math.min(count, 201);
    for (let i = 0; i < cap; i++) {
      const c = contacts.objectAtIndex(i);
      const id = ObjC.unwrap(c.identifier);
      if (seen[id]) continue;
      seen[id] = true;
      const phones = [];
      const emails = [];
      for (let j = 0; j < Number(c.phoneNumbers.count); j++) {
        phones.push(ObjC.unwrap(c.phoneNumbers.objectAtIndex(j).value.stringValue));
      }
      for (let j = 0; j < Number(c.emailAddresses.count); j++) {
        emails.push(ObjC.unwrap(c.emailAddresses.objectAtIndex(j).value));
      }
      const parts = [ObjC.unwrap(c.givenName), ObjC.unwrap(c.middleName), ObjC.unwrap(c.familyName)].filter(Boolean);
      const name = parts.join(' ') || ObjC.unwrap(c.nickname) || ObjC.unwrap(c.organizationName) || '';
      result.push({ id: id, name: name, phones: phones, emails: emails });
    }
  }
  const out = { kind: 'find-contacts', region: region, contacts: result.slice(0, 200), total: total };
  if (total > 200) out.truncated = 'count';
  return JSON.stringify(out);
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

/// Normalize a raw phone string into strict E.164 (`+[1-9][0-9]{6,14}`) using an optional ISO-3166
/// alpha-2 region code. Strings with extensions (`ext`, `x`, `;`, `,`, `#`) or unparseable lengths
/// return `None` so callers keep them in `unresolvedPhones`.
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
        match reg.as_str() {
            "US" | "CA" => {
                if digits.len() == 10 {
                    format!("+1{digits}")
                } else if digits.len() == 11 && digits.starts_with('1') {
                    format!("+{digits}")
                } else {
                    return None;
                }
            }
            "CN" => {
                if digits.len() == 11 && digits.starts_with('1') {
                    format!("+86{digits}")
                } else if digits.starts_with("86") && digits.len() == 13 {
                    format!("+{digits}")
                } else if digits.starts_with('0') && (10..=12).contains(&digits.len()) {
                    format!("+86{}", &digits[1..])
                } else {
                    return None;
                }
            }
            "GB" | "UK" => {
                if digits.starts_with('0') && (10..=11).contains(&digits.len()) {
                    format!("+44{}", &digits[1..])
                } else if digits.starts_with("44") && (11..=12).contains(&digits.len()) {
                    format!("+{digits}")
                } else {
                    return None;
                }
            }
            "JP" => {
                if digits.starts_with('0') && (10..=11).contains(&digits.len()) {
                    format!("+81{}", &digits[1..])
                } else {
                    return None;
                }
            }
            "AU" => {
                if digits.starts_with('0') && digits.len() == 10 {
                    format!("+61{}", &digits[1..])
                } else {
                    return None;
                }
            }
            "DE" => {
                if digits.starts_with('0') && (10..=12).contains(&digits.len()) {
                    format!("+49{}", &digits[1..])
                } else {
                    return None;
                }
            }
            "FR" => {
                if digits.starts_with('0') && digits.len() == 10 {
                    format!("+33{}", &digits[1..])
                } else {
                    return None;
                }
            }
            "HK" => {
                if digits.len() == 8 {
                    format!("+852{digits}")
                } else {
                    return None;
                }
            }
            "TW" => {
                if digits.starts_with('0') && (9..=10).contains(&digits.len()) {
                    format!("+886{}", &digits[1..])
                } else {
                    return None;
                }
            }
            "SG" => {
                if digits.len() == 8 {
                    format!("+65{digits}")
                } else {
                    return None;
                }
            }
            _ => return None,
        }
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
        Self::new(Arc::new(SystemCommandRunner))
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
                    CONTACTS_JXA_SCRIPT.to_owned(),
                    payload,
                ],
                None,
                DEFAULT_NATIVE_CMD_TIMEOUT,
                cancel,
            )
            .await
            .map_err(|e| {
                CoreError::forbidden(
                    "contacts_unavailable",
                    format!("Contacts lookup failed: {}", e.message),
                )
            })?;

        let raw: Value = serde_json::from_str(stdout.trim()).map_err(|e| {
            CoreError::unavailable(
                "contacts_parse_failed",
                format!("Failed parsing Contacts output: {e}"),
            )
        })?;

        let region = raw
            .get("region")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let total = raw
            .get("total")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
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

    /// Find people in macOS Contacts by name (capped strictly at 200 records).
    pub async fn find(
        &self,
        query: &str,
        cancel: &CancellationToken,
    ) -> Result<FindContactsResult, CoreError> {
        let trimmed = query.trim();
        if trimmed.is_empty() || trimmed.len() > 16_000 {
            return Err(CoreError::validation(
                "invalid_arguments",
                "query is required and must be at most 16000 characters",
            ));
        }
        self.query_raw(json!({ "query": query }), cancel).await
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
        let Ok(res) = self.query_raw(json!({ "handles": requested }), cancel).await else {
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
        let res = contacts.find("User", &CancellationToken::new()).await.unwrap();
        assert_eq!(res.contacts.len(), 200);
        assert_eq!(res.total, 205);
        assert_eq!(res.truncated.as_deref(), Some("count"));
    }
}
