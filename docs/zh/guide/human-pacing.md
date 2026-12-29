---
description: L1 运动学（Minimum-Jerk 轨迹、Fitts 定律、对数正态打字、脉冲滚轮）与 L2 认知节奏（阅读停留、三态注意力 HMM）。
---

# 拟人节奏引擎

`manual-browser` 将 L1 运动学与 L2 认知节奏引擎封装在独立模块 `src/human/` 中，不依赖任何网络或 CDP 实现。所有写入与交互命令都必须经过 `InputDriver` 执行拟人调度，而只读命令（`snapshot`、`get`、`screenshot`、`status`、`tab list`、`doctor`、`skills`）则零延迟执行。

---

## 节奏预设（`--pace`）

`--pace` 在单个 `--session` 内保持粘性，新建会话默认使用 `natural`：

| 参数 | `brisk` | `natural`（默认） | `careful` |
| --- | --- | --- | --- |
| 鼠标 Fitts 耗时缩放 | `0.65x` | `1.00x` | `1.35x` |
| 长距离过冲概率（`D > 180px`） | `4%` | `10%` | `14%` |
| 点击按住时长（`mousedown -> mouseup`） | `45–95 ms` | `60–140 ms` | `85–170 ms` |
| 按键间隔中位数 | `55 ms` | `95 ms` | `135 ms` |
| 相邻键误触率 | `0.5%` | `2.0%` | `2.5%` |
| 点击前确认停顿 | `60–150 ms` | `150–400 ms` | `250–600 ms` |
| 页面阅读停留范围 | `0.2–1.0 s` | `0.6–3.5 s` | `1.2–6.0 s` |
| `Idle` 状态停顿范围 | 禁用（`0 s`） | `2.0–5.0 s` | `4.0–9.0 s` |

CLI 不提供跳过人类节奏的参数。如需在测试中复现轨迹与随机序列，可在创建会话时传入 `--seed <u64>`。

<ArchifyDiagram
  name="human-pacing-pipeline"
  alt="L1 与 L2 拟人节奏处理流水线"
  caption="只读命令零延迟直出，导航命令触发阅读停留，交互命令经视觉扫视、Minimum-Jerk 轨迹、敏感输入误触抑制、InputDriver 与三态 HMM 更新后返回结果。"
  eager
/>

---

## L1：运动学与键鼠输入

### 连续虚拟光标与 Minimum-Jerk 轨迹

守护进程为每个会话持久保存虚拟光标坐标 `(x, y)`（首次操作时在视口 `[20%, 80%]` 范围内初始化），后续命令始终从上一次停留位置自然移动，不会从 `(0, 0)` 瞬移。

鼠标轨迹采用五阶 Minimum-Jerk 曲线：

<div class="formula-block">
  s(τ) = 10τ<sup>3</sup> − 15τ<sup>4</sup> + 6τ<sup>5</sup>, &nbsp; τ ∈ [0, 1]
</div>

- 叠加垂直于连线的轻度二次弧度偏移（距离的 `3–10%`）以及向终点衰减的手部微颤噪声（`±0.4–1.2 px`）。
- 移动总时长依据 **Fitts 定律**，并乘以节奏系数与注意力状态倍率：

<div class="formula-block">
  T = (80 + 115 · log<sub>2</sub>(1 + D / max(W, 12))) · k<sub>pace</sub> · k<sub>attention</sub> &nbsp;ms
</div>

- 以约 `60–100 Hz`（每步 `10–16 ms`）采样分发。
- **过冲与回正：** 当移动距离 `D > 180 px` 时，会按预设概率向目标后方过冲 `4–11%`，短暂停顿 `40–100 ms` 后再执行一次短距离 Minimum-Jerk 修正移回目标内。

### 目标点采样与点击细节

- 在元素可见裁剪包围盒的 `[15%, 85%]` 安全区域内使用二维截断高斯分布（σ<sub>x</sub> = W / 6, σ<sub>y</sub> = H / 6）采样落点。
- `mousedown` 与 `mouseup` 分开下发，中间保留真实按压停留（`45–170 ms`）。

### 对数正态打字、QWERTY 误触与中文分段输入

