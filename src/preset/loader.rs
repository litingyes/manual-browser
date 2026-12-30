use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, ErrorCode};
use crate::preset::matcher::host_matches_pattern;
use crate::preset::schema::{CompiledPreset, PresetName, parse_and_compile_preset};

/// Where a preset was discovered from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresetSource {
    Project,
    User,
}

impl PresetSource {
    /// Returns the lowercase string name of the preset source.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::User => "user",
        }
    }
}

/// Non-fatal diagnostic emitted when auto-matching skips a broken preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetWarning {
    pub code: String,
    pub preset: String,
    pub path: PathBuf,
    pub message: String,
}

/// Result of scanning a preset directory during discovery.
#[derive(Debug, Clone)]
pub struct DiscoveredPresetEntry {
    pub name: String,
    pub source: PresetSource,
    pub dir: PathBuf,
    pub has_guide: bool,
    pub compiled: Option<CompiledPreset>,
    pub error: Option<String>,
}

/// Loaded, compiled preset with file metadata for fail-closed hot-reload.
#[derive(Debug, Clone)]
pub struct LoadedPresetHandle {
    source: PresetSource,
    dir: PathBuf,
    has_guide: bool,
    compiled: CompiledPreset,
    toml_modified: Option<SystemTime>,
    toml_len: u64,
}

impl LoadedPresetHandle {
    /// Returns the validated preset name.
    pub fn name(&self) -> &str {
        self.compiled.name.as_str()
    }

    /// Returns whether this preset came from the project or user-global root.
    pub fn source(&self) -> PresetSource {
        self.source
    }

    /// Returns the preset directory path.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Returns the path to `preset.toml`.
    pub fn toml_path(&self) -> PathBuf {
        self.dir.join("preset.toml")
    }

    /// Returns the path to `guide.md`.
    pub fn guide_path(&self) -> PathBuf {
        self.dir.join("guide.md")
    }

    /// Returns whether `guide.md` existed when the preset was loaded or reloaded.
    pub fn has_guide(&self) -> bool {
        self.has_guide
    }

    /// Returns the compiled preset configuration and rules.
    pub fn compiled(&self) -> &CompiledPreset {
        &self.compiled
    }

    /// Reads the preset's `guide.md` playbook from disk.
    pub fn read_guide(&self) -> Result<String, AppError> {
        let guide_path = self.guide_path();
        fs::read_to_string(&guide_path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                AppError::new(
                    ErrorCode::PresetNotFound,
                    format!(
                        "preset {:?} does not have a guide.md at {}",
                        self.name(),
                        guide_path.display()
                    ),
                )
                .with_hint("Add a guide.md file in the preset directory or inspect preset.toml.")
            } else {
                AppError::new(
                    ErrorCode::DaemonError,
                    format!(
                        "failed to read guide.md for preset {:?} at {}: {err}",
                        self.name(),
                        guide_path.display()
                    ),
                )
                .with_hint("Check file permissions and ensure guide.md is valid UTF-8.")
            }
        })
    }

    /// Reloads `preset.toml` if its `(mtime, len)` changed, failing closed with `ErrorCode::PresetInvalid`.
    pub fn reload_if_changed(&mut self) -> Result<bool, AppError> {
        let toml_path = self.toml_path();
        let (content, modified, len) = read_toml_with_stamp(&toml_path, true)?;

        if modified.is_some() && modified == self.toml_modified && len == self.toml_len {
            return Ok(false);
        }

        let has_guide = self.guide_path().is_file();
        let (compiled, _report) = parse_and_compile_preset(&content, self.name(), has_guide)?;
        self.compiled = compiled;
        self.has_guide = has_guide;
        self.toml_modified = modified;
        self.toml_len = len;
        Ok(true)
    }
}

/// Outcome of auto-matching presets against a target hostname (Decision 2B).
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum AutoMatchResult {
    None {
        warnings: Vec<PresetWarning>,
    },
    Matched {
        handle: LoadedPresetHandle,
        warnings: Vec<PresetWarning>,
    },
    Ambiguous {
        candidates: Vec<String>,
        warnings: Vec<PresetWarning>,
    },
}

