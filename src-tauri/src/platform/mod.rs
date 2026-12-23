use crate::error::QuiverResult;
use crate::models::{Provider, RunningProcessInfo};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(target_os = "windows")]
pub mod windows;

#[derive(Debug, Clone)]
pub struct ProcessEntry {
    pub pid: u32,
    pub ppid: u32,
    pub args: String,
}

#[derive(Debug, Clone)]
pub struct PlatformPaths {
    pub home: PathBuf,
    pub app_data_dir: PathBuf,
    pub codex_auth: PathBuf,
    pub claude_dir: PathBuf,
    pub claude_json: PathBuf,
    pub cc_switch_dir: PathBuf,
    pub cockpit_dirs: Vec<PathBuf>,
    pub agy_brain_dirs: Vec<PathBuf>,
    pub agy_cli_token_file: PathBuf,
    pub agy_wal_files: Vec<PathBuf>,
}

/// 跨平台系统适配接口：所有操作系统专属的钥匙串、路径、进程与信号控制
/// 均封装在此 Trait 之下，业务层禁止硬编码 macOS/Windows 命令。
pub trait PlatformAdapter: Send + Sync {
    fn os_name(&self) -> &'static str;
    fn arch_name(&self) -> &'static str {
        std::env::consts::ARCH
    }

    fn keychain_read(&self, service: &str, account: &str) -> QuiverResult<Option<String>>;
    fn keychain_write(&self, service: &str, account: &str, secret: &str) -> QuiverResult<()>;
    fn keychain_delete(&self, service: &str, account: &str) -> QuiverResult<()>;

    fn resolve_cli(&self, provider: Provider) -> Option<PathBuf>;
    fn cli_version(&self, provider: Provider) -> Option<String>;
    fn paths(&self) -> PlatformPaths;

    fn list_processes(&self) -> QuiverResult<Vec<ProcessEntry>>;
    fn detect_provider_processes(&self, provider: Provider) -> QuiverResult<Vec<RunningProcessInfo>>;
    fn terminate_processes(
        &self,
        processes: &[RunningProcessInfo],
        timeout: Duration,
    ) -> QuiverResult<()>;

    fn launch_app(&self, _app_path: &str) -> QuiverResult<()> {
        Err(crate::error::QuiverError::Message(
            "当前平台暂不支持自动启动应用".to_string(),
        ))
    }

    fn claude_keychain_account(&self) -> String {
        std::env::var("USER")
            .ok()
            .or_else(|| std::env::var("LOGNAME").ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "claude-code-user".to_string())
    }

    fn claude_keychain_service(&self, config_dir: Option<&Path>) -> String {
        compute_claude_keychain_service(config_dir)
    }

    /// 读取官方 `claude` CLI 的 OAuth 凭据 JSON（macOS 走系统钥匙串，Windows 走 `.credentials.json`）。
    fn claude_cli_oauth_read(&self, config_dir: Option<&Path>) -> QuiverResult<Option<String>> {
        let svc = self.claude_keychain_service(config_dir);
        let acct = self.claude_keychain_account();
        self.keychain_read(&svc, &acct)
    }

    /// 写入官方 `claude` CLI 的 OAuth 凭据 JSON。
    fn claude_cli_oauth_write(
        &self,
        config_dir: Option<&Path>,
        oauth_compact_json: &str,
    ) -> QuiverResult<()> {
        let svc = self.claude_keychain_service(config_dir);
        let acct = self.claude_keychain_account();
        self.keychain_write(&svc, &acct, oauth_compact_json)
    }

    /// 删除官方 `claude` CLI 的 OAuth 凭据（用于清理一次性沙盒）。
    fn claude_cli_oauth_delete(&self, config_dir: Option<&Path>) -> QuiverResult<()> {
        let svc = self.claude_keychain_service(config_dir);
        let acct = self.claude_keychain_account();
        self.keychain_delete(&svc, &acct)
    }

    fn encode_agy_keychain_secret(&self, payload_json: &str) -> String {
        encode_go_keyring_base64(payload_json)
    }

    fn decode_agy_keychain_secret(&self, raw: &str) -> QuiverResult<String> {
        decode_go_keyring_base64(raw)
    }
}

