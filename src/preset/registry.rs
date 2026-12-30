use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue};
use reqwest::redirect::Policy;
use reqwest::{Client, Response, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;
use uuid::Uuid;

use crate::error::{AppError, ErrorCode};
use crate::preset::lint::{
    LintContext, LintFinding, LintSeverity, lint_preset_dir, scrub_report_note,
};
use crate::preset::loader::is_symlink_or_exists;
use crate::preset::meta::{
    CivilDate, GUIDE_FILE_NAME, MAX_PACKAGE_BYTES, META_FILE_NAME, PRESET_FILE_NAME,
    PresetMetaSpec, SemVer, SourceKind, SourceProvenance, bytes_to_hex_lower,
    is_allowed_package_file, max_bytes_for_package_file, validate_meta_toml,
    write_source_provenance,
};
use crate::preset::schema::{PresetName, parse_and_compile_preset};
use crate::preset::verify::parse_guide_h2_sections;

pub const DEFAULT_REGISTRY_URL: &str = "https://presets.manual-browser.dev";
pub const DEFAULT_REGISTRY_TIMEOUT_MS: u64 = 15_000;
pub const MAX_REGISTRY_TIMEOUT_MS: u64 = 60_000;
pub const CONNECT_TIMEOUT_SECS: u64 = 5;
pub const GITHUB_API_BASE: &str = "https://api.github.com";
pub const GITHUB_RAW_BASE: &str = "https://raw.githubusercontent.com";
pub const GITHUB_API_VERSION: &str = "2022-11-28";
pub const MAX_REDIRECT_HOPS: usize = 5;

const ALLOWED_REPORT_REASONS: &[&str] = &[
    "route_changed",
    "selector_changed",
    "handoff_changed",
    "rate_limit_changed",
    "guide_outdated",
    "other",
];

/// Parsed remote installation target (`<name>[@<rev>]` or `github:<owner>/<repo>[/<subdir>][@<ref>]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallSpec {
    Registry {
        name: PresetName,
        rev: Option<String>,
    },
    Github {
        owner: String,
        repo: String,
        subdir: Option<String>,
        git_ref: Option<String>,
    },
}

/// Search parameters for `GET /v1/presets`.
#[derive(Debug, Clone, Default)]
pub struct SearchQuery {
    pub q: Option<String>,
    pub domain: Option<String>,
    pub tag: Option<String>,
    pub status: Option<String>,
    pub limit: u32,
    pub offset: u32,
}

/// Health summary attached to Registry listings and reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthSummary {
    pub status: String,
    #[serde(default)]
    pub working_count: u64,
    #[serde(default)]
    pub broken_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_report_at: Option<String>,
}

/// Single preset summary entry from `GET /v1/presets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryListItem {
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub maintainers: Vec<String>,
    #[serde(default)]
    pub last_verified_at: Option<String>,
    #[serde(default)]
    pub health: Option<HealthSummary>,
    #[serde(default)]
    pub min_cli_version: Option<String>,
    #[serde(default)]
    pub page_url: Option<String>,
}

/// Response body of `GET /v1/presets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResponse {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub rev: Option<String>,
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub items: Vec<RegistryListItem>,
}

/// Download descriptor for a single preset file from `GET /v1/presets/<name>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryFileEntry {
    pub path: String,
    pub size: usize,
    pub sha256: String,
    pub url: String,
}

/// Response body of `GET /v1/presets/<name>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryPresetDetail {
    #[serde(default)]
    pub schema_version: u32,
    pub name: String,
    pub rev: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub maintainers: Vec<String>,
    #[serde(default)]
    pub last_verified_at: Option<String>,
    #[serde(default)]
    pub min_cli_version: Option<String>,
    #[serde(default)]
    pub health: Option<HealthSummary>,
    #[serde(default)]
    pub github_repo: Option<String>,
    #[serde(default)]
    pub github_path: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub fix_pr_url: Option<String>,
    #[serde(default)]
    pub page_url: Option<String>,
    pub files: Vec<RegistryFileEntry>,
}

/// Response body of `POST /v1/presets/<name>/reports`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportResponse {
    pub ok: bool,
    #[serde(default)]
    pub report_id: Option<String>,
    #[serde(default)]
    pub health: Option<HealthSummary>,
    #[serde(default)]
    pub page_url: Option<String>,
    #[serde(default)]
    pub fix_pr_url: Option<String>,
}

/// Compact summary of one action rule displayed in the install security gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionRuleSummary {
    pub id: String,
    pub mode: String,
    pub commands: Vec<String>,
}

/// Security & policy audit summary presented before installing or updating a remote preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityAuditSummary {
    pub source_kind: SourceKind,
    pub source_label: String,
    pub remote_name: String,
    pub local_name: String,
    pub rev: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_verified_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_cli_version: Option<String>,
    pub domains: Vec<String>,
    pub allow_domains: Vec<String>,
    pub deny_url_count: usize,
    pub handoff_url_count: usize,
    pub action_rules: Vec<ActionRuleSummary>,
    pub guide_lines: usize,
    pub guide_headings: Vec<String>,
    pub total_bytes: usize,
    pub lint_findings: Vec<LintFinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub highlighted_warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Staged remote preset directory validated in `<target_root>/.tmp-install-<uuid>`.
///
/// Automatically deletes the temporary directory on drop unless [`commit_staged_install`] succeeds.
pub struct StagedInstall {
    pub temp_dir: PathBuf,
    pub local_name: String,
    pub provenance: SourceProvenance,
    pub summary: SecurityAuditSummary,
    committed: bool,
}

impl Drop for StagedInstall {
    fn drop(&mut self) {
        if !self.committed && self.temp_dir.exists() {
            let _ = fs::remove_dir_all(&self.temp_dir);
        }
    }
}

/// Result of checking a locally installed preset for upstream revisions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteUpdateInfo {
    pub latest_rev: String,
    pub latest_version: Option<String>,
    pub spec: InstallSpec,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Origin {
    scheme: String,
    host: String,
    port: Option<u16>,
}

impl Origin {
    fn from_url(url: &Url) -> Option<Self> {
        let host = url.host_str()?.to_ascii_lowercase();
        let port = url.port_or_known_default();
        Some(Self {
            scheme: url.scheme().to_ascii_lowercase(),
            host,
            port,
        })
    }

    fn is_loopback(&self) -> bool {
        matches!(
            self.host.as_str(),
            "localhost" | "127.0.0.1" | "[::1]" | "::1"
        )
    }
}

