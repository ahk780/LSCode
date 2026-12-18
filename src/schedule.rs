//! Scheduled tasks: work LS Code starts by itself, at a time of day, every so often, or once.
//!
//! Jobs live in `~/.lscode/schedules.json` and are run by the background service, each in a session
//! of its own. Nobody is there to answer questions, so anything that would need the user's OK is
//! refused; a job runs in the mode it was created in. The result is kept on the job, and so is the
//! run itself: each job has one saved run, replaced by the next, which is opened from the job
//! (`/schedule open`, or Settings in the window). A run is not one of the user's conversations and
//! is listed with none of them. Notifications go out as for any task.

use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use chrono::{Datelike, FixedOffset, Local, NaiveDate, TimeZone, Timelike, Utc, Weekday};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::agent::{Command, Decision, Event, TurnEnd};
use crate::daemon::Sessions;
use crate::settings::{PermissionMode, Settings, home_dir};

pub const MAX_JOBS: usize = 50;
const MIN_EVERY_MINUTES: u32 = 5;
const MAX_RUN_HISTORY: usize = 20;
/// A job that has not finished after this long is stopped.
const MAX_RUN: Duration = Duration::from_secs(60 * 60);

fn default_true() -> bool {
    true
}

fn default_retry_backoff() -> u64 {
    30
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeliveryOn {
    #[default]
    Always,
    Success,
    Failure,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryTarget {
    pub channel: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub on: DeliveryOn,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ChainAction {
    #[serde(default)]
    pub trigger_workflow: Option<String>,
    #[serde(default)]
    pub crew_id: Option<String>,
    #[serde(default)]
    pub crew_stage: Option<String>,
    #[serde(default)]
    pub title_template: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleRunRecord {
    pub at: u64,
    pub status: String,
    pub duration_ms: u64,
    pub attempt: u32,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeadlessRunOutcome {
    pub ok: bool,
    pub status: String,
    pub answer: String,
    pub errors: Vec<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum When {
    Every { minutes: u32 },
    Daily { hour: u32, minute: u32, weekdays_only: bool },
    /// One time only, at this moment (seconds since 1970). The job stays listed with its result
    /// for a week afterwards.
    Once { at: u64 },
    /// Standard 5-field cron expression (`min hour dom month dow`, plus `@hourly`/`@daily`/`@weekly`/`@monthly`/`@weekdays`).
    Cron {
        expr: String,
        #[serde(default)]
        tz: Option<String>,
    },
}

/// How long a one-time task that has run stays listed.
const KEEP_DONE: u64 = 7 * 24 * 3600;
/// A one-time task may be set at most this far ahead.
const MAX_AHEAD: u64 = 366 * 24 * 3600;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub when: When,
    pub folder: String,
    pub task: String,
    pub mode: PermissionMode,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub max_retries: u32,
    #[serde(default = "default_retry_backoff")]
    pub retry_backoff_secs: u64,
    #[serde(default)]
    pub deliver_to: Vec<DeliveryTarget>,
    #[serde(default)]
    pub on_success: Option<ChainAction>,
    #[serde(default)]
    pub on_failure: Option<ChainAction>,
    pub created: u64,
    #[serde(default)]
    pub last_run: Option<u64>,
    /// How the last run ended, in a sentence.
    #[serde(default)]
    pub last_result: Option<String>,
    #[serde(default)]
    pub recent_runs: Vec<ScheduleRunRecord>,
    /// Optional zero-token shell command run directly without invoking an LLM (script watchdog).
    #[serde(default)]
    pub script: Option<String>,
    /// Optional maximum number of executions; when `run_count >= max_runs` the job disables itself.
    #[serde(default)]
    pub max_runs: Option<u32>,
    /// Number of completed executions recorded for this job.
    #[serde(default)]
    pub run_count: u32,
    /// A run is under way right now.
    #[serde(default)]
    pub running: bool,
}

#[derive(Debug, Clone)]
pub struct CronSchedule {
    minutes: [bool; 60],
    hours: [bool; 24],
    dom: [bool; 32],
    months: [bool; 13],
    dow: [bool; 7], // 0 = Sun .. 6 = Sat
    dom_any: bool,
    dow_any: bool,
}

pub fn expand_cron_macro(raw: &str) -> &str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "@hourly" => "0 * * * *",
        "@daily" | "@midnight" => "0 0 * * *",
        "@weekly" => "0 0 * * 0",
        "@monthly" => "0 0 1 * *",
        "@weekdays" => "0 9 * * 1-5",
        _ => raw.trim(),
    }
}

fn parse_cron_atom(tok: &str, is_month: bool, is_dow: bool) -> Result<u32, String> {
    let low = tok.trim().to_ascii_lowercase();
    if is_month {
        match low.as_str() {
            "jan" => return Ok(1),
            "feb" => return Ok(2),
            "mar" => return Ok(3),
            "apr" => return Ok(4),
            "may" => return Ok(5),
            "jun" => return Ok(6),
            "jul" => return Ok(7),
            "aug" => return Ok(8),
            "sep" => return Ok(9),
            "oct" => return Ok(10),
            "nov" => return Ok(11),
            "dec" => return Ok(12),
            _ => {}
        }
    }
    if is_dow {
        match low.as_str() {
            "sun" => return Ok(0),
            "mon" => return Ok(1),
            "tue" => return Ok(2),
            "wed" => return Ok(3),
            "thu" => return Ok(4),
            "fri" => return Ok(5),
            "sat" => return Ok(6),
            _ => {}
        }
    }
    low.parse::<u32>().map_err(|_| format!("Invalid cron value \"{tok}\"."))
}

fn parse_cron_field(field: &str, min: u32, max: u32, is_month: bool, is_dow: bool, out: &mut [bool]) -> Result<bool, String> {
    let f = field.trim();
    if f.is_empty() {
        return Err("Empty cron field.".to_string());
    }
    let is_star = f == "*" || f == "?";
    for part in f.split(',') {
        let part = part.trim();
        let (range_part, step) = if let Some((l, r)) = part.split_once('/') {
            let s: u32 = r.trim().parse().map_err(|_| format!("Invalid cron step \"{r}\"."))?;
            if s == 0 {
                return Err("Cron step must be >= 1.".to_string());
            }
            (l.trim(), s)
        } else {
            (part, 1u32)
        };
        let (start, end) = if range_part == "*" || range_part == "?" {
            (min, max)
        } else if let Some((a, b)) = range_part.split_once('-') {
            let sa = parse_cron_atom(a, is_month, is_dow)?;
            let sb = parse_cron_atom(b, is_month, is_dow)?;
            (sa, sb)
        } else {
            let v = parse_cron_atom(range_part, is_month, is_dow)?;
            if part.contains('/') {
                (v, max)
            } else {
                (v, v)
            }
        };
        let max_allowed = if is_dow { 7 } else { max };
        if start < min || end > max_allowed || start > end {
            return Err(format!("Cron value \"{part}\" out of range ({min}..={max})."));
        }
        let mut cur = start;
        while cur <= end {
            let idx = if is_dow && cur == 7 { 0 } else { cur as usize };
            if idx < out.len() {
                out[idx] = true;
            }
            cur = cur.saturating_add(step);
        }
    }
    Ok(is_star)
}

pub fn parse_cron_expr(raw: &str) -> Result<CronSchedule, String> {
    let expanded = expand_cron_macro(raw);
    let parts: Vec<&str> = expanded.split_whitespace().collect();
    if parts.len() != 5 {
        return Err("Cron expression must have 5 fields (`min hour dom month dow`), or use @hourly/@daily/@weekly/@monthly/@weekdays.".to_string());
    }
    let mut sched = CronSchedule {
        minutes: [false; 60],
        hours: [false; 24],
        dom: [false; 32],
        months: [false; 13],
        dow: [false; 7],
        dom_any: false,
        dow_any: false,
    };
    parse_cron_field(parts[0], 0, 59, false, false, &mut sched.minutes)?;
    parse_cron_field(parts[1], 0, 23, false, false, &mut sched.hours)?;
    sched.dom_any = parse_cron_field(parts[2], 1, 31, false, false, &mut sched.dom)?;
    parse_cron_field(parts[3], 1, 12, true, false, &mut sched.months)?;
    sched.dow_any = parse_cron_field(parts[4], 0, 6, false, true, &mut sched.dow)?;
    Ok(sched)
}

#[derive(Clone, Copy)]
enum DstRule {
    None,
    /// US/Canada (since 2007): 2nd Sunday of March 02:00 std -> 1st Sunday of November 02:00 dst.
    Us,
    /// EU/UK: last Sunday of March 01:00 UTC -> last Sunday of October 01:00 UTC.
    Eu,
    /// Australia (NSW/VIC/TAS/ACT/SA): 1st Sunday of Oct 02:00 std -> 1st Sunday of Apr 03:00 dst.
    Au,
    /// New Zealand: last Sunday of Sep 02:00 std -> 1st Sunday of Apr 03:00 dst.
    Nz,
}

fn nth_weekday_of_month(year: i32, month: u32, wd: Weekday, nth: u32) -> u32 {
    let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap_or_default().weekday();
    let offset = (wd.num_days_from_sunday() + 7 - first.num_days_from_sunday()) % 7;
    1 + offset + (nth - 1) * 7
}

fn last_weekday_of_month(year: i32, month: u32, wd: Weekday) -> u32 {
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    }
    .unwrap_or_default();
    let last = next.pred_opt().unwrap_or(next);
    let back = (last.weekday().num_days_from_sunday() + 7 - wd.num_days_from_sunday()) % 7;
    last.day() - back
}

fn utc_ts(year: i32, month: u32, day: u32, hour: u32) -> i64 {
    NaiveDate::from_ymd_opt(year, month, day)
        .and_then(|d| d.and_hms_opt(hour, 0, 0))
        .map(|dt| dt.and_utc().timestamp())
        .unwrap_or(0)
}

fn is_dst_at(rule: DstRule, std_secs: i32, epoch_secs: i64) -> bool {
    if matches!(rule, DstRule::None) {
        return false;
    }
    let Some(utc) = Utc.timestamp_opt(epoch_secs, 0).single() else {
        return false;
    };
    let y = utc.year();
    match rule {
        DstRule::None => false,
        DstRule::Us => {
            let start = utc_ts(y, 3, nth_weekday_of_month(y, 3, Weekday::Sun, 2), 2) - std_secs as i64;
            let end = utc_ts(y, 11, nth_weekday_of_month(y, 11, Weekday::Sun, 1), 2) - (std_secs + 3600) as i64;
            epoch_secs >= start && epoch_secs < end
        }
        DstRule::Eu => {
            let start = utc_ts(y, 3, last_weekday_of_month(y, 3, Weekday::Sun), 1);
            let end = utc_ts(y, 10, last_weekday_of_month(y, 10, Weekday::Sun), 1);
            epoch_secs >= start && epoch_secs < end
        }
        DstRule::Au => {
            let end = utc_ts(y, 4, nth_weekday_of_month(y, 4, Weekday::Sun, 1), 3) - (std_secs + 3600) as i64;
            let start = utc_ts(y, 10, nth_weekday_of_month(y, 10, Weekday::Sun, 1), 2) - std_secs as i64;
            epoch_secs < end || epoch_secs >= start
        }
        DstRule::Nz => {
            let end = utc_ts(y, 4, nth_weekday_of_month(y, 4, Weekday::Sun, 1), 3) - (std_secs + 3600) as i64;
            let start = utc_ts(y, 9, last_weekday_of_month(y, 9, Weekday::Sun), 2) - std_secs as i64;
            epoch_secs < end || epoch_secs >= start
        }
    }
}

/// Resolves an optional timezone name (`UTC`, `Local`, `+05:00`, `-04:00`, `America/New_York`, `Asia/Karachi`, etc.)
/// into its `FixedOffset` at `epoch_secs`, honoring daylight saving transitions (and falling back to
/// the host's local offset at `epoch_secs` when unset or `"local"`).
pub fn resolve_tz_offset_at(tz: Option<&str>, epoch_secs: u64) -> FixedOffset {
    let ts = epoch_secs as i64;
    let local_off = Local
        .timestamp_opt(ts, 0)
        .earliest()
        .map(|dt| *dt.offset())
        .unwrap_or_else(|| *Local::now().offset());
    named_tz_offset_at(tz, ts, local_off).unwrap_or(local_off)
}

/// Says no to a time zone name LS Code does not know, when a task is made with it. Such a name
/// used to be taken without a word and the task then ran by this computer's clock: "09:00
/// Asia/Manila" ran at 09:00 here.
pub fn check_timezone(tz: Option<&str>) -> Result<(), String> {
    let Some(name) = tz.map(str::trim).filter(|s| !s.is_empty()) else { return Ok(()) };
    let here = *Local::now().offset();
    match named_tz_offset_at(Some(name), crate::history::now() as i64, here) {
        Some(_) => Ok(()),
        None => Err(format!(
            "\"{name}\" is not a time zone LS Code knows. Use an offset such as +08:00 or UTC-5 (always understood), UTC, local, or one of the common names such as America/New_York, Europe/Berlin, Asia/Karachi, Asia/Tokyo, Australia/Sydney."
        )),
    }
}

/// The offset of a named zone at a moment, or `None` for a name that is not known.
fn named_tz_offset_at(tz: Option<&str>, ts: i64, local_off: FixedOffset) -> Option<FixedOffset> {
    let Some(raw) = tz.map(str::trim).filter(|s| !s.is_empty()) else {
        return Some(local_off);
    };
    let low = raw.to_ascii_lowercase();
    if low == "local" || low == "system" {
        return Some(local_off);
    }
    if low == "utc" || low == "gmt" || low == "z" {
        return Some(FixedOffset::east_opt(0).unwrap_or(local_off));
    }
    // Parse numeric offsets like `+05:00`, `-04:30`, `UTC+5`, `GMT-8`
    let stripped = low.strip_prefix("utc").or_else(|| low.strip_prefix("gmt")).unwrap_or(&low);
    if let Some(sign) = stripped.chars().next().filter(|&c| c == '+' || c == '-') {
        let rest = &stripped[1..];
        let (h, m) = if let Some((hs, ms)) = rest.split_once(':') {
            (hs.parse::<i32>().ok(), ms.parse::<i32>().ok())
        } else {
            (rest.parse::<i32>().ok(), Some(0))
        };
        if let (Some(hh), Some(mm)) = (h, m) {
            let secs = (hh * 3600 + mm * 60) * if sign == '-' { -1 } else { 1 };
            if let Some(off) = FixedOffset::east_opt(secs) {
                return Some(off);
            }
        }
    }
    // `(standard_offset_minutes, dst_rule)`
    let spec: Option<(i32, DstRule)> = match low.as_str() {
        "pacific/honolulu" | "america/honolulu" | "hst" => Some((-600, DstRule::None)),
        "america/anchorage" | "us/alaska" => Some((-540, DstRule::Us)),
        "america/los_angeles" | "america/vancouver" | "us/pacific" => Some((-480, DstRule::Us)),
        "pst" => Some((-480, DstRule::None)),
        "pdt" | "mst" | "america/phoenix" => Some((-420, DstRule::None)),
        "america/denver" | "america/edmonton" | "us/mountain" => Some((-420, DstRule::Us)),
        "mdt" | "cst" | "america/mexico_city" => Some((-360, DstRule::None)),
        "america/chicago" | "america/winnipeg" | "us/central" => Some((-360, DstRule::Us)),
        "cdt" | "est" => Some((-300, DstRule::None)),
        "america/new_york" | "america/toronto" | "america/detroit" | "us/eastern" => Some((-300, DstRule::Us)),
        "edt" => Some((-240, DstRule::None)),
        "america/halifax" | "canada/atlantic" => Some((-240, DstRule::Us)),
        "america/sao_paulo" | "america/argentina/buenos_aires" => Some((-180, DstRule::None)),
        "europe/london" | "europe/dublin" | "europe/lisbon" | "uk" => Some((0, DstRule::Eu)),
        "bst" | "cet" => Some((60, DstRule::None)),
        "europe/berlin" | "europe/paris" | "europe/amsterdam" | "europe/madrid" | "europe/rome"
        | "europe/zurich" | "europe/brussels" | "europe/vienna" | "europe/warsaw"
        | "europe/stockholm" | "europe/prague" | "europe/oslo" | "europe/copenhagen" => Some((60, DstRule::Eu)),
        "cest" | "eet" => Some((120, DstRule::None)),
        "europe/athens" | "europe/helsinki" | "europe/bucharest" | "europe/sofia"
        | "europe/kyiv" | "europe/kiev" => Some((120, DstRule::Eu)),
        "eest" | "europe/istanbul" | "europe/moscow" => Some((180, DstRule::None)),
        "asia/dubai" | "gst" => Some((240, DstRule::None)),
        "asia/karachi" | "pkt" => Some((300, DstRule::None)),
        "asia/kolkata" | "asia/calcutta" | "ist" => Some((330, DstRule::None)),
        "asia/kathmandu" => Some((345, DstRule::None)),
        "asia/dhaka" => Some((360, DstRule::None)),
        "asia/bangkok" | "asia/jakarta" => Some((420, DstRule::None)),
        "asia/singapore" | "asia/shanghai" | "asia/hong_kong" | "asia/taipei" | "australia/perth" => Some((480, DstRule::None)),
        "asia/tokyo" | "asia/seoul" | "jst" | "kst" => Some((540, DstRule::None)),
        "australia/adelaide" => Some((570, DstRule::Au)),
        "australia/sydney" | "australia/melbourne" | "australia/canberra" | "australia/hobart" => Some((600, DstRule::Au)),
        "australia/brisbane" | "aest" => Some((600, DstRule::None)),
        "aedt" => Some((660, DstRule::None)),
        "pacific/auckland" => Some((720, DstRule::Nz)),
        "nzst" => Some((720, DstRule::None)),
        "nzdt" => Some((780, DstRule::None)),
        _ => None,
    };
    spec.and_then(|(std_mins, rule)| {
        let std_secs = std_mins * 60;
        let eff_secs = if is_dst_at(rule, std_secs, ts) { std_secs + 3600 } else { std_secs };
        FixedOffset::east_opt(eff_secs)
    })
}

/// Resolves an optional timezone name into its current `FixedOffset`.
pub fn resolve_tz_offset(tz: Option<&str>) -> FixedOffset {
    resolve_tz_offset_at(tz, crate::history::now())
}

impl CronSchedule {
    pub fn matches_epoch(&self, epoch_secs: u64, tz: Option<&str>) -> bool {
        let off = resolve_tz_offset_at(tz, epoch_secs);
        let Some(dt) = off.timestamp_opt(epoch_secs as i64, 0).single() else {
            return false;
        };
        let min = dt.minute() as usize;
        let hr = dt.hour() as usize;
        let dom = dt.day() as usize;
        let mon = dt.month() as usize;
        let dow = dt.weekday().num_days_from_sunday() as usize;
        if !self.minutes[min] || !self.hours[hr] || !self.months[mon] {
            return false;
        }
        // Standard Vixie cron semantics: if both DOM and DOW are restricted, match EITHER; otherwise both.
        if !self.dom_any && !self.dow_any {
            self.dom[dom] || self.dow[dow]
        } else {
            self.dom[dom] && self.dow[dow]
        }
    }

    /// Finds the next `count` firing timestamps (epoch seconds, minute-aligned) strictly after `from_epoch`.
    pub fn next_fires(&self, from_epoch: u64, tz: Option<&str>, count: usize) -> Vec<u64> {
        let mut out = Vec::with_capacity(count);
        if count == 0 {
            return out;
        }
        let mut cur = (from_epoch / 60 + 1) * 60;
        let max_steps = 366 * 24 * 60; // cap scan at 1 year of minutes
        let mut scanned = 0usize;
        while out.len() < count && scanned < max_steps {
            let off = resolve_tz_offset_at(tz, cur);
            let Some(dt) = off.timestamp_opt(cur as i64, 0).single() else { break };
            let mon = dt.month() as usize;
            let dom = dt.day() as usize;
            if !self.months[mon] {
                let skip_mins = if dom < 27 { 12 * 60 } else { (60 - dt.minute() as usize).max(1) };
                cur += (skip_mins as u64) * 60;
                scanned += skip_mins;
                continue;
            }
            let dow = dt.weekday().num_days_from_sunday() as usize;
            let day_ok = if !self.dom_any && !self.dow_any {
                self.dom[dom] || self.dow[dow]
            } else {
                self.dom[dom] && self.dow[dow]
            };
            if !day_ok {
                let skip_mins = (60 - dt.minute() as usize).max(1);
                cur += (skip_mins as u64) * 60;
                scanned += skip_mins;
                continue;
            }
            let hr = dt.hour() as usize;
            if !self.hours[hr] {
                let skip_mins = (60 - dt.minute() as usize).max(1);
                cur += (skip_mins as u64) * 60;
                scanned += skip_mins;
                continue;
            }
            let min = dt.minute() as usize;
            if self.minutes[min] {
                out.push(cur);
            }
            cur += 60;
            scanned += 1;
        }
        out
    }
}

/// Computes the next `count` firing epochs for any `When` schedule variant.
pub fn next_fire_times(when: &When, from_epoch: u64, tz: Option<&str>, count: usize) -> Vec<u64> {
    if count == 0 {
        return Vec::new();
    }
    match when {
        When::Once { at } => if *at > from_epoch { vec![*at] } else { Vec::new() },
        When::Every { minutes } => {
            let step = (*minutes as u64).max(1) * 60;
            (1..=count as u64).map(|k| from_epoch + k * step).collect()
        }
        When::Daily { hour, minute, weekdays_only } => {
            let expr = if *weekdays_only {
                format!("{minute} {hour} * * 1-5")
            } else {
                format!("{minute} {hour} * * *")
            };
            parse_cron_expr(&expr)
                .map(|c| c.next_fires(from_epoch, tz, count))
                .unwrap_or_default()
        }
        When::Cron { expr, tz: cron_tz } => {
            parse_cron_expr(expr)
                .map(|c| c.next_fires(from_epoch, cron_tz.as_deref().or(tz), count))
                .unwrap_or_default()
        }
    }
}

/// Helper to check whether a cron `When` is due at `now` given `created` and `last_run`.
pub fn when_due(when: &When, created: u64, last_run: Option<u64>, tz: Option<&str>, now: u64) -> bool {
    match when {
        When::Every { minutes } => now >= last_run.unwrap_or(created) + *minutes as u64 * 60,
        When::Daily { hour, minute, weekdays_only } => {
            let off = resolve_tz_offset_at(tz, now);
            let Some(local) = off.timestamp_opt(now as i64, 0).single() else { return false };
            if *weekdays_only && local.weekday().number_from_monday() > 5 {
                return false;
            }
            let Some(slot) = local.with_hour(*hour).and_then(|t| t.with_minute(*minute)).and_then(|t| t.with_second(0)) else { return false };
            let slot = slot.timestamp() as u64;
            now >= slot && now < slot + 3600 && last_run.unwrap_or(0) < slot && created <= slot
        }
        When::Once { at } => last_run.is_none() && now >= *at && now < *at + 3600,
        When::Cron { expr, tz: cron_tz } => {
            let Ok(sched) = parse_cron_expr(expr) else { return false };
            let eff_tz = cron_tz.as_deref().or(tz);
            let current_min = (now / 60) * 60;
            // The current minute and the hour before it, like "daily" and "once": a computer that
            // was asleep at 09:00 and woke at 09:10 runs its 09:00 task then. Only two minutes were
            // looked back before, so the same task written as a cron line was skipped for the day.
            // One late run at most: a run moves `last_run` past every older moment.
            for back in 0..=60u64 {
                let slot = current_min.saturating_sub(back * 60);
                if slot < created {
                    continue;
                }
                if sched.matches_epoch(slot, eff_tz) && last_run.unwrap_or(0) < slot {
                    return true;
                }
            }
            false
        }
    }
}

static SCHEDULE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

fn path() -> PathBuf {
    home_dir().join("schedules.json")
}

pub fn load() -> Vec<Job> {
    read_jobs().unwrap_or_default()
}

/// The saved tasks, for a change that will be saved back.
///
/// A list that cannot be read just now (the file is held by another program for a moment) is an
/// error, not an empty list: `load()` gave an empty list, and adding a task then saved a list of
/// that one task over all the others. A list with a part that cannot be understood (written by a
/// newer LS Code, or edited by hand) keeps every task that can be, and the file as it was is kept
/// beside it.
fn read_jobs() -> Result<Vec<Job>, String> {
    let dest = path();
    let text = match std::fs::read_to_string(&dest) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("The list of scheduled tasks could not be read just now ({e}). Nothing was changed. Try again.")),
    };
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    if let Ok(jobs) = serde_json::from_str::<Vec<Job>>(&text) {
        return Ok(jobs);
    }
    let entries: Vec<Value> = serde_json::from_str(&text).unwrap_or_default();
    let jobs: Vec<Job> = entries.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect();
    // Named by what is in it, so it is kept once however often the list is read before it is saved again.
    let aside = dest.with_file_name(format!("schedules.unreadable-{}.json", &crate::update::sha256_hex(text.as_bytes())[..10]));
    if !aside.exists() {
        let _ = std::fs::write(&aside, &text);
    }
    Ok(jobs)
}

