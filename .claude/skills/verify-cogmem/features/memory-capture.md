# MEM — 记忆写入与检索

用户让 agent 记住一件事，之后任何 agent 提问都能立刻查到。这是 CogMem 的主路径：
`POST /v1/observe` 写入，`GET /v1/search` 立即可见（RYOW——写返回即检索可见），
且写入时的双门控决策决定这件事是留成轨迹、还是蒸馏成语义记忆。

**本功能已于 2026-12-07 端到端实测跑通**，证据见
`.verify-evidence/2026-12-07-observe-ryow.md`。
**2026-12-13 复测**：当日修复了七个"数据写进去、消费端读不出来"类缺陷
（脱敏被转义绕过 / 索引列互斥 / 转义粘连词元 / 溯源不暴露等），
新增 MEM-7/MEM-8 并扩展 MEM-4，证据见
`.verify-evidence/2026-12-13-mem-redaction-index-provenance.md`。
同日增补 MEM-9（docx/pptx 章节树，R9 缺口清零波），证据见
`.verify-evidence/2026-12-13-c22-r9.md`。

## Sub-features

- `MEM-1` observe 写入：服务端原子分配 `seq`，返回 `id`（`evt_…`）与 `gate.decision`。
- `MEM-2` RYOW 可见性：写返回后 `GET /v1/search` 立即命中同一 `ref_id`。
- `MEM-3` 双门控：常规重复 → `skip_known`（零新增语义记忆，仅留 trace）；
  报错/纠偏 → `learn_semantic`；数值微调（≤10%）默认不学成规则。
- `MEM-4` 写前脱敏：命中密钥形态的内容时 `redacted: true` + `redaction_hits`。
  脱敏**按键名识别**（`api_key`/`password` 等强键无条件擦，不论值长啥样），
  且认得 JSON 二次转义形态（`\"auth_token\": \"…\"`）与嵌套 JSON。
- `MEM-5` 静音：`POST /v1/memories/{id}/mute` 后该记忆从检索消失，可逆。
- `MEM-6` 持久性：重开实例后仍可检索（证明落盘，不只是进程内缓存）。已实测，
  **硬杀进程后仍成立**。
- `MEM-7` 索引覆盖：trace 的 `input_json` / `expected_outcome` / `actual_outcome`
  **每一列**都独立可检索，互不遮蔽；字面转义序列（`\n` 等）不造成词元粘连
  （`\nPORT` 按 `PORT` 可搜，按 `nPORT` 不可搜）。
- `MEM-8` 命中溯源：每个 hit 带 `source` 字段——trace 为 `caller_id@stream_id`，
  语义记忆为摄取文件名或 `origin_uri`；自有记忆无来源时为 `null`（字段缺席）。
- `MEM-9` 文档摄取章节树（R9）：docx 标题样式（`w:pStyle` → styles.xml "heading N"，
  无 styles.xml 时 styleId `HeadingN` 形态兜底）与 pptx title/ctrTitle 占位符
  按标题分节——节标题进 chunk title 与语义单元元数据，各节内容独立 RYOW 可搜。
  已实测（两节 docx → `chunks: 2`）。
- `MEM-10` 工具链签名推导（2026-12-14 A 批 #10）：observe 时 `tool_chain_sig` 为空
  且 `event_type=tool_result` → 服务端从同流最近 ≤3 条 `tool_result` 的工具名按旧→新
  以 `>` 连接推导；客户端显式 sig 不覆盖；turn 事件不推导。旧世界无生产者（客户端
  送空串），台账恒零行——hook-only 部署里技能晋升（success_count≥3）数学上不可达。
  已实测（隔离实例 9 observe → `('A>B>C', 3)`；生产 hook 送 `input_json.tool` 自
  2026-12-14 起真实入台账）。

## How to get to it (user POV)

- agent 在对话中调 `mcp__cogmem__memory_propose` / observe（stdio MCP：`cogmem.exe --mcp`）。
- 宿主经 REST：`POST /v1/observe`（`agent_standard` 档即可）。
- 用户提问召回：`GET /v1/search?q=…`，或 `cogmem-cli recall` 取 before_prompt 上下文。
- 控制台"上下文胶囊"模块走同一 `/v1/search`。

