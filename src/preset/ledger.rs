use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::ConnectionMode;
use crate::daemon::ipc::{self, LockFileGuard};
use crate::error::{AppError, ErrorCode};
use crate::launcher::resolve_profile_dir;
use crate::preset::schema::{BudgetConfig, CompiledActionRule, MinIntervalBehavior};

const LEDGER_SCHEMA_VERSION: u32 = 1;
const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 3_600_000;
const DAY_MS: u64 = 86_400_000;
const LEDGER_LOCK_TIMEOUT: Duration = Duration::from_secs(5);

static IN_PROCESS_LEDGER_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();

/// Deterministic scope hash isolating rolling budget ledgers per browser connection mode.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LedgerScope(String);

impl LedgerScope {
    /// Computes the persistence scope for `mode`, returning `None` for [`ConnectionMode::Isolated`].
    pub fn from_connection_mode(home: &Path, mode: &ConnectionMode) -> Option<Self> {
        let mut key = Vec::new();
        match mode {
            ConnectionMode::Isolated => return None,
            ConnectionMode::DefaultReuse => key.extend_from_slice(b"default-reuse"),
            ConnectionMode::Profile(profile_arg) => {
                key.extend_from_slice(b"profile\0");
                let canonical = canonicalize_profile_path(home, profile_arg);
                #[cfg(unix)]
                {
                    use std::os::unix::ffi::OsStrExt;
                    key.extend_from_slice(canonical.as_os_str().as_bytes());
                }
                #[cfg(not(unix))]
                {
                    key.extend_from_slice(canonical.to_string_lossy().as_bytes());
                }
            }
            ConnectionMode::Cdp(endpoint) => {
                key.extend_from_slice(b"cdp\0");
                key.extend_from_slice(endpoint.trim().as_bytes());
            }
        }
        Some(Self(format!("{:016x}", ipc::fnv1a_64(&key))))
    }

    /// Returns the lowercase hex scope hash string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Snapshot of rolling write and per-rule usage computed from a ledger at `now_ms`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerUsage {
    pub writes_last_min: usize,
    pub writes_last_hour: usize,
    pub last_write_ms: Option<u64>,
    pub rule_last_ms: HashMap<String, u64>,
    pub rule_last_hour: HashMap<String, usize>,
}

