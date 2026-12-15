# 控制台全量审计（`/ui` 视图级 + 动作级回归）

回答"控制台的所有功能是否都正常使用"。两层：

- **视图级**：CDP 驱动 headless Chrome 遍历侧栏全部视图，采集 JS 异常 / console error /
  非 2xx 网络响应 / 渲染信号 + 截图。可跑在**生产实例（只读）**或隔离实例。
- **动作级**：在**隔离实例**上触发会变更数据的写/交互动作（入档、忘记、提问、静音、
  扫描导入、消费、保存…），并经 REST 或 DOM 验证效果。生产上绝不触发（会改真实数据）。

脚本在 [`../scripts/`](../scripts/)（node 22 内置 WebSocket，零下载；Chrome/Edge 自动探测）：

| 脚本 | 层 | 覆盖 |
|---|---|---|
| `audit-console-views.mjs` | 视图级 | 侧栏 17 视图逐个 点击→采集→截图 |
| `audit-console-actions.mjs` | 动作级① | 首启向导 / 批量审阅入档 / 资料忘记 / 助手提问 / 红线试跑 / 记忆静音 / 图谱 tab / 命令面板 / 设置语言 |
| `audit-console-actions-2.mjs` | 动作级② | 会话扫描增量(watcher 导入) / 入队蒸馏 / 蒸馏立即处理 / 知识库 / 技能 / 工作区保存 / 中断探针 |
| `audit-console-actions-3.mjs` | 动作级③ | 知识库刷新主题 / 技能运行与运维页签（标签纠偏复跑） |

## 运行配方

```bash
export PATH="/c/mingw64/bin:$PATH"
VHOME="C:/Users/Administrator/AppData/Local/Temp/cogmem-audit-$$"   # 隔离动作级用；视图级可指生产端口
rm -rf "$VHOME" && mkdir -p "$VHOME"
# 动作级②需要 watcher 导入会话：把 Claude 格式 jsonl 放进被监控目录，启动时注入 env
CLAUDE_ROOT="$VHOME/claude-projects"; mkdir -p "$CLAUDE_ROOT/demo-proj" "$VHOME/codex"
#   jsonl 行格式（取自 crates/cogmem-server/tests/threads_api.rs 的 write_fixture）：
#   {"type":"user","timestamp":"…","sessionId":"sess-x","message":{"role":"user","content":"…"}}
COGMEM_CLAUDE_PROJECTS_DIR="$CLAUDE_ROOT" COGMEM_CODEX_SESSIONS_DIR="$VHOME/codex" \
  ./target/debug/cogmem.exe --home "$VHOME" --port 0 > "$VHOME/stderr.log" 2>&1 &
# 等就绪 + 读 port/token（同 SKILL.md Launch）
# 关键：先经 REST 完成首启向导，再开 Chrome（见下「首启向导竞态」）
curl -s -o /dev/null -X POST "http://127.0.0.1:$PORT/v1/onboarding/complete" -H "authorization: Bearer $TOKEN"
COGMEM_TOKEN="$TOKEN" COGMEM_PORT="$PORT" COGMEM_AUDIT_TAG="AUDITX$$" \
  node .claude/skills/verify-cogmem/scripts/audit-console-views.mjs .verify-evidence/<日期>-console-audit
```

令牌只经环境变量进脚本，**绝不**写入输出/截图文件名/日志；脚本结束自删含 token 的临时
Chrome profile（`cogmem-cdp-*`）。若 rm 报 EBUSY（chrome.kill 异步、句柄未release），隔一秒重删。

## 踩过的坑（复跑前必读）

- **首启向导竞态**：fresh 实例的外壳先渲染（`onb=null`），`/v1/onboarding/status` 异步返回
  `fresh+未完成` 后**向导才接管并挡住一切**。在脚本里等几秒再探 aside 会误判"有外壳"。
  唯一稳的做法：**开 Chrome 前先 `POST /v1/onboarding/complete`**（幂等）。否则向导会在
  运行中途浮现，后续所有视图点击全部落空（表现为 main 空白、按钮 not-found）。
- **按钮标签别猜**：知识库生成主题页的按钮是「**刷新主题**」不是「生成」；技能「重建索引」
  不在默认「技能」页签也不在「运行与运维」页签（在更深处）；批量审阅的草稿记忆在「**入档**」
  页签（缺省页签是「提案」），裁决按钮是「点头入档」/「丢弃」。写断言前先 dump 一次 DOM/截图。
- **React 受控输入**：聊天框/搜索框/工作记忆 textarea 不能直接 `.value=`（不触发 onChange）。
  聊天用 CDP `Input.insertText`（先 focus）；其余用原生 setter + `dispatchEvent(new Event('input'))`。
- **隔离实例数据稀疏 ≠ 损坏**：fresh 隔离实例上图 0 节点、wiki 0 主题、中断无 pending——
  这些是"控件在位、触发受稀疏数据/播种路径限制"，**不是产品缺陷**。要确证它们去生产规模或
  补富种子；别把稀疏当回归失败。
- **中断（impasse）难以播种**：`POST /v1/cognition/precheck`（高风险）**不**产生 pending
  intervention；pending 来自 cognition arbiter 的 breakdown 路径，简单播种做不出。中断裁决
  流在隔离上暂不可验证，如实记为边界。
- 运行中偶发**单条 401 console error**（某资源未带令牌的一次探测），良性，勿当回归。

## 已知未覆盖（如实）

中断裁决（播种路径未做成）；技能重建索引的确切页签位置；会话「入队蒸馏」按钮的精确匹配
（蒸馏队列+process 路径已由 actions② 与 G4 perf 盒证明）；wiki/技能在隔离稀疏数据下的
生成/重建确证（控件在位）。这些在"控件在位渲染"层面已确认，触发层留待生产或富种子。

## 证据

`.verify-evidence/<日期>-console-audit/`（视图级 json+png）与 `<日期>-action-audit/`
（动作级 json+png）。目录 gitignored；清理实例后证据必须存活。