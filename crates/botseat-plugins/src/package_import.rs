//! Multi-format plugin package importer (`botseat`, `cursor-plugin`, `agent-plugin`),
//! `SKILL.md` frontmatter resolution, ZIP extra-file extraction, and structured upgrade
//! diffing (`package_changes`) (`Spec 010.6`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read};

use botseat_core::CoreError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use zip::ZipArchive;

use crate::manifest::{
    ComponentKind, ConnectorAuth, ConnectorOAuthDef, ConnectorSetupDef, ConnectorTransport,
    MAX_PACKAGE_BYTES, MAX_PACKAGE_FILES, MAX_SKILL_BYTES, OAuthRegistrationKind,
    PluginConnectorDef, PluginFieldDef, PluginLocalizedText, PluginManifest, PluginSkillDef,
    apply_locale_overlay, export_sanitized_zip, safe_package_path, sha256_hex_bytes,
    validate_manifest, validate_package_files,
};
use crate::redactor::looks_like_secret_key;

/// Detected source format of an imported plugin package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ImportedPackageFormat {
    Botseat,
    CursorPlugin,
    AgentPlugin,
}

/// Complete normalized import outcome ready for persistence in `plugin_drafts` / `plugin_installations`.
#[derive(Debug, Clone)]
pub struct ImportedPluginPackage {
    pub manifest: PluginManifest,
    /// Non-manifest supporting package files (`connector/*`, `skills/*`, `locales/*`, icons, etc.).
    pub files: BTreeMap<String, Vec<u8>>,
    /// Deterministic, credential-free ZIP archive containing normalized `plugin.json` + all `files`.
    pub archive_bytes: Vec<u8>,
    pub package_sha256: String,
    pub format: ImportedPackageFormat,
    pub warnings: Vec<String>,
}

/// Import a plugin package from raw ZIP bytes (supporting native `plugin.json`,
/// `.cursor-plugin/plugin.json`, and generic `agent-plugin` formats).
pub fn import_plugin_zip(
    zip_bytes: &[u8],
    existing_global_envs: &BTreeSet<String>,
) -> Result<ImportedPluginPackage, CoreError> {
    let files = unpack_zip_to_safe_files(zip_bytes)?;
    import_plugin_files(files, existing_global_envs)
}

/// Extract all non-manifest package files from a persisted `package_archive` ZIP.
pub fn extract_extra_files_from_zip(
    zip_bytes: &[u8],
) -> Result<BTreeMap<String, Vec<u8>>, CoreError> {
    let mut files = unpack_zip_to_safe_files(zip_bytes)?;
    files.remove("plugin.json");
    // Strip a single common wrapper directory (common in GitHub / Finder ZIPs) when no root manifest exists.
    if !files.contains_key("plugin.json") && !files.contains_key(".cursor-plugin/plugin.json") {
        let mut common_prefix: Option<String> = None;
        let mut all_under_prefix = !files.is_empty();
        for key in files.keys() {
            let Some((first, rest)) = key.split_once('/') else {
                all_under_prefix = false;
                break;
            };
            if rest.is_empty() {
                all_under_prefix = false;
                break;
            }
            match &common_prefix {
                None => common_prefix = Some(first.to_owned()),
                Some(existing) if existing != first => {
                    all_under_prefix = false;
                    break;
                }
                _ => {}
            }
        }
        if all_under_prefix && let Some(prefix) = common_prefix {
            let needle = format!("{prefix}/");
            let has_inner_manifest = files.contains_key(&format!("{needle}plugin.json"))
                || files.contains_key(&format!("{needle}.cursor-plugin/plugin.json"));
            if has_inner_manifest {
                files = files
                    .into_iter()
                    .filter_map(|(k, v)| k.strip_prefix(&needle).map(|rest| (rest.to_owned(), v)))
                    .collect();
            }
        }
    }

    Ok(files)
}

