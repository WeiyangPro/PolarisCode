# ElyCode 完整说明书

[返回项目首页](../README.md)

> 这是 ElyCode 的详细文档。项目首页只保留产品预览、快速开始和核心能力，完整功能、配置、构建细节与已知限制都在这里。

ElyCode 是 Ely 产品家族里的轻量代码 / 文本编辑器：一个主编辑窗口、固定活动栏、资源管理器与 Git 面板、一排标签页、一块代码编辑区，按需打开的设置/语法插件窗口，以及连上服务器后的独立远程工作窗口。它用 **Rust + GPUI** 写成，界面与交互来自 **Ely-GPUI-Components**，窗口质感沿用了 ELYTerminal 的毛玻璃方向，编辑器的光标、折叠、缩进和语法着色沿用 Ely 自家的 `CodeEditor`。

> **状态**：**已在 Windows 10 Pro 19045 x64 上完成真实构建、单元测试与启动冒烟测试**。验证环境：Rust 1.100.0（`x86_64-pc-windows-msvc`）、Visual Studio 2022 Build Tools 17.14.45（MSVC 14.44 / Windows SDK 10.0.26100.0）。`cargo build` 通过，`cargo test` 79 项全部通过；启动冒烟测试成功创建 GPUI 窗口并完成 Direct3D 11.1 设备初始化。SSH/SFTP 通道已用 `test.rebex.net` 实测登录、列目录、打开远程文件、粘贴 SSH 私钥到应用密钥库以及性能面板错误提示；SQLite 数据库已实测连接、建表、表格编辑和 SQL 控制台；PostgreSQL/MySQL/ODBC 需要目标服务器与系统驱动验收；性能监视器的真实 Linux `/proc` 数据需要在实际 Linux 服务器上验收。LSP 客户端已实现，但本机未安装 `rust-analyzer` 组件，真实语言服务器的端到端交互尚未实测。`Cargo.lock` 已提交。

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
| 测试 | `cargo test`：79 passed |
| 冒烟测试 | 窗口启动、NVIDIA GTX 1060 / Direct3D 11.1 初始化成功 |
| 数据库 | `sqlx 0.9.1`（SQLite bundled / PostgreSQL / MySQL）+ `odbc-api 30.1`（其他 SQL 驱动）；SQLite 已实测，远端数据库与 ODBC 需目标驱动 |
| 终端修补 | `vendor/ely-terminal`：修补 Windows ConPTY 首帧 resize 丢失与终端点击聚焦 |
| SSH / SFTP | `russh 0.63.3` + `russh-sftp 2.4.0`；已实测 `test.rebex.net` 登录、目录读取、远程文件编辑与密钥库表单 |
| 远程终端 | 调用系统 OpenSSH `ssh`（Windows 10 自带可选组件或 Git 自带） |
| 性能监视器 | 远程窗口“性能”标签；已测错误/不支持状态，真实 Linux `/proc` 指标尚待用户服务器验收 |
| LSP | 客户端已实现；`rust-analyzer` 组件尚未安装，未做端到端验证 |

## 设计来源

