use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

use crate::daemon::ipc::write_json_atomic;
use crate::error::{AppError, ErrorCode};
use crate::preset::schema::ValidationReport;

pub const META_FILE_NAME: &str = "meta.toml";
pub const PRESET_FILE_NAME: &str = "preset.toml";
pub const GUIDE_FILE_NAME: &str = "guide.md";
pub const SOURCE_METADATA_FILE: &str = ".source.json";

pub const MAX_PRESET_TOML_BYTES: usize = 64 * 1024;
pub const MAX_GUIDE_MD_BYTES: usize = 128 * 1024;
pub const MAX_META_TOML_BYTES: usize = 16 * 1024;
pub const MAX_PACKAGE_BYTES: usize = 256 * 1024;
pub const MAX_META_TAGS: usize = 8;
pub const STALE_AFTER_DAYS: i64 = 90;

pub const ALLOWED_PACKAGE_FILES: &[&str] = &[PRESET_FILE_NAME, GUIDE_FILE_NAME, META_FILE_NAME];
pub const ALLOWED_LICENSES: &[&str] = &["MIT", "Apache-2.0", "CC0-1.0", "CC-BY-4.0"];
pub const PLACEHOLDER_MAINTAINER: &str = "your-github-handle";

/// Returns the maximum allowed decoded byte size for a whitelisted package file.
pub fn max_bytes_for_package_file(name: &str) -> Option<usize> {
    match name {
        PRESET_FILE_NAME => Some(MAX_PRESET_TOML_BYTES),
        GUIDE_FILE_NAME => Some(MAX_GUIDE_MD_BYTES),
        META_FILE_NAME => Some(MAX_META_TOML_BYTES),
        _ => None,
    }
}

/// Returns `true` if `name` is one of the three allowed preset package files.
pub fn is_allowed_package_file(name: &str) -> bool {
    ALLOWED_PACKAGE_FILES.contains(&name)
}

/// Computes the lowercase hexadecimal SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    bytes_to_hex_lower(&digest)
}

/// Encodes raw bytes as lowercase hexadecimal ASCII without external crates.
pub fn bytes_to_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Strict SemVer 2.0.0 identifier component for prerelease comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PrereleaseIdent {
    Numeric(u64),
    AlphaNum(String),
}

impl Ord for PrereleaseIdent {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::AlphaNum(_)) => Ordering::Less,
            (Self::AlphaNum(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::AlphaNum(a), Self::AlphaNum(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PrereleaseIdent {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Parsed SemVer version (`MAJOR.MINOR.PATCH[-prerelease][+build]`).
#[derive(Debug, Clone, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    prerelease: Vec<PrereleaseIdent>,
    raw: String,
}

impl SemVer {
    /// Parses a strict SemVer string, rejecting leading `v` and numeric leading zeros.
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.is_empty() || raw != raw.trim() {
            return Err(format!("invalid semver {raw:?}: empty or padded"));
        }
        if raw.starts_with('v') || raw.starts_with('V') {
            return Err(format!(
                "invalid semver {raw:?}: leading 'v' is not allowed"
            ));
        }

        let (without_build, build) = match raw.split_once('+') {
            Some((left, right)) => (left, Some(right)),
            None => (raw, None),
        };
        if let Some(meta) = build {
            if meta.is_empty() || meta.contains('+') {
                return Err(format!("invalid semver {raw:?}: invalid build metadata"));
            }
            for seg in meta.split('.') {
                if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return Err(format!(
                        "invalid semver {raw:?}: invalid build segment {seg:?}"
                    ));
                }
            }
        }

        let (core, pre_opt) = match without_build.split_once('-') {
            Some((left, right)) => (left, Some(right)),
            None => (without_build, None),
        };

        let mut core_parts = core.split('.');
        let major_s = core_parts
            .next()
            .ok_or_else(|| format!("invalid semver {raw:?}: missing major"))?;
        let minor_s = core_parts
            .next()
            .ok_or_else(|| format!("invalid semver {raw:?}: missing minor"))?;
        let patch_s = core_parts
            .next()
            .ok_or_else(|| format!("invalid semver {raw:?}: missing patch"))?;
        if core_parts.next().is_some() {
            return Err(format!(
                "invalid semver {raw:?}: expected MAJOR.MINOR.PATCH"
            ));
        }

        let major = parse_semver_num(major_s, raw)?;
        let minor = parse_semver_num(minor_s, raw)?;
        let patch = parse_semver_num(patch_s, raw)?;

        let mut prerelease = Vec::new();
        if let Some(pre) = pre_opt {
            if pre.is_empty() {
                return Err(format!("invalid semver {raw:?}: empty prerelease"));
            }
            for ident in pre.split('.') {
                if ident.is_empty()
                    || !ident
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return Err(format!(
                        "invalid semver {raw:?}: invalid prerelease identifier {ident:?}"
                    ));
                }
                if ident.bytes().all(|b| b.is_ascii_digit()) {
                    let num = parse_semver_num(ident, raw)?;
                    prerelease.push(PrereleaseIdent::Numeric(num));
                } else {
                    prerelease.push(PrereleaseIdent::AlphaNum(ident.to_string()));
                }
            }
        }

        Ok(Self {
            major,
            minor,
            patch,
            prerelease,
            raw: raw.to_string(),
        })
    }
}

