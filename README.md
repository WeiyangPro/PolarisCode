# ElyCode

ElyCode 是 Ely 产品家族里的轻量代码 / 文本编辑器：一个窗口、一棵文件树、一排标签页、一块代码编辑区，没有欢迎向导之外的打扰。它用 **Rust + GPUI** 写成，界面与交互来自 **Ely-GPUI-Components**，窗口质感沿用了 ELYTerminal 的毛玻璃方向，编辑器的光标、折叠、缩进和语法着色沿用 Ely 自家的 `CodeEditor`。

> **状态**：**已在 Windows 10 Pro 19045 x64 上完成真实构建与冒烟测试**。验证环境：Rust 1.100.0（`x86_64-pc-windows-msvc`）、Visual Studio 2022 Build Tools 17.14.45（MSVC 14.44 / Windows SDK 10.0.26100.0）。`cargo build` 通过，`cargo test` 13 项全部通过；启动冒烟测试成功创建 GPUI 窗口并完成 Direct3D 11.1 设备初始化。`Cargo.lock` 已提交，固定本次解析结果。

**已验证环境**

| 项目 | 版本 |
| --- | --- |
| 操作系统 | Windows 10 Pro 19045 x64 |
| Rust | 1.100.0，host `x86_64-pc-windows-msvc` |
| Visual Studio | 2022 Build Tools 17.14.45 |
| MSVC | 14.44.35207 |
| Windows SDK | 10.0.26100.0 |
| GPUI | `gpui-pre = 0.3.12` |
| Ely 组件库 | rev `3a7f960b457b6c0d155264a97923f1e85062ad03` |
| 测试 | `cargo test`：13 passed |
| 冒烟测试 | 窗口启动、NVIDIA GTX 1060 / Direct3D 11.1 初始化成功 |

## 设计来源

- **ELYTerminal**：自定义标题栏 + 客户区绘制的窗口按钮、左侧栏 / 中间编辑区 / 底部状态栏的列布局、`motion` 的宽度动画参数、半透明面板 + 窗口模糊的“玻璃”方向，以及“所有设置都有可见入口”的产品习惯。
- **ElyOffice**：离线优先、无账户、无云服务的本地产品定位；MIT 许可；简洁的工具集合而不是重型 IDE。
- **Ely-GPUI-Components**：几乎全部界面元素——`CodeEditor`、`EditorTabs`、`QuickOpen`、`CommandPalette`、`StatusBar`、`ResizeBorder`、`Backdrop`、按钮、图标、主题与动效常量。ElyCode 只在这些组件之上补齐文件层、文档模型和窗口编排。

## 它是什么

- **像 VSCode 一样直接**：打开文件夹、点文件、写代码、`Ctrl/Cmd+S` 保存、标签页切换与关闭。
- **像 ELYTerminal 一样安静**：自定义标题栏、可折叠侧栏、细边框、深色/浅色 Ely 主题、半透明面板与窗口模糊。
- **编辑体验来自 Ely**：行号、括号配对与彩虹括号、缩进参考线、折叠、粘性滚动、小地图、多光标（Ely `CodeEditor` 自带）。
- **不是 IDE**：没有 LSP、调试器、Git 面板和插件系统；目标是把“打开、读、改、存”做得顺手。

## 功能

| 区域 | 功能 |
| --- | --- |
| 文件树 | 打开 / 重开文件夹、展开折叠、目录优先排序、文件类型图标、刷新、忽略 `.git` / `target` / `node_modules` 等 |
| 编辑器 | 行号、语法着色（Rust、JS/TS、Python、Go、C/C++、JSON、Shell、SQL 等；Markdown / 纯文本不着色）、括号彩虹、折叠、粘性滚动、小地图、多光标 |
| 标签页 | 选择、关闭、未保存圆点、关闭前确认、空标签区双击新建 |
| 文件 | 打开、保存、另存为（相对路径按工作区解析，自动创建父目录）、未命名文档 |
| 导航 | `Ctrl/Cmd+P` 快速打开文件，`Ctrl/Cmd+Shift+P` 命令面板，启动参数直接打开文件或文件夹 |
| 外观 | Light / Dark / System 主题、窗口毛玻璃开关、侧栏开关、编辑器字号缩放；主题与设置持久化 |
| 状态栏 | 工作区、文件数、语言、行列号、UTF-8、LF、未保存标记、操作提示 |

