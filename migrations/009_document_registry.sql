-- ==========================================
-- 文档级生效期与废止替代（PRD P0「文档分级导入」：
-- 可设置文档生效期与废止替代关系，检索时自动屏蔽过期文件）。
--
-- 状态语义：'active' | 'superseded'（废止替代显式置位）；
-- 生效期在查询期与当前时间比较（惰性过期，与 pending_interventions
-- 同口径）——改期即刻生效/屏蔽，无需后台任务，RYOW 安全。
-- chunk 侧关联：semantic_units.metadata_json.document_id。
-- ==========================================
CREATE TABLE IF NOT EXISTS ingested_documents (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  filename TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'active',
  effective_from TEXT,
  effective_to TEXT,
  supersedes_id TEXT,
  origin TEXT NOT NULL DEFAULT 'local',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE(workspace_id, filename)
);
CREATE INDEX IF NOT EXISTS idx_docs_ws ON ingested_documents(workspace_id, status);