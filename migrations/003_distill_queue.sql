-- ==========================================
-- 8. 蒸馏队列（P4）：会话蒸馏队列 + 分诊候选
--    写路径一律经 Writer Actor（单写者铁律）；分诊裁决幂等台账
--    复用 batch_runs（键前缀 distill: 隔离）。
-- ==========================================
CREATE TABLE IF NOT EXISTS distill_queue (
  id TEXT PRIMARY KEY,                  -- 'dq_<ulid>'
  workspace_id TEXT NOT NULL,
  thread_id TEXT NOT NULL,
  msg_seq INTEGER NOT NULL DEFAULT 0,   -- 0 = 整段会话；>0 = 单条消息
  state TEXT NOT NULL,                  -- queued | done | failed
  attempts INTEGER NOT NULL DEFAULT 0,
  last_error TEXT NOT NULL DEFAULT '',
  candidate_ids_json TEXT NOT NULL DEFAULT '[]',
  revision INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE(workspace_id, thread_id, msg_seq)
);
CREATE INDEX IF NOT EXISTS idx_distill_queue_ws_state ON distill_queue(workspace_id, state, created_at);

CREATE TABLE IF NOT EXISTS distill_candidates (
  id TEXT PRIMARY KEY,                  -- 'dc_<ulid>'
  workspace_id TEXT NOT NULL,
  queue_id TEXT NOT NULL,
  thread_id TEXT NOT NULL,
  msg_seq INTEGER NOT NULL,
  role TEXT NOT NULL DEFAULT '',
  content_sha256 TEXT NOT NULL,         -- 源消息内容哈希：再蒸馏去重键
  source_text TEXT NOT NULL DEFAULT '', -- 源消息摘录（截断，分诊对照用）
  gist TEXT NOT NULL,                   -- 蒸馏 gist（截断）
  unit_type TEXT NOT NULL,              -- 提案类型：learning | preference
  confidence REAL NOT NULL DEFAULT 0.5,
  state TEXT NOT NULL,                  -- pending | accepted | merged | rejected
  memory_id TEXT NOT NULL DEFAULT '',   -- 裁决入库后的 semantic_units id
  revision INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE(workspace_id, thread_id, msg_seq, content_sha256)
);
CREATE INDEX IF NOT EXISTS idx_distill_candidates_ws_state ON distill_candidates(workspace_id, state);