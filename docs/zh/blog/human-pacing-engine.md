---
title: "用代码刻画人的手与脑：L1 运动学与 L2 注意力状态机"
description: "深入 manual-browser 与 CDP 完全解耦的拟人节奏引擎：五阶 Minimum-Jerk 轨迹、Fitts 定律、带误触纠错的对数正态打字、阅读停留与三态注意力 HMM。"
date: "2026-12-30"
blogPost: true
seriesOrder: 3
readingTime: "9 分钟"
tags:
  - 拟人节奏
  - 运动学
  - 注意力状态机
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

# 用代码刻画人的手与脑：L1 运动学与 L2 注意力状态机

> 这是 `manual-browser` 连载随笔的第 3 篇。在 [第 2 篇](/zh/blog/clean-cdp-boundary) 里，我们把 CDP 出站口锁死在零 `Runtime.*`、零注入。这篇聊“先像人”的另一半：**为什么 `sleep(random(500, 2000))` 依然写满了脚本味，以及 `src/human/` 怎么刻画人的运动和注意力节奏。**

## 为什么均匀随机 `sleep` 依然像机器

真人伸手点按钮或敲一句话时，时间分布从来不是平坦的白噪声。

手掌起步慢、中段最快、靠近目标时自然减速，遇到长距离移动偶尔还会冲过头一点再拉回来。打字时遇到 `th`、`er` 这类顺手组合会变快，到空格和标点会顿一下，偶尔还会按错隔壁键。操作之间，扫完一篇长文和瞥一眼登录框的停留时间完全不同，人的专注度也会在一整段会话里自然起伏。

在“正中心瞬移点击”前加一个均匀随机 `sleep`，上述任何一个统计形状都没改变——它只是造出了一个反应更慢的机器人。

动手写任何公式前，我们给 `src/human/` 定了两条架构铁律：

1. **彻底分离读操作与写操作：** 只读观测命令（`snapshot`、`get`、`screenshot`、`status`、`tab list`、`doctor`、`skills`）完全绕过拟人引擎，零延迟直出——没必要让 Agent 为了“看一眼页面”白白等待。交互命令（`open`、`click`、`dblclick`、`hover`、`fill`、`type`、`press`、`scroll`）则必须经过 `HumanEngine`。
2. **与 CDP 和网络零耦合：** `HumanEngine` 只依赖异步 `InputDriver` trait（`mouse_move`、`mouse_down`、`mouse_up`、`mouse_wheel`、`key_down`、`key_up`、`insert_text`、`sleep`）。单元测试可以零开销换入内存 `RecordingDriver` 配合 `--seed`（`StdRng::seed_from_u64`）做确定性回放，未来也能无缝接入 OS 级原生输入驱动。

<ArchifyDiagram
  name="human-pacing-pipeline"
  alt="L1 与 L2 拟人节奏处理流水线"
  caption="只读命令零延迟直出，导航命令触发阅读停留，交互命令依次通过视觉扫视、Minimum-Jerk 轨迹、敏感输入误触抑制、InputDriver 与三态 HMM 更新。"
/>

## L1 鼠标运动学（`src/human/motor.rs`）

### 记住上一次停留位置的连续光标

无状态 CLI 每次都从 `(0, 0)` 出发，等于每步都在瞬移。因为 `manual-browser` 为每个会话常驻守护进程，`HumanEngine` 会持续维护虚拟光标 `(x, y)`，仅在首次操作时通过 `ensure_cursor_initialized()` 落在视口 `[20%, 80%]` 区间内，之后每次移动都从上次松手的位置自然出发。

### 五阶 Minimum-Jerk 曲线与 Fitts 定律

在运动控制研究中，人手点对点移动高度接近“加加速度（Jerk）积分最小”的轨迹。`generate_minimum_jerk_segment()` 用五阶多项式刻画归一化进度：

<div class="formula-block">
  s(τ) = 10τ<sup>3</sup> − 15τ<sup>4</sup> + 6τ<sup>5</sup>, &nbsp; τ ∈ [0, 1]
</div>

哪怕在直线上，`s(τ)` 也自带钟形速度曲线（起步加速、中段三分之一处达到峰值速度、临近终点平滑减速）。在此基础上再叠加两处克制的不完美：

- 垂直于起止连线的轻度二次弧度（`4 · s · (1 − s) · arc_mag`），幅值取距离的 `3–10%`。
- 向终点线性衰减的手部微颤（`±0.4–1.2 px` 乘以 `1 − τ`），终点处精确归零，不会因为抖动而点偏。

总移动时长由 **Fitts 定律**给出，并乘以节奏系数与当前注意力倍率：