/// Read safe file entries out of a ZIP archive, rejecting symlinks, special files, path traversal,
/// private files, and size/count limits.
pub fn unpack_zip_to_safe_files(zip_bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, CoreError> {
    if zip_bytes.len() > MAX_PACKAGE_BYTES {
        return Err(CoreError::validation(
            "plugin_package_too_large",
            format!("ZIP archive exceeds maximum size of {MAX_PACKAGE_BYTES} bytes"),
        ));
    }

    let cursor = Cursor::new(zip_bytes);
    let mut archive = ZipArchive::new(cursor).map_err(|e| {
        CoreError::validation("invalid_archive", format!("Invalid ZIP archive: {e}"))
    })?;
    if archive.len() > MAX_PACKAGE_FILES {
        return Err(CoreError::validation(
            "plugin_package_too_large",
            format!("ZIP archive contains more than {MAX_PACKAGE_FILES} entries"),
        ));
    }

    let mut files = BTreeMap::new();
    let mut total_uncompressed = 0usize;
    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).map_err(|e| {
            CoreError::validation("invalid_archive", format!("Failed reading ZIP entry: {e}"))
        })?;
        let raw_name = entry
            .name()
            .map_err(|e| {
                CoreError::validation(
                    "unsafe_package_path",
                    format!("Invalid ZIP entry name: {e}"),
                )
            })?
            .into_owned();
        if entry.is_symlink() {
            return Err(CoreError::validation(
                "unsafe_archive_link",
                format!("ZIP symlink entry is forbidden: '{raw_name}'"),
            ));
        }
        if let Some(mode) = entry.unix_mode() {
            let file_type = mode & 0o170000;
            if file_type == 0o120000 {
                return Err(CoreError::validation(
                    "unsafe_archive_link",
                    format!("ZIP symlink entry is forbidden: '{raw_name}'"),
                ));
            }
            if file_type != 0 && file_type != 0o100000 && file_type != 0o040000 {
                return Err(CoreError::validation(
                    "unsafe_archive_link",
                    format!("ZIP special file entry is forbidden: '{raw_name}'"),
                ));
            }
        }
        if entry.is_dir() {
            let trimmed = raw_name.trim_end_matches('/');
            if !trimmed.is_empty() {
                safe_package_path(trimmed)?;
            }
            continue;
        }
        let safe_name = safe_package_path(&raw_name)?;
        let mut buf = Vec::new();
        let remaining = MAX_PACKAGE_BYTES.saturating_sub(total_uncompressed);
        (&mut entry)
            .take((remaining as u64) + 1)
            .read_to_end(&mut buf)
            .map_err(|e| {
                CoreError::validation(
                    "invalid_archive",
                    format!("Failed reading ZIP entry '{safe_name}': {e}"),
                )
            })?;
        total_uncompressed = total_uncompressed.saturating_add(buf.len());
        if total_uncompressed > MAX_PACKAGE_BYTES {
            return Err(CoreError::validation(
                "plugin_package_too_large",
                format!("ZIP archive uncompressed size exceeds {MAX_PACKAGE_BYTES} bytes"),
            ));
        }
        if files.insert(safe_name.clone(), buf).is_some() {
            return Err(CoreError::validation(
                "unsafe_package_path",
                format!("Duplicate file entry in ZIP archive: '{safe_name}'"),
            ));
        }
    }
    // Strip a single common wrapper directory (common in GitHub / Finder ZIPs) when no root manifest exists.
    if !files.contains_key("plugin.json") && !files.contains_key(".cursor-plugin/plugin.json") {
        let mut common_prefix: Option<String> = None;
        let mut all_under_prefix = !files.is_empty();
        for key in files.keys() {
            let Some((first, rest)) = key.split_once('/') else {
                all_under_prefix = false;
                break;
            };
            if rest.is_empty() {
                all_under_prefix = false;
                break;
            }
            match &common_prefix {
                None => common_prefix = Some(first.to_owned()),
                Some(existing) if existing != first => {
                    all_under_prefix = false;
                    break;
                }
                _ => {}
            }
        }
        if all_under_prefix && let Some(prefix) = common_prefix {
            let needle = format!("{prefix}/");
            let has_inner_manifest = files.contains_key(&format!("{needle}plugin.json"))
                || files.contains_key(&format!("{needle}.cursor-plugin/plugin.json"));
            if has_inner_manifest {
                files = files
                    .into_iter()
                    .filter_map(|(k, v)| k.strip_prefix(&needle).map(|rest| (rest.to_owned(), v)))
                    .collect();
            }
        }
    }

    Ok(files)
}

