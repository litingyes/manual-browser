---
description: manual-browser（mb）完整 CLI 参数、子命令、环境变量、JSON 输出契约、错误码与退出码参考。
---

# CLI 命令与错误码

`manual-browser` 与短别名 `mb` 提供完全一致的命令行接口。

## 全局参数

| 参数 | 环境变量 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `--session <name>` | `MANUAL_BROWSER_SESSION` | `default` | 隔离守护进程状态、锁定标签页与虚拟光标的会话名（`[a-zA-Z0-9_-]{1,64}`） |
| `--pace <preset>` | `MANUAL_BROWSER_PACE` | `natural`（新建会话） | 粘性节奏预设：`brisk`、`natural` 或 `careful` |
| `--profile <name\|path>` | `MANUAL_BROWSER_PROFILE` | — | 启动持久化隔离 Chrome 配置目录 |
| `--isolated` | — | `false` | 启动临时隔离 Chrome 配置，`close` 时自动删除 |
| `--cdp <port\|url>` | — | — | 连接显式 CDP 端口、`http://` 地址或 `ws://`/`wss://` 地址 |
| `--chrome-path <path>` | `MANUAL_BROWSER_CHROME_PATH` | 自动探测 | 指定 Google Chrome 可执行文件路径 |
| `--connect-timeout <ms>` | — | `30000` | 连接或启动 Chrome 的超时时间（毫秒） |
| `--timeout <ms>` | — | `30000`（daemon）/ `15000`（registry，上限 `60000`） | 命令执行、`wait --text` 与 Registry HTTP 请求超时（未显式传参时，长文本 `fill`/`type` 与长 `wait <ms>` 会自动延长） |
| `--seed <u64>` | — | 系统熵 | 会话创建时绑定的确定性随机种子 |
| `--json` | — | `false` | 输出机器可读 JSON `{ ok, data, meta }` / `{ ok: false, error, meta }` |
| `--preset <name>` | `MANUAL_BROWSER_PRESET` | — | 显式绑定指定站点预设（覆盖按主机名自动匹配） |
| `--explore` | — | `false` | 记录脱敏探索日志（`$MANUAL_BROWSER_HOME/explore/<session>.jsonl`），并将默认节奏设为 `careful` |

---

## 命令列表

### 页面导航（含 L2 阅读停留）

- `open <url>`（别名 `goto <url>`）—— 导航到目标 URL 并执行基于页面正文的阅读停留。
- `back` —— 浏览器历史后退。
- `forward` —— 浏览器历史前进。
- `reload [--ignore-cache]` —— 刷新当前锁定标签页（`--ignore-cache` 可忽略浏览器缓存）。

### 页面观测（零人工延迟）

- `snapshot [-i|--interactive] [--delta] [--max-depth <n>]` —— 获取带稳定 `@eN` 引用的紧凑无障碍树快照。
  - `-i` / `--interactive`：仅输出交互元素及必要的结构化上下文/iframe 节点。
  - `--delta`：仅返回相对于上次快照的行级增量变化。
  - `--max-depth <n>`：限制最大遍历深度。
- `get <kind> [@ref] [attr]` —— 读取页面或元素属性：
  - `get url` —— 当前锁定标签页 URL。
  - `get title` —— 当前页面标题。
  - `get text <@ref>` —— 目标 `@ref` 的无障碍文本。
  - `get value <@ref>` —— 目标 `@ref` 的当前值。
  - `get attr <@ref> <attr>` —— 通过 `DOM.describeNode` 读取指定 DOM 属性。
  - `get box <@ref>` —— 转换到顶层视口坐标的包围盒（`x`, `y`, `width`, `height`）。
- `screenshot [path] [--full-page] [--annotate]` —— 采集无 DOM/CSS 注入的 PNG 截图。
  - `[path]`：可选保存路径，默认写入 `$MANUAL_BROWSER_HOME/screenshots/<session>-<timestamp>.png`。
  - `--full-page`：截取超出当前视口的整页内容。
  - `--annotate`：在内存中离屏绘制 `@eN` 边框与标签。