fn save(jobs: &[Job]) -> Result<(), String> {
    let dir = home_dir();
    let _ = std::fs::create_dir_all(&dir);
    let data = serde_json::to_string_pretty(jobs).map_err(|e| e.to_string())?;
    let dest = path();
    let tmp = dest.with_extension(format!("json.tmp.{}", std::process::id()));
    std::fs::write(&tmp, &data).map_err(|e| format!("could not save the schedule: {e}"))?;
    if std::fs::rename(&tmp, &dest).is_err() {
        std::fs::copy(&tmp, &dest).map_err(|e| format!("could not save the schedule: {e}"))?;
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(())
}

/// Reads "every 2h", "every 30m", "daily 09:00", "weekdays 9:30", "once 18:30" or
/// "once 2026-12-01 18:30" from the start of `words`. Returns the timing and how many words it took.
pub fn parse_when(words: &[&str]) -> Result<(When, usize), String> {
    parse_when_at(words, crate::history::now())
}

const HELP: &str = "Say when: every 30m, every 2h, daily 09:00, weekdays 09:00, once 18:30, once 2026-12-01 18:30, in 45m, at 2026-12-01T18:30, @daily/@hourly/@weekdays, or cron \"0 9 * * 1-5\".";

fn clock(value: &str) -> Result<(u32, u32), String> {
    let (h, m) = value.split_once(':').ok_or(HELP.to_string())?;
    let (hour, minute): (u32, u32) = (h.parse().map_err(|_| HELP.to_string())?, m.parse().map_err(|_| HELP.to_string())?);
    if hour > 23 || minute > 59 {
        return Err(HELP.to_string());
    }
    Ok((hour, minute))
}

pub fn parse_when_at(words: &[&str], now: u64) -> Result<(When, usize), String> {
    let Some(first) = words.first().copied() else { return Err(HELP.to_string()) };
    let low = first.to_ascii_lowercase();
    if matches!(low.as_str(), "@hourly" | "@daily" | "@midnight" | "@weekly" | "@monthly" | "@weekdays") {
        let expr = expand_cron_macro(&low).to_string();
        parse_cron_expr(&expr)?;
        return Ok((When::Cron { expr, tz: None }, 1));
    }
    if low == "cron" {
        if words.len() < 2 {
            return Err(HELP.to_string());
        }
        // Support `cron "0 9 * * 1-5"` (either as 1 shell-tokenized arg or split across whitespace
        // tokens like `["cron", "\"0", "9", "*", "*", "1-5\""]`) or 5 unquoted fields `cron 0 9 * * 1-5`.
        let first_val = words[1].trim_matches(|c| c == '"' || c == '\'');
        if first_val.split_whitespace().count() == 5 || first_val.starts_with('@') {
            let expr = expand_cron_macro(first_val).to_string();
            parse_cron_expr(&expr)?;
            let mut used = 2;
            let mut tz = None;
            if words.get(2).is_some_and(|w| w.eq_ignore_ascii_case("tz")) && words.get(3).is_some() {
                tz = Some(words[3].to_string());
                used = 4;
            }
            return Ok((When::Cron { expr, tz }, used));
        }
        if let Some(quote) = words[1].chars().next().filter(|&c| c == '"' || c == '\'') {
            if let Some(rel_end) = words[1..].iter().enumerate().position(|(k, w)| w.ends_with(quote) && (k > 0 || w.len() > 1)) {
                let end = 1 + rel_end;
                let joined = words[1..=end].join(" ");
                let inner = joined
                    .strip_prefix(quote)
                    .and_then(|s| s.strip_suffix(quote))
                    .unwrap_or(&joined)
                    .trim();
                let expr = expand_cron_macro(inner).to_string();
                parse_cron_expr(&expr)?;
                let mut used = end + 1;
                let mut tz = None;
                if words.get(used).is_some_and(|w| w.eq_ignore_ascii_case("tz")) && words.get(used + 1).is_some() {
                    tz = Some(words[used + 1].to_string());
                    used += 2;
                }
                return Ok((When::Cron { expr, tz }, used));
            }
        }
        if words.len() >= 6 {
            let joined = words[1..6].join(" ");
            let expr = expand_cron_macro(joined.trim_matches(|c| c == '"' || c == '\'').trim()).to_string();
            parse_cron_expr(&expr)?;
            let mut used = 6;
            let mut tz = None;
            if words.get(6).is_some_and(|w| w.eq_ignore_ascii_case("tz")) && words.get(7).is_some() {
                tz = Some(words[7].to_string());
                used = 8;
            }
            return Ok((When::Cron { expr, tz }, used));
        }
        return Err("Cron requires 5 fields: `cron \"0 9 * * 1-5\"` or `cron 0 9 * * 1-5`.".to_string());
    }
    let Some(value) = words.get(1).copied() else { return Err(HELP.to_string()) };
    match low.as_str() {
        "in" => {
            let Some((split_idx, unit_char)) = value.char_indices().next_back() else {
                return Err(HELP.to_string());
            };
            let n: u64 = value[..split_idx].parse().map_err(|_| HELP.to_string())?;
            let secs = match unit_char {
                'm' | 'M' => n.saturating_mul(60),
                'h' | 'H' => n.saturating_mul(3600),
                'd' | 'D' => n.saturating_mul(86400),
                _ => return Err(HELP.to_string()),
            };
            if secs < 60 {
                return Err("One-shot delay must be at least 1 minute (`in 1m`).".to_string());
            }
            if secs > MAX_AHEAD {
                return Err("That is more than a year away.".to_string());
            }
            Ok((When::Once { at: now.saturating_add(secs) }, 2))
        }
        "at" => {
            let cleaned = value.trim();
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(cleaned) {
                let ts = dt.timestamp();
                if ts <= now as i64 {
                    return Err("That time has already passed.".to_string());
                }
                if ts as u64 > now + MAX_AHEAD {
                    return Err("That is more than a year away.".to_string());
                }
                return Ok((When::Once { at: ts as u64 }, 2));
            }
            if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(cleaned, "%Y-%m-%dT%H:%M")
                .or_else(|_| chrono::NaiveDateTime::parse_from_str(cleaned, "%Y-%m-%dT%H:%M:%S"))
            {
                let at = Local.from_local_datetime(&ndt).earliest().ok_or(HELP.to_string())?.timestamp();
                if at <= now as i64 {
                    return Err("That time has already passed.".to_string());
                }
                if at as u64 > now + MAX_AHEAD {
                    return Err("That is more than a year away.".to_string());
                }
                return Ok((When::Once { at: at as u64 }, 2));
            }
            Err(HELP.to_string())
        }
        "once" => {
            // A date first means that day; a time alone means the next time the clock shows it.
            if let Ok(day) = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d") {
                let (hour, minute) = clock(words.get(2).ok_or(HELP.to_string())?)?;
                let at = day.and_hms_opt(hour, minute, 0).and_then(|t| Local.from_local_datetime(&t).earliest()).ok_or(HELP.to_string())?.timestamp();
                if at <= now as i64 {
                    return Err("That time has already passed.".to_string());
                }
                if at as u64 > now + MAX_AHEAD {
                    return Err("That is more than a year away.".to_string());
                }
                return Ok((When::Once { at: at as u64 }, 3));
            }
            let (hour, minute) = clock(value)?;
            let local = Local.timestamp_opt(now as i64, 0).single().ok_or(HELP.to_string())?;
            let slot = local.with_hour(hour).and_then(|t| t.with_minute(minute)).and_then(|t| t.with_second(0)).ok_or(HELP.to_string())?.timestamp() as u64;
            Ok((When::Once { at: if slot > now { slot } else { slot + 24 * 3600 } }, 2))
        }
        "every" => {
            let Some((split_idx, unit_char)) = value.char_indices().next_back() else {
                return Err(HELP.to_string());
            };
            let num = &value[..split_idx];
            let n: u32 = num.parse().map_err(|_| HELP.to_string())?;
            let minutes = match unit_char {
                'm' | 'M' => n,
                'h' | 'H' => n.saturating_mul(60),
                'd' | 'D' => n.saturating_mul(1440),
                _ => return Err(HELP.to_string()),
            };
            if minutes < MIN_EVERY_MINUTES {
                return Err(format!("The shortest gap is {MIN_EVERY_MINUTES} minutes."));
            }
            Ok((When::Every { minutes }, 2))
        }
        k @ ("daily" | "weekdays") => {
            let (hour, minute) = clock(value)?;
            Ok((When::Daily { hour, minute, weekdays_only: k == "weekdays" }, 2))
        }
        _ => Err(HELP.to_string()),
    }
}

