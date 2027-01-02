//! Pure-Rust CLI agent quota models, `agy -p "/usage"` parser, and background probe.
//!
//! Matches Orca's approach for Antigravity (`agy`): runs the non-billed local
//! metadata command `agy -p "/usage" --output-format json --print-timeout 20s`,
//! parses `command.data.groups[].buckets[]` with `winc_config::Json`, and
//! ignores sentinel timestamps at/before epoch 2000-01-01.

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use winc_agent::Backend;
use winc_config::Json;
use winc_editor::shell::Shell;

/// Maximum UTF-8 bytes read from `agy -p "/usage"` stdout.
const MAX_AGY_OUTPUT_BYTES: usize = 256 * 1024;
/// Probe timeout for `agy -p "/usage"` (leaves headroom above real ~16s runs).
const AGY_PROBE_TIMEOUT: Duration = Duration::from_secs(35);
/// Unix timestamp for `2000-01-01T00:00:00Z`; earlier values (like `1970-01-01`) mean unset.
const MIN_VALID_RESET_EPOCH: u64 = 946_684_800;

fn quota_shell() -> &'static Shell {
    static SHELL: OnceLock<Shell> = OnceLock::new();
    SHELL.get_or_init(|| {
        let shell = Shell::default();
        shell.resolve();
        shell
    })
}

fn extra_probe_bin_dirs(program: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(parent) = program.and_then(Path::parent)
        && parent.is_absolute()
    {
        dirs.push(parent.to_path_buf());
    }
    if let Some(home) = std::env::home_dir()
        && home.is_absolute()
    {
        dirs.push(home.join(".local").join("bin"));
        dirs.push(home.join(".cargo").join("bin"));
    }
    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
    }
    dirs
}

fn resolve_probe_program(name: &str, executable: Option<&Path>, shell: &Shell) -> PathBuf {
    if let Some(path) = executable {
        return path.to_path_buf();
    }
    if let Some(found) = shell.find(name) {
        return found;
    }
    if name == "codex"
        && let Some(found) = winc_agent::Backend::resolve_codex_executable(None)
    {
        return found;
    }
    let extensions: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ""]
    } else {
        &[""]
    };
    for dir in extra_probe_bin_dirs(None) {
        for ext in extensions {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from(name)
}

fn merge_probe_path(base: Option<&OsStr>, program: &Path) -> Option<std::ffi::OsString> {
    let mut dirs: Vec<PathBuf> = base
        .map(std::env::split_paths)
        .into_iter()
        .flatten()
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    for dir in extra_probe_bin_dirs(Some(program)) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).ok()
}

fn build_probe_command(program: &Path, shell: &Shell) -> Command {
    let mut cmd = shell.command(program);
    let base_path = shell.path_now().or_else(|| std::env::var_os("PATH"));
    if let Some(merged) = merge_probe_path(base_path.as_deref(), program) {
        cmd.env("PATH", merged);
    }
    cmd
}

/// One quota window belonging to a model group or backend.
#[derive(Debug, Clone, PartialEq)]
pub struct QuotaBucket {
    /// Model pool or provider label (e.g. `"Gemini Models"`, `"Claude and GPT models"`, `"Codex"`).
    pub group: String,
    /// Short window label (e.g. `"5h"`, `"Weekly"`).
    pub label: String,
    /// Window duration in minutes (`300` for 5h, `10080` for weekly).
    pub window_minutes: u64,
    /// Remaining quota percentage clamped to `0.0..=100.0`.
    pub remaining_pct: f64,
    /// Next reset time as Unix seconds (`None` when unused or unset).
    pub resets_at: Option<u64>,
    /// Optional human-readable hint from the backend.
    pub note: Option<String>,
}

/// Aggregated quota snapshot for one CLI agent backend.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentQuotaSnapshot {
    /// Backend identifier.
    pub backend: Backend,
    /// Optional account tier/plan string.
    pub tier: Option<String>,
    /// Quota windows (ordered by group, then shortest window first).
    pub buckets: Vec<QuotaBucket>,
    /// Unix seconds when this snapshot was collected.
    pub updated_at: u64,
    /// Optional non-fatal error text when probing failed.
    pub error: Option<String>,
}