/// HTTP client for the GitHub-backed Community Registry v1 and direct `github:` installs.
#[derive(Debug, Clone)]
pub struct RegistryClient {
    registry_url: Url,
    github_api_base: Url,
    github_raw_base: Url,
    timeout_ms: u64,
    github_token: Option<String>,
    registry_get: Client,
    github_get: Client,
    report_post: Client,
}

impl RegistryClient {
    /// Creates a new [`RegistryClient`] enforcing HTTPS (except loopback) and bounded timeouts.
    pub fn new(
        registry_url: Option<&str>,
        timeout_ms: u64,
        github_token: Option<String>,
    ) -> Result<Self, AppError> {
        let raw_reg = registry_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_REGISTRY_URL);
        let reg_url = validate_registry_url(raw_reg)?;
        let api_url = validate_registry_url(GITHUB_API_BASE)?;
        let raw_url = validate_registry_url(GITHUB_RAW_BASE)?;
        Self::build(reg_url, api_url, raw_url, timeout_ms, github_token)
    }

    /// Creates a client with custom GitHub API/Raw base URLs (intended for offline loopback tests).
    #[doc(hidden)]
    pub fn with_github_bases(
        registry_url: &str,
        api_base: &str,
        raw_base: &str,
        timeout_ms: u64,
        github_token: Option<String>,
    ) -> Result<Self, AppError> {
        let reg_url = validate_registry_url(registry_url)?;
        let api_url = validate_registry_url(api_base)?;
        let raw_url = validate_registry_url(raw_base)?;
        Self::build(reg_url, api_url, raw_url, timeout_ms, github_token)
    }

    fn build(
        registry_url: Url,
        github_api_base: Url,
        github_raw_base: Url,
        timeout_ms: u64,
        github_token: Option<String>,
    ) -> Result<Self, AppError> {
        let clamped_timeout = timeout_ms.clamp(1_000, MAX_REGISTRY_TIMEOUT_MS);
        let reg_origin = Origin::from_url(&registry_url)
            .ok_or_else(|| AppError::new(ErrorCode::InvalidArgs, "invalid registry URL origin"))?;
        let api_origin = Origin::from_url(&github_api_base).ok_or_else(|| {
            AppError::new(ErrorCode::InvalidArgs, "invalid GitHub API URL origin")
        })?;
        let raw_origin = Origin::from_url(&github_raw_base).ok_or_else(|| {
            AppError::new(ErrorCode::InvalidArgs, "invalid GitHub raw URL origin")
        })?;

        let user_agent = format!("manual-browser/{}", env!("CARGO_PKG_VERSION"));
        let connect_timeout = Duration::from_secs(CONNECT_TIMEOUT_SECS);
        let req_timeout = Duration::from_millis(clamped_timeout);

        let reg_policy = Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_REDIRECT_HOPS {
                return attempt.error("too many redirects");
            }
            if is_allowed_redirect(attempt.url(), std::slice::from_ref(&reg_origin)) {
                attempt.follow()
            } else {
                attempt.error("blocked cross-origin or insecure redirect")
            }
        });

        let gh_origins = vec![api_origin, raw_origin];
        let gh_policy = Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_REDIRECT_HOPS {
                return attempt.error("too many redirects");
            }
            if is_allowed_redirect(attempt.url(), &gh_origins) {
                attempt.follow()
            } else {
                attempt.error("blocked redirect outside allowed GitHub hosts")
            }
        });

        let registry_get = Client::builder()
            .user_agent(&user_agent)
            .connect_timeout(connect_timeout)
            .timeout(req_timeout)
            .redirect(reg_policy)
            .build()
            .map_err(|err| {
                AppError::new(
                    ErrorCode::RegistryError,
                    format!("failed to build HTTP client: {err}"),
                )
            })?;

        let github_get = Client::builder()
            .user_agent(&user_agent)
            .connect_timeout(connect_timeout)
            .timeout(req_timeout)
            .redirect(gh_policy)
            .build()
            .map_err(|err| {
                AppError::new(
                    ErrorCode::RegistryError,
                    format!("failed to build GitHub HTTP client: {err}"),
                )
            })?;

        let report_post = Client::builder()
            .user_agent(&user_agent)
            .connect_timeout(connect_timeout)
            .timeout(req_timeout)
            .redirect(Policy::none())
            .build()
            .map_err(|err| {
                AppError::new(
                    ErrorCode::RegistryError,
                    format!("failed to build report HTTP client: {err}"),
                )
            })?;

        let cleaned_token = github_token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());

        Ok(Self {
            registry_url,
            github_api_base,
            github_raw_base,
            timeout_ms: clamped_timeout,
            github_token: cleaned_token,
            registry_get,
            github_get,
            report_post,
        })
    }

    /// Returns the normalized registry base URL string (without trailing slash).
    pub fn registry_base_str(&self) -> String {
        self.registry_url.as_str().trim_end_matches('/').to_string()
    }

    /// Returns the effective request timeout in milliseconds.
    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }
}

fn is_allowed_redirect(target: &Url, allowed: &[Origin]) -> bool {
    let Some(target_origin) = Origin::from_url(target) else {
        return false;
    };
    allowed.iter().any(|orig| {
        if target_origin.host != orig.host || target_origin.port != orig.port {
            return false;
        }
        if orig.scheme == "https" {
            target_origin.scheme == "https"
        } else {
            orig.is_loopback() && target_origin.scheme == "http"
        }
    })
}

/// Validates a Registry (or test GitHub base) URL: HTTPS-only except loopback, no userinfo/query/fragment.
pub fn validate_registry_url(raw: &str) -> Result<Url, AppError> {
    let parsed = Url::parse(raw.trim()).map_err(|err| {
        AppError::new(
            ErrorCode::InvalidArgs,
            format!("invalid registry URL {raw:?}: {err}"),
        )
    })?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            format!("registry URL {raw:?} must not contain credentials"),
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            format!("registry URL {raw:?} must not contain query or fragment"),
        ));
    }
    let Some(host) = parsed.host_str() else {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            format!("registry URL {raw:?} must include a host"),
        ));
    };
    let lower_host = host.to_ascii_lowercase();
    let is_loopback = matches!(
        lower_host.as_str(),
        "localhost" | "127.0.0.1" | "[::1]" | "::1"
    );
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if is_loopback => Ok(parsed),
        other => Err(AppError::new(
            ErrorCode::InvalidArgs,
            format!(
                "insecure registry scheme {other:?} in {raw:?}: HTTPS is required (HTTP allowed only for localhost/127.0.0.1/[::1])"
            ),
        )),
    }
}

