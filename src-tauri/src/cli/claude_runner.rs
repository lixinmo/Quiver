use crate::cli::process_util::augmented_path;
use crate::error::{QuiverError, QuiverResult};
use crate::models::{AccountRecord, Provider, QuotaSnapshot, QuotaWindow};
use crate::platform::PlatformAdapter;
use crate::util::redact::redact_secrets;
use crate::vault::VaultStore;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Local, NaiveDate, NaiveTime, TimeZone, Utc};
use once_cell::sync::Lazy;
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use regex::Regex;
use serde_json::Value;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

static RE_ANSI: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07]*\x07|\x1b[@-Z\\-_]").unwrap());
static RE_PCT_USED: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)(\d+(?:\.\d+)?)\s*%\s*(used|remaining|left)").unwrap());
static RE_RESETS: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)Resets?\s+([^\r\n]+)").unwrap());
static RE_TRAILING_TZ: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s*\([^)]*\)\s*$").unwrap());
static RE_CLAUDE_RESET_DT: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)^(?:(jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?\s+(\d{1,2})(?:,?\s*(\d{4}))?(?:\s*,\s*(?:at\s+)?|\s+at\s+|\s+))?(\d{1,2})(?::(\d{2}))?\s*(am|pm)$",
    )
    .unwrap()
});

/// 将 Claude `/usage` 输出中的重置文案（如 `"4:00pm (Asia/Shanghai)"`、
/// `"Dec 25 at 10:00am (Asia/Shanghai)"`、`"3pm"`）按本地时区解析为 UTC 时间戳。
pub fn parse_claude_reset_text(text: &str, now: DateTime<Local>) -> Option<DateTime<Utc>> {
    let stripped = RE_TRAILING_TZ.replace(text, "");
    let cleaned = stripped.trim().to_ascii_lowercase();
    let cleaned = cleaned.strip_prefix("at ").unwrap_or(&cleaned).trim();

    let caps = RE_CLAUDE_RESET_DT.captures(cleaned)?;

    let hour12: u32 = caps.get(4)?.as_str().parse().ok()?;
    if !(1..=12).contains(&hour12) {
        return None;
    }
    let minute: u32 = match caps.get(5) {
        Some(m) => m.as_str().parse().ok()?,
        None => 0,
    };
    if minute > 59 {
        return None;
    }
    let ampm = caps.get(6)?.as_str();
    let hour24 = match ampm {
        "am" => {
            if hour12 == 12 {
                0
            } else {
                hour12
            }
        }
        "pm" => {
            if hour12 == 12 {
                12
            } else {
                hour12 + 12
            }
        }
        _ => return None,
    };
    let time = NaiveTime::from_hms_opt(hour24, minute, 0)?;

    let local_dt = if let (Some(mon_m), Some(day_m)) = (caps.get(1), caps.get(2)) {
        let month: u32 = match mon_m.as_str() {
            "jan" => 1,
            "feb" => 2,
            "mar" => 3,
            "apr" => 4,
            "may" => 5,
            "jun" => 6,
            "jul" => 7,
            "aug" => 8,
            "sep" => 9,
            "oct" => 10,
            "nov" => 11,
            "dec" => 12,
            _ => return None,
        };
        let day: u32 = day_m.as_str().parse().ok()?;
        let explicit_year: Option<i32> = match caps.get(3) {
            Some(y) => Some(y.as_str().parse().ok()?),
            None => None,
        };
        let year = explicit_year.unwrap_or_else(|| now.year());
        let date = NaiveDate::from_ymd_opt(year, month, day)?;
        let cand = Local.from_local_datetime(&date.and_time(time)).earliest()?;
        if explicit_year.is_none() && cand < now - ChronoDuration::days(1) {
            let next_date = NaiveDate::from_ymd_opt(year + 1, month, day)?;
            Local
                .from_local_datetime(&next_date.and_time(time))
                .earliest()?
        } else {
            cand
        }
    } else {
        let today = now.date_naive();
        let cand = Local.from_local_datetime(&today.and_time(time)).earliest()?;
        if cand < now - ChronoDuration::minutes(1) {
            let tomorrow = today + ChronoDuration::days(1);
            Local
                .from_local_datetime(&tomorrow.and_time(time))
                .earliest()?
        } else {
            cand
        }
    };

    Some(local_dt.with_timezone(&Utc))
}

