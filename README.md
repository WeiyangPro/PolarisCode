# ElyCode

ElyCode 是 Ely 产品家族里的轻量代码 / 文本编辑器：一个窗口、一棵文件树、一排标签页、一块代码编辑区，没有欢迎向导之外的打扰。它用 **Rust + GPUI** 写成，界面与交互来自 **Ely-GPUI-Components**，窗口质感沿用了 ELYTerminal 的毛玻璃方向，编辑器的光标、折叠、缩进和语法着色沿用 Ely 自家的 `CodeEditor`。

> **状态**：**已在 Windows 10 Pro 19045 x64 上完成真实构建、单元测试与启动冒烟测试**。验证环境：Rust 1.100.0（`x86_64-pc-windows-msvc`）、Visual Studio 2022 Build Tools 17.14.45（MSVC 14.44 / Windows SDK 10.0.26100.0）。`cargo build` 通过，`cargo test` 33 项全部通过；启动冒烟测试成功创建 GPUI 窗口并完成 Direct3D 11.1 设备初始化。LSP 客户端已实现，但本机未安装 `rust-analyzer` 组件，真实语言服务器的端到端交互尚未实测。`Cargo.lock` 已提交。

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
| 测试 | `cargo test`：33 passed |
| 冒烟测试 | 窗口启动、NVIDIA GTX 1060 / Direct3D 11.1 初始化成功 |
| LSP | 客户端已实现；`rust-analyzer` 组件尚未安装，未做端到端验证 |

## 设计来源

- **ELYTerminal**：自定义标题栏 + 客户区绘制的窗口按钮、左侧栏 / 中间编辑区 / 底部状态栏的列布局、`motion` 的宽度动画参数、半透明面板 + 窗口模糊的“玻璃”方向、左侧分类 + 右侧分组的设置窗口、主题预览卡与自定义主题入口，以及 90ms smoothstep 光标滑动。
- **ElyOffice**：离线优先、无账户、无云服务的本地产品定位；MIT 许可；简洁的工具集合而不是重型 IDE。
- **Ely-GPUI-Components**：几乎全部界面元素——`CodeEditor`、`EditorTabs`、`QuickOpen`、`CommandPalette`、`StatusBar`、`ResizeBorder`、`Backdrop`、按钮、图标、主题与动效常量。ElyCode 只在这些组件之上补齐文件层、文档模型和窗口编排。

## 它是什么

- **像 VSCode 一样直接**：打开文件夹、点文件、写代码、`Ctrl/Cmd+S` 保存、标签页切换与关闭；查找替换、跳转行、工作区搜索、符号大纲和快速导航都在。
- **像 ELYTerminal 一样安静**：自定义标题栏、可折叠侧栏、细边框、预设主题（Ely Light / Ely Dark / Catppuccin / Tokyo Night / Nord / Dracula / Gruvbox / Rosé Pine / Solarized / One Light / Kanagawa）、半透明面板与窗口模糊。
- **编辑体验来自 Ely**：行号、括号配对与彩虹括号、缩进参考线、折叠、粘性滚动、多光标（Ely `CodeEditor` 自带），外加缓动滚轮、可见滚动条、90ms smoothstep 光标滑动和一层跟随输入的光标拖尾。
- **带一个最小 LSP 客户端**：Rust 文件可接 `rust-analyzer`，显示诊断、补全、悬停文档并支持转到定义；不可用时退回本地单词补全和启发式符号索引。
- **不是完整 IDE**：没有调试器、Git 面板、插件系统和多语言语言服务器管理；目标是把“打开、读、改、存、找”做得顺手。

## 功能

| 区域 | 功能 |
| --- | --- |
| 文件树 | 打开 / 重开文件夹、展开折叠、目录优先排序、文件类型图标、刷新、忽略 `.git` / `target` / `node_modules` 等 |
| 编辑器 | 行号、语法着色（Rust、JS/TS、Python、Go、C/C++、JSON、Shell、SQL 等；Markdown / 纯文本不着色）、括号彩虹、折叠、粘性滚动、多光标、缓动滚轮、可见滚动条、光标拖尾 |
| 标签页 | 选择、关闭、拖拽重排、固定、预览（下一次预览替换，编辑或双击转正）、未保存圆点、关闭前确认、空标签区双击新建 |
| 文件 | 打开、保存、另存为（相对路径按工作区解析，自动创建父目录）、未命名文档 |
| 查找 | 文件内查找 / 替换（大小写、整词、正则、全部替换）、跳转行 |
| 搜索 | 工作区内容搜索（防抖 + 后台扫描 + 结果上限）、当前文件符号大纲、工作区符号面板 |
| 导航 | 快速打开文件、命令面板、F12 启发式转到定义、启动参数直接打开文件或文件夹 |
| LSP | `rust-analyzer`：诊断、补全、悬停文档、转到定义；语言服务器不可用时自动退回本地补全/符号索引 |
| 外观 | 独立的设置窗口：内置与自定义主题混排网格、创建/命名/22 色编辑/删除自定义主题、左侧大块 UI 预览与右侧颜色选择器、选中文字色、标准开关、界面/代码字体、px 字号档位、背景图片、背景不透明度与毛玻璃 |
| 设置 | 外观设置 / 编辑器设置两个模块，后续可继续加栏目；侧栏开关留在顶栏，顶栏不再放主题/明暗/毛玻璃按钮 |
| 状态栏 | 工作区、文件数、语言、行列号、UTF-8、LF、未保存标记、诊断数量、LSP 状态、操作提示 |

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
cargo test          # 纯逻辑测试：路径、文件读取、搜索、符号、LSP 位置换算、主题、设置序列化（当前 33 项）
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

