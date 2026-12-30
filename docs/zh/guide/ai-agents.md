---
description: 面向 AI Agent 的浏览器操作闭环：内置版本同步技能、跨 iframe 稳定 @eN 快照、--delta 差异、离屏 PNG 标注与 --json 错误恢复。
---

# AI Agent 工作流

`manual-browser` 专为工具调用型 AI Agent 打造：提供紧凑无障碍快照、跨 iframe 稳定 `@eN` 引用、结构化 `--json` 响应以及随二进制版本同步内嵌的 Skill 文档。

---

## 内置 Agent Skills

直接通过 CLI 读取内嵌工作流说明：

```bash
manual-browser skills list
manual-browser skills get core
manual-browser skills get preset-author
```

使用 `skills get core`（编写或调整声明式站点预设时配合 `skills get preset-author`）可确保 Agent 提示词中的命令、参数与错误码与当前安装的二进制版本完全一致。

---

## 推荐工作流循环

<ArchifyDiagram
  name="ai-agent-loop"
  alt="AI Agent 浏览器操作闭环"
  caption="覆盖导航、零延迟快照、站点预设交接与限流检查、可选离屏标注截图、受保护拟人交互、增量差异观察与结构化错误恢复的完整闭环。"
  eager
/>

1. **导航：** `manual-browser --json open <url>`
2. **观察：** `manual-browser --json snapshot -i`
3. **操作：** `manual-browser --json click @e1` 或 `manual-browser --json fill @e2 "query"`
4. **增量复查：** `manual-browser --json snapshot -i --delta`

### 为什么使用 `snapshot -i --delta`？

- `-i`（`--interactive`）仅保留可交互角色（`button`、`link`、`textbox`、`searchbox`、`combobox`、`checkbox`、`radio`、`switch`、`tab`、`menuitem`、`option`、`slider`、`spinbutton`）与必要的结构化上下文节点（`heading`、`navigation`、`main`、`form`、`dialog`、`alertdialog`、`region`、`banner`、`contentinfo`、`complementary`、`iframe`）。
- `@eN` 引用在同一次顶层导航周期内按 `(session_id, frame_id, backend_dom_node_id)` **稳定分配**：已存在节点保持原有 `@eN`，新增节点顺延分配新编号，移除节点的编号不会在同一文档周期内被复用。
- `--delta` 仅返回与上一次快照之间的行级差异，显著降低 Agent 上下文占用。

---

## 跨域 Iframe（OOPIF）统一交互

`manual-browser` 会自动附加跨域 `<iframe>` 目标（`Target.setAutoAttach { flatten: true }`），并通过 `DOM.getFrameOwner` 与 `DOM.getBoxModel` 计算逐层偏移与裁剪区域，将子帧无障碍树直接拼接在 `[iframe url="..."]` 节点之下。

Agent 可以直接使用统一的 `@eN`（如 `click @e12`、`fill @e13 "..."`）操作跨域 iframe 内的元素，无需手动切换 frame 上下文。关于坐标换算与两阶段命中校验的底层实现，请参阅 [系统架构与洁净 CDP](/zh/reference/architecture#跨域-oopif-与两阶段动作前守卫-src-snapshot)。

---

## 零 DOM 注入离屏标注截图

当需要视觉信息辅助决策或排查遮挡时：

```bash
manual-browser --json screenshot --annotate
```

- 通过 `Page.captureScreenshot` 采集原始 PNG。
- 绘制前会刷新实时元素包围盒、文档滚动偏移以及宽页 DPR，随后在 Rust 内存缓冲区中直接解码并用内置点阵像素字体绘制 `@eN` 边框与标签——**不向网页注入任何 CSS 或 DOM 节点**。
- 省略 `[path]` 时，默认保存到 `$MANUAL_BROWSER_HOME/screenshots/<session>-<timestamp>.png`，并在 `--json` 模式下返回 `{ "path", "width", "height", "annotated" }`，避免在上下文中输出冗长的 base64 字符串。

---

## 站点预设与人工交接

在已授权 Web 应用上执行重复工作流时，可通过 `--preset <name>` 显式绑定或按主机名自动匹配 [站点预设](/zh/guide/site-presets)：

- 当包含 `guide.md` 的预设首次附着时，`meta.preset_guide_hint: true` 会提示运行 `manual-browser preset guide <name>`（留意超过 90 天的 `stale_warning` 提示）。
- 发现与复用社区预设（仅支持 GitHub 源 Registry 与 `github:` 直装）时，可通过 `preset search` 查找、先 `preset install <spec> --dry-run` 经用户确认再传 `--yes` 安装、用 `preset verify <name> --live` 校验规则命中，并通过 `preset report` 反馈失效。
- **`handoff_required`：** 当前存在登录、双因素验证、结账或人工验证关卡（含跨域 OOPIF 内部）。请提示用户在 Chrome 中亲自完成并确认后，再执行 `manual-browser preset resume`。
- **`preset_rate_limited`：** 请遵循 `error.details.retry_after_ms`（或会话上限提示）等待后再重试。
- **`preset_blocked`：** 目标 URL、域名或操作被当前预设策略拒绝。

---

## 动作前漂移/遮挡校验与错误恢复

每次执行 `@ref` 交互（`click`、`dblclick`、`hover`、`fill`、`type`）前，都会重新查询 `DOM.getBoxModel` 并执行两阶段 `DOM.getNodeForLocation` 命中测试：

- **`stale_ref` / `unknown_ref`：** 元素已卸载、不可见或移出所属 iframe 裁剪区域。重新执行 `snapshot -i` 即可刷新引用。
- **`occluded`：** 其他元素（例如弹窗或 Cookie 横幅）遮挡了目标的所有采样点。可通过 `snapshot -i` 或 `screenshot --annotate` 查看遮挡元素并关闭后再重试。
- **`tab_gone`：** 已锁定的标签页被外部关闭。使用 `tab new`、`tab use <ownedId>` 或 `close` 恢复。
- **`session_config_mismatch`：** 运行中的会话绑定了不同的连接模式或 `--seed`。请更换 `--session` 或先运行 `close`。

完整错误码与退出码列表请参阅 [CLI 命令与错误码](/zh/reference/cli#错误码与退出码)；拟人节奏对操作耗时的影响请参阅 [拟人节奏引擎](/zh/guide/human-pacing)。

### `--json` 返回格式

成功响应：

```json
{
  "ok": true,
  "data": { "ref_id": "@e1", "x": 412.4, "y": 218.7 },
  "meta": {
    "session": "default",
    "target_id": "A1B2C3...",
    "pace": "natural",
    "attention_state": "focused",
    "elapsed_ms": 842
  }
}
```

错误响应：

```json
{
  "ok": false,
  "error": {
    "code": "occluded",
    "message": "target element is covered by another element",
    "hint": "Inspect `snapshot -i` or `screenshot --annotate`, dismiss the overlay, and retry."
  },
  "meta": {
    "session": "default",
    "target_id": "A1B2C3...",
    "pace": "natural",
    "attention_state": "focused",
    "elapsed_ms": 48
  }
}
```

启用站点预设或探索记录时，`meta` 还会按需包含可选字段（未启用时省略）：`preset`、`preset_binding`（`"explicit"` 或 `"auto"`）、`preset_guide_hint`、`handoff_required`、`exploring` 与 `warnings`（例如 `preset_invalid_skipped`）。
