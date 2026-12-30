---
description: 安装 manual-browser（mb），连接本地 Chrome 144+ 或启动隔离配置，完成首个 AI Agent 自动化闭环。
---

# 快速开始

`manual-browser` 与短别名 `mb` 是完全一致的二进制命令，通过持久化的 Rust 守护进程和洁净 CDP 协议驱动你本地的真实 Google Chrome。

## 安装方式

### 方式一：npm（Node.js >= 18）

```bash
npm install -g manual-browser
```

也可以免全局安装直接运行：

```bash
npx manual-browser --help
```

`manual-browser` 包会通过 `optionalDependencies` 自动安装对应平台的预编译原生二进制（`@manual-browser/darwin-arm64`、`@manual-browser/darwin-x64`、`@manual-browser/linux-x64-gnu`、`@manual-browser/linux-arm64-gnu` 或 `@manual-browser/win32-x64-msvc`）。

### 方式二：Cargo（Rust >= 1.85）

```bash
cargo install manual-browser
```

验证安装：

```bash
manual-browser --version
mb --version
```

---

## 选择连接模式

| 模式 | 参数前缀 | 适用场景 |
| --- | --- | --- |
| **默认（复用本地 Chrome）** | *(无)* | 在 Chrome 144+ 上复用现有登录态，并打开独立自有窗口 |
| **临时隔离配置** | `--isolated` | 无需开启远程调试开关的快速洁净运行，`close` 后自动删除 |
| **持久化隔离配置** | `--profile <name\|path>` | 跨会话保留的专用自动化配置目录 |
| **显式 CDP 端点** | `--cdp <port\|url>` | 连接预启动的调试端口、HTTP 或 WebSocket 地址 |

完整的归属关系、隔离策略与会话粘性说明请参阅 [Chrome 配置与标签页](/zh/guide/chrome-profiles)。

---

## 连接本地 Chrome（Chrome 144+）

Chrome 136+ 会忽略默认用户数据目录上的 `--remote-debugging-port` 启动参数；Chrome 144+ 改为在浏览器内提供开关，开启后会写入 `DevToolsActivePort` 并开放本地 WebSocket 调试端口。

1. 在 Google Chrome 地址栏打开：
   ```text
   chrome://inspect/#remote-debugging
   ```
2. 在该页面启用远程调试。
3. 运行诊断检查：
   ```bash
   manual-browser doctor
   ```

首次连接时，Chrome 会弹出远程调试授权确认框。如果 WebSocket 握手等待确认超过 2 秒，`manual-browser` 会在标准错误输出提示：

```text
Waiting for Chrome remote debugging approval dialog...
```

确认后，`manual-browser` 会创建并复用同一个独立自动化窗口（后续 `tab new`、多会话与 `close --keep-tab` 重启均自动共享该窗口），并锁定其 `targetId`，不会干扰你原有的个人标签页。

---

## 使用 `--isolated` 快速体验

如果你希望在不开启 `chrome://inspect/#remote-debugging` 的情况下直接运行，可以使用临时隔离模式：

```bash
mb --isolated open https://example.com
mb snapshot -i
mb close
```

- `--isolated` 会在 `$MANUAL_BROWSER_HOME/tmp/<session>-<uuid>` 创建临时 `--user-data-dir` 并启动全新的 Chrome 实例。
- 执行 `mb close`（或守护进程空闲超时退出）时，会自动关闭该 Chrome 实例并递归清理临时目录。

---

## 首个 AI Agent 操作闭环

```bash
# 打开页面并触发基于正文词数的 L2 阅读停留
manual-browser open https://news.ycombinator.com

# 获取带稳定 @eN 引用的交互元素快照
manual-browser snapshot -i

# 生成离屏标注截图（不向页面注入任何 DOM/CSS）
manual-browser screenshot --annotate

# 通过 @eN 点击元素
manual-browser click @e3

# 仅输出自上次快照以来的增量变化
manual-browser snapshot -i --delta

# 结束会话
manual-browser close
```

任意命令加上 `--json` 即可返回机器可读的结构化 JSON 包：

```bash
manual-browser --json snapshot -i
```

---

## 首次运行排查

- **`chrome_remote_debugging_disabled`：** 在 Chrome 打开 `chrome://inspect/#remote-debugging` 并开启远程调试，确认 Chrome 正在运行后重新执行 `manual-browser doctor`；或改用 `--isolated` / `--profile <name>`。
- **授权弹窗阻塞连接：** 请留意 Chrome 弹出的远程调试授权提示；如需更长等待时间可传入 `--connect-timeout <ms>`。
- **macOS 上 Chrome 窗口最小化或被遮挡：** 隐藏窗口会暂停渲染帧并可能阻塞截图或合成鼠标/滚轮输入。`manual-browser` 默认静默执行，仅在真正卡死超时时最多触发一次 `Page.bringToFront` 唤醒；若仍超时，请将 Chrome 窗口切回当前桌面空间后重试。

---

## 下一步

- [Chrome 配置与标签页](/zh/guide/chrome-profiles) —— 连接模式、仅限自有标签页隐私保护与会话隔离。
- [AI Agent 工作流](/zh/guide/ai-agents) —— `snapshot -i --delta`、跨域 OOPIF、离屏标注与 `--json` 错误恢复。
- [CLI 命令与错误码](/zh/reference/cli) —— 完整参数、环境变量与退出码说明。
