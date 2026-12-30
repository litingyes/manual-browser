---
title: "洁净 CDP 边界：为什么死守零 Runtime.enable 与零注入"
description: "拆解单个出站域守卫如何把 Runtime.* 与脚本注入挡在 WebSocket 之外，以及如何用无障碍树、PNG 反推 DPR 和离屏点阵渲染实现可靠的 @eN 观测。"
date: "2026-12-30"
blogPost: true
seriesOrder: 2
readingTime: "8 分钟"
tags:
  - Clean CDP
  - 无障碍树
  - 离屏渲染
  - Rust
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

# 洁净 CDP 边界：为什么死守零 Runtime.enable 与零注入

> 这是 `manual-browser` 连载随笔的第 2 篇。在 [第 1 篇](/zh/blog/why-manual-browser) 里，我们聊了为什么让 AI Agent 操作自己的 Chrome 总容易被风控误伤。这篇聚焦第一条架构铁律：**坚决不执行页面 JS，也不向目标网页注入哪怕一个字节。**

## `Runtime.evaluate` 的诱惑

做过浏览器自动化的同学都知道，`Runtime.evaluate` 实在太好用了。

想拿当前 URL 和标题？执行一句 `location.href` 和 `document.title`。想在打字前判断输入框是不是密码框？查一下 DOM 属性。想把每个按钮的包围盒标出来、塞几个彩色数字角标给多模态模型看？通过 `Page.addScriptToEvaluateOnNewDocument` 或 `Runtime.evaluate` 注入一段样式和几个绝对定位 `<div>` 就完事了。

在自家测试环境跑 E2E 时，这种做法省事又可靠。可一旦放到真实互联网站点上，它立刻带来两个硬伤：

1. **调试域侧信道痕迹：** 打开 `Runtime.enable` 会激活 Chrome 的 JS 执行上下文调试机制——这是各类风控脚本探测自动化环境最经典、最灵敏的信号之一。
2. **页面污染：** 往别人家网页里塞全局变量、CSS 规则或 Set-of-Mark 浮层，直接改写了实时 DOM。哪怕看起来“无害”，也会干扰页面布局、命中测试和 `MutationObserver` 监听。

更隐蔽的坑在于：**靠口头约定“别用 `Runtime.enable`”根本守不住。** 只要开发忙起来，修个小 Bug 或加个新功能时，总有人想“就这一次，写一行 JS 绕过去”。真正能守住边界的，只有传输层本身不放行。

## 数据上链前的唯一出站闸门

在 `manual-browser` 里，所有发往浏览器的 CDP 指令——无论是导航、抓取快照、键鼠分发，还是站点预设的人工交接探测——都必须经过 `src/cdp/transport.rs` 里的同一个入口：`CdpClient::send_with_timeout()`。

在分配 JSON-RPC 请求 ID、登记等待表、或往 WebSocket 队列写字节之前，它先调用 `validate_cdp_method(method)`（`src/cdp/types.rs`）：

```rust
pub const ALLOWED_CDP_DOMAINS: &[&str] = &[
    "Target",
    "Page",
    "Accessibility",
    "DOM",
    "Input",
    "Network",
    "Emulation",
    "Browser",
];

pub const FORBIDDEN_CDP_METHODS: &[&str] = &[
    "Page.addScriptToEvaluateOnNewDocument",
];
```

校验逻辑毫不留情：

- 只放行上面 **8 个 CDP 域**。`Runtime.*`、`Debugger.*`、`Console.*` 以及任何未知域都会在发出前被拦下，直接返回 `cdp_error`。
- 即便在允许的 `Page` 域内，`Page.addScriptToEvaluateOnNewDocument` 也被显式拉黑，因为它的唯一用途就是在页面加载前注入脚本。
- 不含点号、或域/方法名为空的非法字符串也会被直接拒绝。

同样的洁净原则也贯穿会话初始化（`src/cdp/session.rs` 的 `attach_and_init_page`）。附着到标签页时，只开启 `Page`、`DOM` 和 `Accessibility`，开启 `Target.setDiscoverTargets` 与递归 `Target.setAutoAttach { autoAttach: true, waitForDebuggerOnStart: false, flatten: true }`，并尽力调用 `Emulation.setAutomationOverride { enabled: false }`（旧版浏览器不支持时安全忽略 `-32601 Method not found`）。

而 **`Emulation.setFocusEmulationEnabled(true)` 则被刻意省略**：与其通过协议伪造窗口焦点，不如在连接本地 Chrome 时默认开一个独立可见窗口（`newWindow: true`），让 `document.visibilityState` 天然保持真实的 `"visible"`。

## 用纯 CDP 替代日常的 JS 快捷方式