<div class="formula-block">
  T = (80 + 115 · log<sub>2</sub>(1 + D / max(W, 12))) · k<sub>pace</sub> · k<sub>attention</sub> &nbsp;ms
</div>

轨迹按每步约 `10–16 ms`（约 `60–100 Hz`）采样分发，单段至少 4 个采样点。

### 过冲修正、截断高斯落点与独立按压

- **长距离过冲与回正：** 当 `D > 180 px` 时，会按预设概率（`4%` / `10%` / `14%`）越过目标 `4–11%`（带 `±2%` 横向偏移），停顿 `40–100 ms`，再补一段短距离 Minimum-Jerk 修正曲线落回目标。
- **告别几何中心：** 落点采样自二维截断高斯分布（`σ_x = W / 6`、`σ_y = H / 6`），钳制在可见裁剪包围盒的 `[15%, 85%]` 安全区域内，并对 `1×1 px` 等极小元素做安全兜底不崩溃。
- **真实按下时长：** `mousedown` 与 `mouseup` 分开下发，中间保留 `45–170 ms` 按压停留（`dblclick` 还会插入 `60–140 ms` 双击间隔再发 `clickCount: 2`）。

## L1 键盘与滚轮细节（`src/human/typing.rs`、`src/human/cdp_driver.rs`）

### 右偏的对数正态击键间隔

人的按键间隔呈典型的右偏分布：大部分字符敲得利落，少数停顿拉出长尾。`inter_key_delay()` 从 `LogNormal(ln(median), 0.35)` 采样（限制在预设中位数的 `[0.4×, 3.2×]` 且不低于 `15 ms`），再按字符上下文加权：

- **常见英文双字母组合**（`th`、`he`、`in`、`er`、`an`、`re`、`on`、`at`、`en`、`nd`）：`0.78×`
- **空格：** `1.20×`
- **数字、大写字母与标点：** `1.35×–1.60×`

单次按键的 `rawKeyDown` 与 `keyUp` 之间保持 `35–95 ms` 按住时间。

### QWERTY 邻键误触（以及什么时候必须关闭）

输入 ASCII 字母时，`type_text()` 会按概率触发美式 QWERTY 键盘上的真实相邻键误触（`qwerty_neighbor`，保留大小写），停顿 `160–320 ms` 模拟“发现打错了”，按 `Backspace` 删除，再停顿 `70–150 ms` 补回正确字符。

当然，在密码框或金额数字框里故意打错字既烦人又可能触发异常校验。输入前，`src/snapshot/guard.rs` 会通过 `DOM.describeNode` 校验实时控件类型，在 `password`、`number`、`email`、`url`、`tel`、`date` 及 `spinbutton` 上**自动抑制误触**。

遇到中日韩或 Emoji 等非 ASCII 字符段时，引擎会把连续区间切分为 `1–4` 个 Unicode 字符的组合片段，经由 `Input.insertText` 下发，并在段间插入 `180–450 ms` 输入法候选停顿，保证多语言输入完整无损。

### 踩到真实 Chrome 的两个平台怪癖

把运动学引擎接到真实浏览器后，`CdpInputDriver` 专门兜住了两个 macOS/Chromium 细节：

1. **macOS 会忽略纯按键事件形式的 `Meta` 编辑快捷键：** 只发 `Meta+a` 的 `rawKeyDown`/`keyUp`，Chrome 往往不会全选文本。因此在 macOS 上，`CdpInputDriver` 会给 `rawKeyDown` 附加显式 CDP `"commands"`（`selectAll`、`copy`、`paste`、`cut`、`undo`、`redo`、`moveToEndOfDocument`、`moveToBeginningOfDocument`），确保 `fill`（全选 + 退格 + 输入）与 `type`（移至末尾 + 追加）跨平台行为一致。
2. **后台窗口会挂起 `BeginMainFrame`：** 在 macOS 上，如果 Chrome 窗口最小化或落在其他桌面空间，`mouseMoved` / `mouseWheel` 的 `Input.dispatchMouseEvent` 可能无限卡死。驱动设置了 `2 s` 超时，触发后会先发 `Page.bringToFront` 等待 `150 ms` 并重试一次，仍超时则返回明确的 `connect_timeout` 提示。

### 脉冲式滚轮

滚动命令（单次上限 `100,000 px`）不会一次性甩出 `900 px`，而是由 `plan_scroll_pulses()` 拆成多组 `2–4` 次滚轮脉冲（每次 `80–180 px`，组内间隔 `45–120 ms`，组间停顿 `250–650 ms`）。超过 `600 px` 的长滚动还有 `10%` 概率在停顿 `180–380 ms` 后小幅回滚 `30–90 px`，就像人眼扫过头时顺手往回拨半行。

