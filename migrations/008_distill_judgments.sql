-- ==========================================
-- 8. 蒸馏判定留痕（LLM Critic 蒸馏，issue #4）：LLM 判定的候选
--    一行判定来源与理由（审计）；词表启发式路径的候选不写本表
--    （读取侧 LEFT JOIN，空 = markers）。表幂等可重复应用。
-- ==========================================
CREATE TABLE IF NOT EXISTS distill_judgments (
  candidate_id TEXT PRIMARY KEY,          -- 'dc_<ulid>'，对应 distill_candidates.id
  workspace_id TEXT NOT NULL,
  judge TEXT NOT NULL,                    -- 'llm'
  model TEXT NOT NULL DEFAULT '',         -- reflex 模型名
  reason TEXT NOT NULL DEFAULT '',        -- 判定理由一句话（模型输出，视为不可信数据，仅呈现）
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_distill_judgments_ws ON distill_judgments(workspace_id);