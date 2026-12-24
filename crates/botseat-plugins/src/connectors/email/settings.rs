//! Mail server endpoint parsing, provider auto-detection (known table + MX + Thunderbird ISPDB),
//! and owner address validation. Mirrors `OutcomeGo/packages/plugins/email/connector/settings.ts`.

use std::collections::BTreeSet;
use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

static ADDRESS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^[^\s@<>,;"]+@([^\s@<>,;"]+\.[^\s@<>,;"]+)$"#).unwrap());
static SCHEME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^([a-z]+)://").unwrap());
static HOST_PORT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(\[[0-9a-f:.]+\]|[a-z0-9.-]+)(?::(\d{1,5}))?/?$").unwrap());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointKind {
    Imap,
    Smtp,
}

impl EndpointKind {
    fn scheme(self) -> &'static str {
        match self {
            Self::Imap => "imap",
            Self::Smtp => "smtp",
        }
    }

    fn upper(self) -> &'static str {
        match self {
            Self::Imap => "IMAP",
            Self::Smtp => "SMTP",
        }
    }

    fn implicit_tls_port(self) -> u16 {
        match self {
            Self::Imap => 993,
            Self::Smtp => 465,
        }
    }

    fn plain_default_port(self) -> u16 {
        match self {
            Self::Imap => 143,
            Self::Smtp => 587,
        }
    }
}

/// One mail server: implicit TLS (`secure`), required STARTTLS (`starttls`),
/// or plaintext/opportunistic for a local bridge or test server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailEndpoint {
    pub host: String,
    pub port: u16,
    pub secure: bool,
    pub starttls: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailSettings {
    pub address: String,
    pub username: String,
    pub password: String,
    pub imap: MailEndpoint,
    pub smtp: MailEndpoint,
    pub detected_by: String,
    pub owners: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerPair {
    pub imap: String,
    pub smtp: String,
}

struct ProviderDef {
    name: &'static str,
    domains: &'static [&'static str],
    mx_suffixes: &'static [&'static str],
    imap: &'static str,
    smtp: &'static str,
}

const PROVIDERS: &[ProviderDef] = &[
    ProviderDef {
        name: "Gmail / Google Workspace",
        domains: &["gmail.com", "googlemail.com"],
        mx_suffixes: &["google.com", "googlemail.com"],
        imap: "imap.gmail.com:993",
        smtp: "smtp.gmail.com:465",
    },
    ProviderDef {
        name: "iCloud Mail",
        domains: &["icloud.com", "me.com", "mac.com"],
        mx_suffixes: &["icloud.com"],
        imap: "imap.mail.me.com:993",
        smtp: "smtp.mail.me.com:587",
    },
    ProviderDef {
        name: "Fastmail",
        domains: &["fastmail.com", "fastmail.fm"],
        mx_suffixes: &["messagingengine.com"],
        imap: "imap.fastmail.com:993",
        smtp: "smtp.fastmail.com:465",
    },
    ProviderDef {
        name: "Yahoo Mail",
        domains: &["yahoo.com", "ymail.com", "rocketmail.com"],
        mx_suffixes: &["yahoodns.net"],
        imap: "imap.mail.yahoo.com:993",
        smtp: "smtp.mail.yahoo.com:465",
    },
    ProviderDef {
        name: "AOL Mail",
        domains: &["aol.com"],
        mx_suffixes: &[],
        imap: "imap.aol.com:993",
        smtp: "smtp.aol.com:465",
    },
    ProviderDef {
        name: "Zoho Mail",
        domains: &["zoho.com", "zohomail.com"],
        mx_suffixes: &["zoho.com", "zoho.eu", "zoho.in"],
        imap: "imap.zoho.com:993",
        smtp: "smtp.zoho.com:465",
    },
    ProviderDef {
        name: "Purelymail",
        domains: &["purelymail.com"],
        mx_suffixes: &["purelymail.com"],
        imap: "imap.purelymail.com:993",
        smtp: "smtp.purelymail.com:465",
    },
    ProviderDef {
        name: "QQ Mail",
        domains: &["qq.com", "foxmail.com"],
        mx_suffixes: &[],
        imap: "imap.qq.com:993",
        smtp: "smtp.qq.com:465",
    },
    ProviderDef {
        name: "Tencent Exmail",
        domains: &[],
        mx_suffixes: &["exmail.qq.com", "mxbiz1.qq.com", "mxbiz2.qq.com"],
        imap: "imap.exmail.qq.com:993",
        smtp: "smtp.exmail.qq.com:465",
    },
    ProviderDef {
        name: "NetEase 163 Mail",
        domains: &["163.com"],
        mx_suffixes: &["163.com"],
        imap: "imap.163.com:993",
        smtp: "smtp.163.com:465",
    },
    ProviderDef {
        name: "NetEase 126 Mail",
        domains: &["126.com"],
        mx_suffixes: &["126.com"],
        imap: "imap.126.com:993",
        smtp: "smtp.126.com:465",
    },
    ProviderDef {
        name: "NetEase Yeah Mail",
        domains: &["yeah.net"],
        mx_suffixes: &["yeah.net"],
        imap: "imap.yeah.net:993",
        smtp: "smtp.yeah.net:465",
    },
    ProviderDef {
        name: "Alibaba Mail",
        domains: &["aliyun.com"],
        mx_suffixes: &["mxhichina.com", "aliyun.com"],
        imap: "imap.qiye.aliyun.com:993",
        smtp: "smtp.qiye.aliyun.com:465",
    },
];