/// Walks upward from `cwd` to locate `<repo>/.manual-browser/presets`, excluding both
/// `home.join("presets")` and the OS user's default `~/.manual-browser/presets`.
pub fn find_project_presets_dir(cwd: &Path, home: &Path) -> Option<PathBuf> {
    find_project_presets_dir_with_os_home(cwd, home, dirs::home_dir().as_deref())
}

fn find_project_presets_dir_with_os_home(
    cwd: &Path,
    home: &Path,
    os_home: Option<&Path>,
) -> Option<PathBuf> {
    let user_presets_root = home.join("presets");
    let default_user_presets_root = os_home.map(|dir| dir.join(".manual-browser").join("presets"));
    let start = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());

    for ancestor in start.ancestors() {
        let candidate = ancestor.join(".manual-browser").join("presets");
        if !candidate.is_dir() {
            continue;
        }
        if paths_refer_to_same_dir(&candidate, &user_presets_root) {
            continue;
        }
        if default_user_presets_root
            .as_deref()
            .is_some_and(|default_root| paths_refer_to_same_dir(&candidate, default_root))
        {
            continue;
        }
        return Some(candidate);
    }

    None
}

/// Discovers presets from `project_presets_dir` and `home.join("presets")` with project shadowing user.
pub fn discover_presets(
    project_presets_dir: Option<&Path>,
    home: &Path,
) -> Vec<DiscoveredPresetEntry> {
    let mut seen = HashSet::new();
    let mut entries = Vec::new();

    if let Some(project_dir) = project_presets_dir {
        scan_presets_root(project_dir, PresetSource::Project, &mut seen, &mut entries);
    }

    let user_dir = home.join("presets");
    let same_as_project = project_presets_dir
        .is_some_and(|project_dir| paths_refer_to_same_dir(project_dir, &user_dir));
    if !same_as_project {
        scan_presets_root(&user_dir, PresetSource::User, &mut seen, &mut entries);
    }

    entries.sort_by(|a, b| a.name.cmp(&b.name));
    entries
}

/// Loads a named preset with project-over-user precedence (never falls back to user if project entry exists).
pub fn load_preset_by_name(
    name: &str,
    project_presets_dir: Option<&Path>,
    home: &Path,
) -> Result<LoadedPresetHandle, AppError> {
    let valid_name = PresetName::parse(name)?;

    if let Some(project_dir) = project_presets_dir {
        let candidate = project_dir.join(valid_name.as_str());
        if candidate.exists() {
            return load_preset_from_dir(&candidate, PresetSource::Project);
        }
    }

    let user_candidate = home.join("presets").join(valid_name.as_str());
    if user_candidate.exists() {
        return load_preset_from_dir(&user_candidate, PresetSource::User);
    }

    Err(AppError::new(
        ErrorCode::PresetNotFound,
        format!("preset {:?} not found", valid_name.as_str()),
    )
    .with_hint("Run `manual-browser preset list` to inspect available presets."))
}

/// Returns `true` if `path` exists or is a symlink (including broken symlinks).
pub fn is_symlink_or_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Loads and compiles a preset from a concrete preset directory.
pub fn load_preset_from_dir(
    dir: &Path,
    source: PresetSource,
) -> Result<LoadedPresetHandle, AppError> {
    let dir_name = dir.file_name().and_then(|s| s.to_str()).ok_or_else(|| {
        AppError::new(
            ErrorCode::PresetInvalid,
            format!("invalid preset directory path {}", dir.display()),
        )
    })?;
    let expected_name = PresetName::parse(dir_name)?;

    if !is_symlink_or_exists(dir) {
        return Err(AppError::new(
            ErrorCode::PresetNotFound,
            format!("preset directory {} does not exist", dir.display()),
        ));
    }
    if !dir.is_dir() {
        return Err(AppError::new(
            ErrorCode::PresetInvalid,
            format!("preset path {} is not a directory", dir.display()),
        ));
    }

    let toml_path = dir.join("preset.toml");
    let (content, modified, len) = read_toml_with_stamp(&toml_path, false)?;
    let has_guide = dir.join("guide.md").is_file();
    let (compiled, _report) =
        parse_and_compile_preset(&content, expected_name.as_str(), has_guide)?;

    Ok(LoadedPresetHandle {
        source,
        dir: dir.to_path_buf(),
        has_guide,
        compiled,
        toml_modified: modified,
        toml_len: len,
    })
}