## 依赖与版本

- 组件库：`ely-gpui-component`，以 git 依赖固定在提交 `3a7f960b457b6c0d155264a97923f1e85062ad03`
- GPUI：`gpui-pre = "=0.3.12"` 与 `gpui-pre-platform = "=0.3.12"`（Ely 组件库当前对 GPUI 的固定版本）
- Rust 最低版本：**1.98**（Ely 组件库的 MSRV；用 `rustup` 安装稳定版即可）
- 平台：Windows 10/11（主要开发目标）、macOS 11+、Linux x86_64

## 构建与运行

### 1. 安装 Rust

Windows / macOS / Linux 通用：

```bash
# 如果还没有 rustup：以 Rust 官网的安装方式安装
rustup toolchain install stable
rustup default stable
rustc --version
```

要求 `rustc` ≥ 1.98。若本机稳定版低于它，安装并切换：

```bash
rustup toolchain install 1.98.0
rustup override set 1.98.0
```

### 2. 平台构建工具

**Windows**

- 安装 **Visual Studio 2022 Build Tools**，勾选 “Desktop development with C++”（MSVC 编译器 + Windows 10/11 SDK）。
- 安装 **CMake**（部分原生依赖会用到）。
- 无需 Node.js、Python。

**macOS**

```bash
xcode-select --install
```

**Linux（Debian / Ubuntu 为例）**

```bash
sudo apt update
sudo apt install -y build-essential pkg-config cmake \
  libfontconfig1-dev libfreetype6-dev libwayland-dev libxkbcommon-dev \
  libx11-xcb-dev libxcb1-dev libxcb-render0-dev libxcb-shape0-dev \
  libxcb-xfixes0-dev libssl-dev
```

不同发行版的包名略有差异；GPUI 0.3 在 Linux 上走 Wayland 或 X11，首次运行需要可用的显示服务。

### 3. 拉依赖并构建

在仓库根目录（本文件所在目录）：

```bash
cargo build
```

第一次构建会从 GitHub 拉取 Ely 组件库，并编译 GPUI 与 Ely 的多个垂直 crate，耗时和体积都不小（`target/` 可能达到数 GB）。后续增量构建会快很多。

### 4. 运行

```bash
# 直接打开（会恢复上次打开的文件夹）
cargo run

# 打开一个文件夹
cargo run -- C:\Projects\SomeProject

# 打开一个文件（同时打开它所在的文件夹）
cargo run -- C:\Projects\SomeProject\src\main.rs
```

发布构建：

```bash
cargo build --release
# Windows 产物：target\release\elycode.exe
# macOS / Linux 产物：target/release/elycode
```

发布版 Windows 不会弹出控制台；需要日志时用调试构建，或设置环境变量：

```bash
set RUST_LOG=elycode=debug,ely_gpui_component=info
```

### 5. 测试与检查

```bash
cargo test          # 纯逻辑单元测试：路径、文件读取、文件索引、语言识别、设置序列化
cargo fmt --check   # 格式
cargo clippy --all-targets
```

`cargo test` 会先编译 GPUI 与 Ely 依赖；测试本身不启动窗口。上游组件库处于早期阶段，clippy 的警告里可能包含它自己的风格提示，所以默认没有加 `-D warnings`。

## 快捷键

`Ctrl` 在 macOS 上替换为 `Cmd`。

