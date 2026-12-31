# 更新日志

本文件记录 `manual-browser` 的全部重要变更。

[English](./CHANGELOG.md)

## [v0.3.0] - 2026-12-31

> 在外部 Chrome 模式下跨会话与标签页共享单一独立窗口（默认后台静默、仅卡顿唤醒且支持 `--focus` 显式置前），新增自适应长文本输入/等待超时与探索日志多状态离线规则校验（`preset verify --from-session`），修复 Windows Debug 模式 CLI 栈溢出与项目预设向上遍历隔离问题，并将文档站迁移至 Cloudflare Workers 静态托管。

### 新功能

- **daemon：** 在外部 Chrome 模式下通过 `$MANUAL_BROWSER_HOME/state/external-windows.json`（以 `sha256(ws_url)` 为键）跨 `tab new`、多会话与 `close --keep-tab` 重启共享同一个独立窗口，使用 `Browser.getWindowForTarget` 校验归属以保护个人窗口，在 `status` 中输出 `window_id`，为 `tab new`/`tab use` 新增 `--focus` 选项，并将 `Page.bringToFront` 唤醒限制为仅在输入或截图真正卡顿超时时单命令最多触发一次 ([37dd69a](https://github.com/litingyes/manual-browser/commit/37dd69a7ef9b49bdfdca256bec624ed5e18459ae))
- **cli：** 未显式传入 `--timeout` 时，根据推断的会话节奏为长文本拟人 `fill`/`type`（上限 `600000ms`）以及更长的 `wait <ms>` 自动延长默认命令超时，并在守护进程超时错误中提供防重复输入/操作的恢复建议 ([8fec931](https://github.com/litingyes/manual-browser/commit/8fec931440410f693d723822706dc649f4a1a3b0))
- **preset：** 新增探索日志多状态离线规则审计（`preset verify <name> --from-session <session>`），增强 `preset verify --live` 输出以展示命中样例元素、URL/文本信号、警告与提示，并在无障碍地标提取中优先保留浮层弹窗与菜单角色（`dialog`、`menuitem`、`menuitemradio`、`menuitemcheckbox`） ([8fec931](https://github.com/litingyes/manual-browser/commit/8fec931440410f693d723822706dc649f4a1a3b0))

### 问题修复

- **cli：** 拆分 Clap 子命令 `Args` 结构体，避免在 Windows Debug 1 MiB 默认线程栈下发生栈溢出 ([a96dba8](https://github.com/litingyes/manual-browser/commit/a96dba8a73285e569a3539ea1fc254bdf2237c41))
- **preset：** 在 `MANUAL_BROWSER_HOME` 被自定义覆盖时，项目级预设向上遍历仍排除系统用户默认的 `~/.manual-browser/presets` 目录 ([ea7bdc5](https://github.com/litingyes/manual-browser/commit/ea7bdc56a69e03999d66a7ec44ba64999a918da7))

### 文档更新

- **daemon：** 补充单一共享独立窗口行为、仅卡顿唤醒机制与 `--focus` 参数说明，并刷新中英双语 Archify 系统架构与会话生命周期图 ([2997a4a](https://github.com/litingyes/manual-browser/commit/2997a4a9d6cb9a44902755f30e80fa9868c4be72))

### 维护与 CI

- **docs：** 新增 Cloudflare Workers 静态资源配置（`wrangler.jsonc` 与 `docs/public/_headers`） ([3adadda](https://github.com/litingyes/manual-browser/commit/3adadda77ff149654738e39edae15024854822bb))
- **docs：** 将旧版 `vercel.app` 域名重定向至 Cloudflare Workers，并同步更新文档、`README` 与发布 Skill 中的站点链接 ([b926949](https://github.com/litingyes/manual-browser/commit/b9269495a1b33d71b951238d2104a2f8dba7c950))

**完整变更对比**：https://github.com/litingyes/manual-browser/compare/v0.2.0...v0.3.0

## [v0.2.0] - 2026-12-30

> 推出声明式站点预设（Site Presets：`preset.toml` + `guide.md` + 可选 `meta.toml`），提供跨帧人工交接锁、跨进程滚动写入预算、隐私安全的探索采集与实时规则校验工具链，以及基于 GitHub 的社区 Registry 与 `github:` 直装 CLI，并同步上线 Gentle Drift 品牌视觉与中英双语工程博客。

### 新功能

- **preset：** 新增声明式 `preset.toml` 模式校验、规范 URL 匹配器以及 `preset_invalid`/`preset_blocked`/`preset_rate_limited`/`handoff_required` 错误码 ([622e7ca](https://github.com/litingyes/manual-browser/commit/622e7ca8fa656b4d67c0aadb2be5a1288c9d5c97))
- **preset：** 实现项目级与用户级预设自动发现、优先级覆盖、主机名自动匹配与热重载 ([39e5d84](https://github.com/litingyes/manual-browser/commit/39e5d843e14dab8efbb67a879e4a166f633c9569))
- **preset：** 新增基于 `flock` 文件锁的跨进程滚动写入预算与 `[[action_rules]]` 冷却账本 ([062db8c](https://github.com/litingyes/manual-browser/commit/062db8cf24a310f56da7e2777f8858a028ca0c5a))
- **preset：** 实现纯函数 `PresetSessionState` 策略引擎与人工交接状态机 ([79296f3](https://github.com/litingyes/manual-browser/commit/79296f33951fea6db28f0f19b9c7f4d9953e28aa))
- **preset：** 新增隐私安全的 `--explore` 探索日志记录与初始预设生成器（`preset draft`） ([a30b530](https://github.com/litingyes/manual-browser/commit/a30b5308ec17109fd55c050a8b47911309405b2c))
- **snapshot：** 新增跨帧 OOPIF 人工交接信号采集与焦点无障碍节点采集器 ([0997d80](https://github.com/litingyes/manual-browser/commit/0997d801da26b2bda1456a28f9e00bde50e0eb88))
- **daemon：** 集成站点预设护栏、人工交接暂停/恢复锁与探索日志记录器 ([571fcdc](https://github.com/litingyes/manual-browser/commit/571fcdc89297f5c892810ec8e366f237feb3cf58))
- **cli：** 新增 `--preset`、`--explore`、核心 `preset` 子命令（`list`/`show`/`guide`/`init`/`validate`/`resume`/`draft`/`explore`）及内置 `preset-author` Skill ([ac18a05](https://github.com/litingyes/manual-browser/commit/ac18a0577e0c6409dac814318ed966f6a0153837))
- **preset：** 新增 `registry_error`、零 OpenSSL 依赖的 `reqwest`（`rustls-tls`）与 `sha2`、`meta.toml` v1 协议（含 90 天过期提示）及原子 `0600` `.source.json` 来源元数据 ([3a054d7](https://github.com/litingyes/manual-browser/commit/3a054d7b518d8ce10f49ff2e5d6a2323a2976bde))
- **preset：** 新增隐私、密钥/令牌、不可见与双向控制字符、`curl|sh` 管道及提示词注入静态安全检查器与上报备注脱敏 ([86b0aad](https://github.com/litingyes/manual-browser/commit/86b0aade0f92adb41b3dff7002080c0e9c022118))
- **preset：** 新增预设包校验器（`verify_preset_dir`）、符号链接/文件白名单/体积上限守卫、五节指南结构检查与实时规则审计器 ([572b852](https://github.com/litingyes/manual-browser/commit/572b8529edaac3f3acaa5429b06b7c6f5a0447d1))
- **preset：** 升级探索日志 v2，支持递增序号、`Capture`/`Wait` 事件、地标差异对比、连续滚动折叠与带 `--with-meta` 的五节草稿生成 ([934998b](https://github.com/litingyes/manual-browser/commit/934998bf4af8c7967de586ad3796cba1a891445a))
- **daemon：** 新增只读纯 CDP 无障碍快照采集、交接期间安全执行的 `preset explore capture`、`wait` 信号记录与 `preset verify --live` ([f01cd70](https://github.com/litingyes/manual-browser/commit/f01cd7000724c51850fbb3cb3d32d5857f06b8b0))
- **preset：** 新增基于 GitHub 的社区 Registry v1 客户端与 `github:` 直装器，内置 SHA-256 校验、`min_cli_version` 门控、安全 lint 门控与原子回滚 ([4268c05](https://github.com/litingyes/manual-browser/commit/4268c05037ebb899403629fb65ce1c6a8d478467))
- **cli：** 新增 `preset explore capture`、`preset verify [--live] [--strict]`、`preset search`、`preset install`、`preset update`、`preset remove` 与 `preset report` 及非 TTY 确认门控 ([b6523c5](https://github.com/litingyes/manual-browser/commit/b6523c51c37fe57005484765c4aecb5884e4cd31))
- **brand：** 新增 Gentle Drift 项目 Logo、自适应浅/深色 SVG 与 PNG 品牌套件、Favicon 及文档站/README 品牌标识 ([e6fafb4](https://github.com/litingyes/manual-browser/commit/e6fafb4d286cee5de7fe72c24f9728206d00557b))
- **docs：** 在文档首页嵌入中英双语宣传视频展示并启用 Vercel `cleanUrls` ([2e75935](https://github.com/litingyes/manual-browser/commit/2e759352bbc3cb8fcd7b94c35bc713991e8600cc))
- **docs：** 基于 VitePress `createContentLoader`、`BlogIndex` 与 `BlogLayout` 上线中英双语博客栏目 ([50eab7f](https://github.com/litingyes/manual-browser/commit/50eab7f0a38538cd240e2bc7e36ea1e6f35cc4ca))

### 问题修复

- **preset：** 稳定创建前 Profile 作用域哈希并补充真实 `flock` 并发竞争测试 ([6920510](https://github.com/litingyes/manual-browser/commit/69205100f2efa1d252e942d1d735b135023454f7))
- **preset：** 在预设热重载时保留滚动账本历史并返回最长的生效重试等待时长 ([efdf2ca](https://github.com/litingyes/manual-browser/commit/efdf2cae02f801095a6edff90eb5d449cd1ae6c8))
- **preset：** 剥离探索日志 `host` 与 `path_pattern` 字段中的控制字符 ([a4ba77b](https://github.com/litingyes/manual-browser/commit/a4ba77b7455589b6ebb8d4499d849091ec3d95ee))
- **daemon：** 加固人工交接门控拦截、跨实时标签页的恢复校验以及导航前 URL 规则检查 ([91a2c05](https://github.com/litingyes/manual-browser/commit/91a2c0570559f1c79812aaac66e56515f0b9f650))
- **cli：** 确保 `status` 与只读 `preset` 查询完全无副作用，不拉起 Chrome 或守护进程 ([48d3531](https://github.com/litingyes/manual-browser/commit/48d35314f015c33451e004bb376d3610e3249e25))
- **preset：** 修复预设匹配、策略执行与人工交接恢复中的边界条件问题 ([9fe3aa5](https://github.com/litingyes/manual-browser/commit/9fe3aa5504e647833652e9f795d81dbdad7e8ea3))
- **blog：** 将博客首页加宽为两列紧凑卡片并搭配吸顶系列导航栏，修复整卡链接覆盖区域、卡片摘要行数截断以及 `#doc-before`/`#doc-after` 文章页眉页脚样式选择器 ([30cfdd4](https://github.com/litingyes/manual-browser/commit/30cfdd47baef717f197523eacaa97574605d7727))

### 文档更新

- 新增 `AGENTS.md` 架构图新鲜度规范、SVG 骨架屏加载器并重组文档导航结构 ([7d80240](https://github.com/litingyes/manual-browser/commit/7d80240ea97f4dcc8db291ad9f29ae9e754b0dd1))
- **preset：** 新增中英双语站点预设指南、CLI 参考文档并刷新 Archify 架构图 ([b7f0e56](https://github.com/litingyes/manual-browser/commit/b7f0e567642e1951937e6dff3543dd55d19709d2))
- **preset：** 将文档中不存在的 `preset status` 替换为 `preset show` ([0989852](https://github.com/litingyes/manual-browser/commit/0989852b3559c3bb5d2df72b20e137467bf358bd))
- **blog：** 发布四篇中英双语架构与工程实践系列博文中的其余三篇 ([2ff6617](https://github.com/litingyes/manual-browser/commit/2ff66174ae83535b4dc31800a46ae4fe55c6ad14))
- **skills：** 更新内置 `core` 与 `preset-author` Skill 以覆盖采集、校验与社区 Registry CLI 工作流 ([ccb6503](https://github.com/litingyes/manual-browser/commit/ccb65039e4b6186c7f7e9e60a1a41332afc57baf))
- **preset：** 更新中英双语站点预设指南、CLI 参考、架构文档并刷新 Archify 架构图 ([647d0b4](https://github.com/litingyes/manual-browser/commit/647d0b49cbb5bcbf8841fa1f9e63ba1ff07d52ed))

### 维护与 CI

- **docs：** 移除 GitHub Pages 工作流与路径前缀以适配 Vercel 部署 ([7ef7f28](https://github.com/litingyes/manual-browser/commit/7ef7f284e5fbbf7d00c4a6ea1a08837f548701ea))
- **docs：** 让宣传视频组件随 VitePress 全局语言切换 ([7fd5d26](https://github.com/litingyes/manual-browser/commit/7fd5d2644bc42f301fcd5aabadcae3a817a0b7b6))
- 在 `.gitignore` 中忽略本地 `.worktrees` 目录 ([39a61e3](https://github.com/litingyes/manual-browser/commit/39a61e3950c147f5cce82512259042e1e3e8abb3))
- **preset：** 新增站点预设的 mock-CDP 守护进程与 CLI 集成测试套件 ([c3d07fc](https://github.com/litingyes/manual-browser/commit/c3d07fcc649c97f51585818b5224e05641fdf928))
- **preset：** 补充 `explicit_pace` 重启持久化校验并将事件等待改为轮询 ([e941e53](https://github.com/litingyes/manual-browser/commit/e941e53784aef4743fb046c393818ba6c00efc13))
- 统一 `rustfmt` 格式并清理 `clippy::bool_assert_comparison` 告警 ([f0a2ce5](https://github.com/litingyes/manual-browser/commit/f0a2ce5fcf42206afd591446513614252c0e47fa))

**完整变更对比**：https://github.com/litingyes/manual-browser/compare/v0.1.1...v0.2.0

## [v0.1.1] - 2026-12-29

> 真实 Chrome 可靠性补丁版本：集中修复 CDP 发现、跨域 OOPIF 嵌套、命中检测滚动偏移、被遮挡窗口输入恢复、页面导航 settle 与 `screenshot --annotate` 标注精度，并上线交互式中英双语更新日志页面及发布前置校验 Skill。

### 新功能

- **docs：** 新增中文 `CHANGELOG.zh-CN.md`、双语校验脚本以及交互式 VitePress 时间轴更新日志页面（支持搜索、类型与模块筛选、一键复制及可折叠维护变更） ([3eb3840](https://github.com/litingyes/manual-browser/commit/3eb3840c927bbfbc516b487720a51a134fb788bb))

### 问题修复

- **cdp：** 修复 `/json/version` 发现阶段对 HTTP/1.1 keep-alive `Content-Length` 响应的处理 ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **snapshot：** 在 `DOM.getNodeForLocation` 命中检测中计入按会话记录的滚动偏移 ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **snapshot：** 防止同级跨域 OOPIF 错误嵌套进同源 `iframe` 子树 ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **daemon：** 切换标签页和截图时主动激活目标标签页，并为 CDP 命令设置超时上限 ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **daemon：** 通过 `Page.bringToFront` 恢复窗口被遮挡或最小化时的 `mouseMoved` 与 `mouseWheel` 卡顿 ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **daemon：** 加速同文档（`#hash`/SPA）与 bfcache 导航的稳定判定 ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **snapshot：** 为 `screenshot --annotate` 刷新实时盒模型、文档滚动偏移与宽屏页面 DPR ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **snapshot：** 修复同源 `iframe` 无障碍查询、空输入框取值、已移除节点 `stale_ref` 校验及 `wait --text` ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **human：** 在 `type` 输入前先将光标移至末尾，并支持 macOS `Meta` 编辑快捷键 ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **launcher：** 对超长 Unix socket 路径进行哈希缩短以符合 `SUN_LEN` 限制，并消除启动错误竞态 ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **npm：** 在 `test-npm-shim.mjs` 中改为读取 `Cargo.toml` 版本号，移除硬编码的 `0.1.0` ([3eb3840](https://github.com/litingyes/manual-browser/commit/3eb3840c927bbfbc516b487720a51a134fb788bb))

### 文档更新

- 新增中英双语更新日志页面及 6 张双主题 Archify 交互式架构图，并嵌入文档与 `README` ([cd719bd](https://github.com/litingyes/manual-browser/commit/cd719bd63a852ad5f4e63bc1158d1c509c9056f6))

### 维护与 CI

- **skills：** 在 `.agents/skills/` 下内置 `releasing-manual-browser` 发布前置校验 Skill ([fbe6e2d](https://github.com/litingyes/manual-browser/commit/fbe6e2d5208229a9965a61b90dc6c16913dfbc02))
- **ci：** 强制校验双语更新日志一致性、通过 `--prefer-existing` 保留手工润色的 Release Notes，并在打包校验中排除 `.agents/` ([3eb3840](https://github.com/litingyes/manual-browser/commit/3eb3840c927bbfbc516b487720a51a134fb788bb))
- **docs：** 配置 GitHub Pages 文档站自动部署工作流 ([461cd9d](https://github.com/litingyes/manual-browser/commit/461cd9d611c41310475153fc6bd87a81f4920431))

**完整变更对比**：https://github.com/litingyes/manual-browser/compare/v0.1.0...v0.1.1

## [v0.1.0] - 2026-12-29

> `manual-browser` 首个正式版本：提供零 `Runtime` 洁净 CDP 客户端、持久化拟人节奏守护进程、支持跨域 OOPIF 的无障碍树快照、内置 Agent Skill 的 CLI 以及多平台 npm / crates.io 发布体系。

### 新功能

- **npm：** 新增 `manual-browser` 包装器、`@manual-browser` 各平台包清单与版本同步脚本 ([6c98d94](https://github.com/litingyes/manual-browser/commit/6c98d947f00350b3b78c76fc3106b80cbc2d237e))
- **cli：** 实现完整 CLI 命令、`doctor` 环境诊断、内置技能文档以及真实 Chrome 冒烟测试 ([2dece9f](https://github.com/litingyes/manual-browser/commit/2dece9fa962175268f07633955808f7dd04a9213))
- **daemon：** 新增持久化 IPC 守护进程、自有标签页追踪与会话运行时 ([d38ea70](https://github.com/litingyes/manual-browser/commit/d38ea70301c8ca2c09fa96e167f0848db3c6927d))
- **snapshot：** 新增感知跨域 OOPIF 的无障碍树快照、漂移与遮挡检查以及离屏标注器 ([f7c48f2](https://github.com/litingyes/manual-browser/commit/f7c48f220d3b292f308122b4567cf2145aeb7c6d))
- **human：** 实现 L1 运动学轨迹、L2 认知节奏控制与 `InputDriver` 抽象 ([f28f689](https://github.com/litingyes/manual-browser/commit/f28f689eeac7ab40da142eaa056c7a04ea53284e))
- **cdp：** 新增零 `Runtime` 多路复用 CDP 客户端与 OOPIF 会话树 ([fd0c91a](https://github.com/litingyes/manual-browser/commit/fd0c91a9d6503e40ed0c62cd9996136864887041))
- **launcher：** 新增 `DevToolsActivePort` 自动发现与隔离 Chrome 启动器 ([d4052b9](https://github.com/litingyes/manual-browser/commit/d4052b96a355e05bf1cf9eacdf4ff316a722c59f))

### 问题修复

- 避免在 `status`/`close` 命令时拉起守护进程，并限制单次滚动距离上限 ([51f8b91](https://github.com/litingyes/manual-browser/commit/51f8b91b3b77c7ff9668488abf720cc70add203c))
- **cargo：** 将 crate `include` 匹配模式锚定到仓库根目录 ([a2fb4b0](https://github.com/litingyes/manual-browser/commit/a2fb4b05591c1586d6c73ffeb91508c15b0befb9))
- **cli：** 在 `doctor` 的 JSON 输出中省略原始 DevTools `ws_path` UUID ([cad3566](https://github.com/litingyes/manual-browser/commit/cad3566293658eec195c2927dd7efcf6080ff0c6))
- **daemon：** 以 `daemon.ready` 标记作为冷启动就绪门槛 ([f5343a3](https://github.com/litingyes/manual-browser/commit/f5343a3281e9d652f58984969c88cd082aacd928))
- **daemon：** 防止重复忙重启、改用 `flock` 文件锁、限制 IPC 读取上限并映射 `TabGone` 错误 ([16e351c](https://github.com/litingyes/manual-browser/commit/16e351c79b26fcc81774b7e8c807d93af9b70458))
- **snapshot：** 保留被忽略的无障碍子树、自动滚动被裁剪的 OOPIF 目标，并加固导航/分离/节点拼接逻辑 ([27c6653](https://github.com/litingyes/manual-browser/commit/27c6653439582e64c0abd5e3de3c813fe10965e4))
- **human：** 在最小加加速度轨迹规划器中拦截非有限坐标 ([817aa37](https://github.com/litingyes/manual-browser/commit/817aa370895dd352ef0b5fe97e8c73ee99fe0a14))
- **cdp：** 消除 `CdpClient::send` 关闭时的 TOCTOU 死锁竞态 ([607d413](https://github.com/litingyes/manual-browser/commit/607d413d3020b4074fbf2e430da351e9ef4a896c))
- **launcher：** 处理粗粒度文件修改时间、回收失败的 Chrome 子进程并兼容 Windows `PATH` 可执行文件名 ([5a76694](https://github.com/litingyes/manual-browser/commit/5a76694c77c27bfa2788dfe18758a3a266f01c06))
- 替换配置模块中的 `let_chains` 语法以兼容 Rust 1.85 MSRV ([c1ae064](https://github.com/litingyes/manual-browser/commit/c1ae0644681b23a4020c31b844c7514978df9430))

### 文档更新

- 新增中英双语 VitePress 文档站与 `README` ([a20cf5e](https://github.com/litingyes/manual-browser/commit/a20cf5e81fbc956f5cf72a8356117f906faaaaa4))

### 维护与 CI

- 使发布工作流的 npm 与 crates.io 发布步骤具备幂等性 ([496eb3f](https://github.com/litingyes/manual-browser/commit/496eb3f93da65142868d391dc59d73ee99fe0a14))
- 将发布工作流切换为 OIDC 可信发布并自动更新 `CHANGELOG` ([80c0653](https://github.com/litingyes/manual-browser/commit/80c06539a1d33634c201f721556fb256fac5dee7))
- 收紧发布工作流权限并为 crates.io 发布增加门控 ([028e728](https://github.com/litingyes/manual-browser/commit/028e728002d250eb0ad9af63d2b853d061d2c876))
- 新增 CI 及多平台 crates.io / npm 发布工作流 ([e0b7d35](https://github.com/litingyes/manual-browser/commit/e0b7d354bef74ab341e772c3d12f15259dbcf8a4))
- 初始化 `manual-browser` crate 与核心领域类型 ([663ed0b](https://github.com/litingyes/manual-browser/commit/663ed0b67d90fe29ad1096c4777efe5bf3e6ec1f))

**提交记录**：https://github.com/litingyes/manual-browser/commits/v0.1.0