/// Import a plugin package from a raw relative-path file map.
pub fn import_plugin_files(
    raw_files: BTreeMap<String, Vec<u8>>,
    existing_global_envs: &BTreeSet<String>,
) -> Result<ImportedPluginPackage, CoreError> {
    if raw_files.len() > MAX_PACKAGE_FILES {
        return Err(CoreError::validation(
            "plugin_package_too_large",
            format!("Package contains more than {MAX_PACKAGE_FILES} files"),
        ));
    }

    let mut total_bytes = 0usize;
    let mut files = BTreeMap::new();
    for (raw_path, bytes) in raw_files {
        let safe = safe_package_path(&raw_path)?;
        total_bytes = total_bytes.saturating_add(bytes.len());
        if total_bytes > MAX_PACKAGE_BYTES {
            return Err(CoreError::validation(
                "plugin_package_too_large",
                format!("Package exceeds maximum uncompressed size of {MAX_PACKAGE_BYTES} bytes"),
            ));
        }
        if files.insert(safe.clone(), bytes).is_some() {
            return Err(CoreError::validation(
                "unsafe_package_path",
                format!("Duplicate normalized path in package: '{safe}'"),
            ));
        }
    }

    let manifest_path = if files.contains_key("plugin.json") {
        "plugin.json"
    } else if files.contains_key(".cursor-plugin/plugin.json") {
        ".cursor-plugin/plugin.json"
    } else {
        return Err(CoreError::validation(
            "invalid_manifest",
            "Plugin package requires plugin.json or .cursor-plugin/plugin.json",
        ));
    };

    let manifest_val: Value =
        serde_json::from_slice(files.get(manifest_path).unwrap()).map_err(|e| {
            CoreError::validation(
                "invalid_manifest",
                format!("Failed parsing {manifest_path}: {e}"),
            )
        })?;
    let manifest_obj = manifest_val.as_object().ok_or_else(|| {
        CoreError::validation(
            "invalid_manifest",
            format!("{manifest_path} must be a JSON object"),
        )
    })?;

    // Native BotSeat manifest detection: root `plugin.json` carrying `schemaVersion: 1` or `key`.
    let is_native_botseat = manifest_path == "plugin.json"
        && (manifest_obj.get("schemaVersion").and_then(Value::as_u64) == Some(1)
            || (manifest_obj.get("key").is_some() && manifest_obj.get("components").is_some()));

    if is_native_botseat {
        let validated = validate_package_files(files.clone(), existing_global_envs)?;
        let mut manifest = validated.manifest;
        let mut extra_files = validated.files;
        extra_files.remove("plugin.json");

        // Hydrate any skill declaring `path` without inline `content`
        for skill in &mut manifest.skills {
            if skill.content.as_deref().is_none_or(|c| c.trim().is_empty())
                && let Some(resolved) = resolve_skill_content_from_files(skill, &extra_files)
            {
                skill.content = Some(resolved);
            }
        }

        let archive_bytes = export_sanitized_zip(&manifest, &extra_files)?;
        return Ok(ImportedPluginPackage {
            manifest,
            files: extra_files,
            archive_bytes,
            package_sha256: validated.package_sha256,
            format: ImportedPackageFormat::Botseat,
            warnings: Vec::new(),
        });
    }

    // Foreign format import (`.cursor-plugin/plugin.json` or generic `agent-plugin`)
    let format = if manifest_path.starts_with(".cursor-plugin/") {
        ImportedPackageFormat::CursorPlugin
    } else {
        ImportedPackageFormat::AgentPlugin
    };
    convert_foreign_plugin_package(
        manifest_path,
        manifest_obj,
        files,
        format,
        existing_global_envs,
    )
}