fn parse_semver_num(seg: &str, full: &str) -> Result<u64, String> {
    if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "invalid semver {full:?}: non-numeric segment {seg:?}"
        ));
    }
    if seg.len() > 1 && seg.starts_with('0') {
        return Err(format!("invalid semver {full:?}: leading zero in {seg:?}"));
    }
    seg.parse::<u64>()
        .map_err(|_| format!("invalid semver {full:?}: numeric overflow in {seg:?}"))
}

impl PartialEq for SemVer {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(
                || match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
                    (true, true) => Ordering::Equal,
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    (false, false) => {
                        for (a, b) in self.prerelease.iter().zip(other.prerelease.iter()) {
                            let ord = a.cmp(b);
                            if ord != Ordering::Equal {
                                return ord;
                            }
                        }
                        self.prerelease.len().cmp(&other.prerelease.len())
                    }
                },
            )
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

/// UTC calendar date (`YYYY-MM-DD`) implemented with Howard Hinnant's civil-date algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CivilDate {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

impl CivilDate {
    /// Parses a strict `YYYY-MM-DD` calendar date and checks real month/day bounds (including leap years).
    pub fn parse_yyyy_mm_dd(raw: &str) -> Result<Self, String> {
        let bytes = raw.as_bytes();
        if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
            return Err(format!("invalid date {raw:?}: expected YYYY-MM-DD"));
        }
        if !bytes[0..4].iter().all(|b| b.is_ascii_digit())
            || !bytes[5..7].iter().all(|b| b.is_ascii_digit())
            || !bytes[8..10].iter().all(|b| b.is_ascii_digit())
        {
            return Err(format!(
                "invalid date {raw:?}: expected digits in YYYY-MM-DD"
            ));
        }
        let year: i32 = raw[0..4]
            .parse()
            .map_err(|_| format!("invalid year in {raw:?}"))?;
        let month: u8 = raw[5..7]
            .parse()
            .map_err(|_| format!("invalid month in {raw:?}"))?;
        let day: u8 = raw[8..10]
            .parse()
            .map_err(|_| format!("invalid day in {raw:?}"))?;

        if !(1..=12).contains(&month) {
            return Err(format!("invalid date {raw:?}: month {month} out of range"));
        }
        let max_day = days_in_month(year, month);
        if day < 1 || day > max_day {
            return Err(format!(
                "invalid date {raw:?}: day {day} out of range for {year:04}-{month:02}"
            ));
        }

