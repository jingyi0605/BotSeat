//! Corporate intranet / air-gapped package mirror and custom CA certificate bootstrap.
//!
//! Runs synchronously inside `botseat-box-init` as root before `botseat-installs replay`
//! and `botseat-computer` start:
//! 1. Custom CA certificates placed in persistent `/usr/local/share/ca-certificates/*.crt` are
//!    registered via `update-ca-certificates` on every container boot so APT, curl, git, pip,
//!    uv, Node/npm, and Chromium trust internal HTTPS mirrors after image upgrades.
//! 2. `BOTSEAT_APT_MIRROR` / `BOTSEAT_APT_SECURITY_MIRROR` rewrite default Debian URIs in
//!    `debian.sources` / `sources.list` while preserving the new image's Debian suite/codename.
//!    `BOTSEAT_APT_DISABLE_DEFAULT_SOURCES=1` disables default public Debian sources completely
//!    for strict air-gapped setups that supply internal repos via persistent override sources.
//! 3. Persistent enterprise files under `/usr/local/var/lib/botseat/apt/override-sources/` are
//!    applied synchronously on every boot before `botseat-computer` starts.
//! 4. `BOTSEAT_PIP_INDEX_URL` / `BOTSEAT_PIP_EXTRA_INDEX_URL` / `BOTSEAT_PIP_TRUSTED_HOST` (and
//!    custom CA trust) write `/etc/pip.conf` and valid top-level `/etc/uv/uv.toml`.
//! 5. `BOTSEAT_NPM_REGISTRY` (and custom CA trust) write `/etc/npmrc`.
//! 6. Proxy env vars (`HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY`/`ALL_PROXY`) are mirrored between
//!    uppercase and lowercase so Debian `apt-get` (which only reads lowercase) honors them.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::installs::apt::{CommandRunner, PROXY_ENV_PAIRS, mirror_proxy_env_cases};

const DEFAULT_CA_BUNDLE: &str = "/etc/ssl/certs/ca-certificates.crt";

#[derive(Debug, Clone, Default)]
pub struct IntranetMirrorConfig {
    pub apt_mirror: Option<String>,
    pub apt_security_mirror: Option<String>,
    pub apt_disable_default_sources: bool,
    pub pip_index_url: Option<String>,
    pub pip_extra_index_url: Option<String>,
    pub pip_trusted_host: Option<String>,
    pub npm_registry: Option<String>,
}

