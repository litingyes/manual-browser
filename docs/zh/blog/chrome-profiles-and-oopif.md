---
title: "接入本地 Chrome 144+、自有标签页隔离与跨域 OOPIF"
description: "拆解 manual-browser 如何直连 Chrome 144+ DevToolsActivePort、严格隔离自有标签页、安全协调守护进程 IPC，以及用两阶段命中校验稳稳点中跨域 iframe。"
date: "2026-12-30"
blogPost: true
seriesOrder: 4
readingTime: "9 分钟"
tags:
  - Chrome 144+
  - 自有标签页
  - 跨域 OOPIF
  - 守护进程 IPC
sidebar: false
prev: false
next: false
pageClass: blog-post-page
head:
  - - meta
    - property: og:type
      content: article
  - - meta
    - property: article:published_time
      content: "2026-12-30"
---

# 接入本地 Chrome 144+、自有标签页隔离与跨域 OOPIF

> 这是 `manual-browser` 四篇连载的收官篇。聊完 [动机与取舍](/zh/blog/why-manual-browser)、[洁净 CDP 边界](/zh/blog/clean-cdp-boundary) 和 [L1/L2 拟人节奏引擎](/zh/blog/human-pacing-engine) 之后，最后这一篇落回最接地气的工程硬骨头：**怎么安全接入你正在用的 Chrome 144+、绝不碰个人标签页，以及稳稳操作跨域 `iframe`（OOPIF）。**

## 复用真实浏览器后，立刻冒出的三个难题

一旦决定直接复用你日常开着的 Google Chrome，环境层面的“空白浏览器指纹”瞬间消除了——历史、偏好、登录态全都在。

但原本被一次性无头浏览器掩盖的三个工程难题，也立刻摆到了桌面上：

1. **Chrome 144+ 改了调试入口：** 打开 `chrome://inspect/#remote-debugging` 后只暴露 WebSocket 端点，传统的 HTTP `/json/version` 和 `/json` 会直接返回 `404`。
2. **个人标签页和 Agent 共存：** 只要一段 `Target.getTargets` 遍历或 `close` 写得不够克制，就可能读到你的私密页面、抢错窗口，甚至直接把你的日常 Chrome 关掉。
3. **现代网页到处是跨域 `iframe`（OOPIF）：** 支付组件、登录框和嵌入式编辑器跑在独立的渲染进程里，拥有独立的 CDP 会话、独立的滚动偏移和裁剪边界，朴素的坐标换算非常容易点偏。

下面逐一拆解 `manual-browser` 是怎么解这三道题的。

## 直连 Chrome 144+ 与四种互斥连接模式

不传任何连接标志时，`src/launcher/active_port.rs` 会直接读取操作系统默认 Chrome 用户数据目录下的 `DevToolsActivePort`：

- **macOS：** `~/Library/Application Support/Google/Chrome/DevToolsActivePort`
- **Linux：** `$XDG_CONFIG_HOME/google-chrome/DevToolsActivePort`（回退至 `~/.config/google-chrome/DevToolsActivePort`）
- **Windows：** `%LOCALAPPDATA%\Google\Chrome\User Data\DevToolsActivePort`

我们不去探测 HTTP `/json/version`，而是由 `parse_devtools_active_port()` 直接解析第 1 行（`port`，拒绝 `0`）和第 2 行（`ws_path`，要求以 `/` 开头且不含空白符），拼出 `ws://127.0.0.1:<port><ws_path>`。随后 `verify_active_port_reachable()` 只发起纯 TCP 建连检查，不发任何 HTTP 请求。

考虑到 Chrome 144+ 可能弹出远程调试授权对话框，`CdpClient::connect()`（`src/cdp/transport.rs`）内置了 `2 s` 慢连接回调（`DEFAULT_SLOW_CONNECT_THRESHOLD`）：握手停顿超过 2 秒时立即提示你在浏览器里点击允许。

这里还有两条克制的底线：

