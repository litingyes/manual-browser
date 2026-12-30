---
description: 进程架构、客户端–守护进程 IPC 生命周期、零 Runtime 洁净 CDP 守卫、OOPIF 两阶段动作前校验及扩展边界。
---

# 系统架构与洁净 CDP

`manual-browser` 采用单一 Rust Crate（`manual-browser`）配合严格的内部模块边界构建，同一个二进制文件既充当短生命周期 CLI 客户端，也充当后台会话守护进程（`manual-browser` / `mb`）。

<ArchifyDiagram
  name="system-architecture"
  alt="manual-browser 系统架构与洁净 CDP 边界"
  caption="展示 CLI 客户端、持久化会话守护进程（__daemon）、声明式站点预设与人工交接守卫（src/preset）、洁净 CDP 守卫（仅放行 8 个域、严禁 Runtime.*）、本地状态目录以及仅限自有标签页的 Chrome 进程边界。"
  eager
/>

---

## 客户端–守护进程模型（`src/daemon`）

- **自动拉起、就绪门控与版本一致：** 当 `--session` 没有存活守护进程时，CLI 会获取 `daemon.lock`（建议性 `flock` 锁），以分离进程方式启动 `<current_exe> __daemon --session <name>`，并在 5 秒内等待 `daemon.ready` 标记与 IPC 就绪。只读生命周期探测命令（`status` 与 `close`）绝不冷启动守护进程。每次请求都会携带 `client_version`；若发现守护进程版本不一致，CLI 会先优雅关闭旧进程（对于外部 Chrome 会在 `daemon.meta.json` 中保留 `target_id` 与 `owned_targets`），再拉起新版本守护进程。
- **状态目录布局（`$MANUAL_BROWSER_HOME`）：**
  - `sessions/<session>/daemon.sock`（macOS/Linux `0600` 权限 Unix 套接字；路径超过 `SUN_LEN` 时自动哈希回退至 `$MANUAL_BROWSER_HOME/s/<hash>.sock` 或临时目录）或 `daemon.endpoint.json`（Windows `127.0.0.1:<port>` + 256 位随机鉴权令牌）。
  - `sessions/<session>/daemon.lock` 与 `sessions/<session>/daemon.ready`（冷启动并发与就绪协调）。
  - `sessions/<session>/daemon.meta.json`（PID、二进制版本、连接模式、WS 地址、`window_id`、`owned_targets`、当前 `target_id`、`last_url`、节奏预设、`explicit_pace`、随机种子、自有 Chrome PID、预设绑定、`handoff_pending` 与 `exploring` 状态）。
  - `state/external-windows.json`（及 `state/external-windows.lock`；以 `sha256(ws_url)` 记录外部 Chrome 共享专用窗口的锚点标签页，绝不落盘原始 `ws_url` 密钥）。
  - `presets/<name>/`（用户级站点预设，会被项目级 `<repo>/.manual-browser/presets/<name>/` 覆盖）。
  - `state/presets/<name>--<scope-hash>.json`（及 `.lock` 跨进程滚动写入/冷却账本；`--isolated` 与 `persist_windows = false` 仅保留在内存）。
  - `explore/<session>.jsonl`（脱敏探索日志，Unix 上目录 `0700`、文件 `0600`）。
  - `profiles/<name>/`（`--profile` 持久化目录）与 `tmp/<session>-<uuid>/`（`--isolated` 临时目录）。
  - `screenshots/`（`screenshot` 省略目标路径时的默认保存目录）。
- **导航就绪与空闲自动退出：** 页面导航可对同文档跳转（`#hash`/SPA）、bfcache 恢复以及完整加载快速判定就绪。超过 `MANUAL_BROWSER_IDLE_TIMEOUT_SECS`（默认 `1800` 秒，即 30 分钟）无请求时，外部连接的 Chrome 仅断开调试连接；守护进程启动的 Chrome 会收到 `Browser.close`，`--isolated` 临时目录也会被清理。

---

## 站点预设与人工交接边界（`src/preset`）

`src/preset/` 将声明式预设校验、域名/URL 匹配、滚动预算持久化与探索日志合成与守护进程传输层完全解耦：

- **`schema.rs` 与 `matcher.rs`：** 校验 `preset.toml`（`deny_unknown_fields`、slug 标识、受大小限制的正则）并规范化 HTTP(S) URL 与主机通配符（`*.example.com` 仅匹配子域）。
- **`loader.rs`：** 按项目级优先于用户级发现预设（项目级损坏绝不回退用户级），自动匹配时跳过无关损坏预设并发出 `preset_invalid_skipped` 警告，且通过 `(mtime, len)` 执行失效封闭热重载。
- **`ledger.rs`：** 使用建议锁与 Unix `0600` 原子写入将 24 小时内滚动写入与冷却时间戳持久化到 `$MANUAL_BROWSER_HOME/state/presets/<name>--<scope-hash>.json`；`--isolated` 与 `persist_windows = false` 仅驻留内存。
- **`policy.rs`：** 纯同步 `PresetSessionState` 策略引擎，负责判定 `allow_domains`、`deny_urls`、`handoff_urls`、跨帧 AX 文本信号、`[[action_rules]]` 与各类限流上限。`SessionRuntime::handle_request()` 会在修改 `exploring`、`explicit_pace`、预设绑定或 `daemon.meta.json` *之前*强制执行交接门控。
- **`explore.rs` 与 `draft.rs`：** 只追加的脱敏 JSONL v2 探索日志记录（剥离 query/fragment/ID、`Cf`/BiDi 与密钥过滤、单调 `seq`、动作后路由差分、`Capture` 与 `Wait` 事件及连续 `scroll` 折叠）以及标准 5 章节 `preset init` / `preset draft`（可选 `meta.toml`）合成。
- **`meta.rs`、`lint.rs`、`verify.rs` 与 `registry.rs`：** 可选 `meta.toml` 与 `.source.json` 来源元数据（复用 `ipc::write_json_atomic`）、隐私/密钥/不可见字符/提示词注入静态扫描、符号链接安全校验与只读实时规则审计（纯 `Page.getFrameTree` + `Accessibility.getFullAXTree`），以及基于纯 Rust TLS（`reqwest` `rustls-tls` + `sha2`）的 GitHub 源 Registry v1 / `github:` 直装客户端。