struct UnsupportedProvider {
    domains: &'static [&'static str],
    mx_suffixes: &'static [&'static str],
    reason: &'static str,
}

const UNSUPPORTED_PROVIDERS: &[UnsupportedProvider] = &[
    UnsupportedProvider {
        domains: &["outlook.com", "hotmail.com", "live.com", "msn.com"],
        mx_suffixes: &["outlook.com", "protection.outlook.com"],
        reason: "Microsoft (Outlook.com and Microsoft 365) only allows OAuth sign-in for mail apps, so an app password cannot connect. Use another mailbox for the Bot.",
    },
    UnsupportedProvider {
        domains: &["proton.me", "protonmail.com", "pm.me", "protonmail.ch"],
        mx_suffixes: &["protonmail.ch"],
        reason: "Proton Mail needs Proton Mail Bridge (paid plans). Run Bridge where the Bot computer can reach it, then enter its IMAP and SMTP addresses (for example imap://bridge-host:1143 and smtp://bridge-host:1025) and the Bridge password.",
    },
];

fn matches_suffix(host: &str, suffix: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let s = suffix.to_ascii_lowercase();
    h == s || h.ends_with(&format!(".{s}"))
}

/// Parse `host`, `host:port`, `imap://`, `imaps://`, `smtp://`, or `smtps://`.
pub fn parse_endpoint(value: &str, kind: EndpointKind) -> Result<MailEndpoint, CoreError> {
    let trimmed = value.trim();
    let scheme = SCHEME_RE
        .captures(trimmed)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_ascii_lowercase());
    let base_scheme = kind.scheme();
    let tls_scheme = format!("{base_scheme}s");
    if let Some(ref s) = scheme
        && s != base_scheme
        && s != &tls_scheme
    {
        return Err(CoreError::validation(
            "invalid_mail_server",
            format!(
                "{} server must use {}:// or {}://",
                kind.upper(),
                base_scheme,
                tls_scheme
            ),
        ));
    }
    let rest = match &scheme {
        Some(s) => &trimmed[s.len() + 3..],
        None => trimmed,
    };
    let caps = HOST_PORT_RE.captures(rest).ok_or_else(|| {
        CoreError::validation(
            "invalid_mail_server",
            format!("Invalid {} server: {value}", kind.upper()),
        )
    })?;
    let host = caps[1]
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let implicit = kind.implicit_tls_port();
    let port: u16 = match caps.get(2) {
        Some(p) => p
            .as_str()
            .parse::<u16>()
            .ok()
            .filter(|&v| v > 0)
            .ok_or_else(|| {
                CoreError::validation(
                    "invalid_mail_server",
                    format!("Invalid {} port: {value}", kind.upper()),
                )
            })?,
        None if scheme.as_deref() == Some(base_scheme) => kind.plain_default_port(),
        None => implicit,
    };

    if scheme.as_deref() == Some(tls_scheme.as_str()) {
        return Ok(MailEndpoint {
            host,
            port,
            secure: true,
            starttls: false,
        });
    }
    if scheme.as_deref() == Some(base_scheme) {
        return Ok(MailEndpoint {
            host,
            port,
            secure: false,
            starttls: false,
        });
    }
    if port == implicit || port == 993 || port == 465 {
        Ok(MailEndpoint {
            host,
            port,
            secure: true,
            starttls: false,
        })
    } else {
        Ok(MailEndpoint {
            host,
            port,
            secure: false,
            starttls: true,
        })
    }
}