fn convert_foreign_plugin_package(
    manifest_path: &str,
    manifest_obj: &Map<String, Value>,
    mut files: BTreeMap<String, Vec<u8>>,
    format: ImportedPackageFormat,
    existing_global_envs: &BTreeSet<String>,
) -> Result<ImportedPluginPackage, CoreError> {
    let mut warnings = Vec::new();

    let raw_name = manifest_obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CoreError::validation(
                "invalid_manifest",
                format!("{manifest_path} is missing a non-empty 'name'"),
            )
        })?;
    let plugin_key = sanitize_plugin_key(raw_name);
    let display_name = manifest_obj
        .get("displayName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(raw_name)
        .to_owned();
    let version = manifest_obj
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| semver::Version::parse(s).is_ok())
        .unwrap_or("1.0.0")
        .to_owned();
    let description = manifest_obj
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(raw_name)
        .to_owned();
    let author = manifest_obj
        .get("author")
        .and_then(|a| a.as_str().or_else(|| a.get("name").and_then(Value::as_str)))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    // 1. Variables -> setup_fields
    let mut setup_fields = Vec::new();
    if let Some(vars) = manifest_obj.get("variables").and_then(Value::as_object) {
        let required_keys: BTreeSet<String> = vars
            .get("required")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(props) = vars.get("properties").and_then(Value::as_object) {
            for (k, raw_prop) in props {
                let prop = raw_prop.as_object();
                let is_secret = prop
                    .and_then(|p| p.get("secret").or_else(|| p.get("writeOnly")))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || looks_like_secret_key(k);
                setup_fields.push(PluginFieldDef {
                    name: k.clone(),
                    label: prop
                        .and_then(|p| p.get("title"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .or_else(|| Some(k.clone())),
                    required: required_keys.contains(k),
                    secret: is_secret,
                    default: if is_secret {
                        None
                    } else {
                        prop.and_then(|p| p.get("default")).cloned()
                    },
                    environment: None,
                    format: None,
                    description: prop
                        .and_then(|p| p.get("description"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    placeholder: None,
                    header_name: None,
                    value_template: None,
                    i18n: BTreeMap::new(),
                });
            }
        }
    }

    // 2. MCP servers (`mcpServers` inline / referenced file, or fallback `mcp.json` / `.mcp.json`)
    let mut mcp_sources: Vec<Value> = Vec::new();
    match manifest_obj.get("mcpServers") {
        Some(Value::Array(arr)) => mcp_sources.extend(arr.iter().cloned()),
        Some(other) if !other.is_null() => mcp_sources.push(other.clone()),
        _ => {
            if files.contains_key("mcp.json") {
                mcp_sources.push(Value::String("mcp.json".to_owned()));
            } else if files.contains_key(".mcp.json") {
                mcp_sources.push(Value::String(".mcp.json".to_owned()));
            }
        }
    }

    let mut connections = Vec::new();
    for source in mcp_sources {
        let obj = match source {
            Value::String(ref rel) => {
                let resolved = resolve_manifest_rel_path(rel, manifest_path, &files)?;
                let raw_bytes = files.get(&resolved).ok_or_else(|| {
                    CoreError::validation(
                        "invalid_manifest",
                        format!("Referenced MCP config file '{rel}' is missing from package"),
                    )
                })?;
                serde_json::from_slice::<Value>(raw_bytes).map_err(|e| {
                    CoreError::validation(
                        "invalid_manifest",
                        format!("Invalid MCP JSON in '{resolved}': {e}"),
                    )
                })?
            }
            other => other,
        };
        let servers_map = obj
            .get("mcpServers")
            .and_then(Value::as_object)
            .or_else(|| obj.as_object())
            .cloned()
            .unwrap_or_default();

        for (srv_key, srv_val) in servers_map {
            let Some(srv) = srv_val.as_object() else {
                continue;
            };
            let url = srv
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let cmd = srv
                .get("command")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if url.is_some() && cmd.is_some() {
                return Err(CoreError::validation(
                    "invalid_manifest",
                    format!("MCP server '{srv_key}' cannot declare both 'url' and 'command'"),
                ));
            }
            if url.is_none() && cmd.is_none() {
                return Err(CoreError::validation(
                    "invalid_manifest",
                    format!("MCP server '{srv_key}' must declare either 'url' or 'command'"),
                ));
            }

            let has_fixed_oauth_client = srv
                .get("oauth")
                .or_else(|| srv.get("auth"))
                .and_then(Value::as_object)
                .is_some_and(|o| {
                    ["clientId", "client_id", "CLIENT_ID"].iter().any(|k| {
                        o.get(*k)
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.is_empty())
                    })
                });
            let has_oauth = srv
                .get("oauth")
                .is_some_and(|v| !v.is_null() && *v != Value::Bool(false))
                || has_fixed_oauth_client
                || srv
                    .get("auth")
                    .and_then(|a| a.get("type"))
                    .and_then(Value::as_str)
                    == Some("oauth");
            let has_headers = srv
                .get("headers")
                .and_then(Value::as_object)
                .is_some_and(|h| !h.is_empty());

            if has_fixed_oauth_client {
                warnings.push(format!(
                    "MCP server '{srv_key}': upstream OAuth client identity was not adopted; configure your own OAuth client in BotSeat."
                ));
            }
            if url.is_some() && !has_oauth && !has_headers {
                warnings.push(format!(
                    "MCP server '{srv_key}': no authentication metadata declared; configure token or OAuth if the upstream server requires sign-in."
                ));
            }

            let args: Vec<String> = srv
                .get("args")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let env: BTreeMap<String, String> = srv
                .get("env")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                        .collect()
                })
                .unwrap_or_default();
            let cwd = srv
                .get("cwd")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);

            let setup = if has_fixed_oauth_client {
                Some(ConnectorSetupDef {
                    fields: vec![
                        PluginFieldDef {
                            name: "clientId".to_owned(),
                            label: Some("OAuth Client ID".to_owned()),
                            required: true,
                            secret: false,
                            default: None,
                            environment: None,
                            format: None,
                            description: None,
                            placeholder: None,
                            header_name: None,
                            value_template: None,
                            i18n: BTreeMap::new(),
                        },
                        PluginFieldDef {
                            name: "clientSecret".to_owned(),
                            label: Some("OAuth Client Secret".to_owned()),
                            required: true,
                            secret: true,
                            default: None,
                            environment: None,
                            format: None,
                            description: None,
                            placeholder: None,
                            header_name: None,
                            value_template: None,
                            i18n: BTreeMap::new(),
                        },
                    ],
                    instructions: Some(
                        "Configure your own OAuth client credentials before connecting.".to_owned(),
                    ),
                    instructions_i18n: BTreeMap::new(),
                })
            } else {
                None
            };

            let oauth_def = if has_oauth {
                if has_fixed_oauth_client {
                    Some(ConnectorOAuthDef {
                        registration: Some(OAuthRegistrationKind::Manual),
                        ..Default::default()
                    })
                } else if url.is_some() {
                    Some(ConnectorOAuthDef::dynamic_public())
                } else {
                    None
                }
            } else {
                None
            };

            connections.push(PluginConnectorDef {
                id: sanitize_plugin_key(&srv_key),
                transport: if url.is_some() {
                    ConnectorTransport::Http
                } else {
                    ConnectorTransport::Stdio
                },
                auth: if has_oauth {
                    ConnectorAuth::Oauth
                } else if has_headers && url.is_some() {
                    ConnectorAuth::Token
                } else {
                    ConnectorAuth::None
                },
                oauth: oauth_def,
                endpoint: url,
                headers: Default::default(),
                command: cmd,
                args,
                cwd,
                env,
                persistent_state: false,
                setup,
                tools: Vec::new(),
                events: None,
                drafts: None,
                notifications: None,
                messaging: None,
                device_link: None,
                work_tracking: None,
                storage: None,
            });
        }
    }

    // 3. Skills (`skills/**/SKILL.md` under declared skill root(s) or default `skills`)
    let skill_roots: Vec<String> = match manifest_obj.get("skills") {
        Some(Value::String(s)) => vec![
            s.trim()
                .trim_start_matches("./")
                .trim_end_matches('/')
                .to_owned(),
        ],
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| {
                v.as_str().map(|s| {
                    s.trim()
                        .trim_start_matches("./")
                        .trim_end_matches('/')
                        .to_owned()
                })
            })
            .collect(),
        _ => vec!["skills".to_owned()],
    };

    let mut skills = Vec::new();
    for (path, bytes) in &files {
        if !path.ends_with("/SKILL.md") && path != "SKILL.md" {
            continue;
        }
        let matches_root = skill_roots
            .iter()
            .any(|root| root.is_empty() || path == root || path.starts_with(&format!("{root}/")));
        if !matches_root {
            continue;
        }
        if bytes.len() > MAX_SKILL_BYTES {
            return Err(CoreError::validation(
                "invalid_manifest",
                format!("Skill file '{path}' exceeds {MAX_SKILL_BYTES} bytes"),
            ));
        }
        let text = String::from_utf8_lossy(bytes);
        let fallback_slug = path
            .strip_suffix("/SKILL.md")
            .and_then(|dir| dir.rsplit('/').next())
            .unwrap_or("skill");
        let parsed = parse_skill_markdown(&text, fallback_slug);
        skills.push(PluginSkillDef {
            slug: sanitize_plugin_key(&parsed.name),
            name: parsed.name,
            description: parsed.description,
            path: Some(path.clone()),
            content: Some(parsed.body),
            agents: Vec::new(),
        });
    }

    // 4. Warn clearly about non-MCP workflow components (rules/commands/agents/hooks) preserved in package
    if files
        .keys()
        .any(|p| p == "hooks.json" || p == "hooks/hooks.json" || p.starts_with("hooks/"))
    {
        warnings.push(
            "Package contains lifecycle hooks files; host-level shell hooks are not auto-executed for safety."
                .to_owned(),
        );
    }
    for (dir, label) in [
        ("rules/", "rules"),
        ("commands/", "commands"),
        ("agents/", "agents"),
    ] {
        if files.keys().any(|p| p.starts_with(dir)) {
            warnings.push(format!(
                "Package contains '{label}' workflow files; files are preserved in the package archive."
            ));
        }
    }

    let mut components = Vec::new();
    if !connections.is_empty() {
        components.push(ComponentKind::Mcp);
    }
    if !skills.is_empty() {
        components.push(ComponentKind::Skills);
    }
    if components.is_empty() {
        return Err(CoreError::validation(
            "invalid_manifest",
            format!("{manifest_path} did not yield any supported MCP connectors or skills"),
        ));
    }

    let mut manifest = PluginManifest {
        schema_version: 1,
        key: plugin_key,
        version,
        name: PluginLocalizedText {
            en: display_name,
            zh_cn: None,
        },
        description: PluginLocalizedText {
            en: description,
            zh_cn: None,
        },
        components,
        icon_data_url: None,
        personal_mode_only: false,
        author,
        connections,
        skills,
        setup_fields,
        upstream: None,
        runtime_assets: Vec::new(),
    };

    // Merge optional `locales/<locale>.json` overlays if present
    for (path, bytes) in &files {
        if let Some(locale) = path
            .strip_prefix("locales/")
            .and_then(|rest| rest.strip_suffix(".json"))
            && !locale.is_empty()
            && !locale.contains('/')
            && let Ok(text) = std::str::from_utf8(bytes)
        {
            apply_locale_overlay(&mut manifest, locale, text)?;
        }
    }

    validate_manifest(&manifest, existing_global_envs)?;

    files.remove("plugin.json");
    let archive_bytes = export_sanitized_zip(&manifest, &files)?;
    let package_sha256 = sha256_hex_bytes(&archive_bytes);

    Ok(ImportedPluginPackage {
        manifest,
        files,
        archive_bytes,
        package_sha256,
        format,
        warnings,
    })
}