- **失效封闭，绝不静默回退：** 找不到 `DevToolsActivePort` 或端口不可达时，直接返回 `chrome_remote_debugging_disabled` 并附带开启指引，绝不背着你偷偷拉起一个空白浏览器。
- **诊断信息脱敏：** `doctor --json`（`src/cli/doctor.rs`）不会把 `DevToolsActivePort` 里的原始 `ws_path` 令牌打到 stdout，只输出 `"ws_path_present": true`。

<ArchifyDiagram
  name="connection-session-lifecycle"
  alt="连接模式与守护进程会话生命周期"
  caption="涵盖互斥参数校验、flock 冷启动锁、Chrome 连接或拉起、自有标签页锁定、配置漂移拒绝以及安全分离清理的完整生命周期。"
/>

需要环境隔离时，四种互斥模式可以自由切换（同时传多个连接标志会以退出码 `2`、`invalid_args` 拒绝）：

| 模式 | 参数 | Chrome 归属 | 关键实现细节 |
| --- | --- | --- | --- |
| 复用本地 Chrome | *（无）* | 外部拥有 | 直读 `DevToolsActivePort`，新建独立窗口 |
| 持久化隔离配置 | `--profile <name\|path>` | 守护进程拥有 | `$MANUAL_BROWSER_HOME/profiles/<name>`；用 `symlink_metadata` 检测 `SingletonLock`/`lockfile`（兼容悬空软链） |
| 临时隔离配置 | `--isolated` | 守护进程拥有 | `$MANUAL_BROWSER_HOME/tmp/<session>-<uuid>`，`close` 时自动清理 |
| 显式 CDP 端点 | `--cdp <port\|url>` | 外部拥有 | `ws://`/`wss://` 直连；端口或 `http://` 请求 `/json/version`（兼容 keep-alive 与 chunked 响应） |

由守护进程启动的 Chrome（`src/launcher/chrome.rs` 的 `build_chrome_args`）参数尽量精简：只传 `--remote-debugging-port=0`、`--disable-blink-features=AutomationControlled`、`--no-first-run` 与 `--no-default-browser-check`，**绝不传 `--enable-automation`**。

## 守护进程 IPC 与自有标签页隐私边界

CLI 背后每个 `--session` 对应一个轻量常驻守护进程（`__daemon`），由 `src/daemon/ipc.rs` 与 `src/daemon/client.rs` 负责协调：

- **冷启动并发加锁：** 并发调用通过建议性 `flock(2)`（`daemon.lock`，不删锁文件也不抢活锁）叠加进程内 `tokio::sync::Mutex` 串行拉起守护进程，并等待 `daemon.ready` 标记就绪（Unix 上验证 PID 存活）。`status` 与 `close` 等探测命令绝不冷启动守护进程。
- **收紧本地 IPC：** Unix 上使用 `0600` 权限套接字；若过长的 `MANUAL_BROWSER_HOME` 导致路径超出 `103` 字节 `sun_path` 上限，`socket_path()` 会自动用 64 位 FNV-1a 哈希回退至 `$MANUAL_BROWSER_HOME/s/<hash>.sock` 或临时目录。Windows 上监听 `127.0.0.1:0`，并用 `constant_time_eq()` 校验 256 位随机十六进制令牌。
- **二进制版本一致：** 每次请求携带 `client_version`。如果发现运行中的守护进程版本不匹配，CLI 会发 `retain_target: true` 优雅关闭旧进程——把 `target_id` 与 `owned_targets` 保留在 `daemon.meta.json` 里——再无缝拉起新版本。
- **会话配置不可变：** 连接模式与 `--seed` 在建会话时锁定。后续命令省略参数即可复用；传入*不同*模式或种子会返回退出码 `2`（`session_config_mismatch`）。

在此之上，是面向外部 Chrome 的隐私隔离边界（`src/daemon/runtime.rs`）：

