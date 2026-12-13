# code-Manager (Rust 重构版)

<p align="center">
  <img src="https://img.shields.io/badge/Language-Rust%20%7C%20Vue%203-orange?style=flat-square" alt="Language">
  <img src="https://img.shields.io/badge/Platform-Windows-blue?style=flat-square&logo=windows" alt="Platform">
  <img src="https://img.shields.io/github/v/release/nicelic/codex-manager?style=flat-square&color=success" alt="Latest Release">
</p>

**code-Manager** 是一款面向 Windows 平台的本地高性能 API 网关与 AI 编程辅助工具管理面板。

项目基于 **Rust (Axum + Tokio)** 构建后端服务，并将 **Vue 3** 管理界面以及 `gortex/` 分层提示词资产在编译期静态内嵌，最终输出为单一、轻量的独立 Windows 可执行文件 `code-Manager-rust.exe`。

> [!NOTE]
> 原版 Go 实现源码已归档于 [`legacy-go`](https://github.com/nicelic/codex-manager/tree/legacy-go) 分支。

---

## ✨ 核心特性

- **🚀 单文件零依赖交付**：
  通过 `rust-embed` 将前端构建产物与 `gortex/` 提示词文档全部编译内嵌到 `code-Manager-rust.exe` 中，无需配置额外运行时即可直接运行。
- **🌐 本地网关与多协议传输**：
  - 内置基于 Axum 的本地反向代理与多协议传输引擎，支持 HTTP/1.1、HTTP/2、HTTP/3 (QUIC)、WebSocket 与 SSE 流式响应。
  - 支持状态码重试、故障回退、出站代理配置与上游鉴权改写，并可接管本地 `LLMTrim` 代理路由。
- **🧰 AI 辅助工具统一管理**：
  - **Gortex**：守护进程启停管理、内置 `gortex-bridge` 桥接、多平台全局与项目级 MCP 配置托管，以及项目内 `.gortex/` 分层提示词的自动下发与清理。
  - **RTK (Rust Token Killer)**：版本下载安装、PATH 管理及助手 Hook / 提示词集成。
  - **Snip**：版本下载安装与编码助手 Hook 集成管理。
  - **LLMTrim**：安装、启停、状态账本恢复与本地网关路由联动。
- **🖥️ Windows 原生桌面集成**：
  - **单实例与端口自适应**：内置单实例互斥保护；管理控制台默认监听 `127.0.0.1:7788`，端口被占用时自动顺延递增。
  - **系统托盘与自启动**：提供系统托盘图标与菜单、开机自启注册表同步（支持 `--startup` / `--background` 后台启动）以及应用内检查更新与自更新。

---

## 📥 下载与运行

1. 前往本仓库的 [GitHub Releases](https://github.com/nicelic/codex-manager/releases) 页面。
2. 下载最新版本的 `code-Manager-rust.exe`。
3. 双击运行后将自动启动服务并打开默认浏览器：
   - 管理控制台默认地址：`http://127.0.0.1:7788`（若端口被占用则自动递增切换至可用端口）。

---

## 🛠️ 从源码构建

### 环境要求与固定基准（本地 vs GitHub 远端）

当前项目的**本地开发环境**与 **GitHub 远端发布环境**已按以下基准对齐并锁定（后端与前端均通过锁文件保证依赖可复现）：

| 项目 | 本地开发环境（实测基准） | GitHub 远端发布环境（固定配置） |
| :--- | :--- | :--- |
| **操作系统 / Runner** | Windows 10 (`10.0.19044`) x86_64（兼容 Win 10 / 11） | `windows-latest` |
| **Rust / Cargo** | `1.100.1`（`rustc 1.100.1` / `cargo 1.100.1`） | 固定 `1.100.1`（含 `clippy` 组件） |
| **Rust 目标工具链** | `x86_64-pc-windows-gnu`（MinGW-W64 UCRT） | 固定 `x86_64-pc-windows-msvc`（MSVC + Windows SDK） |
| **原生 C/C++ 构建依赖** | `MinGW-W64`（`gcc 17.0.0` / `GNU windres 2.47`）、`CMake 4.5.1`、`Ninja 1.13.2`、`NASM 3.01` | `windows-latest` 预装 MSVC / Windows SDK（`rc.exe`）/ `CMake` |
| **Node.js** | `v27.0.0-alpha.0.3.0` | 固定 `v27.0.0-alpha.0.3.0` |
| **pnpm** | `12.29.0` | 固定 `pnpm@12.29.0` |
| **前端锁文件** | [frontend/pnpm-lock.yaml](frontend/pnpm-lock.yaml)（`vue 3.5.47`、`vite 8.4.2`、`@vitejs/plugin-vue 6.1.1`） | `pnpm install --frozen-lockfile` |
| **后端锁文件** | [backend/Cargo.lock](backend/Cargo.lock)（`aws-lc-rs 1.20.0`、`aws-lc-sys 0.48.0` 等） | `cargo ... --locked` |

> [!NOTE]
> - 全栈 TLS 统一基于 `rustls` + `aws-lc-rs` 编译，需要 `CMake` 与 C 编译器支持（本地使用 MinGW-W64 GNU 工具链，GitHub 远端使用 MSVC 工具链，[build.rs](backend/build.rs) 已同时适配两者）。
> - 已通过 [frontend/package.json](frontend/package.json) 的 `packageManager` 声明 `pnpm@12.29.0`；若在 Windows PowerShell 5.1 下遇到 `pnpm.ps1` 垫片无输出，可改用 `cmd /c pnpm ...` 或直接通过 `build.bat` 构建。

### 一键构建
在仓库根目录执行：

```cmd
build.bat
```

脚本将依次完成：
1. 优先使用 `pnpm`（若未安装则回退至 `npm`）构建 `frontend/` Vue 3 静态产物至 `frontend/dist`；
2. 编译 `backend/` Release 二进制（内嵌前端产物与 `gortex/` 提示词资源）；
3. 输出可执行文件至 `releases\code-Manager-rust.exe`。

### 运行测试与检查
```powershell
cargo clippy --manifest-path backend/Cargo.toml --all-targets --locked -- -D warnings
cargo test --manifest-path backend/Cargo.toml --locked --no-fail-fast
```

---

## 📂 目录结构

```text
codex-manager/
├── .github/workflows/
│   └── release.yml          # GitHub Actions 标签触发自动构建与发布流水线
├── backend/                 # Rust 后端 (Axum + Tokio)
│   ├── Cargo.toml           # 后端依赖与包配置
│   ├── Cargo.lock           # 后端依赖精确锁定文件
│   ├── build.rs             # Windows 图标资源与构建监听脚本
│   ├── assets/              # 托盘图标、插件模板等静态资源
│   └── src/
│       ├── main.rs          # 程序入口、单实例控制、端口绑定与托盘启动
│       ├── router.rs        # HTTP / WebSocket 路由配置
│       ├── state.rs         # 全局运行状态
│       ├── tray.rs          # Windows 系统托盘菜单与消息循环
│       ├── web.rs           # 内嵌前端静态资源服务
│       ├── api/             # 应用管理、设置与日志 API
│       ├── common/          # 配置读写、下载校验、进程与 Windows 工具函数
│       ├── server/          # 反向代理、HTTP/2 & HTTP/3 传输及 SSE/WS 桥接
│       └── tools/           # Gortex / RTK / Snip / LLMTrim 工具集成模块
├── frontend/                # Vue 3 + Vite 管理界面源码
│   ├── package.json         # 前端依赖配置与 pnpm 版本声明
│   ├── pnpm-lock.yaml       # 前端依赖精确锁定文件
│   └── src/                 # 界面组件与样式
├── gortex/                  # 编译内嵌的项目级 Gortex 分层提示词文档
├── releases/                # 本地构建输出目录
├── build.bat                # 本地一键编译脚本
├── publish_release.ps1      # 本地发布辅助脚本
├── vision.md                # 当前版本号声明文件
└── README.md                # 项目说明文档
```

---

## 🚀 自动打包发布（GitHub Actions）

本仓库已配置 [release.yml](.github/workflows/release.yml) 自动化工作流。推送版本 Tag（例如 `v1.0.56`）至 GitHub 后，云端会基于固定环境自动完成：

1. 根据 Tag 同步 `backend/Cargo.toml`、`backend/Cargo.lock`、`frontend/package.json` 与 `vision.md` 版本号；
2. 在固定环境中安装 `Node.js v27.0.0-alpha.0.3.0` 与 `pnpm@12.29.0`，使用 `pnpm install --frozen-lockfile` 构建 Vue 3 前端产物并校验 `gortex/` 内嵌提示词目录；
3. 在 `windows-latest` + `Rust 1.100.1 (x86_64-pc-windows-msvc)` 环境中严格执行 `cargo clippy --all-targets --locked -- -D warnings` 与 `cargo test --locked --no-fail-fast`；
4. 执行 `cargo build --release --locked` 生成 `code-Manager-rust.exe` 与离线 Git Bundle（`codex-manager-backup-<tag>.bundle`），计算 SHA-256 并自动发布至 GitHub Releases。