- **外观设置**：一个混排全部主题的网格；创建/命名/编辑/删除自定义主题；自定义主题编辑器左侧是大块 UI 预览，右侧是颜色槽和颜色选择器；毛玻璃、背景图片、背景不透明度。
- **编辑器设置**：界面字体、代码字体、界面字号（12–16 px 档位）、代码字号（10–24 px 档位）、光标滑动、光标拖尾、平滑滚动、语言服务器。

主题预设来自 ELYTerminal 的配色集合：Ely Light、Ely Dark、Catppuccin Latte / Frappé / Macchiato / Mocha、Tokyo Night、Dracula、Nord、Gruvbox Dark、Rosé Pine、Solarized Light、One Light、Kanagawa Wave。主题卡片不按浅色/深色分组，每张卡片自带明暗，选中后界面立即使用该主题的明暗。

没有单独的深色主题开关，也没有浅色/深色/跟随系统分类；“恢复 Ely 主题”会按当前系统外观选择单套 Ely Light 或 Ely Dark。

“创建主题”卡片会复制 Ely Dark 生成自定义主题，立即保存到设置。自定义主题可以改名、编辑 ELYTerminal 的 21 个颜色槽（背景、前景、光标、光标文字、选择背景 + ANSI 0–15），并额外提供“选中文字”颜色；它用于强调色/高亮背景上的选中项文字，例如侧栏当前栏目、主按钮和开关。选中文字留空时会按强调色自动选择黑/白对比色，也可以手动覆盖。删除后当前主题回到 Ely Dark。

设置窗口的关闭、Esc 和再次点击顶栏齿轮都只影响设置窗口；其他浮层（快速打开、命令面板、查找、搜索、大纲、符号、补全、悬停）仍使用原来的窗口内弹层设计。

所有布尔设置都使用 Ely 的标准 `Switch`；侧栏开关只保留在顶栏，不重复放进设置。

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
  "editor_font_px": 13.0,
  "ui_font_px": 13.0,
  "ui_font": null,
  "mono_font": null,
  "background_image": null,
  "background_opacity": 0.88,
  "theme": "ely-dark",
  "custom_themes": [],
  "lsp_enabled": true,
  "lsp_command": "rust-analyzer",
  "cursor_trail": true,
  "cursor_glide": true,
  "smooth_scroll": true,
  "last_folder": "C:\\Projects\\SomeProject",
  "recent_files": ["C:\\Projects\\SomeProject\\src\\main.rs"]
}
```

删除该文件即可回到默认设置（Ely Dark 主题、无自定义主题、13 px 界面/代码字号、玻璃开、侧栏开、LSP 开、光标滑动/拖尾开、平滑滚动开）。

## 源码结构

```
src/
  main.rs      应用入口：日志、参数、设置、窗口选项、GPUI 启动
  app.rs       窗口状态与视图：文件树、标签页、编辑器、状态栏、浮层、命令
  files.rs     纯 std 的文件层：目录读取、文件索引、UTF-8 / 二进制 / 大文件检查、路径解析
  settings.rs  设置模型、主题槽位、字体档位与跨平台配置路径
  theme_presets.rs  ELYTerminal / iTerm2 主题解析、22 色自定义主题与 Palette 映射
  search.rs    工作区文件内容搜索
  symbols.rs   启发式符号提取与工作区符号索引
  lsp.rs       最小 LSP 客户端：stdio JSON-RPC、文档同步与 UTF-16 位置换算