- **独立窗口（`newWindow: true`）：** 接入外部 Chrome 时，默认通过 `Target.createTarget { url: "about:blank", newWindow: true }` 开出独立自动化窗口，既不打扰你手头的工作窗口，也让页面天然保持真实可见。
- **严格 `owned_targets` 白名单：** 会话创建的每个目标 ID 都会记入 `owned_targets`。`tab list`、`tab use` 与 `tab close` 仅能看见和操作这些自有标签页，试图访问个人标签页会直接报 `tab_not_owned`。
- **严格 `targetId` 锁定（`tab_gone`）：** 如果你手动关掉了 Agent 正在用的标签页，守护进程绝不会静默跳到其他标签页，而是返回带 `targetId` 与 `lastUrl` 的 `tab_gone`，由调用方显式决定 `tab new`、`tab use` 或 `close`。
- **安全退出：** `close` 只关闭 `owned_targets`，绝不退出你的个人 Chrome。加 `--keep-tab` 还能只分离守护进程、保留标签页方便人工接手检查。

## 跨域 OOPIF：扁平会话、树拼接与坐标换算

进入自有标签页后，真正的难点在于跨进程运行的跨域 `iframe`。

`src/cdp/session.rs` 里的 `attach_and_init_page()` 会开启递归 `Target.setAutoAttach { autoAttach: true, waitForDebuggerOnStart: false, flatten: true }`。每当 Chromium 推送 `iframe` 的 `Target.attachedToTarget` 事件，`init_child_iframe_session()` 只为该子会话启用 `DOM`、`Accessibility` 和下一层 `Target.setAutoAttach`——同样严禁 `Runtime.enable`。

实现统一快照树与坐标换算时（`src/snapshot/tree.rs`），有两个细节非常关键：

### 1. 用 `is_session_root` 守卫防止错误嵌套

同源子帧和主文档共享同一个 `session_id`，而跨域 OOPIF 拥有独立 `session_id`。在做兜底树拼接时，如果不检查 `ax_tree.is_session_root`，原本属于主文档的兄弟跨域 OOPIF 就可能被错误挂进某个无关的同源 `iframe` 之下。加了 `is_session_root` 守卫后，每个 OOPIF 都能精确挂回真正的父会话。

### 2. 逐层累加偏移与裁剪框

`resolve_frame_transform()` 会沿 `owner_chain` 从最外层主页面走到目标子帧的直接父会话：

- 每一跳在父会话上调用 `DOM.getFrameOwner { frameId }` 与 `DOM.getBoxModel`，用 **`content` quad** 计算宿主框位置（对最终要点击的目标元素本身，则优先取 **`border` quad**）。
- 逐级累加 `(offset_x, offset_y)`，统一换算到顶层 CSS 视口坐标系。
- 将所有祖先 `iframe` 的矩形依次求交为 `iframe_clip`，确保滚出子帧可视区的元素不会被误判成“可见可点”。

## 两阶段动作前守卫（`src/snapshot/guard.rs`）

就算快照刚抓下来，几百毫秒后也可能弹出 Cookie 横幅、异步列表撑开高度，或者页面刚好被滚走。因此在**每一次** `@ref` 写操作（`click`、`dblclick`、`hover`、`fill`、`type`）之前，`resolve_and_guard_target()` 都会执行一套纯 CDP 校验流水线：

<ArchifyDiagram
  name="oopif-pre-action-guard"
  alt="OOPIF 两阶段动作前守卫与输入分发"
  caption="基于纯 CDP 的漂移与裁剪校验、脉冲滚动入视口、滚动后实时偏移查询、父/子两阶段 DOM.getNodeForLocation 遮挡校验以及顶层视口统一输入分发。"
/>

