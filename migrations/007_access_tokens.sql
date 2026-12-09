-- 007：多接入令牌生命周期（颁发/列表/吊销；明文仅颁发时一次性返回）
CREATE TABLE IF NOT EXISTS access_tokens (
  id TEXT PRIMARY KEY,                -- 'at_<ulid>'
  workspace_id TEXT NOT NULL,
  token_hash TEXT NOT NULL UNIQUE,    -- sha256(明文)；明文不落库
  scope TEXT NOT NULL,                -- read_only | agent_standard | admin
  label TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL,
  revoked_at TEXT                     -- NULL = 有效
);
CREATE INDEX IF NOT EXISTS idx_access_tokens_hash ON access_tokens(token_hash);