/// 通过后台隐藏 PTY 驱动官方 `claude` CLI 发送 `/usage` 并解析 5h / 7d 额度。
/// 单副本原则：当前激活号不传 CLAUDE_CONFIG_DIR；非激活号注入隔离目录。
pub fn query_claude_quota(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    account: &AccountRecord,
) -> QuiverResult<QuotaSnapshot> {
    let bin = platform
        .resolve_cli(Provider::Claude)
        .ok_or_else(|| QuiverError::Cli("未检测到本机 claude 官方 CLI".to_string()))?;

    let cwd = store.tmp_work_dir()?;
    let isolated_dir = if !account.is_active {
        Some(store.claude_vault_dir(&account.id))
    } else {
        None
    };

    let result = query_claude_quota_at(&bin, isolated_dir.as_deref(), &cwd);

    // 若为非激活隔离号，顺带将作用域 Keychain 里可能续期的凭证同步回 Quiver 备份
    if isolated_dir.is_some() {
        if let Ok(latest) = store.read_claude_credential(platform, &account.id) {
            let _ = store.write_claude_credential(platform, &account.id, &latest);
        }
    }

    result
}

/// 在指定的 `CLAUDE_CONFIG_DIR` 与工作目录中通过后台隐藏 PTY 查询 Claude `/usage` 额度（不回写 vault）。
pub fn query_claude_quota_at(
    bin: &Path,
    config_dir: Option<&Path>,
    cwd: &Path,
) -> QuiverResult<QuotaSnapshot> {
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: 40,
            cols: 120,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| QuiverError::Cli(format!("创建伪终端 PTY 失败: {}", e)))?;

    #[cfg(windows)]
    let mut cmd = {
        let ext = bin.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat") {
            let mut c = CommandBuilder::new("cmd.exe");
            c.arg("/C");
            c.arg(bin);
            c
        } else {
            CommandBuilder::new(bin)
        }
    };
    #[cfg(not(windows))]
    let mut cmd = CommandBuilder::new(bin);

    cmd.env("PATH", augmented_path());
    cmd.env("TERM", "xterm-256color");
    cmd.env("NO_COLOR", "1");
    cmd.cwd(cwd);

    if let Some(dir) = config_dir {
        let dir_s = dir
            .to_string_lossy()
            .trim_end_matches(&['/', '\\'][..])
            .to_string();
        cmd.env("CLAUDE_CONFIG_DIR", &dir_s);
    }

    let mut child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| QuiverError::Cli(format!("在 PTY 中启动 claude 失败: {}", e)))?;
    drop(pair.slave);

    let mut reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| QuiverError::Cli(format!("读取 PTY 输出失败: {}", e)))?;
    let mut writer = pair
        .master
        .take_writer()
        .map_err(|e| QuiverError::Cli(format!("打开 PTY 写入流失败: {}", e)))?;

    let buf = Arc::new(Mutex::new(String::new()));
    let last_rx = Arc::new(Mutex::new(Instant::now()));
    let buf_clone = Arc::clone(&buf);
    let last_rx_clone = Arc::clone(&last_rx);

    let reader_handle = thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&chunk[..n]);
                    if let Ok(mut guard) = buf_clone.lock() {
                        guard.push_str(&text);
                    }
                    if let Ok(mut t) = last_rx_clone.lock() {
                        *t = Instant::now();
                    }
                }
            }
        }
    });

    let start = Instant::now();
    let timeout = Duration::from_secs(45);
    let mut sent_trust = false;
    let mut sent_usage = false;
    let mut usage_sent_at: Option<Instant> = None;

    while start.elapsed() < timeout {
        thread::sleep(Duration::from_millis(250));
        let clean = {
            let raw = buf.lock().map(|g| g.clone()).unwrap_or_default();
            strip_ansi(&raw)
        };
        let lower = clean.to_lowercase();

        if !sent_trust
            && (lower.contains("do you trust")
                || lower.contains("trust this folder")
                || lower.contains("yes, proceed"))
        {
            let _ = writer.write_all(b"\r");
            let _ = writer.flush();
            sent_trust = true;
            continue;
        }

        let quiet_ms = last_rx
            .lock()
            .map(|t| t.elapsed().as_millis())
            .unwrap_or(0);

        if !sent_usage
            && (clean.contains('❯')
                || lower.contains("try \"")
                || (start.elapsed() >= Duration::from_secs(3) && quiet_ms >= 1500))
        {
            let _ = writer.write_all(b"/usage\r");
            let _ = writer.flush();
            sent_usage = true;
            usage_sent_at = Some(Instant::now());
            continue;
        }

        if sent_usage {
            let has_metrics = lower.contains("% used")
                || lower.contains("% remaining")
                || lower.contains("current week")
                || lower.contains("current session");
            let after_send = usage_sent_at.map(|t| t.elapsed()).unwrap_or_default();
            if has_metrics && (lower.contains("week") || after_send >= Duration::from_secs(6)) {
                thread::sleep(Duration::from_millis(600));
                break;
            }
            if lower.contains("not logged in")
                || lower.contains("please login")
                || lower.contains("run /login")
            {
                break;
            }
        }
    }

    let _ = writer.write_all(b"\x1b/exit\r");
    let _ = writer.flush();
    thread::sleep(Duration::from_millis(300));
    let _ = child.kill();
    let _ = child.wait();
    drop(writer);
    drop(pair.master);
    let _ = reader_handle.join();

    let final_raw = buf.lock().map(|g| g.clone()).unwrap_or_default();
    parse_claude_usage_output(&final_raw)
}

