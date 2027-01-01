//! Machine-local schedule definitions and UTC scheduling, kept separate from execution state and excluded from Bot Git sync.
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

/// Machine-local definition stored as an element of the `schedules.json` array (not synced across devices).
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

/// Maximum retained completed schedule runs (active runs are preserved).
pub const MAX_SCHEDULE_HISTORY: usize = 200;
/// Grace period in seconds for a missed occurrence using Skip.
pub const SCHEDULE_MISSED_GRACE_SECS: u64 = 120;

/// Origin of a schedule execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleTriggerKind {
    /// Timer occurrence.
    Scheduled,
    /// Explicit user request.
    Manual,
}
/// Lifecycle of an independent schedule run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleRunStatus {
    /// Provider execution is active.
    Running,
    /// Provider completed successfully.
    Succeeded,
    /// Execution failed or was interrupted.
    Failed,
    /// A previous execution is still active.
    SkippedBusy,
}
impl ScheduleRunStatus {
    /// Stable persistence and protocol spelling.
    pub fn as_key(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::SkippedBusy => "skipped_busy",
        }
    }
}
/// Durable execution history, independent of the schedule definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleRunRecord {
    /// Unique runtime identifier.
    pub id: String,
    /// Owning Bot identifier.
    pub bot_id: String,
    /// Definition identifier.
    pub schedule_id: String,
    /// Title captured at execution time.
    pub schedule_title: String,
    /// Trigger origin.
    pub trigger: ScheduleTriggerKind,
    /// Execution lifecycle.
    pub status: ScheduleRunStatus,
    /// Unix start time in seconds.
    pub started_at: u64,
    /// Unix completion time in seconds.
    pub finished_at: Option<u64>,
    /// Associated structured provider session.
    pub session_id: Option<String>,
    /// Human-readable outcome.
    pub summary: Option<String>,
    /// Machine-readable failure code.
    pub error_code: Option<String>,
}

/// Schedule definitions paired with their next occurrence after selection.
pub type ScheduleOccurrences = Vec<(ScheduleRecord, u64)>;