/// Validates a Registry revision string (`^[A-Za-z0-9._-]{1,64}$`, rejecting `.` and `..`).
pub fn validate_rev(rev: &str) -> Result<(), AppError> {
    if rev.is_empty()
        || rev.len() > 64
        || rev == "."
        || rev == ".."
        || !rev
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(AppError::new(
            ErrorCode::RegistryError,
            format!("invalid preset revision {rev:?}"),
        ));
    }
    Ok(())
}

/// Validates a GitHub git ref (branch, tag, or commit SHA) before percent-encoding.
pub fn validate_github_ref(git_ref: &str) -> Result<(), AppError> {
    if git_ref.is_empty()
        || git_ref.len() > 128
        || git_ref.contains("..")
        || git_ref.starts_with('/')
        || git_ref.ends_with('/')
        || git_ref.contains("//")
        || git_ref.starts_with('-')
        || git_ref.contains('\\')
        || git_ref.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            format!("invalid GitHub ref {git_ref:?}"),
        ));
    }
    Ok(())
}

fn validate_github_ident(raw: &str, label: &str) -> Result<String, AppError> {
    if raw.is_empty()
        || raw.len() > 100
        || raw == "."
        || raw == ".."
        || !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            format!("invalid GitHub {label} {raw:?}"),
        ));
    }
    Ok(raw.to_string())
}

fn validate_github_subdir(raw: &str) -> Result<String, AppError> {
    if raw.is_empty() || raw.starts_with('/') || raw.ends_with('/') || raw.contains('\\') {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            format!("invalid GitHub subdir {raw:?}"),
        ));
    }
    let lower = raw.to_ascii_lowercase();
    if lower.contains("%2f") || lower.contains("%2e") || lower.contains("%5c") {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            format!("percent-encoded path separators or traversal forbidden in {raw:?}"),
        ));
    }
    for seg in raw.split('/') {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(AppError::new(
                ErrorCode::InvalidArgs,
                format!("invalid segment {seg:?} in GitHub subdir {raw:?}"),
            ));
        }
    }
    Ok(raw.to_string())
}

/// Parses `<name>[@<rev>]` or `github:<owner>/<repo>[/<subdir>][@<ref>]` (rejecting npm/crates).
pub fn parse_install_spec(raw: &str) -> Result<InstallSpec, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            "install spec cannot be empty",
        ));
    }
    if let Some(rest) = trimmed.strip_prefix("github:") {
        let (path_part, git_ref) = match rest.rsplit_once('@') {
            Some((left, r)) => {
                validate_github_ref(r)?;
                (left, Some(r.to_string()))
            }
            None => (rest, None),
        };
        let mut parts = path_part.splitn(3, '/');
        let owner = validate_github_ident(parts.next().unwrap_or(""), "owner")?;
        let repo = validate_github_ident(parts.next().unwrap_or(""), "repository")?;
        let subdir = match parts.next() {
            Some(s) if !s.is_empty() => Some(validate_github_subdir(s)?),
            Some(_) => {
                return Err(AppError::new(
                    ErrorCode::InvalidArgs,
                    format!("invalid trailing slash in GitHub spec {raw:?}"),
                ));
            }
            None => None,
        };
        return Ok(InstallSpec::Github {
            owner,
            repo,
            subdir,
            git_ref,
        });
    }

    if trimmed.contains(':') {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            format!(
                "unsupported preset source in {raw:?}: only GitHub-backed Registry names and `github:` specs are supported (npm/crates sources are not supported)"
            ),
        )
        .with_hint("Use `<name>[@<rev>]` or `github:<owner>/<repo>[/<subdir>][@<ref>]`."));
    }

    let (name_raw, rev) = match trimmed.rsplit_once('@') {
        Some((left, r)) => {
            validate_rev(r)?;
            (left, Some(r.to_string()))
        }
        None => (trimmed, None),
    };
    let name = PresetName::parse(name_raw)?;
    Ok(InstallSpec::Registry { name, rev })
}

fn percent_encode_ref(git_ref: &str) -> String {
    let mut out = String::with_capacity(git_ref.len());
    for byte in git_ref.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn join_base(base: &Url, rel_path: &str) -> String {
    format!(
        "{}/{}",
        base.as_str().trim_end_matches('/'),
        rel_path.trim_start_matches('/')
    )
}

async fn map_http_error(resp: Response, context: &str) -> AppError {
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body) {
        if let Some(err_obj) = val.get("error").and_then(serde_json::Value::as_object) {
            let code = err_obj
                .get("code")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("http_error");
            let msg = err_obj
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("request failed");
            return AppError::new(
                ErrorCode::RegistryError,
                format!("{context} failed (HTTP {} {code}): {msg}", status.as_u16()),
            )
            .with_details(serde_json::json!({
                "status": status.as_u16(),
                "remote_code": code,
                "remote_message": msg,
            }));
        }
    }
    let truncated: String = body.chars().take(256).collect();
    AppError::new(
        ErrorCode::RegistryError,
        format!(
            "{context} failed with HTTP {}: {}",
            status.as_u16(),
            truncated.trim()
        ),
    )
}

async fn read_response_bounded(
    mut resp: Response,
    max_file_bytes: usize,
    remaining_pkg_bytes: usize,
    file_label: &str,
) -> Result<(Vec<u8>, String), AppError> {
    let limit = max_file_bytes.min(remaining_pkg_bytes);
    let mut buf = Vec::new();
    let mut hasher = Sha256::new();
    while let Some(chunk) = resp.chunk().await.map_err(|err| {
        AppError::new(
            ErrorCode::RegistryError,
            format!("failed reading {file_label}: {err}"),
        )
    })? {
        if buf.len().saturating_add(chunk.len()) > limit {
            return Err(AppError::new(
                ErrorCode::RegistryError,
                format!("{file_label} exceeds allowed size limit ({limit} decoded bytes)"),
            ));
        }
        hasher.update(&chunk);
        buf.extend_from_slice(&chunk);
    }
    let digest = bytes_to_hex_lower(&hasher.finalize());
    Ok((buf, digest))
}

fn github_headers(token: Option<&str>) -> Result<HeaderMap, AppError> {
    let mut headers = HeaderMap::new();
    headers.insert(
        ACCEPT,
        HeaderValue::from_static("application/vnd.github+json"),
    );
    headers.insert(
        "X-GitHub-Api-Version",
        HeaderValue::from_static(GITHUB_API_VERSION),
    );
    if let Some(tok) = token {
        let hv = HeaderValue::from_str(&format!("Bearer {tok}")).map_err(|_| {
            AppError::new(
                ErrorCode::InvalidArgs,
                "invalid GITHUB_TOKEN header characters",
            )
        })?;
        headers.insert(AUTHORIZATION, hv);
    }
    Ok(headers)
}

