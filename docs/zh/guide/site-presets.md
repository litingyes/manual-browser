---
description: 声明式站点预设（preset.toml + guide.md）、发现优先级、跨会话写入预算、跨域 OOPIF 人工交接门控及隐私安全的探索草稿工作流。
---

# 站点预设

站点预设将声明式运行时守卫（`preset.toml`）与简洁的站点操作说明（`guide.md`）组合在一起：把导航限制在预期域名内，施加礼貌的写入预算与动作冷却，并在遇到登录、双因素验证、结账或人工验证时通过 `handoff_required` 干净地暂停交回用户处理。

> **合规与边界：** 站点预设用于礼貌且经过授权的本地辅助操作——绝不用于越过登录、双因素验证、付款或人机验证关卡。请勿在 `preset.toml` 或 `guide.md` 中存放凭据、Cookie、令牌或个人数据，`manual-browser` 也不内置或背书第三方站点预设。

---

## 目录结构

每个站点预设存放在独立的目录中，目录名必须匹配 `^[a-z0-9][a-z0-9_-]{0,63}$`：

```text
<preset-name>/
├── preset.toml   # 经校验的 Schema、域名白名单、预算与 [[action_rules]]
└── guide.md      # 面向 Agent 的站点操作说明，通过 `manual-browser preset guide <name>` 读取
```

缺少 `guide.md` 不会导致 Schema 校验失败，但 `preset validate` 会给出警告提示。

---

## 发现规则、优先级与绑定

`manual-browser` 会从两个根目录发现站点预设：

1. **项目级目录：** `<repo>/.manual-browser/presets/<name>/`（从当前工作目录向上查找，自动排除 `$MANUAL_BROWSER_HOME/presets`）
2. **用户级目录：** `$MANUAL_BROWSER_HOME/presets/<name>/`（默认为 `~/.manual-browser/presets/<name>/`）

### 优先级规则

- **项目级覆盖用户级：** 当同名预设同时存在于两处时，始终以项目级为准——即使项目级 `preset.toml` 已损坏，也绝不会静默回退到用户级副本。
- **自动匹配与显式 `--preset`：**
  - 传入 `--preset <name>`（或环境变量 `MANUAL_BROWSER_PRESET=<name>`）会在连接或启动 Chrome 之前显式绑定该预设。
  - 会话未绑定预设时，导航到 `http`/`https` URL 会按目标主机名自动匹配 `domains`。无关的损坏预设会被跳过并产生非致命的 `preset_invalid_skipped` 警告；若多个预设同时匹配同一主机名，则返回 `preset_ambiguous`（退出码 `2`）。
  - 对同一自动绑定预设再次传入 `--preset <name>` 会将其升级为 `explicit` 绑定；对运行中会话请求*另一个*预设名会返回 `session_config_mismatch`（退出码 `2`）。
- **说明提示：** 包含 `guide.md` 的预设首次附着到会话时，响应元数据会携带 `preset_guide_hint: true`（人工输出模式会在 stderr 提示运行 `manual-browser preset guide <name>`）。
- **节奏优先级：** `--pace` > `--explore`（`careful`）> `preset.default_pace` > `natural`。

### 失效封闭热重载

每次向已绑定预设的会话发送命令前，守护进程都会检查 `preset.toml` 的 `(mtime, len)`。合法修改会热重载并保留当前会话与滚动窗口计数；若修改引入语法或 Schema 错误，守护进程会失效封闭并返回 `preset_invalid`（退出码 `2`），直至文件修复。

---

## `preset.toml` Schema 参考

配置启用了 `deny_unknown_fields`，任何未知字段都会导致校验失败。以下为一个以 `app.example.com` 为例的完整中性示例：

```toml
schema_version = 1
name = "example-app"
description = "app.example.com 的声明式操作守卫"
domains = ["app.example.com"]
default_pace = "natural"

[access]
allow_domains = ["app.example.com", "auth.example.com"]
deny_urls = ["*/settings/delete-account*"]
handoff_urls = [
  "auth.example.com/*",
  "*/signin*",
  "*.example-verify.test/*",
]
handoff_text_patterns = [
  "Sign in to continue",
  "Two-factor authentication",
  "Verify you are human",
]
handoff_text_regex = ["(?i)security\\s+check"]

[budget]
min_write_interval_ms = 1000
on_min_interval = "sleep"
max_writes_per_minute = 20
max_writes_per_hour = 300
max_writes_per_session = 100
persist_windows = true

[[action_rules]]
id = "confirm-delete"
description = "在破坏性删除操作前暂停交由人工确认"
commands = ["click", "dblclick"]
match_role = ["button"]
match_name_regex = "(?i)(delete|remove)"
match_url_glob = "app.example.com/*"
mode = "handoff"
message = "请在 Chrome 中手动确认删除操作。"

[[action_rules]]
id = "heavy-export"
description = "限制高开销报表导出的触发频率"
commands = ["click"]
match_role = ["button"]
match_name_regex = "(?i)export report"
mode = "cooldown"
min_interval_secs = 120
max_per_hour = 10
max_per_session = 5
message = "请等待冷却时间结束后再触发下一次报表导出。"
```