pub fn describe_when(w: &When) -> String {
    match w {
        When::Every { minutes } if minutes % 1440 == 0 => format!("every {}d", minutes / 1440),
        When::Every { minutes } if minutes % 60 == 0 => format!("every {}h", minutes / 60),
        When::Every { minutes } => format!("every {minutes}m"),
        When::Daily { hour, minute, weekdays_only: false } => format!("daily {hour:02}:{minute:02}"),
        When::Daily { hour, minute, weekdays_only: true } => format!("weekdays {hour:02}:{minute:02}"),
        When::Once { at } => format!("once {}", Local.timestamp_opt(*at as i64, 0).single().map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()),
        When::Cron { expr, tz } => match tz.as_deref().filter(|s| !s.is_empty()) {
            Some(z) => format!("cron \"{expr}\" ({z})"),
            None => format!("cron \"{expr}\""),
        },
    }
}

/// A one-time task whose moment passed more than an hour ago without it running: the computer was
/// off or LS Code was not running. It is not run late.
fn missed(job: &Job, now: u64) -> bool {
    matches!(job.when, When::Once { at } if job.last_run.is_none() && now >= at + 3600)
}

/// A one-time task that has had its run (or missed it) long enough ago to be taken off the list.
fn stale(job: &Job, now: u64) -> bool {
    matches!(job.when, When::Once { .. }) && job.last_run.is_some_and(|t| now >= t + KEEP_DONE)
}