assets/themes/ ELYTerminal 的主题色文件（MIT，见 LICENSE）
```

设计上的几个取舍：

- **组件优先**：标题栏使用 `drag_region` + `WindowControls` + `IconButton` 拼装，以保留玻璃背景；侧栏宽度动画与 ELYTerminal / Ely `Sidebar` 同一套 `motion` 参数；命令面板、快速打开、编辑器标签、状态栏、按钮、图标都来自 Ely。
- **编辑核心复用**：没有自造文本缓冲区，直接使用 `ely_gpui_component::editor::CodeEditor`；语法着色按文件扩展名选择 Ely 的 `Syntax`，JSON 走专用高亮。
- **本地优先的双窗口**：主编辑器一个窗口，设置一个独立窗口；文件读写直接走 `std::fs`，没有后台服务、账户或遥测。
- **失败可见**：文件读不了、保存失败、路径不存在都会在状态栏给出提示；设置文件损坏时保留原文件并使用默认设置。

## 已知限制

- 目前只支持 **UTF-8** 文本；二进制、超过 8 MB 的文件会被拒绝打开。
- LSP 目前只接 Rust 的 `rust-analyzer`；本机尚未安装该组件。安装后可在设置里开关，或在命令面板执行“重启语言服务器”。其他语言仍使用本地补全和启发式符号索引。
- 没有调试器、Git 面板、插件系统和多语言 LSP 管理。
- 文件内替换按字面文本写入，不展开正则捕获组；工作区搜索默认不区分大小写，结果最多 500 条 / 4000 个文件。
- 符号大纲、工作区符号和启发式转到定义是行级正则提取，不理解作用域、重载或类型；F12 在 LSP 不可用时会退回它。
- 主题明暗由生效的主题决定：选择浅色主题会切到浅色，选择深色主题会切到深色；没有单独的深色主题，恢复 Ely 时按当前系统选择单套 Ely Light/Ely Dark。
- 设置窗口与主窗口共用同一个应用实体，但使用独立的窗口根、焦点和关闭按钮；设置窗口关闭时只移除设置窗口。其他弹层仍是主窗口内的 Ely `Backdrop` 浮层。
- 字号使用 px 档位：界面字号 12–16 px，代码字号 10–24 px。代码字号按绝对 px 计算，调整界面字号时会同步换算编辑器缩放，保持代码字号不变。
- 光标滑动与拖尾是叠加在 Ely `CodeEditor` 上的一层自绘动画：滑动期间（90ms）暂时隐藏原生光标并绘制 smoothstep 移动的光标，结束后恢复原生光标；位置按等宽字符估算，含 Tab 或宽字符的行可能有少量偏差。跨 8 行以上或 480 像素以上的跳转直接跳转，不做滑动/拖尾。
- 滚轮由应用自己截获并缓动滚动，支持鼠标滚轮和触控板像素滚动；`Shift+滚轮` 仍交给编辑器做水平滚动。小地图已关闭，避免滚动时对整篇文件逐行着色。
- 背景图片会透过标题栏、侧栏、标签栏、编辑区和状态栏的半透明表面显示；编辑区透明度跟随“背景不透明度”滑杆，亮度较高的图片下文字对比度会下降，可调低图片不透明度或关闭玻璃。
- 预设主题会把终端配色的 background/foreground/16 色映射到界面与语法色；自定义主题与 ELYTerminal 一样使用 5 个语义色 + 16 个 ANSI 色，并额外提供“选中文字”色，用于选中项、主按钮、开关等强调色元素的可读性。
- 换行符统一按 LF 展示，保存时不主动转换；不会监听磁盘上的外部修改。
- 未命名文档“另存为”一个新的扩展名后，状态栏语言会更新，但语法着色要等重新打开文件才按新语言生效。
- 重启只恢复上次打开的文件夹，不恢复打开的标签页和光标位置。
- 切换文件夹时已经打开的标签页会保留（包括来自旧文件夹的文件）。
- 打开文件夹使用应用内路径输入框，没有调用系统原生文件选择器。
- 关闭窗口不会逐页询问未保存内容；关闭**标签页**时会询问。
- 毛玻璃效果取决于平台：Windows 使用 GPUI 的 `Blurred`（Win10 为 Acrylic，拖动时可能略有延迟；Win11 正常），Linux 需要合成器支持，macOS 的系统模糊由 GPUI 提供。
- Ely 组件库是活跃开发中的早期项目；本仓库固定了 git rev，升级时需要一起处理 API 变化。

## 中文与提交规范

- 代码注释、日志、调试信息、用户可见文案和 git 提交信息使用简体中文；Rust 标识符、crate 名、协议名和专有名词保留原文。
- 默认界面语言为简体中文，Ely 内置组件通过 `zh-CN` 内置文案显示。
- 提交格式、范围、正文结构和提交前检查见 [CONTRIBUTING.md](CONTRIBUTING.md)；仓库根目录的 `.gitmessage` 是提交模板。

## 主题来源与许可

预设主题文件来自 ELYTerminal 使用的 [iTerm2-Color-Schemes](https://github.com/mbadolato/iTerm2-Color-Schemes) 配色集合，按 MIT 许可随仓库放在 `assets/themes/`；许可证全文在 `assets/themes/LICENSE`。ElyCode 只读取这些 `key = value` 颜色文件，并把颜色映射到 Ely `Palette`、语法色和界面 token。

## 许可

MIT。Ely GPUI Component、GPUI 及其图标、字体沿用各自的上游许可证；主题配色沿用 iTerm2-Color-Schemes 与各主题作者的许可。