### 顶层字段

| 字段 | 必填 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `schema_version` | 是 | — | 必须为 `1` |
| `name` | 是 | — | 必须与父目录名一致且匹配 `^[a-z0-9][a-z0-9_-]{0,63}$` |
| `description` | 否 | `""` | 简短描述 |
| `domains` | 是 | — | 非空主机名匹配列表（支持前置 `*.` 子域通配符，`*.example.com` 不匹配裸域 `example.com`） |
| `default_pace` | 否 | `None` | 未显式指定 `--pace` 且未开启 `--explore` 时的默认节奏（`"brisk"` / `"natural"` / `"careful"`） |

### `[access]`

| 字段 | 默认值 | 说明 |
| --- | --- | --- |
| `allow_domains` | 由 `domains` + `handoff_urls` 中显式主机名推导 | 预设生效期间允许访问的主机名集合；若显式配置，必须覆盖 `domains` 中的每一项。 |
| `deny_urls` | `[]` | 拒绝访问的 URL 通配模式（省略 `http://`/`https://`），命中返回 `preset_blocked`（退出码 `1`）。 |
| `handoff_urls` | `[]` | 导航后立即触发 `handoff_required` 暂停的 URL 通配模式。 |
| `handoff_text_patterns` | `[]` | 在主帧与 OOPIF 无障碍树中按大小写不敏感子串扫描的人工交接文本特征。 |
| `handoff_text_regex` | `[]` | 大小写不敏感且受 1 MiB 编译上限约束的正则交接特征。 |

预设生效时仅允许 `http://`、`https://` 与 `about:blank` 导航协议。URL 通配匹配前会将 HTTP(S) URL 规范化为 `<lowercase-host>[:non-default-port]<path>[?<query>]` 并剥离 `#fragment`。

### `[budget]`

| 字段 | 默认值 | 说明 |
| --- | --- | --- |
| `min_write_interval_ms` | `None` | 连续两次写操作之间的最小间隔（毫秒）。 |
| `on_min_interval` | `"sleep"` | `"sleep"` 最多等待 `min(5000 ms, timeout / 2)`；`"reject"`（或剩余时间超过上限）返回 `preset_rate_limited`。 |
| `max_writes_per_minute` | `None` | 滚动 60 秒写入上限。 |
| `max_writes_per_hour` | `None` | 滚动 60 分钟写入上限。 |
| `max_writes_per_session` | `None` | 当前守护进程会话的内存级写入上限。 |
| `persist_windows` | `true` | 对非隔离模式跨会话持久化滚动写入与冷却窗口。 |

### `[[action_rules]]`

| 字段 | 要求 | 说明 |
| --- | --- | --- |
| `id` | 必填 | 唯一规则 ID（`^[a-z0-9][a-z0-9_-]{0,63}$`） |
| `description` | 否 | 规则说明 |
| `commands` | 否 | 支持 `click`、`dblclick`、`hover`、`fill`、`type`、`press` 的子集（默认 `["click", "dblclick"]`） |
| `match_role` | 至少一项匹配器 | 大小写不敏感的无障碍角色（如 `["button"]`） |
| `match_name_regex` | 至少一项匹配器 | 匹配目标 AX 名称的正则（默认区分大小写，可使用 `(?i)`） |
| `match_key` | 含 `press` 时必填 | `press` 命令匹配的按键或组合键 |
| `match_url_glob` | 至少一项匹配器 | 规范化 URL 通配符（省略协议头） |
| `mode` | 必填 | `"cooldown"`、`"handoff"` 或 `"deny"` |
| `min_interval_secs` | 仅 `cooldown` | 命中规则后的最小间隔秒数 |
| `max_per_hour` | 仅 `cooldown` | 滚动每小时上限 |
| `max_per_session` | 仅 `cooldown` | 当前会话内存上限 |
| `message` | 否 | 冷却、交接或拒绝时返回的自定义错误提示 |

`mode = "cooldown"` 必须至少设置 `min_interval_secs`、`max_per_hour` 或 `max_per_session` 之一大于 `0`；`mode = "handoff"` 与 `mode = "deny"` 禁止配置上述限流字段。

