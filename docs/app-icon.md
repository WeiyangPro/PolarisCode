# ElyCode 应用图标

![ElyCode 应用图标](../assets/app-icon-512.png)

ElyCode 的图标沿用 ElyOffice 产品图标的扁平文档语言：右上折角纸、纯色块、白色内部图形、单个琥珀点缀，以及统一的软阴影。靛蓝纸面上放一块白色直角编辑器窗口，窗口里是居中的 `</>`，让它在 Ely Doc / Table / PDF 旁边仍然能被认成“代码”。

## ElyOffice 图标的共同规则

参照了 ElyOffice 的 Doc、Table、Show、Tree、Agent、PDF 和 Mail 图标（256 SVG / 512 PNG）。它们不是一套严格的网格系统，但共享这些特征：

| 项目 | 规则 |
| --- | --- |
| 画布 | `viewBox="0 0 256 256"` 的 SVG，PNG 输出 512×512，透明底 |
| 内部网格 | 主体放在 `transform="scale(1.333333)"` 的 192×192 网格里 |
| 文档类主体 | 128×160，`rx=8`，右上 48×48 的 45° 折角 |
| 视窗类主体 | 160×112 或 160×140，`rx=10–12` |
| 折角颜色 | 主色混白约 45%，例如 `#3D7FE5 → #94B9F1` |
| 上色 | 主色 + 同色浅阶 + 白色内部图形 + 一个琥珀/粉色点缀；纯扁平，无渐变 |
| 阴影 | 纯黑 20%：主体 `translate(0 4)` + 高斯 `2.88`；零件 `translate(0 2)` + `1.28`；折角 `translate(0 2)` + `0.96` |
| 线条 | 只用圆头圆角描边，常用宽度 12 / 16 / 18 / 20 |
| 内部留白 | 文档内部图形从 `y=84` 附近开始，避开折角；内容距纸边约 20–24 |

ElyCode 的图标和官方文档类图标共用折角纸轮廓，但内部换成一块独立的白色编辑器窗口，避开两个已有占位：

- Ely Agent / ELYTerminal 使用深灰或深紫窗口、单个 `>` 折线、水平光标块和粉色星芒；ElyCode 使用白色直角面板和带斜杠的 `</>`。
- Ely Doc / Table / PDF 使用蓝色、绿色、红色的折角纸和白色内板；ElyCode 用靛蓝纸身、方形白色窗口和琥珀斜杠，靠窗口结构和斜杠颜色区分。

## 最终设计

- 纸身：`#4C58D8`，折角 45% 白 `#A6AEF7`。
- 白色编辑器面板：`x=44, y=78, w=104, h=78`，**直角**，不带圆角；标题条 `#E6E8FA`，高 16。
- 窗口点：`#FF6B8B`、`#FFC857`、`#5FD38D`，直径 5。
- `</>`：左右括号 `#4C58D8`，斜杠 `#FFC857`，全部圆头，`stroke-width=8.5`；图形在面板内水平、垂直居中，没有下划线。
- 纸身、折角、面板和内部描边都使用与官方一致的偏移软阴影。
- 16 / 24 px 使用单独的无阴影源文件：放大面板和描边到 12，避免缩小后括号消失；32 px 以上保留完整阴影。

小尺寸效果：

| 16 px | 24 px | 32 px | 48 px |
| --- | --- | --- | --- |
| ![16](../assets/app-icon-16.png) | ![24](../assets/app-icon-24.png) | ![32](../assets/app-icon-32.png) | ![48](../assets/app-icon-48.png) |

## 文件

| 文件 | 用途 |
| --- | --- |
| `assets/app-icon.svg` | 主 SVG 源文件，带阴影，适合 32 px 以上和矢量场景 |
| `assets/app-icon-small.svg` | 16 / 24 px 的无阴影源文件 |
| `assets/app-icon-16.png` … `app-icon-512.png` | 常用 PNG 尺寸 |
| `assets/app-icon.ico` | Windows 多尺寸图标：256 / 128 / 64 / 48 / 32 / 24 / 16 |
| `assets/app-icon.rc` | Windows 资源脚本，图标 ID 固定为 1 |
| `build.rs` | 调用 `embed-resource`，把 ICO 写进 Windows 可执行文件 |

Windows 上 GPUI 通过 `LoadImageW(module, PCWSTR(1), IMAGE_ICON, ...)` 读取资源 ID 1，所以 `.rc` 中的编号不能改。构建时使用 Visual Studio / Windows SDK 自带的 `rc.exe`；找不到资源编译器时构建不会失败，但可执行文件不会带自定义图标。

## 修改图标

1. 优先改 `assets/app-icon.svg` 和 `assets/app-icon-small.svg`。
2. 按 16 / 24 / 32 / 48 / 64 / 128 / 256 / 512 重新导出 PNG；16 / 24 使用无阴影版本。
3. 重新生成 `assets/app-icon.ico`，确保包含 16–256 的多个尺寸。
4. `cargo check` 会重新编译资源；`cargo test` 不应受影响。

图标完全原创，只借用 ElyOffice 的视觉规则，没有复用官方产品的轮廓内容或内部图形。