- **ELYTerminal**：自定义标题栏 + 客户区绘制的窗口按钮、固定活动栏 + 资源管理器 / 中间编辑区 / 底部状态栏的列布局、Git 面板与文件树 Git 标记、`motion` 的宽度动画参数、半透明面板 + 窗口模糊的“玻璃”方向、左侧分类 + 右侧分组的设置窗口、主题预览卡与自定义主题入口，以及 90ms smoothstep 光标滑动。
- **FileTerm**（MIT，[St0ff3l/fileterm](https://github.com/St0ff3l/fileterm)）：SSH/SFTP 远程连接与服务器性能监视器的产品形态和交互参考——连接管理器、密钥管理、SFTP 文件列表、远程编辑器、终端/性能面板、CPU/内存/磁盘/网络/进程指标；ElyCode 用 Rust + GPUI 重新实现，没有嵌入它的 Tauri/React 代码。
- **ElyOffice**：离线优先、无账户、无云服务的本地产品定位；MIT 许可；简洁的工具集合而不是重型 IDE。
- **Ely-GPUI-Components**：几乎全部界面元素——`CodeEditor`、`EditorTabs`、`QuickOpen`、`CommandPalette`、`StatusBar`、`ResizeBorder`、`Backdrop`、按钮、图标、主题与动效常量。ElyCode 只在这些组件之上补齐文件层、文档模型和窗口编排。

## 应用图标

![ElyCode 应用图标](../assets/app-icon-512.png)

图标沿用 ElyOffice 的折角纸、纯色块、白色内部图形、单个琥珀点缀和统一软阴影。靛蓝纸身里放一块白色直角编辑器面板：浅色标题条、三个窗口点、居中的 `</>`，括号使用靛蓝，斜杠使用琥珀黄；没有额外下划线。白色面板和折角纸的组合让它与 Ely Agent / ELYTerminal 的深色窗口区分开。

- `assets/app-icon.svg`：主源文件，带阴影，适合 32 px 以上。
- `assets/app-icon-small.svg`：16 / 24 px 无阴影版本。
- `assets/app-icon.ico`：包含 256 / 128 / 64 / 48 / 32 / 24 / 16 的 Windows 图标。
- `assets/app-icon-16.png` … `app-icon-512.png`：常用 PNG 尺寸。
- `build.rs`：通过 `embed-resource` 把资源 ID 1 的图标写入 Windows 可执行文件，GPUI 据此显示标题栏和任务栏图标。

完整的设计对照、尺寸和修改方法见 [应用图标设计](app-icon.md)。

## 它是什么

- **像 VSCode 一样直接**：打开文件夹、点文件、写代码、`Ctrl/Cmd+S` 保存、标签页切换与关闭；查找替换、跳转行、工作区搜索、符号大纲和快速导航都在。
- **像 ELYTerminal 一样安静**：自定义标题栏、固定活动栏、可收起资源管理器、细边框、预设主题（Ely Light / Ely Dark / Catppuccin / Tokyo Night / Nord / Dracula / Gruvbox / Rosé Pine / Solarized / One Light / Kanagawa）、半透明面板与窗口模糊。
- **编辑体验来自 Ely**：行号、括号配对与彩虹括号、缩进参考线、折叠、粘性滚动、多光标（Ely `CodeEditor` 自带），外加缓动滚轮、可见滚动条、90ms smoothstep 光标滑动和一层跟随输入的光标拖尾。
- **带 Git 与语法插件**：资源管理器顶部 Files / Git 两个标签页，Git 面板支持暂存、提交、丢弃、最近提交与 diff；语法高亮由 JSON 插件提供，官方 45 个、用户可导入。
- **带一个最小 LSP 客户端**：Rust 文件可接 `rust-analyzer`，显示诊断、补全、悬停文档并支持转到定义；不可用时退回本地单词补全和启发式符号索引。
- **能连远端服务器**：侧边栏的远程连接管理器保存服务器与密钥记录，密码/私钥登录后打开独立远程窗口；窗口内是 SFTP 文件管理器、与本地共用语法插件的远程编辑器，以及可在“终端 / 性能”之间切换的 SSH dock。
- **不是完整 IDE**：没有调试器、远程 Git 操作（clone/push/pull）、分支切换界面、Git 图谱或多语言语言服务器管理；目标是把“打开、读、改、存、找、提交”和“连上远端、读改远端文件”做得顺手。

## 功能

| 区域 | 功能 |
| --- | --- |
| 资源管理器 | 顶部 Files / Git 标签页；右边缘可横向拖拽调整与编辑器的占比（180–640 px，持久化）；文件树打开 / 展开 / 刷新、文件类型图标、Git 状态标记（M/A/D/U/R/!）、文件夹展开状态保持 |
| Git | 读取当前文件夹所在仓库、分支与 HEAD、暂存/未暂存/未跟踪/冲突分组、暂存/取消暂存/丢弃、提交/修正提交、最近提交、差异查看器 |
| 远程连接 | 活动栏第二个板块；连接 / 密钥两个标签页；新建、编辑、删除服务器记录；密码或私钥认证；保存前可测试登录；保存的每条连接旁也可直接测试 |
| 远程设置 | 设置窗口第二个模块：连接保活、自动重连次数（不重连 / 有限 / 无限）与重试间隔秒；间隔在不重连时禁用 |
| 数据库管理 | 活动栏第三个板块；连接列表按 SQLite / PostgreSQL / MySQL / ODBC 分组并可折叠；新建、编辑、删除连接；SQLite 单文件与本地/远端 SQL 连接 |
| 数据库工作页 | 在原编辑器区域以标签页打开：左侧结构树带筛选和分组计数；主区“数据 / 结果”标签共用行号、固定表头和自适应列宽；表数据支持单元格编辑、新增/删除行；底部常驻 SQL 控制台，支持 Ctrl/Cmd+Enter、历史回填、耗时、清空与收起；表数据读取前 200 行 |
| SSH 密钥 | 新建密钥时输入名称并粘贴私钥内容，支持 OpenSSH、PKCS#1/PKCS#8、PuTTY PPK；自动保存到本机密钥库（Windows 为 `%LOCALAPPDATA%\ElyCode\keys`），不要求选择目录；只保存元数据，不保存口令 |
| 远程窗口 | 独立 GPUI 窗口：左侧 SFTP 文件列表与远端目录面包屑，右侧远程编辑器标签页，底部 240 px 的“终端 / 性能”dock；语法高亮直接复用本地 JSON 语法插件注册表 |
| 性能监视器 | 远程窗口“性能”标签：CPU、内存、交换、磁盘、负载、运行时长、网络历史与进程前 4 名；可切换 1/5/15/30/60 秒采样、停止/启动和失败重试；完整指标依赖 Linux `/proc` |
| SFTP | 列目录、打开文本文件、保存、新建文件夹、重命名、递归删除（符号链接只删链接本身）、上传、下载；文件行右键菜单；工具栏上传和系统文件拖入上传 |
| 文件管理 | 文件/文件夹右键菜单：打开、新建文件/文件夹、重命名、删除到系统回收站、复制路径/相对路径、在文件管理器中显示 |
| 语法插件 | JSON 插件、45 个官方插件（作者：未央 Pro.）、用户插件导入/删除、独立插件窗口（用户/官方标签页）、动态作用于已打开文件 |
| 编辑器 | 行号、语法着色（Rust、JS/TS、Python、Go、C/C++、JSON、Shell、SQL 等；Markdown / 纯文本不着色）、括号彩虹、折叠、粘性滚动、多光标、缓动滚轮、可见滚动条、光标拖尾 |
| 标签页 | 选择、关闭、拖拽重排、固定、预览（下一次预览替换，编辑或双击转正）、未保存圆点、关闭前确认、空标签区双击新建 |
| 文件 | 打开、保存、另存为、未命名文档；新建文本文件直接创建 Untitled-N 标签，首次保存时才选择路径；打开文件、打开文件夹、另存为、背景图片和语法插件导入统一使用系统选择器 |
| 查找 | 文件内查找 / 替换（大小写、整词、正则、全部替换）、跳转行 |
| 搜索 | 工作区内容搜索（防抖 + 后台扫描 + 结果上限）、当前文件符号大纲、工作区符号面板 |
| 导航 | 快速打开文件、命令面板、F12 启发式转到定义、启动参数直接打开文件或文件夹 |
| LSP | `rust-analyzer`：诊断、补全、悬停文档、转到定义；语言服务器不可用时自动退回本地补全/符号索引 |
| 外观 | 独立的设置窗口：内置与自定义主题混排网格、创建/命名/22 色编辑/删除自定义主题、左侧大块 UI 预览与右侧颜色选择器、选中文字色、标准开关、界面/代码字体、px 字号档位、背景图片、背景不透明度与毛玻璃 |
| 设置 | 系统设置 / 远程设置 / 外观设置三个模块，外观固定最后；设置窗口和语法插件窗口独立存在；设置入口在活动栏底部，顶栏已移除重复的设置按钮 |
| 状态栏 | 工作区、文件数、语言、行列号、UTF-8、LF、未保存标记、诊断数量、LSP 状态、操作提示 |
| 活动栏 | 最左侧固定 48 px；上方是板块切换（资源管理器 / 远程连接 / 数据库管理），选中项使用圆角底色和左侧 4 px 滑动条；下方是语法插件和设置；顶部是最近项目菜单 |
| 最近项目 | 记录打开过的目录或独立文件、最近打开时间并按时间倒序排列；打开目录后，目录内文件不会被单独记录。顶部菜单可切换、退出当前项目、删除单个或清空全部；删除只移除记录，不删除磁盘内容 |
| 启动与退出 | 系统设置“启动时”下拉可选“上次工作”或“首页”：上次工作恢复目录/独立文件和标签；关闭主窗口或 Ctrl/Cmd+Q 时若存在未保存文本、远程窗口或数据库连接，会先弹出确认；确认后关闭所有子窗口和连接，取消则保留主窗口 |

## 依赖与版本

- 组件库：`ely-gpui-component`，以 git 依赖固定在提交 `3a7f960b457b6c0d155264a97923f1e85062ad03`
- GPUI：`gpui-pre = "=0.3.12"` 与 `gpui-pre-platform = "=0.3.12"`（Ely 组件库当前对 GPUI 的固定版本）
- Rust 最低版本：**1.98**（Ely 组件库的 MSRV；用 `rustup` 安装稳定版即可）
- Git 管理：调用系统 `git`（PATH 上需要可用的 git），不链接 libgit2，也不需要额外的 Git 开发库。
- 数据库：SQLx 的 SQLite 驱动已 bundled，本地 SQLite 不需要额外安装；PostgreSQL/MySQL 使用 SQLx 原生驱动。ODBC 连接依赖系统 ODBC 驱动管理器与对应数据库驱动（Windows 自带管理器，驱动由用户安装）。
- 终端：`vendor/ely-terminal` 是 Ely 组件的本地补丁副本，用于 Windows ConPTY resize 竞态与点击聚焦修复；`Cargo.toml` 通过 `[patch]` 指向它。
- SSH / SFTP：`russh`（关闭默认的 aws-lc-rs，改用 `ring`，避免 Windows 上额外的 NASM 构建依赖）与 `russh-sftp`，纯 Rust，不链接 libssh2；后台 Tokio 线程与 `async-channel`。
- 应用图标：`embed-resource 3` 作为构建依赖，调用 Windows SDK 的 `rc.exe` 把 `assets/app-icon.ico` 编进可执行文件；找不到资源编译器时构建继续，但不会带自定义图标。
- 密钥库：新建的私钥写在应用自己的目录里；Windows 使用 `%LOCALAPPDATA%\ElyCode\keys`，macOS/Linux 使用配置目录下的 `ElyCode/keys`。ElyCode 不再直接依赖 `rand`，只有测试用 dev-dependency 生成临时密钥；`russh` 自身仍会间接使用 `rand`。
- 远程终端：调用系统 OpenSSH `ssh`。Windows 10 可在“设置 → 应用 → 可选功能”安装 OpenSSH 客户端（通常在 `C:\Windows\System32\OpenSSH\ssh.exe`），或使用 Git for Windows 自带的 `ssh.exe`；macOS / Linux 一般已自带。性能监视器本身走 russh 的 exec 通道，不需要系统 `ssh`。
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

#### 可选：启用 Rust LSP

诊断、补全、悬停文档和 LSP 定义需要 `rust-analyzer`：

```powershell
rustup component add rust-analyzer
rust-analyzer --version
```

安装后重新启动 ElyCode；打开 Rust 文件时状态栏会显示 `LSP 启动中`，握手完成后显示 `LSP 就绪`。也可以在设置里关闭语言服务器，或在命令面板执行“重启语言服务器”。未安装时编辑器会退回本地单词补全和启发式符号索引，不影响正常编辑。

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
cargo test          # 纯逻辑测试：文件读取、搜索、符号、Git、语法插件、主题、设置、密钥库与性能采集解析（当前 79 项）
cargo fmt --check   # 格式
cargo clippy --all-targets
```

`cargo test` 会先编译 GPUI 与 Ely 依赖；测试本身不启动窗口。上游组件库处于早期阶段，clippy 的警告里可能包含它自己的风格提示，所以默认没有加 `-D warnings`。

## 快捷键

`Ctrl` 在 macOS 上替换为 `Cmd`。

| 快捷键 | 动作 |
| --- | --- |
| `Ctrl/Cmd+S` | 保存当前文件 |
| `Ctrl/Cmd+S`（远程窗口） | 保存当前远程文件 |
| `Ctrl/Cmd+Shift+S` | 另存为 |
| `Ctrl/Cmd+N` | 新建未命名文件 |
| `Ctrl/Cmd+O` | 打开文件夹（系统选择器） |
| `Ctrl/Cmd+P` | 快速打开文件 |
| `Ctrl/Cmd+Shift+P` | 命令面板 |
| `Ctrl/Cmd+F` | 文件内查找 |
| `Ctrl/Cmd+H`（macOS 为 `Cmd+Alt+F`） | 文件内替换 |
| `Ctrl/Cmd+G` | 跳转到行 |
| `F3` / `Shift+F3` | 下一个 / 上一个匹配 |
| `Ctrl/Cmd+Shift+F` | 工作区内容搜索 |
| `Ctrl/Cmd+Shift+O` | 当前文件符号大纲 |
| `Ctrl/Cmd+T` | 工作区符号 |
| `F12` | 转到定义（优先 LSP，失败时用符号索引） |
| `Ctrl+Space` | 补全（本地单词 + LSP） |
| `Ctrl/Cmd+Shift+H` | 悬停文档 |
| `Ctrl/Cmd+W` | 关闭当前标签页 |
| `Ctrl/Cmd+B` | 折叠 / 展开侧栏 |
| `Ctrl/Cmd+,` | 设置 |
| `Ctrl/Cmd+Shift+G` | 切换毛玻璃（窗口透明 / 不透明） |
| `Ctrl/Cmd+Q` | 退出 |
| `Esc` | 关闭当前浮层；设置窗口内关闭设置窗口 |

编辑区内的 `Tab` / `Shift+Tab`、`Ctrl/Cmd+Z`、`Ctrl/Cmd+A`、`Ctrl/Cmd+D`、`Ctrl/Cmd+/` 等由 Ely `CodeEditor` 处理。

## 设置窗口

设置是一个和 ELYTerminal 一样独立存在的窗口，而不是主窗口里的弹窗：左侧是模块列表，右侧是可滚动的详细设置。当前模块：

- **系统设置**：启动时（上次工作 / 首页）、界面字体、代码字体、界面字号（12–16 px 档位）、代码字号（10–24 px 档位）、光标滑动、光标拖尾、平滑滚动、语言服务器。
- **远程设置**：连接保活；自动重连次数（0 为不重连，最大无限）与固定重试间隔（秒），不重连时不可选择间隔。
- **外观设置**：一个混排全部主题的网格；创建/命名/编辑/删除自定义主题；自定义主题编辑器左侧是大块 UI 预览，右侧是颜色槽和颜色选择器；毛玻璃、背景图片、背景不透明度。外观栏目固定排在最后，新增其他设置页时也不会改变。

主题预设来自 ELYTerminal 的配色集合：Ely Light、Ely Dark、Catppuccin Latte / Frappé / Macchiato / Mocha、Tokyo Night、Dracula、Nord、Gruvbox Dark、Rosé Pine、Solarized Light、One Light、Kanagawa Wave。主题卡片不按浅色/深色分组，每张卡片自带明暗，选中后界面立即使用该主题的明暗。

没有单独的深色主题开关，也没有浅色/深色/跟随系统分类；“恢复 Ely 主题”会按当前系统外观选择单套 Ely Light 或 Ely Dark。

“创建主题”卡片会复制 Ely Dark 生成自定义主题，立即保存到设置。自定义主题可以改名、编辑 ELYTerminal 的 21 个颜色槽（背景、前景、光标、光标文字、选择背景 + ANSI 0–15），并额外提供“选中文字”颜色；它用于强调色/高亮背景上的选中项文字，例如侧栏当前栏目、主按钮和开关。输入框、开关、滑块等控件的焦点描边不再直接使用终端光标色，而是以主题强调色为主、混入少量光标色，避免白色终端光标让所有主题的焦点状态都变成白色。选中文字留空时会按强调色自动选择黑/白对比色，也可以手动覆盖。删除后当前主题回到 Ely Dark。

设置窗口的关闭、Esc 和再次点击活动栏底部的设置入口都只影响设置窗口；顶栏不再重复放置设置按钮。其他浮层（快速打开、命令面板、查找、搜索、大纲、符号、补全、悬停）仍使用原来的窗口内弹层设计。

## 活动栏、资源管理器与 Git

最左侧是固定的 48 px 活动栏，收起资源管理器时它仍然保留。活动栏分成两组：

- **上方板块**决定当前可伸缩资源管理器显示什么。现有“资源管理器”和“远程连接”两个板块；文件和 Git 是资源管理器内部的标签页，因此不重复占据活动栏。选中项使用圆角底色，左侧贴边有一条 4 px 滑动条，滑块相对选中按钮垂直居中；切换板块时它播放 220ms 滑动动画，后续可以在 `src/sidebar.rs` 的 `Panel` 中继续添加板块。
- **下方功能入口**是语法插件和设置，分别打开独立窗口，不参与资源管理器内容切换。
- **顶部最近项目**入口用列表图标代替原 `<>` 标志；点击展开最近打开的目录/独立文件菜单，每条记录显示最近打开时间并按时间倒序排列。可以快速切换、删除单条记录或清空全部记录；删除记录不会删除磁盘上的文件或文件夹。菜单顶部显示当前项目及退出按钮。

最近项目只记录“编辑环境”：打开目录时记录目录，目录内打开或编辑的文件不会单独进入历史；只有没有打开目录时打开的独立文件才作为文件记录。这样在同一个项目里切换多个文件不会刷满最近项目。

资源管理器右边缘有一条 1 px 分隔线，外加一条 8 px 宽的透明拖拽命中区。命中区绝对定位覆盖在边界上，不占用布局宽度，因此资源管理器和编辑器之间不会出现额外缝隙。用鼠标左右拖动即可像 VSCode 一样调整两者占比；宽度限制在 180–640 px，释放后写入设置并在下次启动恢复。收起资源管理器时分隔条随之隐藏，展开后继续使用上次宽度。

资源管理器顶部是 **Files / Git** 两个标签页。Git 页会读取当前文件夹所在的 Git 仓库，显示分支/HEAD、已暂存、未暂存、未跟踪和冲突文件，可以暂存、取消暂存、丢弃修改、提交或修正提交，并浏览最近提交与差异。文件树行会显示 M/A/D/U/R/! 状态标记；未跟踪文件夹里的子项显示 U。Git 操作使用系统 `git`（PATH 上必须有 git），不会修改全局 git 配置。

## 远程连接与 SSH / SFTP

活动栏第二个板块是“远程连接”。选中后，资源管理器区域变成连接管理器，顶部有 **连接 / 密钥** 两个标签页：

- **连接**：列出已保存的服务器记录；每条显示名称、`用户@主机` 和认证方式。行尾有测试、编辑、删除按钮。点击行本身会连接服务器；密码连接先弹出密码框，加密私钥先弹出口令框，然后打开一个独立的远程窗口。顶部的“新建连接”打开表单：名称、服务器、用户名、端口、认证方式、私钥、远端初始目录。表单内的“测试连接”可以临时输入密码或口令来验证 SSH 登录，不要求先保存；测试用的密码/口令只留在输入框对应的内存状态里，关闭表单即丢弃。
- **密钥**：点击“新建密钥”后输入密钥名称，并粘贴私钥内容。支持 OpenSSH、PKCS#1/PKCS#8 和 PuTTY PPK。ElyCode 会校验格式、去掉 BOM/CRLF 前导垃圾并规范化，然后按原格式自动保存到应用自己的密钥库；不需要用户选择目录，也不会生成 `.pub` 文件。Windows 路径为 `%LOCALAPPDATA%\ElyCode\keys`，Unix 上目录权限尝试设为 0700、文件 0600。支持带口令与不带口令的私钥；DSA、SSH2、FIDO/安全密钥、证书和公钥仍会被拒绝并给出提示。设置文件只保存名称、路径、算法、SHA256 指纹、是否加密、cipher、KDF 轮数与创建时间，不保存私钥正文或口令。被连接引用的密钥不能删除；由 ElyCode 管理的密钥在删除前会确认，并在确认后同时删除密钥库文件。
- **密钥表单与连接表单**：从连接表单点击“新建密钥…”会暂存当前连接草稿；保存密钥后自动回到连接表单并选中新密钥，取消则原样恢复连接名称、服务器、端口等字段。

远程窗口沿用 FileTerm 的布局方向：

- **左侧 SFTP 文件管理器**：工具栏提供上一级、刷新、上传、新建文件夹；面包屑可点击跳转。文件行点击目录进入、点击文本文件在右侧编辑器打开；右键菜单包含打开、下载（文件）、新建文件夹、重命名、删除。删除目录会递归删除内容，但符号链接只删除链接本身，不会沿链接删除目标。支持把系统文件直接拖进 SFTP 列表上传到当前目录；上传结束后静默刷新列表。
- **远程编辑器**：每个远程文件一个标签页，未保存时显示圆点，关闭前确认。编辑器复用本地 `CodeEditor`，并按远程路径调用同一个 `syntax_plugins` 注册表，因此本地 `.rs`、`.py`、`.ts` 等文件的语法规则与远程文件完全一致；`Ctrl/Cmd+S` 保存回远端。只打开 UTF-8 文本，超过 8 MB 或含二进制内容会被拒绝。
- **底部 dock**：240 px 的 dock 有“终端 / 性能”两个标签，默认终端。终端直接启动系统 OpenSSH `ssh`，使用同一主机、端口、用户名和可选私钥；连接参数包含 `ConnectTimeout=20`、`StrictHostKeyChecking=accept-new`，并按“远程设置”的连接保活开关写入 `ServerAliveInterval` / `ServerAliveCountMax`。窗口打开时终端先获得焦点；点击终端也会重新取得键盘焦点。`vendor/ely-terminal` 修补了 Windows ConPTY 首帧 resize 被静默丢弃的问题，避免 `clear` 后提示符被滚出可视区。
- **性能监视器**：首次点击“性能”标签才启动采集，之后即使切回终端也继续采样以保留网络历史。面板按 FileTerm 侧栏的语义展示 CPU、内存、交换、磁盘、运行时长、1/5/15 分钟负载、网络发送/接收速率与历史曲线，以及按内存/CPU/命令排序的前 4 个进程；支持 1/5/15/30/60 秒采样间隔、停止前确认、失败重试和“SSH 已断开”状态。完整指标通过一次只读 SSH exec 读取 Linux `/proc`、`df` 和 `ps`；非 Linux 或缺少 `/proc` 时显示不支持/部分指标，不影响 SFTP 和终端。监视器复用 SFTP 所在的 SSH 连接：采集执行期间 SFTP 请求会短暂等待，大文件传输时监控样本会延后但不会把排队时间误计为采集失败。

### 远程设置

设置窗口的“远程设置”控制之后打开的远程窗口：

- **连接保活**：开启时 SFTP、监控 exec 和系统 ssh 终端都会发送 SSH 心跳（默认 30 秒，3 次无响应后断开）；关闭时同时取消 russh 的空闲断开和终端心跳。
- **自动重连**：仅对已经建立过的 SFTP/监控连接生效。重试次数可选不重连、有限次数或无限；间隔为每次重连前等待的固定秒数。认证失败、主机密钥变化不会自动重试。终端是独立的系统 ssh，不会随 SFTP 自动重启，避免重新要求密码和丢失 shell 状态。

安全与认证：

- 密码和私钥口令**不写入设置文件**，也不写入日志；它们只在 GPUI 内存中的一次连接/测试期间存在。ElyCode 目前没有接系统钥匙串。私钥正文只写入应用密钥库文件，不写进 `settings.json`。
- 每次连接前会读取磁盘上的私钥文件判断是否加密，并校验它与密钥记录中的 SHA256 指纹是否一致，避免旧元数据或文件被替换导致用错密钥。开放格式中的带口令私钥无法在不解锁时读取指纹，因此记录中可能留空，连接时再按口令解析。加密 OpenSSH 私钥通过 `PrivateKey::is_encrypted()`/`KeyIsEncrypted` 判断；OpenSSH、PKCS#8、PKCS#5 与 PPK 带口令时都会先按口令解析，确实需要口令才弹框。
- 主机密钥使用 `~/.ssh/known_hosts`（Windows 优先 `HOME`，其次 `USERPROFILE`）：未知主机按 accept-new 记录，已记录但发生变化的主机密钥会被拒绝。
- SFTP 通道使用 russh/russh-sftp，远程终端使用系统 `ssh`，两者是独立的 SSH 连接。因此密码或加密私钥口令可能被输入两次：一次给 SFTP，一次由终端里的 `ssh` 再询问。终端也不会自动进入连接的“远端初始目录”，它会落在服务器的登录 Home。
- 性能监视器的采集命令是固定脚本，不拼接用户输入；进程名会去除控制字符并截断。监控错误只显示中文提示，不会把远端 stderr 原样展示或写入日志。

这块功能目前是可用 MVP，而不是完整 FileTerm 对等实现：没有跳板机/代理、SSH Agent、MFA、端口转发、断线期间的请求重放、传输进度/断点续传/校验和；上传下载以整文件读入内存，目录不能递归上传/下载，也不支持从远端列表拖到本地。监控没有 GPU、温度、每网卡/所有挂载点、网络连接列表或持久化历史；性能数据只在当前窗口内保存 600 个网络点。远程窗口关闭时不会逐页询问未保存文档（关闭单个标签页会询问）。远端目录没有文件系统 watcher，操作后和手动刷新时才重新读取。

## 数据库管理

活动栏第三个板块是“数据库管理”。连接记录按 **SQLite 文件 / PostgreSQL / MySQL / ODBC** 分组显示在可折叠区中，可以新建、编辑和删除；点击记录即连接，并在原编辑器区域打开数据库标签页。

- **引擎**：SQLite 单文件由 bundled SQLite 直接打开，不要求外部服务；PostgreSQL 与 MySQL 使用 SQLx 原生驱动；其他 SQL 数据库（SQL Server、Oracle、DB2 等）通过系统 ODBC 驱动接入。ODBC 需要用户在系统中安装对应驱动，ElyCode 不负责安装。
- **连接信息**：保存名称、主机、端口、数据库、用户名、SQLite 文件路径或 ODBC 连接字符串。密码不写入设置文件，只在本次运行的内存中缓存；ODBC 连接字符串明确拒绝保存 PWD= / Password=，连接时再询问。
- **数据库标签页**：左侧是 catalog/schema/table/view 结构树，可按表名筛选，分组显示数量；主区用“数据 / 结果”切换表数据与查询结果。表格统一显示行号、按样本估算列宽，并把表头固定在滚动区域上方；点击单元格后可在底部编辑条查看完整值并写回；新增行、删除行要求表有主键，删除需要再次确认，视图与无主键表只读，未修改的值不会写回。
- **SQL 控制台**：常驻页面下方的终端式 dock，包含执行记录、耗时、多行 SQL 输入和运行按钮。Ctrl/Cmd+Enter 执行，点击历史记录可把 SQL 回填到输入框；查询成功自动切到“结果”，写操作没有结果集时显示执行成功状态，错误会同时留在控制台和结果页。控制台可收起，高度随窗口高度收缩；在较小窗口中默认收起，避免挤压数据表。
- **生命周期**：数据库标签页在切换文件夹工作区时保留，关闭标签页会结束对应后台连接；数据库连接不会跨应用重启恢复。

当前数据库工具是可用的 MVP：表数据有 200 行上限，没有分页、事务编辑、查询取消、索引/约束编辑器或导出功能；控制台历史只保留当前数据库标签页内的最近 40 条，关闭标签页后丢失。SQL 查询仍没有行数上限，大结果集会占用内存。SQLx 通用驱动对日期、numeric、UUID、JSON、数组等复杂查询结果类型覆盖有限；表数据会先转文本读取，SQL 结果遇到复杂类型时建议改用 ODBC 连接。数据库密码只驻留内存，没有系统钥匙串。

## 启动与退出

系统设置里有“启动时”下拉菜单：

- **上次工作**（默认）：启动时打开上次操作的目录或独立文件，并按保存顺序还原文件标签页和活动标签；切换工作区时会先关闭旧标签和会话。上次目标不存在或不合法时回到未打开状态，资源管理器显示引导按钮。
- **首页**：启动时不打开上次的工作环境、目录或独立文件，也不恢复标签页；显示首页，并默认折叠资源管理器。

命令行显式传入路径时仍优先打开该路径，不受“首页”设置影响。从命令行传入文件时打开其父目录作为工作区。

关闭主窗口或按 Ctrl/Cmd+Q 时，如果存在未保存的文本文件、已打开的远程连接窗口或已打开的数据库连接，会先弹出模态确认：选择取消保留主窗口和连接；确认后关闭主窗口、设置/语法/远程子窗口以及数据库连接。标签页会话仍按“上次工作”保留（数据库标签不恢复），未保存内容不会写入磁盘。没有活动状态时直接关闭应用。

最近项目菜单顶部会显示“当前项目”和退出按钮。退出会关闭所有标签页、清空当前工作目录，回到编辑器未打开任何项目的状态；有未保存修改时会先确认。退出不会删除最近项目记录或磁盘文件，清理记录后仍可从历史重新打开。

会话记录文件路径、标签页顺序和活动文件，正常退出或关闭主窗口后仍会保留，供下次启动恢复；切换单文件/文件夹工作区或退出当前项目时会清空会话。未命名标签页的未保存内容、光标位置和滚动位置不会写入设置。

## 文件管理

文件树和文件夹支持右键菜单：打开、新建文件、新建文件夹、重命名、删除（移到系统回收站）、复制路径、复制相对路径、在文件管理器中显示。工作区根行和空白区域右键可以新建文件/文件夹，但不会提供删除根目录。

首页提供打开文件、打开文件夹、新建文件与命令面板；未打开任何文件夹时，资源管理器也显示打开文件、打开文件夹、新建文本文件三个引导按钮。新建文本文件直接创建名为 `Untitled-N` 的未保存标签，不弹出保存对话框；首次保存时才选择位置，保存成功后该文件成为当前单文件工作区并进入最近项目记录。

删除会先确认，再在后台调用系统回收站；不会在回收站不可用时退化成永久删除。删除或重命名已经打开的文件时，会同步更新标签页路径、语法高亮路径和语言标签；有未保存修改时会关闭相关文档并给出警告。

## 语法插件

语法高亮不再写死在 app 里，而是由 JSON 插件声明。官方 45 个插件编译在程序内，作者统一为 **未央 Pro.**；用户可以在独立的“语法插件”窗口（左侧活动栏拼图图标）顶部“用户插件 / 官方插件”标签页查看、导入和删除自己的插件。

插件可声明名称、作者、版本、扩展名、完整文件名、行注释、注释起始规则、关键字、常量和通用/JSON/不着色高亮器。导入后，符合扩展名或文件名的文件立即使用新插件；已打开文件的高亮也会刷新。格式、字段说明和示例见 [语法插件格式](syntax-plugins.md)。

客户端只提供词法级高亮，不支持块注释、正则规则或语义分析；复杂语言可先用关键字表和通用高亮器。

所有布尔设置都使用 Ely 的标准 `Switch`；资源管理器开关保留在顶栏和活动栏上方，不在设置里重复。

## 设置文件

切换主题、玻璃、侧栏或字号后，设置会写入：

- Windows：`%APPDATA%\ElyCode\settings.json`
- macOS：`~/Library/Application Support/ElyCode/settings.json`
- Linux：`$XDG_CONFIG_HOME/ElyCode/settings.json`（或 `~/.config/ElyCode/settings.json`）

字段（新字段在旧设置文件里缺省时会自动取默认值）：

```json
{
  "glass": true,
  "sidebar": true,
  "explorer_width_px": 240.0,
  "startup": "last_work",
  "recent_projects": [],
  "last_project": null,
  "session": {
    "open_files": [],
    "active_file": null
  },
  "remote_connections": [
    {
      "id": "connection-example",
      "name": "生产服务器",
      "host": "example.com",
      "port": 22,
      "username": "deploy",
      "auth": { "type": "key", "key_id": "key-example" },
      "remote_dir": "."
    }
  ],
  "remote_keys": [
    {
      "id": "key-example",
      "name": "deploy",
      "path": "C:\\Users\\Administrator\\AppData\\Local\\ElyCode\\keys\\key-example.key",
      "algorithm": "ssh-ed25519",
      "fingerprint": "SHA256:…",
      "encrypted": false,
      "cipher": null,
      "kdf_rounds": null,
      "managed": true,
      "created_at": 0
    }
  ],
  "remote_keepalive": true,
  "remote_reconnect_attempts": 0,
  "remote_reconnect_interval_secs": 5,
  "database_connections": [],
  "editor_font_px": 13.0,
  "ui_font_px": 13.0,
  "ui_font": null,
  "mono_font": null,
  "background_image": null,
  "background_opacity": 0.88,
  "theme": "ely-dark",
  "custom_themes": [],
  "syntax_plugins": [],
  "lsp_enabled": true,
  "lsp_command": "rust-analyzer",
  "cursor_trail": true,
  "cursor_glide": true,
  "smooth_scroll": true,
  "last_folder": "C:\\Projects\\SomeProject",
  "recent_files": ["C:\\Projects\\SomeProject\\src\\main.rs"]
}
```

删除该文件即可回到默认设置（Ely Dark 主题、无自定义主题、13 px 界面/代码字号、玻璃开、侧栏开、LSP 开、光标滑动/拖尾开、平滑滚动开、远程连接/密钥列表为空）。密码、私钥口令和私钥正文不会出现在这个文件里。

## 源码结构

```
src/
  main.rs      应用入口：日志、参数、设置、窗口选项、GPUI 启动
  app.rs       窗口状态与视图：活动栏、资源管理器、标签页、编辑器、状态栏、浮层、命令
  files.rs     纯 std 的文件层：目录读取、文件索引、UTF-8 / 二进制 / 大文件检查、回收站
  git.rs       系统 git CLI 封装：状态解析、暂存、提交、丢弃、日志、差异
  git/         Git 面板、diff 解析与后台操作
  settings.rs  设置模型、最近项目、会话、语法插件、远程连接/密钥与跨平台配置路径
  sidebar.rs   固定活动栏：板块/功能入口数据、粗选中条与滑动动画
  syntax_plugins.rs  JSON 语法插件 schema、官方/用户注册表、动态高亮、路径解析
  theme_presets.rs  ELYTerminal / iTerm2 主题解析、22 色自定义主题与 Palette 映射
  search.rs    工作区文件内容搜索
  symbols.rs   启发式符号提取与工作区符号索引
  lsp.rs       最小 LSP 客户端：stdio JSON-RPC、文档同步与 UTF-16 位置换算
  remote.rs    SSH/SFTP 模型、本机密钥库、russh 后台 worker、监控 exec 与 POSIX 路径工具
  remote_policy.rs  远程保活、重连策略与设置快照
  remote_window.rs  独立远程窗口：SFTP 文件管理器、远程编辑器、终端/性能 dock
  database.rs  数据库连接模型、SQLx / ODBC 后台 worker、结构与表数据
  database_view.rs  数据库工作页：可筛选结构树、固定表头数据网格、编辑条与底部 SQL 控制台
  monitor.rs   服务器性能采集命令、/proc 解析、差分状态机、格式化与阈值模型
assets/themes/ ELYTerminal 的主题色文件（MIT，见 LICENSE）
assets/syntax/official.json  45 个官方语法插件（作者：未央 Pro.）
assets/app-icon.svg          应用图标源文件（带阴影）
assets/app-icon-small.svg    16 / 24 px 无阴影图标源文件
assets/app-icon.ico          多尺寸 Windows 图标（16–256）
assets/app-icon-*.png        常用 PNG 尺寸
docs/syntax-plugins.md       用户语法插件格式与导入说明
docs/app-icon.md             图标设计规则、尺寸与修改方法
build.rs                     将 Windows 图标资源写入可执行文件
vendor/ely-terminal/        Ely 终端的本地补丁副本（ConPTY resize / 点击聚焦）
```

设计上的几个取舍：

- **组件优先**：标题栏使用 `drag_region` + `WindowControls` + `IconButton` 拼装，以保留玻璃背景；活动栏、侧栏宽度动画、资源管理器标签页、Git 面板使用 Ely 组件与同一套 `motion` 参数。
- **编辑核心复用**：没有自造文本缓冲区，直接使用 `ely_gpui_component::editor::CodeEditor`；语法由 JSON 插件注册表按文件名/扩展名解析，插件只提供词法规则，颜色始终来自当前主题。
- **本地优先的多窗口**：主编辑器、设置、语法插件和每个远程工作区各有独立窗口；文件读写直接走 `std::fs`，Git 只调用系统 `git`，SSH/SFTP 由纯 Rust 后台线程处理，没有后台服务、账户或遥测。
- **远程与本地共用编辑核心**：远程文件不是另一套编辑器，它复用同一个 `CodeEditor` 和 `syntax_plugins::language_for_path` / `highlight_line`；远程窗口只负责路径、文档脏状态和 SFTP 保存。
- **失败可见**：文件读不了、保存失败、路径不存在、SSH 认证失败或 SFTP 超时都会在状态栏/表单里给出提示；设置文件损坏时保留原文件并使用默认设置。

## 已知限制

- 目前只支持 **UTF-8** 文本；二进制、超过 8 MB 的文件会被拒绝打开。
- LSP 目前只接 Rust 的 `rust-analyzer`；本机尚未安装该组件。安装后可在设置里开关，或在命令面板执行“重启语言服务器”。其他语言仍使用本地补全和启发式符号索引。
- 没有调试器、远程 Git 操作（clone/push/pull）、分支切换界面、Git 图谱或多语言 LSP 管理。Git 需要系统 `git` 在 PATH 上；状态只在打开/刷新/操作后读取，没有文件系统 watcher。
- 远程终端依赖系统 OpenSSH `ssh`；SFTP 与终端是两条独立 SSH 连接，密码/口令可能输入两次，终端也不共享 SFTP 的登录状态。终端不随 SFTP 自动重连，避免再次要求密码和丢失远端 shell 状态；没有跳板机、代理、SSH Agent、MFA、端口转发或共享连接复用。
- 远程密码/口令只驻留内存，没有系统钥匙串；主机密钥采用 accept-new 写入 `known_hosts`，没有首次连接的指纹确认界面。`known_hosts` 不可写时只记录日志并接受当前主机，适合个人开发环境而不是高安全审计场景。
- SFTP 上传/下载以整文件读入内存，没有进度、断点续传、校验和、并发队列或速度限制；目录不能递归上传/下载，也不能从远端列表拖到系统文件管理器。删除目录会递归执行，符号链接只删链接本身。
- 远程编辑器只支持 UTF-8 文本和 8 MB 以内的文件；二进制/大文件会被拒绝。远程窗口关闭不会检查所有未保存文档，关闭单个标签页时会检查。
- SSH 私钥在 Windows 上没有像 Unix `chmod 0600` 那样收紧 ACL；请确保 `%LOCALAPPDATA%` 用户目录没有被放宽。密钥库支持 OpenSSH、PKCS#1/PKCS#8 与 PuTTY PPK；DSA、SSH2、FIDO 和证书仍不受支持。旧设置里指向外部文件的密钥记录仍然可以连接，但不会被自动迁移。`managed=true` 的密钥删除记录时会删除密钥库文件，旧记录只删除记录。
- 保活关闭后没有 SSH 心跳和空闲断开，半开 TCP 连接可能直到下一次操作才被发现。自动重连次数和间隔在远程窗口打开时取快照；修改设置后需重新打开窗口。
- 自动重连只恢复 SFTP/监控连接，不重放断线期间的写入请求；终端保持原进程。
- 数据库工具是 MVP：表数据最多显示 200 行，无分页、事务编辑、查询取消、DDL 图形编辑器、导入导出或数据库标签恢复；无主键/视图不能通过表格写回。SQLx 的通用结果类型覆盖有限，复杂 PostgreSQL/MySQL 查询类型建议使用 ODBC 连接。
- 数据库密码只在当前进程内存中缓存，没有系统钥匙串；关闭标签页会结束该连接。SQL 执行区是明确的手动操作，不自动加 WHERE 或事务保护。
- 当前 Ely `CodeEditor`（rev 3a7f960）没有软换行 API，编辑器尚未提供“换行显示”设置；实现需要上游组件 fork/升级。
- 性能监视器完整指标需要 Linux `/proc`；macOS/BSD 只能显示 `df`/`ps` 等部分指标，Windows SSH 服务器会显示不支持。没有 GPU、温度、每个网卡/文件系统、网络连接列表或历史落盘；监控 exec 与 SFTP 共用 worker，采集期间 SFTP 可能延迟，SFTP 重连成功后监控会恢复。
- 连接测试只验证 SSH 登录和 SFTP 子系统，不验证远端初始目录是否可读、权限是否足够或写入是否成功；性能测试也不验证服务器是否支持 exec。
- Git 差异查看器使用 Ely 自带语言识别着色，不使用用户语法插件。
- 语法插件只支持行注释和词法关键字；不支持块注释、正则、嵌套语法或语义高亮。用户插件通过系统文件选择器导入，冲突的扩展名/文件名会被拒绝。
- 文件内替换按字面文本写入，不展开正则捕获组；工作区搜索默认不区分大小写，结果最多 500 条 / 4000 个文件。
- 符号大纲、工作区符号和启发式转到定义是行级正则提取，不理解作用域、重载或类型；F12 在 LSP 不可用时会退回它。
- 主题明暗由生效的主题决定：选择浅色主题会切到浅色，选择深色主题会切到深色；没有单独的深色主题，恢复 Ely 时按当前系统选择单套 Ely Light/Ely Dark。
- 主窗口、设置窗口和语法插件窗口共用同一个应用实体，但各自拥有窗口根、焦点和关闭按钮；关闭设置/插件窗口只移除该窗口。其他弹层仍使用 Ely `Backdrop`。
- 字号使用 px 档位：界面字号 12–16 px，代码字号 10–24 px。代码字号按绝对 px 计算，调整界面字号时会同步换算编辑器缩放，保持代码字号不变。
- 光标滑动与拖尾是叠加在 Ely `CodeEditor` 上的一层自绘动画：滑动期间（90ms）暂时隐藏原生光标并绘制 smoothstep 移动的光标，结束后恢复原生光标；位置按等宽字符估算，含 Tab 或宽字符的行可能有少量偏差。跨 8 行以上或 480 像素以上的跳转直接跳转，不做滑动/拖尾。
- 滚轮由应用自己截获并缓动滚动，支持鼠标滚轮和触控板像素滚动；`Shift+滚轮` 仍交给编辑器做水平滚动。小地图已关闭，避免滚动时对整篇文件逐行着色。
- 背景图片会透过标题栏、侧栏、标签栏、编辑区和状态栏的半透明表面显示；编辑区透明度跟随“背景不透明度”滑杆，亮度较高的图片下文字对比度会下降，可调低图片不透明度或关闭玻璃。
- 预设主题会把终端配色的 background/foreground/16 色映射到界面与语法色；自定义主题与 ELYTerminal 一样使用 5 个语义色 + 16 个 ANSI 色，并额外提供“选中文字”色，用于选中项、主按钮、开关等强调色元素的可读性。
- 换行符统一按 LF 展示，保存时不主动转换；不会监听磁盘上的外部修改。
- 未命名文档“另存为”后，语言标签和高亮路径会立即更新。
- 语法插件、Git 面板和文件右键菜单都不提供撤销；删除的条目可以从系统回收站恢复。
- 启动恢复只恢复文件标签页及活动文件，不保存未命名标签的未保存内容、光标位置或滚动位置；最后目标是独立文件时，也会按独立文件环境恢复。
- 打开目录后，目录内部文件不会进入最近项目；最近项目只保留目录本身，避免同一项目的多个文件占满历史。
- 最近项目只记录打开过的路径；删除记录、清除全部都不会删除实际文件或文件夹。
- 切换文件夹、切换到单文件工作区或从最近项目切换环境时，会先关闭旧标签页并清空旧会话，避免新工作区里残留上一个项目的文件；有未保存文件时保留当前标签并提示先保存或关闭。
- 打开文件、打开文件夹、另存为、背景图片和语法插件导入统一使用系统选择器；不再保留应用内路径输入框。
- 关闭窗口不会逐页询问未保存内容；关闭**标签页**时会询问。
- 毛玻璃效果取决于平台：Windows 使用 GPUI 的 `Blurred`（Win10 为 Acrylic，拖动时可能略有延迟；Win11 正常），Linux 需要合成器支持，macOS 的系统模糊由 GPUI 提供。
- Ely 组件库是活跃开发中的早期项目；本仓库固定了 git rev，升级时需要一起处理 API 变化。

## 中文与提交规范

- 代码注释、日志、调试信息、用户可见文案和 git 提交信息使用简体中文；Rust 标识符、crate 名、协议名和专有名词保留原文。
- 默认界面语言为简体中文，Ely 内置组件通过 `zh-CN` 内置文案显示。
- 提交格式、范围、正文结构和提交前检查见 [CONTRIBUTING.md](../CONTRIBUTING.md)；仓库根目录的 `.gitmessage` 是提交模板。

## 主题来源与许可

预设主题文件来自 ELYTerminal 使用的 [iTerm2-Color-Schemes](https://github.com/mbadolato/iTerm2-Color-Schemes) 配色集合，按 MIT 许可随仓库放在 `assets/themes/`；许可证全文在 `assets/themes/LICENSE`。ElyCode 只读取这些 `key = value` 颜色文件，并把颜色映射到 Ely `Palette`、语法色和界面 token。

## 许可

MIT。Ely GPUI Component、GPUI 及其图标、字体沿用各自的上游许可证；主题配色沿用 iTerm2-Color-Schemes 与各主题作者的许可。远程连接的产品交互参考了 MIT 许可的 [FileTerm](https://github.com/St0ff3l/fileterm)，ElyCode 未包含其源代码或前端资源。