### 拟人交互（完整 L1 + L2 引擎）

- `click <@ref>` —— 必要时滚动入视口，校验可见性与遮挡后平滑移动并左键点击。
- `dblclick <@ref>` —— 校验可见性与遮挡后平滑移动并双击。
- `hover <@ref>` —— 校验可见性与遮挡后平滑移动并悬停。
- `fill <@ref> <text>` —— 点击 `@ref`、全选（macOS 为 `Meta+a`，其余平台为 `Control+a`）、清空后拟人输入 `text`（支持如 `-42` 的连字符开头文本）。
- `type <@ref> <text>` —— 点击 `@ref`、将光标移至末尾并按拟人节奏追加输入 `text`（支持如 `-42` 的连字符开头文本）。
- `press <key>` —— 按下单个按键或组合键（例如 `Enter`、`Tab`、`Escape`、`Control+a`、`Meta+Shift+k`）。
- `scroll <up|down|left|right> [px]` —— 发送脉冲式滚轮事件（`px` 默认 `500`，有效范围 `0–100,000`）。
- `wait <ms> | wait --text <substr>` —— 等待指定毫秒数，或轮询无障碍树直到出现 `<substr>`（受 `--timeout` 约束）。

### 标签页与会话生命周期（零延迟）

- `tab list` —— 列出当前会话拥有的活跃标签页。
- `tab new [url] [--focus]` —— 在共享的专用 `manual-browser` 窗口中新建会话自有标签页（默认后台静默打开，传入 `--focus` 才切至前台）并锁定为当前目标。
- `tab use <targetId|index> [--focus]` —— 切换到 `tab list` 中的指定自有 `targetId` 或序号（默认不抢焦点，传入 `--focus` 才切至前台）。
- `tab close [targetId]` —— 关闭指定自有标签页（默认关闭当前锁定标签页）。
- `status` —— 查看守护进程 PID、版本、连接模式、节奏预设、注意力状态、`target_id`、可选 `window_id`、`last_url`、`seed` 与光标坐标 `(x, y)`。若会话未运行，绝不冷启动守护进程。
- `close [--all] [--keep-tab]` —— 关闭当前会话（`--all` 关闭所有活跃会话）；`--keep-tab`（不可与 `--all` 合用）可在分离时保留外部 Chrome 中的自有标签页。若会话未运行，绝不冷启动守护进程。

### 站点预设与探索日志

- `preset list` —— 列出项目级（`.manual-browser/presets/`）与用户级（`$MANUAL_BROWSER_HOME/presets/`）发现的全部预设（含损坏项）。
- `preset show <name>` —— 查看预设编译详情、文件路径、校验状态；若匹配会话正在运行则合并实时用量。
- `preset guide <name>` —— 输出预设目录中的 `guide.md` 操作说明。
- `preset init <name> [--domain <host>] [--project | --user] [--with-meta] [--force]` —— 初始化空白预设模板（`preset.toml` + `guide.md`，可选 `meta.toml`）。
- `preset validate [name]` —— 校验单个或全部已发现预设（`preset.toml` Schema）；错误时以退出码 `2`（`preset_invalid`）失败。
- `preset verify [name] [--live] [--from-session <session>] [--strict]` —— 执行静态包规范/符号链接/`meta.toml`/章节/隐私安全 Lint 校验；`--live`（必传 `<name>`）审计当前活动页，`--from-session <session>`（必传 `<name>`）基于探索日志中的多状态采样/交互离线审计规则覆盖，`--strict` 启用社区 CI 规则。
- `preset resume` —— 在核验所有受管标签页均干净后解除 `handoff_required` 暂停（未运行会话时不冷启动守护进程）。
- `preset explore start [--fresh]` —— 在运行中会话开启探索日志记录（`--fresh` 会先清空原有日志）。
- `preset explore stop` —— 停止当前会话的探索日志记录。
- `preset explore status` —— 查询当前会话探索记录状态、日志路径、事件数与生效节奏。
- `preset explore capture [--note <text>]` —— 以纯只读 CDP 采集地标快照写入探索日志，不扰动 `@eN`（`handoff_required` 期间可用且不改写会话状态）。
- `preset explore summary [--from-session <session>]` —— 汇总脱敏探索日志（含有序时间线、路由地标与等待信号）。
- `preset draft <name> [--from-session <session>] [--project | --user] [--with-meta] [--force]` —— 从脱敏探索日志合成 5 章节预设草稿。
- `preset search [query] [--domain <host>] [--tag <tag>] [--status <healthy|suspect|broken>] [--registry <url>] [--limit <n>]` —— 搜索 GitHub 源社区 Registry。
- `preset install <spec> [--as <name>] [--project | --user] [--registry <url>] [--yes] [--dry-run] [--force]` —— 从社区 Registry（`<name>[@<rev>]`）或 `github:<owner>/<repo>[/<subdir>][@<ref>]` 安装预设（不支持 npm/crates）。
- `preset update [<name> | --all] [--project | --user] [--registry <url>] [--yes] [--force]` —— 检查并更新外部安装预设（检测到本地修改且无 `--force` 时拒绝覆盖）。
- `preset remove <name> [--project | --user] [--yes]` —— 删除预设目录（保留滚动预算账本）。
- `preset report <name> --status <working|broken> [--reason <...>] [--note <text>] [--registry <url>] [--token <tok>]` —— 提交脱敏健康报告（无 token 时返回网页报障地址）。