/// Enforcement decision returned by [`PresetLedger::check_budget_and_rules`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerCheckOutcome {
    Allowed,
    MinIntervalWait {
        remaining_ms: u64,
    },
    RateLimited {
        scope: String,
        rule_id: Option<String>,
        retry_after_ms: u64,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedLedger {
    schema_version: u32,
    writes: Vec<u64>,
    rules: HashMap<String, Vec<u64>>,
}

impl Default for PersistedLedger {
    fn default() -> Self {
        Self {
            schema_version: LEDGER_SCHEMA_VERSION,
            writes: Vec::new(),
            rules: HashMap::new(),
        }
    }
}

/// Cross-process locked rolling budget and action-rule cooldown ledger.
#[derive(Debug, Clone)]
pub struct PresetLedger {
    ledger_path: Option<PathBuf>,
    in_memory: PersistedLedger,
}

impl PresetLedger {
    /// Creates a ledger scoped to `(home, preset_name, mode)`.
    ///
    /// When `persist_windows` is `false` or `mode` is [`ConnectionMode::Isolated`],
    /// state remains purely in-memory with zero filesystem writes.
    pub fn new(
        home: &Path,
        preset_name: &str,
        mode: &ConnectionMode,
        persist_windows: bool,
    ) -> Self {
        let ledger_path = compute_ledger_path(home, preset_name, mode, persist_windows);

        Self {
            ledger_path,
            in_memory: PersistedLedger::default(),
        }
    }

    /// Rebinds ledger persistence when `budget.persist_windows` changes without dropping history.
    pub(crate) fn rebind_persistence(
        &mut self,
        home: &Path,
        preset_name: &str,
        mode: &ConnectionMode,
        persist_windows: bool,
    ) -> Result<(), AppError> {
        let next_path = compute_ledger_path(home, preset_name, mode, persist_windows);
        if self.ledger_path == next_path {
            return Ok(());
        }

        match (self.ledger_path.clone(), next_path) {
            (None, None) => Ok(()),
            (Some(_), None) => {
                let snapshot = self.with_read_state(|state| Ok(state.clone()))?;
                self.in_memory = snapshot;
                self.ledger_path = None;
                Ok(())
            }
            (None, Some(new_path)) => {
                if self.in_memory.writes.is_empty() && self.in_memory.rules.is_empty() {
                    self.ledger_path = Some(new_path);
                    return Ok(());
                }
                ensure_ledger_parent_dirs(&new_path)?;
                let lock_path = ledger_lock_path(&new_path);
                let merged = with_ledger_lock(&lock_path, false, || {
                    let disk = read_disk_state_locked(&new_path)?;
                    let merged = merge_persisted_ledgers(&disk, &self.in_memory);
                    if merged != disk {
                        ipc::write_json_atomic(&new_path, &merged)?;
                    }
                    Ok(merged)
                })?;
                self.in_memory = merged;
                self.ledger_path = Some(new_path);
                Ok(())
            }
            (Some(_), Some(new_path)) => {
                self.ledger_path = Some(new_path);
                Ok(())
            }
        }
    }

    /// Returns the persisted ledger JSON path, or `None` when in-memory only.
    pub fn ledger_path(&self) -> Option<&Path> {
        self.ledger_path.as_deref()
    }

    /// Computes rolling usage counts and most-recent timestamps as of `now_ms`.
    pub fn read_usage(&self, now_ms: u64) -> Result<LedgerUsage, AppError> {
        self.with_read_state(|state| Ok(compute_usage(state, now_ms)))
    }

    /// Records a write event and any matched cooldown rule IDs, pruning entries older than 24h.
    pub fn record_write(
        &mut self,
        now_ms: u64,
        matched_cooldown_rule_ids: &[String],
    ) -> Result<(), AppError> {
        let Some(path) = self.ledger_path.clone() else {
            append_event(&mut self.in_memory, now_ms, matched_cooldown_rule_ids);
            return Ok(());
        };

        ensure_ledger_parent_dirs(&path)?;
        let lock_path = ledger_lock_path(&path);
        let updated = with_ledger_lock(&lock_path, false, || {
            let mut state = read_disk_state_locked(&path)?;
            append_event(&mut state, now_ms, matched_cooldown_rule_ids);
            ipc::write_json_atomic(&path, &state)?;
            Ok(state)
        })?;
        self.in_memory = updated;
        Ok(())
    }

    /// Evaluates hard cooldown/rate-limit rules and `min_write_interval_ms` against fresh state.
    pub fn check_budget_and_rules(
        &self,
        now_ms: u64,
        budget: &BudgetConfig,
        matched_cooldown_rules: &[&CompiledActionRule],
    ) -> Result<LedgerCheckOutcome, AppError> {
        self.with_read_state(|state| {
            Ok(evaluate_limits(
                state,
                now_ms,
                budget,
                matched_cooldown_rules,
            ))
        })
    }

    fn with_read_state<T>(
        &self,
        f: impl FnOnce(&PersistedLedger) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        let Some(path) = &self.ledger_path else {
            return f(&self.in_memory);
        };

        let lock_path = ledger_lock_path(path);
        if !path_exists_or_error(path)? && !path_exists_or_error(&lock_path)? {
            return f(&PersistedLedger::default());
        }

        with_ledger_lock(&lock_path, true, || {
            let state = read_disk_state_locked(path)?;
            f(&state)
        })
    }
}

fn canonicalize_profile_path(home: &Path, profile_arg: &str) -> PathBuf {
    let resolved = resolve_profile_dir(home, profile_arg);
    if let Ok(canonical) = std::fs::canonicalize(&resolved) {
        return canonical;
    }
    let abs = if resolved.is_absolute() {
        resolved
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(resolved)
    } else {
        resolved
    };

    // Walk up to the longest existing ancestor so symlinks (e.g. /var -> /private/var or a
    // symlinked MANUAL_BROWSER_HOME) resolve identically before and after profile creation.
    let components: Vec<Component<'_>> = abs.components().collect();
    let mut split = components.len();
    let base = loop {
        if split == 0 {
            break normalize_components(components.iter().copied());
        }
        let prefix: PathBuf = components[..split].iter().collect();
        if let Ok(canon) = std::fs::canonicalize(&prefix) {
            break canon;
        }
        split -= 1;
    };
    normalize_components(base.components().chain(components[split..].iter().copied()))
}

fn normalize_components<'a>(components: impl Iterator<Item = Component<'a>>) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in components {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn compute_ledger_path(
    home: &Path,
    preset_name: &str,
    mode: &ConnectionMode,
    persist_windows: bool,
) -> Option<PathBuf> {
    if persist_windows {
        LedgerScope::from_connection_mode(home, mode).map(|scope| {
            home.join("state")
                .join("presets")
                .join(format!("{preset_name}--{}.json", scope.as_str()))
        })
    } else {
        None
    }
}

fn merge_persisted_ledgers(disk: &PersistedLedger, mem: &PersistedLedger) -> PersistedLedger {
    let writes = merge_timestamp_lists(&disk.writes, &mem.writes);
    let mut rules: HashMap<String, Vec<u64>> = HashMap::new();
    let all_keys: HashSet<&String> = disk.rules.keys().chain(mem.rules.keys()).collect();
    for key in all_keys {
        let a = disk.rules.get(key).map(Vec::as_slice).unwrap_or(&[]);
        let b = mem.rules.get(key).map(Vec::as_slice).unwrap_or(&[]);
        let merged = merge_timestamp_lists(a, b);
        if !merged.is_empty() {
            rules.insert(key.clone(), merged);
        }
    }
    PersistedLedger {
        schema_version: LEDGER_SCHEMA_VERSION,
        writes,
        rules,
    }
}

fn merge_timestamp_lists(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut sa = a.to_vec();
    let mut sb = b.to_vec();
    sa.sort_unstable();
    sb.sort_unstable();

    let mut out = Vec::with_capacity(sa.len() + sb.len());
    let (mut i, mut j) = (0usize, 0usize);
    while i < sa.len() && j < sb.len() {
        match sa[i].cmp(&sb[j]) {
            std::cmp::Ordering::Less => {
                out.push(sa[i]);
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                out.push(sb[j]);
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                // Multiset max prevents double-counting across true -> false -> true transitions
                // while preserving legitimate duplicate timestamps added in memory.
                out.push(sa[i]);
                i += 1;
                j += 1;
            }
        }
    }
    out.extend_from_slice(&sa[i..]);
    out.extend_from_slice(&sb[j..]);
    out
}

fn ledger_lock_path(ledger_path: &Path) -> PathBuf {
    let mut name = ledger_path.as_os_str().to_os_string();
    name.push(".lock");
    PathBuf::from(name)
}

fn ensure_ledger_parent_dirs(ledger_path: &Path) -> Result<(), AppError> {
    let parent = ledger_path.parent().ok_or_else(|| {
        AppError::new(
            ErrorCode::DaemonError,
            format!(
                "preset ledger path has no parent directory: {}",
                ledger_path.display()
            ),
        )
    })?;
    if let Some(grandparent) = parent.parent() {
        if grandparent.file_name().is_some_and(|n| n == "state") {
            ipc::ensure_private_dir(grandparent, "preset state directory")?;
        }
    }
    ipc::ensure_private_dir(parent, "preset ledger directory")
}

fn in_process_ledger_lock(lock_path: &Path) -> Arc<Mutex<()>> {
    let key = match (lock_path.parent(), lock_path.file_name()) {
        (Some(parent), Some(name)) => std::fs::canonicalize(parent)
            .map(|canon_parent| canon_parent.join(name))
            .unwrap_or_else(|_| lock_path.to_path_buf()),
        _ => lock_path.to_path_buf(),
    };
    let map = IN_PROCESS_LEDGER_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(guard.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
}

fn with_ledger_lock<T>(
    lock_path: &Path,
    shared: bool,
    f: impl FnOnce() -> Result<T, AppError>,
) -> Result<T, AppError> {
    let proc_mutex = in_process_ledger_lock(lock_path);
    let _proc_guard = proc_mutex.lock().unwrap_or_else(|e| e.into_inner());
    let _file_guard = LockFileGuard::acquire_blocking(
        lock_path,
        shared,
        LEDGER_LOCK_TIMEOUT,
        "preset ledger lock",
    )?;
    let result = f();
    // Drop `_file_guard` before `_proc_guard` so the OS lock clears before waking local waiters.
    drop(_file_guard);
    result
}

fn path_exists_or_error(path: &Path) -> Result<bool, AppError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(AppError::new(
            ErrorCode::DaemonError,
            format!("failed to stat preset ledger {}: {err}", path.display()),
        )),
    }
}

