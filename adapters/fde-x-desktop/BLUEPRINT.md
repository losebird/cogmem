# fde-x-desktop 接入蓝图（SPEC §5.2 实例化）

> 状态：蓝图。fde-x-desktop 仓库不在当前开发机，无法实施与联调；
> 本目录把 SPEC §5.2 固化为可执行清单，宿主侧就绪后照单接入。
> 通用接入面（MCP stdio / HTTP /mcp / REST+SSE / 自检脚本）已全部交付，
> fde-x-desktop 只是其中一个实例化宿主。

## 边界（零修改宿主既有资产）

fde-x-desktop **保留自己的**：`runtime/plan/`（工作流）、`dsh-lan-assist`
（过账闸门）、`/dsh-app/` iframe、SQLite `001–021` 事务表。
**绝不触碰 `/dsh-app/` iframe DOM**（Phase 4 验收项）。

## 步骤

1. **分发**：删掉 1.8GB `dsh-semantic-os` 与 `semantic-http.ts`；
   静态编译的 `cogmem` 单二进制（<50MB）随 Electron `resources/` 分发。
2. **发现**：Electron 主进程启动时 spawn `cogmem --port 0`，轮询读取
   `~/.cogmem/runtime.json` 拿 `{port, auth_token}`。
3. **MCP 挂载**：`fde-x-dsh-bridge` 以 agent_standard 令牌挂
   `http://127.0.0.1:<port>/mcp`（Streamable HTTP，免子进程管理），
   `caller_id = "fde-x-desktop"`。
4. **UI 挂载**：`Memory.tsx` / `SemanticSettings.tsx` 直接 iframe
   `http://127.0.0.1:<port>/ui`（或复用导出的 `packages/ui-kit`）。
5. **状态条**：`AI.tsx` 外层监听 SSE `/v1/events`（`cognition.mode` /
   `cognition.intervention`），不注入 iframe。
6. **业务连接**：`BusinessConnectors.tsx` 调 `POST /v1/ontology/sync`
   （admin 令牌）；`BizPreviewDrawer.tsx` 调 `/v1/cognition/precheck`
   与 `/v1/observe`；确认抽屉顶部嵌 `ActionAdvicesBanner`（禁裸 Enter、
   输入法合成态禁提交）。
7. **裁决面**：Impasse 澄清卡在宿主弹窗呈现，裁决由本人经 admin 面
   `/v1/cognition/interventions/:id/resolve` 完成（幂等键 + 409 刷新）。

## 验收（对齐 SPEC §6 Phase 4）

- 接入后 `/dsh-app/` iframe DOM 零改动
- 挂起 cogmem 后宿主 `before_prompt` 在 2s 内降级 `today.md`
- `/v1/metrics` 指标准确；多宿主并发 observe 无 seq 冲突