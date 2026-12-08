-- P6 Wiki：主题页派生表（确定性生成作业的输出，可经 generate 动作全量重建）。
-- 真相源仍是 semantic_units / cognitive_edges / graph_node_stats / world_objects；
-- 本表只存生成结果，零 LLM：内容全部由 SQL 分组 + 字符串拼装产生。
CREATE TABLE IF NOT EXISTS wiki_topics (
  workspace_id TEXT NOT NULL,
  slug TEXT NOT NULL,
  kind TEXT NOT NULL,              -- 'crystal' | 'label' | 'community' | 'object'
  title TEXT NOT NULL,
  summary_md TEXT NOT NULL,
  body_md TEXT NOT NULL,
  source_count INTEGER NOT NULL DEFAULT 0,
  generated_at TEXT NOT NULL,
  PRIMARY KEY (workspace_id, slug)
);