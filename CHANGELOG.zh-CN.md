# 更新日志

本文件记录 `manual-browser` 的全部重要变更。

[English](./CHANGELOG.md)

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
