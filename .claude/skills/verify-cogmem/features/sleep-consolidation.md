# 睡眠巩固 — AI 晨报与 Wiki 日刷

睡眠周期（结晶 → 晋升 → 晨报更新 → wiki 日刷）由后台任务驱动；用户可见面是
首页「AI 晨报」卡与知识库主题页。本文件给 2026-12-14 A 批修复的两个口径
（#1 晨报计数、#9 wiki 日刷）活体配方。

## Sub-features

- `SL-1` 晨报口径：`count_new_memories` 数「今天出生且 active」**或**「今天被
  转正」的记忆（`epistemics.adoption='digest_promoted'` 且 `updated_at`=今天 且
  未静音；crystal 除外）——审阅晋升型记忆（propose 落 draft、次日 decide→archive）
  计入。旧口径只数「今天创建且 active」，审阅晋升的记忆在晨报里永远不可见。
- `SL-2` wiki 日刷：睡眠周期 step 4 `refresh_wiki_daily`——active=0 跳过；
  `MAX(generated_at)` 已是今天（UTC 日）跳过；否则 `wiki::generate`。旧世界只有
  路由按需触发，主题页冻结在最后一次手动生成的日期。CycleReport 带 `wiki_refreshed`。
- `SL-3` 晋升质量门与已处理标记（2026-12-14 E 批 + 门口径收紧）：两类链不
  进队列——distinct 工具 <2（`reason=single_tool_repeat`）与**纯工具名链**
  （录像既无本体绑定 object_id/action_id 也无 query 类触发键；收紧为用户拍板：
  纯工具名链不承载「做法」语义；`reason=pure_tool_chain_no_binding`）。拒绝均
  不建技能、eval 留痕；`passed` 不要求 trigger 非空（有绑定的链看录像完整性）；
  eval `details_json.chain_run_id` 即已处理标记——候选查询 `NOT EXISTS` 排除，
  停掉「passed 假 → 不回填 → 每周期重放」的无界 eval 增长循环（生产实测
  446 行全 0）。收紧后只有带语义绑定（object_id/action_id/query 类键）的链
  才可能晋升；存量 16 条纯链 draft 已批量 rejected 留痕（队列清空）。
- `SL-4` LLM 综合后 pass（E5，fail-soft）：配了 LLM 时把录像摘要成带意图的
  真步骤覆写技能正文（`skills::apply_synthesis`）；未配置/调用失败保留确定性
  markdown 兜底。技能正文不灌录像原文（E4）：录像细节只留 `steps_json`。

## How to get to it (user POV)

- 首页「AI 晨报」卡（需 `labs.json` 的 `home_briefing` 开；关着时首页不渲染该卡，
  是设计不是缺陷）。
- 知识库 → 主题页（主题列表与详情；`generated_at` 即刷新时刻）。
- API 面：`POST /v1/sleep/run`（触发周期）、`GET /v1/working-memory`（读晨报 md）。

## Driving it with curl + cogmem-cli

Preconditions: 隔离 `--home` 实例（基线前提）；工作区 `ws-verify-sleep`。

- **SL-1 晨报计入审阅晋升记忆**：

  1. 提草稿（body 走文件）：`POST /v1/memories/propose`
     `{"workspace_id":"ws-verify-sleep","gist":"SL-1 验证记忆"}`；
  2. `GET /v1/digest/drafts?workspace_id=ws-verify-sleep` 取草稿 `id`；
  3. 入档：`POST /v1/digest/drafts/<id>/decide`
     `{"workspace_id":"ws-verify-sleep","decision":"archive","idempotency_key":"sl1-<rand>"}`；
  4. 等安静窗 ≥32s（见 Gotchas），`POST /v1/sleep/run`
     `{"workspace_id":"ws-verify-sleep"}`；
  5. `GET /v1/working-memory?workspace_id=ws-verify-sleep` → `ai_brief_md` 头部含
     `新增记忆：1 条`。

  可观察结果：晨报行 `- 新增记忆：1 条`（旧口径在此是 0 条——回归断言点）。

- **SL-2 wiki 每日刷新**：

  1. 播种带标签 active 单元（无 API 产标签，SQL 即 fixture，隔离 home）：
     `sqlite3 "$VHOME/cogmem.db" "INSERT INTO semantic_units (id, workspace_id, unit_type, gist, content_sha256, origin_uri, labels_json, lifecycle_state, trust_tier, created_at, updated_at, last_accessed_at) VALUES ('su_sl2','ws-verify-sleep','learning','SL-2 带标签记忆','x','o','[\"SL-2\"]','active','verified_memory','t','t','t')"`；
  2. `POST /v1/sleep/run` → 响应含 `wiki_refreshed: true`；
  3. `sqlite3 "$VHOME/cogmem.db" "SELECT slug, generated_at FROM wiki_topics WHERE workspace_id='ws-verify-sleep'"`
     → 非空且 `generated_at` 是今天；
  4. 同日再 `POST /v1/sleep/run` → `wiki_refreshed: false`（日门正确行为）。

  可观察结果：主题页日期 = 运行日；同日二次运行不刷。

- **质量门拒绝与已处理标记（SL-3）** — 隔离 home 用 SQL fixture 种单工具链
  （`tool_chain_runs.tool_chain_sig='Bash>Bash>Bash'`、success_count=3）→ 等安静窗
  → `POST /v1/sleep/run` → 报告含 `skills_rejected` 且 `GET /v1/skills` 不增技能行；
  同日再跑 → `eval_runs_written=0`（chain_run_id 已处理标记）。对照组：多工具链
  （`Bash>Read>Bash` ×3、输入无 query 类键）→ 技能 `state='verified'`、名字为全 sig、
  `tool_chain_runs.promoted_skill_id` 回填。

## Gotchas

- **安静窗**：`DEFAULT_QUIET_PERIOD=30s`——最近写入后 30s 内 `sleep/run` 让路
  （响应带 `yielded`），周期不跑。配方等 ≥32s；见 yielded 如实记档，别当失败死重试。
- **无标签语料**：wiki collect 出零主题 → `generated_at` 恒 NULL → 每 tick 重试
  （已记档边界，非缺陷）。SL-2 必须先播种带标签单元，否则恒空。
- **晨报首页显示依赖 labs**：`labs.json {"flags":{"home_briefing":true}}`；关着时
  首页不渲染晨报卡。配方断言面走 `GET /v1/working-memory`，不走 UI。
- **wiki_refreshed 每 UTC 日一次**：同日重跑 = false 是日门正确行为；要复验 true
  需新 UTC 日或清 `generated_at`。