/// Auto-matches presets for `host` (Decision 2B: skips invalid presets with `preset_invalid_skipped` warnings).
pub fn match_presets_for_host(
    host: &str,
    project_presets_dir: Option<&Path>,
    home: &Path,
) -> AutoMatchResult {
    let normalized_host = host.trim().to_ascii_lowercase();
    let entries = discover_presets(project_presets_dir, home);
    let mut warnings = Vec::new();
    let mut matched = Vec::new();

    for entry in entries {
        let Some(compiled) = entry.compiled.as_ref() else {
            warnings.push(PresetWarning {
                code: "preset_invalid_skipped".to_string(),
                preset: entry.name,
                path: entry.dir.join("preset.toml"),
                message: entry.error.unwrap_or_else(|| "invalid preset".to_string()),
            });
            continue;
        };

        if !normalized_host.is_empty()
            && compiled
                .domains
                .iter()
                .any(|pattern| host_matches_pattern(&normalized_host, pattern))
        {
            matched.push(entry);
        }
    }

    match matched.len() {
        0 => AutoMatchResult::None { warnings },
        1 => {
            let winner = matched.into_iter().next().expect("length checked");
            match load_preset_from_dir(&winner.dir, winner.source) {
                Ok(handle) => AutoMatchResult::Matched { handle, warnings },
                Err(err) => {
                    warnings.push(PresetWarning {
                        code: "preset_invalid_skipped".to_string(),
                        preset: winner.name,
                        path: winner.dir.join("preset.toml"),
                        message: err.message,
                    });
                    AutoMatchResult::None { warnings }
                }
            }
        }
        _ => {
            let mut candidates: Vec<String> = matched.into_iter().map(|entry| entry.name).collect();
            candidates.sort();
            AutoMatchResult::Ambiguous {
                candidates,
                warnings,
            }
        }
    }
}

fn scan_presets_root(
    root: &Path,
    source: PresetSource,
    seen: &mut HashSet<String>,
    entries: &mut Vec<DiscoveredPresetEntry>,
) {
    if !root.is_dir() {
        return;
    }

    let Ok(read_dir) = fs::read_dir(root) else {
        return;
    };

    for item in read_dir.flatten() {
        let path = item.path();
        let dir_name = item.file_name().to_string_lossy().into_owned();
        if dir_name.starts_with('.') {
            continue;
        }
        if !path.is_dir() {
            continue;
        }

        if !seen.insert(dir_name.clone()) {
            continue;
        }

        let has_guide = path.join("guide.md").is_file();
        if let Err(err) = PresetName::parse(&dir_name) {
            entries.push(DiscoveredPresetEntry {
                name: dir_name,
                source,
                dir: path,
                has_guide,
                compiled: None,
                error: Some(err.message),
            });
            continue;
        }

        match load_preset_from_dir(&path, source) {
            Ok(handle) => {
                let name = handle.name().to_string();
                let has_guide = handle.has_guide();
                entries.push(DiscoveredPresetEntry {
                    name,
                    source,
                    dir: path,
                    has_guide,
                    compiled: Some(handle.compiled),
                    error: None,
                });
            }
            Err(err) => {
                entries.push(DiscoveredPresetEntry {
                    name: dir_name,
                    source,
                    dir: path,
                    has_guide,
                    compiled: None,
                    error: Some(err.message),
                });
            }
        }
    }
}

