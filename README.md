# Quiver

面向 Claude Code、Codex 与 Antigravity 的多账号凭证管理桌面应用（基于 Tauri v2 + Rust + React）。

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

## 开发与构建

需安装 Node.js、Rust 工具链，并按需在本机安装官方 `claude`、`codex` 或 `agy` CLI。

```bash
npm install

# 开发模式启动
npm run tauri dev

# 构建桌面端安装包
npm run tauri build
```