/// Select executable and skipped occurrences separately, advancing both beyond now.
pub fn select_due_schedules(
    bot_id: &str,
    schedules: &[ScheduleRecord],
    runs: &BTreeMap<String, ScheduleRunState>,
    now: u64,
) -> (ScheduleOccurrences, ScheduleOccurrences) {
    let mut due = Vec::new();
    let mut skipped = Vec::new();
    for s in schedules.iter().filter(|s| s.enabled) {
        let Some(at) = runs
            .get(&schedule_run_key(bot_id, &s.id))
            .and_then(|r| r.next_run_at)
        else {
            continue;
        };
        if at > now {
            continue;
        }
        let Some(next) = next_run_after(&s.expr, now) else {
            continue;
        };
        if s.missed_policy == MissedRunPolicy::Skip
            && now.saturating_sub(at) > SCHEDULE_MISSED_GRACE_SECS
        {
            skipped.push((s.clone(), next));
        } else {
            due.push((s.clone(), next));
        }
    }
    (due, skipped)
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

/// Manage shared schedules using local files, without a GUI or daemon.
///
/// # Errors
/// Returns invalid arguments, missing schedules, or file access failures.
pub fn run_schedule_cli(args: &[String]) -> Result<String, String> {
    let command = args
        .first()
        .map(String::as_str)
        .ok_or("missing schedule command")?;
    let allowed: &[&str] = match command {
        "list" => &["--bot", "--bots-root"],
        "add" => &[
            "--bot",
            "--bots-root",
            "--title",
            "--expr",
            "--prompt",
            "--prompt-file",
            "--id",
            "--missed",
            "--disabled",
        ],
        "toggle" | "remove" => &["--bot", "--bots-root", "--id"],
        _ => return Err(format!("unknown schedule command: {command}")),
    };
    let mut options = BTreeMap::new();
    let mut i = 1;
    while i < args.len() {
        let key = args[i].as_str();
        if !allowed.contains(&key) {
            return Err(format!("unexpected argument: {key}"));
        }
        if options.contains_key(key) {
            return Err(format!("duplicate argument: {key}"));
        }
        let value = if key == "--disabled" {
            ""
        } else {
            i += 1;
            args.get(i)
                .filter(|v| !v.starts_with("--"))
                .ok_or_else(|| format!("missing value for {key}"))?
                .as_str()
        };
        options.insert(key, value);
        i += 1;
    }
    let required = |key: &str| -> Result<&str, String> {
        options
            .get(key)
            .copied()
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| format!("missing {key}"))
    };
    let bot_id = required("--bot")?;
    let configured = if let Some(root) = options.get("--bots-root") {
        if root.trim().is_empty() {
            return Err("empty --bots-root".into());
        }
        Some(std::path::PathBuf::from(root))
    } else {
        crate::store::ade_state_path()
            .filter(|path| path.exists())
            .or_else(|| {
                crate::store::legacy_state_dir()
                    .map(|d| d.join(crate::store::LEGACY_STATE_FILE))
                    .filter(|p| p.exists())
            })
            .map(|path| crate::store::load_state(&path))
            .transpose()?
            .and_then(|state| state.ui.bots_root)
    };
    let root = crate::bot_home::resolve_bots_root(configured.as_deref());
    let home = root.join(crate::bot_home::sanitize_bot_id(bot_id));
    let mut schedules = load_bot_schedules(&home);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    let output = match command {
        "list" => Json::object(vec![
            ("botId", Json::String(bot_id.into())),
            (
                "schedules",
                Json::Array(
                    schedules
                        .iter()
                        .map(|s| schedule_cli_json(s, now))
                        .collect(),
                ),
            ),
        ]),
        "add" => {
            let title = required("--title")?;
            let expr = required("--expr")?;
            if next_run_after(expr, now).is_none() {
                return Err("invalid schedule expression".into());
            }
            let prompt = match (options.get("--prompt"), options.get("--prompt-file")) {
                (Some(_), Some(_)) => {
                    return Err("--prompt and --prompt-file are mutually exclusive".into());
                }
                (Some(prompt), None) => (*prompt).to_owned(),
                (None, Some(path)) => fs::read_to_string(path)
                    .map_err(|e| format!("read prompt file: {e}"))?
                    .trim_start_matches('\u{feff}')
                    .to_owned(),
                (None, None) => return Err("missing --prompt or --prompt-file".into()),
            };
            if prompt.trim().is_empty() {
                return Err("prompt must not be empty".into());
            }
            let missed_policy = match options.get("--missed").copied().unwrap_or("skip") {
                "skip" => MissedRunPolicy::Skip,
                "run_once" => MissedRunPolicy::RunOnce,
                _ => return Err("--missed must be skip or run_once".into()),
            };
            let id = if options.contains_key("--id") {
                required("--id")?.to_owned()
            } else {
                let mut n = 1u64;
                while schedules.iter().any(|s| s.id == format!("sched-{n}")) {
                    n += 1;
                }
                format!("sched-{n}")
            };
            if schedules.iter().any(|s| s.id == id) {
                return Err(format!("schedule already exists: {id}"));
            }
            let record = ScheduleRecord {
                id,
                title: title.into(),
                prompt,
                expr: expr.into(),
                enabled: !options.contains_key("--disabled"),
                missed_policy,
            };
            let output = schedule_cli_json(&record, now);
            schedules.push(record);
            save_bot_schedules(&home, &schedules).map_err(|e| format!("save schedules: {e}"))?;
            output
        }
        "toggle" | "remove" => {
            let id = required("--id")?;
            let index = schedules
                .iter()
                .position(|s| s.id == id)
                .ok_or_else(|| format!("schedule not found: {id}"))?;
            let output = if command == "toggle" {
                schedules[index].enabled = !schedules[index].enabled;
                schedule_cli_json(&schedules[index], now)
            } else {
                schedules.remove(index);
                Json::object(vec![
                    ("removed", Json::String(id.into())),
                    ("botId", Json::String(bot_id.into())),
                ])
            };
            save_bot_schedules(&home, &schedules).map_err(|e| format!("save schedules: {e}"))?;
            output
        }
        _ => unreachable!(),
    };
    Ok(output.write(2))
}

