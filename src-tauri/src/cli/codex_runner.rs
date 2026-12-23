use crate::cli::process_util::augmented_path;
use crate::error::{QuiverError, QuiverResult};
use crate::models::{AccountRecord, Provider, QuotaSnapshot, QuotaWindow};
use crate::platform::PlatformAdapter;
use crate::util::redact::redact_secrets;
use crate::vault::VaultStore;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// 通过官方 `codex app-server` stdio JSON-RPC 调用 `account/rateLimits/read` 获取额度。
/// 单副本原则：激活账号直接走默认环境（不传 CODEX_HOME）；非激活账号注入隔离目录 CODEX_HOME。
pub fn query_codex_quota(
    store: &VaultStore,
    platform: &dyn PlatformAdapter,
    account: &AccountRecord,
) -> QuiverResult<QuotaSnapshot> {
    let bin = platform
        .resolve_cli(Provider::Codex)
        .ok_or_else(|| QuiverError::Cli("未检测到本机 codex 官方 CLI".to_string()))?;

    let cwd = store.tmp_work_dir()?;
    let vault_dir = if !account.is_active {
        let dir = store.codex_vault_dir(&account.id);
        if !dir.join("auth.json").exists() {
            return Err(QuiverError::NotFound(
                "该 Codex 账号的隔离凭证文件不存在".to_string(),
            ));
        }
        Some(dir)
    } else {
        None
    };

    query_codex_quota_at(&bin, vault_dir.as_deref(), &cwd)
}

