# 系统架构与洁净 CDP

`manual-browser` 采用单一 Rust Crate（`manual-browser`）配合严格的内部模块边界构建，同一个二进制文件既充当短生命周期 CLI 客户端，也充当后台会话守护进程（`manual-browser` / `mb`）。

```text
CLI 客户端（manual-browser / mb）
   │  Unix 域套接字（0600）或 Windows 本地 TCP + 256-bit 随机令牌（按行分隔 JSON）
   ▼
持久化会话守护进程（`__daemon`）
   ├── SessionRuntime（单会话串行互斥锁）
   ├── HumanEngine（`src/human/`）──► InputDriver trait ──► CdpInputDriver
   ├── SnapshotStore 与预校验守卫（`src/snapshot/`）
   └── CdpClient（`src/cdp/`）──► 扁平化多路复用 WebSocket 客户端
          ├── 主页面会话（Target, Page, Accessibility, DOM, Input, Network, Emulation, Browser）
          └── 子 OOPIF 会话（`Target.setAutoAttach { flatten: true }`）
```

---

## 客户端–守护进程模型（`src/daemon`）

- **自动拉起与版本一致：** 当 `--session` 没有存活守护进程时，CLI 会以分离进程方式启动 `<current_exe> __daemon --session <name>`，并在 5 秒内等待 IPC 就绪。每次请求都会携带 `client_version`；若发现守护进程版本不一致，CLI 会先优雅关闭旧进程（对于外部 Chrome 会在 `daemon.meta.json` 中保留 `target_id` 与 `owned_targets`），再拉起新版本守护进程。
- **状态目录布局（`$MANUAL_BROWSER_HOME`）：**
  - `sessions/<session>/daemon.sock`（macOS/Linux `0600` 权限 Unix 套接字）或 `daemon.endpoint.json`（Windows `127.0.0.1:<port>` + 256 位随机鉴权令牌）。
  - `sessions/<session>/daemon.meta.json`（PID、二进制版本、连接模式、WS 地址、`owned_targets`、当前 `target_id`、`last_url`、节奏预设、随机种子及自有 Chrome PID）。
  - `profiles/<name>/`（`--profile` 持久化目录）与 `tmp/<session>-<uuid>/`（`--isolated` 临时目录）。
  - `screenshots/`（`screenshot` 省略目标路径时的默认保存目录）。
- **空闲自动退出：** 超过 `MANUAL_BROWSER_IDLE_TIMEOUT_SECS`（默认 `1800` 秒，即 30 分钟）无请求时，外部连接的 Chrome 仅断开调试连接；守护进程启动的 Chrome 会收到 `Browser.close`，`--isolated` 临时目录也会被清理。

---

## 洁净 CDP 协议不变量（`src/cdp`）

所有出站 CDP 请求都必须经过 `CdpClient::send()`，在写入 WebSocket 前由 `validate_cdp_method()` 强制校验：

- **允许的 CDP 域：** `Target`、`Page`、`Accessibility`、`DOM`、`Input`、`Network`、`Emulation`、`Browser`。
- **严禁调用：** 任何 `Runtime.*` 方法（如 `Runtime.enable`、`Runtime.evaluate`）以及 `Page.addScriptToEvaluateOnNewDocument` 都会在发送前被拦截。
- **不强行开启焦点伪装：** 默认不调用 `Emulation.setFocusEmulationEnabled(true)`；通过 `newWindow: true` 打开独立窗口，使页面天然处于真实可见状态。
- **尽力关闭自动化标识：** 尝试调用 `Emulation.setAutomationOverride { enabled: false }`（旧版不支持 `-32601` 时安全忽略）。

---

## 跨域 OOPIF 与两阶段动作前守卫（`src/snapshot`）

1. **Frame 会话树：** 附加页面目标后，自动开启 `Page`、`DOM`、`Accessibility`、`Target.setDiscoverTargets` 以及递归 `Target.setAutoAttach { autoAttach: true, waitForDebuggerOnStart: false, flatten: true }`。通过 `Target.attachedToTarget` 捕获到的每个 `iframe` 目标都会独立启用 `DOM.enable` 和 `Accessibility.enable`（绝不启用 `Runtime.enable`）。
2. **坐标偏移与裁剪转换：** 对每个子帧在父会话上调用 `DOM.getFrameOwner { frameId }` 与 `DOM.getBoxModel`，逐级累加 `(offset_x, offset_y)` 并计算裁剪矩形，把所有元素边界统一换算到顶层 CSS 视口坐标系。
3. **两阶段命中校验（`DOM.getNodeForLocation`）：**
   - 第一阶段在父会话坐标系校验，确保外层页面没有浮层挡住 `<iframe>` 宿主元素。
   - 第二阶段在元素所属子会话的帧内坐标系校验，确认命中节点就是目标元素或其后代。
4. **顶层统一输入分发：** `CdpInputDriver` 始终以顶层视口坐标向主页面会话发送鼠标事件，由 Chromium 输入路由器跨 OOPIF 边界精确分发，同时保持单一连续虚拟光标状态。

---

## 扩展边界与演进方向

由于 `src/human/` 仅依赖异步 `InputDriver` trait（`mouse_move`、`mouse_down`、`mouse_up`、`mouse_wheel`、`key_down`、`key_up`、`insert_text`、`sleep`），未来扩展无需改动运动学或认知 pacing 核心：

- **OS 级原生输入驱动：** 基于 `InputDriver` 接入 macOS `CGEvent`、Windows `SendInput` 与 Linux `uinput`。
- **MCP 服务接口：** 将 `SessionRuntime` / IPC 命令封装为 Model Context Protocol 服务（`manual-browser mcp`）。
- **L3 行为熵层：** 在 L1/L2 引擎之上扩展会话级时间调度与多步自然访问节奏。