/// Resolve a skill's markdown content from either inline `skill.content` or package `files`
/// via `skill.path` (supporting both directory paths like `skills/foo` -> `skills/foo/SKILL.md`
/// and direct markdown file paths like `skills/foo/SKILL.md`).
pub fn resolve_skill_content_from_files(
    skill: &PluginSkillDef,
    files: &BTreeMap<String, Vec<u8>>,
) -> Option<String> {
    if let Some(content) = skill.content.as_deref()
        && !content.trim().is_empty()
    {
        return Some(content.to_owned());
    }
    let raw_path = skill.path.as_deref()?.trim().trim_end_matches('/');
    if raw_path.is_empty() {
        return None;
    }
    let direct = files.get(raw_path);
    let nested_key = format!("{raw_path}/SKILL.md");
    let nested = files.get(&nested_key);
    let bytes = direct.or(nested)?;
    let text = String::from_utf8_lossy(bytes);
    Some(parse_skill_markdown(&text, &skill.slug).body)
}

/// Compute human-readable change lines when upgrading an installed plugin manifest to a new draft/manifest.
pub fn package_changes(previous: &PluginManifest, next: &PluginManifest) -> Vec<String> {
    package_changes_with_files(previous, next, None, None)
}

/// Compute human-readable change lines including supporting file diffs (`Spec 010.6`, Req 3.2).
pub fn package_changes_with_files(
    previous: &PluginManifest,
    next: &PluginManifest,
    prev_files: Option<&BTreeMap<String, Vec<u8>>>,
    next_files: Option<&BTreeMap<String, Vec<u8>>>,
) -> Vec<String> {
    let mut changes = Vec::new();
    if previous.version != next.version {
        changes.push(format!("Version: {} -> {}", previous.version, next.version));
    }

    let mut old_conns: BTreeMap<&str, &PluginConnectorDef> = previous
        .connections
        .iter()
        .map(|c| (c.id.as_str(), c))
        .collect();
    for conn in &next.connections {
        if let Some(before) = old_conns.remove(conn.id.as_str()) {
            if before != conn {
                let requires_reconnect = before.auth != conn.auth
                    || before.transport != conn.transport
                    || before.endpoint != conn.endpoint
                    || before.command != conn.command
                    || before.args != conn.args
                    || before.cwd != conn.cwd
                    || before.env != conn.env
                    || before.persistent_state != conn.persistent_state;
                if requires_reconnect {
                    changes.push(format!(
                        "Change connector: {} (requires reconnect)",
                        conn.id
                    ));
                } else {
                    changes.push(format!("Change connector: {}", conn.id));
                }
            }
        } else {
            changes.push(format!("Add connector: {}", conn.id));
        }
    }
    for removed in old_conns.values() {
        changes.push(format!("Remove connector: {}", removed.id));
    }

    let mut old_skills: BTreeMap<&str, &PluginSkillDef> = previous
        .skills
        .iter()
        .map(|s| (s.slug.as_str(), s))
        .collect();
    for skill in &next.skills {
        if let Some(before) = old_skills.remove(skill.slug.as_str()) {
            if before != skill {
                changes.push(format!("Change skill: {}", skill.name));
            }
        } else {
            changes.push(format!("Add skill: {}", skill.name));
        }
    }
    for removed in old_skills.values() {
        changes.push(format!("Remove skill: {}", removed.name));
    }

    if previous.setup_fields != next.setup_fields {
        changes.push("Change setup fields".to_owned());
    }
    if previous.runtime_assets != next.runtime_assets {
        changes.push("Change runtime assets".to_owned());
    }

    if let (Some(prev_f), Some(next_f)) = (prev_files, next_files) {
        let mut added = 0usize;
        let mut modified = 0usize;
        let mut removed = 0usize;
        for (path, bytes) in next_f {
            match prev_f.get(path) {
                None => added += 1,
                Some(old) if old != bytes => modified += 1,
                _ => {}
            }
        }
        for path in prev_f.keys() {
            if !next_f.contains_key(path) {
                removed += 1;
            }
        }
        if added > 0 || modified > 0 || removed > 0 {
            changes.push(format!(
                "Change supporting package files (+{added} / ~{modified} / -{removed})"
            ));
        }
    }
    changes
}