/// Whether the job should start now. `now` is seconds since 1970.
pub fn due(job: &Job, now: u64) -> bool {
    if !job.enabled {
        return false;
    }
    when_due(&job.when, job.created, job.last_run, job.timezone.as_deref(), now)
}

#[derive(Debug, Clone, Default)]
pub struct JobOptions {
    pub name: String,
    pub timezone: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub max_retries: u32,
    pub retry_backoff_secs: u64,
    pub deliver_to: Vec<DeliveryTarget>,
    pub on_success: Option<ChainAction>,
    pub on_failure: Option<ChainAction>,
    /// Optional zero-token shell command run instead of an LLM turn.
    pub script: Option<String>,
    /// Optional maximum execution count before auto-disabling.
    pub max_runs: Option<u32>,
    /// Saved switched off: it runs only after it is turned on.
    pub off: bool,
}

pub fn add(when: When, folder: &std::path::Path, task: &str, mode: PermissionMode) -> Result<Job, String> {
    add_with_options(when, folder, task, mode, JobOptions::default())
}

pub fn add_with_options(when: When, folder: &std::path::Path, task: &str, mode: PermissionMode, opts: JobOptions) -> Result<Job, String> {
    let task = task.trim();
    let script = opts.script.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    if task.is_empty() && script.is_none() {
        return Err("Say what to do after the time (or supply a script command), for example: /schedule add daily 09:00 Check for outdated dependencies and list them".to_string());
    }
    if let When::Cron { ref expr, .. } = when {
        parse_cron_expr(expr)?;
    }
    check_timezone(opts.timezone.as_deref())?;
    if let When::Cron { tz: Some(ref tz), .. } = when {
        check_timezone(Some(tz))?;
    }
    let _g = SCHEDULE_LOCK.lock().unwrap();
    let mut jobs = read_jobs()?;
    let now = crate::history::now();
    jobs.iter().filter(|j| stale(j, now)).for_each(forget_run);
    jobs.retain(|j| !stale(j, now));
    if jobs.len() >= MAX_JOBS {
        return Err(format!("There are already {MAX_JOBS} scheduled tasks. Remove one first."));
    }
    let job = Job {
        id: new_job_id(),
        name: opts.name.trim().to_string(),
        when,
        folder: folder.display().to_string(),
        task: task.to_string(),
        mode,
        enabled: !opts.off,
        timezone: opts.timezone.filter(|s| !s.trim().is_empty()),
        model: opts.model.filter(|s| !s.trim().is_empty()),
        effort: opts.effort.filter(|s| !s.trim().is_empty()),
        max_retries: opts.max_retries.min(5),
        retry_backoff_secs: if opts.retry_backoff_secs == 0 { default_retry_backoff() } else { opts.retry_backoff_secs.clamp(5, 3600) },
        deliver_to: opts.deliver_to,
        on_success: opts.on_success,
        on_failure: opts.on_failure,
        created: now,
        last_run: None,
        last_result: None,
        recent_runs: Vec::new(),
        script,
        max_runs: opts.max_runs.filter(|&n| n > 0),
        run_count: 0,
        running: false,
    };
    jobs.push(job.clone());
    save(&jobs)?;
    Ok(job)
}

/// Which job `q` names: its id, or else its number in the list (from 1).
///
/// The id is looked for first. A number was tried first, and an id can be all digits (one in
/// forty was): such a task could not be turned off, run or removed by its id, and an id like
/// "00000003" would have named the third task instead of its own.
fn place_of(jobs: &[Job], q: &str) -> Option<usize> {
    let q = q.trim();
    jobs.iter().position(|j| j.id == q).or_else(|| q.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).filter(|&i| i < jobs.len()))
}

/// A new id for a job: eight characters, never all digits, so it is never read as a number.
fn new_job_id() -> String {
    loop {
        let id = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        if id.bytes().any(|b| b.is_ascii_alphabetic()) {
            return id;
        }
    }
}

pub fn set_enabled(id_or_num: &str, enabled: bool) -> Result<Job, String> {
    let q = id_or_num.trim();
    let _g = SCHEDULE_LOCK.lock().unwrap();
    let mut jobs = read_jobs()?;
    let Some(i) = place_of(&jobs, q) else {
        return Err(format!("No scheduled task matching \"{q}\" was found."));
    };
    jobs[i].enabled = enabled;
    // A task that was turned off because a run of it was cut short is turned on again by the user
    // who has looked at what that run did: that run is closed. Its record used to stay "to be
    // reviewed", and the service turned the task off again at its next look, twenty seconds
    // later, every time. There was no way to get such a task going again.
    if enabled {
        close_reviewed_run(&mut jobs[i]);
    }
    let out = jobs[i].clone();
    save(&jobs)?;
    Ok(out)
}

/// Closes a run that was cut short and is waiting to be looked at. It is not run again.
fn close_reviewed_run(job: &mut Job) {
    let Some(mut run) = std::fs::read(handoff_path(job)).ok().and_then(|raw| serde_json::from_slice::<Occurrence>(&raw).ok()) else { return };
    // Only a run the service has set aside for a look. One that is under way right now is not touched.
    if run.phase != Phase::Review {
        return;
    }
    if run.store(job, Phase::Complete) {
        job.running = false;
        job.last_run = Some(job.last_run.unwrap_or(0).max(run.claimed));
        job.last_result = Some("A run was cut short when LS Code stopped. It was not run again; the task is on and runs at its next time.".to_string());
    }
}

/// Fields updated in place on an existing scheduled job without losing its ID or run history.
#[derive(Debug, Clone, Default)]
pub struct JobPatch {
    pub name: Option<String>,
    pub when: Option<When>,
    pub task: Option<String>,
    pub script: Option<Option<String>>,
    pub mode: Option<PermissionMode>,
    pub timezone: Option<Option<String>>,
    pub model: Option<Option<String>>,
    pub effort: Option<Option<String>>,
    pub max_retries: Option<u32>,
    pub max_runs: Option<Option<u32>>,
    pub enabled: Option<bool>,
}

/// Edits a scheduled job in place while keeping its ID, `created`, `run_count`, and `recent_runs`.
pub fn update_by_id(id_or_num: &str, patch: JobPatch) -> Result<Job, String> {
    if let Some(When::Cron { ref expr, ref tz }) = patch.when {
        parse_cron_expr(expr)?;
        if let Some(tz) = tz {
            check_timezone(Some(tz))?;
        }
    }
    if let Some(Some(ref tz)) = patch.timezone {
        check_timezone(Some(tz))?;
    }
    let q = id_or_num.trim();
    let _g = SCHEDULE_LOCK.lock().unwrap();
    let mut jobs = read_jobs()?;
    let Some(pos) = place_of(&jobs, q) else {
        return Err(format!("No scheduled task matching \"{q}\" was found."));
    };
    let j = &mut jobs[pos];
    if let Some(name) = patch.name { j.name = name.trim().to_string(); }
    if let Some(when) = patch.when { j.when = when; }
    if let Some(task) = patch.task { j.task = task.trim().to_string(); }
    if let Some(script) = patch.script { j.script = script.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()); }
    if j.task.is_empty() && j.script.is_none() {
        return Err("A scheduled task must have either a task prompt or a script command.".to_string());
    }
    if let Some(mode) = patch.mode { j.mode = mode; }
    if let Some(tz) = patch.timezone { j.timezone = tz.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()); }
    if let Some(model) = patch.model { j.model = model.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()); }
    if let Some(effort) = patch.effort { j.effort = effort.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()); }
    if let Some(r) = patch.max_retries { j.max_retries = r.min(5); }
    if let Some(mr) = patch.max_runs { j.max_runs = mr.filter(|&n| n > 0); }
    if let Some(en) = patch.enabled { j.enabled = en; }
    let updated = j.clone();
    save(&jobs)?;
    Ok(updated)
}

fn pause_marker_path() -> PathBuf {
    home_dir().join("schedules.paused")
}

/// Emergency stop flag: when true, no new scheduled tasks are dispatched until resumed.
pub fn is_all_paused() -> bool {
    pause_marker_path().is_file()
}

/// Sets or clears the global emergency pause flag for all scheduled tasks.
pub fn set_all_paused(paused: bool) -> Result<bool, String> {
    let p = pause_marker_path();
    if paused {
        crate::settings::ensure_home().map_err(|e| e.to_string())?;
        crate::mcp_auth::write_private(&p, &crate::history::now().to_string()).map_err(|e| e.to_string())?;
    } else if p.exists() {
        std::fs::remove_file(&p).map_err(|e| e.to_string())?;
    }
    Ok(paused)
}

pub fn remove_by_id(id_or_num: &str) -> Result<Job, String> {
    let q = id_or_num.trim();
    let _g = SCHEDULE_LOCK.lock().unwrap();
    let mut jobs = read_jobs()?;
    let Some(pos) = place_of(&jobs, q) else {
        return Err(format!("No scheduled task matching \"{q}\" was found."));
    };
    let job = jobs.remove(pos);
    save(&jobs)?;
    forget_run(&job);
    Ok(job)
}

pub fn run_now_by_id(id_or_num: &str) -> Result<Job, String> {
    let q = id_or_num.trim();
    let jobs = load();
    let job = place_of(&jobs, q).map(|i| jobs[i].clone()).ok_or_else(|| format!("No scheduled task matching \"{q}\" was found."))?;
    ask_for_run(&job.id)?;
    Ok(job)
}

pub fn view_json() -> Value {
    let now = crate::history::now();
    let jobs = load();
    let items: Vec<Value> = jobs
        .iter()
        .enumerate()
        .map(|(i, j)| {
            let next: Vec<String> = next_fire_times(&j.when, now, j.timezone.as_deref(), 3)
                .into_iter()
                .filter_map(|ts| {
                    let off = resolve_tz_offset_at(j.timezone.as_deref(), ts);
                    off.timestamp_opt(ts as i64, 0).single().map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
                })
                .collect();
            json!({
                "number": i + 1,
                "id": j.id,
                "name": j.name,
                "when": j.when,
                "when_label": describe_when(&j.when),
                "folder": j.folder,
                "task": j.task,
                "mode": j.mode.label(),
                "enabled": j.enabled,
                "timezone": j.timezone,
                "model": j.model,
                "effort": j.effort,
                "max_retries": j.max_retries,
                "retry_backoff_secs": j.retry_backoff_secs,
                "deliver_to": j.deliver_to,
                "on_success": j.on_success,
                "on_failure": j.on_failure,
                "created": j.created,
                "last_run": j.last_run,
                "last_result": j.last_result,
                "recent_runs": j.recent_runs,
                "script": j.script,
                "max_runs": j.max_runs,
                "run_count": j.run_count,
                "running": j.running,
                "saved_run": saved_run(j),
                "next_runs": next,
            })
        })
        .collect();
    json!({ "schedules": items, "paused_all": is_all_paused() })
}