/// Parses the JSON output of `agy -p "/usage" --output-format json`.
///
/// # Errors
///
/// Returns a short error message when the JSON is malformed or reports a failure status.
pub fn parse_agy_usage_json(raw: &str, now: u64) -> Result<AgentQuotaSnapshot, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty agy usage output".to_owned());
    }
    let root = Json::parse(trimmed).ok_or_else(|| "invalid agy usage JSON".to_owned())?;
    let status = root.get("status").and_then(Json::as_str);
    if let Some(st) = status
        && !st.eq_ignore_ascii_case("SUCCESS")
    {
        return Err(format!("agy usage status: {st}"));
    }

    let groups = root
        .get("command")
        .and_then(|c| c.get("data"))
        .and_then(|d| d.get("groups"))
        .and_then(Json::as_array)
        .ok_or_else(|| "missing command.data.groups".to_owned())?;

    let mut buckets = Vec::new();
    for group in groups {
        let group_name = group
            .get("name")
            .and_then(Json::as_str)
            .unwrap_or("Antigravity")
            .to_owned();
        let Some(raw_buckets) = group.get("buckets").and_then(Json::as_array) else {
            continue;
        };
        for bucket in raw_buckets {
            if bucket.get("disabled").and_then(Json::as_bool) == Some(true) {
                continue;
            }
            let Some(frac) = bucket.get("remaining_fraction").and_then(|v| match v {
                Json::Number(n) => Some(*n),
                _ => None,
            }) else {
                continue;
            };
            let window = bucket.get("window").and_then(Json::as_str).unwrap_or("");
            let id = bucket.get("id").and_then(Json::as_str).unwrap_or("");
            let (label, window_minutes) = classify_agy_window(window, id);
            let resets_at = bucket
                .get("reset_time")
                .and_then(Json::as_str)
                .and_then(parse_iso8601_utc)
                .filter(|&ts| ts >= MIN_VALID_RESET_EPOCH);
            let note = bucket
                .get("description")
                .and_then(Json::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            buckets.push(QuotaBucket {
                group: group_name.clone(),
                label: label.to_owned(),
                window_minutes,
                remaining_pct: (frac * 100.0).clamp(0.0, 100.0),
                resets_at,
                note,
            });
        }
    }

    // Keep group order intact, showing shortest window (5h) before weekly inside each group.
    buckets.sort_by(|a, b| {
        a.group
            .cmp(&b.group)
            .then_with(|| a.window_minutes.cmp(&b.window_minutes))
    });

    Ok(AgentQuotaSnapshot {
        backend: Backend::Antigravity,
        tier: None,
        buckets,
        updated_at: now,
        error: None,
    })
}

/// Runs `agy -p "/usage" --output-format json --print-timeout 30s` without a terminal window.
///
/// # Errors
///
/// Returns a short error message when `agy` is missing, times out, or emits invalid JSON.
pub fn probe_agy_quota(executable: Option<&Path>) -> Result<AgentQuotaSnapshot, String> {
    let shell = quota_shell();
    let program = resolve_probe_program("agy", executable, shell);
    let mut cmd = build_probe_command(&program, shell);
    winc_editor::proxy::apply_for_checked(&mut cmd, winc_editor::proxy::Scope::Agent)?;
    cmd.args([
        "-p",
        "/usage",
        "--output-format",
        "json",
        "--print-timeout",
        "30s",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to launch agy: {e}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "missing agy stdout".to_owned())?;
    let reader = thread::spawn(move || read_bounded(stdout, MAX_AGY_OUTPUT_BYTES));

    let deadline = Instant::now() + AGY_PROBE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("agy usage timed out".to_owned());
            }
            Ok(None) => thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(format!("agy wait failed: {e}")),
        }
    };

    let bytes = reader
        .join()
        .map_err(|_| "agy stdout reader panicked".to_owned())??;
    if !status.success() {
        return Err(format!("agy usage exited with {status}"));
    }
    let text = String::from_utf8_lossy(&bytes);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    parse_agy_usage_json(&text, now)
}

/// Probe timeout for `codex app-server` `account/rateLimits/read`.
const CODEX_PROBE_TIMEOUT: Duration = Duration::from_secs(25);