struct ParsedSkillMd {
    name: String,
    description: Option<String>,
    body: String,
}

fn parse_skill_markdown(raw: &str, fallback_name: &str) -> ParsedSkillMd {
    let trimmed = raw.trim_start_matches('\u{feff}');
    if let Some(rest) = trimmed
        .strip_prefix("---\n")
        .or_else(|| trimmed.strip_prefix("---\r\n"))
        && let Some(end_idx) = rest.find("\n---").or_else(|| rest.find("\r\n---"))
    {
        let fm = &rest[..end_idx];
        let after = &rest[end_idx..];
        let body = after
            .trim_start_matches('\r')
            .trim_start_matches('\n')
            .trim_start_matches("---")
            .trim_start_matches('\r')
            .trim_start_matches('\n')
            .to_owned();
        let mut name = None;
        let mut description = None;
        for line in fm.lines() {
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim();
                let val = v.trim().trim_matches('"').trim_matches('\'').to_owned();
                if val.is_empty() {
                    continue;
                }
                if key == "name" {
                    name = Some(val);
                } else if key == "description" {
                    description = Some(val);
                }
            }
        }
        return ParsedSkillMd {
            name: name.unwrap_or_else(|| fallback_name.to_owned()),
            description,
            body,
        };
    }

    ParsedSkillMd {
        name: fallback_name.to_owned(),
        description: None,
        body: trimmed.to_owned(),
    }
}

