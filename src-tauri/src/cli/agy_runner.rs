use crate::cli::process_util::run_cli_command;
use crate::error::{QuiverError, QuiverResult};
use crate::importers::local::parse_agy_login_status;
use crate::models::{ActiveConversationInfo, Provider, QuotaPool, QuotaSnapshot, QuotaWindow};
use crate::platform::PlatformAdapter;
use crate::util::redact::redact_secrets;
use chrono::Utc;
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

static RE_UUID_LINE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})\s+(.+)$")
        .unwrap()
});

/// 抽象官方 `agy` CLI 操作，方便对四步事务状态机与 `finally` 回切做纯内存单元测试。
pub trait AgyCliOps: Send + Sync {
    fn query_usage(&self) -> QuiverResult<QuotaSnapshot>;
    fn login_status_email(&self) -> QuiverResult<Option<String>>;
    fn list_active_conversations(&self) -> QuiverResult<Vec<ActiveConversationInfo>>;
}

pub struct RealAgyCliOps {
    platform: Arc<dyn PlatformAdapter>,
    tmp_dir: PathBuf,
}

impl RealAgyCliOps {
    pub fn new(platform: Arc<dyn PlatformAdapter>, tmp_dir: PathBuf) -> Self {
        Self { platform, tmp_dir }
    }

    fn resolve_bin(&self) -> QuiverResult<PathBuf> {
        self.platform
            .resolve_cli(Provider::Agy)
            .ok_or_else(|| QuiverError::Cli("未检测到本机 agy 官方 CLI".to_string()))
    }
}

impl AgyCliOps for RealAgyCliOps {
    fn query_usage(&self) -> QuiverResult<QuotaSnapshot> {
        let bin = self.resolve_bin()?;
        let out = run_cli_command(
            &bin,
            &["usage", "--json"],
            &[],
            Some(&self.tmp_dir),
            Duration::from_secs(30),
        )?;

        if out.status_code == 0 {
            if let Ok(snap) = parse_agy_usage_json(&out.stdout) {
                return Ok(snap);
            }
        }

        // 旧版回退：agy -p "/usage" --output-format json
        let fb = run_cli_command(
            &bin,
            &["-p", "/usage", "--output-format", "json"],
            &[],
            Some(&self.tmp_dir),
            Duration::from_secs(45),
        )?;
        if fb.status_code == 0 {
            return parse_agy_usage_json(&fb.stdout);
        }

        let err_detail = if !out.stderr.trim().is_empty() {
            out.stderr.trim()
        } else if !out.stdout.trim().is_empty() {
            out.stdout.trim()
        } else {
            fb.stderr.trim()
        };
        Err(QuiverError::Cli(format!(
            "agy usage 执行失败: {}",
            redact_secrets(err_detail)
        )))
    }

    fn login_status_email(&self) -> QuiverResult<Option<String>> {
        let bin = self.resolve_bin()?;
        let out = run_cli_command(
            &bin,
            &["login", "--status"],
            &[],
            Some(&self.tmp_dir),
            Duration::from_secs(15),
        )?;
        if out.status_code != 0 {
            return Ok(None);
        }
        Ok(parse_agy_login_status(&out.stdout))
    }

    fn list_active_conversations(&self) -> QuiverResult<Vec<ActiveConversationInfo>> {
        let bin = self.resolve_bin()?;
        let out = run_cli_command(
            &bin,
            &["conversations", "list", "--limit", "0"],
            &[],
            Some(&self.tmp_dir),
            Duration::from_secs(15),
        )?;
        if out.status_code != 0 {
            return Ok(Vec::new());
        }
        Ok(parse_agy_conversations_list(&out.stdout))
    }
}

