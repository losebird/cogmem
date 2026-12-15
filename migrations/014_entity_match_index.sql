-- v2 match_entities 索引化收口（2026-12-14）：match_entities 每次调用的
-- `WHERE workspace_id` 取行原为全表扫描；加 (workspace_id, updated_at) 复合
-- 索引——索引化取行与匹配缓存的签名探针（COUNT(*)/MAX(updated_at)) 共用。
-- 幂等 DDL。
CREATE INDEX IF NOT EXISTS idx_canonical_entities_ws_updated
    ON canonical_entities (workspace_id, updated_at);