fn resolve_manifest_rel_path(
    raw: &str,
    manifest_path: &str,
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<String, CoreError> {
    let trimmed = raw.trim().trim_start_matches("./");
    if !trimmed.starts_with("../")
        && let Ok(root_candidate) = safe_package_path(trimmed)
        && files.contains_key(&root_candidate)
    {
        return Ok(root_candidate);
    }
    if trimmed.starts_with('/') || trimmed.contains('\\') || trimmed.contains(':') {
        return Err(CoreError::validation(
            "unsafe_package_path",
            format!("Unsafe relative MCP path: '{raw}'"),
        ));
    }
    let mut parts: Vec<&str> = manifest_path.split('/').collect();
    parts.pop();
    for seg in trimmed.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(CoreError::validation(
                        "unsafe_package_path",
                        format!("MCP path escapes package root: '{raw}'"),
                    ));
                }
            }
            other => parts.push(other),
        }
    }
    safe_package_path(&parts.join("/"))
}

fn sanitize_plugin_key(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() || c == '.' {
            out.push(c.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches(|c| c == '-' || c == '.').to_owned();
    if trimmed.len() >= 2 {
        trimmed
    } else if trimmed.len() == 1 {
        format!("{trimmed}0")
    } else {
        "imported-plugin".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn imports_cursor_plugin_package_with_mcp_skills_variables_and_warnings() {
        let mut files = BTreeMap::new();
        files.insert(
            ".cursor-plugin/plugin.json".to_owned(),
            json!({
                "name": "acme-tools",
                "displayName": "Acme Tools",
                "version": "1.2.0",
                "description": "Acme workflow plugin",
                "author": { "name": "Acme Corp" },
                "mcpServers": "../mcp.json",
                "variables": {
                    "required": ["API_TOKEN"],
                    "properties": {
                        "API_TOKEN": { "type": "string", "title": "API Token" },
                        "REGION": { "type": "string", "default": "us-east" }
                    }
                }
            })
            .to_string()
            .into_bytes(),
        );
        files.insert(
            "mcp.json".to_owned(),
            json!({
                "mcpServers": {
                    "acme": {
                        "url": "https://mcp.acme.example/v1",
                        "oauth": { "clientId": "upstream-fixed-id" }
                    }
                }
            })
            .to_string()
            .into_bytes(),
        );
        files.insert(
            "skills/acme-ops/SKILL.md".to_owned(),
            b"---\nname: acme-ops\ndescription: Operate Acme workflows\n---\n# Acme Ops\nUse acme tools.\n"
                .to_vec(),
        );
        files.insert("hooks/hooks.json".to_owned(), b"{}".to_vec());

        let imported = import_plugin_files(files, &BTreeSet::new()).unwrap();
        assert_eq!(imported.format, ImportedPackageFormat::CursorPlugin);
        assert_eq!(imported.manifest.key, "acme-tools");
        assert_eq!(imported.manifest.version, "1.2.0");
        assert_eq!(imported.manifest.connections.len(), 1);
        assert_eq!(imported.manifest.connections[0].auth, ConnectorAuth::Oauth);
        assert_eq!(imported.manifest.skills.len(), 1);
        assert_eq!(
            imported.manifest.skills[0].content.as_deref(),
            Some("# Acme Ops\nUse acme tools.\n")
        );
        assert!(
            imported
                .manifest
                .setup_fields
                .iter()
                .any(|f| f.name == "API_TOKEN" && f.secret)
        );
        assert!(imported.warnings.len() >= 2);

        // Resulting archive is a valid BotSeat ZIP retaining extra files
        let extras = extract_extra_files_from_zip(&imported.archive_bytes).unwrap();
        assert!(extras.contains_key("skills/acme-ops/SKILL.md"));
        assert!(extras.contains_key("mcp.json"));
    }

    #[test]
    fn native_package_hydrates_skill_from_path_and_computes_changes() {
        let mut files = BTreeMap::new();
        files.insert(
            "plugin.json".to_owned(),
            json!({
                "schemaVersion": 1,
                "key": "hello-pkg",
                "version": "1.0.0",
                "name": { "en": "Hello Pkg" },
                "description": { "en": "Desc" },
                "components": ["skills"],
                "skills": [{
                    "slug": "intro",
                    "name": "Intro",
                    "path": "skills/intro/SKILL.md"
                }]
            })
            .to_string()
            .into_bytes(),
        );
        files.insert(
            "skills/intro/SKILL.md".to_owned(),
            b"---\nname: Intro\n---\nHello body\n".to_vec(),
        );

        let imported = import_plugin_files(files, &BTreeSet::new()).unwrap();
        assert_eq!(imported.format, ImportedPackageFormat::Botseat);
        assert_eq!(
            imported.manifest.skills[0].content.as_deref(),
            Some("Hello body\n")
        );

        let mut next = imported.manifest.clone();
        next.version = "1.1.0".to_owned();
        let diff = package_changes(&imported.manifest, &next);
        assert!(diff.iter().any(|d| d.contains("1.0.0 -> 1.1.0")));
    }

    #[test]
    fn zip_import_strips_single_top_level_dir_accepts_dir_skill_path_and_diffs_files() {
        use std::io::Write;
        let manifest_v1 = json!({
            "schemaVersion": 1,
            "key": "wrapped-pkg",
            "version": "1.0.0",
            "name": { "en": "Wrapped" },
            "description": { "en": "Wrapped ZIP test" },
            "components": ["skills"],
            "skills": [{
                "slug": "intro",
                "name": "Intro",
                "path": "skills/intro"
            }]
        })
        .to_string();
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let opts = zip::write::SimpleFileOptions::default();
            writer
                .start_file("wrapped-pkg-v1/plugin.json", opts)
                .unwrap();
            writer.write_all(manifest_v1.as_bytes()).unwrap();
            writer
                .start_file("wrapped-pkg-v1/skills/intro/SKILL.md", opts)
                .unwrap();
            writer
                .write_all(b"---\nname: Intro\n---\nDir skill body\n")
                .unwrap();
            writer
                .start_file("wrapped-pkg-v1/extra/a.txt", opts)
                .unwrap();
            writer.write_all(b"v1").unwrap();
            writer.finish().unwrap();
        }
        let imported = import_plugin_zip(&cursor.into_inner(), &BTreeSet::new()).unwrap();
        assert_eq!(imported.manifest.key, "wrapped-pkg");
        assert_eq!(
            imported.manifest.skills[0].content.as_deref(),
            Some("Dir skill body\n")
        );
        assert!(imported.files.contains_key("extra/a.txt"));

        let prev_files = BTreeMap::from([("extra/a.txt".to_owned(), b"v1".to_vec())]);
        let next_files = BTreeMap::from([
            ("extra/a.txt".to_owned(), b"v2".to_vec()),
            ("extra/b.txt".to_owned(), b"new".to_vec()),
        ]);
        let changes = package_changes_with_files(
            &imported.manifest,
            &imported.manifest,
            Some(&prev_files),
            Some(&next_files),
        );
        assert!(
            changes
                .iter()
                .any(|c| c.contains("supporting package files")
                    && c.contains("+1")
                    && c.contains("~1")),
            "expected supporting file diff summary, got: {changes:?}"
        );
    }
}