impl IntranetMirrorConfig {
    pub fn from_env() -> Self {
        let non_empty = |key: &str| {
            std::env::var(key)
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        };
        let flag = |key: &str| {
            std::env::var(key).ok().is_some_and(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
        };

        Self {
            apt_mirror: non_empty("BOTSEAT_APT_MIRROR"),
            apt_security_mirror: non_empty("BOTSEAT_APT_SECURITY_MIRROR"),
            apt_disable_default_sources: flag("BOTSEAT_APT_DISABLE_DEFAULT_SOURCES"),
            pip_index_url: non_empty("BOTSEAT_PIP_INDEX_URL")
                .or_else(|| non_empty("PIP_INDEX_URL")),
            pip_extra_index_url: non_empty("BOTSEAT_PIP_EXTRA_INDEX_URL")
                .or_else(|| non_empty("PIP_EXTRA_INDEX_URL")),
            pip_trusted_host: non_empty("BOTSEAT_PIP_TRUSTED_HOST")
                .or_else(|| non_empty("PIP_TRUSTED_HOST")),
            npm_registry: non_empty("BOTSEAT_NPM_REGISTRY")
                .or_else(|| non_empty("NPM_CONFIG_REGISTRY")),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct IntranetApplyReport {
    pub custom_ca_certs_installed: usize,
    pub apt_sources_rewritten: bool,
    pub apt_default_sources_disabled: bool,
    pub apt_override_sources_applied: usize,
    pub pip_conf_written: bool,
    pub uv_conf_written: bool,
    pub npmrc_written: bool,
    /// Additional environment variables to pass to child processes (`botseat-computer` and
    /// `botseat-installs`) so Node, Python, uv, npm, and apt respect internal mirrors,
    /// mirrored proxy cases, and custom CAs.
    pub child_env: BTreeMap<String, String>,
}

/// Apply corporate intranet mirror, override-sources, proxy mirroring, and custom CA settings
/// to `sys_root` (typically `/`).
pub fn apply_intranet_package_config(
    sys_root: &Path,
    cfg: &IntranetMirrorConfig,
    runner: &dyn CommandRunner,
) -> Result<IntranetApplyReport, String> {
    let mut report = IntranetApplyReport::default();

    // 0. Mirror uppercase <-> lowercase proxy env vars for child processes so `apt-get` honors
    //    `HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY` configured in Compose.
    for &(upper, lower) in PROXY_ENV_PAIRS {
        if let Ok(v) = std::env::var(upper)
            && !v.trim().is_empty()
        {
            report.child_env.insert(upper.to_owned(), v);
        }
        if let Ok(v) = std::env::var(lower)
            && !v.trim().is_empty()
        {
            report.child_env.insert(lower.to_owned(), v);
        }
    }
    mirror_proxy_env_cases(&mut report.child_env);

    // 1. Trust any persistent corporate CA certificates in `/usr/local/share/ca-certificates/*.crt`.
    let ca_dir = map_path(sys_root, "/usr/local/share/ca-certificates");
    let ca_count = count_crt_files(&ca_dir);
    if ca_count > 0 {
        let res = runner.run(
            "update-ca-certificates",
            &[],
            Some(Duration::from_secs(60)),
            None,
        );
        if res.code == Some(0) {
            report.custom_ca_certs_installed = ca_count;
            report.child_env.insert(
                "NODE_EXTRA_CA_CERTS".to_owned(),
                DEFAULT_CA_BUNDLE.to_owned(),
            );
            report
                .child_env
                .insert("SSL_CERT_FILE".to_owned(), DEFAULT_CA_BUNDLE.to_owned());
            report.child_env.insert(
                "REQUESTS_CA_BUNDLE".to_owned(),
                DEFAULT_CA_BUNDLE.to_owned(),
            );
            report
                .child_env
                .insert("PIP_CERT".to_owned(), DEFAULT_CA_BUNDLE.to_owned());
        } else {
            eprintln!(
                "[botseat-box-init] WARN update-ca-certificates failed (exit {:?}): {}",
                res.code,
                res.output.trim()
            );
        }
    }

    // 2. APT mirror rewrite or default public source disablement.
    let debian_sources = map_path(sys_root, "/etc/apt/sources.list.d/debian.sources");
    let legacy_sources = map_path(sys_root, "/etc/apt/sources.list");

    if cfg.apt_disable_default_sources {
        let mut disabled_any = false;
        for path in [&debian_sources, &legacy_sources] {
            if path.is_file() {
                fs::remove_file(path)
                    .map_err(|e| format!("Failed to disable '{}': {e}", path.display()))?;
                disabled_any = true;
            }
        }
        report.apt_default_sources_disabled = disabled_any;
    } else if cfg.apt_mirror.is_some() || cfg.apt_security_mirror.is_some() {
        let clean_mirror = cfg.apt_mirror.as_deref().map(|s| s.trim_end_matches('/'));
        let clean_security = cfg
            .apt_security_mirror
            .as_deref()
            .map(|s| s.trim_end_matches('/').to_owned())
            .or_else(|| clean_mirror.map(derive_security_mirror));

        let mut rewrote = false;
        for path in [&debian_sources, &legacy_sources] {
            if path.is_file() {
                let raw = fs::read_to_string(path)
                    .map_err(|e| format!("Failed to read '{}': {e}", path.display()))?;
                let updated = rewrite_debian_uris(&raw, clean_mirror, clean_security.as_deref());
                if updated != raw {
                    write_file_0644(path, &updated)?;
                    rewrote = true;
                }
            }
        }
        report.apt_sources_rewritten = rewrote;
    }

    // 2.5 Apply persistent enterprise override-sources synchronously before `botseat-computer`
    //     or background `botseat-installs replay` starts (eliminating startup race windows).
    let override_dir = map_path(sys_root, "/usr/local/var/lib/botseat/apt/override-sources");
    if override_dir.is_dir() {
        report.apt_override_sources_applied = apply_override_tree(&override_dir, sys_root)?;
    }

    let has_ca = report.custom_ca_certs_installed > 0;

    // 3. PyPI / uv mirror & CA configuration.
    if has_ca
        || cfg.pip_index_url.is_some()
        || cfg.pip_extra_index_url.is_some()
        || cfg.pip_trusted_host.is_some()
    {
        let mut lines = vec!["[global]".to_owned()];
        if let Some(index) = &cfg.pip_index_url {
            lines.push(format!("index-url = {index}"));
            report
                .child_env
                .insert("PIP_INDEX_URL".to_owned(), index.clone());
            report
                .child_env
                .insert("UV_DEFAULT_INDEX".to_owned(), index.clone());
        }
        if let Some(extra) = &cfg.pip_extra_index_url {
            lines.push(format!("extra-index-url = {extra}"));
            report
                .child_env
                .insert("PIP_EXTRA_INDEX_URL".to_owned(), extra.clone());
        }
        if let Some(host) = &cfg.pip_trusted_host {
            lines.push(format!("trusted-host = {host}"));
            report
                .child_env
                .insert("PIP_TRUSTED_HOST".to_owned(), host.clone());
        }
        if has_ca {
            lines.push(format!("cert = {DEFAULT_CA_BUNDLE}"));
        }

        let pip_conf = map_path(sys_root, "/etc/pip.conf");
        write_file_0644(&pip_conf, &format!("{}\n", lines.join("\n")))?;
        report.pip_conf_written = true;

        // Build valid TOML for `/etc/uv/uv.toml`: all top-level keys (`native-tls`,
        // `allow-insecure-host`) MUST appear BEFORE any `[[index]]` array-of-tables headers.
        let mut uv_top = String::new();
        if has_ca {
            uv_top.push_str("native-tls = true\n");
        }
        if let Some(hosts) = &cfg.pip_trusted_host {
            let quoted: Vec<String> = hosts
                .split_whitespace()
                .filter(|h| !h.is_empty())
                .map(|h| format!("\"{}\"", escape_toml(h)))
                .collect();
            if !quoted.is_empty() {
                uv_top.push_str(&format!("allow-insecure-host = [{}]\n", quoted.join(", ")));
            }
        }
        let mut uv_tables = String::new();
        if let Some(index) = &cfg.pip_index_url {
            uv_tables.push_str(&format!(
                "[[index]]\nurl = \"{}\"\ndefault = true\n",
                escape_toml(index)
            ));
        }
        if let Some(extra) = &cfg.pip_extra_index_url {
            uv_tables.push_str(&format!("[[index]]\nurl = \"{}\"\n", escape_toml(extra)));
        }
        let uv_body = if !uv_top.is_empty() && !uv_tables.is_empty() {
            format!("{uv_top}\n{uv_tables}")
        } else {
            format!("{uv_top}{uv_tables}")
        };
        if !uv_body.is_empty() {
            let uv_conf = map_path(sys_root, "/etc/uv/uv.toml");
            write_file_0644(&uv_conf, &uv_body)?;
            report.uv_conf_written = true;
        }
    }

    // 4. npm registry & CA configuration.
    if has_ca || cfg.npm_registry.is_some() {
        let mut lines = Vec::new();
        if let Some(registry) = &cfg.npm_registry {
            lines.push(format!("registry={registry}"));
            report
                .child_env
                .insert("NPM_CONFIG_REGISTRY".to_owned(), registry.clone());
        }
        if has_ca {
            lines.push(format!("cafile={DEFAULT_CA_BUNDLE}"));
        }
        let npmrc = map_path(sys_root, "/etc/npmrc");
        write_file_0644(&npmrc, &format!("{}\n", lines.join("\n")))?;
        report.npmrc_written = true;
    }

    Ok(report)
}

fn escape_toml(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn write_file_0644(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create '{}': {e}", parent.display()))?;
    }
    fs::write(path, content).map_err(|e| format!("Failed to write '{}': {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o644));
    }
    Ok(())
}

fn apply_override_tree(override_root: &Path, sys_root: &Path) -> Result<usize, String> {
    fn walk(cur: &Path, base: &Path, sys_root: &Path, count: &mut usize) -> Result<(), String> {
        let Ok(entries) = fs::read_dir(cur) else {
            return Ok(());
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                walk(&p, base, sys_root, count)?;
            } else if p.is_file()
                && let Ok(rel) = p.strip_prefix(base)
            {
                let target = sys_root.join(rel);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("Failed to create '{}': {e}", parent.display()))?;
                }
                fs::copy(&p, &target)
                    .map_err(|e| format!("Failed to apply override '{}': {e}", target.display()))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&target, fs::Permissions::from_mode(0o644));
                }
                *count += 1;
            }
        }
        Ok(())
    }