fn is_40_hex_sha(raw: &str) -> bool {
    raw.len() == 40
        && raw
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// Searches presets via `GET /v1/presets`.
pub async fn search_presets(
    client: &RegistryClient,
    query: &SearchQuery,
) -> Result<SearchResponse, AppError> {
    let mut url = Url::parse(&join_base(&client.registry_url, "v1/presets")).map_err(|err| {
        AppError::new(
            ErrorCode::RegistryError,
            format!("invalid search URL: {err}"),
        )
    })?;
    {
        let mut qp = url.query_pairs_mut();
        if let Some(ref q) = query.q {
            if !q.trim().is_empty() {
                qp.append_pair("q", q.trim());
            }
        }
        if let Some(ref domain) = query.domain {
            if !domain.trim().is_empty() {
                qp.append_pair("domain", domain.trim());
            }
        }
        if let Some(ref tag) = query.tag {
            if !tag.trim().is_empty() {
                qp.append_pair("tag", tag.trim());
            }
        }
        if let Some(ref status) = query.status {
            if !status.trim().is_empty() {
                qp.append_pair("status", status.trim());
            }
        }
        let limit = query.limit.clamp(1, 100);
        qp.append_pair("limit", &limit.to_string());
        if query.offset > 0 {
            qp.append_pair("offset", &query.offset.to_string());
        }
    }

    let resp = client.registry_get.get(url).send().await.map_err(|err| {
        AppError::new(
            ErrorCode::RegistryError,
            format!("registry search request failed: {err}"),
        )
    })?;
    if !resp.status().is_success() {
        return Err(map_http_error(resp, "registry search").await);
    }
    resp.json::<SearchResponse>().await.map_err(|err| {
        AppError::new(
            ErrorCode::RegistryError,
            format!("invalid registry search response: {err}"),
        )
    })
}

async fn fetch_registry_detail(
    client: &RegistryClient,
    name: &str,
    rev: Option<&str>,
) -> Result<RegistryPresetDetail, AppError> {
    let mut url = Url::parse(&join_base(
        &client.registry_url,
        &format!("v1/presets/{name}"),
    ))
    .map_err(|err| {
        AppError::new(
            ErrorCode::RegistryError,
            format!("invalid preset URL: {err}"),
        )
    })?;
    if let Some(r) = rev {
        validate_rev(r)?;
        url.query_pairs_mut().append_pair("rev", r);
    }
    let resp = client.registry_get.get(url).send().await.map_err(|err| {
        AppError::new(
            ErrorCode::RegistryError,
            format!("failed to fetch preset metadata for {name:?}: {err}"),
        )
    })?;
    if !resp.status().is_success() {
        return Err(map_http_error(resp, &format!("fetch preset {name:?}")).await);
    }
    let detail: RegistryPresetDetail = resp.json().await.map_err(|err| {
        AppError::new(
            ErrorCode::RegistryError,
            format!("invalid preset metadata JSON for {name:?}: {err}"),
        )
    })?;
    if detail.name != name {
        return Err(AppError::new(
            ErrorCode::RegistryError,
            format!(
                "registry returned mismatched preset name {:?} (requested {name:?})",
                detail.name
            ),
        ));
    }
    validate_rev(&detail.rev)?;
    Ok(detail)
}

async fn resolve_github_commit_sha(
    client: &RegistryClient,
    owner: &str,
    repo: &str,
    explicit_ref: Option<&str>,
) -> Result<String, AppError> {
    let headers = github_headers(client.github_token.as_deref())?;
    let target_ref = match explicit_ref {
        Some(r) => {
            validate_github_ref(r)?;
            r.to_string()
        }
        None => {
            let repo_url = join_base(&client.github_api_base, &format!("repos/{owner}/{repo}"));
            let resp = client
                .github_get
                .get(&repo_url)
                .headers(headers.clone())
                .send()
                .await
                .map_err(|err| {
                    AppError::new(
                        ErrorCode::RegistryError,
                        format!("GitHub repository lookup failed for {owner}/{repo}: {err}"),
                    )
                })?;
            if !resp.status().is_success() {
                return Err(map_http_error(resp, &format!("GitHub repo {owner}/{repo}")).await);
            }
            let val: serde_json::Value = resp.json().await.map_err(|err| {
                AppError::new(
                    ErrorCode::RegistryError,
                    format!("invalid GitHub repo response: {err}"),
                )
            })?;
            let branch = val
                .get("default_branch")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    AppError::new(
                        ErrorCode::RegistryError,
                        format!("GitHub repo {owner}/{repo} missing default_branch"),
                    )
                })?;
            validate_github_ref(branch)?;
            branch.to_string()
        }
    };

    let commit_url = join_base(
        &client.github_api_base,
        &format!(
            "repos/{owner}/{repo}/commits/{}",
            percent_encode_ref(&target_ref)
        ),
    );
    let resp = client
        .github_get
        .get(&commit_url)
        .headers(headers)
        .send()
        .await
        .map_err(|err| {
            AppError::new(
                ErrorCode::RegistryError,
                format!("GitHub commit lookup failed for {owner}/{repo}@{target_ref}: {err}"),
            )
        })?;
    if !resp.status().is_success() {
        return Err(
            map_http_error(resp, &format!("GitHub commit {owner}/{repo}@{target_ref}")).await,
        );
    }
    let val: serde_json::Value = resp.json().await.map_err(|err| {
        AppError::new(
            ErrorCode::RegistryError,
            format!("invalid GitHub commit response: {err}"),
        )
    })?;
    let sha = val
        .get("sha")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if !is_40_hex_sha(&sha) {
        return Err(AppError::new(
            ErrorCode::RegistryError,
            format!("GitHub returned invalid commit SHA {sha:?} (expected 40 lowercase hex chars)"),
        ));
    }
    Ok(sha)
}

fn github_raw_file_url(
    raw_base: &Url,
    owner: &str,
    repo: &str,
    sha: &str,
    subdir: Option<&str>,
    file: &str,
) -> String {
    match subdir {
        Some(sub) if sub != "." => {
            join_base(raw_base, &format!("{owner}/{repo}/{sha}/{sub}/{file}"))
        }
        _ => join_base(raw_base, &format!("{owner}/{repo}/{sha}/{file}")),
    }
}

