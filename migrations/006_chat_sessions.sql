-- ==========================================
-- FX2 对话助手会话历史（P7 增量）：服务端持久会话资产
--    写路径一律经 Writer Actor（单写者铁律）；读路径直读真相源。
--    messages_json 存 JSON 数组（role/content/degraded/citations/...），
--    单会话保留最近 500 条消息（写入时截断最旧）。
-- ==========================================
CREATE TABLE IF NOT EXISTS chat_sessions (
  id TEXT PRIMARY KEY,                  -- 客户端生成的 uuid（会话 id）
  workspace_id TEXT NOT NULL,
  title TEXT NOT NULL DEFAULT '',       -- 首条用户消息摘要（≤40 字符）
  messages_json TEXT NOT NULL DEFAULT '[]',
  created_at TEXT NOT NULL,             -- RFC3339 ms
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_chat_sessions_ws ON chat_sessions(workspace_id, updated_at);