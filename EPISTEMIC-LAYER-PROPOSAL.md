# 认识论标注层评估提案（2026-12-12 设计波次产物，待拍板）

起点：竞品实证（SPEC-PRD-AUDIT-REPORT.md「竞品实证」节）——Nowledge Mem 单条
记忆质量胜在**语义级认识论标注**（source_grounding 谁说的 / claim_status 能否
断言 / 采纳状态），实例：「该结论由助手报告，无用户裁定或采纳，属技术观察而非
用户确立的长期规则」。CogMem 当前只有**结构化溯源**（origin_uri / trust_tier /
lineage / evolves / metadata / 台账），标注不可读、不归一。本评估回答：补什么、
怎么补、多少钱、值不值。

## 1. 现状盘点（真实库实证）

CogMem 已有的认识论维度（结构性，分散各处）：

| 维度 | 现有信号 | 现状 |
|---|---|---|
| 作者/来源 | origin_uri（thread/observe/ingest/note）、trust_tier（verified_memory 78 / untrusted_corpus 216；trusted_policy 已定义未用） | 来源可见，作者身份不归一 |
| 采纳 | 分诊裁决（accept/reject + batch_runs 台账）、digest 批审（draft 转正=人工背书）、ContextChips mute（负信号）、lifecycle | **强**——但分散在台账/队列，记忆本体看不到 |
| 强度 | confidence（LLM 蒸馏置信）、importance | 已有，未surfacing |
| 时间 | event_time/event_precision、created_at、情景衰减 | 已有 |
| 演化 | superseded_by + evolves/replaces 边 | **强**——Nowledge 无对应物 |

关键结构事实（真实库实证）：
- distill 候选 role **全部 = user**（69/69）——队列按设计只蒸 user 消息
  （judgeable_messages「整会话只看 user」）；assistant 消息（3138 条）与
  developer（123 条）在 thread_messages 里，**从不成为候选**。
- 记忆 metadata_json 只带 `{distill:{candidate_id, msg_seq}}`——作者/裁决
  信号可经 candidate→台账链推导，但**不在记忆上一眼可见**。
- 消费面已有归因概念：ContextPack `match_reason`（召回归因 bm25:{q} 等）+
  三档围栏；ContextChips 显示归因标签；SearchHit 带 trust_tier/lifecycle。

## 2. 差距判定（对照 Nowledge）

- **演化/采纳/审查维度：CogMem 等于或更强**（supersede 链 + 人工分诊台账 +
  批审转正，Nowledge 皆无）。
- **真差距两点**：
  1. **归因不可读**：谁说的/谁批的不在记忆本体与检索命中上呈现（Nowledge
     每条带 grounding 标注）。
  2. **「用户主张」vs「助手报告+用户附和」不分**：distill 结构性全 user，但
     会话里大量 user 消息是对 assistant 长报告的短肯定附和（「是这个意思」
     模式——本次分诊线程即实例）；附和内容的认识论地位（助手主张、用户未
     独立验证）与用户自述不同。CogMem 目前无此区分。

## 3. 方案（分级递进，各自独立可拍板）

### L1 结构化归因去范式化（零 LLM；推荐先做）

记忆创建时把既有结构信号去范式化进 `metadata_json.epistemics`（**加性扩展，
零 schema 迁移**）：

```json
{"epistemics": {
  "speaker": "user",              // distill=结构性 user；文档块=document；note=note
  "adoption": "human_accepted",   // 分诊 accept=human_accepted；digest 转正=digest_promoted；
                                  // gate 学习=gate_learned；propose 待审=proposed
  "basis": {"candidate_id": "dc_…", "msg_seq": 36, "ledger": "distill:triage-…"}
}}
```

- **生产点**（全部既有路径，确定性）：distill decide（role+裁决台账）、
  digest promote、gate learn_semantic、propose。
- **消费面**：SearchHit/ContextPack chip 加归因标签（沿用 match_reason 归因
  哲学）；记忆列表面可加列。