/// Parses a JSON-RPC `account/rateLimits/read` response (or raw result object) into an
/// [`AgentQuotaSnapshot`] for [`Backend::Codex`].
///
/// # Errors
///
/// Returns a short error message when the JSON is malformed or contains a JSON-RPC error.
pub fn parse_codex_rate_limits_json(raw: &str, now: u64) -> Result<AgentQuotaSnapshot, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty codex rateLimits output".to_owned());
    }
    let root = Json::parse(trimmed).ok_or_else(|| "invalid codex rateLimits JSON".to_owned())?;
    if let Some(err) = root.get("error") {
        let msg = err
            .get("message")
            .and_then(Json::as_str)
            .unwrap_or("codex rateLimits error");
        return Err(msg.to_owned());
    }
    let result = root.get("result").unwrap_or(&root);
    let bucket_obj = result
        .get("rateLimitsByLimitId")
        .and_then(|m| m.get("codex"))
        .or_else(|| result.get("rateLimits"));
    let Some(bucket_obj) = bucket_obj else {
        return Ok(AgentQuotaSnapshot {
            backend: Backend::Codex,
            tier: None,
            buckets: Vec::new(),
            updated_at: now,
            error: None,
        });
    };

    let mut buckets = Vec::new();
    for key in ["primary", "secondary"] {
        let Some(window) = bucket_obj.get(key) else {
            continue;
        };
        let Some(used_pct) = window.get("usedPercent").and_then(|v| match v {
            Json::Number(n) => Some(*n),
            _ => None,
        }) else {
            continue;
        };
        let Some(window_minutes) = window.get("windowDurationMins").and_then(|v| match v {
            Json::Number(n) if *n >= 0.0 => Some(*n as u64),
            _ => None,
        }) else {
            continue;
        };
        let resets_at = window
            .get("resetsAt")
            .and_then(|v| match v {
                Json::Number(n) if *n >= 0.0 => Some(*n as u64),
                _ => None,
            })
            .filter(|&ts| ts >= MIN_VALID_RESET_EPOCH);
        let label = match window_minutes {
            300 => "5h".to_owned(),
            10_080 => "周".to_owned(),
            m if m >= 1440 && m % 1440 == 0 => format!("{}d", m / 1440),
            m if m >= 60 && m % 60 == 0 => format!("{}h", m / 60),
            m => format!("{m}m"),
        };
        buckets.push(QuotaBucket {
            group: "Codex".to_owned(),
            label,
            window_minutes,
            remaining_pct: (100.0 - used_pct).clamp(0.0, 100.0),
            resets_at,
            note: None,
        });
    }
    buckets.sort_by_key(|b| b.window_minutes);
    Ok(AgentQuotaSnapshot {
        backend: Backend::Codex,
        tier: None,
        buckets,
        updated_at: now,
        error: None,
    })
}

/// Probes Codex quota via `codex app-server` `account/rateLimits/read` (non-billed metadata query).
///
/// # Errors
///
/// Returns a short error message when `codex` cannot be launched, times out, or returns invalid JSON.
pub fn probe_codex_quota(executable: Option<&Path>) -> Result<AgentQuotaSnapshot, String> {
    use std::io::{BufRead, BufReader, Write};

    let shell = quota_shell();
    let program = resolve_probe_program("codex", executable, shell);
    let mut cmd = build_probe_command(&program, shell);
    winc_editor::proxy::apply_for_checked(&mut cmd, winc_editor::proxy::Scope::Agent)?;
    cmd.arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to launch codex: {e}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "missing codex stdin".to_owned())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "missing codex stdout".to_owned())?;

    let (tx, rx) = std::sync::mpsc::channel::<String>();
    thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let init_req = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"clientInfo\":{\"name\":\"krabo\",\"title\":\"Krabo\",\"version\":\"1\"}}}\n";
    let initialized = "{\"jsonrpc\":\"2.0\",\"method\":\"initialized\"}\n";
    let rate_req = "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"account/rateLimits/read\",\"params\":{}}\n";

    let cleanup = |mut child: std::process::Child| {
        let _ = child.kill();
        let _ = child.wait();
    };

    if let Err(e) = stdin.write_all(init_req.as_bytes()).and_then(|_| stdin.flush()) {
        cleanup(child);
        return Err(format!("codex initialize write failed: {e}"));
    }

    let deadline = Instant::now() + CODEX_PROBE_TIMEOUT;
    let mut init_ok = false;
    let rate_line = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            cleanup(child);
            return Err("codex rateLimits timed out".to_owned());
        }
        match rx.recv_timeout(remaining) {
            Ok(line) => {
                let Some(val) = Json::parse(line.trim()) else {
                    continue;
                };
                let id = val.get("id").and_then(|v| match v {
                    Json::Number(n) => Some(*n as i64),
                    _ => None,
                });
                if id == Some(1) && !init_ok {
                    init_ok = true;
                    if let Err(e) = stdin
                        .write_all(initialized.as_bytes())
                        .and_then(|_| stdin.write_all(rate_req.as_bytes()))
                        .and_then(|_| stdin.flush())
                    {
                        cleanup(child);
                        return Err(format!("codex rateLimits write failed: {e}"));
                    }
                } else if id == Some(2) {
                    break line;
                }
            }
            Err(_) => {
                cleanup(child);
                return Err("codex rateLimits timed out".to_owned());
            }
        }
    };

    drop(stdin);
    cleanup(child);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    parse_codex_rate_limits_json(&rate_line, now)
}

