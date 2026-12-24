//! Topmost `Authentication-Results` header unfolding and DMARC/DKIM sender verification.
//! Mirrors `OutcomeGo/packages/plugins/email/connector/authentication.ts`.

/// Extract header values of `name` (case-insensitive) after RFC 5322 unfolding,
/// preserving top-to-bottom order.
pub fn header_values(raw: &str, name: &str) -> Vec<String> {
    let mut unfolded = String::with_capacity(raw.len());
    let mut first = true;
    for line in raw.split('\n') {
        let stripped = line.strip_suffix('\r').unwrap_or(line);
        if !first && (stripped.starts_with(' ') || stripped.starts_with('\t')) {
            unfolded.push(' ');
            unfolded.push_str(stripped.trim_start_matches([' ', '\t']));
        } else {
            if !first {
                unfolded.push('\n');
            }
            unfolded.push_str(stripped);
            first = false;
        }
    }

    let prefix = format!("{}:", name.to_ascii_lowercase());
    unfolded
        .lines()
        .filter(|line| line.to_ascii_lowercase().starts_with(&prefix))
        .map(|line| line[prefix.len()..].trim().to_owned())
        .collect()
}

fn domain_of(address: &str) -> String {
    address
        .rsplit('@')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

/// Relaxed DMARC-style alignment: signing and From domains match or one is a subdomain of the other.
fn aligned(from_domain: &str, signer: &str) -> bool {
    let domain = signer
        .trim()
        .to_ascii_lowercase()
        .trim_start_matches('@')
        .rsplit('@')
        .next()
        .unwrap_or_default()
        .to_owned();
    if domain.is_empty() || from_domain.is_empty() {
        return false;
    }
    from_domain == domain
        || from_domain.ends_with(&format!(".{domain}"))
        || domain.ends_with(&format!(".{from_domain}"))
}

/// Returns true iff the receiving mail server authenticated the `From` domain.
///
/// Only the topmost `Authentication-Results` header is trusted (added by the receiving provider;
/// lower ones can be spoofed by the sender). DMARC `pass` decides; when DMARC is absent or
/// `none`/`temperror`/`neutral`, a relaxed-aligned `dkim=pass` is accepted.
pub fn sender_authenticated(raw_headers: &str, from_address: &str) -> bool {
    if !from_address.contains('@') {
        return false;
    }
    let values = header_values(raw_headers, "Authentication-Results");
    let Some(results) = values.first() else {
        return false;
    };

    let methods: Vec<String> = results
        .split(';')
        .skip(1)
        .map(|part| part.trim().to_ascii_lowercase())
        .collect();

    if let Some(dmarc) = methods.iter().find(|part| part.starts_with("dmarc=")) {
        if dmarc.starts_with("dmarc=pass") {
            return true;
        }
        let non_decisive = dmarc.starts_with("dmarc=none")
            || dmarc.starts_with("dmarc=temperror")
            || dmarc.starts_with("dmarc=neutral");
        if !non_decisive {
            return false;
        }
    }

    let from_domain = domain_of(from_address);
    methods.iter().any(|part| {
        if !part.starts_with("dkim=pass") {
            return false;
        }
        extract_header_signer(part).is_some_and(|signer| aligned(&from_domain, signer))
    })
}

fn extract_header_signer(part: &str) -> Option<&str> {
    for needle in ["header.d=", "header.i="] {
        if let Some(idx) = part.find(needle) {
            let rest = &part[idx + needle.len()..];
            let end = rest
                .find(|c: char| c.is_whitespace() || c == ';')
                .unwrap_or(rest.len());
            let token = rest[..end].trim();
            if !token.is_empty() {
                return Some(token);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topmost_authentication_results_wins_and_prevents_spoofing() {
        let headers = concat!(
            "Authentication-Results: mx.google.com;\r\n",
            "\tdmarc=fail (p=NONE) header.from=example.com;\r\n",
            "\tdkim=fail header.d=example.com\r\n",
            "Authentication-Results: spoofed.attacker;\r\n",
            "\tdmarc=pass header.from=example.com\r\n",
        );
        assert!(!sender_authenticated(headers, "owner@example.com"));
    }

    #[test]
    fn dmarc_pass_authenticates_owner() {
        let headers = concat!(
            "Authentication-Results: mx.google.com;\r\n",
            "  spf=pass smtp.mailfrom=owner@example.com;\r\n",
            "  dmarc=pass (p=REJECT) header.from=example.com\r\n",
        );
        assert!(sender_authenticated(headers, "owner@example.com"));
    }

    #[test]
    fn dmarc_none_falls_back_to_relaxed_aligned_dkim() {
        let headers = concat!(
            "Authentication-Results: mail.provider.net;\r\n",
            "  dmarc=none header.from=sub.example.com;\r\n",
            "  dkim=pass header.d=example.com\r\n",
        );
        assert!(sender_authenticated(headers, "boss@sub.example.com"));

        let unaligned = concat!(
            "Authentication-Results: mail.provider.net;\r\n",
            "  dmarc=none header.from=example.com;\r\n",
            "  dkim=pass header.d=unrelated.org\r\n",
        );
        assert!(!sender_authenticated(unaligned, "boss@example.com"));
    }
}
