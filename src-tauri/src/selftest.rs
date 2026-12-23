use crate::cli::agy_runner::AgyCliOps;
use crate::cli::agy_tx::{detect_agy_conflicts, make_real_agy_cli_ops};
use crate::cli::codex_runner;
use crate::commands::build_environment_info;
use crate::importers;
use crate::models::Provider;
use crate::platform::PlatformAdapter;
use crate::util::jwt::extract_jwt_exp;
use crate::util::redact::mask_email;
use crate::vault::VaultStore;
use chrono::{DateTime, Utc};
use std::sync::Arc;
use tauri::{AppHandle, Emitter};

/// 仅当环境变量 `QUIVER_SELFTEST=1` 时由启动钩子触发一次只读/安全端到端验证。
/// 严禁切换真实默认账号、严禁终止进程、严禁唤醒、严禁输出任何 Token 明文。
pub fn run_selftest(
    app: AppHandle,
    platform: Arc<dyn PlatformAdapter>,
    vault: Arc<VaultStore>,
) {
    println!("[selftest] === Quiver 端到端安全自检启动 ===");

    // 1. 环境与 CLI 版本
    let env = build_environment_info(platform.as_ref());
    println!(
        "[selftest] OS={}/{} cc_switch={} cockpit={}",
        env.os, env.arch, env.cc_switch_detected, env.cockpit_detected
    );
    for cli in &env.clis {
        println!(
            "[selftest] CLI {:?}: available={} version={:?} path={:?}",
            cli.provider, cli.available, cli.version, cli.path
        );
    }

    // 2. 全量导入（CC Switch + Cockpit Tools + 本机当前登录）
    match importers::import_all(&vault, platform.as_ref()) {
        Ok(rep) => {
            println!(
                "[selftest] import_all: added={} updated={} skipped={} warnings={}",
                rep.added,
                rep.updated,
                rep.skipped,
                rep.warnings.len()
            );
        }
        Err(e) => {
            println!("[selftest] import_all ERROR: {}", e.safe_message());
        }
    }

    let codex_list = vault.list_accounts_by_provider(Provider::Codex).unwrap_or_default();
    let agy_list = vault.list_accounts_by_provider(Provider::Agy).unwrap_or_default();
    let claude_list = vault.list_accounts_by_provider(Provider::Claude).unwrap_or_default();
    println!(
        "[selftest] vault counts: codex={} agy={} claude={}",
        codex_list.len(),
        agy_list.len(),
        claude_list.len()
    );

    // 3. 激活 Codex 账号查额度（单副本默认环境）
    if let Some(active_codex) = codex_list.iter().find(|a| a.is_active) {
        match codex_runner::query_codex_quota(&vault, platform.as_ref(), active_codex) {
            Ok(snap) => {
                if let Ok(updated) = vault.save_quota_snapshot(&active_codex.id, &snap) {
                    let _ = app.emit("account-updated", &updated);
                }
                let summary: Vec<String> = snap
                    .windows
                    .iter()
                    .map(|w| format!("{}:{:.1}%rem", w.window_kind, w.remaining_percent))
                    .collect();
                println!(
                    "[selftest] active codex ({}) quota OK: plan={:?} windows=[{}]",
                    mask_email(&active_codex.email),
                    snap.plan,
                    summary.join(", ")
                );
            }
            Err(e) => println!(
                "[selftest] active codex ({}) quota ERROR: {}",
                mask_email(&active_codex.email),
                e.safe_message()
            ),
        }
    } else {
        println!("[selftest] active codex: NONE");
    }

    // 4. 激活 agy 账号查额度（双池解析，不切号）
    if let Some(active_agy) = agy_list.iter().find(|a| a.is_active) {
        match make_real_agy_cli_ops(Arc::clone(&platform), &vault)
            .and_then(|ops| ops.query_usage())
        {
            Ok(snap) => {
                if let Ok(updated) = vault.save_quota_snapshot(&active_agy.id, &snap) {
                    let _ = app.emit("account-updated", &updated);
                }
                let pool_summary: Vec<String> = snap
                    .pools
                    .iter()
                    .map(|p| {
                        let ws: Vec<String> = p
                            .windows
                            .iter()
                            .map(|w| format!("{}:{:.1}%rem", w.window_kind, w.remaining_percent))
                            .collect();
                        format!("{}({})", p.id, ws.join(","))
                    })
                    .collect();
                println!(
                    "[selftest] active agy ({}) quota OK: pools=[{}]",
                    mask_email(&active_agy.email),
                    pool_summary.join(" | ")
                );
            }
            Err(e) => println!(
                "[selftest] active agy ({}) quota ERROR: {}",
                mask_email(&active_agy.email),
                e.safe_message()
            ),
        }
    } else {
        println!("[selftest] active agy: NONE");
    }

    // 5. agy 冲突检测（只读报告，绝不调用轮换或杀进程）
    if let Ok(cli_ops) = make_real_agy_cli_ops(Arc::clone(&platform), &vault) {
        match detect_agy_conflicts(platform.as_ref(), &cli_ops) {
            Ok(rep) => {
                println!(
                    "[selftest] detect_agy_conflicts: requires_confirmation={} desktop_running={} desktop_process_count={} cli_sessions={} active_convs={} recent_writes={}",
                    rep.requires_confirmation(),
                    rep.desktop_running,
                    rep.desktop_process_count,
                    rep.cli_sessions.len(),
                    rep.active_conversations.len(),
                    rep.recent_writes.len()
                );
            }
            Err(e) => println!("[selftest] detect_agy_conflicts ERR: {}", e.safe_message()),
        }
    }

    // 6. 检查一个非激活 Codex 账号（对齐官方规则：有 JWT exp 时仅要求 exp > now+1h；无 exp 时才要求 last_refresh < 8d-1h，避免触发 refresh_token 轮换）
    let now_ts = Utc::now().timestamp();
    let mut tested_inactive = false;
    for candidate in codex_list.iter().filter(|a| !a.is_active) {
        if let Ok(auth) = vault.read_codex_credential(&candidate.id) {
            let at_exp = auth
                .get("tokens")
                .and_then(|t| t.get("access_token"))
                .and_then(|v| v.as_str())
                .and_then(extract_jwt_exp);
            let lr_ts = auth
                .get("last_refresh")
                .and_then(|v| v.as_str())
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp())
                .unwrap_or(0);
            let safe_no_rotation = match at_exp {
                Some(exp) => exp > now_ts + 3600,
                None => lr_ts > 0 && now_ts - lr_ts < 8 * 86400 - 3600,
            };
            if safe_no_rotation {
                match codex_runner::query_codex_quota(&vault, platform.as_ref(), candidate) {
                    Ok(snap) => {
                        if let Ok(updated) = vault.save_quota_snapshot(&candidate.id, &snap) {
                            let _ = app.emit("account-updated", &updated);
                        }
                        println!(
                            "[selftest] inactive codex ({}) CODEX_HOME isolated quota OK: windows={}",
                            mask_email(&candidate.email),
                            snap.windows.len()
                        );
                    }
                    Err(e) => {
                        println!(
                            "[selftest] inactive codex ({}) isolated quota ERR: {}",
                            mask_email(&candidate.email),
                            e.safe_message()
                        );
                    }
                }
                tested_inactive = true;
                break;
            }
        }
    }
    if !tested_inactive {
        println!("[selftest] inactive codex isolated query SKIPPED: no inactive account has fresh access_token (exp > now+1h) without triggering refresh_token rotation");
    }

    println!("[selftest] === DONE ===");
}
