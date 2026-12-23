#![cfg(target_os = "windows")]

use crate::error::{QuiverError, QuiverResult};
use crate::models::{Provider, RunningProcessInfo};
use crate::platform::{PlatformAdapter, PlatformPaths, ProcessEntry};
use std::path::PathBuf;
use std::time::Duration;

/// Windows 平台适配预留实现骨架（后续接入 Windows Credential Manager / Win32 进程管理）。
pub struct WindowsPlatformAdapter;

impl WindowsPlatformAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl PlatformAdapter for WindowsPlatformAdapter {
    fn os_name(&self) -> &'static str {
        "windows"
    }

    fn keychain_read(&self, _service: &str, _account: &str) -> QuiverResult<Option<String>> {
        Err(QuiverError::Message(
            "Windows Credential Manager 适配尚未实现".to_string(),
        ))
    }

    fn keychain_write(&self, _service: &str, _account: &str, _secret: &str) -> QuiverResult<()> {
        Err(QuiverError::Message(
            "Windows Credential Manager 适配尚未实现".to_string(),
        ))
    }

    fn keychain_delete(&self, _service: &str, _account: &str) -> QuiverResult<()> {
        Err(QuiverError::Message(
            "Windows Credential Manager 适配尚未实现".to_string(),
        ))
    }

    fn resolve_cli(&self, _provider: Provider) -> Option<PathBuf> {
        None
    }

    fn cli_version(&self, _provider: Provider) -> Option<String> {
        None
    }

    fn paths(&self) -> PlatformPaths {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("C:\\Users\\Default"));
        let app_data_dir = dirs::data_dir()
            .unwrap_or_else(|| home.join("AppData\\Roaming"))
            .join("com.quiver.desktop");
        PlatformPaths {
            codex_auth: home.join(".codex\\auth.json"),
            claude_dir: home.join(".claude"),
            claude_json: home.join(".claude.json"),
            cc_switch_dir: home.join(".cc-switch"),
            cockpit_dirs: vec![home.join(".antigravity_cockpit")],
            agy_brain_dirs: vec![home.join(".gemini\\antigravity\\brain")],
            agy_cli_token_file: home.join(".gemini\\antigravity-cli\\antigravity-oauth-token"),
            agy_wal_files: vec![home.join(".gemini\\antigravity\\conversation_summaries.db-wal")],
            home,
            app_data_dir,
        }
    }

    fn list_processes(&self) -> QuiverResult<Vec<ProcessEntry>> {
        Err(QuiverError::Message("Windows 进程检测适配尚未实现".to_string()))
    }

    fn detect_provider_processes(
        &self,
        _provider: Provider,
    ) -> QuiverResult<Vec<RunningProcessInfo>> {
        Err(QuiverError::Message("Windows 进程检测适配尚未实现".to_string()))
    }

    fn terminate_processes(
        &self,
        _processes: &[RunningProcessInfo],
        _timeout: Duration,
    ) -> QuiverResult<()> {
        Err(QuiverError::Message("Windows 进程终止适配尚未实现".to_string()))
    }

    fn encode_agy_keychain_secret(&self, payload_json: &str) -> String {
        payload_json.to_string()
    }
}