| 快捷键 | 动作 |
| --- | --- |
| `Ctrl/Cmd+S` | 保存当前文件 |
| `Ctrl/Cmd+Shift+S` | 另存为 |
| `Ctrl/Cmd+N` | 新建未命名文件 |
| `Ctrl/Cmd+O` | 打开文件夹（输入路径） |
| `Ctrl/Cmd+P` | 快速打开文件 |
| `Ctrl/Cmd+Shift+P` | 命令面板 |
| `Ctrl/Cmd+W` | 关闭当前标签页 |
| `Ctrl/Cmd+B` | 折叠 / 展开侧栏 |
| `Ctrl/Cmd+,` | 设置 |
| `Ctrl/Cmd+Shift+L` | 切换亮 / 暗主题 |
| `Ctrl/Cmd+Shift+G` | 切换毛玻璃（窗口透明 / 不透明） |
| `Ctrl/Cmd+Q` | 退出 |
| `Esc` | 关闭当前浮层（命令面板、提示框、设置） |

编辑区内的 `Tab` / `Shift+Tab`、`Ctrl/Cmd+Z`、`Ctrl/Cmd+A`、`Ctrl/Cmd+D`、`Ctrl/Cmd+/` 等由 Ely `CodeEditor` 处理。

## 设置文件

切换主题、玻璃、侧栏或字号后，设置会写入：

- Windows：`%APPDATA%\ElyCode\settings.json`
- macOS：`~/Library/Application Support/ElyCode/settings.json`
- Linux：`$XDG_CONFIG_HOME/ElyCode/settings.json`（或 `~/.config/ElyCode/settings.json`）

字段：

```json
{
  "theme": "system",
  "glass": true,
  "sidebar": true,
  "editor_scale": 1.0,
  "last_folder": "C:\\Projects\\SomeProject",
  "recent_files": ["C:\\Projects\\SomeProject\\src\\main.rs"]
}
```

删除该文件即可回到默认设置（系统主题、玻璃开、侧栏开、100% 字号）。

## 源码结构

```
src/
  main.rs      应用入口：日志、参数、设置、窗口选项、GPUI 启动
  app.rs       窗口状态与视图：文件树、标签页、编辑器、状态栏、浮层、命令
  files.rs     纯 std 的文件层：目录读取、文件索引、UTF-8 / 二进制 / 大文件检查、路径解析
  settings.rs  设置模型与跨平台配置路径
```

设计上的几个取舍：

- **组件优先**：标题栏使用 `drag_region` + `WindowControls` + `IconButton` 拼装，以保留玻璃背景；侧栏宽度动画与 ELYTerminal / Ely `Sidebar` 同一套 `motion` 参数；命令面板、快速打开、编辑器标签、状态栏、按钮、图标都来自 Ely。
- **编辑核心复用**：没有自造文本缓冲区，直接使用 `ely_gpui_component::editor::CodeEditor`；语法着色按文件扩展名选择 Ely 的 `Syntax`，JSON 走专用高亮。
- **单窗口、本地优先**：文件读写直接走 `std::fs`；没有后台服务、账户或遥测。
- **失败可见**：文件读不了、保存失败、路径不存在都会在状态栏给出提示；设置文件损坏时保留原文件并使用默认设置。

## 已知限制

- 目前只支持 **UTF-8** 文本；二进制、超过 8 MB 的文件会被拒绝打开。
- 没有 LSP / 自动补全 / 跳转定义 / 全局搜索 / Git / 终端；也**没有文件内查找替换**和自动保存。
- 换行符统一按 LF 展示，保存时不主动转换；不会监听磁盘上的外部修改。
- 未命名文档“另存为”一个新的扩展名后，状态栏语言会更新，但语法着色要等重新打开文件才按新语言生效。
- 重启只恢复上次打开的文件夹，不恢复打开的标签页和光标位置。
- 切换文件夹时已经打开的标签页会保留（包括来自旧文件夹的文件）。
- 打开文件夹使用应用内路径输入框，没有调用系统原生文件选择器。
- 关闭窗口不会逐页询问未保存内容；关闭**标签页**时会询问。
- 毛玻璃效果取决于平台：Windows 使用 GPUI 的 `Blurred`（Win10 为 Acrylic，拖动时可能略有延迟；Win11 正常），Linux 需要合成器支持，macOS 的系统模糊由 GPUI 提供。
- Ely 组件库是活跃开发中的早期项目；本仓库固定了 git rev，升级时需要一起处理 API 变化。

## 许可

MIT。Ely GPUI Component、GPUI 及其图标、字体沿用各自的上游许可证。
