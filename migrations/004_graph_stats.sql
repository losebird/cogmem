-- P5 知识图谱：社区聚类与重要度作业输出（派生数据，可经重算动作全量重建）。
-- 真相源仍是 semantic_units / cognitive_edges；本表只存分析结果。
CREATE TABLE IF NOT EXISTS graph_node_stats (
  workspace_id TEXT NOT NULL,
  node_id TEXT NOT NULL,
  community_id INTEGER NOT NULL DEFAULT -1, -- -1 = 未聚类（孤立节点）
  degree INTEGER NOT NULL DEFAULT 0,
  importance REAL NOT NULL DEFAULT 0.5,
  updated_at TEXT NOT NULL,
  PRIMARY KEY (workspace_id, node_id)
);