pub fn parse_agy_usage_json(stdout: &str) -> QuiverResult<QuotaSnapshot> {
    let val: Value = serde_json::from_str(stdout.trim())?;
    let mut pools = Vec::new();

    if let Some(groups) = val
        .get("command")
        .and_then(|c| c.get("data"))
        .and_then(|d| d.get("groups"))
        .and_then(Value::as_array)
    {
        for group in groups {
            let raw_name = group
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Unknown");
            let lower = raw_name.to_lowercase();
            let (pool_id, pool_name) = if lower.contains("gemini") {
                ("gemini".to_string(), "Gemini 模型池".to_string())
            } else if lower.contains("claude") || lower.contains("gpt") || lower.contains("3p") {
                ("third_party".to_string(), "Claude / GPT 第三方池".to_string())
            } else {
                (lower.replace(' ', "_"), raw_name.to_string())
            };

            let mut windows = Vec::new();
            if let Some(buckets) = group.get("buckets").and_then(Value::as_array) {
                for b in buckets {
                    let bid = b.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                    let w_str = b.get("window").and_then(Value::as_str).unwrap_or("");
                    let (window_kind, label) = if w_str == "5h" || bid.contains("5h") {
                        ("5h".to_string(), "5 小时窗口".to_string())
                    } else if w_str == "weekly" || bid.contains("weekly") {
                        ("7d".to_string(), "7 天周限额".to_string())
                    } else {
                        (
                            "other".to_string(),
                            b.get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("限额")
                                .to_string(),
                        )
                    };

                    let rem_frac = b
                        .get("remaining_fraction")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                        .clamp(0.0, 1.0);
                    let remaining_percent = (rem_frac * 1000.0).round() / 10.0;
                    let used_percent = ((100.0 - remaining_percent).clamp(0.0, 100.0) * 10.0).round() / 10.0;
                    let reset_at = b
                        .get("reset_time")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());

                    windows.push(QuotaWindow {
                        id: if bid.is_empty() {
                            format!("{pool_id}-{window_kind}")
                        } else {
                            bid
                        },
                        label,
                        window_kind,
                        remaining_percent,
                        used_percent,
                        reset_at,
                        reset_text: None,
                    });
                }
            }

            // 5h 在前，7d 在后
            windows.sort_by_key(|w| match w.window_kind.as_str() {
                "5h" => 0,
                "7d" => 1,
                _ => 2,
            });

            pools.push(QuotaPool {
                id: pool_id,
                name: pool_name,
                windows,
            });
        }
    }

    // 兜底：若没有 command.data.groups，解析 TSV response
    if pools.is_empty() {
        if let Some(resp_tsv) = val.get("response").and_then(Value::as_str) {
            pools = parse_agy_tsv_response(resp_tsv);
        }
    }

    if pools.is_empty() {
        return Err(QuiverError::Cli(
            "agy usage 返回中未包含可用额度分组数据".to_string(),
        ));
    }

    // Gemini 池排前，Claude/GPT 第三方池排后
    pools.sort_by_key(|p| match p.id.as_str() {
        "gemini" => 0,
        "third_party" => 1,
        _ => 2,
    });

    Ok(QuotaSnapshot {
        windows: Vec::new(),
        pools,
        plan: None,
        queried_at: Utc::now().to_rfc3339(),
        last_wake_at: None,
        error: None,
    })
}

fn parse_agy_tsv_response(tsv: &str) -> Vec<QuotaPool> {
    let mut gemini_wins = Vec::new();
    let mut tp_wins = Vec::new();
    for line in tsv.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 4 {
            continue;
        }
        let group = cols[0].to_lowercase();
        let kind_s = cols[1].to_lowercase();
        let pct = cols[2]
            .trim()
            .trim_end_matches('%')
            .parse::<f64>()
            .unwrap_or(0.0)
            .clamp(0.0, 100.0);
        let reset = cols[3].trim();
        let (wk, label) = if kind_s.contains("five hour") || kind_s.contains("5") {
            ("5h".to_string(), "5 小时窗口".to_string())
        } else {
            ("7d".to_string(), "7 天周限额".to_string())
        };
        let win = QuotaWindow {
            id: format!("{}-{}", if group.contains("gemini") { "gemini" } else { "3p" }, wk),
            label,
            window_kind: wk,
            remaining_percent: pct,
            used_percent: ((100.0 - pct).clamp(0.0, 100.0) * 10.0).round() / 10.0,
            reset_at: if reset.is_empty() {
                None
            } else {
                Some(reset.to_string())
            },
            reset_text: None,
        };
        if group.contains("gemini") {
            gemini_wins.push(win);
        } else {
            tp_wins.push(win);
        }
    }
    let mut pools = Vec::new();
    if !gemini_wins.is_empty() {
        pools.push(QuotaPool {
            id: "gemini".to_string(),
            name: "Gemini 模型池".to_string(),
            windows: gemini_wins,
        });
    }
    if !tp_wins.is_empty() {
        pools.push(QuotaPool {
            id: "third_party".to_string(),
            name: "Claude / GPT 第三方池".to_string(),
            windows: tp_wins,
        });
    }
    pools
}