---

## 洁净 CDP 协议不变量（`src/cdp`）

所有出站 CDP 请求都必须经过 `CdpClient::send()`，在写入 WebSocket 前由 `validate_cdp_method()` 强制校验：

- **允许的 CDP 域：** `Target`、`Page`、`Accessibility`、`DOM`、`Input`、`Network`、`Emulation`、`Browser`。
- **严禁调用：** 任何 `Runtime.*` 方法（如 `Runtime.enable`、`Runtime.evaluate`）以及 `Page.addScriptToEvaluateOnNewDocument` 都会在发送前被拦截。
- **不强行开启焦点伪装：** 默认不调用 `Emulation.setFocusEmulationEnabled(true)`；通过单一共享专用窗口保持自动化页面可见，同时不打扰个人窗口。
- **尽力关闭自动化标识：** 尝试调用 `Emulation.setAutomationOverride { enabled: false }`（旧版不支持 `-32601` 时安全忽略）。

---

## 跨域 OOPIF 与两阶段动作前守卫（`src/snapshot`）

<ArchifyDiagram
  name="oopif-pre-action-guard"
  alt="OOPIF 两阶段动作前守卫与输入分发"
  caption="基于纯 CDP 的漂移与裁剪坐标换算、脉冲滚入视口、父/子会话两阶段 DOM.getNodeForLocation 遮挡校验以及顶层视口统一输入路由。"
/>

1. **Frame 会话树：** 附加页面目标后，自动开启 `Page`、`DOM`、`Accessibility`、`Target.setDiscoverTargets` 以及递归 `Target.setAutoAttach { autoAttach: true, waitForDebuggerOnStart: false, flatten: true }`。通过 `Target.attachedToTarget` 捕获到的每个 `iframe` 目标都会独立启用 `DOM.enable` 和 `Accessibility.enable`（绝不启用 `Runtime.enable`），并避免兄弟跨域 OOPIF 错误嵌套进同源 iframe 之下。
2. **坐标偏移与裁剪转换：** 对每个子帧在父会话上调用 `DOM.getFrameOwner { frameId }` 与 `DOM.getBoxModel`，逐级累加 `(offset_x, offset_y)` 并计算裁剪矩形，把所有元素边界统一换算到顶层 CSS 视口坐标系。
3. **两阶段命中校验（`DOM.getNodeForLocation`）：**
   - 第一阶段在父会话坐标系（含各会话滚动偏移）校验，确保外层页面没有浮层挡住 `<iframe>` 宿主元素。
   - 第二阶段在元素所属子会话的帧内坐标系（含各会话滚动偏移）校验，确认命中节点就是目标元素或其后代。
4. **顶层统一输入分发与卡死单次唤醒：** `CdpInputDriver` 始终以顶层视口坐标向主页面会话发送鼠标事件，由 Chromium 输入路由器跨 OOPIF 边界精确分发，同时保持单一连续虚拟光标状态。`screenshot`、`tab new` 与 `tab use` 默认不主动抢焦点（可用 `--focus` 显式切到前台）；仅当 `screenshot`、`mouseMoved` 或 `mouseWheel` 因窗口被遮挡或最小化而真正卡死超时时，每条命令最多调用一次 `Page.bringToFront` 并重试一次，仍失败时返回 `connect_timeout`。

---

## 扩展边界与演进方向

由于 `src/human/` 仅依赖异步 `InputDriver` trait（`mouse_move`、`mouse_down`、`mouse_up`、`mouse_wheel`、`key_down`、`key_up`、`insert_text`、`sleep`），未来扩展无需改动运动学或认知 pacing 核心：

- **OS 级原生输入驱动：** 基于 `InputDriver` 接入 macOS `CGEvent`、Windows `SendInput` 与 Linux `uinput`。
- **MCP 服务接口：** 将 `SessionRuntime` / IPC 命令封装为 Model Context Protocol 服务（`manual-browser mcp`）。
- **L3 行为熵层：** 在 L1/L2 引擎之上扩展会话级时间调度与多步自然访问节奏。

---

## 相关文档

- [Chrome 配置与标签页](/zh/guide/chrome-profiles) —— 连接模式与仅限自有标签页隔离策略。
- [站点预设](/zh/guide/site-presets) —— 声明式 `preset.toml` Schema、滚动预算、人工交接门控与探索草稿。
- [拟人节奏引擎](/zh/guide/human-pacing) —— `src/human/` 中的 L1 运动学与 L2 认知节奏。
- [AI Agent 工作流](/zh/guide/ai-agents) —— 在 Agent 闭环中使用快照、OOPIF 与错误恢复。