fn read_disk_state_locked(path: &Path) -> Result<PersistedLedger, AppError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(PersistedLedger::default());
        }
        Err(err) => {
            return Err(AppError::new(
                ErrorCode::DaemonError,
                format!("failed to read preset ledger {}: {err}", path.display()),
            ));
        }
    };

    let state: PersistedLedger = serde_json::from_slice(&bytes)
        .map_err(|err| corrupt_ledger_error(path, format!("invalid JSON: {err}")))?;
    if state.schema_version != LEDGER_SCHEMA_VERSION {
        return Err(corrupt_ledger_error(
            path,
            format!(
                "unsupported schema_version {} (expected {LEDGER_SCHEMA_VERSION})",
                state.schema_version
            ),
        ));
    }
    Ok(state)
}

fn corrupt_ledger_error(path: &Path, reason: String) -> AppError {
    AppError::new(
        ErrorCode::DaemonError,
        format!("corrupt preset ledger {}: {reason}", path.display()),
    )
    .with_hint(format!(
        "Inspect or remove {} to reset rolling budget windows.",
        path.display()
    ))
}

fn append_event(state: &mut PersistedLedger, now_ms: u64, matched_cooldown_rule_ids: &[String]) {
    state.schema_version = LEDGER_SCHEMA_VERSION;
    state
        .writes
        .retain(|&ts| now_ms.saturating_sub(ts) < DAY_MS);
    state.writes.push(now_ms);

    for timestamps in state.rules.values_mut() {
        timestamps.retain(|&ts| now_ms.saturating_sub(ts) < DAY_MS);
    }
    state.rules.retain(|_, timestamps| !timestamps.is_empty());

    let mut seen = HashSet::with_capacity(matched_cooldown_rule_ids.len());
    for rule_id in matched_cooldown_rule_ids {
        if seen.insert(rule_id.as_str()) {
            state.rules.entry(rule_id.clone()).or_default().push(now_ms);
        }
    }
}

