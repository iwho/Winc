//! Pure-Rust CLI agent quota models, `agy -p "/usage"` parser, and background probe.
//!
//! Matches Orca's approach for Antigravity (`agy`): runs the non-billed local
//! metadata command `agy -p "/usage" --output-format json --print-timeout 20s`,
//! parses `command.data.groups[].buckets[]` with `winc_config::Json`, and
//! ignores sentinel timestamps at/before epoch 2000-01-01.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use winc_agent::Backend;
use winc_config::Json;

/// Maximum UTF-8 bytes read from `agy -p "/usage"` stdout.
const MAX_AGY_OUTPUT_BYTES: usize = 256 * 1024;
/// Probe timeout for `agy -p "/usage"`.
const AGY_PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// Unix timestamp for `2000-01-01T00:00:00Z`; earlier values (like `1970-01-01`) mean unset.
const MIN_VALID_RESET_EPOCH: u64 = 946_684_800;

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

/// Runs `agy -p "/usage" --output-format json --print-timeout 20s` without a terminal window.
///
/// # Errors
///
/// Returns a short error message when `agy` is missing, times out, or emits invalid JSON.
pub fn probe_agy_quota(executable: Option<&Path>) -> Result<AgentQuotaSnapshot, String> {
    let program = executable
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("agy"));
    let mut cmd = Command::new(program);
    cmd.args([
        "-p",
        "/usage",
        "--output-format",
        "json",
        "--print-timeout",
        "20s",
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
}