pub fn parse_agy_conversations_list(stdout: &str) -> Vec<ActiveConversationInfo> {
    let mut active = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        let Some(caps) = RE_UUID_LINE.captures(trimmed) else {
            continue;
        };
        let id = caps[1].to_string();
        let rest = &caps[2];
        // 查找独立词 "active"（忽略大小写）
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        if let Some(pos) = tokens.iter().position(|t| t.eq_ignore_ascii_case("active")) {
            let title = if pos + 1 < tokens.len() {
                tokens[pos + 1..].join(" ")
            } else {
                "(untitled)".to_string()
            };
            active.push(ActiveConversationInfo {
                id,
                status: "active".to_string(),
                title,
            });
        }
    }
    active
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_agy_usage_json() {
        let sample = r#"{
          "status": "SUCCESS",
          "response": "Gemini Models\tWeekly Limit Remaining\t96%\t2026-12-27T12:47:44Z\n",
          "command": {
            "name": "usage",
            "data": {
              "groups": [
                {
                  "name": "Gemini Models",
                  "buckets": [
                    {"id": "gemini-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 0.9575, "reset_time": "2026-12-27T12:47:44Z"},
                    {"id": "gemini-5h", "name": "Five Hour Limit Remaining", "window": "5h", "remaining_fraction": 0.9711, "reset_time": "2026-12-20T22:05:10Z"}
                  ]
                },
                {
                  "name": "Claude and GPT models",
                  "buckets": [
                    {"id": "3p-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 0.9620, "reset_time": "2026-12-25T08:41:25Z"},
                    {"id": "3p-5h", "name": "Five Hour Limit Remaining", "window": "5h", "remaining_fraction": 0.9271, "reset_time": "2026-12-20T22:16:32Z"}
                  ]
                }
              ]
            }
          }
        }"#;

        let snap = parse_agy_usage_json(sample).unwrap();
        assert_eq!(snap.pools.len(), 2);
        assert_eq!(snap.pools[0].id, "gemini");
        assert_eq!(snap.pools[0].windows[0].window_kind, "5h");
        assert_eq!(snap.pools[0].windows[0].remaining_percent, 97.1);
        assert_eq!(snap.pools[0].windows[1].window_kind, "7d");
        assert_eq!(snap.pools[0].windows[1].remaining_percent, 95.8);

        assert_eq!(snap.pools[1].id, "third_party");
        assert_eq!(snap.pools[1].windows[0].remaining_percent, 92.7);
        assert_eq!(snap.pools[1].windows[1].remaining_percent, 96.2);
    }

    #[test]
    fn test_parse_agy_conversations_list() {
        let sample = "Saved conversations: 2 (total 1.2 MB)\n\n\
            ID                                    SIZE      MODIFIED          STATUS  TITLE\n\
            e414ea0e-d64e-4ae2-b5dc-184a19abec5d  384.0 KB  2026-11-05 21:56  idle    (untitled)\n\
            2bf2e0ac-5faa-4df9-8073-373048dd278d  512.0 KB  2026-12-21 01:55  active  Build Quiver App\n";

        let active = parse_agy_conversations_list(sample);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, "2bf2e0ac-5faa-4df9-8073-373048dd278d");
        assert_eq!(active[0].title, "Build Quiver App");
    }
}