- **按键间隔：** 采样自 `LogNormal(ln(median), 0.35)`，并根据上下文加权：
  - 常见英文双字母组合（`th`、`he`、`in`、`er`、`an`、`re`、`on`、`at`、`en`、`nd`）：`0.78x`
  - 空格分界：`1.20x`
  - 数字、大写字母及标点：`1.35x–1.60x`
- **单键按住时间：** `keyDown` 与 `keyUp` 之间保持 `35–95 ms`。
- **QWERTY 邻键误触纠错：** 对 ASCII 字母按概率触发邻键误输入 -> 停顿 `160–320 ms` -> 按 `Backspace` -> 停顿 `70–150 ms` -> 补输正确字符。对于 `password`、`number`、`email`、`url`、`tel`、`date` 输入框，引擎会自动抑制误触模拟。
- **非 ASCII / 中日韩文本：** 连续非 ASCII 字符段会拆分为 1–4 字符的组合片段，通过 `Input.insertText` 配合 `180–450 ms` 输入法候选停顿下发，保证多语言文本完整无损。
- **`fill` 与 `type` 语义：** `fill` 会先点击聚焦、全选（macOS 为 `Meta+a`，其他平台为 `Control+a`）、按 `Backspace` 清空后再拟人输入；`type` 会先点击聚焦、将光标移至末尾再追加输入，不清空原内容。在 macOS 上，`Meta` 编辑快捷键会自动映射为显式 CDP 编辑命令（`selectAll`、`copy`、`paste`、`cut`、`undo`、`redo`、`moveToEndOfDocument`、`moveToBeginningOfDocument`）。

### 脉冲式滚轮

`scroll <方向> [px]`（默认 `500 px`，校验范围 `0–100,000 px`）会将总滚动距离拆分为多组 `2–4` 次滚轮脉冲（每次 `80–180 px`，组内间隔 `45–120 ms`，组间停顿 `250–650 ms`）；当总滚动距离超过 `600 px` 时，有 `10%` 概率触发小幅反向回滚调整（`30–90 px`）。

---

## L2：认知节奏与注意力 HMM

<ArchifyDiagram
  name="attention-hmm-lifecycle"
  alt="注意力 HMM 状态机"
  caption="每次动作结束后执行的三态注意力转移：brisk 禁用走神并入 Browsing，natural/careful 仅触发单次有界停顿后立即切回 Browsing 或 Focused。"
/>

- **内容感知阅读停留：** 在 `open`（以及按比例缩放后的 `back`、`forward`、`reload`）之后，引擎直接从无障碍树统计视口可读词数（拉丁词数加上按 `字符数 / 1.8` 折算的 CJK 字符），按 `260–420 WPM` 的阅读速度与当前节奏/注意力倍率计算停留时长，并钳制在预设区间内（`0.2–1.0 s` / `0.6–3.5 s` / `1.2–6.0 s`）。
- **点击前视觉扫视与犹豫：** 在 `natural`（`30%` 概率）和 `careful`（`40%` 概率）下，长距离（`> 200 px`）点击前光标可能短暂掠过附近标题或中性锚点，再落入目标并停顿确认。
- **三态注意力 HMM：**
  - `Focused`（`0.85x` 延迟倍率）：`75%` 保持 `Focused`，`22%` 转为 `Browsing`，`3%` 转为 `Idle`（`brisk` 模式下转为 `Browsing`）。
  - `Browsing`（`1.15x` 延迟倍率）：`30%` 转为 `Focused`，`60%` 保持 `Browsing`，`10%` 转为 `Idle`（`brisk` 模式下转为 `Browsing`）。
  - `Idle`：注入一次有界走神停顿（`natural` 为 `2.0–5.0 s`，`careful` 为 `4.0–9.0 s`），随后立即转移（`55%` -> `Browsing`，`45%` -> `Focused`），避免连续命令反复停滞。

---

## 相关文档

- [系统架构与洁净 CDP](/zh/reference/architecture) —— `HumanEngine` 与 `CdpInputDriver` 的解耦边界及遮挡/最小化恢复机制。
- [CLI 命令与错误码](/zh/reference/cli) —— `--pace`、`--seed`、`scroll`、`fill` 与 `type` 参数参考。