/// Downloads, verifies, lints, and stages a remote preset inside `<target_root>/.tmp-install-<uuid>`.
pub async fn stage_remote_preset(
    client: &RegistryClient,
    spec: &InstallSpec,
    target_root: &Path,
    as_name: Option<&str>,
    force: bool,
) -> Result<StagedInstall, AppError> {
    fs::create_dir_all(target_root).map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!(
                "failed to create presets root {}: {err}",
                target_root.display()
            ),
        )
    })?;

    let temp_dir = target_root.join(format!(".tmp-install-{}", Uuid::new_v4().simple()));
    fs::create_dir_all(&temp_dir).map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("failed to create staging dir {}: {err}", temp_dir.display()),
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&temp_dir, fs::Permissions::from_mode(0o700));
    }

    let mut guard = StagedInstall {
        temp_dir: temp_dir.clone(),
        local_name: String::new(),
        provenance: SourceProvenance {
            schema_version: 1,
            source_kind: SourceKind::Registry,
            registry_url: None,
            github_repo: None,
            github_path: None,
            remote_name: String::new(),
            rev: String::new(),
            version: None,
            last_verified_at: None,
            files: BTreeMap::new(),
            installed_at: String::new(),
        },
        summary: SecurityAuditSummary {
            source_kind: SourceKind::Registry,
            source_label: String::new(),
            remote_name: String::new(),
            local_name: String::new(),
            rev: String::new(),
            version: None,
            last_verified_at: None,
            min_cli_version: None,
            domains: Vec::new(),
            allow_domains: Vec::new(),
            deny_url_count: 0,
            handoff_url_count: 0,
            action_rules: Vec::new(),
            guide_lines: 0,
            guide_headings: Vec::new(),
            total_bytes: 0,
            lint_findings: Vec::new(),
            highlighted_warnings: Vec::new(),
            warnings: Vec::new(),
        },
        committed: false,
    };

    let mut downloaded_files: BTreeMap<String, String> = BTreeMap::new();
    let mut total_bytes = 0usize;
    let source_kind: SourceKind;
    let source_label: String;
    let remote_name: String;
    let rev: String;
    let registry_url_saved: Option<String>;
    let github_repo_saved: Option<String>;
    let github_path_saved: Option<String>;
    let inferred_name: String;

    match spec {
        InstallSpec::Registry { name, rev: req_rev } => {
            let detail = fetch_registry_detail(client, name.as_str(), req_rev.as_deref()).await?;
            let mut seen_paths = HashSet::new();
            let mut declared_total = 0usize;
            for entry in &detail.files {
                if !is_allowed_package_file(&entry.path) {
                    return Err(AppError::new(
                        ErrorCode::RegistryError,
                        format!("remote package contains disallowed file {:?}", entry.path),
                    ));
                }
                if !seen_paths.insert(entry.path.as_str()) {
                    return Err(AppError::new(
                        ErrorCode::RegistryError,
                        format!("remote package lists duplicate file {:?}", entry.path),
                    ));
                }
                declared_total = declared_total.saturating_add(entry.size);
            }
            if !seen_paths.contains(PRESET_FILE_NAME) {
                return Err(AppError::new(
                    ErrorCode::RegistryError,
                    format!("remote package missing required {PRESET_FILE_NAME}"),
                ));
            }
            if declared_total > MAX_PACKAGE_BYTES {
                return Err(AppError::new(
                    ErrorCode::RegistryError,
                    format!(
                        "remote package declared size {declared_total} bytes exceeds {MAX_PACKAGE_BYTES} bytes"
                    ),
                ));
            }

            let reg_origin = Origin::from_url(&client.registry_url).unwrap();
            for entry in &detail.files {
                let file_cap = max_bytes_for_package_file(&entry.path).unwrap_or(0);
                let remaining = MAX_PACKAGE_BYTES.saturating_sub(total_bytes);
                let file_url = if entry.url.starts_with('/') {
                    Url::parse(&join_base(&client.registry_url, &entry.url))
                } else {
                    Url::parse(&entry.url)
                }
                .map_err(|err| {
                    AppError::new(
                        ErrorCode::RegistryError,
                        format!("invalid blob URL {:?}: {err}", entry.url),
                    )
                })?;
                if !is_allowed_redirect(&file_url, std::slice::from_ref(&reg_origin)) {
                    return Err(AppError::new(
                        ErrorCode::RegistryError,
                        format!(
                            "blob URL {:?} violates registry origin/HTTPS policy",
                            entry.url
                        ),
                    ));
                }
                let resp = client
                    .registry_get
                    .get(file_url)
                    .send()
                    .await
                    .map_err(|err| {
                        AppError::new(
                            ErrorCode::RegistryError,
                            format!("failed to download {:?}: {err}", entry.path),
                        )
                    })?;
                if !resp.status().is_success() {
                    return Err(map_http_error(resp, &format!("download {:?}", entry.path)).await);
                }
                let (bytes, sha) =
                    read_response_bounded(resp, file_cap, remaining, &entry.path).await?;
                if sha != entry.sha256.to_ascii_lowercase() {
                    return Err(AppError::new(
                        ErrorCode::RegistryError,
                        format!(
                            "SHA-256 mismatch for {:?}: expected {}, got {sha}",
                            entry.path, entry.sha256
                        ),
                    ));
                }
                let text = String::from_utf8(bytes).map_err(|_| {
                    AppError::new(
                        ErrorCode::RegistryError,
                        format!("remote file {:?} is not valid UTF-8", entry.path),
                    )
                })?;
                total_bytes = total_bytes.saturating_add(text.len());
                fs::write(temp_dir.join(&entry.path), text.as_bytes()).map_err(|err| {
                    AppError::new(
                        ErrorCode::DaemonError,
                        format!("failed to stage {:?}: {err}", entry.path),
                    )
                })?;
                downloaded_files.insert(entry.path.clone(), sha);
            }

            source_kind = SourceKind::Registry;
            source_label = format!("{} ({})", client.registry_base_str(), detail.name);
            remote_name = detail.name.clone();
            rev = detail.rev;
            registry_url_saved = Some(client.registry_base_str());
            github_repo_saved = detail.github_repo;
            github_path_saved = detail.github_path;
            inferred_name = detail.name;
        }
        InstallSpec::Github {
            owner,
            repo,
            subdir,
            git_ref,
        } => {
            let sha = resolve_github_commit_sha(client, owner, repo, git_ref.as_deref()).await?;
            let headers = github_headers(client.github_token.as_deref())?;
            let effective_sub = subdir.as_deref().unwrap_or(".");

            let preset_url = github_raw_file_url(
                &client.github_raw_base,
                owner,
                repo,
                &sha,
                Some(effective_sub),
                PRESET_FILE_NAME,
            );
            let preset_resp = client
                .github_get
                .get(&preset_url)
                .headers(headers.clone())
                .send()
                .await
                .map_err(|err| {
                    AppError::new(
                        ErrorCode::RegistryError,
                        format!("failed to fetch {PRESET_FILE_NAME} from GitHub: {err}"),
                    )
                })?;
            if preset_resp.status() == StatusCode::NOT_FOUND {
                let hint = if subdir.is_none() {
                    format!(
                        "No {PRESET_FILE_NAME} at repository root; specify a subdirectory like `github:{owner}/{repo}/presets/<name>`."
                    )
                } else {
                    format!(
                        "Verify that `{effective_sub}/{PRESET_FILE_NAME}` exists at commit {sha}."
                    )
                };
                return Err(AppError::new(
                    ErrorCode::RegistryError,
                    format!(
                        "{PRESET_FILE_NAME} not found in github:{owner}/{repo}/{effective_sub}"
                    ),
                )
                .with_hint(hint));
            }
            if !preset_resp.status().is_success() {
                return Err(map_http_error(preset_resp, "GitHub fetch preset.toml").await);
            }
            let (p_bytes, p_sha) = read_response_bounded(
                preset_resp,
                max_bytes_for_package_file(PRESET_FILE_NAME).unwrap(),
                MAX_PACKAGE_BYTES,
                PRESET_FILE_NAME,
            )
            .await?;
            let p_text = String::from_utf8(p_bytes).map_err(|_| {
                AppError::new(
                    ErrorCode::RegistryError,
                    "remote preset.toml is not valid UTF-8",
                )
            })?;
            total_bytes = total_bytes.saturating_add(p_text.len());
            fs::write(temp_dir.join(PRESET_FILE_NAME), p_text.as_bytes()).map_err(|err| {
                AppError::new(
                    ErrorCode::DaemonError,
                    format!("failed to stage {PRESET_FILE_NAME}: {err}"),
                )
            })?;
            downloaded_files.insert(PRESET_FILE_NAME.to_string(), p_sha);

            for opt_file in [GUIDE_FILE_NAME, META_FILE_NAME] {
                let opt_url = github_raw_file_url(
                    &client.github_raw_base,
                    owner,
                    repo,
                    &sha,
                    Some(effective_sub),
                    opt_file,
                );
                let resp = client
                    .github_get
                    .get(&opt_url)
                    .headers(headers.clone())
                    .send()
                    .await
                    .map_err(|err| {
                        AppError::new(
                            ErrorCode::RegistryError,
                            format!("failed to fetch {opt_file} from GitHub: {err}"),
                        )
                    })?;
                if resp.status() == StatusCode::NOT_FOUND {
                    continue;
                }
                if !resp.status().is_success() {
                    return Err(map_http_error(resp, &format!("GitHub fetch {opt_file}")).await);
                }
                let remaining = MAX_PACKAGE_BYTES.saturating_sub(total_bytes);
                let (bytes, f_sha) = read_response_bounded(
                    resp,
                    max_bytes_for_package_file(opt_file).unwrap(),
                    remaining,
                    opt_file,
                )
                .await?;
                let text = String::from_utf8(bytes).map_err(|_| {
                    AppError::new(
                        ErrorCode::RegistryError,
                        format!("remote {opt_file} is not valid UTF-8"),
                    )
                })?;
                total_bytes = total_bytes.saturating_add(text.len());
                fs::write(temp_dir.join(opt_file), text.as_bytes()).map_err(|err| {
                    AppError::new(
                        ErrorCode::DaemonError,
                        format!("failed to stage {opt_file}: {err}"),
                    )
                })?;
                downloaded_files.insert(opt_file.to_string(), f_sha);
            }

            source_kind = SourceKind::Github;
            source_label = format!("github:{owner}/{repo}/{effective_sub}");
            remote_name = effective_sub
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty() && *s != ".")
                .unwrap_or(repo.as_str())
                .to_string();
            rev = sha;
            registry_url_saved = None;
            github_repo_saved = Some(format!("{owner}/{repo}"));
            github_path_saved = Some(effective_sub.to_string());
            inferred_name = remote_name.clone();
        }
    }

    // Validate `preset.toml` and enforce `--as` == `preset.toml` name invariant.
    let target_name_raw = as_name.unwrap_or(&inferred_name);
    let local_name = PresetName::parse(target_name_raw)?;
    let preset_raw = fs::read_to_string(temp_dir.join(PRESET_FILE_NAME)).map_err(|err| {
        AppError::new(
            ErrorCode::RegistryError,
            format!("failed to read staged {PRESET_FILE_NAME}: {err}"),
        )
    })?;
    let has_guide = downloaded_files.contains_key(GUIDE_FILE_NAME);
    let (compiled, _) = parse_and_compile_preset(&preset_raw, local_name.as_str(), has_guide)
        .map_err(|err| {
            if let Some(requested_as) = as_name {
                AppError::new(
                    ErrorCode::PresetInvalid,
                    format!(
                        "`--as {requested_as}` does not match remote preset.toml name (renaming presets is not supported): {}",
                        err.message
                    ),
                )
            } else {
                AppError::new(
                    ErrorCode::PresetInvalid,
                    format!(
                        "remote preset.toml failed validation against target name {:?}: {}",
                        local_name.as_str(),
                        err.message
                    ),
                )
                .with_hint("If the remote directory name differs from preset.toml's `name`, pass `--as <preset_toml_name>`.")
            }
        })?;

    // Validate optional `meta.toml` and enforce Decision 1A (`min_cli_version`).
    let mut warnings = Vec::new();
    let mut highlighted_warnings = Vec::new();
    let meta_spec: Option<PresetMetaSpec> = if downloaded_files.contains_key(META_FILE_NAME) {
        let meta_raw = fs::read_to_string(temp_dir.join(META_FILE_NAME)).map_err(|err| {
            AppError::new(
                ErrorCode::RegistryError,
                format!("failed to read staged {META_FILE_NAME}: {err}"),
            )
        })?;
        let (parsed, rep) = validate_meta_toml(&meta_raw, CivilDate::today_utc());
        warnings.extend(rep.warnings);
        if !rep.valid {
            return Err(AppError::new(
                ErrorCode::RegistryError,
                format!(
                    "remote meta.toml failed validation: {}",
                    rep.errors.join("; ")
                ),
            ));
        }
        parsed
    } else {
        None
    };

    if let Some(ref meta) = meta_spec {
        if let Some(ref min_cli_raw) = meta.min_cli_version {
            let current = SemVer::parse(env!("CARGO_PKG_VERSION")).expect("valid pkg version");
            let required = SemVer::parse(min_cli_raw).expect("validated semver");
            if current < required {
                let msg = format!(
                    "preset {:?} requires manual-browser >= {required} (current CLI is {current})",
                    local_name.as_str()
                );
                if !force {
                    return Err(AppError::new(ErrorCode::RegistryError, msg)
                        .with_hint("Upgrade manual-browser or re-run with --force to override."));
                }
                let warn = format!("FORCE OVERRIDE: {msg}");
                highlighted_warnings.push(warn.clone());
                warnings.push(warn);
            }
        }
    }

    // Run static privacy/security lint under `LintContext::Install` (Decision 2B).
    let lint_findings = lint_preset_dir(&temp_dir, LintContext::Install);
    let lint_errors: Vec<String> = lint_findings
        .iter()
        .filter(|f| f.severity == LintSeverity::Error)
        .map(|f| format!("lint[{}] {} ({}): {}", f.code, f.file, f.excerpt, f.message))
        .collect();
    if !lint_errors.is_empty() {
        return Err(AppError::new(
            ErrorCode::RegistryError,
            format!(
                "remote preset {:?} blocked by security/privacy lint: {}",
                local_name.as_str(),
                lint_errors.join("; ")
            ),
        )
        .with_details(serde_json::json!({
            "lint_findings": lint_findings,
        })));
    }
    for finding in &lint_findings {
        if finding.severity == LintSeverity::Warning {
            let line = format!(
                "lint[{}] {} ({}): {}",
                finding.code, finding.file, finding.excerpt, finding.message
            );
            if finding.highlighted {
                highlighted_warnings.push(line.clone());
            }
            warnings.push(line);
        }
    }

    let (guide_lines, guide_headings) = if has_guide {
        let content = fs::read_to_string(temp_dir.join(GUIDE_FILE_NAME)).unwrap_or_default();
        let sections = parse_guide_h2_sections(&content);
        let headings: Vec<String> = sections.keys().cloned().collect();
        (content.lines().count(), headings)
    } else {
        (0, Vec::new())
    };

    let version = meta_spec.as_ref().map(|m| m.version.clone());
    let last_verified_at = meta_spec.as_ref().map(|m| m.last_verified_at.clone());
    let min_cli_version = meta_spec.as_ref().and_then(|m| m.min_cli_version.clone());

    let provenance = SourceProvenance {
        schema_version: 1,
        source_kind,
        registry_url: registry_url_saved,
        github_repo: github_repo_saved,
        github_path: github_path_saved,
        remote_name: remote_name.clone(),
        rev: rev.clone(),
        version: version.clone(),
        last_verified_at: last_verified_at.clone(),
        files: downloaded_files,
        installed_at: CivilDate::format_iso_utc_now(),
    };

    let summary = SecurityAuditSummary {
        source_kind,
        source_label,
        remote_name,
        local_name: local_name.as_str().to_string(),
        rev,
        version,
        last_verified_at,
        min_cli_version,
        domains: compiled.domains,
        allow_domains: compiled.allow_domains,
        deny_url_count: compiled.deny_urls.len(),
        handoff_url_count: compiled.handoff_urls.len(),
        action_rules: compiled
            .action_rules
            .iter()
            .map(|r| ActionRuleSummary {
                id: r.id.clone(),
                mode: r.mode.as_str().to_string(),
                commands: r.commands.iter().map(|c| c.as_str().to_string()).collect(),
            })
            .collect(),
        guide_lines,
        guide_headings,
        total_bytes,
        lint_findings,
        highlighted_warnings,
        warnings,
    };

    guard.local_name = local_name.as_str().to_string();
    guard.provenance = provenance;
    guard.summary = summary;
    Ok(guard)
}