## Driving it with curl + cogmem-cli

Preconditions: 按 SKILL.md 的 Launch 起了隔离实例并过了 Doctor；`$A`、`$TOKEN` 已就位。

- **写入一条记忆（MEM-1）** — 先用 Write 工具建 UTF-8 body 文件：

  ```json
  {"workspace_id":"ws-verify-mem","stream_id":"s1","caller_id":"verify-skill",
   "event_type":"turn","input_json":{"q":"deployment scripts must be validated with --dry-run before execution"}}
  ```

  ```bash
  curl -s -X POST "$A/v1/observe" -H "authorization: Bearer $TOKEN" \
    -H 'content-type: application/json' --data-binary @"$BODY_FILE"
  ```

  可观察结果：`200`，body 含 `"seq":1`、`"id":"evt_…"`、`"gate":{…}`、`"redacted":false`。

- **确认检索立即可见（MEM-2）**：

  ```bash
  curl -s -G "$A/v1/search" -H "authorization: Bearer $TOKEN" \
    --data-urlencode "q=dry-run" --data-urlencode "workspace_id=ws-verify-mem"
  ```

  可观察结果：`hits[]` 非空，`ref_id` 与上一步返回的 `id` **逐字相同**，
  `trust_tier: "verified_memory"`。这个 id 对应关系就是 RYOW 的证明本身。
  每个 hit 还应带 `source` 溯源字段（MEM-8）：trace 为 `caller_id@stream_id`。

- **索引覆盖 + 溯源（MEM-7 / MEM-8）** — 写一条三列同时非空、且 `actual_outcome`
  为**二次转义 JSON**（含字面 `\n`）的 tool_result，一次写入打三个探针。
  先用 Write 工具建 body 文件（注意 `\\n` 在 JSON 里才是字面反斜杠+n）：

  ```json
  {"workspace_id":"ws-verify-mem","stream_id":"s-cov","caller_id":"verify-skill",
   "event_type":"tool_result","input_json":{"command":"run INCOVTOK --flag"},
   "expected_outcome":"","actual_outcome":"{\"stdout\": \"build done\\nESCTOK here\"}"}
  ```

  POST 后用同一 `workspace_id` 分别搜三个词元：

  | q | 期望 | 证明的缺陷类 |
  |---|---|---|
  | `INCOVTOK` | 命中同一 `ref_id` | 列互斥遮蔽（input 被非空 actual 挤掉） |
  | `ESCTOK` | 命中同一 `ref_id` | 转义粘连（`\n` 后词元不可搜） |
  | `nESCTOK` | **0 命中** | 同上（负向：粘连形态必须消失） |

  命中项的 `source` 应为 `verify-skill@s-cov`。`gate.decision: skip_known`
  对这条常规事件是正确行为。

- **结构化脱敏（MEM-4）** — body 的 `input_json` 放三类字段：强键**短值**
  （`"api_key":"sk-short123"`、`"password":"hunter2!"`——按键名识别，与值形态无关）、
  无害字段（`"innocent_field":"hello world"`）、转义形态凭据
  （`actual_outcome` 里 `\"auth_token\": \"cgm_fake…\"`，JSON 文件里写 `\\\"`）。
  可观察结果：`redacted: true`、`redaction_hits: ["secret_kv"]`；
  落盘后强键值为 `[REDACTED_SECRET]`（结构化路径）或 `[REDACTED]`（转义键值正则路径），
  两种标记都合法，外部契约只看 `redaction_hits`；无害字段原样保留；
  搜凭据值 0 命中、搜无害词命中同一 `ref_id`。

