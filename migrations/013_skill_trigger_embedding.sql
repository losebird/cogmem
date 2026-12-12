-- C4 skill_match 向量语义分：技能触发描述向量缓存列（服务端幂等回填，
-- 空列 = 未缓存；匹配时与查询向量余弦评分，无向量降级 Dice 代理）。
ALTER TABLE procedural_skills ADD COLUMN trigger_embedding_json TEXT NOT NULL DEFAULT '';
