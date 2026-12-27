//! Shareable schedule definitions and UTC scheduling, without local execution state.
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use winc_config::Json;

const MAX_BYTES: u64 = 1024 * 1024;
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Policy for missed occurrences; due selection coalesces both policies into one run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MissedRunPolicy {
    /// Skip historical occurrences and advance beyond the current time.
    #[default]
    Skip,
    /// Request one run for missed occurrences, without replaying the backlog.
    RunOnce,
}

/// Shareable definition stored as an element of the `schedules.json` array.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleRecord {
    /// Stable identifier within the Bot.
    pub id: String,
    /// User-visible task title.
    pub title: String,
    /// Instructions to send when this task runs.
    pub prompt: String,
    /// UTC cron or relative `@every` expression.
    pub expr: String,
    /// Whether this task participates in due selection.
    pub enabled: bool,
    /// Handling of missed occurrences; encoded as `skip` or `runOnce`.
    pub missed_policy: MissedRunPolicy,
}

/// Machine-local execution state, persisted separately from schedule definitions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScheduleRunState {
    /// Last execution's Unix timestamp in seconds.
    pub last_run_at: Option<u64>,
    /// Last execution's status description.
    pub last_status: Option<String>,
    /// Next scheduled Unix timestamp in seconds; `None` means uninitialized.
    pub next_run_at: Option<u64>,
}

/// Read at most 1 MiB; missing, oversized or malformed documents are empty.
pub fn load_bot_schedules(home_dir: &Path) -> Vec<ScheduleRecord> {
    let read = || -> Option<Vec<ScheduleRecord>> {
        let mut text = String::new();
        fs::File::open(home_dir.join("schedules.json"))
            .ok()?
            .take(MAX_BYTES + 1)
            .read_to_string(&mut text)
            .ok()?;
        if text.len() as u64 > MAX_BYTES {
            return None;
        }
        let json = Json::parse(&text)?;
        json.as_array()?
            .iter()
            .map(|j| {
                Some(ScheduleRecord {
                    id: j.get("id")?.as_str()?.to_owned(),
                    title: j.get("title")?.as_str()?.to_owned(),
                    prompt: j.get("prompt")?.as_str()?.to_owned(),
                    expr: j.get("expr")?.as_str()?.to_owned(),
                    enabled: j.get("enabled")?.as_bool()?,
                    missed_policy: match j.get("missedPolicy") {
                        None => MissedRunPolicy::Skip,
                        Some(Json::String(s)) if s == "skip" => MissedRunPolicy::Skip,
                        Some(Json::String(s)) if s == "runOnce" => MissedRunPolicy::RunOnce,
                        _ => return None,
                    },
                })
            })
            .collect()
    };
    read().unwrap_or_default()
}