- **文档摄取章节树（MEM-9）** — 造一个带两个标题节的最小 docx 并摄取。
  用 python 生成 fixture 与 body 文件（ingest 走 JSON + base64，不是 multipart）：

  ```python
  # make_fixture.py —— 在 scratch 目录运行，产出 ingest_body.json
  import base64, io, json, zipfile
  doc = ('<w:document><w:body>'
         '<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>第一节标题</w:t></w:r></w:p>'
         '<w:p><w:r><w:t>第一节内容 SECA_TOK。</w:t></w:r></w:p>'
         '<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>第二节标题</w:t></w:r></w:p>'
         '<w:p><w:r><w:t>第二节内容 SECB_TOK。</w:t></w:r></w:p>'
         '</w:body></w:document>')
  styles = ('<w:styles><w:style w:type="paragraph" w:styleId="Heading1">'
            '<w:name w:val="heading 1"/></w:style></w:styles>')
  buf = io.BytesIO()
  with zipfile.ZipFile(buf, 'w') as z:
      z.writestr('word/document.xml', doc)
      z.writestr('word/styles.xml', styles)
  json.dump({"workspace_id": "ws-verify-mem", "filename": "heading-test.docx",
             "content_base64": base64.b64encode(buf.getvalue()).decode()},
            open('ingest_body.json', 'w'))
  ```

  ```bash
  curl -s -X POST "$A/v1/ingest/document" -H "authorization: Bearer $TOKEN" \
    -H 'content-type: application/json' --data-binary @"ingest_body.json"
  ```

  可观察结果（实测）：`{"chunks": 2, "inserted": 2, "skipped_duplicate": 0,
  "unit_ids": [两个 su_…]}`——修复前同一文档是 1 个平铺块（title=文件名）。
  两节的 token（SECA_TOK / SECB_TOK）各自 `GET /v1/search` 命中（实测各 1 hit，
  `ref_id` 为对应节的单元）；语义单元 `metadata_json.chunk_title` 为节标题
  （实测 `['报销制度','审批流程']` 形态）。pptx 对照：title 占位符成标题、
  body 占位符不成（单元测试锁定）。

- **确认双门控按设计工作（MEM-3）** — 把同一 body 再 POST 一次：

  可观察结果：`seq` 递增到 2，两次 `gate.decision` 都是 `skip_known`，
  `reason` 为"低 Surprise 常规事件：零新增记忆"。**这是正确行为**——
  常规重复事件留轨迹但不蒸馏。要触发 `learn_semantic`，用带纠偏语义的内容
  （如 `actual_outcome` 与 `expected_outcome` 相矛盾，或 `event_type: "tool_result"`
  配错误信息），不要靠调 `surprise_score` 凑数字。

- **确认落盘（MEM-6）** — 杀掉实例后用**同一 `--home`** 重开，再 search 一次：

  ```bash
  PID=$(sed -n 's/.*"pid": \([0-9]*\).*/\1/p' "$VHOME/runtime.json")
  taskkill //PID $PID //F          # 只杀本次启动的 pid
  rm -f "$VHOME/runtime.json" "$VHOME/daemon.pid"
  ./target/release/cogmem.exe --home "$VHOME" --port 0 &
  ```

  可观察结果（实测）：同一 `q` 仍命中**同一 `ref_id`**
  （`evt_01M98G4N22KP3SPFSYH71KW71V`，`trust_tier: verified_memory`）。
  这条不做，前几条只证明了进程内可见。

  **连硬杀都成立**：实测在 `-wal` 尚有 111272 字节未 checkpoint 时 `taskkill /F`，
  重开后数据完整。原因是 `synchronous = NORMAL` 的丢数据风险针对**机器掉电/OS 崩溃**，
  不是进程被杀——进程死掉后页缓存仍由 OS 持有并落盘，SQLite 打开时从 WAL 恢复。
  所以这条断言可以放心用进程重启来证明；但**别**把它外推到"掉电也安全"。

- **权限降级（可选，MEM-1 的边界）** — 用 `read_only` 令牌打 observe：
  可观察结果 `403`。令牌取 `$VHOME/tokens.json` 的**扁平键 `read_only`**
  （键就是档位名，没有 `read_only_token` 这种命名——取错得空串，会变成 401 假通过，
  详见 SKILL.md 的 Drive 节）。无令牌则 `401`。

