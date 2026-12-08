-- ==========================================
-- 7. 会话 threads（P3）：持久会话资产 + 转录 + watcher 增量锚点
--    写路径一律经 Writer Actor（单写者铁律）；读路径直读真相源。
-- ==========================================
CREATE TABLE IF NOT EXISTS threads (
  id TEXT PRIMARY KEY,                  -- 'thr_<ulid>'
  workspace_id TEXT NOT NULL,
  source_host TEXT NOT NULL,            -- 接入端标识（caller_id 风格）：'claude-code' | 'codex' | 宿主自定义
  source_session_id TEXT NOT NULL DEFAULT '', -- 宿主侧会话 id（Claude Code uuid / Codex rollout id）
  source_path TEXT NOT NULL DEFAULT '', -- 本地源文件路径（watcher 增量锚点；空 = 无路径导入）
  content_sha256 TEXT NOT NULL DEFAULT '',    -- 源内容 sha256（文件字节或规范转录）：去重键
  transcript_sha256 TEXT NOT NULL DEFAULT '', -- 规范转录 sha256：导出 roundtrip 校验与跨路径去重
  title TEXT NOT NULL DEFAULT '',
  project TEXT NOT NULL DEFAULT '',     -- Claude Code 项目 slug / Codex cwd
  message_count INTEGER NOT NULL DEFAULT 0,
  first_message_at TEXT NOT NULL DEFAULT '',
  last_message_at TEXT NOT NULL DEFAULT '',
  imported_at TEXT NOT NULL,            -- 导入时间戳（RFC3339 ms）
  origin_uri TEXT NOT NULL DEFAULT '',
  UNIQUE(workspace_id, source_host, content_sha256)
);
CREATE INDEX IF NOT EXISTS idx_threads_ws_recent ON threads(workspace_id, last_message_at);

CREATE TABLE IF NOT EXISTS thread_messages (
  id TEXT PRIMARY KEY,                  -- 'tmsg_<ulid>'
  thread_id TEXT NOT NULL,
  workspace_id TEXT NOT NULL,
  seq INTEGER NOT NULL,                 -- 线程内严格单调（Writer Actor 单事务分配）
  role TEXT NOT NULL,                   -- 'user' | 'assistant' | 其它宿主角色原样保留
  content TEXT NOT NULL DEFAULT '',     -- 写前脱敏
  created_at TEXT NOT NULL DEFAULT '',  -- 会话内消息时间戳
  UNIQUE(thread_id, seq)
);
CREATE INDEX IF NOT EXISTS idx_thread_messages_thread ON thread_messages(thread_id, seq);