pub fn strip_ansi(raw: &str) -> String {
    RE_ANSI.replace_all(raw, "").into_owned()
}

pub fn parse_claude_usage_output(raw: &str) -> QuiverResult<QuotaSnapshot> {
    let clean = strip_ansi(raw);
    let lower = clean.to_lowercase();
    if lower.contains("not logged in") || lower.contains("invalid api key") {
        return Err(QuiverError::Cli(
            "Claude 账号未登录或凭证已失效，请重新登录".to_string(),
        ));
    }

    let mut windows = Vec::new();
    let lines: Vec<&str> = clean.lines().collect();

    if let Some(win) = extract_claude_section(
        &lines,
        &["current session", "5-hour", "5 hour", "session"],
        "claude-5h",
        "5 小时窗口",
        "5h",
    ) {
        windows.push(win);
    }
    if let Some(win) = extract_claude_section(
        &lines,
        &["current week (all models)", "current week", "7-day", "weekly"],
        "claude-7d",
        "7 天周限额",
        "7d",
    ) {
        windows.push(win);
    }

    if windows.is_empty() {
        return Err(QuiverError::Cli(format!(
            "未能从 claude /usage 输出中解析出额度信息（输出片段：{}）",
            redact_secrets(&clean.chars().take(180).collect::<String>())
        )));
    }

    Ok(QuotaSnapshot {
        windows,
        pools: Vec::new(),
        plan: None,
        queried_at: Utc::now().to_rfc3339(),
        last_wake_at: None,
        error: None,
    })
}

fn extract_claude_section(
    lines: &[&str],
    headers: &[&str],
    id: &str,
    label: &str,
    window_kind: &str,
) -> Option<QuotaWindow> {
    let start_idx = lines.iter().position(|line| {
        let l = line.to_lowercase();
        headers.iter().any(|h| l.contains(h))
    })?;

    let slice = &lines[start_idx..lines.len().min(start_idx + 6)];
    let mut used_opt = None;
    let mut reset_text = None;

    for line in slice {
        if used_opt.is_none() {
            if let Some(caps) = RE_PCT_USED.captures(line) {
                if let Ok(val) = caps[1].parse::<f64>() {
                    let kind = caps[2].to_lowercase();
                    let used = if kind == "used" {
                        val.clamp(0.0, 100.0)
                    } else {
                        (100.0 - val).clamp(0.0, 100.0)
                    };
                    used_opt = Some(used);
                }
            }
        }
        if reset_text.is_none() {
            if let Some(caps) = RE_RESETS.captures(line) {
                let txt = caps[1].trim().to_string();
                if !txt.is_empty() {
                    reset_text = Some(txt);
                }
            }
        }
    }

    let used = used_opt?;
    let remaining = (100.0 - used).clamp(0.0, 100.0);
    let reset_at = reset_text
        .as_deref()
        .and_then(|txt| parse_claude_reset_text(txt, Local::now()))
        .map(|dt| dt.to_rfc3339());
    Some(QuotaWindow {
        id: id.to_string(),
        label: label.to_string(),
        window_kind: window_kind.to_string(),
        remaining_percent: (remaining * 10.0).round() / 10.0,
        used_percent: (used * 10.0).round() / 10.0,
        reset_at,
        reset_text,
    })
}

