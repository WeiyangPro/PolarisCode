<div align="center">

<img src="docs/readme/hero.png" alt="ElyCode — 安静、快速的代码与文本编辑器" width="100%">

<br>

**安静、快速的代码与文本编辑器。**<br>
Rust + GPUI · 本地优先 · Ely Code

<br>

<a href="#快速开始"><img src="https://img.shields.io/badge/Rust-1.98%2B-000000?style=for-the-badge&logo=rust&logoColor=white" alt="Rust 1.98+"></a>
<a href="https://github.com/zed-industries/zed"><img src="https://img.shields.io/badge/GPUI-0.3.12-4C58D8?style=for-the-badge" alt="GPUI 0.3.12"></a>
<img src="https://img.shields.io/badge/Platform-Windows%20%7C%20macOS%20%7C%20Linux-555555?style=for-the-badge" alt="Windows, macOS, Linux">
<a href="#快速开始"><img src="https://img.shields.io/badge/Tests-79%20passed-2EA44F?style=for-the-badge" alt="79 tests passed"></a>
<a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-3DA639?style=for-the-badge" alt="MIT License"></a>

<br><br>

[界面](#界面) · [核心能力](#核心能力) · [快速开始](#快速开始) · [项目结构](#项目结构) · [完整说明书](docs/manual.md)

</div>

<br>

ElyCode 是 Ely 产品家族里的轻量代码 / 文本编辑器：一个主窗口，固定活动栏，资源管理器与 Git 面板，编辑器标签页，按需打开的设置与语法插件窗口，以及连上服务器后的独立远程工作区。界面与交互来自 **Ely-GPUI-Components**，编辑器核心使用 Ely 自家的 `CodeEditor`。

它不是要把 VSCode 的插件市场搬进来，而是把“打开、读、改、存、找、提交”和“连上远端、读改远端文件”做得安静、顺手。

> [!NOTE]
> Windows 10/11 已完成真实构建与测试；macOS / Linux 使用同一套 GPUI 代码，尚未做完整的实机验收。Git 面板依赖系统 `git`，远程终端依赖系统 OpenSSH。

## 界面

<div align="center">
  <a href="docs/readme/demo.gif">
    <img src="docs/readme/demo.gif" alt="ElyCode 编辑器与 Git 动画演示" width="900">
  </a>
  <br>
  <sub>编辑器 → Git → 远程工作区 · 点击查看大图</sub>
</div>

<br>

| 编辑器与 LSP | Git 就在手边 |
| :---: | :---: |
| <img src="docs/readme/editor.png" alt="ElyCode 编辑器界面" width="100%"> | <img src="docs/readme/git.png" alt="ElyCode Git 面板" width="100%"> |
| **远程工作区** | **数据库与 SQL 控制台** |
| <img src="docs/readme/remote.png" alt="ElyCode 远程 SSH / SFTP 工作区" width="100%"> | <img src="docs/readme/database.png" alt="ElyCode 数据库管理与 SQL 控制台" width="100%"> |

<div align="center">
  <img src="docs/readme/themes.png" alt="ElyCode 主题与自定义配色" width="100%">
  <br>
  <sub>Ely Dark / Ely Light / 自定义主题 · 画面来自产品演示，实际界面以当前版本为准</sub>
</div>

## 核心能力

- **像 VSCode 一样直接**：打开文件夹、点文件、写代码、保存；标签页支持拖拽重排、固定、预览、未保存标记和关闭前确认。
- **像 ELYTerminal 一样安静**：自定义标题栏、固定活动栏、可收起资源管理器、细边框、玻璃质感、预设主题与自定义主题。
- **编辑体验来自 Ely**：行号、括号配对与彩虹括号、缩进参考线、折叠、粘性滚动、多光标、语法着色、90ms 平滑光标和拖尾。
- **找得到、跳得过去**：文件内查找替换、跳转行、工作区内容搜索、快速打开、符号大纲、工作区符号与启发式转到定义。
- **带一个最小 LSP 客户端**：Rust 文件可接 `rust-analyzer`，显示诊断、补全、悬停文档并支持转到定义；不可用时自动退回本地补全和符号索引。
- **Git 就在编辑器里**：资源管理器顶部切换 Files / Git，支持暂存、取消暂存、丢弃、提交、修正提交、最近提交和 diff。
- **把远端当本地用**：SSH / SFTP 连接管理器、密钥库、远程文件管理器、远程编辑器、SSH 终端和服务器性能监视器。
- **数据库工作台**：SQLite / PostgreSQL / MySQL / ODBC；结构树、数据表格、单元格编辑、行操作和底部终端式 SQL 控制台。
- **离线优先**：没有账户、云端同步或遥测；最近项目、会话、主题、字体和连接记录都只保存在本机。

## 功能一览

| 模块 | 能力 |
| --- | --- |
| 编辑器 | 行号、语法着色、括号彩虹、折叠、粘性滚动、多光标、平滑滚动、光标滑动与拖尾 |
| 标签页 | 拖拽重排、固定、预览、未保存状态、关闭确认、空标签区双击新建 |
| 文件与工作区 | 打开文件 / 文件夹、另存为、Untitled-N、最近项目、会话恢复、右键文件操作 |
| 查找与导航 | 文件内查找替换、跳转行、工作区搜索、快速打开、符号大纲、启发式转到定义 |
| Git | 仓库状态、分支、暂存、提交、修正提交、丢弃、最近提交、diff |
| 远程 | SSH/SFTP 连接、密钥库、远程文件浏览与编辑、远程终端、性能监视器 |
| 数据库 | 多引擎连接、结构树、数据浏览与编辑、行增删、SQL 控制台、查询结果 |
| 外观 | 预设主题、自定义主题、界面 / 代码字体、字号档位、背景图片、玻璃效果 |
| 语法插件 | JSON 插件、45 个官方插件、用户插件导入与动态应用 |
| 设置与会话 | 启动模式、远程保活/重连、关闭确认、最近项目与会话持久化 |

更完整的功能说明、设置字段和限制见 **[完整说明书](docs/manual.md)**。

## 快速开始

### 环境

- Rust **1.98+**
- Windows：Visual Studio 2022 Build Tools（MSVC）+ Windows SDK
- 可选：系统 `git`（Git 面板）、系统 OpenSSH `ssh`（远程终端）
- 本地 SQLite 已随 SQLx 打包，不需要额外安装

### 构建

```powershell
# 在仓库根目录
cargo build --release

# 运行
.\target\release\elycode.exe
```

开发构建：

```powershell
cargo build
cargo test
cargo fmt --check
cargo clippy --all-targets
```

Windows 图标由 `build.rs` 通过 Windows SDK 的 `rc.exe` 写入可执行文件；找不到资源编译器时构建仍可继续，但 exe 不会带自定义图标。

## 项目结构

```text
src/
  main.rs            应用入口：日志、参数、设置、窗口
  app.rs             主窗口、编辑器区、标签页、命令、浮层
  files.rs           文件与目录读取、文本校验、回收站
  git.rs / git/      系统 git 封装与 Git 面板
  remote.rs          SSH / SFTP 模型、密钥库、后台 worker
  remote_window.rs   独立远程工作区：文件、编辑器、终端、性能
  database.rs        数据库连接、SQLx / ODBC worker
  database_view.rs   数据库工作页：结构、数据网格、SQL 控制台
  settings.rs        设置、最近项目、会话、数据库与远程连接
  theme_presets.rs   预设主题与自定义主题映射
  syntax_plugins.rs  JSON 语法插件与高亮
  symbols.rs        符号大纲与工作区符号
  lsp.rs             最小 LSP 客户端
assets/              主题、语法插件、应用图标
docs/                说明书、语法插件格式、图标设计
vendor/ely-terminal  ConPTY resize / 点击聚焦的本地补丁
```

## 技术栈

| 层 | 技术 |
| --- | --- |
| 语言 | Rust 2024 |
| UI | Ely-GPUI-Components |
| 窗口 / 渲染 | GPUI `0.3.12` |
| 编辑器 | Ely `CodeEditor` |
| Git | 系统 `git` CLI |
| SSH / SFTP | `russh` + `russh-sftp` |
| 数据库 | SQLx（SQLite / PostgreSQL / MySQL）+ `odbc-api` |
| 终端 | 系统 OpenSSH `ssh` + Ely Terminal |

## 项目状态

| 项目 | 状态 |
| --- | --- |
| Windows 10 Pro 19045 x64 | 已构建、测试与启动冒烟验证 |
| 单元测试 | **79 passed** |
| SQLite | 已实测连接、结构、编辑与 SQL 控制台 |
| PostgreSQL / MySQL / ODBC | 已实现，需要目标服务器与驱动验收 |
| SSH / SFTP | 已用 `test.rebex.net` 实测登录、目录与远程编辑 |
| 远程性能监视 | 已实现，真实 Linux `/proc` 指标需服务器验收 |
| LSP | 客户端已实现，本机尚未安装 `rust-analyzer` 做端到端验收 |
| macOS / Linux | 同一套 GPUI 代码，尚未完整实机验收 |

## 文档

- [完整说明书](docs/manual.md) — 功能、设置、构建、源码结构与已知限制
- [应用图标](docs/app-icon.md) — ElyOffice 视觉语言与 D2 图标设计
- [语法插件格式](docs/syntax-plugins.md) — 用户插件导入与 JSON 规则
- [贡献指南](CONTRIBUTING.md)

## 许可

ElyCode 使用 [MIT License](LICENSE)。

<div align="center">
  <br>
  <sub>ELYCODE · WRITE WITH QUIET INTENT</sub>
</div>