/// Parse Thunderbird ISPDB XML for the first TLS/STARTTLS IMAP and SMTP endpoints.
pub fn parse_ispdb(xml: &str) -> Option<ServerPair> {
    let imap = find_ispdb_server(xml, "incomingServer", "imap")?;
    let smtp = find_ispdb_server(xml, "outgoingServer", "smtp")?;
    if imap.0.contains('%') || smtp.0.contains('%') {
        return None;
    }
    Some(ServerPair {
        imap: format!("{}:{}", imap.0, imap.1),
        smtp: format!("{}:{}", smtp.0, smtp.1),
    })
}

fn find_ispdb_server(xml: &str, tag: &str, kind: &str) -> Option<(String, u16)> {
    let re = Regex::new(&format!(
        r#"(?s)<{tag}\s+[^>]*type="{kind}"[^>]*>(.*?)</{tag}>"#
    ))
    .ok()?;
    let host_re = Regex::new(r"<hostname>([^<]+)</hostname>").ok()?;
    let port_re = Regex::new(r"<port>(\d+)</port>").ok()?;
    let sock_re = Regex::new(r"<socketType>([^<]+)</socketType>").ok()?;
    for caps in re.captures_iter(xml) {
        let block = &caps[1];
        let host = host_re
            .captures(block)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().trim());
        let port = port_re
            .captures(block)
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse::<u16>().ok());
        let socket = sock_re
            .captures(block)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().trim().to_ascii_uppercase())
            .unwrap_or_default();
        if let (Some(h), Some(p)) = (host, port)
            && (socket.contains("SSL") || socket.contains("STARTTLS"))
        {
            return Some((h.to_owned(), p));
        }
    }
    None
}

#[async_trait]
pub trait MailServerLookup: Send + Sync {
    async fn mx(&self, domain: &str) -> Vec<String>;
    async fn ispdb(&self, domain: &str) -> Option<ServerPair>;
}

pub struct DefaultMailServerLookup {
    client: reqwest::Client,
}

impl Default for DefaultMailServerLookup {
    fn default() -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(8))
            .build()
            .expect("reqwest client");
        Self { client }
    }
}

#[async_trait]
impl MailServerLookup for DefaultMailServerLookup {
    async fn mx(&self, domain: &str) -> Vec<String> {
        let urls = [
            format!(
                "https://cloudflare-dns.com/dns-query?name={}&type=MX",
                percent_encoding::utf8_percent_encode(domain, percent_encoding::NON_ALPHANUMERIC)
            ),
            format!(
                "https://dns.google/resolve?name={}&type=MX",
                percent_encoding::utf8_percent_encode(domain, percent_encoding::NON_ALPHANUMERIC)
            ),
        ];
        for url in urls {
            let Ok(resp) = self
                .client
                .get(&url)
                .header("Accept", "application/dns-json")
                .send()
                .await
            else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let Ok(val) = resp.json::<Value>().await else {
                continue;
            };
            let Some(answers) = val.get("Answer").and_then(Value::as_array) else {
                continue;
            };
            let mut records: Vec<(u32, String)> = Vec::new();
            for ans in answers {
                let Some(data) = ans.get("data").and_then(Value::as_str) else {
                    continue;
                };
                let mut parts = data.split_whitespace();
                let prio = parts
                    .next()
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(100);
                if let Some(exchange) = parts.next() {
                    let clean = exchange.trim_end_matches('.').to_ascii_lowercase();
                    if !clean.is_empty() {
                        records.push((prio, clean));
                    }
                }
            }
            if !records.is_empty() {
                records.sort_by_key(|(prio, _)| *prio);
                return records.into_iter().map(|(_, host)| host).collect();
            }
        }
        Vec::new()
    }

    async fn ispdb(&self, domain: &str) -> Option<ServerPair> {
        let url = format!(
            "https://autoconfig.thunderbird.net/v1.1/{}",
            percent_encoding::utf8_percent_encode(domain, percent_encoding::NON_ALPHANUMERIC)
        );
        let resp = self.client.get(url).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let xml = resp.text().await.ok()?;
        parse_ispdb(&xml)
    }
}

fn find_unsupported(domain: &str, mx_hosts: &[String]) -> Option<&'static str> {
    UNSUPPORTED_PROVIDERS.iter().find_map(|entry| {
        if entry.domains.contains(&domain)
            || mx_hosts
                .iter()
                .any(|h| entry.mx_suffixes.iter().any(|s| matches_suffix(h, s)))
        {
            Some(entry.reason)
        } else {
            None
        }
    })
}

