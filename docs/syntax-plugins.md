# 语法插件格式

PolarisCode 的语法高亮由 JSON 插件声明。官方插件内置在程序中，作者统一为
**未央 Pro.**；用户插件保存在 PolarisCode 设置文件里，并可以在“语法插件”窗口的
“用户插件”页导入和删除。

插件只描述语言的词法信息，颜色来自当前主题的 `syntax` 调色板。因此同一个
插件在深色、浅色或自定义主题下都会自动使用对应的颜色。

## 导入步骤

1. 打开左侧活动栏的“语法插件”（拼图图标）。
2. 切到“用户插件”，点击“导入插件…”。
3. 在系统文件选择器中选择插件 JSON 文件。
4. 导入成功后，具有对应扩展名/文件名的文件会立即使用新插件；已打开的文件也会刷新高亮。

用户插件 id 不能与官方插件或另一个用户插件重复。

## JSON 字段

```json
{
  "id": "mini-lang",
  "name": "Mini Lang",
  "author": "某位用户",
  "version": "1.0.0",
  "description": "一个用于示例的极小语言。",
  "extensions": ["mini", ".mini2"],
  "filenames": ["MiniFile"],
  "line_comment": "//",
  "comment_start": "anywhere",
  "keywords": ["let", "if", "else", "fn"],
  "constants": ["true", "false", "nil"],
  "highlighter": "generic"
}
```

| 字段 | 必填 | 说明 |
| --- | --- | --- |
| `id` | 是 | 唯一标识，只能包含小写字母、数字、`-`、`_`、`.`。 |
| `name` | 是 | 状态栏和插件列表显示的语言名。 |
| `author` | 是 | 作者信息。 |
| `version` | 否 | 版本号，缺省 `1.0.0`。 |
| `description` | 否 | 插件说明。 |
| `extensions` | 是* | 扩展名数组，可带或不带前导点；内部会统一为小写。 |
| `filenames` | 是* | 完整文件名数组，例如 `Makefile`、`CMakeLists.txt`。 |
| `line_comment` | 否 | 行注释标记；为空表示没有行注释。 |
| `comment_start` | 否 | `anywhere`、`spaced`、`bash`，缺省 `anywhere`。 |
| `keywords` | 否 | 关键字数组，区分大小写。 |
| `constants` | 否 | 常量/布尔字面量数组。 |
| `highlighter` | 否 | `generic`、`json`、`none`，缺省 `generic`。 |

\* `extensions` 和 `filenames` 至少要有一个。

## 高亮器

### `generic`

使用 Ely 的通用代码高亮规则：

- 关键字 → `keyword`
- 常量 → `constant`
- 字符串 → `string`
- 数字 → `number`
- 后接 `(` 的标识符 → `function`
- 大写开头的标识符 → `type_name`
- 其他标识符 → `variable`
- 注释 → `comment`
- 括号、逗号等标点 → `punctuation`
- 其他符号 → `operator`

当前高亮器**不支持块注释、正则规则和嵌套语法**；它按行解析。这足以覆盖
大多数脚本/配置/小型语言。更复杂的语言可以先用 `generic` 加上关键字表。

### `json`

JSON 专用高亮：键、字符串、数字、`true`/`false`/`null` 和标点。

### `none`

不着色，适合 Markdown、纯文本等。

## 注释位置

- `anywhere`：在字符串之外的任意位置出现行注释标记都开始注释。
- `spaced`：只有行首或空白之后的标记才生效，YAML 使用。
- `bash`：按 Bash 词法判断，Shell 使用。

## 文件名优先级

查找时先比较完整文件名，再比较扩展名。用户插件优先于官方插件，因此可以
用一个用户插件覆盖某个扩展名的行为。插件窗口中的“官方插件”页可以查看所有
内置语言及其扩展名。
