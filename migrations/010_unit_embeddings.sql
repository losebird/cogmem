-- 010: 单元向量索引（A2 API embeddings 档，SPEC §3.1.2 三级降级之首档）。
-- 派生数据：可由真相源（semantic_units 文本）无损重建——与 search_fts
-- 同口径，不入 OKF 导出清单（okf.rs 注释登记）。
-- vec = f32 小端序连续字节；PK unit_id：换 embedding 模型时旧向量被
-- 覆盖（存储有界；召回按 model_id 过滤，旧模型向量天然失效）。
CREATE TABLE IF NOT EXISTS unit_embeddings (
  unit_id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  model_id TEXT NOT NULL,
  dims INTEGER NOT NULL,
  vec BLOB NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ue_ws_model ON unit_embeddings(workspace_id, model_id);