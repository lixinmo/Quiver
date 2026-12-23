use crate::error::{QuiverError, QuiverResult};
use crate::util::redact::redact_secrets;
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct CmdOutput {
    pub status_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// 构造适用于 macOS GUI 启动环境的增强 PATH（从 Finder / 启动台双击启动时系统仅给极简 PATH）。
pub fn augmented_path() -> String {
    let mut dirs_list: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut push_unique = |p: String| {
        let trimmed = p.trim().trim_end_matches('/').to_string();
        if !trimmed.is_empty() && seen.insert(trimmed.clone()) {
            dirs_list.push(trimmed);
        }
    };

    if let Some(home) = dirs::home_dir() {
        push_unique(home.join(".local/bin").to_string_lossy().to_string());
    }
    push_unique("/usr/local/bin".to_string());
    push_unique("/opt/homebrew/bin".to_string());
    if let Some(home) = dirs::home_dir() {
        push_unique(home.join(".cargo/bin").to_string_lossy().to_string());
    }

    if let Ok(current) = std::env::var("PATH") {
        for part in current.split(':') {
            push_unique(part.to_string());
        }
    }

    dirs_list.join(":")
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