---

## 跨会话滚动预算（`persist_windows`）

当 `persist_windows = true`（默认值）且会话**不是** `--isolated` 时，滚动写入与冷却时间戳持久化在：

```text
$MANUAL_BROWSER_HOME/state/presets/<name>--<scope-hash>.json
```

- **作用域隔离：** `<scope-hash>` 是 16 位十六进制 FNV-1a 摘要，用于隔离默认复用 Chrome、各个规范化后的 `--profile` 目录以及各个 `--cdp` 端点，不同配置互不共享预算历史。
- **跨进程一致性：** 读写通过 `<ledger>.lock` 建议锁串行化（Unix 上父目录 `0700`，原子写入 `0600` JSON 文件），并自动裁剪超过 24 小时的历史时间戳。
- **纯内存模式：** `--isolated` 会话或 `persist_windows = false` 的预设仅在内存中维护计数，零磁盘写入。
- **会话级上限：** `max_writes_per_session` 与 `action_rules[*].max_per_session` 始终只统计当前守护进程会话。

---

## 跨域 OOPIF 人工交接与 `preset resume`

每次导航完成后以及每次写操作之前，`manual-browser` 都会检查：

1. **主帧 URL：** 严格执行 `allow_domains`、`deny_urls` 与 `handoff_urls` 检查。
2. **子帧与跨域 OOPIF URL：** 检查 `deny_urls` 与 `handoff_urls`（不因第三方嵌入域不在 `allow_domains` 中而误拦）。
3. **跨帧无障碍文本：** 从主帧及已附加的 OOPIF 会话中提取文本，匹配 `handoff_text_patterns` 与 `handoff_text_regex`。

一旦触发人工交接，`handoff_pending` 会锁定到当前会话并持久化至 `daemon.meta.json`：

- 所有写操作、导航、等待以及标签页切换/变更都会在修改任何会话状态之前立即返回 `handoff_required`（退出码 `1`，响应元数据 `meta.handoff_required: true`）。
- 仅保留**只读检查**（`snapshot`、`get`、`screenshot`、`status`、`tab list`、`preset status`、`preset explore status`）、**清理**（`close`）与 **`manual-browser preset resume`** 可执行。
- 待用户在 Chrome 中直接完成登录/验证后，运行 `manual-browser preset resume`。守护进程会重新扫描**所有存活的自有标签页**（主帧严格检查，子帧 URL 与 AX 文本非严格检查），全部清空后才解除暂停状态。

---

## 编写工作流：`--explore` → `preset draft` → `preset validate`

在已授权站点上使用隐私安全的探索记录器生成预设草稿：

```bash
# 1. 可选：为 Agent 加载内置编写技能
manual-browser skills get preset-author

# 2. 开启探索记录（未显式传入 --pace 时默认使用 careful 节奏）
manual-browser --explore open https://app.example.com
manual-browser snapshot -i
manual-browser click @e1
manual-browser preset explore status

# 或在已运行会话上动态开关记录
manual-browser preset explore start --fresh
manual-browser preset explore stop

# 3. 查看脱敏汇总
manual-browser preset explore summary

# 4. 合成预设草稿到项目级 (.manual-browser/presets/) 或用户级目录
manual-browser preset draft example-app --project

# 5. 完善 preset.toml 与 guide.md，再校验并检查
manual-browser preset validate example-app
manual-browser preset show example-app
manual-browser preset list
```

如果希望从空白模板起步，可执行：

```bash
manual-browser preset init example-app --domain app.example.com --project
```

### 探索日志隐私保障

探索日志保存在 `$MANUAL_BROWSER_HOME/explore/<session>.jsonl`（Unix 上目录 `0700`、文件 `0600`）：

- 自动剥离 `?query` 查询参数与 `#fragment` 片段。
- 将 UUID、纯数字路径段以及 `>= 16` 位十六进制/令牌路径段替换为 `*`。
- 将页面标题、AX 标签与信号文本截断至 `120` 字符并清理控制字符。
- 绝不记录表单输入内容（`fill`/`type`）、`get value` 返回值、Cookie 或鉴权请求头。

---

## 相关文档

- [CLI 命令与错误码](/zh/reference/cli#站点预设与探索日志) —— 完整命令语法、环境变量与预设错误码。
- [AI Agent 工作流](/zh/guide/ai-agents) —— 使用 `skills get preset-author` 并在闭环中处理 `handoff_required`。
- [系统架构与洁净 CDP](/zh/reference/architecture#站点预设与人工交接边界-src-preset) —— `src/preset/` 模块划分与运行时守卫顺序。
