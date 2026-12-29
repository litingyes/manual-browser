# 快速开始

`manual-browser`（短别名 `mb`）通过持久化的 Rust 守护进程和洁净 CDP 协议驱动你本地的真实 Google Chrome。

## 安装方式

### 方式一：npm（Node.js >= 18）

```bash
npm install -g manual-browser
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

确认后，`manual-browser` 会通过 `newWindow: true` 打开一个独立的自动化窗口并锁定其 `targetId`，不会干扰你原有的个人标签页。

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