/// Evaluates whether a quota snapshot is exhausted, scoped by model group when applicable.
///
/// Buckets are evaluated per `group`: a group is exhausted when at least one bucket in that group
/// has `remaining_pct <= 0.0` and either has a future `resets_at` or omits `resets_at` altogether.
/// A bucket with `resets_at <= now` is treated as stale (already reset). A group's recovery time
/// is the latest known future `resets_at` within that group (or `None` when omitted).
///
/// When `model` clearly maps to a group (currently for `Backend::Antigravity`), only that group's
/// exhaustion state is checked. Otherwise the backend is treated as exhausted only when every
/// group is exhausted, returning the earliest group recovery countdown (or `"恢复时间未知"` when
/// no reset timestamp is available).
#[must_use]
pub fn exhausted_retry_at(
    snap: &AgentQuotaSnapshot,
    model: Option<&str>,
    now: u64,
) -> Option<String> {
    if snap.buckets.is_empty() {
        return None;
    }

    // Group buckets while preserving insertion order:
    // outer Some = exhausted, inner Some(ts) = latest known future reset timestamp.
    let mut groups: Vec<(&str, Option<Option<u64>>)> = Vec::new();
    for bucket in &snap.buckets {
        let exhausted = if bucket.remaining_pct <= 0.0 {
            match bucket.resets_at {
                Some(ts) if ts > now => Some(Some(ts)),
                Some(_) => None,
                None => Some(None),
            }
        } else {
            None
        };
        if let Some(entry) = groups.iter_mut().find(|(g, _)| *g == bucket.group.as_str()) {
            if let Some(reset) = exhausted {
                entry.1 = Some(match (entry.1, reset) {
                    (Some(Some(prev)), Some(ts)) => Some(prev.max(ts)),
                    (Some(Some(prev)), None) => Some(prev),
                    (_, next) => next,
                });
            }
        } else {
            groups.push((bucket.group.as_str(), exhausted));
        }
    }

    let format_exhausted = |states: Vec<Option<Option<u64>>>| -> Option<String> {
        let exhausted_groups: Vec<Option<u64>> = states.into_iter().collect::<Option<_>>()?;
        if let Some(earliest_reset) = exhausted_groups.into_iter().flatten().min() {
            Some(format!("{} 后恢复", format_countdown(earliest_reset, now)))
        } else {
            Some("恢复时间未知".to_owned())
        }
    };

    // For Antigravity, scope exhaustion checks to the matching model pool when specified.
    if snap.backend == Backend::Antigravity
        && let Some(model_name) = model.map(str::trim).filter(|s| !s.is_empty())
    {
        let matched: Vec<Option<Option<u64>>> = groups
            .iter()
            .filter(|(group, _)| agy_model_matches_group(model_name, group))
            .map(|(_, state)| *state)
            .collect();
        if !matched.is_empty() {
            return format_exhausted(matched);
        }
    }

    // Otherwise only block when every group is exhausted; suggest the earliest recovery time.
    format_exhausted(groups.into_iter().map(|(_, state)| state).collect())
}