### 诊断与内置技能

- `doctor` —— 检查 `home_dir`、Chrome 可执行文件、默认 `DevToolsActivePort` 连通性（脱敏输出 `ws_path_present`）及活跃会话列表。
- `skills list` —— 列出内置 Agent 技能文档。
- `skills get <name>` —— 输出指定技能 Markdown 文档（`core` 或 `preset-author`）。

---

## JSON 输出契约

传入 `--json` 时，每条命令输出一个统一结构化信封：

- **成功：** `{ "ok": true, "data": <payload>, "meta": { session, target_id, pace, attention_state, elapsed_ms, preset?, preset_binding?, preset_guide_hint?, handoff_required?, exploring?, warnings? } }`
- **失败：** `{ "ok": false, "error": { code, message, hint?, details? }, "meta": { ... } }`

完整示例请参阅 [AI Agent 工作流](/zh/guide/ai-agents#json-返回格式)。

---

## 环境变量

| 变量名 | 默认值 | 用途 |
| --- | --- | --- |
| `MANUAL_BROWSER_HOME` | `~/.manual-browser` | 会话状态、隔离配置、临时目录、默认截图、用户级预设、滚动账本与探索日志根目录 |
| `MANUAL_BROWSER_SESSION` | `default` | 默认 `--session` 名称 |
| `MANUAL_BROWSER_PACE` | `natural` | 默认 `--pace` 预设 |
| `MANUAL_BROWSER_PRESET` | — | 默认 `--preset` 名称 |
| `MANUAL_BROWSER_PROFILE` | — | 默认 `--profile` 名称或路径 |
| `MANUAL_BROWSER_CHROME_PATH` | — | 显式指定 Google Chrome 可执行文件路径 |
| `MANUAL_BROWSER_IDLE_TIMEOUT_SECS` | `1800` | 守护进程空闲自动退出秒数（`0` 表示禁用超时退出） |
| `MANUAL_BROWSER_BIN` | — | npm 包装脚本优先调用的本地二进制路径覆盖 |
| `MANUAL_BROWSER_REGISTRY_URL` | `https://presets.manual-browser.dev` | 覆盖社区 Registry 基准地址（仅 loopback 允许 HTTP） |
| `MANUAL_BROWSER_REGISTRY_TOKEN` | — | `preset report` Bearer 鉴权令牌 |
| `GITHUB_TOKEN` | — | `github:` 直装可选令牌（仅发往 GitHub 域名，绝不落盘） |

---

## 错误码与退出码

| 错误码 | 退出码 | 说明 | 恢复建议 |
| --- | --- | --- | --- |
| `chrome_remote_debugging_disabled` | `1` | 默认 Chrome 目录缺少 `DevToolsActivePort`、格式无效或无法连接 | 开启 `chrome://inspect/#remote-debugging`，运行 `doctor`，或改用 `--isolated` / `--profile` |
| `chrome_not_found` | `1` | 未找到可用的 Google Chrome 可执行文件 | 安装 Google Chrome，或通过 `--chrome-path` / `MANUAL_BROWSER_CHROME_PATH` 指定 |
| `profile_in_use` | `1` | `--profile` 目录已被其他会话或 Chrome 进程锁定 | 关闭占用该配置的会话或 Chrome 进程，或更换 `--profile` / `--session` |
| `session_config_mismatch` | `2` | 运行中会话已绑定了不同的连接模式或 `--seed` | 省略连接标志以复用当前会话，更换 `--session`，或先运行 `close` |
| `connect_timeout` | `1` | 连接/启动 Chrome 超时，或隐藏窗口导致输入分发超时 | 确认授权弹窗，将 Chrome 窗口切至当前桌面空间，或调大 `--connect-timeout` |
| `tab_gone` | `1` | 当前锁定的 `targetId` 已被关闭或分离 | 执行 `tab new`、`tab use <ownedId>` 或 `close` |
| `tab_not_owned` | `1` | 目标标签页不属于当前会话的 `owned_targets` | 通过 `tab list` 查看自有标签页，仅操作自有 ID |
| `unknown_ref` | `1` | 当前快照中不存在该 `@ref` | 运行 `snapshot -i` 获取最新的 `@eN` 引用 |
| `stale_ref` | `1` | 元素或其祖先 iframe 已卸载、隐藏或裁剪面积为零 | 重新运行 `snapshot -i` 刷新引用 |
| `occluded` | `1` | `DOM.getNodeForLocation` 命中校验发现目标被其他元素遮挡 | 通过 `snapshot -i` 或 `screenshot --annotate` 查看并关闭遮挡层后重试 |
| `cdp_error` | `1` | CDP 传输或协议命令错误 | 查看 `error.message` / `details`，必要时 `close` 后重启会话 |
| `daemon_error` | `1` | 本地守护进程启动或 IPC 通信失败 | 运行 `doctor` 检查 `$MANUAL_BROWSER_HOME` 权限，或执行 `close` 重置 |
| `invalid_args` | `2` | 命令行参数、标志组合或会话名无效 | 运行 `--help` 核对参数，修正冲突标志或越界数值 |
| `preset_not_found` | `2` | 请求的站点预设（或其 `guide.md`）不存在 | 运行 `preset list` 检查已发现的项目级与用户级预设 |
| `preset_invalid` | `2` | 预设名、`preset.toml` 语法/Schema/正则错误，或热重载失败 | 运行 `preset validate [name]` 并修复报告的错误 |
| `preset_ambiguous` | `2` | 多个已发现预设同时匹配目标主机名 | 显式传入 `--preset <name>` 选择其中一个预设 |
| `preset_blocked` | `1` | 目标 URL、协议、域名或操作被当前预设策略拒绝 | 遵守 `allow_domains`、`deny_urls` 与 `[[action_rules]]` 边界 |
| `preset_rate_limited` | `1` | 写入预算或 `[[action_rules]]` 冷却/上限已触发 | 按 `error.details.retry_after_ms` 等待或遵守会话上限 |
| `handoff_required` | `1` | 命中人工关卡（登录、2FA、结账或验证）或破坏性规则 | 请用户在 Chrome 中亲自完成后，再运行 `preset resume` |
| `registry_error` | `1` | Registry/GitHub 请求失败、SHA-256 校验失败、大小/Lint/`min_cli_version` 拦截或缺少报告令牌 | 查看 `error.message` / `details`（如网页 `report_url` 或 `--dry-run` 摘要） |
