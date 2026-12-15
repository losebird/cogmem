-- 015：摄取文档源路径（2026-12-15 原文链接功能，用户拍板 A+B1+C）。
-- 背景：CogMem 不存原文（铁律 1 写前脱敏，原文留在用户磁盘）；「打开原文」
-- 改为登记源文件路径 + daemon 侧 ShellExecute 打开（浏览器控制台与桌面壳通用）。
-- 来源：CLI ingest 自动携带绝对路径；控制台上传拿不到路径（浏览器安全模型）
-- → 资料视图手动补录（B1）。存量文档无从回填，仅手动补录可补。
-- 注意：ALTER ADD COLUMN 非幂等（SQLite 无 IF NOT EXISTS）——db.rs 以
-- pragma_table_info 守卫，列在位则跳过（同 012 口径）。
ALTER TABLE ingested_documents ADD COLUMN source_path TEXT;