/// 在指定的 `CODEX_HOME` 与工作目录中通过官方 `codex app-server` 查询额度。
pub fn query_codex_quota_at(
    bin: &Path,
    codex_home: Option<&Path>,
    cwd: &Path,
) -> QuiverResult<QuotaSnapshot> {
    let mut cmd = Command::new(bin);
    crate::cli::process_util::configure_no_window(&mut cmd);
    cmd.arg("app-server")
        .env("PATH", augmented_path())
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(home) = codex_home {
        cmd.env("CODEX_HOME", home);
    }

    let mut child = cmd.spawn().map_err(|e| {
        QuiverError::Cli(format!(
            "启动 codex app-server 失败: {}",
            redact_secrets(&e.to_string())
        ))
    })?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| QuiverError::Cli("无法获取 codex app-server stdin".to_string()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| QuiverError::Cli("无法获取 codex app-server stdout".to_string()))?;
    let stderr = child.stderr.take();

    let (tx, rx) = mpsc::channel::<String>();
    let reader_handle = thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let err_handle = thread::spawn(move || {
        let mut buf = String::new();
        if let Some(mut e) = stderr {
            use std::io::Read;
            let _ = e.read_to_string(&mut buf);
        }
        buf
    });

    let send_msg = |w: &mut std::process::ChildStdin, val: &Value| -> QuiverResult<()> {
        let line = serde_json::to_string(val)?;
        w.write_all(line.as_bytes())?;
        w.write_all(b"\n")?;
        w.flush()?;
        Ok(())
    };

    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "clientInfo": { "name": "quiver", "version": "0.1.0" }
        }
    });
    let init_ok = send_msg(&mut stdin, &init_req);
    if let Err(e) = init_ok {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut got_init = false;
    let mut rate_limit_resp: Option<Value> = None;

    while Instant::now() < deadline {
        let remain = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remain.min(Duration::from_millis(500))) {
            Ok(line) => {
                let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if !got_init && msg.get("id").and_then(Value::as_i64) == Some(1) {
                    if let Some(err) = msg.get("error") {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(QuiverError::Cli(format!(
                            "codex app-server 初始化失败: {}",
                            redact_secrets(&err.to_string())
                        )));
                    }
                    got_init = true;
                    let _ = send_msg(
                        &mut stdin,
                        &json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
                    );
                    let _ = send_msg(
                        &mut stdin,
                        &json!({"jsonrpc": "2.0", "id": 2, "method": "account/rateLimits/read", "params": {}}),
                    );
                } else if msg.get("id").and_then(Value::as_i64) == Some(2) {
                    rate_limit_resp = Some(msg);
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    let _ = reader_handle.join();
    let stderr_str = err_handle.join().unwrap_or_default();

    let Some(resp) = rate_limit_resp else {
        let hint = if stderr_str.trim().is_empty() {
            "超时或未收到响应".to_string()
        } else {
            redact_secrets(stderr_str.trim())
        };
        return Err(QuiverError::Cli(format!(
            "codex app-server 读取额度失败: {hint}"
        )));
    };

    parse_codex_rate_limits(&resp)
}

pub fn parse_codex_rate_limits(resp: &Value) -> QuiverResult<QuotaSnapshot> {
    if let Some(err) = resp.get("error") {
        return Err(QuiverError::Cli(format!(
            "Codex 返回错误: {}",
            redact_secrets(&err.to_string())
        )));
    }
    let result = resp
        .get("result")
        .ok_or_else(|| QuiverError::Cli("Codex 响应缺少 result 字段".to_string()))?;
    let rl = result
        .get("rateLimits")
        .ok_or_else(|| QuiverError::Cli("Codex 响应缺少 rateLimits 字段".to_string()))?;

    let plan = rl
        .get("planType")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut windows = Vec::new();
    for (slot_id, key) in [("primary", "primary"), ("secondary", "secondary")] {
        if let Some(win) = rl.get(key).filter(|v| v.is_object()) {
            let used = win
                .get("usedPercent")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                .clamp(0.0, 100.0);
            let remaining = (100.0 - used).clamp(0.0, 100.0);
            let mins = win
                .get("windowDurationMins")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let (window_kind, label) = classify_codex_window(mins);
            let reset_at = win
                .get("resetsAt")
                .and_then(Value::as_i64)
                .and_then(|ts| DateTime::from_timestamp(ts, 0))
                .map(|dt| dt.to_rfc3339());

            windows.push(QuotaWindow {
                id: format!("codex-{slot_id}-{window_kind}"),
                label,
                window_kind,
                remaining_percent: (remaining * 10.0).round() / 10.0,
                used_percent: (used * 10.0).round() / 10.0,
                reset_at,
                reset_text: None,
            });
        }
    }

    // 5h 排前，7d 排后
    windows.sort_by_key(|w| match w.window_kind.as_str() {
        "5h" => 0,
        "7d" => 1,
        _ => 2,
    });

    Ok(QuotaSnapshot {
        windows,
        pools: Vec::new(),
        plan,
        queried_at: Utc::now().to_rfc3339(),
        last_wake_at: None,
        error: None,
    })
}

fn classify_codex_window(mins: i64) -> (String, String) {
    match mins {
        240..=360 => ("5h".to_string(), "5 小时窗口".to_string()),
        9000..=11520 => ("7d".to_string(), "7 天周限额".to_string()),
        m if m > 0 && m % 1440 == 0 => ("other".to_string(), format!("{} 天窗口", m / 1440)),
        m if m > 0 && m % 60 == 0 => ("other".to_string(), format!("{} 小时窗口", m / 60)),
        _ => ("other".to_string(), "限额窗口".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_codex_rate_limits_prolite() {
        let resp = json!({
            "id": 2,
            "result": {
                "rateLimits": {
                    "primary": {
                        "usedPercent": 18,
                        "windowDurationMins": 10080,
                        "resetsAt": 1798346438
                    },
                    "secondary": null,
                    "planType": "prolite"
                }
            }
        });
        let snap = parse_codex_rate_limits(&resp).unwrap();
        assert_eq!(snap.plan.as_deref(), Some("prolite"));
        assert_eq!(snap.windows.len(), 1);
        assert_eq!(snap.windows[0].window_kind, "7d");
        assert_eq!(snap.windows[0].used_percent, 18.0);
        assert_eq!(snap.windows[0].remaining_percent, 82.0);
        assert!(snap.windows[0].reset_at.is_some());
    }

    #[test]
    fn test_parse_codex_rate_limits_dual_window() {
        let resp = json!({
            "id": 2,
            "result": {
                "rateLimits": {
                    "primary": { "usedPercent": 42, "windowDurationMins": 300, "resetsAt": 1798000000 },
                    "secondary": { "usedPercent": 85, "windowDurationMins": 10080, "resetsAt": 1798500000 },
                    "planType": "pro"
                }
            }
        });
        let snap = parse_codex_rate_limits(&resp).unwrap();
        assert_eq!(snap.windows.len(), 2);
        assert_eq!(snap.windows[0].window_kind, "5h");
        assert_eq!(snap.windows[0].remaining_percent, 58.0);
        assert_eq!(snap.windows[1].window_kind, "7d");
        assert_eq!(snap.windows[1].used_percent, 85.0);
    }
}