/// Removes job number `n` (starting at 1) and returns it.
pub fn remove(n: usize) -> Result<Job, String> {
    let _g = SCHEDULE_LOCK.lock().unwrap();
    let mut jobs = read_jobs()?;
    if n == 0 || n > jobs.len() {
        return Err(format!("There is no scheduled task number {n}."));
    }
    let job = jobs.remove(n - 1);
    save(&jobs)?;
    forget_run(&job);
    Ok(job)
}

/// The saved run of a job, if it has one.
pub fn saved_run(job: &Job) -> Option<String> {
    let slot = crate::history::scheduled_slot(&job.id);
    crate::history::stamp(&slot).is_some().then_some(slot)
}

/// Where the latest run of job number `n` (starting at 1) is saved, for opening it.
pub fn run_of(n: usize) -> Result<String, String> {
    let jobs = load();
    let job = jobs.get(n.wrapping_sub(1)).ok_or(format!("There is no scheduled task number {n}."))?;
    saved_run(job).ok_or("That task has no saved run yet. It gets one the next time it runs.".to_string())
}

/// The saved run of a job that is gone goes with it.
fn forget_run(job: &Job) {
    let _ = crate::history::delete(&crate::history::scheduled_slot(&job.id));
}

/// Makes job number `n` due right away.
pub fn run_now(n: usize) -> Result<Job, String> {
    let mut jobs = load();
    let out = jobs.get_mut(n.wrapping_sub(1)).ok_or(format!("There is no scheduled task number {n}."))?.clone();
    ask_for_run(&out.id)?;
    Ok(out)
}

/// Leaves word for the service to run this job at its next look.
fn ask_for_run(id: &str) -> Result<(), String> {
    // One id per line, so several can be asked for before the service looks.
    use std::io::Write;
    let _ = std::fs::create_dir_all(home_dir());
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(home_dir().join("schedule-run-now")).map_err(|e| e.to_string())?;
    writeln!(f, "{id}").map_err(|e| e.to_string())
}

fn update(id: &str, f: impl FnOnce(&mut Job)) -> bool {
    let _g = SCHEDULE_LOCK.lock().unwrap();
    let Ok(mut jobs) = read_jobs() else { return false };
    if let Some(j) = jobs.iter_mut().find(|j| j.id == id) {
        f(j);
        return save(&jobs).is_ok();
    }
    false
}

/// Runs for the life of the background service.
#[derive(Clone,Copy,Debug,PartialEq,Serialize,Deserialize)]
enum Phase {Prepared, Running, Result, Delivering, Delivered, Chaining, Complete, Review}

#[derive(Serialize,Deserialize)]
struct Occurrence {
    id:String,
    claimed:u64,
    phase:Phase,
    outcome:Option<HeadlessRunOutcome>,
    attempt:u32,
    config:String,
}

fn handoff_path(job:&Job)->PathBuf{
    home_dir().join(format!("scheduled-{}.handoff",crate::update::sha256_hex(job.id.as_bytes())))
}

fn handoff_config(job:&Job)->String{
    crate::update::sha256_hex(serde_json::to_string(&(&job.task,&job.folder,&job.deliver_to,&job.on_success,&job.on_failure)).unwrap().as_bytes())
}

impl Occurrence {
    fn prepare(job: &Job, now: u64) -> Self {
        Self { id: format!("{}-{}", job.id, now), claimed: now, phase: Phase::Prepared, config: handoff_config(job), outcome: None, attempt: 1 }
    }

    fn store(&mut self, job: &Job, next: Phase) -> bool {
        self.phase = next;
        crate::mcp_auth::write_private(&handoff_path(job), &serde_json::to_string(self).unwrap()).is_ok()
    }

    fn recover(&self, job: &Job) -> Phase {
        if self.config != handoff_config(job) && self.phase != Phase::Complete {
            return Phase::Review;
        }
        match self.phase {
            Phase::Running|Phase::Delivering|Phase::Chaining=>Phase::Review,
            Phase::Result|Phase::Delivered if self.outcome.is_none()=>Phase::Review,
            phase=>phase
        }
    }
}

fn enabled(job: &Job) -> bool {
    load().iter().any(|j| j.id == job.id && j.enabled && handoff_config(j) == handoff_config(job))
}

async fn handoff(job: &Job, run: &mut Occurrence, sessions: Sessions) {
    let Some(out) = run.outcome.clone() else {
        return;
    };
    if !enabled(job) {
        return;
    }
    let result = out.answer;
    let label = if job.name.trim().is_empty() { describe_when(&job.when) } else { format!("{} · {}", job.name, describe_when(&job.when)) };
    if run.phase == Phase::Result {
        let rec = ScheduleRunRecord {
            at: run.claimed,
            status: out.status,
            duration_ms: out.duration_ms,
            attempt: run.attempt,
            summary: crate::tools::clip(&result, 400),
        };
        if !update(&job.id, |j| {
            j.last_result = Some(result.clone());
            j.running = false;
            if !j.recent_runs.iter().any(|old| old.at == rec.at) {
                j.recent_runs.insert(0, rec);
                j.run_count = j.run_count.saturating_add(1);
            }
            j.recent_runs.truncate(MAX_RUN_HISTORY);
        }) || !enabled(job)
            || !run.store(job, Phase::Delivering)
        {
            return;
        }
        let msg = format!("Scheduled task ({label}) in {}:\n{}\n\n{result}", job.folder, crate::tools::clip(&job.task, 200));
        crate::channels::deliver_targets(&job.deliver_to, out.ok, "schedule", &msg).await;
        if !run.store(job, Phase::Delivered) {
            return;
        }
    }
    if run.phase == Phase::Delivered && enabled(job) {
        let chain = if out.ok { job.on_success.as_ref() } else { job.on_failure.as_ref() };
        if let Some(act) = chain {
            if !run.store(job, Phase::Chaining) {
                return;
            }
            crate::workflows::execute_chain_action(act, &label, out.ok, &result, Some(sessions), 0).await;
        }
        run.outcome = None;
        run.store(job, Phase::Complete);
        update(&job.id, |j| {
            if j.max_runs.is_some_and(|cap| j.run_count >= cap) {
                j.enabled = false;
            }
        });
    }
}

pub async fn run(sessions: Sessions) {
    let running: Arc<std::sync::Mutex<std::collections::HashSet<String>>> = Arc::default();
    // A run that was under way when the service last stopped is not under way now.
    let mut left = load();
    if left.iter().any(|j| j.running) {
        left.iter_mut().for_each(|j| j.running = false);
        let _ = save(&left);
    }
    loop {
        tokio::time::sleep(Duration::from_secs(20)).await;
        let now = crate::history::now();
        let forced: Vec<String> = std::fs::read_to_string(home_dir().join("schedule-run-now")).map(|s| s.lines().map(|l| l.trim().to_string()).collect()).unwrap_or_default();
        if !forced.is_empty() {
            let _ = std::fs::remove_file(home_dir().join("schedule-run-now"));
        }
        let all = load();
        if all.iter().any(|j| stale(j, now)) {
            all.iter().filter(|j| stale(j, now)).for_each(forget_run);
            let kept: Vec<Job> = all.iter().filter(|j| !stale(j, now)).cloned().collect();
            let _ = save(&kept);
        }
        for job in all.into_iter().filter(|j| !stale(j, now)) {
            if is_all_paused() && !forced.contains(&job.id) {
                continue;
            }
            if !job.enabled || running.lock().unwrap().contains(&job.id) {
                continue;
            }
            let mut saved = match std::fs::read(handoff_path(&job)) {
                Ok(raw) => match serde_json::from_slice::<Occurrence>(&raw) {
                    Ok(o) => Some(o),
                    Err(_) => {
                        update(&job.id, |j| {
                            j.enabled = false;
                            j.last_result = Some("Unreadable schedule recovery record. Review before resuming.".into());
                        });
                        continue;
                    }
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(_) => continue,
            };
            if let Some(ref mut run) = saved {
                match run.recover(&job) {
                    Phase::Review => {
                        if run.phase == Phase::Review && forced.contains(&job.id) {
                            saved = None;
                        } else {
                            let reason = format!("Occurrence {} interrupted at {:?}. Review effects before requesting a new run. To go on, turn the task back on: that run is not repeated, the next one comes at its usual time.", run.id, run.phase);
                            if run.phase != Phase::Review {
                                run.store(&job, Phase::Review);
                            }
                            update(&job.id, |j| {
                                j.enabled = false;
                                j.running = false;
                                j.last_result = Some(reason);
                            });
                            continue;
                        }
                    }
                    Phase::Result | Phase::Delivered => {
                        if let Some(_work) = crate::daemon::begin_work() {
                            handoff(&job, run, sessions.clone()).await;
                        }
                        continue;
                    }
                    Phase::Complete => {
                        saved = None;
                    }
                    Phase::Prepared => {}
                    _ => unreachable!(),
                }
            }
            if saved.is_none() && missed(&job, now) && !forced.contains(&job.id) {
                update(&job.id, |j| {
                    j.last_run = Some(now);
                    j.last_result = Some("Not run: LS Code was not running at that time.".to_string());
                });
                continue;
            }
            let wanted = saved.is_some() || due(&job, now) || forced.contains(&job.id);
            if !wanted || running.lock().unwrap().contains(&job.id) {
                continue;
            }
            // Not while the service is about to hand over to a new copy of the program: that one
            // runs it, a moment later. A run asked for by hand is asked for again, for that one.
            let Some(at_work) = crate::daemon::begin_work() else {
                if forced.contains(&job.id) {
                    let _ = ask_for_run(&job.id);
                }
                continue;
            };
            let mut run = saved.unwrap_or_else(|| Occurrence::prepare(&job, now));
            if !run.store(&job, Phase::Prepared) || !enabled(&job) {
                continue;
            }
            if !update(&job.id, |j| {
                j.last_run = Some(run.claimed);
                j.running = true;
            }) {
                continue;
            }
            if !run.store(&job, Phase::Running) {
                continue;
            }
            running.lock().unwrap().insert(job.id.clone());
            let (sessions, running) = (sessions.clone(), running.clone());
            tokio::spawn(async move {
                let _at_work = at_work;
                let max_attempts = job.max_retries.min(5) + 1;
                let mut final_out = HeadlessRunOutcome {
                    ok: false,
                    status: "failed".to_string(),
                    answer: String::new(),
                    errors: Vec::new(),
                    duration_ms: 0,
                };
                let mut used_attempt = 1u32;
                for attempt in 1..=max_attempts {
                    if !enabled(&job) {
                        break;
                    }
                    used_attempt = attempt;
                    final_out = run_job_detailed(&sessions, &job).await;
                    if final_out.ok || attempt >= max_attempts || !worth_another_try(&final_out.status) {
                        break;
                    }
                    let wait = job.retry_backoff_secs.max(5).saturating_mul(1u64 << (attempt - 1).min(4)).min(900);
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                }
                run.attempt = used_attempt;
                run.outcome = Some(final_out);
                if run.store(&job, Phase::Result) {
                    handoff(&job, &mut run, sessions).await;
                }
                update(&job.id, |j| j.running = false);
                running.lock().unwrap().remove(&job.id);
            });
        }
    }
}

/// Whether a run that ended this way is tried again, where the task allows retries.
///
/// Only a run that failed is. One that stopped at its budget was started again to spend more; one
/// that somebody stopped was started again; one that ran its whole hour without finishing ran
/// another hour, up to five times; one whose folder is gone could not fare better.
pub(crate) fn worth_another_try(status: &str) -> bool {
    status == "failed"
}

async fn run_job_detailed(sessions: &Sessions, job: &Job) -> HeadlessRunOutcome {
    let folder = PathBuf::from(&job.folder);
    if let Some(script) = job.script.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return run_script_detailed(&folder, script).await;
    }
    run_headless_task_detailed(
        sessions,
        &folder,
        job.mode,
        job.model.as_deref(),
        job.effort.as_deref(),
        &crate::history::scheduled_slot(&job.id),
        &job.task,
    )
    .await
}