        Ok(Self { year, month, day })
    }

    /// Returns the current UTC civil date.
    pub fn today_utc() -> Self {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        Self::from_days_since_epoch(secs.div_euclid(86_400))
    }

    /// Formats the current UTC timestamp as RFC 3339 (`YYYY-MM-DDTHH:MM:SSZ`).
    pub fn format_iso_utc_now() -> String {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let days = secs.div_euclid(86_400);
        let sod = secs.rem_euclid(86_400);
        let date = Self::from_days_since_epoch(days);
        let hour = sod / 3_600;
        let min = (sod % 3_600) / 60;
        let sec = sod % 60;
        format!("{date}T{hour:02}:{min:02}:{sec:02}Z")
    }

    /// Converts days since 1970-01-01 (Unix epoch) to a civil date (Howard Hinnant algorithm).
    pub fn from_days_since_epoch(days: i64) -> Self {
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097; // [0, 146096]
        let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
        let mp = (5 * doy + 2) / 153; // [0, 11]
        let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
        let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
        let year = (y + i64::from(m <= 2)) as i32;
        Self {
            year,
            month: m as u8,
            day: d as u8,
        }
    }

    /// Converts this civil date to days since 1970-01-01 (Howard Hinnant algorithm).
    pub fn days_since_epoch(&self) -> i64 {
        let y = i64::from(self.year) - i64::from(self.month <= 2);
        let era = y.div_euclid(400);
        let yoe = y - era * 400; // [0, 399]
        let m = i64::from(self.month);
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(self.day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    /// Returns `self - earlier` in whole calendar days.
    pub fn days_since(&self, earlier: &Self) -> i64 {
        self.days_since_epoch() - earlier.days_since_epoch()
    }
}

impl fmt::Display for CivilDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Community/shareable preset metadata stored in `meta.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetMetaSpec {
    pub meta_version: u32,
    pub version: String,
    pub maintainers: Vec<String>,
    pub license: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub min_cli_version: Option<String>,
    pub last_verified_at: String,
    #[serde(default)]
    pub repository_url: Option<String>,
}

fn is_valid_github_handle(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.len() > 39 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() || !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

fn is_valid_tag(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Validates a `meta.toml` string against `today` (UTC) and returns compiled spec + report.
pub fn validate_meta_toml(
    raw: &str,
    today: CivilDate,
) -> (Option<PresetMetaSpec>, ValidationReport) {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    let spec: PresetMetaSpec = match toml::from_str(raw) {
        Ok(spec) => spec,
        Err(err) => {
            errors.push(format!("meta.toml parse error: {err}"));
            return (
                None,
                ValidationReport {
                    valid: false,
                    errors,
                    warnings,
                },
            );
        }
    };

    if spec.meta_version != 1 {
        errors.push(format!(
            "unsupported meta_version {}; expected 1",
            spec.meta_version
        ));
    }

    if let Err(err) = SemVer::parse(&spec.version) {
        errors.push(format!("meta.toml version: {err}"));
    }

    if spec.maintainers.is_empty() {
        errors.push("meta.toml maintainers must be non-empty".to_string());
    } else {
        for handle in &spec.maintainers {
            if !is_valid_github_handle(handle) {
                errors.push(format!(
                    "meta.toml invalid GitHub maintainer handle {handle:?}"
                ));
            } else if handle == PLACEHOLDER_MAINTAINER {
                warnings.push(format!(
                    "meta.toml uses placeholder maintainer {PLACEHOLDER_MAINTAINER:?}; replace with your GitHub username"
                ));
            }
        }
    }

    if !ALLOWED_LICENSES.contains(&spec.license.as_str()) {
        errors.push(format!(
            "meta.toml unsupported license {:?}; allowed: {}",
            spec.license,
            ALLOWED_LICENSES.join(", ")
        ));
    }

    if spec.tags.len() > MAX_META_TAGS {
        errors.push(format!(
            "meta.toml tags count {} exceeds maximum {MAX_META_TAGS}",
            spec.tags.len()
        ));
    }
    let mut seen_tags = HashSet::new();
    for tag in &spec.tags {
        if !is_valid_tag(tag) {
            errors.push(format!(
                "meta.toml invalid tag {tag:?}: must match ^[a-z0-9][a-z0-9_-]{{0,31}}$"
            ));
        } else if !seen_tags.insert(tag.clone()) {
            errors.push(format!("meta.toml duplicate tag {tag:?}"));
        }
    }

    if let Some(ref min_cli) = spec.min_cli_version {
        if let Err(err) = SemVer::parse(min_cli) {
            errors.push(format!("meta.toml min_cli_version: {err}"));
        }
    }

    match CivilDate::parse_yyyy_mm_dd(&spec.last_verified_at) {
        Ok(verified) => {
            if verified.days_since(&today) > 1 {
                errors.push(format!(
                    "meta.toml last_verified_at ({verified}) cannot be more than 1 day ahead of UTC today ({today})"
                ));
            }
        }
        Err(err) => errors.push(format!("meta.toml last_verified_at: {err}")),
    }

    if let Some(ref repo_url) = spec.repository_url {
        match Url::parse(repo_url) {
            Ok(parsed) => {
                if parsed.scheme() != "https" {
                    errors.push(format!(
                        "meta.toml repository_url {repo_url:?} must use https://"
                    ));
                }
                if !parsed.username().is_empty() || parsed.password().is_some() {
                    errors.push(format!(
                        "meta.toml repository_url {repo_url:?} must not contain credentials"
                    ));
                }
                if parsed.host_str().is_none_or(str::is_empty) {
                    errors.push(format!(
                        "meta.toml repository_url {repo_url:?} must include a host"
                    ));
                }
            }
            Err(err) => errors.push(format!(
                "meta.toml invalid repository_url {repo_url:?}: {err}"
            )),
        }
    }

    let valid = errors.is_empty();
    let parsed = if valid { Some(spec) } else { None };
    (
        parsed,
        ValidationReport {
            valid,
            errors,
            warnings,
        },
    )
}

/// Evaluates whether a `last_verified_at` date is older than `STALE_AFTER_DAYS` (90 days).
pub fn evaluate_staleness(last_verified_at: &str, today: CivilDate) -> (bool, Option<String>) {
    let Ok(verified) = CivilDate::parse_yyyy_mm_dd(last_verified_at) else {
        return (false, None);
    };
    let age_days = today.days_since(&verified);
    if age_days > STALE_AFTER_DAYS {
        (
            true,
            Some(format!(
                "This preset was last verified {age_days} days ago ({verified}); site UI may have changed."
            )),
        )
    } else {
        (false, None)
    }
}

/// Reads and parses an optional `meta.toml` inside `dir` (returns `None` when missing or invalid).
pub fn read_optional_meta(dir: &Path) -> Option<PresetMetaSpec> {
    let path = dir.join(META_FILE_NAME);
    let raw = fs::read_to_string(&path).ok()?;
    let (spec, _) = validate_meta_toml(&raw, CivilDate::today_utc());
    spec
}

/// Source kind recorded inside `.source.json` for externally installed presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Registry,
    Github,
}

impl SourceKind {
    /// Returns the lowercase wire name of this source kind.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Registry => "registry",
            Self::Github => "github",
        }
    }
}

/// Local provenance record written to `<presets_root>/<name>/.source.json` on install/update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceProvenance {
    pub schema_version: u32,
    pub source_kind: SourceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_path: Option<String>,
    pub remote_name: String,
    pub rev: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_verified_at: Option<String>,
    pub files: BTreeMap<String, String>,
    pub installed_at: String,
}

/// Atomically writes `<dir>/.source.json` with restrictive permissions (`0600` on Unix).
pub fn write_source_provenance(dir: &Path, provenance: &SourceProvenance) -> Result<(), AppError> {
    write_json_atomic(&dir.join(SOURCE_METADATA_FILE), provenance)
}

/// Reads `<dir>/.source.json` if present.
pub fn read_source_provenance(dir: &Path) -> Result<Option<SourceProvenance>, AppError> {
    let path = dir.join(SOURCE_METADATA_FILE);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(AppError::new(
                ErrorCode::PresetInvalid,
                format!("failed to read {}: {err}", path.display()),
            ));
        }
    };
    let parsed: SourceProvenance = serde_json::from_str(&raw).map_err(|err| {
        AppError::new(
            ErrorCode::PresetInvalid,
            format!("invalid {}: {err}", path.display()),
        )
    })?;
    if parsed.schema_version != 1 {
        return Err(AppError::new(
            ErrorCode::PresetInvalid,
            format!(
                "unsupported {} schema_version {}; expected 1",
                path.display(),
                parsed.schema_version
            ),
        ));
    }
    Ok(Some(parsed))
}

/// Compares tracked package files against `.source.json` SHA-256 digests and returns modified/missing entries.
pub fn detect_local_modifications(dir: &Path, provenance: &SourceProvenance) -> Vec<String> {
    let mut diffs = Vec::new();
    for (rel, expected_sha) in &provenance.files {
        let path = dir.join(rel);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(_) => {
                diffs.push(format!("{rel}: missing"));
                continue;
            }
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            diffs.push(format!("{rel}: replaced with non-regular file"));
            continue;
        }
        match fs::read(&path) {
            Ok(bytes) => {
                let actual = sha256_hex(&bytes);
                if actual != *expected_sha {
                    diffs.push(format!("{rel}: modified"));
                }
            }
            Err(err) => diffs.push(format!("{rel}: unreadable ({err})")),
        }
    }
    diffs
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "mb-preset-meta-{label}-{}",
                Uuid::new_v4().simple()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn test_semver_parse_and_compare() {
        let alpha = SemVer::parse("1.0.0-alpha").unwrap();
        let alpha1 = SemVer::parse("1.0.0-alpha.1").unwrap();
        let beta = SemVer::parse("1.0.0-beta").unwrap();
        let release = SemVer::parse("1.0.0").unwrap();
        let with_build = SemVer::parse("1.0.0+build.42").unwrap();
        let next = SemVer::parse("1.0.1").unwrap();

        assert!(alpha < alpha1);
        assert!(alpha1 < beta);
        assert!(beta < release);
        assert_eq!(release, with_build);
        assert!(release < next);
        assert!(SemVer::parse("1.0.0-alpha.2").unwrap() < SemVer::parse("1.0.0-alpha.10").unwrap());

        for invalid in [
            "", "v1.0.0", "V1.0.0", "01.0.0", "1.02.0", "1.0", "1.0.0-", "1.0.0+",
        ] {
            assert!(
                SemVer::parse(invalid).is_err(),
                "expected invalid semver for {invalid:?}"
            );
        }
    }

    #[test]
    fn test_civil_date_and_staleness() {
        let today = CivilDate::parse_yyyy_mm_dd("2026-12-30").unwrap();
        assert!(CivilDate::parse_yyyy_mm_dd("2024-02-29").is_ok());
        assert!(CivilDate::parse_yyyy_mm_dd("2026-02-29").is_err());
        assert!(CivilDate::parse_yyyy_mm_dd("2026-13-01").is_err());
        assert!(CivilDate::parse_yyyy_mm_dd("2026-1-01").is_err());

        // Round-trip epoch math
        let epoch_days = today.days_since_epoch();
        assert_eq!(CivilDate::from_days_since_epoch(epoch_days), today);

        let d90 = CivilDate::from_days_since_epoch(epoch_days - 90).to_string();
        let d91 = CivilDate::from_days_since_epoch(epoch_days - 91).to_string();
        assert!(!evaluate_staleness(&d90, today).0);
        let (stale, msg) = evaluate_staleness(&d91, today);
        assert!(stale);
        assert!(msg.unwrap().contains("91 days ago"));
    }

    #[test]
    fn test_meta_toml_validation() {
        let today = CivilDate::parse_yyyy_mm_dd("2026-12-30").unwrap();
        let valid = r#"
meta_version = 1
version = "1.2.3"
maintainers = ["octocat"]
license = "MIT"
tags = ["docs", "productivity"]
min_cli_version = "0.1.1"
last_verified_at = "2026-12-30"
repository_url = "https://github.com/example/manual-browser-presets"
"#;
        let (spec, rep) = validate_meta_toml(valid, today);
        assert!(spec.is_some());
        assert!(rep.valid);
        assert!(rep.errors.is_empty());

        // Unknown field, bad meta_version, bad license, dup tag, >8 tags, bad handle, future date, bad repo url
        for bad in [
            valid.replace("meta_version = 1", "meta_version = 2"),
            format!("{valid}\nextra = true\n"),
            valid.replace("\"MIT\"", "\"GPL-3.0\""),
            valid.replace("[\"docs\", \"productivity\"]", "[\"docs\", \"docs\"]"),
            valid.replace(
                "[\"docs\", \"productivity\"]",
                "[\"t1\",\"t2\",\"t3\",\"t4\",\"t5\",\"t6\",\"t7\",\"t8\",\"t9\"]",
            ),
            valid.replace("\"octocat\"", "\"-bad\""),
            valid.replace("2026-12-30", "2027-01-02"),
            valid.replace("https://github.com", "http://github.com"),
            valid.replace("https://github.com", "https://user:pass@github.com"),
        ] {
            let (s, r) = validate_meta_toml(&bad, today);
            assert!(s.is_none(), "expected failure for:\n{bad}");
            assert!(!r.valid);
        }

        // Placeholder maintainer warns without failing
        let placeholder = valid.replace("octocat", PLACEHOLDER_MAINTAINER);
        let (s, r) = validate_meta_toml(&placeholder, today);
        assert!(s.is_some());
        assert!(r.valid);
        assert!(
            r.warnings
                .iter()
                .any(|w| w.contains(PLACEHOLDER_MAINTAINER))
        );
    }

    #[test]
    fn test_source_json_roundtrip_and_local_mod_detection() {
        let tmp = TempDir::new("source");
        let preset_toml = b"schema_version = 1\nname = \"demo\"\ndomains = [\"example.com\"]\n";
        let guide_md = b"# demo\n";
        fs::write(tmp.path().join(PRESET_FILE_NAME), preset_toml).unwrap();
        fs::write(tmp.path().join(GUIDE_FILE_NAME), guide_md).unwrap();

        let mut files = BTreeMap::new();
        files.insert(PRESET_FILE_NAME.to_string(), sha256_hex(preset_toml));
        files.insert(GUIDE_FILE_NAME.to_string(), sha256_hex(guide_md));

        let prov = SourceProvenance {
            schema_version: 1,
            source_kind: SourceKind::Registry,
            registry_url: Some("https://presets.manual-browser.dev".to_string()),
            github_repo: Some("litingyes/manual-browser-presets".to_string()),
            github_path: Some("presets/demo".to_string()),
            remote_name: "demo".to_string(),
            rev: "a".repeat(40),
            version: Some("1.0.0".to_string()),
            last_verified_at: Some("2026-12-30".to_string()),
            files,
            installed_at: CivilDate::format_iso_utc_now(),
        };

        write_source_provenance(tmp.path(), &prov).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(tmp.path().join(SOURCE_METADATA_FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let loaded = read_source_provenance(tmp.path()).unwrap().unwrap();
        assert_eq!(loaded, prov);
        assert!(detect_local_modifications(tmp.path(), &loaded).is_empty());

        fs::write(tmp.path().join(GUIDE_FILE_NAME), b"# edited\n").unwrap();
        fs::remove_file(tmp.path().join(PRESET_FILE_NAME)).unwrap();
        let diffs = detect_local_modifications(tmp.path(), &loaded);
        assert_eq!(diffs.len(), 2);
        assert!(diffs.iter().any(|d| d.contains("guide.md: modified")));
        assert!(diffs.iter().any(|d| d.contains("preset.toml: missing")));
    }
}