fn compute_usage(state: &PersistedLedger, now_ms: u64) -> LedgerUsage {
    let mut writes_last_min = 0usize;
    let mut writes_last_hour = 0usize;
    let mut last_write_ms: Option<u64> = None;

    for &ts in &state.writes {
        let elapsed = now_ms.saturating_sub(ts);
        if elapsed < DAY_MS {
            last_write_ms = Some(last_write_ms.map_or(ts, |cur| cur.max(ts)));
            if elapsed < HOUR_MS {
                writes_last_hour += 1;
                if elapsed < MINUTE_MS {
                    writes_last_min += 1;
                }
            }
        }
    }

    let mut rule_last_ms = HashMap::new();
    let mut rule_last_hour = HashMap::new();
    for (rule_id, timestamps) in &state.rules {
        let mut last_ms: Option<u64> = None;
        let mut hour_count = 0usize;
        for &ts in timestamps {
            let elapsed = now_ms.saturating_sub(ts);
            if elapsed < DAY_MS {
                last_ms = Some(last_ms.map_or(ts, |cur| cur.max(ts)));
                if elapsed < HOUR_MS {
                    hour_count += 1;
                }
            }
        }
        if let Some(ts) = last_ms {
            rule_last_ms.insert(rule_id.clone(), ts);
        }
        if hour_count > 0 {
            rule_last_hour.insert(rule_id.clone(), hour_count);
        }
    }

    LedgerUsage {
        writes_last_min,
        writes_last_hour,
        last_write_ms,
        rule_last_ms,
        rule_last_hour,
    }
}

fn evaluate_limits(
    state: &PersistedLedger,
    now_ms: u64,
    budget: &BudgetConfig,
    matched_cooldown_rules: &[&CompiledActionRule],
) -> LedgerCheckOutcome {
    for rule in matched_cooldown_rules {
        let timestamps = state.rules.get(&rule.id).map(Vec::as_slice).unwrap_or(&[]);

        if let Some(min_secs) = rule.min_interval_secs {
            if min_secs > 0 {
                let min_ms = min_secs.saturating_mul(1_000);
                if let Some(remaining_ms) = interval_remaining_ms(timestamps, now_ms, min_ms) {
                    let message = rule
                        .message
                        .as_deref()
                        .filter(|m| !m.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            format!(
                                "action rule '{}' is on cooldown; retry in {remaining_ms}ms",
                                rule.id
                            )
                        });
                    return LedgerCheckOutcome::RateLimited {
                        scope: "rule_cooldown".to_string(),
                        rule_id: Some(rule.id.clone()),
                        retry_after_ms: remaining_ms,
                        message,
                    };
                }
            }
        }

        if let Some(max_per_hour) = rule.max_per_hour {
            if let Some(retry_after_ms) =
                rolling_retry_after_ms(timestamps, now_ms, HOUR_MS, max_per_hour)
            {
                let message = rule
                    .message
                    .as_deref()
                    .filter(|m| !m.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        format!(
                            "action rule '{}' exceeded hourly limit ({max_per_hour}); retry in {retry_after_ms}ms",
                            rule.id
                        )
                    });
                return LedgerCheckOutcome::RateLimited {
                    scope: "rule_hourly".to_string(),
                    rule_id: Some(rule.id.clone()),
                    retry_after_ms,
                    message,
                };
            }
        }
    }

    if let Some(max_per_min) = budget.max_writes_per_minute {
        if let Some(retry_after_ms) =
            rolling_retry_after_ms(&state.writes, now_ms, MINUTE_MS, max_per_min)
        {
            return LedgerCheckOutcome::RateLimited {
                scope: "budget_per_minute".to_string(),
                rule_id: None,
                retry_after_ms,
                message: format!(
                    "write budget exceeded {max_per_min} writes/minute; retry in {retry_after_ms}ms"
                ),
            };
        }
    }

    if let Some(max_per_hour) = budget.max_writes_per_hour {
        if let Some(retry_after_ms) =
            rolling_retry_after_ms(&state.writes, now_ms, HOUR_MS, max_per_hour)
        {
            return LedgerCheckOutcome::RateLimited {
                scope: "budget_per_hour".to_string(),
                rule_id: None,
                retry_after_ms,
                message: format!(
                    "write budget exceeded {max_per_hour} writes/hour; retry in {retry_after_ms}ms"
                ),
            };
        }
    }

    if let Some(min_ms) = budget.min_write_interval_ms {
        if min_ms > 0 {
            if let Some(remaining_ms) = interval_remaining_ms(&state.writes, now_ms, min_ms) {
                return match budget.on_min_interval {
                    MinIntervalBehavior::Sleep => {
                        LedgerCheckOutcome::MinIntervalWait { remaining_ms }
                    }
                    MinIntervalBehavior::Reject => LedgerCheckOutcome::RateLimited {
                        scope: "budget_min_interval".to_string(),
                        rule_id: None,
                        retry_after_ms: remaining_ms,
                        message: format!(
                            "minimum write interval ({min_ms}ms) not elapsed; retry in {remaining_ms}ms"
                        ),
                    },
                };
            }
        }
    }

    LedgerCheckOutcome::Allowed
}