fn read_toml_with_stamp(
    toml_path: &Path,
    is_reload: bool,
) -> Result<(String, Option<SystemTime>, u64), AppError> {
    let mut file = fs::File::open(toml_path).map_err(|err| {
        let action = if is_reload { "reload" } else { "load" };
        AppError::new(
            ErrorCode::PresetInvalid,
            format!("failed to {action} {}: {err}", toml_path.display()),
        )
    })?;
    let meta = file.metadata().map_err(|err| {
        AppError::new(
            ErrorCode::PresetInvalid,
            format!("failed to stat {}: {err}", toml_path.display()),
        )
    })?;
    let modified = meta.modified().ok();
    let len = meta.len();
    let mut content = String::new();
    file.read_to_string(&mut content).map_err(|err| {
        AppError::new(
            ErrorCode::PresetInvalid,
            format!("failed to read {}: {err}", toml_path.display()),
        )
    })?;
    Ok((content, modified, len))
}

fn paths_refer_to_same_dir(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use uuid::Uuid;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("mb-preset-loader-{label}-{}", Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_preset_files(root: &Path, name: &str, toml: &str, guide: Option<&str>) -> PathBuf {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("preset.toml"), toml).unwrap();
        if let Some(guide_md) = guide {
            fs::write(dir.join("guide.md"), guide_md).unwrap();
        }
        dir
    }

    fn valid_toml(name: &str, domains: &[&str], description: &str) -> String {
        let domains_toml = domains
            .iter()
            .map(|d| format!("{d:?}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            r#"
schema_version = 1
name = {name:?}
description = {description:?}
domains = [{domains_toml}]
"#
        )
    }

    #[test]
    fn test_find_project_presets_dir_walks_up_and_excludes_home() {
        let tmp = TempDir::new("walk-up");
        let user_os_home = tmp.path().join("user_home");
        let mb_home = user_os_home.join(".manual-browser");
        let user_presets = mb_home.join("presets");
        fs::create_dir_all(&user_presets).unwrap();

        let repo = tmp.path().join("repo");
        let project_presets = repo.join(".manual-browser").join("presets");
        let nested_cwd = repo.join("a").join("b");
        fs::create_dir_all(&project_presets).unwrap();
        fs::create_dir_all(&nested_cwd).unwrap();

        let found = find_project_presets_dir(&nested_cwd, &mb_home);
        assert_eq!(found, Some(project_presets));

        let home_sub = user_os_home.join("sub");
        fs::create_dir_all(&home_sub).unwrap();
        let found_in_home = find_project_presets_dir(&home_sub, &mb_home);
        assert_eq!(found_in_home, None);
    }

    #[test]
    fn test_find_project_presets_dir_excludes_os_home_when_manual_browser_home_overridden() {
        let tmp = TempDir::new("walk-up-os-home");
        let fake_os_home = tmp.path().join("os_home");
        let os_user_presets = fake_os_home.join(".manual-browser").join("presets");
        let custom_home = tmp.path().join("custom_mb_home");
        let custom_user_presets = custom_home.join("presets");
        let repo_dir = fake_os_home.join("work").join("repo");
        let nested_no_project = repo_dir.join("sub");
        fs::create_dir_all(&os_user_presets).unwrap();
        fs::create_dir_all(&custom_user_presets).unwrap();
        fs::create_dir_all(&nested_no_project).unwrap();

        let found_none = find_project_presets_dir_with_os_home(
            &nested_no_project,
            &custom_home,
            Some(&fake_os_home),
        );
        assert_eq!(found_none, None);

        let repo_presets = repo_dir.join(".manual-browser").join("presets");
        fs::create_dir_all(&repo_presets).unwrap();
        let found_repo = find_project_presets_dir_with_os_home(
            &nested_no_project,
            &custom_home,
            Some(&fake_os_home),
        );
        assert_eq!(found_repo, Some(repo_presets));

        let alt_root = tmp.path().join("alt");
        let alt_home = alt_root.join(".manual-browser");
        let alt_sub = alt_root.join("sub");
        fs::create_dir_all(alt_home.join("presets")).unwrap();
        fs::create_dir_all(&alt_sub).unwrap();
        let found_alt =
            find_project_presets_dir_with_os_home(&alt_sub, &alt_home, Some(&fake_os_home));
        assert_eq!(found_alt, None);
    }

    #[test]
    fn test_project_shadows_user_even_when_project_invalid() {
        let tmp = TempDir::new("shadowing");
        let mb_home = tmp.path().join("mb-home");
        let user_presets = mb_home.join("presets");
        let project_presets = tmp
            .path()
            .join("repo")
            .join(".manual-browser")
            .join("presets");
        fs::create_dir_all(&user_presets).unwrap();
        fs::create_dir_all(&project_presets).unwrap();

        write_preset_files(
            &user_presets,
            "google-flow",
            &valid_toml("google-flow", &["flow.google.com"], "user preset"),
            Some("# User Guide\n"),
        );
        let project_dir = write_preset_files(
            &project_presets,
            "google-flow",
            &valid_toml("google-flow", &["flow.google.com"], "project preset"),
            Some("# Project Guide\n"),
        );

        let loaded = load_preset_by_name("google-flow", Some(&project_presets), &mb_home).unwrap();
        assert_eq!(loaded.source(), PresetSource::Project);
        assert_eq!(loaded.compiled().description, "project preset");
        assert_eq!(loaded.dir(), project_dir);
        assert_eq!(loaded.read_guide().unwrap(), "# Project Guide\n");

        // Now break the project preset.toml; must fail with PresetInvalid and NOT fall back to user.
        fs::write(project_dir.join("preset.toml"), "not = [valid toml").unwrap();

        let err = load_preset_by_name("google-flow", Some(&project_presets), &mb_home).unwrap_err();
        assert_eq!(err.code, ErrorCode::PresetInvalid);

        match match_presets_for_host("flow.google.com", Some(&project_presets), &mb_home) {
            AutoMatchResult::None { warnings } => {
                assert_eq!(warnings.len(), 1);
                assert_eq!(warnings[0].code, "preset_invalid_skipped");
                assert_eq!(warnings[0].preset, "google-flow");
            }
            other => panic!("expected AutoMatchResult::None, got {other:?}"),
        }
    }

    #[test]
    fn test_auto_match_skips_unrelated_broken_preset_with_warning() {
        let tmp = TempDir::new("skip-broken");
        let mb_home = tmp.path().join("mb-home");
        let user_presets = mb_home.join("presets");
        fs::create_dir_all(&user_presets).unwrap();

        write_preset_files(
            &user_presets,
            "google-flow",
            &valid_toml("google-flow", &["flow.google.com"], "valid flow"),
            None,
        );
        write_preset_files(&user_presets, "wip-draft", "broken = [toml", None);

        match match_presets_for_host("flow.google.com", None, &mb_home) {
            AutoMatchResult::Matched { handle, warnings } => {
                assert_eq!(handle.name(), "google-flow");
                assert_eq!(handle.source(), PresetSource::User);
                assert!(!handle.has_guide());
                let guide_err = handle.read_guide().unwrap_err();
                assert_eq!(guide_err.code, ErrorCode::PresetNotFound);
                assert_eq!(warnings.len(), 1);
                assert_eq!(warnings[0].code, "preset_invalid_skipped");
                assert_eq!(warnings[0].preset, "wip-draft");
            }
            other => panic!("expected AutoMatchResult::Matched, got {other:?}"),
        }
    }

    #[test]
    fn test_auto_match_ambiguous_returns_sorted_candidates() {
        let tmp = TempDir::new("ambiguous");
        let mb_home = tmp.path().join("mb-home");
        let user_presets = mb_home.join("presets");
        let project_presets = tmp
            .path()
            .join("repo")
            .join(".manual-browser")
            .join("presets");
        fs::create_dir_all(&user_presets).unwrap();
        fs::create_dir_all(&project_presets).unwrap();

        write_preset_files(
            &user_presets,
            "zeta-flow",
            &valid_toml("zeta-flow", &["*.google.com"], "wildcard"),
            None,
        );
        write_preset_files(
            &project_presets,
            "alpha-flow",
            &valid_toml("alpha-flow", &["flow.google.com"], "exact"),
            None,
        );

        match match_presets_for_host("flow.google.com", Some(&project_presets), &mb_home) {
            AutoMatchResult::Ambiguous {
                candidates,
                warnings,
            } => {
                assert_eq!(candidates, vec!["alpha-flow", "zeta-flow"]);
                assert!(warnings.is_empty());
            }
            other => panic!("expected AutoMatchResult::Ambiguous, got {other:?}"),
        }
    }

    #[test]
    fn test_hot_reload_updates_valid_and_fails_closed_on_broken() {
        let tmp = TempDir::new("hot-reload");
        let mb_home = tmp.path().join("mb-home");
        let user_presets = mb_home.join("presets");
        fs::create_dir_all(&user_presets).unwrap();

        let dir = write_preset_files(
            &user_presets,
            "google-flow",
            &valid_toml("google-flow", &["flow.google.com"], "v1"),
            None,
        );

        let mut handle = load_preset_from_dir(&dir, PresetSource::User).unwrap();
        assert_eq!(handle.compiled().description, "v1");
        assert!(!handle.reload_if_changed().unwrap());

        let toml_path = handle.toml_path();
        let v2 = valid_toml(
            "google-flow",
            &["flow.google.com"],
            "v2 updated description",
        );
        fs::write(&toml_path, &v2).unwrap();
        let future_time = SystemTime::now() + Duration::from_secs(5);
        fs::OpenOptions::new()
            .write(true)
            .open(&toml_path)
            .unwrap()
            .set_modified(future_time)
            .unwrap();

        assert!(handle.reload_if_changed().unwrap());
        assert_eq!(handle.compiled().description, "v2 updated description");

        // Corrupt preset.toml -> must fail closed with PresetInvalid.
        fs::write(&toml_path, "broken = [").unwrap();
        let future_time2 = future_time + Duration::from_secs(5);
        fs::OpenOptions::new()
            .write(true)
            .open(&toml_path)
            .unwrap()
            .set_modified(future_time2)
            .unwrap();

        let err = handle.reload_if_changed().unwrap_err();
        assert_eq!(err.code, ErrorCode::PresetInvalid);
        // Existing compiled preset remains intact and subsequent reload still fails closed.
        assert_eq!(handle.compiled().description, "v2 updated description");
        let err2 = handle.reload_if_changed().unwrap_err();
        assert_eq!(err2.code, ErrorCode::PresetInvalid);
    }

    #[test]
    fn test_discover_ignores_non_directories_and_flags_invalid_dir_names() {
        let tmp = TempDir::new("discover-edge");
        let mb_home = tmp.path().join("mb-home");
        let user_presets = mb_home.join("presets");
        fs::create_dir_all(&user_presets).unwrap();

        fs::write(user_presets.join("README.md"), "not a preset").unwrap();
        fs::create_dir_all(user_presets.join("BadName")).unwrap();
        write_preset_files(
            &user_presets,
            "alpha",
            &valid_toml("alpha", &["alpha.example.com"], "alpha"),
            None,
        );

        let entries = discover_presets(None, &mb_home);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "BadName");
        assert!(entries[0].compiled.is_none());
        assert!(entries[0].error.is_some());
        assert_eq!(entries[1].name, "alpha");
        assert!(entries[1].compiled.is_some());
        assert!(entries[1].error.is_none());
    }

    #[test]
    fn test_scan_ignores_dot_and_temp_dirs_and_detects_broken_symlink() {
        let tmp = TempDir::new("hidden-symlink");
        let mb_home = tmp.path().join("mb-home");
        let user_presets = mb_home.join("presets");
        fs::create_dir_all(&user_presets).unwrap();

        fs::create_dir_all(user_presets.join(".tmp-install-abc123")).unwrap();
        fs::create_dir_all(user_presets.join(".tmp-backup-def456")).unwrap();
        fs::create_dir_all(user_presets.join(".hidden")).unwrap();
        write_preset_files(
            &user_presets,
            "valid-site",
            &valid_toml("valid-site", &["valid.example.com"], "valid"),
            None,
        );

        let entries = discover_presets(None, &mb_home);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "valid-site");

        #[cfg(unix)]
        {
            let broken_link = user_presets.join("dangling");
            std::os::unix::fs::symlink(tmp.path().join("does-not-exist"), &broken_link).unwrap();
            assert!(!broken_link.exists());
            assert!(is_symlink_or_exists(&broken_link));
        }
    }
}
