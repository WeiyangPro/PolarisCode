<div align="center">

<img src="docs/readme/hero.png" alt="ElyCode 代码与文本编辑器" width="100%">

<br>

**代码与文本编辑器**<br>
Rust + GPUI · 本地优先 · MIT

<br>

<a href="#快速开始"><img src="https://img.shields.io/badge/Rust-1.98%2B-000000?style=for-the-badge&logo=rust&logoColor=white" alt="Rust 1.98+"></a>
<a href="https://github.com/zed-industries/zed"><img src="https://img.shields.io/badge/GPUI-0.3.12-4C58D8?style=for-the-badge" alt="GPUI 0.3.12"></a>
<img src="https://img.shields.io/badge/Windows-10%20%2F%2011-0078D4?style=for-the-badge&logo=windows&logoColor=white" alt="Windows 10 / 11">
<a href="#构建与验证"><img src="https://img.shields.io/badge/Tests-79%20passed-2EA44F?style=for-the-badge" alt="79 tests passed"></a>
<a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-3DA639?style=for-the-badge" alt="MIT License"></a>

<br><br>

[界面](#界面) · [功能](#功能) · [快速开始](#快速开始) · [项目结构](#项目结构) · [完整说明书](docs/manual.md)

</div>

<br>

ElyCode 是一个使用 Rust 与 GPUI 编写的代码与文本编辑器。主窗口包含资源管理器、编辑器标签页、Git 面板与状态栏；设置、语法插件、远程工作区和数据库工作页按需打开。程序不依赖账户或云端服务，配置、会话与连接记录保存在本机。

> [!NOTE]
> Windows 10/11 已完成构建、单元测试与启动验证。macOS 与 Linux 使用同一套 GPUI 代码，尚未完成实机验收。

## 界面

<div align="center">
  <a href="docs/readme/demo.gif">
    <img src="docs/readme/demo.gif" alt="ElyCode 产品演示" width="900">
  </a>
  <br>
  <sub>编辑器、Git、主题与数据库工作页</sub>
</div>

<br>

| 编辑器 | Git 面板 |
| :---: | :---: |
| <img src="docs/readme/editor.png" alt="ElyCode 编辑器界面" width="100%"> | <img src="docs/readme/git.png" alt="ElyCode Git 面板" width="100%"> |
| **数据库与 SQL 控制台** | **外观设置** |
| <img src="docs/readme/database.png" alt="ElyCode 数据库工作页与 SQL 控制台" width="100%"> | <img src="docs/readme/themes.png" alt="ElyCode 外观设置与主题列表" width="100%"> |

<div align="center">
  <sub>界面截图来自 Windows 构建，数据库示例使用本仓库文件与提交记录生成的本地 SQLite 索引。</sub>
</div>

## 功能

| 模块 | 说明 |
| --- | --- |
| 编辑器 | 行号、语法着色、括号配对与彩虹括号、缩进参考线、折叠、粘性滚动、多光标、平滑滚动、光标滑动与拖尾 |
| 标签页 | 选择、关闭、拖拽重排、固定、预览、未保存标记、关闭前确认 |
| 文件与工作区 | 打开文件或文件夹、另存为、Untitled-N、最近项目、会话恢复、文件右键菜单与回收站 |
| 查找与导航 | 文件内查找替换、跳转行、工作区内容搜索、快速打开、符号大纲、工作区符号 |
| 语言服务 | 可选 LSP 客户端，支持诊断、补全、悬停文档与转到定义；服务器不可用时退回本地补全与符号索引 |
| Git | 读取仓库状态、分支与差异，支持暂存、取消暂存、丢弃、提交、修正提交与最近提交 |
| 远程工作区 | SSH / SFTP 连接与密钥库、远程文件管理、远程编辑、SSH 终端与性能面板 |
| 数据库 | SQLite、PostgreSQL、MySQL 与 ODBC；结构树、数据表格、行增删、SQL 控制台与查询结果 |
| 外观 | 14 套内置主题、自定义主题、界面与代码字体、字号档位、背景图片、背景不透明度与毛玻璃 |
| 语法插件 | JSON 插件格式、45 个官方插件、用户插件导入与动态应用 |
| 设置与会话 | 启动时打开上次工作或首页、远程保活与自动重连、全局关闭确认、最近项目与会话持久化 |

## 快速开始

### 环境

- Rust **1.98+**
- Windows：Visual Studio 2022 Build Tools（MSVC）与 Windows SDK
- 可选：系统 `git`（Git 面板）、系统 OpenSSH `ssh`（远程终端）
- 本地 SQLite 由 SQLx 内置，不需要额外安装

### 构建

```powershell
# 在仓库根目录
cargo build --release

# 运行
.\target\release\elycode.exe
```

开发构建与检查：

```powershell
cargo build
cargo test
cargo fmt --check
cargo clippy --all-targets
```

Windows 图标由 `build.rs` 通过 Windows SDK 的 `rc.exe` 写入可执行文件；找不到资源编译器时构建仍可继续，但可执行文件不会带自定义图标。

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
  symbols.rs         符号大纲与工作区符号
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
| 窗口与渲染 | GPUI `0.3.12` |
| 编辑器 | Ely `CodeEditor` |
| Git | 系统 `git` CLI |
| SSH / SFTP | `russh` + `russh-sftp` |
| 数据库 | SQLx（SQLite / PostgreSQL / MySQL）+ `odbc-api` |
| 终端 | 系统 OpenSSH `ssh` + Ely Terminal |

## 构建与验证

| 项目 | 状态 |
| --- | --- |
| Windows 10 Pro 19045 x64 | 已构建、测试与启动验证 |
| 单元测试 | **79 passed** |
| SQLite | 已实测连接、结构、编辑与 SQL 控制台 |
| PostgreSQL / MySQL / ODBC | 已实现，需要目标服务器与驱动验收 |
| SSH / SFTP | 已用 `test.rebex.net` 实测登录、目录与远程编辑 |
| 远程性能监视 | 已实现，真实 Linux `/proc` 指标需要服务器验收 |
| LSP | 客户端已实现，本机未安装 `rust-analyzer`，未做端到端验收 |
| macOS / Linux | 同一套 GPUI 代码，尚未完整实机验收 |

## 文档

- [完整说明书](docs/manual.md) — 功能、设置、构建、源码结构与已知限制
- [应用图标](docs/app-icon.md) — 图标设计与尺寸说明
- [语法插件格式](docs/syntax-plugins.md) — 用户插件导入与 JSON 规则
- [贡献指南](CONTRIBUTING.md)

## 许可

ElyCode 使用 [MIT License](LICENSE)。