fn interval_remaining_ms(timestamps: &[u64], now_ms: u64, min_ms: u64) -> Option<u64> {
    let last_ms = timestamps
        .iter()
        .copied()
        .filter(|&ts| now_ms.saturating_sub(ts) < DAY_MS)
        .max()?;
    let unlock_ms = last_ms.saturating_add(min_ms);
    if unlock_ms > now_ms {
        Some(unlock_ms - now_ms)
    } else {
        None
    }
}

fn rolling_retry_after_ms(
    timestamps: &[u64],
    now_ms: u64,
    window_ms: u64,
    limit: u32,
) -> Option<u64> {
    let mut active: Vec<u64> = timestamps
        .iter()
        .copied()
        .filter(|&ts| now_ms.saturating_sub(ts) < window_ms)
        .collect();
    let limit_usize = limit as usize;
    if active.len() < limit_usize {
        return None;
    }
    if limit_usize == 0 {
        return Some(window_ms);
    }
    active.sort_unstable();
    let blocking_ts = active[active.len() - limit_usize];
    Some(blocking_ts.saturating_add(window_ms).saturating_sub(now_ms))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::{Arc, Barrier};

    use uuid::Uuid;

    use super::*;
    use crate::preset::schema::parse_and_compile_preset;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(prefix: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4().simple()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sample_rule(
        id: &str,
        min_interval_secs: Option<u64>,
        max_per_hour: Option<u32>,
        message: Option<&str>,
    ) -> CompiledActionRule {
        let mut toml = format!(
            r#"
schema_version = 1
name = "demo"
domains = ["example.com"]

[[action_rules]]
id = "{id}"
match_role = ["button"]
mode = "cooldown"
"#
        );
        if let Some(secs) = min_interval_secs {
            toml.push_str(&format!("min_interval_secs = {secs}\n"));
        }
        if let Some(max) = max_per_hour {
            toml.push_str(&format!("max_per_hour = {max}\n"));
        }
        if let Some(msg) = message {
            toml.push_str(&format!("message = {msg:?}\n"));
        }
        let (compiled, _) = parse_and_compile_preset(&toml, "demo", true).unwrap();
        compiled.action_rules.into_iter().next().unwrap()
    }

    #[test]
    fn test_ledger_scope_separates_profiles_and_skips_isolated() {
        let dir = TestDir::new("mb-ledger-scope");
        let home = dir.path();

        assert!(LedgerScope::from_connection_mode(home, &ConnectionMode::Isolated).is_none());

        let default_scope =
            LedgerScope::from_connection_mode(home, &ConnectionMode::DefaultReuse).unwrap();
        let work_scope =
            LedgerScope::from_connection_mode(home, &ConnectionMode::Profile("work".to_string()))
                .unwrap();
        let work_abs = home.join("profiles").join("work");
        let work_abs_scope = LedgerScope::from_connection_mode(
            home,
            &ConnectionMode::Profile(work_abs.to_string_lossy().into_owned()),
        )
        .unwrap();
        let personal_scope = LedgerScope::from_connection_mode(
            home,
            &ConnectionMode::Profile("personal".to_string()),
        )
        .unwrap();
        let cdp_scope =
            LedgerScope::from_connection_mode(home, &ConnectionMode::Cdp("9222".to_string()))
                .unwrap();

        assert_eq!(work_scope, work_abs_scope);
        assert_eq!(default_scope.as_str().len(), 16);
        assert!(
            default_scope
                .as_str()
                .chars()
                .all(|c| c.is_ascii_hexdigit())
        );

        let all = [
            default_scope.as_str(),
            work_scope.as_str(),
            personal_scope.as_str(),
            cdp_scope.as_str(),
        ];
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                assert_ne!(
                    all[i], all[j],
                    "expected distinct hashes for index {i} vs {j}"
                );
            }
        }
    }

    #[test]
    fn test_ledger_scope_stable_across_profile_creation_symlinks_and_parent_dir() {
        let dir = TestDir::new("mb-ledger-scope-canon");
        let real_home = dir.path().join("real-home");
        std::fs::create_dir_all(&real_home).unwrap();

        #[cfg(unix)]
        let home_alias = {
            let link = dir.path().join("home-link");
            std::os::unix::fs::symlink(&real_home, &link).unwrap();
            link
        };
        #[cfg(not(unix))]
        let home_alias = real_home.clone();

        let alias_abs_parent_dir = home_alias
            .join("profiles")
            .join("sub")
            .join("..")
            .join("work");
        let alias_abs_str = alias_abs_parent_dir.to_string_lossy().into_owned();

        // Capture scopes BEFORE profiles/sub and profiles/work exist on disk.
        let before_real = LedgerScope::from_connection_mode(
            &real_home,
            &ConnectionMode::Profile("work".to_string()),
        )
        .unwrap();
        let before_alias = LedgerScope::from_connection_mode(
            &home_alias,
            &ConnectionMode::Profile("work".to_string()),
        )
        .unwrap();
        let before_parent_dir = LedgerScope::from_connection_mode(
            &home_alias,
            &ConnectionMode::Profile(alias_abs_str.clone()),
        )
        .unwrap();

        assert_eq!(before_real, before_alias);
        assert_eq!(before_real, before_parent_dir);

        // Create profiles/sub and profiles/work so fs::canonicalize now succeeds end-to-end.
        std::fs::create_dir_all(real_home.join("profiles").join("sub")).unwrap();
        std::fs::create_dir_all(real_home.join("profiles").join("work")).unwrap();

        let after_real = LedgerScope::from_connection_mode(
            &real_home,
            &ConnectionMode::Profile("work".to_string()),
        )
        .unwrap();
        let after_alias = LedgerScope::from_connection_mode(
            &home_alias,
            &ConnectionMode::Profile("work".to_string()),
        )
        .unwrap();
        let after_parent_dir =
            LedgerScope::from_connection_mode(&home_alias, &ConnectionMode::Profile(alias_abs_str))
                .unwrap();

        assert_eq!(before_real, after_real);
        assert_eq!(before_real, after_alias);
        assert_eq!(before_real, after_parent_dir);
    }

    #[test]
    fn test_ledger_persists_both_budget_and_action_rules_and_prunes_24h() {
        let dir = TestDir::new("mb-ledger-persist");
        let home = dir.path();
        let mode = ConnectionMode::Profile("work".to_string());
        let day_ms: u64 = 86_400_000;
        let base_ms: u64 = 1_700_000_000_000;

        // Isolated and persist_windows = false keep everything in memory with zero files written.
        let mut isolated = PresetLedger::new(home, "google-flow", &ConnectionMode::Isolated, true);
        assert!(isolated.ledger_path().is_none());
        isolated
            .record_write(base_ms, &["generate-video".to_string()])
            .unwrap();
        assert_eq!(
            isolated
                .read_usage(base_ms + 1_000)
                .unwrap()
                .writes_last_min,
            1
        );
        assert!(!home.join("state").exists());

        let mut ephemeral = PresetLedger::new(home, "google-flow", &mode, false);
        assert!(ephemeral.ledger_path().is_none());
        ephemeral.record_write(base_ms, &[]).unwrap();
        assert_eq!(
            ephemeral.read_usage(base_ms + 500).unwrap().writes_last_min,
            1
        );
        assert!(!home.join("state").exists());

        // Persisted ledger records budget writes and action rules across fresh instances.
        let mut ledger1 = PresetLedger::new(home, "google-flow", &mode, true);
        let path = ledger1.ledger_path().unwrap().to_path_buf();
        assert!(path.starts_with(home.join("state").join("presets")));
        assert!(
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("google-flow--")
        );

        ledger1
            .record_write(base_ms, &["generate-video".to_string()])
            .unwrap();
        ledger1
            .record_write(base_ms + 10_000, &["generate-video".to_string()])
            .unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600, "ledger file must be mode 0600");
        }

        // Open fresh instance and verify cooldown + rolling counts survive.
        let ledger2 = PresetLedger::new(home, "google-flow", &mode, true);
        let usage = ledger2.read_usage(base_ms + 20_000).unwrap();
        assert_eq!(usage.writes_last_min, 2);
        assert_eq!(usage.writes_last_hour, 2);
        assert_eq!(usage.last_write_ms, Some(base_ms + 10_000));
        assert_eq!(
            usage.rule_last_ms.get("generate-video").copied(),
            Some(base_ms + 10_000)
        );
        assert_eq!(usage.rule_last_hour.get("generate-video").copied(), Some(2));

        let rule = sample_rule(
            "generate-video",
            Some(120),
            Some(2),
            Some("Cooldown active"),
        );
        let open_budget = BudgetConfig::default();
        let outcome = ledger2
            .check_budget_and_rules(base_ms + 20_000, &open_budget, &[&rule])
            .unwrap();
        match outcome {
            LedgerCheckOutcome::RateLimited {
                scope,
                rule_id,
                retry_after_ms,
                message,
            } => {
                assert_eq!(rule_id.as_deref(), Some("generate-video"));
                assert_eq!(scope, "rule_cooldown");
                assert_eq!(retry_after_ms, 110_000);
                assert_eq!(message, "Cooldown active");
            }
            other => panic!("expected RateLimited, got {other:?}"),
        }

        // After min_interval_secs elapses, rule max_per_hour still enforces retry_after_ms.
        let outcome_hourly = ledger2
            .check_budget_and_rules(base_ms + 140_000, &open_budget, &[&rule])
            .unwrap();
        match outcome_hourly {
            LedgerCheckOutcome::RateLimited {
                scope,
                rule_id,
                retry_after_ms,
                ..
            } => {
                assert_eq!(rule_id.as_deref(), Some("generate-video"));
                assert_eq!(scope, "rule_hourly");
                assert_eq!(retry_after_ms, 3_460_000);
            }
            other => panic!("expected hourly RateLimited, got {other:?}"),
        }

        // Budget min_write_interval_ms honors Sleep vs Reject and hard limits win over sleep.
        let sleep_budget = BudgetConfig {
            min_write_interval_ms: Some(15_000),
            on_min_interval: MinIntervalBehavior::Sleep,
            ..BudgetConfig::default()
        };
        assert_eq!(
            ledger2
                .check_budget_and_rules(base_ms + 15_000, &sleep_budget, &[])
                .unwrap(),
            LedgerCheckOutcome::MinIntervalWait {
                remaining_ms: 10_000
            }
        );

        let reject_budget = BudgetConfig {
            min_write_interval_ms: Some(15_000),
            on_min_interval: MinIntervalBehavior::Reject,
            ..BudgetConfig::default()
        };
        match ledger2
            .check_budget_and_rules(base_ms + 15_000, &reject_budget, &[])
            .unwrap()
        {
            LedgerCheckOutcome::RateLimited {
                rule_id,
                retry_after_ms,
                ..
            } => {
                assert!(rule_id.is_none());
                assert_eq!(retry_after_ms, 10_000);
            }
            other => panic!("expected min-interval RateLimited, got {other:?}"),
        }

        let rpm_budget = BudgetConfig {
            min_write_interval_ms: Some(15_000),
            on_min_interval: MinIntervalBehavior::Sleep,
            max_writes_per_minute: Some(2),
            ..BudgetConfig::default()
        };
        match ledger2
            .check_budget_and_rules(base_ms + 15_000, &rpm_budget, &[])
            .unwrap()
        {
            LedgerCheckOutcome::RateLimited {
                scope,
                rule_id,
                retry_after_ms,
                ..
            } => {
                assert_eq!(scope, "budget_per_minute");
                assert!(rule_id.is_none());
                assert_eq!(retry_after_ms, 45_000);
            }
            other => panic!("expected rpm RateLimited before sleep, got {other:?}"),
        }

        // Write past 24h boundary prunes old entries from both read_usage and disk JSON.
        let mut ledger3 = PresetLedger::new(home, "google-flow", &mode, true);
        let later_ms = base_ms + day_ms + 50_000;
        ledger3
            .record_write(later_ms, &["other-rule".to_string()])
            .unwrap();
        let pruned_usage = ledger3.read_usage(later_ms).unwrap();
        assert_eq!(pruned_usage.writes_last_min, 1);
        assert_eq!(pruned_usage.writes_last_hour, 1);
        assert_eq!(pruned_usage.last_write_ms, Some(later_ms));
        assert!(!pruned_usage.rule_last_ms.contains_key("generate-video"));
        assert_eq!(
            pruned_usage.rule_last_ms.get("other-rule").copied(),
            Some(later_ms)
        );

        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(raw["writes"].as_array().unwrap().len(), 1);
        assert!(raw["rules"].get("generate-video").is_none());
        assert_eq!(raw["rules"]["other-rule"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn test_ledger_concurrent_writers_preserve_all_events_and_recover_corrupt_file() {
        let dir = TestDir::new("mb-ledger-concurrent");
        let home = dir.path().to_path_buf();
        let mode = ConnectionMode::DefaultReuse;
        let base_ms: u64 = 1_700_000_100_000;
        let writers = 8usize;
        let barrier = Arc::new(Barrier::new(writers));

        let mut handles = Vec::with_capacity(writers);
        for i in 0..writers {
            let home_clone = home.clone();
            let mode_clone = mode.clone();
            let barrier_clone = Arc::clone(&barrier);
            handles.push(tokio::task::spawn_blocking(move || {
                let mut ledger = PresetLedger::new(&home_clone, "google-flow", &mode_clone, true);
                barrier_clone.wait();
                ledger
                    .record_write(base_ms + i as u64, &["generate-video".to_string()])
                    .unwrap();
            }));
        }

        for handle in handles {
            handle.await.unwrap();
        }

        let reader = PresetLedger::new(&home, "google-flow", &mode, true);
        let path = reader.ledger_path().unwrap().to_path_buf();
        let usage = reader.read_usage(base_ms + 1_000).unwrap();
        assert_eq!(usage.writes_last_min, writers);
        assert_eq!(usage.writes_last_hour, writers);
        assert_eq!(
            usage.rule_last_hour.get("generate-video").copied(),
            Some(writers)
        );
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let expected: Vec<u64> = (base_ms..base_ms + writers as u64).collect();
        let mut actual_writes: Vec<u64> = raw["writes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        actual_writes.sort_unstable();
        assert_eq!(actual_writes, expected);

        let mut actual_rule_ts: Vec<u64> = raw["rules"]["generate-video"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        actual_rule_ts.sort_unstable();
        assert_eq!(actual_rule_ts, expected);

        // Corrupt/truncated JSON fails safely with ErrorCode::DaemonError naming the path.
        for bad_payload in [
            "{truncated",
            "",
            r#"{"corrupt":true}"#,
            r#"{"schema_version":99,"writes":[],"rules":{}}"#,
        ] {
            std::fs::write(&path, bad_payload).unwrap();

            let err_read = reader.read_usage(base_ms + 2_000).unwrap_err();
            assert_eq!(err_read.code, ErrorCode::DaemonError);
            assert!(
                err_read.message.contains(&path.display().to_string()),
                "error message must name corrupt ledger path, got: {}",
                err_read.message
            );
            assert!(
                err_read.hint.is_some(),
                "error should include hint to inspect or remove corrupt ledger"
            );

            let err_check = reader
                .check_budget_and_rules(base_ms + 2_000, &BudgetConfig::default(), &[])
                .unwrap_err();
            assert_eq!(err_check.code, ErrorCode::DaemonError);
            assert!(err_check.message.contains(&path.display().to_string()));

            let mut writer = PresetLedger::new(&home, "google-flow", &mode, true);
            let err_write = writer.record_write(base_ms + 2_000, &[]).unwrap_err();
            assert_eq!(err_write.code, ErrorCode::DaemonError);
            assert!(err_write.message.contains(&path.display().to_string()));

            // Corrupt file must remain intact on disk (never silently reset rate limits).
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bad_payload);
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_ledger_os_flock_shared_and_exclusive_contention() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = TestDir::new("mb-ledger-flock");
        let home = dir.path();
        let mode = ConnectionMode::DefaultReuse;
        let base_ms: u64 = 1_700_000_200_000;

        let mut seed = PresetLedger::new(home, "google-flow", &mode, true);
        let path = seed.ledger_path().unwrap().to_path_buf();
        let lock_path = ledger_lock_path(&path);
        seed.record_write(base_ms, &["generate-video".to_string()])
            .unwrap();

        // Bypass in_process_ledger_lock to simulate another OS process holding FLOCK_EX.
        let ext_ex = LockFileGuard::try_acquire(&lock_path, false, "external")
            .unwrap()
            .expect("external exclusive flock should succeed");
        ipc::write_json_atomic(
            &path,
            &serde_json::json!({
                "schema_version": 1,
                "writes": [base_ms, base_ms + 100],
                "rules": { "generate-video": [base_ms, base_ms + 100] }
            }),
        )
        .unwrap();
        assert!(
            LockFileGuard::try_acquire(&lock_path, true, "probe-sh")
                .unwrap()
                .is_none(),
            "FLOCK_SH must see WouldBlock while external FLOCK_EX is held"
        );

        let reader_done = Arc::new(AtomicBool::new(false));
        let reader_done_clone = Arc::clone(&reader_done);
        let reader_home = home.to_path_buf();
        let reader_mode = mode.clone();
        let reader_handle = std::thread::spawn(move || {
            let reader = PresetLedger::new(&reader_home, "google-flow", &reader_mode, true);
            let usage = reader.read_usage(base_ms + 200).unwrap();
            reader_done_clone.store(true, Ordering::SeqCst);
            usage
        });

        std::thread::sleep(Duration::from_millis(80));
        assert!(
            !reader_done.load(Ordering::SeqCst),
            "read_usage must wait on OS FLOCK_EX rather than bypassing flock"
        );
        drop(ext_ex);

        let usage = reader_handle.join().unwrap();
        assert_eq!(usage.writes_last_min, 2);
        assert_eq!(usage.last_write_ms, Some(base_ms + 100));

        // Simulate two OS processes holding concurrent FLOCK_SH locks blocking FLOCK_EX.
        let ext_sh1 = LockFileGuard::try_acquire(&lock_path, true, "external-sh1")
            .unwrap()
            .expect("first FLOCK_SH should succeed");
        let ext_sh2 = LockFileGuard::try_acquire(&lock_path, true, "external-sh2")
            .unwrap()
            .expect("second concurrent FLOCK_SH should succeed");
        assert!(
            LockFileGuard::try_acquire(&lock_path, false, "probe-ex")
                .unwrap()
                .is_none(),
            "FLOCK_EX must see WouldBlock while FLOCK_SH is held"
        );

        let writer_done = Arc::new(AtomicBool::new(false));
        let writer_done_clone = Arc::clone(&writer_done);
        let writer_home = home.to_path_buf();
        let writer_mode = mode.clone();
        let writer_handle = std::thread::spawn(move || {
            let mut writer = PresetLedger::new(&writer_home, "google-flow", &writer_mode, true);
            writer
                .record_write(base_ms + 300, &["generate-video".to_string()])
                .unwrap();
            writer_done_clone.store(true, Ordering::SeqCst);
        });

        std::thread::sleep(Duration::from_millis(80));
        assert!(
            !writer_done.load(Ordering::SeqCst),
            "record_write must wait on OS FLOCK_SH before acquiring FLOCK_EX"
        );
        drop(ext_sh1);
        std::thread::sleep(Duration::from_millis(40));
        assert!(
            !writer_done.load(Ordering::SeqCst),
            "record_write must remain blocked until the final FLOCK_SH releases"
        );
        drop(ext_sh2);

        writer_handle.join().unwrap();
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let writes: Vec<u64> = raw["writes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        let rules: Vec<u64> = raw["rules"]["generate-video"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        assert_eq!(writes, vec![base_ms, base_ms + 100, base_ms + 300]);
        assert_eq!(rules, vec![base_ms, base_ms + 100, base_ms + 300]);
    }
}
