-- C7 修复（铁律 1 对称卸载）：observe 的 input 侧 >8KB 载荷卸载至
-- .artifacts/<sha256>，与 output 侧（artifact_sha256）对称；列内保留
-- 截断摘要供检索/展示，全量经哈希可回读（load_artifact）。
ALTER TABLE event_traces ADD COLUMN input_artifact_sha256 TEXT NOT NULL DEFAULT '';