# PolarisCode 应用图标

![PolarisCode 应用图标](../assets/app-icon-512.png)

PolarisCode 的图标是一座折角纸上的深色编辑器窗口。纸面是淡灰色，折角更浅；编辑器窗口使用石墨黑面板，`</>` 以白色和浅色为主，形成“浅色纸张包住深色编辑器”的对比。整体保持扁平、无渐变和统一的软阴影。

## 设计规则

| 项目 | 规则 |
| --- | --- |
| 画布 | `viewBox="0 0 256 256"` 的 SVG，PNG 输出到 512×512，透明底 |
| 内部网格 | 主体放在 `transform="scale(1.333333)"` 的 192×192 网格里 |
| 文档主体 | 128×160，`rx=8`，右上 48×48 的 45° 折角 |
| 编辑器面板 | 104×78，直角；深色面板 + 深灰标题条 + 三个窗口点 |
| 线条 | 只用圆头圆角描边；常规尺寸 8.5，小尺寸 12 |
| 阴影 | 纯黑低透明度偏移软阴影；16 / 24 px 使用无阴影源文件 |
| 内部留白 | 面板距纸边约 12；`</>` 在面板内水平、垂直居中 |

## 最终配色

- 纸身：`#C8CED7` 冷银灰。
- 折角：`#E9EDF2`，比纸身更浅。
- 编辑器面板：`#1E242D` 石墨黑。
- 面板标题条：`#303845`。
- 窗口点：`#FF7B8A`、`#F6C65B`、`#6ED49A`。
- `</>` 括号：`#F7FAFF`；斜杠：`#AFC6EA` 冰蓝。
- 纸身和面板使用 `0.16` / `0.18` 的黑色软阴影；折角单独一层 `0.16` 软阴影。

## 小尺寸

16 / 24 px 使用单独的无阴影源文件，面板和描边放大到 12，避免缩小后括号和斜杠消失。32 px 以上使用带阴影的完整版本。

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