/// Runs a zero-token shell watchdog script directly without invoking an LLM.
pub async fn run_script_detailed(folder: &std::path::Path, script: &str) -> HeadlessRunOutcome {
    use crate::proc::Quiet;
    let began = std::time::Instant::now();
    if !folder.is_dir() {
        let msg = format!("Not run: the folder {} is not there any more.", folder.display());
        return HeadlessRunOutcome { ok: false, status: "not_run".into(), answer: msg.clone(), errors: vec![msg], duration_ms: 0 };
    }
    let mut cmd = if cfg!(windows) {
        let mut c = tokio::process::Command::new("powershell");
        c.args(["-NoProfile", "-Command", script]);
        c
    } else {
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", script]);
        c
    };
    cmd.quiet().current_dir(folder).stdin(std::process::Stdio::null());
    match tokio::time::timeout(Duration::from_secs(300), cmd.output()).await {
        Ok(Ok(out)) => {
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let answer = crate::tools::clip(combined.trim(), 4000);
            let ok = out.status.success();
            let code = out.status.code().unwrap_or(-1);
            HeadlessRunOutcome {
                ok,
                status: if ok { "done".into() } else { "failed".into() },
                answer: if answer.is_empty() { format!("(script exited with code {code})") } else { answer },
                errors: if ok { Vec::new() } else { vec![format!("exit code {code}")] },
                duration_ms: began.elapsed().as_millis() as u64,
            }
        }
        Ok(Err(e)) => HeadlessRunOutcome {
            ok: false,
            status: "failed".into(),
            answer: format!("Script could not start: {e}"),
            errors: vec![e.to_string()],
            duration_ms: began.elapsed().as_millis() as u64,
        },
        Err(_) => HeadlessRunOutcome {
            ok: false,
            status: "timeout".into(),
            answer: "Script timed out after 300 seconds.".into(),
            errors: vec!["timeout".into()],
            duration_ms: began.elapsed().as_millis() as u64,
        },
    }
}

/// Runs one headless autonomous LS Code turn and returns a structured outcome (reused by both
/// cron schedules and webhook workflows for reliable retry, condition, delivery, and chaining logic).
pub async fn run_headless_task_detailed(
    sessions: &Sessions,
    folder: &std::path::Path,
    mode: PermissionMode,
    model: Option<&str>,
    effort: Option<&str>,
    session_slot: &str,
    prompt: &str,
) -> HeadlessRunOutcome {
    let began = std::time::Instant::now();
    if !folder.is_dir() {
        let msg = format!("Not run: the folder {} is not there any more.", folder.display());
        return HeadlessRunOutcome {
            ok: false,
            status: "not_run".to_string(),
            answer: msg.clone(),
            errors: vec![msg],
            duration_ms: began.elapsed().as_millis() as u64,
        };
    }
    let mut settings = Settings::for_new_session();
    settings.permission_mode = mode;
    settings.one_shot = true;
    if let Some(m) = model.map(str::trim).filter(|s| !s.is_empty()) {
        settings.model_main = Some(m.to_string());
    }
    if let Some(e) = effort.map(str::trim).filter(|s| !s.is_empty()) {
        settings.effort = Some(e.to_string());
    }
    let extras = crate::agent::Extras { session: Some(session_slot.to_string()), ..Default::default() };
    let session = match crate::daemon::new_session_with(sessions, folder.to_path_buf(), settings, extras).await {
        Ok(s) => s,
        Err(e) => {
            let msg = format!("Not run: {e}");
            return HeadlessRunOutcome {
                ok: false,
                status: "not_run".to_string(),
                answer: msg.clone(),
                errors: vec![msg],
                duration_ms: began.elapsed().as_millis() as u64,
            };
        }
    };
    let (tx, mut rx) = mpsc::unbounded_channel::<(u64, std::sync::Arc<Event>)>();
    session.shared.lock().unwrap().subs.push(tx);
    session.handle.send(Command::Submit(prompt.to_string()));
    let mut answer = String::new();
    let mut clear_on_next_text = false;
    let mut refused = 0u32;
    let mut errors: Vec<String> = Vec::new();
    let outcome = tokio::time::timeout(MAX_RUN, async {
        while let Some((_, ev)) = rx.recv().await {
            match ev.as_ref() {
                Event::Text(t) => {
                    if clear_on_next_text {
                        answer.clear();
                        clear_on_next_text = false;
                    }
                    answer.push_str(t);
                }
                Event::ToolStarted { id, .. } => {
                    if id.starts_with("verify-") {
                        clear_on_next_text = true;
                    } else {
                        answer.clear();
                        clear_on_next_text = false;
                    }
                }
                Event::Error(e) => errors.push(e.clone()),
                // Nobody is here to say yes.
                Event::PermissionNeeded { id, .. } | Event::GoalReview { id, .. } => {
                    refused += 1;
                    session.shared.lock().unwrap().pending = None;
                    session.handle.send(Command::Permission { id: *id, decision: Decision::Deny });
                }
                Event::Question { id, .. } => {
                    session.shared.lock().unwrap().pending = None;
                    session.handle.send(Command::Answer { id: *id, text: "Nobody is here to answer: this is a scheduled task. Decide sensibly yourself and say what you decided.".to_string() });
                }
                Event::TurnFinished(end) => return Some(end.clone()),
                _ => {}
            }
        }
        None
    })
    .await;
    session.handle.cancel();
    sessions.lock().unwrap().remove(&session.id);
    let answer_clip = crate::tools::clip(answer.trim(), 1500);
    let note = if refused > 0 { format!("\n({refused} step{} needed your OK and {} refused, because nobody was there to answer. Create the task in a mode that allows them.)", if refused == 1 { "" } else { "s" }, if refused == 1 { "was" } else { "were" }) } else { String::new() };
    let (ok, status, summary) = match outcome {
        Err(_) => (false, "timeout".to_string(), format!("Stopped after an hour without finishing.{note}")),
        Ok(Some(TurnEnd::Done)) => (true, "done".to_string(), format!("{}{note}", if answer_clip.is_empty() { "Done.".to_string() } else { answer_clip })),
        Ok(Some(TurnEnd::BudgetReached)) => (false, "budget".to_string(), format!("Stopped at its budget. {answer_clip}{note}")),
        Ok(Some(TurnEnd::Cancelled)) => (false, "cancelled".to_string(), format!("Stopped. {answer_clip}{note}")),
        Ok(Some(TurnEnd::Failed)) | Ok(None) => (false, "failed".to_string(), format!("Did not finish. {answer_clip}{note}")),
    };
    HeadlessRunOutcome {
        ok,
        status,
        answer: summary,
        errors,
        duration_ms: began.elapsed().as_millis() as u64,
    }
}

/// Backwards-compatible helper returning only the summary string of a headless task run.
#[allow(dead_code)]
pub async fn run_headless_task(sessions: &Sessions, folder: &std::path::Path, mode: PermissionMode, session_slot: &str, prompt: &str) -> String {
    run_headless_task_detailed(sessions, folder, mode, None, None, session_slot, prompt).await.answer
}

/// What `/schedule` shows.
pub fn describe() -> String {
    let jobs = load();
    let mut s = String::new();
    if jobs.is_empty() {
        s.push_str("No scheduled tasks. A scheduled task is something LS Code starts by itself, at a time of day or every so often.\n");
    } else {
        s.push_str("Scheduled tasks\n");
        for (i, j) in jobs.iter().enumerate() {
            s.push_str(&format!("  {:>2}. {:<15} {}\n      {} · {}\n", i + 1, describe_when(&j.when), crate::tools::clip(&j.task, 90), j.folder, j.mode.label()));
            if j.running {
                s.push_str("      running now\n");
            } else if let (Some(at), Some(r)) = (j.last_run, &j.last_result) {
                s.push_str(&format!("      last run {}: {}\n", crate::history::ago(at), crate::tools::clip(r.lines().next().unwrap_or(""), 110)));
            }
        }
    }
    s.push_str(
        "\n  /schedule add daily 09:00 <task>      also: weekdays 09:00, every 2h, every 30m, once 18:30, once 2026-12-01 18:30\n  /schedule run <number>                start one now   ·   /schedule remove <number>\n  /schedule open <number>               see a task's latest run, step by step\nA task runs in this folder, in the mode that is on when you add it. Nobody is there to answer questions, so steps that would need your OK are refused: switch mode first (shift+tab) if it has to change files or run commands. Each run uses your plan like any task. A run is kept with its task, not among your conversations. They run while LS Code's background service is up, which it stays while there are scheduled tasks; after a restart of the computer, open lscode once.",
    );
    s
}

