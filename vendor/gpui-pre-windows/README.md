# gpui-pre-windows（本地补丁）

来源：crates.io `gpui-pre-windows` 0.3.12，对应 Zed `gpui_windows` 快照。
原始 crate 的许可证见 `LICENSE-APACHE`。

本目录只改了 Windows 窗口拖动路径：

- `src/window.rs`：`WindowsWindowState` 增加标题栏拖动状态；把窗口背景外观的
  AccentPolicy 应用逻辑提取为 `apply_background_appearance`，供事件层复用。
- `src/events.rs`：
  - 标题栏原生拖动期间不再为每个 `WM_MOVE` 调用 GPUI 的 `moved` 回调，
    避免每次移动都重建整棵视图树、阻塞系统模态拖动循环。
  - 拖动期间不启动 100Hz 的重绘定时器；退出拖动时补发一次位置通知和重绘。
  - 模态移动/缩放循环期间暂时把 Acrylic 换成普通透明层，退出后恢复，
    避免 Windows 10 在窗口移动时反复重算 Acrylic 背景造成合成延迟。

升级 `gpui-pre` / `gpui-pre-windows` 前，先确认上游是否已经修复这些问题；
如果已修复，应删掉本目录和 `Cargo.toml` 里的 `[patch.crates-io]`。