/// Atomically writes `.source.json` and moves a staged preset into `target_dir` with rollback on `--force`.
pub fn commit_staged_install(
    mut staged: StagedInstall,
    target_dir: &Path,
    force: bool,
) -> Result<SourceProvenance, AppError> {
    let exists = is_symlink_or_exists(target_dir);
    if exists && !force {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            format!(
                "preset directory already exists at {}",
                target_dir.display()
            ),
        )
        .with_hint("Use `manual-browser preset update` or pass --force to replace it."));
    }

    write_source_provenance(&staged.temp_dir, &staged.provenance)?;

    let backup_dir = if exists {
        let parent = target_dir.parent().ok_or_else(|| {
            AppError::new(
                ErrorCode::DaemonError,
                "target preset directory has no parent",
            )
        })?;
        let backup = parent.join(format!(".tmp-backup-{}", Uuid::new_v4().simple()));
        fs::rename(target_dir, &backup).map_err(|err| {
            AppError::new(
                ErrorCode::DaemonError,
                format!(
                    "failed to back up existing preset {}: {err}",
                    target_dir.display()
                ),
            )
        })?;
        Some(backup)
    } else {
        None
    };

    if let Err(err) = fs::rename(&staged.temp_dir, target_dir) {
        if let Some(ref backup) = backup_dir {
            let _ = fs::rename(backup, target_dir);
        }
        return Err(AppError::new(
            ErrorCode::DaemonError,
            format!(
                "failed to commit preset into {}: {err}",
                target_dir.display()
            ),
        ));
    }

    staged.committed = true;
    if let Some(backup) = backup_dir {
        let _ = fs::remove_dir_all(backup);
    }

    Ok(staged.provenance.clone())
}

