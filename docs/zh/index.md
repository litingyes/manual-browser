---
layout: home

hero:
  name: manual-browser
  text: 像真人一样操作的浏览器自动化 CLI
  tagline: Browser automation that acts manual. 在本地 Chrome 上为 AI Agent 提供拟人节奏控制。
  image:
    light: /logo-light.svg
    dark: /logo-dark.svg
    alt: manual-browser
  actions:
    - theme: brand
      text: 快速开始
      link: /zh/guide/getting-started
    - theme: alt
      text: CLI 参考
      link: /zh/reference/cli
    - theme: alt
      text: GitHub
      link: https://github.com/litingyes/manual-browser

features:
  - title: 洁净接入本地 Chrome
    details: 支持通过 Chrome 144+ DevToolsActivePort 接入正在运行的本地 Chrome，或启动隔离配置。仅操作会话自有标签页，严守零 Runtime.enable 与零页面脚本注入的洁净 CDP 协议。
  - title: L1 + L2 拟人节奏引擎
    details: 守护进程持久维护连续虚拟鼠标位置、Minimum-Jerk 轨迹、Fitts 定律耗时、带 QWERTY 邻键纠错的对数正态输入、脉冲滚轮、内容感知阅读停留以及三态注意力 HMM。
  - title: 为 AI Agent 设计的快照
    details: 跨主文档与跨域 OOPIF 的紧凑 @eN 无障碍树快照、--delta 增量差异、纯 CDP 漂移与遮挡检查、离屏 PNG 标注、--json 结构化输出及内置版本同步 Skills。
---

## 45 秒看懂拟人操作 {#demo}

<PromoVideo />

## 快速安装

::: code-group

```bash [npm]
npm install -g manual-browser
```

```bash [cargo]
cargo install manual-browser
```

:::

安装后同时提供 `manual-browser` 与短别名 `mb` 两个命令。

## 首个 Agent 工作流

```bash
# 1. 检查本地 Chrome 与远程调试就绪状态
manual-browser doctor

# 2. 打开页面（或加 --isolated 启动临时隔离浏览器）
manual-browser open https://example.com

# 3. 提取交互元素与 @eN 引用
manual-browser snapshot -i

# 4. 以拟人鼠标与输入节奏进行交互并查看增量变化
manual-browser click @e1
manual-browser snapshot -i --delta

# 5. 清理自有标签页与会话守护进程
manual-browser close
```