pub fn compute_claude_keychain_service(config_dir: Option<&Path>) -> String {
    match config_dir {
        None => "Claude Code-credentials".to_string(),
        Some(dir) => {
            let s = dir.to_string_lossy();
            let trimmed = s.trim_end_matches('/');
            let digest = Sha256::digest(trimmed.as_bytes());
            let hex_str = hex::encode(digest);
            format!("Claude Code-credentials-{}", &hex_str[..8])
        }
    }
}

pub fn encode_go_keyring_base64(payload_json: &str) -> String {
    format!("go-keyring-base64:{}", STANDARD.encode(payload_json.as_bytes()))
}

pub fn decode_go_keyring_base64(raw: &str) -> QuiverResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(crate::error::QuiverError::Keychain(
            "Antigravity 钥匙串凭据为空".to_string(),
        ));
    }
    if let Some(encoded) = trimmed.strip_prefix("go-keyring-base64:") {
        let bytes = STANDARD.decode(encoded.trim()).map_err(|_| {
            crate::error::QuiverError::Keychain("Antigravity 钥匙串 Base64 编码无效".to_string())
        })?;
        String::from_utf8(bytes).map_err(|_| {
            crate::error::QuiverError::Keychain("Antigravity 钥匙串内容不是有效 UTF-8".to_string())
        })
    } else {
        Ok(trimmed.to_string())
    }
}

pub fn encode_quiver_secret(plain: &str) -> String {
    format!("quiver-b64:{}", STANDARD.encode(plain.as_bytes()))
}

pub fn decode_quiver_secret(raw: &str) -> QuiverResult<String> {
    let trimmed = raw.trim();
    if let Some(encoded) = trimmed.strip_prefix("quiver-b64:") {
        let bytes = STANDARD.decode(encoded.trim()).map_err(|_| {
            crate::error::QuiverError::Keychain("保险箱钥匙串编码无效".to_string())
        })?;
        String::from_utf8(bytes).map_err(|_| {
            crate::error::QuiverError::Keychain("保险箱钥匙串内容无效".to_string())
        })
    } else {
        Ok(trimmed.to_string())
    }
}

pub fn current() -> Arc<dyn PlatformAdapter> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacOsPlatformAdapter::new())
    }
    #[cfg(target_os = "windows")]
    {
        Arc::new(windows::WindowsPlatformAdapter::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_go_keyring_roundtrip() {
        let payload = r#"{"token":{"access_token":"abc","refresh_token":"def","token_type":"Bearer","expiry":"2026-12-27T00:00:00Z"},"auth_method":"consumer"}"#;
        let encoded = encode_go_keyring_base64(payload);
        assert!(encoded.starts_with("go-keyring-base64:"));
        let decoded = decode_go_keyring_base64(&encoded).unwrap();
        assert_eq!(decoded, payload);
    }

    #[test]
    fn test_claude_keychain_service_name() {
        assert_eq!(
            compute_claude_keychain_service(None),
            "Claude Code-credentials"
        );
        let dir = Path::new("/Users/tester/Library/Application Support/com.quiver.desktop/vault/claude/acc-1");
        let svc = compute_claude_keychain_service(Some(dir));
        assert!(svc.starts_with("Claude Code-credentials-"));
        assert_eq!(svc.len(), "Claude Code-credentials-".len() + 8);
        // Trailing slash normalized to identical hash
        let dir_slash = Path::new("/Users/tester/Library/Application Support/com.quiver.desktop/vault/claude/acc-1/");
        assert_eq!(svc, compute_claude_keychain_service(Some(dir_slash)));
    }
}