## L2 认知节奏与三态注意力 HMM（`src/human/cognitive.rs`）

L1 管“动作怎么发出去”，L2 管“动作之间等多久”。

<ArchifyDiagram
  name="attention-hmm-lifecycle"
  alt="注意力 HMM 状态机"
  caption="每次写操作结束后推进的三态注意力马尔可夫链：brisk 禁用 Idle，natural 与 careful 仅注入单次有界停顿后立即切回 Browsing 或 Focused。"
/>

### 内容感知阅读停留

在 `open` 之后（以及按 `0.5×` 缩放后的 `back`、`forward`、`reload` 之后），`manual-browser` 直接调用 `count_readable_words()`（`src/snapshot/tree.rs`）从无障碍树统计可读词数：拉丁词数加上按 `ceil(cjk_chars / 1.8)` 折算的 CJK 字符数。再除以随机采样的 `260–420 WPM` 阅读速度，乘以节奏与注意力倍率，并钳制到预设区间内（`0.2–1.0 s` / `0.6–3.5 s` / `1.2–6.0 s`）。

### 点击前视觉扫视与确认犹豫

移动距离超过 `200 px` 时，`natural`（`30%`）和 `careful`（`40%`）会按概率先滑向附近 `20–280 px` 范围内的邻近锚点（`find_nearby_scan_hint()`），停留 `80–200 ms`，再移回目标按钮犹豫 `60–600 ms` 后按下。

### 不会连锁卡死的三态注意力 HMM

每次交互结束后，`step_attention()` 会推进状态机：

- **`Focused`（`0.85×` 延迟）：** `75%` 保持 `Focused`，`22%` → `Browsing`，`3%` → `Idle`（`brisk` 下并入 `Browsing`）。
- **`Browsing`（`1.15×` 延迟）：** `30%` → `Focused`，`60%` 保持 `Browsing`，`10%` → `Idle`（`brisk` 下并入 `Browsing`）。
- **`Idle`：** 只注入**一次**有界走神停顿（`natural` 为 `2.0–5.0 s`，`careful` 为 `4.0–9.0 s`），随即强制转移离开（`55%` → `Browsing`，`45%` → `Focused`），绝不会出现连续命令接连陷入长停顿的情况。

## 预设参数、可复现性与边界

所有参数收口在三档预设里，且 **CLI 不提供跳过写操作人类节奏的参数**：

| 参数 | `brisk` | `natural`（默认） | `careful` |
| --- | --- | --- | --- |
| Fitts 耗时缩放 | `0.65×` | `1.00×` | `1.35×` |
| 过冲概率（`D > 180 px`） | `4%` | `10%` | `14%` |
| 点击按住时长（`down → up`） | `45–95 ms` | `60–140 ms` | `85–170 ms` |
| 按键间隔中位数 | `55 ms` | `95 ms` | `135 ms` |
| QWERTY 误触率 | `0.5%` | `2.0%` | `2.5%` |
| 视觉扫视概率（`D > 200 px`） | `0%` | `30%` | `40%` |
| 点击前犹豫 | `60–150 ms` | `150–400 ms` | `250–600 ms` |
| 阅读停留区间 | `0.2–1.0 s` | `0.6–3.5 s` | `1.2–6.0 s` |
| `Idle` 停顿区间 | 禁用 | `2.0–5.0 s` | `4.0–9.0 s` |

启用站点预设时，节奏优先级为 `--pace` > `--explore`（`careful`）> `preset.default_pace` > `natural`。需要做确定性测试复现时，建会话传入 `--seed <u64>` 即可锁定整条随机序列——光标起点、轨迹弧度、误触位置和注意力跳转完全一致。

同样要坦诚说明边界：L1/L2 并未宣称实现了 L3 会话级长期行为熵（比如跨小时的访问规律），也不能替代面向特定站点的显式频次上限。跨命令、跨进程的写入预算和冷却控制，由声明式的 [站点预设](/zh/guide/site-presets) 专门负责。

## 继续阅读本系列

- **第 1 篇：** [为什么我做了 manual-browser：当 AI Agent 撞上人机风控](/zh/blog/why-manual-browser)
- **第 2 篇：** [洁净 CDP 边界：为什么死守零 Runtime.enable 与零注入](/zh/blog/clean-cdp-boundary)
- **第 3 篇（当前阅读）：** *用代码刻画人的手与脑：L1 运动学与 L2 注意力状态机*
- **第 4 篇：** [接入本地 Chrome 144+、自有标签页隔离与跨域 OOPIF](/zh/blog/chrome-profiles-and-oopif)

完整参数表与命令行说明请参阅 [拟人节奏引擎](/zh/guide/human-pacing) 和 [CLI 命令与错误码](/zh/reference/cli)。
