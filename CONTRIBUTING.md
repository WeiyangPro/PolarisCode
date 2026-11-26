# ElyCode 贡献指南

## 提交规范

 ElyCode 的提交信息以 ELY-OPEN-SOURCE 现有项目为参考：

- **ELYTerminal** 用 `T<任务号>: <摘要>` 记录一个可验收的任务。
- **Ely-GPUI-Components** 用 `<模块>: <摘要>` 记录一个模块内的改动。

ElyCode 统一采用下面的格式。**提交摘要、正文、代码注释、日志、调试信息和用户可见文案都使用中文**；Rust 标识符、crate 名、协议名、命令和专有名词保持原文。

### 格式

```text
<范围>: <中文摘要>

为什么：
- 这次改动要解决的问题，或产品/交互上的原因。

做了什么：
- 关键实现点，必要时写清边界和取舍。

验证：
- cargo build
- cargo test
- 手动验证的步骤（如涉及 UI）

关联：
- #<issue> / T<任务号>（没有可省略）
```

需要追踪任务时，首行可写成：

```text
T123: <中文摘要>
```

合并 Pull Request 时：

```text
合并 PR #123: <中文摘要>
```

### 范围

范围用 2–6 个汉字，取改动影响最大的模块：

```text
规范、构建、编辑器、标签页、文件树、搜索、符号、LSP、主题、设置、性能、文档
```

### 摘要

- 中文，动词开头或直接陈述结果，不加句号。
- 建议不超过 50 个字符；首行只写一件事。
- 专有名词可保留英文：`LSP`、`GPUI`、`rust-analyzer`、`Windows SDK`。
- 同类连续小修可以合并提交，但不要在一个提交里混入无关功能。

### 示例

```text
标签页: 支持拖拽重排、固定与预览

为什么：
- ELY 的 EditorTabs 已经提供 on_reorder/on_pin/preview，但 ElyCode 还没有接线；
- 单次点击打开文件时，不应无限堆积临时标签。

做了什么：
- 文档增加 pinned/preview 状态；
- 预览标签被下一次预览替换，编辑或双击后转正；
- 固定标签不响应关闭按钮，命令面板可取消固定。

验证：
- cargo build
- cargo test
- 手动拖拽、固定、关闭、双击转正

关联：
- T012
```

### 提交前检查

```powershell
cargo build
cargo test
cargo fmt
```

- 构建或测试失败时不要提交。
- 不提交 `target/`、个人配置、密钥、`.env`、日志文件。
- 每次提交尽量只解决一个问题；需要拆开时先提交可构建的最小状态。

### 提交模板

仓库根目录的 `.gitmessage` 是提交模板。启用：

```powershell
git config commit.template .gitmessage
```

之后 `git commit` 会自动带入模板；也可以直接 `git commit -m "范围: 中文摘要"`。

## 代码约定

- **注释使用中文**，解释“为什么”而不是重复代码字面；公开 API 的文档注释也使用中文。
- **日志使用中文**，保留 `app:`、`editor:` 这类模块前缀；错误日志要能定位到文件或操作。
- **用户可见文案默认中文**；英文作为可选语言保留，不能在代码里只写英文。
- 新增 UI 组件优先使用 **Ely-GPUI-Components** 与现有 `.md` 中的设计 token，不直接写死颜色和尺寸。
- 使用 `cargo fmt` 保持格式；`cargo clippy --all-targets` 作为参考，不强制 `-D warnings`，因为上游组件库仍会有自己的提示。
- 新增纯逻辑必须有单元测试；涉及 GPUI 的交互至少做一次手动冒烟验证，并在提交正文写明步骤。

## 分支与同步

- `main` 保持可构建、可测试。
- 功能分支使用 ASCII 名称，便于各平台工具链处理，例如 `feat/tabs`、`feat/find-replace`、`feat/lsp`。
- 合并前先 rebase 或 merge `main`，保证提交历史线性可读。