    let mut count = 0;
    walk(override_root, override_root, sys_root, &mut count)?;
    Ok(count)
}

fn map_path(sys_root: &Path, abs_path: &str) -> PathBuf {
    let stripped = abs_path.trim_start_matches('/');
    if sys_root == Path::new("/") {
        PathBuf::from(format!("/{stripped}"))
    } else {
        sys_root.join(stripped)
    }
}

fn count_crt_files(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| {
            let p = e.path();
            p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("crt")
        })
        .count()
}

fn derive_security_mirror(apt_mirror: &str) -> String {
    if apt_mirror.ends_with("/debian") {
        format!("{apt_mirror}-security")
    } else {
        format!("{apt_mirror}/debian-security")
    }
}

/// Rewrite official `deb.debian.org` / `security.debian.org` URIs to corporate mirror URLs
/// while keeping the image's own suites (`bookworm`, `bookworm-updates`, `trixie`, etc.) intact.
pub fn rewrite_debian_uris(
    content: &str,
    debian_mirror: Option<&str>,
    security_mirror: Option<&str>,
) -> String {
    // Replace `-security` first so `/debian` replacement does not match its prefix.
    let mut out = content.to_owned();
    if let Some(sec) = security_mirror {
        out = out
            .replace("https://deb.debian.org/debian-security", sec)
            .replace("http://deb.debian.org/debian-security", sec)
            .replace("https://security.debian.org/debian-security", sec)
            .replace("http://security.debian.org/debian-security", sec);
    }
    if let Some(deb) = debian_mirror {
        out = out
            .replace("https://deb.debian.org/debian", deb)
            .replace("http://deb.debian.org/debian", deb);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::installs::apt::CommandResult;

    struct OkRunner;
    impl CommandRunner for OkRunner {
        fn run(
            &self,
            _command: &str,
            _args: &[String],
            _timeout: Option<Duration>,
            _env_override: Option<&BTreeMap<String, String>>,
        ) -> CommandResult {
            CommandResult {
                code: Some(0),
                output: String::new(),
            }
        }
    }

    #[test]
    fn rewrites_debian_sources_and_writes_valid_pip_uv_npm_and_ca_configs() {
        let tmp = tempfile::tempdir().unwrap();
        let sys = tmp.path();

        fs::create_dir_all(sys.join("etc/apt/sources.list.d")).unwrap();
        fs::create_dir_all(sys.join("usr/local/share/ca-certificates")).unwrap();
        fs::write(
            sys.join("usr/local/share/ca-certificates/corp-root.crt"),
            "-----BEGIN CERTIFICATE-----\nFAKE\n-----END CERTIFICATE-----\n",
        )
        .unwrap();
        fs::write(
            sys.join("etc/apt/sources.list.d/debian.sources"),
            "\
Types: deb
URIs: http://deb.debian.org/debian
Suites: bookworm bookworm-updates
Components: main

Types: deb
URIs: http://deb.debian.org/debian-security
Suites: bookworm-security
Components: main
",
        )
        .unwrap();

        let cfg = IntranetMirrorConfig {
            apt_mirror: Some("https://mirror.corp.local/debian".to_owned()),
            apt_security_mirror: None,
            apt_disable_default_sources: false,
            pip_index_url: Some("https://pypi.corp.local/simple".to_owned()),
            pip_extra_index_url: Some("https://pypi-extra.corp.local/simple".to_owned()),
            pip_trusted_host: Some("pypi.corp.local".to_owned()),
            npm_registry: Some("https://npm.corp.local/".to_owned()),
        };

        let report = apply_intranet_package_config(sys, &cfg, &OkRunner).unwrap();
        assert_eq!(report.custom_ca_certs_installed, 1);
        assert!(report.apt_sources_rewritten);
        assert!(report.pip_conf_written);
        assert!(report.uv_conf_written);
        assert!(report.npmrc_written);
        assert_eq!(
            report
                .child_env
                .get("NODE_EXTRA_CA_CERTS")
                .map(String::as_str),
            Some(DEFAULT_CA_BUNDLE)
        );

        let sources =
            fs::read_to_string(sys.join("etc/apt/sources.list.d/debian.sources")).unwrap();
        assert!(sources.contains("URIs: https://mirror.corp.local/debian\n"));
        assert!(sources.contains("URIs: https://mirror.corp.local/debian-security\n"));
        assert!(!sources.contains("deb.debian.org"));

        let pip_conf = fs::read_to_string(sys.join("etc/pip.conf")).unwrap();
        assert!(pip_conf.contains("index-url = https://pypi.corp.local/simple"));
        assert!(pip_conf.contains("extra-index-url = https://pypi-extra.corp.local/simple"));
        assert!(pip_conf.contains("trusted-host = pypi.corp.local"));
        assert!(pip_conf.contains("cert = /etc/ssl/certs/ca-certificates.crt"));

        let uv_conf = fs::read_to_string(sys.join("etc/uv/uv.toml")).unwrap();
        // Verify top-level keys strictly precede `[[index]]` so TOML is valid for `uv`.
        let native_tls_pos = uv_conf.find("native-tls = true").unwrap();
        let insecure_pos = uv_conf
            .find("allow-insecure-host = [\"pypi.corp.local\"]")
            .unwrap();
        let index_pos = uv_conf.find("[[index]]").unwrap();
        assert!(native_tls_pos < index_pos);
        assert!(insecure_pos < index_pos);
        assert!(uv_conf.contains("url = \"https://pypi.corp.local/simple\""));
        assert!(uv_conf.contains("url = \"https://pypi-extra.corp.local/simple\""));

        let npmrc = fs::read_to_string(sys.join("etc/npmrc")).unwrap();
        assert!(npmrc.contains("registry=https://npm.corp.local/"));
        assert!(npmrc.contains("cafile=/etc/ssl/certs/ca-certificates.crt"));
    }

    #[test]
    fn disables_default_sources_and_applies_override_sources_synchronously() {
        let tmp = tempfile::tempdir().unwrap();
        let sys = tmp.path();
        fs::create_dir_all(sys.join("etc/apt/sources.list.d")).unwrap();
        fs::write(
            sys.join("etc/apt/sources.list.d/debian.sources"),
            "Types: deb\nURIs: http://deb.debian.org/debian\n",
        )
        .unwrap();
        fs::create_dir_all(
            sys.join("usr/local/var/lib/botseat/apt/override-sources/etc/apt/sources.list.d"),
        )
        .unwrap();
        fs::write(
            sys.join("usr/local/var/lib/botseat/apt/override-sources/etc/apt/sources.list.d/corp.sources"),
            "Types: deb\nURIs: https://nexus.corp.local/debian\nSuites: bookworm\nComponents: main\n",
        )
        .unwrap();

        let cfg = IntranetMirrorConfig {
            apt_disable_default_sources: true,
            ..Default::default()
        };
        let report = apply_intranet_package_config(sys, &cfg, &OkRunner).unwrap();
        assert!(report.apt_default_sources_disabled);
        assert_eq!(report.apt_override_sources_applied, 1);
        assert!(!sys.join("etc/apt/sources.list.d/debian.sources").exists());
        assert!(sys.join("etc/apt/sources.list.d/corp.sources").is_file());
    }

    #[test]
    fn handles_security_mirror_alone_and_ca_without_mirrors() {
        let tmp = tempfile::tempdir().unwrap();
        let sys = tmp.path();
        fs::create_dir_all(sys.join("etc/apt/sources.list.d")).unwrap();
        fs::create_dir_all(sys.join("usr/local/share/ca-certificates")).unwrap();
        fs::write(
            sys.join("usr/local/share/ca-certificates/ca.crt"),
            "-----BEGIN CERTIFICATE-----\nFAKE\n-----END CERTIFICATE-----\n",
        )
        .unwrap();
        fs::write(
            sys.join("etc/apt/sources.list.d/debian.sources"),
            "URIs: http://deb.debian.org/debian\nURIs: http://deb.debian.org/debian-security\n",
        )
        .unwrap();

        let cfg = IntranetMirrorConfig {
            apt_security_mirror: Some("https://sec.corp.local/debian-security".to_owned()),
            ..Default::default()
        };
        let report = apply_intranet_package_config(sys, &cfg, &OkRunner).unwrap();
        assert!(report.apt_sources_rewritten);
        assert!(report.pip_conf_written);
        assert!(report.uv_conf_written);
        assert!(report.npmrc_written);

        let sources =
            fs::read_to_string(sys.join("etc/apt/sources.list.d/debian.sources")).unwrap();
        assert!(sources.contains("URIs: http://deb.debian.org/debian\n"));
        assert!(sources.contains("URIs: https://sec.corp.local/debian-security\n"));
        assert_eq!(
            fs::read_to_string(sys.join("etc/uv/uv.toml")).unwrap(),
            "native-tls = true\n"
        );
    }
}