fn agy_model_matches_group(model: &str, group: &str) -> bool {
    let m = model.to_ascii_lowercase();
    let g = group.to_ascii_lowercase();
    if m.contains("claude")
        || m.contains("gpt")
        || m.contains("opus")
        || m.contains("sonnet")
        || m.contains("3p")
    {
        g.contains("claude") || g.contains("gpt") || g.contains("3p")
    } else if m.contains("gemini") || m.contains("orchestrator") {
        g.contains("gemini")
    } else {
        false
    }
}

/// Formats a compact countdown until `resets_at` (e.g. `"3h1m"`, `"6d12h"`, `"<1m"`, `"已重置"`).
#[must_use]
pub fn format_countdown(resets_at: u64, now: u64) -> String {
    if resets_at <= now {
        return "已重置".to_owned();
    }
    let rem = resets_at - now;
    let days = rem / 86_400;
    let hours = (rem % 86_400) / 3_600;
    let mins = (rem % 3_600) / 60;
    if days > 0 {
        format!("{days}d{hours}h")
    } else if hours > 0 {
        format!("{hours}h{mins}m")
    } else if mins > 0 {
        format!("{mins}m")
    } else {
        "<1m".to_owned()
    }
}

/// Formats a short window duration label from minutes.
#[must_use]
pub fn format_window_label(minutes: u64) -> String {
    if minutes == 300 {
        "5h".to_owned()
    } else if minutes == 10_080 {
        "周".to_owned()
    } else if minutes == 1_440 {
        "日".to_owned()
    } else if minutes >= 1_440 && minutes.is_multiple_of(1_440) {
        format!("{}d", minutes / 1_440)
    } else if minutes >= 60 && minutes.is_multiple_of(60) {
        format!("{}h", minutes / 60)
    } else {
        format!("{minutes}m")
    }
}

fn classify_agy_window(window: &str, id: &str) -> (&'static str, u64) {
    let lower_w = window.to_ascii_lowercase();
    let lower_id = id.to_ascii_lowercase();
    if lower_w == "5h" || lower_id.contains("5h") {
        ("5h", 300)
    } else if lower_w == "weekly" || lower_id.contains("week") {
        ("周", 10_080)
    } else if lower_w == "daily" || lower_id.contains("day") {
        ("日", 1_440)
    } else {
        ("额度", 0)
    }
}

fn read_bounded(mut reader: impl Read, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let remaining = max_bytes.saturating_sub(buf.len());
                if remaining == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n.min(remaining)]);
            }
            Err(e) => return Err(format!("read failed: {e}")),
        }
    }
    Ok(buf)
}

/// Parses an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ` or with fractional seconds) into Unix seconds.
#[must_use]
pub fn parse_iso8601_utc(raw: &str) -> Option<u64> {
    let s = raw.trim().strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut dparts = date.split('-');
    let year: i64 = dparts.next()?.parse().ok()?;
    let month: u32 = dparts.next()?.parse().ok()?;
    let day: u32 = dparts.next()?.parse().ok()?;
    if dparts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let time_main = time.split('.').next()?;
    let mut tparts = time_main.split(':');
    let hour: u64 = tparts.next()?.parse().ok()?;
    let min: u64 = tparts.next()?.parse().ok()?;
    let sec: u64 = tparts.next()?.parse().ok()?;
    if tparts.next().is_some() || hour >= 24 || min >= 60 || sec >= 60 {
        return None;
    }

    let days = days_from_civil(year, month, day);
    if days < 0 {
        return None;
    }
    Some((days as u64) * 86_400 + hour * 3_600 + min * 60 + sec)
}

