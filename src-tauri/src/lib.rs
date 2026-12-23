pub mod auto_refresh;
pub mod cli;
pub mod commands;
pub mod error;
pub mod importers;
pub mod models;
pub mod platform;
pub mod renewal;
pub mod selftest;
pub mod state;
pub mod switcher;
pub mod util;
pub mod vault;
pub mod wake;

use crate::cli::agy_tx::AgyTxCoordinator;
use crate::state::AppState;
use crate::vault::VaultStore;
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::Manager;

fn show_main(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .setup(|app| {
            let platform = platform::current();
            let app_data_dir = platform.paths().app_data_dir;
            let vault = Arc::new(
                VaultStore::open(app_data_dir)
                    .map_err(|e| std::io::Error::other(e.safe_message()))?,
            );

            // 启动自检：若上次 agy 临时轮换因异常中断，立即恢复原激活账号
            if let Ok(recovered) = vault.recover_pending_agy_rollback(platform.as_ref()) {
                if recovered {
                    println!("[quiver] 检测到未完成的 Antigravity 事务回滚标记，已自动恢复原激活账号。");
                }
            }

            // 清理上次异常中断遗留的临时唤醒沙盒（先按新鲜度抢救可能已刷新的凭证）
            wake::sandbox::recover_and_cleanup_sandboxes(&vault, platform.as_ref());

            // 清理 vault 目录下历史上积攒的 CLI 缓存（只保留核心凭证文件）
            let pruned_bytes = vault.prune_vault_caches();
            println!("[quiver] 已清理 vault 缓存 {} 字节", pruned_bytes);

            // 启动时只读回填缺失套餐等级的 Antigravity 账号（不联网、不改凭证）
            let _ = importers::cockpit::backfill_agy_tiers(&vault, platform.as_ref());

            let agy_tx = Arc::new(AgyTxCoordinator::new());
            let renewal = renewal::spawn(
                app.handle().clone(),
                Arc::clone(&vault),
                Arc::clone(&platform),
                Arc::clone(&agy_tx),
            );
            let wake = wake::init(
                app.handle().clone(),
                Arc::clone(&vault),
                Arc::clone(&platform),
                renewal.clone(),
            );
            let auto_refresh = auto_refresh::spawn(wake.ctx.clone());

            let state = AppState {
                platform: Arc::clone(&platform),
                vault: Arc::clone(&vault),
                agy_tx,
                renewal,
                wake,
                auto_refresh,
            };
            app.manage(state);

            // 菜单栏托盘：关闭窗口时隐藏到托盘，保证后台唤醒计划持续运行
            let show_item = MenuItem::with_id(app, "show", "显示 Quiver", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "退出 Quiver", true, None::<&str>)?;
            let tray_menu = Menu::with_items(app, &[&show_item, &quit_item])?;

            let mut tray_builder = TrayIconBuilder::with_id("main-tray")
                .tooltip("Quiver")
                .menu(&tray_menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app_handle, event| match event.id.as_ref() {
                    "show" => show_main(app_handle),
                    "quit" => app_handle.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }
            tray_builder.build(app)?;

            if std::env::var("QUIVER_SELFTEST").ok().as_deref() == Some("1") {
                let handle = app.handle().clone();
                let plat_clone = Arc::clone(&platform);
                let vault_clone = Arc::clone(&vault);
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(800));
                    selftest::run_selftest(handle, plat_clone, vault_clone);
                });
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_environment,
            commands::list_accounts,
            commands::import_from_cc_switch,
            commands::import_from_cockpit,
            commands::import_all,
            commands::capture_current,
            commands::update_label,
            commands::update_tags,
            commands::delete_account,
            commands::resync_account,
            commands::check_switch_conflicts,
            commands::switch_account,
            commands::detect_agy_conflicts,
            commands::stop_agy_batch,
            commands::query_quota,
            commands::get_wake_config,
            commands::set_wake_config,
            commands::list_wake_models,
            commands::wake_now,
            commands::get_wake_overview,
            commands::refresh_group,
            commands::get_renewal_settings,
            commands::set_renewal_settings,
            commands::get_auto_refresh_settings,
            commands::set_auto_refresh_settings,
        ])
        .build(tauri::generate_context!())
        .expect("构建 Quiver 桌面应用失败");

    app.run(|_app_handle, _event| {
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Reopen { .. } = _event {
            show_main(_app_handle);
        }
    });
}