/// The list as the model is shown it.
pub fn list_for_model() -> String {
    let jobs = load();
    if jobs.is_empty() {
        return "No scheduled tasks.".to_string();
    }
    jobs.iter()
        .enumerate()
        .map(|(i, j)| {
            let last = match (&j.last_run, &j.last_result) {
                (Some(at), Some(r)) => format!(" | last run {}: {}", crate::history::ago(*at), crate::tools::clip(r.lines().next().unwrap_or(""), 160)),
                _ => String::new(),
            };
            format!("{}. {} | folder {} | mode {} | {}{last}", i + 1, describe_when(&j.when), j.folder, j.mode.label(), crate::tools::clip(&j.task, 300))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// What a task created in this mode can do when it runs, in a sentence for the user.
pub fn caution(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Full => "It runs with full access: it can change files and run commands without asking.",
        PermissionMode::AutoEdit => "It can change files in this project; commands it would have to ask about are refused.",
        PermissionMode::Plan => "It runs in plan mode: it only reads and reports.",
        PermissionMode::Ask => "It runs in ask mode, so file changes and commands are refused (nobody is there to say yes). It can still read, search and report. Switch mode with shift+tab and add it again if it should do more.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(when: When, created: u64, last_run: Option<u64>) -> Job {
        Job {
            id: "a".into(),
            name: String::new(),
            when,
            folder: ".".into(),
            task: "t".into(),
            mode: PermissionMode::Ask,
            enabled: true,
            timezone: None,
            model: None,
            effort: None,
            max_retries: 0,
            retry_backoff_secs: 30,
            deliver_to: Vec::new(),
            on_success: None,
            on_failure: None,
            created,
            last_run,
            last_result: None,
            recent_runs: Vec::new(),
            script: None,
            max_runs: None,
            run_count: 0,
            running: false,
        }
    }

    #[test]
    fn timings_are_read_and_written_back() {
        assert_eq!(parse_when(&["every", "2h", "check"]).unwrap(), (When::Every { minutes: 120 }, 2));
        assert_eq!(parse_when(&["every", "30m"]).unwrap().0, When::Every { minutes: 30 });
        assert_eq!(parse_when(&["weekdays", "9:05"]).unwrap().0, When::Daily { hour: 9, minute: 5, weekdays_only: true });
        assert!(parse_when(&["every", "1m"]).is_err() && parse_when(&["daily", "25:00"]).is_err() && parse_when(&["sometimes", "x"]).is_err() && parse_when(&["daily"]).is_err());
        // Multi-byte UTF-8 units must return an error cleanly instead of panicking on byte boundary.
        assert!(parse_when(&["every", "5分"]).is_err());
        assert!(parse_when(&["every", "5é"]).is_err());
        assert!(parse_when(&["every", ""]).is_err());
        assert_eq!(describe_when(&When::Every { minutes: 120 }), "every 2h");
        assert_eq!(describe_when(&When::Daily { hour: 9, minute: 5, weekdays_only: false }), "daily 09:05");
        // "once" with a time alone is the next time the clock shows it; with a date it is that day.
        let noon = Local.with_ymd_and_hms(2026, 11, 18, 12, 0, 0).single().unwrap().timestamp() as u64;
        assert_eq!(parse_when_at(&["once", "12:30", "do", "it"], noon).unwrap(), (When::Once { at: noon + 1800 }, 2));
        assert_eq!(parse_when_at(&["once", "11:00"], noon).unwrap().0, When::Once { at: noon + 23 * 3600 });
        assert_eq!(parse_when_at(&["once", "2026-11-19", "12:00", "x"], noon).unwrap(), (When::Once { at: noon + 24 * 3600 }, 3));
        assert!(parse_when_at(&["once", "2026-11-17", "12:00"], noon).unwrap_err().contains("passed"));
        assert!(parse_when_at(&["once", "2029-01-01", "12:00"], noon).is_err() && parse_when_at(&["once", "2026-11-19"], noon).is_err() && parse_when_at(&["once", "soon"], noon).is_err());
        assert_eq!(describe_when(&When::Once { at: noon }), "once 2026-11-18 12:00");
    }

    // The child exits abruptly after writing the same durable records used by
    // a claim, result or send. Use a separate test home and no channel targets.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn roadmap_recovery_after_interrupted_process() {
        let now = crate::history::now();
        if let Some(home) = std::env::var_os("LSCODE_TEST_SCHEDULE_CRASH_HOME") {
            let dir = PathBuf::from(home);
            assert!(dir.parent() == Some(std::env::temp_dir().as_path()));
            assert!(dir.file_name().unwrap().to_string_lossy().starts_with("lscode-crash-"));
            crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir));
            let mut jobs = Vec::new();
            for (id, phase) in [
                ("claimed", Phase::Running), ("result", Phase::Result), ("send", Phase::Delivering),
                ("sent", Phase::Delivered), ("paused", Phase::Prepared), ("chain", Phase::Chaining),
            ] {
                let mut j = job(When::Every { minutes: 1440 }, now, Some(now));
                j.id = id.into();
                j.running = phase == Phase::Running;
                j.enabled = id != "paused";
                let mut run = Occurrence::prepare(&j, now);
                if !matches!(phase, Phase::Running | Phase::Prepared) {
                    run.outcome = Some(HeadlessRunOutcome { ok: true, status: "done".into(), answer: "saved result".into(), errors: vec![], duration_ms: 12 });
                }
                assert!(run.store(&j, phase));
                if id == "send" {
                    std::fs::write(home_dir().join("simulated-delivery"), "sent once").unwrap();
                }
                jobs.push(j);
            }
            save(&jobs).unwrap();
            std::process::exit(23);
        }
        let dir = std::env::temp_dir().join(format!("lscode-crash-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "schedule::tests::roadmap_recovery_after_interrupted_process"])
            .env("LSCODE_TEST_SCHEDULE_CRASH_HOME", &dir).output().unwrap();
        assert_eq!(child.status.code(), Some(23), "{child:?}");
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.clone()));
        // Run two real scheduler ticks on the paused Tokio clock.
        assert!(tokio::time::timeout(Duration::from_secs(45), run(Default::default())).await.is_err());
        let restored = load();
        assert_eq!(restored.len(), 6);
        for j in restored {
            let state: Occurrence = serde_json::from_slice(&std::fs::read(handoff_path(&j)).unwrap()).unwrap();
            assert!(!j.running);
            match j.id.as_str() {
                "result" => {
                    assert_eq!(state.phase, Phase::Complete);
                    assert_eq!(j.recent_runs.len(), 1);
                    assert_eq!(j.last_result.as_deref(), Some("saved result"));
                }
                "sent" => assert_eq!(state.phase, Phase::Complete),
                "paused" => assert!(!j.enabled && state.phase == Phase::Prepared),
                "claimed" | "send" | "chain" => {
                    assert!(!j.enabled && state.phase == Phase::Review);
                    assert!(j.last_result.unwrap().contains("Review effects"));
                    assert!(j.recent_runs.is_empty());
                }
                _ => unreachable!(),
            }
        }
        assert_eq!(std::fs::read_to_string(dir.join("simulated-delivery")).unwrap(), "sent once");
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn recover_only_safe_handoffs() {
        let mut j = job(When::Every { minutes: 5 }, 100, None);
        let mut run = Occurrence::prepare(&j, 400);
        assert_eq!(run.id, Occurrence::prepare(&j, 400).id);
        assert_eq!(run.recover(&j), Phase::Prepared);
        for phase in [Phase::Running, Phase::Delivering, Phase::Chaining] {
            run.phase = phase;
            assert_eq!(run.recover(&j), Phase::Review);
        }
        run.outcome = Some(HeadlessRunOutcome { ok: true, status: "done".into(), answer: "result".into(), errors: vec![], duration_ms: 30 });
        for phase in [Phase::Result, Phase::Delivered, Phase::Complete] {
            run.phase = phase;
            let reload: Occurrence = serde_json::from_slice(&serde_json::to_vec(&run).unwrap()).unwrap();
            assert_eq!(reload.recover(&j), phase);
        }
        run.phase = Phase::Delivered;
        j.task.push('!');
        assert_eq!(run.recover(&j), Phase::Review);
        j.enabled = false;
        assert!(!due(&j, 800));
    }

    #[test]
    fn jobs_come_due_once_per_slot() {
        let every = When::Every { minutes: 10 };
        assert!(!due(&job(every.clone(), 1000, None), 1000 + 599));
        assert!(due(&job(every.clone(), 1000, None), 1000 + 600));
        assert!(!due(&job(every, 1000, Some(5000)), 5000 + 30));

        // 12:00 local time on a fixed day, built from the local clock so the test holds in any timezone.
        let noon = Local.with_ymd_and_hms(2026, 11, 18, 12, 0, 0).single().unwrap().timestamp() as u64;
        let daily = When::Daily { hour: 12, minute: 0, weekdays_only: false };
        assert!(!due(&job(daily.clone(), noon - 7200, None), noon - 60), "not before its time");
        assert!(due(&job(daily.clone(), noon - 7200, None), noon + 30), "at its time");
        assert!(!due(&job(daily.clone(), noon - 7200, Some(noon + 30)), noon + 90), "only once");
        assert!(!due(&job(daily.clone(), noon + 600, None), noon + 900), "a job made after today's time waits for tomorrow");
        assert!(!due(&job(daily, noon - 7200, None), noon + 2 * 3600), "a slot missed by hours is skipped");
        // A one-time task runs once at its moment, and is not run late.
        let once = When::Once { at: noon };
        assert!(!due(&job(once.clone(), noon - 7200, None), noon - 1) && due(&job(once.clone(), noon - 7200, None), noon + 20));
        assert!(!due(&job(once.clone(), noon - 7200, Some(noon + 20)), noon + 40), "only once");
        assert!(!due(&job(once.clone(), noon - 7200, None), noon + 2 * 3600) && missed(&job(once.clone(), noon - 7200, None), noon + 2 * 3600));
        assert!(!missed(&job(once.clone(), noon - 7200, None), noon + 60) && !missed(&job(once.clone(), noon - 7200, Some(noon)), noon + 2 * 3600));
        assert!(stale(&job(once.clone(), 0, Some(noon)), noon + KEEP_DONE) && !stale(&job(once, 0, Some(noon)), noon + 3600));
        assert!(!stale(&job(When::Every { minutes: 10 }, 0, Some(noon)), noon + 10 * KEEP_DONE), "only one-time tasks are taken off");
        // 2026-11-21 is a Saturday.
        let saturday = Local.with_ymd_and_hms(2026, 11, 21, 12, 0, 30).single().unwrap().timestamp() as u64;
        assert!(!due(&job(When::Daily { hour: 12, minute: 0, weekdays_only: true }, 0, None), saturday));
    }

    #[test]
    fn wave6_cron_parser_timezones_next_runs_and_pause() {
        // 1. 5-field cron + macros + `in` / `at` parse accurately.
        assert!(parse_cron_expr("*/15 9-17 * JAN-DEC MON-FRI").is_ok());
        assert!(parse_cron_expr("@weekdays").is_ok());
        assert!(parse_cron_expr("99 * * * *").is_err());
        assert!(parse_cron_expr("* * *").is_err());

        let base = 1_763_460_000u64; // 2025-11-18 10:00:00 UTC (Tuesday)
        let (w_in, used_in) = parse_when_at(&["in", "30m", "check"], base).unwrap();
        assert_eq!(used_in, 2);
        assert_eq!(w_in, When::Once { at: base + 1800 });

        let (w_cron, used_c) = parse_when_at(&["cron", "0 9 * * 1-5", "tz", "UTC", "run"], base).unwrap();
        assert_eq!(used_c, 4);
        assert_eq!(w_cron, When::Cron { expr: "0 9 * * 1-5".into(), tz: Some("UTC".into()) });

        // 2. next_fire_times returns 3 strictly ascending future UTC 09:00 weekday slots (skipping Sat/Sun!).
        // 2026-11-20 is Friday 08:00:00 UTC.
        let fri_8am = FixedOffset::east_opt(0).unwrap().with_ymd_and_hms(2026, 11, 20, 8, 0, 0).single().unwrap().timestamp() as u64;
        let next3 = next_fire_times(&w_cron, fri_8am, Some("UTC"), 3);
        assert_eq!(next3.len(), 3);
        let fmt = |ts: u64| FixedOffset::east_opt(0).unwrap().timestamp_opt(ts as i64, 0).single().unwrap().format("%Y-%m-%d %H:%M").to_string();
        assert_eq!(fmt(next3[0]), "2026-11-20 09:00"); // Friday
        assert_eq!(fmt(next3[1]), "2026-11-23 09:00"); // Monday (skipped Sat+Sun!)
        assert_eq!(fmt(next3[2]), "2026-11-24 09:00"); // Tuesday

        // 3. Timezone offsets resolve accurately (Asia/Karachi = +05:00, Asia/Kolkata = +05:30).
        assert_eq!(resolve_tz_offset(Some("Asia/Karachi")).local_minus_utc(), 5 * 3600);
        assert_eq!(resolve_tz_offset(Some("Asia/Kolkata")).local_minus_utc(), 5 * 3600 + 1800);

        // 4. Paused job is never due.
        let mut paused = job(When::Every { minutes: 5 }, 1000, None);
        paused.enabled = false;
        assert!(!due(&paused, 10_000));
    }

    #[test]
    fn cron_respects_dst_and_quoted_whitespace_split_expressions() {
        let sched = parse_cron_expr("0 9 * * *").unwrap();
        let ts = |y, m, d, h, min| {
            NaiveDate::from_ymd_opt(y, m, d)
                .unwrap()
                .and_hms_opt(h, min, 0)
                .unwrap()
                .and_utc()
                .timestamp() as u64
        };
        // Summer in New York (EDT = UTC-4): 09:00 EDT == 13:00 UTC.
        assert_eq!(sched.next_fires(ts(2026, 7, 15, 0, 0), Some("America/New_York"), 1)[0], ts(2026, 7, 15, 13, 0));
        // Winter in New York (EST = UTC-5): 09:00 EST == 14:00 UTC.
        assert_eq!(sched.next_fires(ts(2026, 1, 15, 0, 0), Some("America/New_York"), 1)[0], ts(2026, 1, 15, 14, 0));
        // Crossing US spring-forward day (2026-03-08): 09:00 EDT == 13:00 UTC.
        assert_eq!(sched.next_fires(ts(2026, 3, 8, 0, 0), Some("America/New_York"), 1)[0], ts(2026, 3, 8, 13, 0));
        // Crossing US fall-back day (2026-11-01): 09:00 EST == 14:00 UTC.
        assert_eq!(sched.next_fires(ts(2026, 11, 1, 0, 0), Some("America/New_York"), 1)[0], ts(2026, 11, 1, 14, 0));
        // Fixed abbreviations keep distinct offsets.
        assert_eq!(resolve_tz_offset_at(Some("EST"), ts(2026, 7, 15, 0, 0)).local_minus_utc(), -5 * 3600);
        assert_eq!(resolve_tz_offset_at(Some("EDT"), ts(2026, 1, 15, 0, 0)).local_minus_utc(), -4 * 3600);
        // EU & AU DST + half-hour offset (Asia/Kolkata 09:00 IST == 03:30 UTC).
        assert_eq!(resolve_tz_offset_at(Some("Europe/London"), ts(2026, 7, 15, 0, 0)).local_minus_utc(), 3600);
        assert_eq!(resolve_tz_offset_at(Some("Europe/London"), ts(2026, 1, 15, 0, 0)).local_minus_utc(), 0);
        assert_eq!(resolve_tz_offset_at(Some("Australia/Sydney"), ts(2026, 1, 15, 0, 0)).local_minus_utc(), 11 * 3600);
        assert_eq!(resolve_tz_offset_at(Some("Australia/Sydney"), ts(2026, 7, 15, 0, 0)).local_minus_utc(), 10 * 3600);
        assert_eq!(sched.next_fires(ts(2026, 7, 15, 0, 0), Some("Asia/Kolkata"), 1)[0], ts(2026, 7, 15, 3, 30));

        // Exact quoted example from HELP, split on whitespace the way HTTP/CLI callers do.
        let words: Vec<&str> = "cron \"0 9 * * 1-5\"".split_whitespace().collect();
        assert_eq!(parse_when(&words).unwrap(), (When::Cron { expr: "0 9 * * 1-5".into(), tz: None }, 6));
        let words_sq: Vec<&str> = "cron '0 9 * * 1-5' tz America/New_York run".split_whitespace().collect();
        assert_eq!(
            parse_when(&words_sq).unwrap(),
            (When::Cron { expr: "0 9 * * 1-5".into(), tz: Some("America/New_York".into()) }, 8)
        );
        let words_spaced: Vec<&str> = "cron \" 0 9 * * 1-5 \"".split_whitespace().collect();
        assert_eq!(parse_when(&words_spaced).unwrap(), (When::Cron { expr: "0 9 * * 1-5".into(), tz: None }, 8));
    }

    #[test]
    fn the_saved_list_survives_a_bad_part_and_a_cut_short_run_can_be_resumed() {
        let dir = std::env::temp_dir().join(format!("lscode-sched-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(dir.clone()));
        add(When::Every { minutes: 30 }, &dir, "first", PermissionMode::Ask).unwrap();
        add(When::Every { minutes: 45 }, &dir, "second", PermissionMode::Ask).unwrap();

        // One entry that this LS Code cannot understand (a newer one wrote it, or a hand did).
        // The list used to read as empty then, and the next task added was saved over all the others.
        let mut entries: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(path()).unwrap()).unwrap();
        entries.push(json!({ "id": 5, "when": "some day" }));
        std::fs::write(path(), serde_json::to_string(&entries).unwrap()).unwrap();
        assert_eq!(load().len(), 2, "the tasks that can be read are kept");
        add(When::Every { minutes: 60 }, &dir, "third", PermissionMode::Ask).unwrap();
        assert_eq!(load().iter().map(|j| j.task.as_str()).collect::<Vec<_>>(), ["first", "second", "third"]);
        let aside: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("schedules.unreadable-")).collect();
        assert_eq!(aside.len(), 1, "the file as it was is kept, once: {aside:?}");
        assert!(std::fs::read_to_string(dir.join(&aside[0])).unwrap().contains("some day"));

        // A time zone that is not known is refused when the task is made, not run by the local clock.
        let zone = |name: &str| JobOptions { timezone: Some(name.to_string()), ..Default::default() };
        let daily = When::Daily { hour: 9, minute: 0, weekdays_only: false };
        let refused = add_with_options(daily.clone(), &dir, "t", PermissionMode::Ask, zone("Asia/Manila")).unwrap_err();
        assert!(refused.contains("Asia/Manila") && refused.contains("+08:00"), "{refused}");
        assert!(add_with_options(When::Cron { expr: "0 9 * * *".into(), tz: Some("Mars/Olympus".into()) }, &dir, "t", PermissionMode::Ask, JobOptions::default()).is_err());
        for known in ["+08:00", "UTC-5", "utc", "local", "America/New_York", "Asia/Karachi"] {
            assert!(check_timezone(Some(known)).is_ok(), "{known}");
        }
        assert!(add_with_options(daily, &dir, "fourth", PermissionMode::Ask, zone("+08:00")).is_ok());
        assert_eq!(load().len(), 4);

        // A run that was cut short turned its task off. Turning the task on again closes that run:
        // the service used to turn it off again at its next look, every time.
        let job = load()[0].clone();
        let mut run = Occurrence::prepare(&job, 500);
        assert!(run.store(&job, Phase::Review));
        assert!(update(&job.id, |j| j.enabled = false));
        let on = set_enabled(&job.id, true).unwrap();
        assert!(on.enabled);
        assert!(on.last_result.as_deref().unwrap().contains("cut short"));
        let state: Occurrence = serde_json::from_slice(&std::fs::read(handoff_path(&job)).unwrap()).unwrap();
        assert_eq!(state.phase, Phase::Complete);
        assert_eq!(state.recover(&on), Phase::Complete, "nothing is left for the service to turn the task off for");
        // A run that is under way is not closed by the same switch.
        let other = load()[1].clone();
        let mut live = Occurrence::prepare(&other, 600);
        assert!(live.store(&other, Phase::Running));
        set_enabled(&other.id, true).unwrap();
        let state: Occurrence = serde_json::from_slice(&std::fs::read(handoff_path(&other)).unwrap()).unwrap();
        assert_eq!(state.phase, Phase::Running);

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_task_is_found_by_its_id_before_its_number() {
        let job = |id: &str| Job { id: id.to_string(), ..serde_json::from_value(json!({ "id": "x", "when": { "kind": "daily", "hour": 9, "minute": 0, "weekdays_only": false }, "folder": ".", "task": "t", "mode": "ask", "enabled": true, "created": 1 })).unwrap() };
        let jobs = vec![job("ab12cd34"), job("23722035"), job("00000001"), job("ffffffff")];
        assert_eq!(place_of(&jobs, "23722035"), Some(1), "an id of digits only is still an id");
        assert_eq!(place_of(&jobs, "00000001"), Some(2), "and is not the first task because it reads as 1");
        assert_eq!(place_of(&jobs, "1"), Some(0), "a number names a place in the list");
        assert_eq!(place_of(&jobs, " 4 "), Some(3));
        assert_eq!(place_of(&jobs, "0"), None);
        assert_eq!(place_of(&jobs, "5"), None);
        assert_eq!(place_of(&jobs, "nothing"), None);
        for _ in 0..500 {
            let id = new_job_id();
            assert!(id.len() == 8 && id.parse::<u64>().is_err(), "{id}");
        }
    }

    #[test]
    fn a_cron_task_runs_late_within_the_hour_and_only_a_failure_is_tried_again() {
        let at = |h, min| NaiveDate::from_ymd_opt(2026, 7, 15).unwrap().and_hms_opt(h, min, 0).unwrap().and_utc().timestamp() as u64;
        let nine = When::Cron { expr: "0 9 * * *".into(), tz: Some("UTC".into()) };
        let created = at(0, 0);
        assert!(!when_due(&nine, created, None, None, at(8, 59)));
        assert!(when_due(&nine, created, None, None, at(9, 0)));
        // The computer was asleep at 09:00 and woke at 09:10, or 09:59. "daily 09:00" ran then; this did not.
        assert!(when_due(&nine, created, None, None, at(9, 10)));
        assert!(when_due(&nine, created, None, None, at(9, 59)));
        assert!(!when_due(&nine, created, None, None, at(10, 1)), "not more than an hour late");
        // Once it has run, the same moment is not run again.
        assert!(!when_due(&nine, created, Some(at(9, 10)), None, at(9, 11)));
        // Many moments missed are one late run, not many.
        let often = When::Cron { expr: "*/5 * * * *".into(), tz: Some("UTC".into()) };
        assert!(when_due(&often, created, Some(at(8, 0)), None, at(8, 47)));
        assert!(!when_due(&often, created, Some(at(8, 47)), None, at(8, 48)));
        assert!(when_due(&often, created, Some(at(8, 47)), None, at(8, 50)));
        // A task made at 09:30 does not run for the 09:00 that was before it.
        assert!(!when_due(&nine, at(9, 30), None, None, at(9, 31)));

        assert!(worth_another_try("failed"));
        for ended in ["done", "budget", "cancelled", "timeout", "not_run"] {
            assert!(!worth_another_try(ended), "{ended}");
        }
    }

    #[tokio::test]
    async fn update_in_place_script_watchdog_max_runs_and_global_pause() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&root).unwrap();
        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(root.join("home")));
        assert!(!is_all_paused());
        set_all_paused(true).unwrap();
        assert!(is_all_paused());
        set_all_paused(false).unwrap();
        assert!(!is_all_paused());

        let j = add_with_options(
            When::Every { minutes: 30 },
            &root,
            "Initial",
            PermissionMode::AutoEdit,
            JobOptions { name: "Watch".into(), script: Some("echo hi-watchdog".into()), max_runs: Some(2), ..Default::default() },
        ).unwrap();
        let edited = update_by_id(&j.id, JobPatch { name: Some("Watch2".into()), max_runs: Some(Some(3)), ..Default::default() }).unwrap();
        assert_eq!(edited.id, j.id);
        assert_eq!(edited.created, j.created);
        assert_eq!(edited.name, "Watch2");
        assert_eq!(edited.max_runs, Some(3));
        assert_eq!(edited.script.as_deref(), Some("echo hi-watchdog"));

        let res = run_script_detailed(&root, "echo hi-watchdog").await;
        assert!(res.ok && res.answer.contains("hi-watchdog"), "{res:?}");

        crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = None);
        std::fs::remove_dir_all(root).unwrap();
    }
}