/// Howard Hinnant's `days_from_civil` (days since 1970-01-01).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(m);
    let d = u64::from(d);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_AGY: &str = r#"{
        "conversation_id": "",
        "status": "SUCCESS",
        "duration_seconds": 0,
        "num_turns": 0,
        "command": {
            "name": "usage",
            "data": {
                "groups": [
                    {
                        "name": "Gemini Models",
                        "buckets": [
                            {
                                "id": "gemini-weekly",
                                "name": "Weekly Limit Remaining",
                                "description": "refreshes in 6 days, 12 hours.",
                                "window": "weekly",
                                "remaining_fraction": 0.483,
                                "reset_time": "2027-01-02T02:15:01Z"
                            },
                            {
                                "id": "gemini-5h",
                                "name": "Five Hour Limit Remaining",
                                "description": "refreshes in 3 hours, 1 minute.",
                                "window": "5h",
                                "remaining_fraction": 0.297,
                                "reset_time": "2026-12-26T17:15:01Z"
                            }
                        ]
                    },
                    {
                        "name": "Claude and GPT models",
                        "buckets": [
                            {
                                "id": "3p-5h",
                                "window": "5h",
                                "remaining_fraction": 1,
                                "reset_time": "1970-01-01T00:00:00Z"
                            }
                        ]
                    }
                ]
            }
        }
    }"#;

    #[test]
    fn parses_agy_usage_json_and_ignores_epoch_sentinel() {
        let snap = parse_agy_usage_json(SAMPLE_AGY, 1_798_294_400).unwrap();
        assert_eq!(snap.backend, Backend::Antigravity);
        assert_eq!(snap.buckets.len(), 3);

        let third_party = &snap.buckets[0];
        assert_eq!(third_party.group, "Claude and GPT models");
        assert!((third_party.remaining_pct - 100.0).abs() < 0.01);
        assert_eq!(third_party.resets_at, None);

        let gem_5h = &snap.buckets[1];
        assert_eq!(gem_5h.group, "Gemini Models");
        assert_eq!(gem_5h.label, "5h");
        assert_eq!(gem_5h.window_minutes, 300);
        assert!((gem_5h.remaining_pct - 29.7).abs() < 0.1);
        assert!(gem_5h.resets_at.is_some());

        let gem_w = &snap.buckets[2];
        assert_eq!(gem_w.window_minutes, 10_080);
        assert!((gem_w.remaining_pct - 48.3).abs() < 0.1);
    }

    #[test]
    fn parses_iso8601_and_formats_countdown() {
        assert_eq!(parse_iso8601_utc("1970-01-01T00:00:00Z"), Some(0));
        let ts = parse_iso8601_utc("2026-12-26T17:15:01Z").unwrap();
        assert_eq!(format_countdown(ts, ts - 10_860), "3h1m");
        assert_eq!(format_countdown(ts, ts - 561_600), "6d12h");
        assert_eq!(format_countdown(ts, ts - 30), "<1m");
        assert_eq!(format_countdown(ts, ts + 1), "已重置");
    }

    fn agy_dual_group_snapshot(
        now: u64,
        gem_weekly_pct: f64,
        gem_5h_pct: f64,
        gem_5h_reset: Option<u64>,
        tp_weekly_pct: f64,
        tp_5h_pct: f64,
        tp_5h_reset: Option<u64>,
    ) -> AgentQuotaSnapshot {
        AgentQuotaSnapshot {
            backend: Backend::Antigravity,
            tier: None,
            buckets: vec![
                QuotaBucket {
                    group: "Gemini Models".to_owned(),
                    label: "周".to_owned(),
                    window_minutes: 10_080,
                    remaining_pct: gem_weekly_pct,
                    resets_at: Some(now + 86_400),
                    note: None,
                },
                QuotaBucket {
                    group: "Gemini Models".to_owned(),
                    label: "5h".to_owned(),
                    window_minutes: 300,
                    remaining_pct: gem_5h_pct,
                    resets_at: gem_5h_reset,
                    note: None,
                },
                QuotaBucket {
                    group: "Claude and GPT models".to_owned(),
                    label: "周".to_owned(),
                    window_minutes: 10_080,
                    remaining_pct: tp_weekly_pct,
                    resets_at: Some(now + 86_400),
                    note: None,
                },
                QuotaBucket {
                    group: "Claude and GPT models".to_owned(),
                    label: "5h".to_owned(),
                    window_minutes: 300,
                    remaining_pct: tp_5h_pct,
                    resets_at: tp_5h_reset,
                    note: None,
                },
            ],
            updated_at: now,
            error: None,
        }
    }

    #[test]
    fn exhausted_retry_at_scopes_antigravity_by_group_and_model() {
        let now = 1_798_294_400;
        let tp_reset = now + 2 * 3_600 + 18 * 60;
        let snap = agy_dual_group_snapshot(now, 27.0, 39.0, Some(now + 3_600), 50.0, 0.0, Some(tp_reset));

        // 未指定 model 时 Gemini 组仍可用，应放行。
        assert_eq!(exhausted_retry_at(&snap, None, now), None);
        // 指定 Gemini / Orchestrator 模型时放行。
        assert_eq!(exhausted_retry_at(&snap, Some("gemini-2.5-pro"), now), None);
        assert_eq!(exhausted_retry_at(&snap, Some("Gemini Helium"), now), None);
        assert_eq!(exhausted_retry_at(&snap, Some("Orchestrator (Neon)"), now), None);
        // 指定 Claude / GPT 模型时命中耗尽分组并返回倒计时。
        assert_eq!(
            exhausted_retry_at(&snap, Some("claude-sonnet-4-5"), now),
            Some("2h18m 后恢复".to_owned())
        );
        assert_eq!(
            exhausted_retry_at(&snap, Some("Claude Sonnet 5.5"), now),
            Some("2h18m 后恢复".to_owned())
        );
    }

    #[test]
    fn exhausted_retry_at_reports_earliest_group_when_all_groups_exhausted() {
        let now = 1_798_294_400;
        let gem_5h_reset = now + 3_600;
        let tp_5h_reset = now + 2 * 3_600 + 18 * 60;
        let snap = agy_dual_group_snapshot(
            now,
            27.0,
            0.0,
            Some(gem_5h_reset),
            50.0,
            0.0,
            Some(tp_5h_reset),
        );

        assert_eq!(
            exhausted_retry_at(&snap, None, now),
            Some("1h0m 后恢复".to_owned())
        );
        assert_eq!(
            exhausted_retry_at(&snap, Some("claude-opus"), now),
            Some("2h18m 后恢复".to_owned())
        );

        // 同组内多个窗口耗尽时，该组恢复时间取最晚的 resets_at；跨组仍取最早恢复的 group。
        let gem_both_exhausted = agy_dual_group_snapshot(
            now,
            0.0,
            0.0,
            Some(gem_5h_reset),
            50.0,
            0.0,
            Some(tp_5h_reset),
        );
        assert_eq!(
            exhausted_retry_at(&gem_both_exhausted, Some("gemini-pro"), now),
            Some("1d0h 后恢复".to_owned())
        );
        assert_eq!(
            exhausted_retry_at(&gem_both_exhausted, None, now),
            Some("2h18m 后恢复".to_owned())
        );
    }

    #[test]
    fn exhausted_retry_at_preserves_single_group_backend_behavior() {
        let now = 1_798_294_400;
        let snap = AgentQuotaSnapshot {
            backend: Backend::Codex,
            tier: None,
            buckets: vec![
                QuotaBucket {
                    group: "Codex".to_owned(),
                    label: "5h".to_owned(),
                    window_minutes: 300,
                    remaining_pct: 0.0,
                    resets_at: Some(now + 1_800),
                    note: None,
                },
                QuotaBucket {
                    group: "Codex".to_owned(),
                    label: "周".to_owned(),
                    window_minutes: 10_080,
                    remaining_pct: 60.0,
                    resets_at: Some(now + 86_400),
                    note: None,
                },
            ],
            updated_at: now,
            error: None,
        };
        assert_eq!(
            exhausted_retry_at(&snap, None, now),
            Some("30m 后恢复".to_owned())
        );

        let empty = AgentQuotaSnapshot {
            backend: Backend::Codex,
            tier: None,
            buckets: Vec::new(),
            updated_at: now,
            error: None,
        };
        assert_eq!(exhausted_retry_at(&empty, None, now), None);
    }

    #[test]
    fn exhausted_retry_at_blocks_zero_remaining_without_reset_time_and_skips_stale_reset() {
        let now = 1_798_294_400;
        let no_reset = AgentQuotaSnapshot {
            backend: Backend::Codex,
            tier: None,
            buckets: vec![QuotaBucket {
                group: "Codex".to_owned(),
                label: "5h".to_owned(),
                window_minutes: 300,
                remaining_pct: 0.0,
                resets_at: None,
                note: None,
            }],
            updated_at: now,
            error: None,
        };
        assert_eq!(
            exhausted_retry_at(&no_reset, None, now),
            Some("恢复时间未知".to_owned())
        );

        let stale_reset = AgentQuotaSnapshot {
            backend: Backend::Codex,
            tier: None,
            buckets: vec![QuotaBucket {
                group: "Codex".to_owned(),
                label: "5h".to_owned(),
                window_minutes: 300,
                remaining_pct: 0.0,
                resets_at: Some(now - 60),
                note: None,
            }],
            updated_at: now,
            error: None,
        };
        assert_eq!(exhausted_retry_at(&stale_reset, None, now), None);
    }

    #[test]
    fn parse_codex_rate_limits_json_reads_zero_and_missing_reset() {
        let now = 1_798_294_400;
        let raw = r#"{"jsonrpc":"2.0","id":2,"result":{"rateLimitsByLimitId":{"codex":{"primary":{"usedPercent":100,"windowDurationMins":300,"resetsAt":null},"secondary":{"usedPercent":40,"windowDurationMins":10080,"resetsAt":1798380800}}}}}"#;
        let snap = parse_codex_rate_limits_json(raw, now).expect("valid codex json");
        assert_eq!(snap.backend, Backend::Codex);
        assert_eq!(snap.buckets.len(), 2);
        assert_eq!(snap.buckets[0].label, "5h");
        assert!((snap.buckets[0].remaining_pct - 0.0).abs() < 0.001);
        assert_eq!(snap.buckets[0].resets_at, None);
        assert_eq!(snap.buckets[1].label, "周");
        assert!((snap.buckets[1].remaining_pct - 60.0).abs() < 0.001);
        assert_eq!(
            exhausted_retry_at(&snap, None, now),
            Some("恢复时间未知".to_owned())
        );
    }

    #[test]
    fn build_probe_command_forwards_proxy_vars_and_merges_program_dir() {
        use std::ffi::OsString;
        let shell = Shell::with_vars(vec![
            (OsString::from("PATH"), OsString::from("/usr/bin:/bin")),
            (
                OsString::from("HTTP_PROXY"),
                OsString::from("http://127.0.0.1:18080"),
            ),
            (
                OsString::from("HTTPS_PROXY"),
                OsString::from("http://127.0.0.1:18080"),
            ),
            (
                OsString::from("NO_PROXY"),
                OsString::from("localhost,127.0.0.1"),
            ),
        ]);
        let program = Path::new("/opt/homebrew/bin/codex");
        let cmd = build_probe_command(program, &shell);
        let envs: Vec<(&OsStr, Option<&OsStr>)> = cmd.get_envs().collect();
        assert!(envs.contains(&(
            OsStr::new("HTTP_PROXY"),
            Some(OsStr::new("http://127.0.0.1:18080"))
        )));
        assert!(envs.contains(&(
            OsStr::new("HTTPS_PROXY"),
            Some(OsStr::new("http://127.0.0.1:18080"))
        )));
        assert!(envs.contains(&(
            OsStr::new("NO_PROXY"),
            Some(OsStr::new("localhost,127.0.0.1"))
        )));
        let path = envs
            .into_iter()
            .find_map(|(k, v)| (k == OsStr::new("PATH")).then_some(v).flatten())
            .expect("PATH must be set");
        let dirs: Vec<PathBuf> = std::env::split_paths(path).collect();
        assert!(dirs.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert!(dirs.contains(&PathBuf::from("/usr/bin")));
    }

    #[test]
    fn parses_agy_usage_json_skips_disabled_buckets() {
        let raw = r#"{
            "status": "SUCCESS",
            "command": {
                "data": {
                    "groups": [
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 0, "reset_time": "2027-01-02T16:39:44Z"},
                                {"id": "3p-5h", "window": "5h", "disabled": true, "remaining_fraction": 1}
                            ]
                        }
                    ]
                }
            }
        }"#;
        let snap = parse_agy_usage_json(raw, 1_798_880_000).expect("parse should succeed");
        assert_eq!(snap.buckets.len(), 1);
        assert_eq!(snap.buckets[0].window_minutes, 10_080);
        assert_eq!(snap.buckets[0].remaining_pct, 0.0);
    }
}