/// Queries the upstream revision for an externally installed preset.
pub async fn check_remote_update(
    client: &RegistryClient,
    provenance: &SourceProvenance,
) -> Result<RemoteUpdateInfo, AppError> {
    match provenance.source_kind {
        SourceKind::Registry => {
            let name = PresetName::parse(&provenance.remote_name)?;
            let detail = fetch_registry_detail(client, name.as_str(), None).await?;
            Ok(RemoteUpdateInfo {
                latest_rev: detail.rev,
                latest_version: detail.version,
                spec: InstallSpec::Registry { name, rev: None },
            })
        }
        SourceKind::Github => {
            let repo_full = provenance.github_repo.as_deref().ok_or_else(|| {
                AppError::new(
                    ErrorCode::PresetInvalid,
                    "missing github_repo in .source.json",
                )
            })?;
            let (owner, repo) = repo_full.split_once('/').ok_or_else(|| {
                AppError::new(
                    ErrorCode::PresetInvalid,
                    format!("invalid github_repo {repo_full:?} in .source.json"),
                )
            })?;
            let sha = resolve_github_commit_sha(client, owner, repo, None).await?;
            let subdir = provenance
                .github_path
                .as_deref()
                .filter(|s| *s != ".")
                .map(str::to_string);
            Ok(RemoteUpdateInfo {
                latest_rev: sha,
                latest_version: None,
                spec: InstallSpec::Github {
                    owner: owner.to_string(),
                    repo: repo.to_string(),
                    subdir,
                    git_ref: None,
                },
            })
        }
    }
}