禁掉 `Runtime.*` 之后，所有原本靠 JS 一行搞定的需求，都得老老实实找协议原生解：

| 常见需求 | 传统 JS 写法 | `manual-browser` 的纯 CDP 实现 |
| --- | --- | --- |
| 读取 URL、标题与历史 | `location.href`、`document.title`、`history.back()` | `Page.getNavigationHistory`、`Page.navigateToHistoryEntry`、`Page.getFrameTree` |
| 枚举可交互元素 | `document.querySelectorAll(...)` | 主帧、同源子帧与跨域 OOPIF 统一调用 `Accessibility.getFullAXTree` |
| 检测 `input[type]`（防误触） | `el.type` | `DOM.describeNode`，属性缺失时回退 `DOM.getAttributes` |
| 查找当前聚焦元素 | `document.activeElement` | `collect_focused_ax_node` 扫描 AX 属性 `focused: true` |
| 计算包围盒与遮挡判定 | `getBoundingClientRect()`、`elementFromPoint()` | 并发批处理 `DOM.getBoxModel`（并发度 `16`）与 `DOM.getNodeForLocation` |
| 交接信号文本扫描 | `document.body.innerText` | `collect_page_signals` 提取 `StaticText`、`alert`、`dialog`、`heading`、`checkbox` 文本 |

实际写下来，不少替代方案反而比 JS 更干净——因为 Chromium 的无障碍树本身就汇总了浏览器算好的角色、名称、值与语义状态。

### 踩过的真实坑：Retina 屏幕上的 DPR 陷阱

有一个替代过程确实让我们狠狠踩了一次坑：**`window.devicePixelRatio`**。

给截图画标注框时，必须把 `DOM.getBoxModel` 返回的 CSS 视口坐标换算成 PNG 物理像素。按直觉，我们会从 `Page.getLayoutMetrics` 读取 `devicePixelRatio`。

但真实运行的 Chrome 里，`Page.getLayoutMetrics` 经常直接**省略** `devicePixelRatio` 字段，导致解析器静默回退到 `1.0`。结果在 2× Retina MacBook 上，所有标注框和 `@eN` 角标全缩成了左上角四分之一面积。

在 `src/daemon/runtime.rs` 里，我们用零 JS 的办法彻底解决了这个问题：PNG 文件头本身就记录了真实的物理像素宽度（`png_width`），而 `Page.getLayoutMetrics` 返回了 `cssVisualViewport.clientWidth`（`--full` 长截图时取 `max(cssContentSize.width, cssVisualViewport.clientWidth)`）。两者一除，就能反推出实际渲染缩放比：

```rust
let effective_dpr = if expected_css_width > 0.0 {
    png_width as f64 / expected_css_width
} else {
    layout_dpr
};
```

哪怕 Chrome 在超宽长图上做了内部降采样，标注框依然能像素级对齐，全程零脚本执行。

## 紧凑跨帧 `@eN` 快照与 `--delta` 增量差异

不用 `Runtime.*`，AI Agent 观测页面的主通道就是 `src/snapshot/tree.rs` 实现的 `snapshot -i --delta`。

<ArchifyDiagram
  name="ai-agent-loop"
  alt="AI Agent 浏览器操作闭环"
  caption="覆盖洁净 CDP 无障碍快照、站点预设交接与限流检查、可选离屏 PNG 标注以及结构化错误恢复的完整闭环。"
/>

有三个关键设计让它在有限的 LLM 上下文里足够好用：

### 1. 用 `-i` 压掉结构噪音

原始无障碍树里充斥着大量 `generic`、`none`、`paragraph`、`rootwebarea`、`webarea` 与重复的 `inlinetextbox` 包装节点。开启 `-i`（`--interactive`）后，快照只保留 **13 类可交互角色**（`button`、`link`、`textbox`、`searchbox`、`combobox`、`checkbox`、`radio`、`switch`、`tab`、`menuitem`、`option`、`slider`、`spinbutton`）以及带非空名称的 **11 类结构化地标角色**（`heading`、`navigation`、`main`、`form`、`dialog`、`alertdialog`、`region`、`banner`、`contentinfo`、`complementary`、`iframe`）。

同时，遍历过程仍会在后台收集 `StaticText` 正文，供 L2 认知引擎计算页面可读词数与阅读停留时间，但不会塞进输出污染 Agent 上下文。

### 2. 稳定且不复用的 `@eN` 身份

每次展开下拉框就把所有按钮重新编号，是最容易把 Agent 搞晕的体验。`SnapshotStore` 用跨帧三元组来锁定每个元素身份：

```rust
pub struct RefKey {
    pub session_id: String,
    pub frame_id: String,
    pub backend_dom_node_id: i64,
}
```

在同一个顶层导航世代（`main_nav_generation`）内：