- **工具链台账到晋升阈值（MEM-10）** — 9 次 `POST /v1/observe`（三轮 A,B,C；
  `input_json.tool` 依次 A/B/C，`event_type=tool_result`，body 走文件）→
  `sqlite3 "$VHOME/cogmem.db" "SELECT tool_chain_sig, success_count FROM tool_chain_runs WHERE workspace_id='ws-verify-mem' AND tool_chain_sig='A>B>C'"`
  → `A>B>C|3`（晋升阈值 `TOOLCHAIN_PROMOTION_SUCCESSES=3`）；且最新 trace 行的
  `tool_chain_sig` 携带推导值。对照组：显式送 `tool_chain_sig:"CLIENT>SIG"` 的
  observe 不被服务端覆盖；`event_type:"turn"` 的行 sig 为空。
  可观察结果：台账计数到阈值 + trace 携带 sig（晋升链下游干跑需 LLM 环境，
  隔离无 LLM 时 `skills_failed_dry_run` 是失败路径的诚实呈现，不是台账缺陷）。

## Gotchas

- **不要在 Git Bash 命令行里内联中文 body。** 会被转成非法码点，服务端回
  `input_json.q: invalid unicode code point`，看起来像服务端 bug 其实是 shell 编码。
  一律 Write 成 UTF-8 文件再 `--data-binary @file`。
- **`workspace_id` 是必填**，缺了回
  `missing field 'workspace_id'`。`stream_id`、`event_type` 同样必填；
  `caller_id`、`input_json` 等可省。
- **`event_type` 取值有限**：`turn` / `tool_call` / `tool_result` / `human_edit` /
  `breakdown` / `impasse`。乱填不会被拒但门控行为不确定。
- **链签名推导窗是滑动 ≤3**：只数同流最近 3 条 `tool_result` 的工具名；配方里
  混入 turn/tool_call 不会进窗但会干扰你对「最近 3 条」的直觉计数。显式 sig 优先
  于推导（服务端不覆盖客户端值）——对照组别省。
- **`skip_known` 不是失败。** 见上。为了"让记忆出现"而调 `surprise_score` 会让证明作废。
- **search 的 `snippet` 是截断的**，可能从 JSON 中间切开（形如
  `be validated with --dry-run…"}`）。不要据此判断内容丢失——用 `ref_id` 对齐。
- **`q` 要 urlencode**，中文与空格不加 `--data-urlencode` 会 400 或查空。
- **别用 `~/.cogmem`。** 那里面有用户真实记忆，写进去会污染生产数据。
- **search 默认可能落到 `default_workspace()`**：不传 `workspace_id` 时行为随
  实例默认值变。每条配方都显式传。
- **检索行为对投影版本敏感。** FTS 内容口径变更（如转义还原、列拼接方式）必须
  bump `PROJECTION_SCHEMA_VERSION`，daemon 启动时才会全量重投旧库；版本没 bump
  或实例没重启，你测到的是**旧索引**，新代码的行为根本没生效。验证前核对
  `PRAGMA user_version` 与代码常量一致（当前 v4）。
- **MEM-7 的负向探针（`nESCTOK` 应 0 命中）只在重投后的索引上成立。**
  若实例跑的是旧二进制，粘连词元仍在索引里，负向探针会"失败"——先确认二进制
  的构建时间晚于相关提交再下结论。
- **MEM-9 的 ingest 是 JSON + `content_base64`**，不是 multipart；扩展名决定解析
  路径（docx/pptx 本地解析，pdf 需 parser-service，图片需 VLM）。
- **MEM-9 在配了 LLM 的 daemon 上摄取会触发实体抽取与图谱边**——测试数据留下
  派生足迹（语义单元/图谱节点/边），清理成本高。隔离 zero-LLM 实例无派生，
  配方默认在隔离实例跑。
- **MEM-9 的测试文档标题要各异**：摄取质量闸门会拒绝重复语料（≥3 块共用同一
  标题且高密度重复 → 400），两节同名标题的 fixture 会被误伤。