/// Detect IMAP and SMTP servers for `address`: built-in table -> MX -> Thunderbird ISPDB.
pub async fn detect_servers(
    address: &str,
    lookup: &dyn MailServerLookup,
) -> Result<(ServerPair, String), CoreError> {
    let domain = ADDRESS_RE
        .captures(address.trim())
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_ascii_lowercase())
        .ok_or_else(|| {
            CoreError::validation(
                "invalid_email_address",
                "Enter the mailbox's full email address",
            )
        })?;

    if let Some(p) = PROVIDERS
        .iter()
        .find(|p| p.domains.contains(&domain.as_str()))
    {
        return Ok((
            ServerPair {
                imap: p.imap.to_owned(),
                smtp: p.smtp.to_owned(),
            },
            p.name.to_owned(),
        ));
    }
    if let Some(reason) = find_unsupported(&domain, &[]) {
        return Err(CoreError::validation("unsupported_email_provider", reason));
    }

    let mx_hosts = lookup.mx(&domain).await;
    if let Some(reason) = find_unsupported(&domain, &mx_hosts) {
        return Err(CoreError::validation("unsupported_email_provider", reason));
    }
    if let Some(p) = PROVIDERS.iter().find(|p| {
        mx_hosts
            .iter()
            .any(|h| p.mx_suffixes.iter().any(|s| matches_suffix(h, s)))
    }) {
        return Ok((
            ServerPair {
                imap: p.imap.to_owned(),
                smtp: p.smtp.to_owned(),
            },
            format!("{} (mail for {domain})", p.name),
        ));
    }

    if let Some(listed) = lookup.ispdb(&domain).await {
        return Ok((listed, "Thunderbird provider database".to_owned()));
    }

    Err(CoreError::validation(
        "mail_server_auto_detect_failed",
        format!(
            "Could not find the mail servers for {domain}. Enter the IMAP and SMTP servers from your provider's mail-app settings."
        ),
    ))
}

fn is_automatic(value: Option<&str>) -> bool {
    match value.map(str::trim) {
        None | Some("") => true,
        Some(v) => v.eq_ignore_ascii_case("auto"),
    }
}

/// Parse `OWNER_ADDRESSES`: `"none"` / empty -> empty list; otherwise comma/space/semicolon separated emails.
pub fn parse_owner_addresses(value: Option<&str>) -> Result<Vec<String>, CoreError> {
    let text = value.map(str::trim).unwrap_or_default();
    if text.is_empty() || text.eq_ignore_ascii_case("none") {
        return Ok(Vec::new());
    }
    let mut owners = BTreeSet::new();
    let mut invalid = Vec::new();
    for token in text.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        let trimmed = token.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            continue;
        }
        if ADDRESS_RE.is_match(&trimmed) {
            owners.insert(trimmed);
        } else {
            invalid.push(trimmed);
        }
    }
    if !invalid.is_empty() {
        return Err(CoreError::validation(
            "invalid_owner_addresses",
            format!(
                "Your own addresses must be plain email addresses separated by commas: {}",
                invalid.join(", ")
            ),
        ));
    }
    Ok(owners.into_iter().collect())
}

pub async fn load_settings_with_lookup(
    get: impl Fn(&str) -> Option<String>,
    lookup: &dyn MailServerLookup,
) -> Result<MailSettings, CoreError> {
    let address = get("EMAIL_ADDRESS")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if !ADDRESS_RE.is_match(&address) {
        return Err(CoreError::validation(
            "invalid_email_address",
            "Enter the mailbox's full email address",
        ));
    }
    let password = get("EMAIL_PASSWORD").unwrap_or_default();
    if password.is_empty() {
        return Err(CoreError::validation(
            "missing_email_password",
            "Enter the mailbox password or app password",
        ));
    }

    let raw_imap = get("IMAP_SERVER");
    let raw_smtp = get("SMTP_SERVER");
    let raw_user = get("EMAIL_USERNAME");
    let raw_owners = get("OWNER_ADDRESSES");

    let mut detected_by = "account settings".to_owned();
    let detected_pair = if is_automatic(raw_imap.as_deref()) || is_automatic(raw_smtp.as_deref()) {
        let (pair, by) = detect_servers(&address, lookup).await?;
        detected_by = by;
        Some(pair)
    } else {
        None
    };

    let imap_str = if is_automatic(raw_imap.as_deref()) {
        detected_pair.as_ref().unwrap().imap.as_str()
    } else {
        raw_imap.as_deref().unwrap()
    };
    let smtp_str = if is_automatic(raw_smtp.as_deref()) {
        detected_pair.as_ref().unwrap().smtp.as_str()
    } else {
        raw_smtp.as_deref().unwrap()
    };

    let username = if is_automatic(raw_user.as_deref()) {
        address.clone()
    } else {
        raw_user.unwrap().trim().to_owned()
    };

    Ok(MailSettings {
        address,
        username,
        password,
        imap: parse_endpoint(imap_str, EndpointKind::Imap)?,
        smtp: parse_endpoint(smtp_str, EndpointKind::Smtp)?,
        detected_by,
        owners: parse_owner_addresses(raw_owners.as_deref())?,
    })
}