1. **存活与世代检查：** 确认标签页未 `tab_gone`、主帧 `main_nav_generation` 与快照一致（否则 `stale_ref`），且目标所属子会话仍在线。
2. **刷新包围盒与脉冲滚动：** 重新查 `DOM.getBoxModel` 并做 `resolve_frame_transform()`。若元素被祖先 `iframe` 裁剪，则调 `DOM.scrollIntoViewIfNeeded`；若落在垂直 `[20%, 75%]` 阅读带之外，就用 `human.scroll_pulsed()` 朝 `45%` 高度滚动（最多 `8` 轮，单轮上限 `±600 px`；连续 `2` 轮位移 `< 1 px` 时回退一次 `DOM.scrollIntoViewIfNeeded`）。
3. **视口坐标 vs 文档坐标的隐蔽坑：** 这是 CDP 里最容易踩的一处口径差异——**`DOM.getBoxModel` 返回的是视口相对坐标，而 `DOM.getNodeForLocation` 需要的是文档相对坐标。** 因此必须等滚动彻底落稳后，再通过 `Page.getLayoutMetrics` 查询每一个父会话与当前子会话的实时滚动偏移 `(scroll_x, scroll_y)`，补偿后再做命中测试。
4. **两阶段 `DOM.getNodeForLocation` 命中校验：** 在安全内盒 `[15%, 85%]` 最多采样 `3` 个高斯落点，每个点依次过两关：
   - **第一阶段（`outer`）：** 在每一层祖先父会话上确认命中节点是对应 `<iframe>` 宿主元素或其后代——专门拦截盖在 `iframe` 上方的外层弹窗或悬浮顶栏。
   - **第二阶段（`inner`）：** 在目标所属子会话上通过 `DOM.describeNode { depth: -1, pierce: true }` 穿透后代与 Shadow DOM，确认命中确实落在该目标上。
5. **可诊断的 `occluded` 错误：** 若 `3` 个采样点全被挡住，守护进程在动鼠标之前直接中止，并准确回报遮挡发生在 `outer` 还是 `inner` 阶段，连带遮挡元素的标签名、`#id`、`[role=...]` 与 `aria-label`。

校验通过后，`CdpInputDriver` 只需把顶层视口坐标下的鼠标事件发给**主页面会话**——Chromium 自己的输入路由器会自动跨 OOPIF 边界准确投递，同时让整个会话保持唯一一条连续的虚拟光标轨迹。

## 系列收官与下一步

把四篇文章串起来，整个系统的骨架就一目了然了：

1. **[动机与取舍](/zh/blog/why-manual-browser)：** 不在高速测试工具外面贴补丁，从第一天起就把“像真人”做成默认约束。
2. **[洁净 CDP 边界](/zh/blog/clean-cdp-boundary)：** 唯一 8 域出站守卫、零 `Runtime.*`、零 DOM 注入、离屏点阵标注。
3. **[拟人节奏引擎](/zh/blog/human-pacing-engine)：** Minimum-Jerk 曲线、Fitts 定律、带安全误触抑制的对数正态打字、阅读停留与有界三态 HMM。
4. **Chrome 144+、自有标签页与跨域 OOPIF（本篇）：** 在严格 `owned_targets` 隔离与两阶段跨帧命中校验下安全复用真实浏览器。

建立在这四根支柱之上，**`manual-browser` 现在也已经内置了声明式的 [站点预设](/zh/guide/site-presets)**（`preset.toml` + `guide.md`）——提供域名白名单、跨进程滚动写入预算与冷却、针对登录/2FA/人工验证的跨帧 `handoff_required` 暂停门控，以及脱敏的 `--explore` 探索草稿合成。

至于尚未落地的部分，我们继续保持透明：得益于 `src/human/` 只依赖 `InputDriver` trait，接下来的演进方向仍然是 OS 级原生输入驱动（`CGEvent`、`SendInput`、`uinput`）、MCP 服务接口（`manual-browser mcp`），以及在 L1/L2 之上的 L3 会话级行为熵调度。

感谢一路读完这四篇随笔。欢迎继续翻阅文档（[Chrome 配置与标签页](/zh/guide/chrome-profiles)、[站点预设](/zh/guide/site-presets)、[系统架构与洁净 CDP](/zh/reference/architecture)），或者去 [GitHub](https://github.com/litingyes/manual-browser) 提 Issue 聊聊你在真实站点上踩过的坑。
