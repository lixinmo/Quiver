use crate::error::{QuiverError, QuiverResult};
use crate::util::redact::redact_secrets;
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct CmdOutput {
    pub status_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// 在 Windows GUI 子系统下隐藏后台子进程的黑框控制台窗口。
pub fn configure_no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

/// 构造适用于桌面端 GUI 启动环境的跨平台增强 PATH
///（macOS 从 Finder / 启动台启动或 Windows 从开始菜单启动时，环境变量可能缺少用户级 CLI 目录）。
pub fn augmented_path() -> String {
    let mut dirs_list: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut push_unique = |p: PathBuf| {
        let raw = p.to_string_lossy();
        let trimmed = raw.trim().trim_end_matches(&['/', '\\'][..]);
        if trimmed.is_empty() {
            return;
        }
        let key = if cfg!(windows) {
            trimmed.to_ascii_lowercase()
        } else {
            trimmed.to_string()
        };
        if seen.insert(key) {
            dirs_list.push(PathBuf::from(trimmed));
        }
    };

    #[cfg(not(windows))]
    {
        if let Some(home) = dirs::home_dir() {
            push_unique(home.join(".local/bin"));
        }
        push_unique(PathBuf::from("/usr/local/bin"));
        push_unique(PathBuf::from("/opt/homebrew/bin"));
        if let Some(home) = dirs::home_dir() {
            push_unique(home.join(".cargo/bin"));
            push_unique(home.join(".bun/bin"));
            push_unique(home.join(".npm-global/bin"));
            push_unique(home.join(".volta/bin"));
        }
    }

    #[cfg(windows)]
    {
        if let Some(home) = dirs::home_dir() {
            push_unique(home.join(".local\\bin"));
            push_unique(home.join(".gemini\\antigravity\\bin"));
            push_unique(home.join(".cargo\\bin"));
            push_unique(home.join(".bun\\bin"));
            push_unique(home.join(".volta\\bin"));
        }
        if let Some(roaming) = dirs::data_dir() {
            push_unique(roaming.join("npm"));
        }
        if let Some(local) = dirs::data_local_dir() {
            push_unique(local.join("Programs\\Antigravity\\resources\\app\\bin"));
            push_unique(local.join("Programs\\Antigravity\\bin"));
            push_unique(local.join("Programs\\claude"));
            push_unique(local.join("pnpm"));
        }
        if let Ok(pf) = std::env::var("ProgramFiles") {
            push_unique(PathBuf::from(pf).join("nodejs"));
        }
    }

    if let Some(current) = std::env::var_os("PATH") {
        for part in std::env::split_paths(&current) {
            push_unique(part);
        }
    }

    std::env::join_paths(&dirs_list)
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|_| {
            let sep = if cfg!(windows) { ";" } else { ":" };
            dirs_list
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(sep)
        })
}

/// 带超时、隔离环境变量和临时工作目录的同步官方 CLI 执行工具（流式排水避免管道阻塞）。
pub fn run_cli_command(
    bin: &Path,
    args: &[&str],
    envs: &[(&str, &str)],
    cwd: Option<&Path>,
    timeout: Duration,
) -> QuiverResult<CmdOutput> {
    run_cli_command_ex(bin, args, envs, &[], cwd, timeout)
}

/// 扩展版 CLI 执行工具：支持先移除指定环境变量（`remove_envs`），再注入自定义环境变量（`envs`）。
pub fn run_cli_command_ex(
    bin: &Path,
    args: &[&str],
    envs: &[(&str, &str)],
    remove_envs: &[&str],
    cwd: Option<&Path>,
    timeout: Duration,
) -> QuiverResult<CmdOutput> {
    let mut cmd = Command::new(bin);
    configure_no_window(&mut cmd);
    cmd.args(args)
        .env("PATH", augmented_path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    for k in remove_envs {
        cmd.env_remove(k);
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }

    let mut child = cmd.spawn().map_err(|e| {
        QuiverError::Cli(format!(
            "无法启动命令 {}: {}",
            bin.display(),
            redact_secrets(&e.to_string())
        ))
    })?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stdout_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stderr_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return Err(QuiverError::Cli(format!(
                        "执行 {} 超时（{} 秒）",
                        bin.file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("CLI"),
                        timeout.as_secs()
                    )));
                }
                thread::sleep(Duration::from_millis(40));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(QuiverError::Cli(format!(
                    "等待命令退出失败: {}",
                    redact_secrets(&e.to_string())
                )));
            }
        }
    };

    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    Ok(CmdOutput {
        status_code: status.code().unwrap_or(-1),
        stdout,
        stderr,
    })
}