/// 解析 `claude -p ... --output-format json` 输出中的 `rate_limits` 字段。
pub fn parse_claude_print_rate_limits(stdout: &str) -> Option<Vec<QuotaWindow>> {
    let json_val = serde_json::from_str::<Value>(stdout.trim()).ok()?;
    let rl = json_val.get("rate_limits")?;
    let mut windows = Vec::new();
    for (k, id, label, wk) in [
        ("five_hour", "claude-5h", "5 小时窗口", "5h"),
        ("seven_day", "claude-7d", "7 天周限额", "7d"),
    ] {
        if let Some(entry) = rl.get(k) {
            if let Some(util) = entry.get("utilization").and_then(Value::as_f64) {
                let used = if util <= 1.0 { util * 100.0 } else { util }.clamp(0.0, 100.0);
                let rem = (100.0 - used).clamp(0.0, 100.0);
                let reset_at = entry
                    .get("resets_at")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                windows.push(QuotaWindow {
                    id: id.to_string(),
                    label: label.to_string(),
                    window_kind: wk.to_string(),
                    remaining_percent: (rem * 10.0).round() / 10.0,
                    used_percent: (used * 10.0).round() / 10.0,
                    reset_at,
                    reset_text: None,
                });
            }
        }
    }
    if windows.is_empty() {
        None
    } else {
        Some(windows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_claude_usage_ansi_tui() {
        let sample = "\x1b[1mStatus / Usage\x1b[0m\n\n\
            Current session\n\
            \x1b[32m████░░░░░░░░░░░░░░░░\x1b[0m 22% used\n\
            Resets 4:00pm (Asia/Shanghai)\n\n\
            Current week (all models)\n\
            \x1b[33m█████████████████░░░\x1b[0m 86% used\n\
            Resets Dec 25 at 10:00am (Asia/Shanghai)\n";

        let snap = parse_claude_usage_output(sample).unwrap();
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].window_kind, "5h");
        assert_eq!(snap.windows[0].used_percent, 22.0);
        assert_eq!(snap.windows[0].remaining_percent, 78.0);
        assert_eq!(
            snap.windows[0].reset_text.as_deref(),
            Some("4:00pm (Asia/Shanghai)")
        );
        assert!(snap.windows[0].reset_at.is_some());

        assert_eq!(snap.windows[1].window_kind, "7d");
        assert_eq!(snap.windows[1].used_percent, 86.0);
        assert_eq!(snap.windows[1].remaining_percent, 14.0);
        assert_eq!(
            snap.windows[1].reset_text.as_deref(),
            Some("Dec 25 at 10:00am (Asia/Shanghai)")
        );
        assert!(snap.windows[1].reset_at.is_some());
    }

    #[test]
    fn test_parse_claude_reset_text() {
        let mk_local = |y: i32, m: u32, d: u32, h: u32, min: u32| -> DateTime<Local> {
            let naive = NaiveDate::from_ymd_opt(y, m, d)
                .unwrap()
                .and_hms_opt(h, min, 0)
                .unwrap();
            Local.from_local_datetime(&naive).earliest().unwrap()
        };

        // 1. "4:00pm (Asia/Shanghai)" at 10:00 -> same day 16:00
        let now_10 = mk_local(2026, 12, 21, 10, 0);
        assert_eq!(
            parse_claude_reset_text("4:00pm (Asia/Shanghai)", now_10),
            Some(mk_local(2026, 12, 21, 16, 0).with_timezone(&Utc))
        );

        // 2. "3pm" at 16:00 -> next day 15:00
        let now_16 = mk_local(2026, 12, 21, 16, 0);
        assert_eq!(
            parse_claude_reset_text("3pm", now_16),
            Some(mk_local(2026, 12, 22, 15, 0).with_timezone(&Utc))
        );

        // 3. "Dec 25 at 10:00am (Asia/Shanghai)" on Dec 21 -> same year Dec 25 10:00
        assert_eq!(
            parse_claude_reset_text("Dec 25 at 10:00am (Asia/Shanghai)", now_10),
            Some(mk_local(2026, 12, 25, 10, 0).with_timezone(&Utc))
        );

        // 4. "Dec 25, 2026 10am" -> 2026-12-25 10:00
        assert_eq!(
            parse_claude_reset_text("Dec 25, 2026 10am", now_10),
            Some(mk_local(2026, 12, 25, 10, 0).with_timezone(&Utc))
        );

        // 5. "soon" -> None
        assert_eq!(parse_claude_reset_text("soon", now_10), None);
    }
}