fn schedule_cli_json(s: &ScheduleRecord, now: u64) -> Json {
    Json::object(vec![
        ("id", Json::String(s.id.clone())),
        ("title", Json::String(s.title.clone())),
        ("expr", Json::String(s.expr.clone())),
        ("cadence", Json::String(format_schedule_cadence(&s.expr))),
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
        ("prompt", Json::String(s.prompt.clone())),
        (
            "nextRunAt",
            next_run_after(&s.expr, now).map_or(Json::Null, |n| Json::Number(n as f64)),
        ),
    ])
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
        if p[1] == "*"
            && let Some(n) = p[0].strip_prefix("*/").and_then(number)
            && n <= 60
        {
            return format!("每 {n} 分钟");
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

    #[test]
    fn schedule_cli_lifecycle_and_validation() {
        let root = std::env::temp_dir().join(format!(
            "winc-schedule-cli-{}-{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let call = |args: &[&str]| {
            let mut args: Vec<String> = args.iter().map(|s| (*s).into()).collect();
            args.extend(["--bots-root".into(), root.to_string_lossy().into_owned()]);
            run_schedule_cli(&args)
        };
        let add = [
            "add",
            "--bot",
            "../bot",
            "--title",
            "test",
            "--expr",
            "@every 30m",
            "--prompt",
            "hello",
        ];
        let created = Json::parse(&call(&add).unwrap()).unwrap();
        assert_eq!(created.get("id").and_then(Json::as_str), Some("sched-1"));
        assert!(created.get("nextRunAt").is_some());
        let second = Json::parse(&call(&add).unwrap()).unwrap();
        assert_eq!(second.get("id").and_then(Json::as_str), Some("sched-2"));
        let home = root.join(crate::bot_home::sanitize_bot_id("../bot"));
        assert_eq!(home.parent(), Some(root.as_path()));
        let before = fs::read(home.join("schedules.json")).unwrap();
        let listed = Json::parse(&call(&["list", "--bot", "../bot"]).unwrap()).unwrap();
        assert_eq!(
            listed
                .get("schedules")
                .and_then(Json::as_array)
                .unwrap()
                .len(),
            2
        );
        assert_eq!(before, fs::read(home.join("schedules.json")).unwrap());
        let toggled =
            Json::parse(&call(&["toggle", "--bot", "../bot", "--id", "sched-1"]).unwrap()).unwrap();
        assert_eq!(toggled.get("enabled").and_then(Json::as_bool), Some(false));
        for key in ["lastRunAt", "lastStatus", "nextRunAt"] {
            assert!(
                !fs::read_to_string(home.join("schedules.json"))
                    .unwrap()
                    .contains(key)
            );
        }
        let mut duplicate = add.to_vec();
        duplicate.extend(["--id", "sched-1"]);
        assert!(call(&duplicate).unwrap_err().contains("already exists"));
        for expr in ["bad cron", "@every 0m", "61 * * * *"] {
            let mut invalid = add;
            invalid[6] = expr;
            assert!(call(&invalid).unwrap_err().contains("expression"));
        }
        for args in [
            vec!["list"],
            vec!["toggle", "--bot", "../bot"],
            vec!["remove", "--bot", "../bot"],
            vec!["toggle", "--bot", "../bot", "--id", "missing"],
            vec!["remove", "--bot", "../bot", "--id", "missing"],
        ] {
            assert!(call(&args).is_err());
        }
        let removed =
            Json::parse(&call(&["remove", "--bot", "../bot", "--id", "sched-1"]).unwrap()).unwrap();
        assert_eq!(
            removed.get("removed").and_then(Json::as_str),
            Some("sched-1")
        );
        assert_eq!(load_bot_schedules(&home).len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn schedule_cli_prompt_files() {
        let root = std::env::temp_dir().join(format!(
            "winc-schedule-prompt-{}-{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let file = root.join("prompt.txt");
        let base: Vec<String> = [
            "add",
            "--bot",
            "bot",
            "--title",
            "test",
            "--expr",
            "@every 1h",
            "--prompt-file",
        ]
        .iter()
        .map(|s| (*s).into())
        .chain([
            file.to_string_lossy().into_owned(),
            "--bots-root".into(),
            root.to_string_lossy().into_owned(),
        ])
        .collect();
        for prompt in [
            "\u{4e2d}\u{6587}\n\u{6307}\u{4ee4}",
            "\u{feff}\u{4e2d}\u{6587}\n\u{6307}\u{4ee4}",
        ] {
            fs::write(&file, prompt).unwrap();
            let output = Json::parse(&run_schedule_cli(&base).unwrap()).unwrap();
            assert_eq!(
                output.get("prompt").and_then(Json::as_str),
                Some("\u{4e2d}\u{6587}\n\u{6307}\u{4ee4}")
            );
        }
        let mut both = base.clone();
        both.extend(["--prompt".into(), "inline".into()]);
        assert!(
            run_schedule_cli(&both)
                .unwrap_err()
                .contains("mutually exclusive")
        );
        for body in [vec![0xff], b"   ".to_vec()] {
            fs::write(&file, body).unwrap();
            assert!(run_schedule_cli(&base).is_err());
        }
        let mut empty_title = base.clone();
        empty_title[4] = " ".into();
        assert!(run_schedule_cli(&empty_title).is_err());
        fs::remove_dir_all(root).unwrap();
    }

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

#[cfg(test)]
mod due_policy_tests {
    use super::*;
    #[test]
    fn skipped_missed_occurrences_advance_and_run_once_coalesces() {
        let mut schedule = ScheduleRecord {
            id: "s".into(),
            title: "t".into(),
            prompt: "p".into(),
            expr: "@every 1m".into(),
            enabled: true,
            missed_policy: MissedRunPolicy::Skip,
        };
        let runs = BTreeMap::from([(
            schedule_run_key("b", "s"),
            ScheduleRunState {
                next_run_at: Some(100),
                ..Default::default()
            },
        )]);
        for now in [100, 220, 221, 10000] {
            let (due, skipped) = select_due_schedules("b", &[schedule.clone()], &runs, now);
            assert_eq!(due.len(), usize::from(now <= 220));
            assert_eq!(skipped.len(), usize::from(now > 220));
            assert!(due.iter().chain(&skipped).all(|(_, next)| *next > now));
        }
        schedule.missed_policy = MissedRunPolicy::RunOnce;
        let (due, skipped) = select_due_schedules("b", &[schedule], &runs, 10000);
        assert_eq!(due.len(), 1);
        assert!(due[0].1 > 10000);
        assert!(skipped.is_empty());
    }
}