/// Submits a `working` or `broken` health report via `POST /v1/presets/<name>/reports`.
pub async fn submit_report(
    client: &RegistryClient,
    name: &str,
    status: &str,
    reason_code: Option<&str>,
    note: Option<&str>,
    token: Option<&str>,
    installed_rev: Option<&str>,
) -> Result<ReportResponse, AppError> {
    let valid_name = PresetName::parse(name)?;
    let status_norm = status.trim().to_ascii_lowercase();
    match status_norm.as_str() {
        "working" => {
            if reason_code.is_some() {
                return Err(AppError::new(
                    ErrorCode::InvalidArgs,
                    "`--reason` cannot be set when `--status working`",
                ));
            }
        }
        "broken" => {
            let r = reason_code.ok_or_else(|| {
                AppError::new(
                    ErrorCode::InvalidArgs,
                    "`--reason` is required when `--status broken`",
                )
                .with_hint("Use one of: route_changed, selector_changed, handoff_changed, rate_limit_changed, guide_outdated, other.")
            })?;
            if !ALLOWED_REPORT_REASONS.contains(&r) {
                return Err(AppError::new(
                    ErrorCode::InvalidArgs,
                    format!("invalid report reason {r:?}"),
                ));
            }
        }
        other => {
            return Err(AppError::new(
                ErrorCode::InvalidArgs,
                format!("invalid report status {other:?}: expected working or broken"),
            ));
        }
    }

    let cleaned_note = match note {
        Some(raw) if !raw.trim().is_empty() => Some(scrub_report_note(raw)?),
        _ => None,
    };

    let report_url = format!(
        "{}/p/{}#report",
        client.registry_base_str(),
        valid_name.as_str()
    );
    let bearer = token
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::RegistryError,
                format!(
                    "no registry auth token configured; submit this report on the community web page: {report_url}"
                ),
            )
            .with_hint("Set MANUAL_BROWSER_REGISTRY_TOKEN or pass --token, or report directly in your browser.")
            .with_details(serde_json::json!({ "report_url": report_url }))
        })?;

    let endpoint = join_base(
        &client.registry_url,
        &format!("v1/presets/{}/reports", valid_name.as_str()),
    );
    let payload = serde_json::json!({
        "status": status_norm,
        "reason_code": reason_code,
        "rev": installed_rev,
        "cli_version": env!("CARGO_PKG_VERSION"),
        "note": cleaned_note,
    });

    let resp = client
        .report_post
        .post(&endpoint)
        .bearer_auth(bearer)
        .json(&payload)
        .send()
        .await
        .map_err(|err| {
            AppError::new(
                ErrorCode::RegistryError,
                format!(
                    "failed to submit report for {:?}: {err}",
                    valid_name.as_str()
                ),
            )
        })?;
    if !resp.status().is_success() {
        return Err(
            map_http_error(resp, &format!("submit report {:?}", valid_name.as_str())).await,
        );
    }
    resp.json::<ReportResponse>().await.map_err(|err| {
        AppError::new(
            ErrorCode::RegistryError,
            format!("invalid report response JSON: {err}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_registry_url() {
        assert!(validate_registry_url(DEFAULT_REGISTRY_URL).is_ok());
        assert!(validate_registry_url("http://127.0.0.1:8080").is_ok());
        assert!(validate_registry_url("http://localhost:8787").is_ok());
        assert!(validate_registry_url("http://[::1]:8787").is_ok());

        for bad in [
            "http://presets.example.com",
            "https://user:pass@presets.example.com",
            "https://presets.example.com?foo=1",
            "https://presets.example.com#frag",
            "ftp://presets.example.com",
        ] {
            assert!(
                validate_registry_url(bad).is_err(),
                "expected invalid registry URL for {bad:?}"
            );
        }
    }

    #[test]
    fn test_parse_install_spec() {
        assert_eq!(
            parse_install_spec("example-app").unwrap(),
            InstallSpec::Registry {
                name: PresetName::parse("example-app").unwrap(),
                rev: None,
            }
        );
        assert_eq!(
            parse_install_spec("example-app@abc123").unwrap(),
            InstallSpec::Registry {
                name: PresetName::parse("example-app").unwrap(),
                rev: Some("abc123".to_string()),
            }
        );
        assert_eq!(
            parse_install_spec("github:org/repo").unwrap(),
            InstallSpec::Github {
                owner: "org".to_string(),
                repo: "repo".to_string(),
                subdir: None,
                git_ref: None,
            }
        );
        assert_eq!(
            parse_install_spec("github:org/repo/presets/demo@v1.0.0").unwrap(),
            InstallSpec::Github {
                owner: "org".to_string(),
                repo: "repo".to_string(),
                subdir: Some("presets/demo".to_string()),
                git_ref: Some("v1.0.0".to_string()),
            }
        );

        for bad in [
            "",
            "npm:@scope/pkg",
            "crates:foo",
            "example-app@..",
            "example-app@.",
            "github:org/repo/../escape",
            "github:org/repo/a\\b",
            "github:org/repo/a%2fb",
            "github:org/repo/a%2e%2e",
            "github:org/repo/a%5cb",
            "github:org/repo@-badref",
            "github:org/repo@a//b",
            "github:org/repo@a..b",
            "github:org/repo/",
        ] {
            assert!(
                parse_install_spec(bad).is_err(),
                "expected parse failure for {bad:?}"
            );
        }
    }

    #[test]
    fn test_parse_rev_rejects_dot_and_dotdot() {
        assert!(validate_rev(".").is_err());
        assert!(validate_rev("..").is_err());
        assert!(validate_rev("a/b").is_err());
        assert!(validate_rev("v1.2.3-rc1").is_ok());
    }
}