- 依然存在的节点**保持**原有 `@eN` 不变。
- 新出现的节点顺延分配新编号（`@e1`、`@e2`……）。
- 已消失节点的编号直接退休，**绝不回收复用**，直到主帧发生新导航才重置回 `@e1`。

所有候选引用的 `DOM.getBoxModel` 查询通过 `buffer_unordered(16)` 并发完成，复杂后台页面也能保持快速响应。

### 3. 行级 `--delta` 差异输出

点完按钮后，Agent 通常只想看“刚刚变了什么”。`--delta` 通过 `diff_lines()` 对比前后两次快照：

- 完全无变化时直接输出 `(no changes)`。
- 先裁掉公共前缀与公共后缀，把 DP 矩阵压到最小。
- 裁剪后规模在 `250,000` 个单元格以内（`m * n <= 250_000`）时执行精确 LCS 动态规划；遇到整页剧烈重排则自动退化为直接输出 `-` / `+` 变更段，保证延迟有界。

一次典型的提交后复查输出非常清爽：

```text
- - button "Save draft" [@e4]
+ - button "Saved" [@e4]
+ - dialog "Draft saved"
+   - link "View preview" [@e19]
```

## 零 DOM 注入的离屏 `@eN` 标注

当纯文本不足以判断布局——比如遇到无障碍名称缺失的图标按钮、画布工具栏，或者需要排查 `occluded` 遮挡错误时——传统方案会往网页里插入彩色浮层。而 `manual-browser screenshot --annotate` 在 **Rust 内存缓冲区里离屏完成全部绘制**（`src/snapshot/annotate.rs`）。

完整流程只有六步：

1. 通过 `Page.captureScreenshot` 抓回原始 PNG。
2. 刷新实时元素包围盒、文档滚动偏移与 `effective_dpr`（若当前尚未生成过快照，会自动先补一次交互快照）。
3. 使用 `png` crate 在内存中把字节解码为 RGBA（`EXPAND | STRIP_16`）。
4. 对每个可见 `@eN` 元素，按 6 色高对比度调色板（绯红、钴蓝、翠绿、琥珀、紫罗兰、青绿）绘制随 DPR 缩放的 `1..=3 px` 边框，并在左上角外侧（贴顶时内收）绘制实色编号角标。
5. 使用内置于 `src/snapshot/font.rs` 的 **零依赖 5×7 点阵像素字体**绘制 `@eN` 文本——覆盖 `0–9`、`A–Z`、`@`、`-`、`_`、`.`、`:`、`/` 与空格（未收录字符绘制为空心方框）。不依赖系统字体、Cairo 或 Skia，三端渲染结果完全一致。
6. 重新编码为 8 位 RGBA PNG；省略 `[path]` 时默认写入 `$MANUAL_BROWSER_HOME/screenshots/<session>-<timestamp>-<suffix>.png`，在 `--json` 模式下仅返回 `{ path, width, height, annotated }`，避免把几兆 base64 直接灌进模型上下文。

整个过程里，目标网页看不到任何一个被注入的节点、类名、样式规则或脚本。

## 诚实的取舍

死守零 `Runtime.*` 是一种明确的工程取舍，而不是没有代价：

- **不能执行任意 JS：** 你没法顺手跑一段脚本去捞隐藏变量或调用页面内部函数。对授权自动化工作流而言，通过无障碍树和只读命令像人一样看页面，本身就是目标。
- **无标签自绘 UI 需要视觉兜底：** 重度 `<canvas>` 应用或忘了写 `aria-label` 的图标按钮在无障碍树里语义有限，这正是 `screenshot --annotate` 作为离屏视觉出口存在的意义。
- **全链路同一把锁：** 即便后来新增的声明式站点预设（`collect_page_signals` 与 `collect_focused_ax_node`），也完全通过同一道洁净 CDP 闸门收集 URL、文本和焦点状态，不留任何后门。

## 继续阅读本系列

- **第 1 篇：** [为什么我做了 manual-browser：当 AI Agent 撞上人机风控](/zh/blog/why-manual-browser)
- **第 2 篇（当前阅读）：** *洁净 CDP 边界：为什么死守零 Runtime.enable 与零注入*
- **第 3 篇：** [用代码刻画人的手与脑：L1 运动学与 L2 注意力状态机](/zh/blog/human-pacing-engine)
- **第 4 篇：** [接入本地 Chrome 144+、自有标签页隔离与跨域 OOPIF](/zh/blog/chrome-profiles-and-oopif)

如需查看模块架构图与 IPC 细节，可继续阅读 [系统架构与洁净 CDP](/zh/reference/architecture) 和 [AI Agent 工作流](/zh/guide/ai-agents)。
