---
description: 四种互斥的 Chrome 连接模式、仅限自有标签页隐私隔离、严格 targetId 锁定与多会话隔离机制。
---

# Chrome 配置与标签页管理

`manual-browser` 提供四种互斥的连接模式，并严格将自动化会话拥有的标签页与用户个人标签页隔离。

## 四种连接模式

`--profile`、`--isolated` 和 `--cdp` 互斥；同时传入多个连接标志会立即以退出码 `2`（`invalid_args`）失败。

| 模式 | 参数 | Chrome 归属 | 标签页行为 |
| --- | --- | --- | --- |
| **默认（复用本地 Chrome）** | *(无)* | 外部进程拥有 | 读取 `DevToolsActivePort` 连接；跨会话/标签页共享同一个独立窗口（后续标签页使用 `background: true`） |
| **持久化隔离配置** | `--profile <name\|path>` | 守护进程拥有 | 使用指定 `--user-data-dir` 启动 Chrome；`close` 或空闲超时后关闭 |
| **临时隔离配置** | `--isolated` | 守护进程拥有 | 使用临时 `--user-data-dir` 启动 Chrome；`close` 后自动删除目录 |
| **显式 CDP 端点** | `--cdp <port\|url>` | 外部进程拥有 | 直接连接 `ws://`/`wss://`，或从端口/`http://` 查询 `/json/version` |

<ArchifyDiagram
  name="connection-session-lifecycle"
  alt="连接模式与守护进程会话生命周期"
  caption="从参数互斥校验、冷启动锁与版本检测，到连接或启动 Chrome、锁定自有标签页、配置冲突拒绝、标签页守卫及安全分离清理的完整流程。"
  eager
/>

### 1. 默认复用本地 Chrome

不传任何连接参数时，`manual-browser` 会在操作系统的默认 Google Chrome 用户数据目录中查找 `DevToolsActivePort`：

- **macOS:** `~/Library/Application Support/Google/Chrome/DevToolsActivePort`
- **Linux:** `$XDG_CONFIG_HOME/google-chrome/DevToolsActivePort`（回退至 `~/.config/google-chrome/DevToolsActivePort`）
- **Windows:** `%LOCALAPPDATA%\Google\Chrome\User Data\DevToolsActivePort`

由于 Chrome 144+ 的 `chrome://inspect/#remote-debugging` 仅暴露 WebSocket 端点（HTTP `/json/version` 和 `/json` 会返回 `404`），`manual-browser` 直接解析 `DevToolsActivePort` 的第 1 行（`port`）与第 2 行（`ws_path`）并连接 `ws://127.0.0.1:<port><ws_path>`。

如果 `DevToolsActivePort` 不存在或不可达，`manual-browser` 绝不会静默回退到空白配置，而是返回 `chrome_remote_debugging_disabled` 错误码及引导说明。

### 2. 持久化隔离配置（`--profile`）

- 当 `<name>` 不含路径分隔符时（例如 `--profile work`），解析为 `~/.manual-browser/profiles/work`。
- 当传入路径时（例如 `--profile ./my-profile`），直接使用该目录。
- 启动参数包含 `--remote-debugging-port=0`、`--disable-blink-features=AutomationControlled`、`--no-first-run` 与 `--no-default-browser-check`，且显式省略 `--enable-automation`。
- 若该配置目录已被另一个会话或正在运行的 Chrome 占用，会明确返回 `profile_in_use`。

### 3. 临时隔离配置（`--isolated`）

使用 `~/.manual-browser/tmp/<session>-<uuid>` 作为 `--user-data-dir`，并在会话关闭或守护进程退出时递归清理。

### 4. 显式 CDP 端点（`--cdp`）

- 传入 `ws://...` 或 `wss://...` 时直接建立 WebSocket 连接。
- 传入端口号（如 `9222`）或 `http://127.0.0.1:9222` 时请求 `/json/version` 提取 `webSocketDebuggerUrl`。

---

## 仅限自有标签页隐私保护与严格 `targetId` 锁定

接入运行中的本地 Chrome 或外部 `--cdp` 端点时：

- **共享单一独立窗口：** 接入外部 Chrome（默认模式 / `--cdp`）时，`manual-browser` 最多创建**一个**独立自动化窗口（`Target.createTarget { url: "about:blank", newWindow: true }`），并以 `sha256(ws_url)` 为键将窗口锚点记录在 `$MANUAL_BROWSER_HOME/state/external-windows.json`（绝不落盘原始 `ws_url` 密钥）。后续 `tab new`、其他 `--session` 以及 `close --keep-tab` 后的新会话都会通过 `newWindow: false, background: true` 配合 `Browser.getWindowForTarget` 校验复用同一个窗口；若 Chrome 意外把新标签页塞进了你的个人窗口，守护进程会立即关闭误开标签页、激活一次专用窗口锚点并重试。
- **最小化抢焦点：** `tab new`、`tab use` 与 `screenshot` 默认均在后台静默执行（如需切到前台可显式传入 `tab new --focus` / `tab use --focus`）。仅当 `screenshot` 静默探测或鼠标/滚轮输入真正卡死超时时，才会最多触发一次 `Page.bringToFront` 唤醒渲染器。
- **仅限自有标签页：** 所有由 `manual-browser` 创建的 `targetId` 都会记录在 `daemon.meta.json` 的 `owned_targets` 中。`tab list`、`tab use` 与 `tab close` 仅能查看和操作 `owned_targets`，用户的个人标签页永不暴露；尝试访问非自有标签页会返回 `tab_not_owned`。
- **严格锁定（`tab_gone`）：** 若已锁定的标签页被外部关闭，后续页面命令不会静默跳转到其他标签页，而是返回 `tab_gone`（附带 `targetId` 与 `lastUrl`）。此时可通过 `tab new`、`tab use <ownedId>` 或 `close` 恢复。
- **安全退出：** `close` 仅关闭 `owned_targets`（不会退出你的个人 Chrome）。传入 `close --keep-tab` 可在分离守护进程的同时保留外部 Chrome 中的自有标签页。

---

## 会话粘性与多会话隔离

- `--session <name>`（默认 `default`，仅允许 `[a-zA-Z0-9_-]{1,64}`）将套接字、虚拟光标、注意力状态和自有标签页隔离在 `$MANUAL_BROWSER_HOME/sessions/<session>/` 下。
- 连接模式（默认 / `--profile` / `--isolated` / `--cdp`）与 `--seed` 在会话创建时绑定。后续命令省略连接标志时会自动复用当前会话已绑定的模式；传入*不同*的连接模式或 `--seed` 会以退出码 `2`（`session_config_mismatch`）拒绝。
- `--pace` 在同一会话内具有粘性：后续命令省略 `--pace` 会沿用当前节奏，传入 `--pace <preset>` 则会更新它。
- 当会话当前未运行时，`status` 与 `close` 绝不会冷启动新的守护进程。
- 在 `doctor` 的 JSON 输出中，来自 `DevToolsActivePort` 的原始 `ws_path` 会经过脱敏处理，仅输出布尔字段 `ws_path_present: true`。

---

## 相关文档

- [AI Agent 工作流](/zh/guide/ai-agents) —— 在自有标签页上使用 `snapshot -i --delta` 与 `--json`。
- [系统架构与洁净 CDP](/zh/reference/architecture) —— 守护进程锁与就绪标记、Unix 套接字哈希回退及版本一致性。
- [CLI 命令与错误码](/zh/reference/cli) —— 参数、环境变量与错误恢复建议。
