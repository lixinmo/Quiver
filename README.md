# Quiver

[![Build & Release](https://github.com/lixinmo/Quiver/actions/workflows/release.yml/badge.svg)](https://github.com/lixinmo/Quiver/actions/workflows/release.yml)

面向 Claude Code、Codex 与 Antigravity 的多账号凭证管理桌面应用（基于 Tauri v2 + Rust + React，支持 macOS Apple Silicon / Intel 与 Windows）。

<p align="center">
  <img src="src-tauri/app-icon.svg" width="96" alt="Quiver Logo" />
</p>

## 为什么要做 Quiver

市面上的多账号切号与额度查询工具，大多通过逆向抓包调用厂商私有接口、自行裸发 OAuth 刷新请求，或是架设本地反代拦截流量来实现。这类做法的请求指纹与官方客户端不一致，容易触发平台风控甚至封号；同时，直接暴力覆盖全局凭证文件，也常导致运行中的客户端把内存里的旧 Token 反向写回，或引发 `refresh_token` 并发刷新失效。

Quiver 采用完全基于官方工具链的做法：**应用本体零逆向，不直接发起任何第三方 API 或 OAuth 网络请求**。所有额度查询、凭证续期和定时唤醒均在一次性无痕隔离沙盒中调用本机官方 CLI（`claude`、`codex`、`agy`）完成；切换账号时遵循“先回存、再覆盖”并检测活跃会话冲突，不打断当前工作，也从根源上规避风控与凭证损坏。

## 主要功能

- **多账号凭证保险箱**：统一管理 Claude、Codex、Antigravity 账号，支持捕获本机当前登录账号，以及从 `cc-switch`、`Cockpit Tools` 一键迁移导入。
- **安全切号与冲突保护**：切号前自动将全局最新续期的凭证回存至本地保险箱，并检测正在运行的 CLI / 桌面端活跃会话，防止旧进程回写覆盖。
- **无痕沙盒查额度**：在隔离沙盒中调用官方 CLI 查询各账号的 5h / 7d 额度窗口与重置时间，无需切走当前正在使用的主账号。
- **定时唤醒与续期预警**：支持按计划在沙盒中调用官方 CLI 提前激活滚动额度窗口（托盘后台常驻）；离线监测各账号凭证有效期并给出到期预警。

## 下载与安装

前往 [Releases](https://github.com/lixinmo/Quiver/releases) 下载对应系统的安装包：

- **macOS（Apple Silicon / M 系列芯片）**：`Quiver_<版本>_aarch64.dmg`
- **macOS（Intel 芯片）**：`Quiver_<版本>_x64.dmg`
- **Windows（64 位）**：`Quiver_<版本>_x64-setup.exe` 或 `Quiver_<版本>_x64_en-US.msi`

> macOS 开源构建未附带 Apple 付费公证签名，首次拖入“应用程序”后若提示无法验证或已损坏，可在终端执行：`xattr -cr /Applications/Quiver.app`

## 开发与发版

本地开发需安装 Node.js、Rust 工具链，并按需安装官方 `claude`、`codex` 或 `agy` CLI：

```bash
npm install
npm run tauri dev    # 本地开发调试
npm run tauri build  # 本地打包
```

云端自动构建与发布由 GitHub Actions（[.github/workflows/release.yml](.github/workflows/release.yml)）完成：

- **标签触发发版**：推送 `v*` 标签（如 `git tag v0.1.0 && git push origin v0.1.0`），自动在云端编译 macOS（Apple Silicon + Intel）与 Windows 安装包并发布到 GitHub Releases。
- **手动触发发版**：在 GitHub 仓库 `Actions -> Build & Release -> Run workflow` 中可一键触发云端编译与发布。