pub async fn load_settings(
    get: impl Fn(&str) -> Option<String>,
) -> Result<MailSettings, CoreError> {
    let lookup = DefaultMailServerLookup::default();
    load_settings_with_lookup(get, &lookup).await
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockLookup {
        mx_hosts: Vec<String>,
        ispdb_pair: Option<ServerPair>,
    }

    #[async_trait]
    impl MailServerLookup for MockLookup {
        async fn mx(&self, _domain: &str) -> Vec<String> {
            self.mx_hosts.clone()
        }
        async fn ispdb(&self, _domain: &str) -> Option<ServerPair> {
            self.ispdb_pair.clone()
        }
    }

    #[test]
    fn endpoint_parsing_handles_tls_starttls_and_local_bridge() {
        assert_eq!(
            parse_endpoint("imap.gmail.com:993", EndpointKind::Imap).unwrap(),
            MailEndpoint {
                host: "imap.gmail.com".into(),
                port: 993,
                secure: true,
                starttls: false,
            }
        );
        assert_eq!(
            parse_endpoint("smtp.mail.me.com:587", EndpointKind::Smtp).unwrap(),
            MailEndpoint {
                host: "smtp.mail.me.com".into(),
                port: 587,
                secure: false,
                starttls: true,
            }
        );
        assert_eq!(
            parse_endpoint("imap://127.0.0.1:1143", EndpointKind::Imap).unwrap(),
            MailEndpoint {
                host: "127.0.0.1".into(),
                port: 1143,
                secure: false,
                starttls: false,
            }
        );
        assert_eq!(
            parse_endpoint("smtps://mail.example.com", EndpointKind::Smtp).unwrap(),
            MailEndpoint {
                host: "mail.example.com".into(),
                port: 465,
                secure: true,
                starttls: false,
            }
        );
        assert!(parse_endpoint("http://mail.example.com", EndpointKind::Smtp).is_err());
    }

    #[tokio::test]
    async fn provider_detection_covers_known_mx_ispdb_and_unsupported() {
        let empty = MockLookup {
            mx_hosts: vec![],
            ispdb_pair: None,
        };
        let (gmail, by) = detect_servers("bot@gmail.com", &empty).await.unwrap();
        assert_eq!(gmail.imap, "imap.gmail.com:993");
        assert_eq!(gmail.smtp, "smtp.gmail.com:465");
        assert!(by.contains("Gmail"));

        let err = detect_servers("bot@outlook.com", &empty).await.unwrap_err();
        assert_eq!(err.code(), "unsupported_email_provider");
        assert!(err.message().contains("OAuth"));

        let gw = MockLookup {
            mx_hosts: vec!["aspmx.l.google.com".into()],
            ispdb_pair: None,
        };
        let (ws, by_ws) = detect_servers("bot@acme.io", &gw).await.unwrap();
        assert_eq!(ws.imap, "imap.gmail.com:993");
        assert!(by_ws.contains("acme.io"));

        let ispdb = MockLookup {
            mx_hosts: vec!["mx.custom.test".into()],
            ispdb_pair: Some(ServerPair {
                imap: "imap.custom.test:993".into(),
                smtp: "smtp.custom.test:587".into(),
            }),
        };
        let (custom, by_ispdb) = detect_servers("bot@custom.test", &ispdb).await.unwrap();
        assert_eq!(custom.smtp, "smtp.custom.test:587");
        assert!(by_ispdb.contains("Thunderbird"));
    }

    #[test]
    fn parse_ispdb_extracts_tls_entries() {
        let xml = r#"
        <clientConfig version="1.1">
          <emailProvider id="example.org">
            <incomingServer type="imap">
              <hostname>imap.example.org</hostname>
              <port>993</port>
              <socketType>SSL</socketType>
            </incomingServer>
            <outgoingServer type="smtp">
              <hostname>smtp.example.org</hostname>
              <port>587</port>
              <socketType>STARTTLS</socketType>
            </outgoingServer>
          </emailProvider>
        </clientConfig>"#;
        let pair = parse_ispdb(xml).unwrap();
        assert_eq!(pair.imap, "imap.example.org:993");
        assert_eq!(pair.smtp, "smtp.example.org:587");
    }
}