/// Atomically replace the definitions using a unique temporary file in the same directory.
///
/// # Errors
/// Returns I/O failures or `InvalidInput` when the encoded document exceeds 1 MiB.
pub fn save_bot_schedules(home_dir: &Path, schedules: &[ScheduleRecord]) -> io::Result<()> {
    let json = Json::Array(
        schedules
            .iter()
            .map(|s| {
                Json::object(vec![
                    ("id", Json::String(s.id.clone())),
                    ("title", Json::String(s.title.clone())),
                    ("prompt", Json::String(s.prompt.clone())),
                    ("expr", Json::String(s.expr.clone())),
                    ("enabled", Json::Bool(s.enabled)),
                    (
                        "missedPolicy",
                        Json::String(
                            match s.missed_policy {
                                MissedRunPolicy::Skip => "skip",
                                MissedRunPolicy::RunOnce => "runOnce",
                            }
                            .into(),
                        ),
                    ),
                ])
            })
            .collect(),
    );
    let body = format!("{}\n", json.write(2));
    if body.len() as u64 > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "schedules exceed 1 MiB",
        ));
    }
    fs::create_dir_all(home_dir)?;
    let tmp = home_dir.join(format!(
        ".schedules.{}.{}.tmp",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    let result = (|| {
        file.write_all(body.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, home_dir.join("schedules.json"))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn number(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn interval(expr: &str) -> Option<u64> {
    let parts: Vec<_> = expr.split_whitespace().collect();
    if parts.len() != 2 || parts[0] != "@every" {
        return None;
    }
    let (unit, digits) = parts[1].as_bytes().split_last()?;
    let n = number(std::str::from_utf8(digits).ok()?)?;
    if n == 0 {
        return None;
    }
    n.checked_mul(match unit {
        b'm' => 60,
        b'h' => 3600,
        b'd' => 86400,
        _ => return None,
    })
}

fn field(text: &str, min: u64, max: u64) -> Option<Vec<bool>> {
    let mut values = vec![false; (max + 1) as usize];
    for part in text.split(',') {
        let (start, end, step) = if part == "*" {
            (min, max, 1)
        } else if let Some(n) = part.strip_prefix("*/") {
            let step = number(n)?;
            if step == 0 {
                return None;
            }
            (min, max, step)
        } else if let Some((a, b)) = part.split_once('-') {
            (number(a)?, number(b)?, 1)
        } else {
            let n = number(part)?;
            (n, n, 1)
        };
        if start < min || end > max || start > end {
            return None;
        }
        for n in start..=end {
            if (n - start) % step == 0 {
                values[n as usize] = true;
            }
        }
    }
    Some(values)
}

struct Cron {
    fields: Vec<Vec<bool>>,
    dom_any: bool,
    dow_any: bool,
}

impl Cron {
    fn parse(expr: &str) -> Option<Self> {
        let parts: Vec<_> = expr.split_whitespace().collect();
        if parts.len() != 5 {
            return None;
        }
        let bounds = [(0, 59), (0, 23), (1, 31), (1, 12), (0, 7)];
        Some(Self {
            fields: parts
                .iter()
                .zip(bounds)
                .map(|(s, (min, max))| field(s, min, max))
                .collect::<Option<_>>()?,
            dom_any: parts[2].starts_with('*'),
            dow_any: parts[4].starts_with('*'),
        })
    }

    fn matches(&self, unix: u64) -> bool {
        let days = unix / 86400;
        // Gregorian civil date from days since 1970-01-01 (400-year eras).
        let z = days + 719468;
        let doe = z % 146097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let dow = ((days + 4) % 7) as usize;
        let f = &self.fields;
        let dom_match = f[2][day as usize];
        let dow_match = f[4][dow] || (dow == 0 && f[4][7]);
        let date_match = if self.dom_any || self.dow_any {
            dom_match && dow_match
        } else {
            dom_match || dow_match
        };
        f[0][(unix / 60 % 60) as usize]
            && f[1][(unix / 3600 % 24) as usize]
            && f[3][month as usize]
            && date_match
    }
}

/// Return a strictly later trigger. Cron uses UTC and standard DOM/DOW OR semantics.
/// Searches at most 366 days; intervals are relative to `after_unix`.
pub fn next_run_after(expr: &str, after_unix: u64) -> Option<u64> {
    if let Some(seconds) = interval(expr) {
        return after_unix.checked_add(seconds);
    }
    let cron = Cron::parse(expr)?;
    let mut next = (after_unix / 60).checked_add(1)?.checked_mul(60)?;
    for _ in 0..366 * 24 * 60 {
        if cron.matches(next) {
            return Some(next);
        }
        next = next.checked_add(60)?;
    }
    None
}

/// Format common expressions as a short Chinese cadence; preserve other expressions.
pub fn format_schedule_cadence(expr: &str) -> String {
    if interval(expr).is_some() {
        let token = expr.split_whitespace().nth(1).unwrap_or_default();
        let unit = match token.as_bytes().last() {
            Some(b'm') => "分钟",
            Some(b'h') => "小时",
            _ => "天",
        };
        return format!("每 {} {unit}", &token[..token.len() - 1]);
    }
    let p: Vec<_> = expr.split_whitespace().collect();
    if Cron::parse(expr).is_some() && p[2..] == ["*", "*", "*"] {
        if let (Some(m), Some(h)) = (number(p[0]), number(p[1])) {
            return format!("每天 {h:02}:{m:02}");
        }
        if p[1] == "*" {
            if let Some(n) = p[0].strip_prefix("*/").and_then(number) {
                if n <= 60 {
                    return format!("每 {n} 分钟");
                }
            }
        }
    }
    expr.to_owned()
}

/// Format a due marker or time remaining, rounding sub-minute delays up to one minute.
pub fn format_schedule_next_hint(next_run_at: Option<u64>, now: u64) -> String {
    let Some(next) = next_run_at else {
        return "未安排".into();
    };
    if next <= now {
        return "已到期".into();
    }
    let seconds = next - now;
    let (size, unit) = if seconds >= 86400 {
        (86400, "d")
    } else if seconds >= 3600 {
        (3600, "h")
    } else {
        (60, "m")
    };
    format!("{}{unit} 后", (seconds / size).max(1))
}

/// Build the machine-local execution-state key from stable Bot and schedule IDs.
pub fn schedule_run_key(bot_id: &str, schedule_id: &str) -> String {
    format!("{bot_id}:{schedule_id}")
}

/// Pure due selection; callers persist the returned next time before selecting again.
/// Both policies coalesce overdue occurrences into a single trigger.
pub fn collect_due_schedules(
    bot_id: &str,
    schedules: &[ScheduleRecord],
    runs: &BTreeMap<String, ScheduleRunState>,
    now: u64,
) -> Vec<(ScheduleRecord, u64)> {
    schedules
        .iter()
        .filter_map(|s| {
            if !s.enabled {
                return None;
            }
            let next = runs.get(&schedule_run_key(bot_id, &s.id))?.next_run_at?;
            if next > now {
                return None;
            }
            Some((s.clone(), next_run_after(&s.expr, now)?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(policy: MissedRunPolicy) -> ScheduleRecord {
        ScheduleRecord {
            id: "daily".into(),
            title: "日报".into(),
            prompt: "总结\n\"进度\"".into(),
            expr: "@every 30m".into(),
            enabled: true,
            missed_policy: policy,
        }
    }

    #[test]
    fn schedule_files_round_trip_and_reject_damage() {
        let dir = std::env::temp_dir().join(format!(
            "winc-schedule-{}-{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        assert!(load_bot_schedules(&dir).is_empty());
        let records = vec![
            record(MissedRunPolicy::Skip),
            record(MissedRunPolicy::RunOnce),
        ];
        save_bot_schedules(&dir, &records).unwrap();
        assert_eq!(load_bot_schedules(&dir), records);
        let path = dir.join("schedules.json");
        let body = fs::read_to_string(&path).unwrap();
        assert!(body.ends_with('\n'));
        for field in ["lastRunAt", "lastStatus", "nextRunAt"] {
            assert!(!body.contains(field));
        }
        save_bot_schedules(&dir, &records[..1]).unwrap();
        assert_eq!(load_bot_schedules(&dir), records[..1]);
        for text in ["broken", "{}", "[{}]", "[{\"id\":1}]"] {
            fs::write(&path, text).unwrap();
            assert!(load_bot_schedules(&dir).is_empty());
        }
        fs::write(&path, vec![b' '; MAX_BYTES as usize + 1]).unwrap();
        assert!(load_bot_schedules(&dir).is_empty());
        fs::write(&path, [0xff]).unwrap();
        assert!(load_bot_schedules(&dir).is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn schedule_intervals_and_utc_cron() {
        for (expr, seconds) in [
            ("@every 30m", 1800),
            ("@every 2h", 7200),
            ("@every 1d", 86400),
        ] {
            assert_eq!(next_run_after(expr, 17), Some(17 + seconds));
        }
        assert_eq!(next_run_after("0 9 * * *", 0), Some(9 * 3600));
        assert_eq!(
            next_run_after("0 9 * * *", 9 * 3600),
            Some(86400 + 9 * 3600)
        );
        assert_eq!(next_run_after("*/15 * * * *", 0), Some(900));
        assert_eq!(next_run_after("*/15 * * * *", 899), Some(900));
        for sunday in [0, 7] {
            assert_eq!(
                next_run_after(&format!("0 0 * * {sunday}"), 0),
                Some(3 * 86400)
            );
        }
        assert_eq!(next_run_after("5,10 1-2 * * *", 0), Some(3900));
        // Both restricted DOM and DOW match independently (OR).
        assert_eq!(next_run_after("0 0 2 * 0", 0), Some(86400));
        // 2024-02-28 -> leap day.
        assert_eq!(
            next_run_after("0 0 29 2 *", 1_709_078_400),
            Some(1_709_164_800)
        );
        assert_eq!(next_run_after("0 0 31 2 *", 0), None);
        assert_eq!(next_run_after("0 0 * * *", u64::MAX), None);
        assert_eq!(next_run_after("@every 1m", u64::MAX), None);
    }

    #[test]
    fn schedule_invalid_expressions() {
        for expr in [
            "",
            "@every 0m",
            "@every -1h",
            "@every 1s",
            "@every 1m extra",
            "@every 18446744073709551615d",
            "* * * *",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "* * * 13 *",
            "* * * * 8",
            "*/0 * * * *",
            "1-0 * * * *",
            "1, * * * *",
            "+1 * * * *",
            "0 0 * * MON",
        ] {
            assert_eq!(next_run_after(expr, 0), None, "{expr}");
        }
    }

    #[test]
    fn schedule_due_selection_coalesces_and_requires_initialization() {
        for policy in [MissedRunPolicy::Skip, MissedRunPolicy::RunOnce] {
            let mut s = record(policy);
            let mut runs = BTreeMap::new();
            assert!(collect_due_schedules("bot", &[s.clone()], &runs, 10000).is_empty());
            let key = schedule_run_key("bot", &s.id);
            runs.insert(key.clone(), ScheduleRunState::default());
            assert!(collect_due_schedules("bot", &[s.clone()], &runs, 10000).is_empty());
            runs.get_mut(&key).unwrap().next_run_at = Some(100);
            s.enabled = false;
            assert!(collect_due_schedules("bot", &[s.clone()], &runs, 10000).is_empty());
            s.enabled = true;
            assert!(collect_due_schedules("other-bot", &[s.clone()], &runs, 10000).is_empty());
            assert!(collect_due_schedules("bot", &[s.clone()], &runs, 99).is_empty());
            assert_eq!(
                collect_due_schedules("bot", &[s.clone()], &runs, 100),
                vec![(s.clone(), 1900)]
            );
            let due = collect_due_schedules("bot", &[s.clone()], &runs, 10000);
            assert_eq!(due, vec![(s.clone(), 11800)]);
            runs.get_mut(&key).unwrap().next_run_at = Some(due[0].1);
            assert!(collect_due_schedules("bot", &[s], &runs, 10000).is_empty());
        }
    }

    #[test]
    fn schedule_chinese_labels() {
        for (expr, expected) in [
            ("@every 30m", "每 30 分钟"),
            ("@every 2h", "每 2 小时"),
            ("@every 1d", "每 1 天"),
            ("0 9 * * *", "每天 09:00"),
            ("*/15 * * * *", "每 15 分钟"),
            ("0 9 * * 1", "0 9 * * 1"),
            ("invalid", "invalid"),
        ] {
            assert_eq!(format_schedule_cadence(expr), expected);
        }
        for (next, expected) in [
            (None, "未安排"),
            (Some(99), "已到期"),
            (Some(100), "已到期"),
            (Some(1000), "15m 后"),
            (Some(7300), "2h 后"),
            (Some(259300), "3d 后"),
            (Some(101), "1m 后"),
        ] {
            assert_eq!(format_schedule_next_hint(next, 100), expected);
        }
    }

    #[test]
    fn schedule_state_round_trip_and_legacy_default() {
        use crate::store::{PersistedState, decode_state, encode_state};
        let mut state = PersistedState::default();
        state.schedule_runs.insert(
            "bot:daily".into(),
            ScheduleRunState {
                last_run_at: Some(123),
                last_status: Some("done".into()),
                next_run_at: Some(456),
            },
        );
        state
            .schedule_runs
            .insert("bot:empty".into(), ScheduleRunState::default());
        state.schedule_runs.insert(
            "bot:large".into(),
            ScheduleRunState {
                next_run_at: Some(u64::MAX),
                ..Default::default()
            },
        );
        let json = Json::parse(&encode_state(&state).write(2)).unwrap();
        assert_eq!(
            decode_state(&json).unwrap().schedule_runs,
            state.schedule_runs
        );
        assert!(
            decode_state(&Json::parse("{}").unwrap())
                .unwrap()
                .schedule_runs
                .is_empty()
        );
    }
}