- **成本**：小代码波次（core 四处生产点 + 消费面标签 + 测试）；零 LLM、零
  迁移、加性不破坏。
- **收益**：Nowledge 式「一眼可读归因」的确定性 80%；检索命中可显示
  「用户确立（分诊采纳）/ 助手报告（未经裁定）/ 待审草稿」。

### L2 助手附和检测（零 LLM 启发式；**缓行**——L1 落地并观察真实误判案例后再议）

会话结构分析：user 消息短肯定（白名单：是这个意思/对/好的/嗯…）且紧邻
assistant 长消息 → `speaker: "assistant_echo"` + 指涉源 assistant 消息 id。
风险可控（白名单+指涉可溯），但价值存疑——分诊闸门已滤掉低质候选，且 L1 的
adoption 已含人工裁决维度。**等证据再动**。

### L3 LLM 认识论裁决（Nowledge 式 claim_status；**搁置**——触发条件明确）

distill 判定扩展输出 claim_status（asserted/tentative/reported）。成本：每候选
增量 token + LLM 错标风险（Nowledge 代价实证：286+ 调用/10 会话）。CogMem
的结构性信号（L1）+ 人工分诊已覆盖大半。**触发条件**：L1 落地后，库内实证
出现「断言性粒度」需求（如一批技术观察与用户确立规则在检索中混淆且 L1 标签
不足以区分）。

## 4. SPEC 变更点（若拍板 L1）

- §3 记忆模型：metadata_json 增 `epistemics` 字段说明（加性、可选、不破坏
  既有消费方）。
- §4.1 / ContextPack 2.0：match_reason 归因标签族扩展 epistemics 标签
  （显示层，**不改检索过滤语义**——围栏体系与 redact/政策 100% 注入不动）。
- 验收：RYOW（创建即可见归因）；一致性（epistemics.adoption 与 batch_runs
  台账/digest 记录对得上）；消费面标签在 search/ContextPack/列表三处一致。

## 5. 风险与边界

- L1 的 speaker 对 distill 是**结构性 user**（队列只蒸 user 消息）——为避免
  暗示「用户亲述主张」，`assistant_echo` 语义区分留给 L2/L3，L1 不假装。
- 标注是**加性显示层**：不作为新过滤维度（是否按 adoption 过滤/降权属未来
  决策，本提案不夹带）。
- 与红线/政策层正交（world_policies 100% 注入锁定体系不动）。
- 既有记忆回填：可对历史记忆按台账反推 epistemics（一次性回填端点，幂等）——
  或只对新记忆生效（存量靠 origin/台账可查）。回填范围拍板时定。

## 6. 请求拍板

1. **L1 做不做**（小代码波次，零 LLM，加性）？
2. 若做：**存量回填**（一次性反推）还是**只对新记忆生效**？
3. L2/L3 按「等证据再动」搁置是否认可（触发条件已写明）？
## 7. 评估结果补记（2026-12-12）

- **L1 已落地**（用户拍板「做 L1 + 存量回填」）：五生产点直写 + 一次性
  幂等回填（真实库 294→293 标注/1 不可判）+ 列表 API 与控制台徽章消费面。
  详见 SPEC-PRD-AUDIT-REPORT「L1 认识论归因实施」节。
- **L2 证据已产出，维持搁置**（只读评估波）：56 条 human_accepted distill
  记忆中真附和 **0 条**（信号命中 6 条人工复核均为合法用户决策/事实/扩展）；
  结构性原因=全库裸肯定 user 消息 213 条、入 distill 候选 0 条——judge
  过滤已阻止附和人档，L2 在记忆层与 judge 冗余。触发条件更新：judge 放行
  短肯定、或附和归因需求上移到检索/线程层（届时 redesign 为检索层标签）。
  详见 `.verify-evidence/2026-12-12-l2-echo-eval.md`（gitignore 内）。
- **L3 维持搁置**（触发条件不变：L1 落地后实证出现断言性粒度需求）。
