-- 视觉 OCR 任务持久化（断点续跑，2026-12-11）：daemon 重启丢在途任务的 v2 债。
-- vision_tasks：任务行（状态机/进度/终态结果/源文档 base64 供续跑重渲染/DocMeta 快照）；
-- vision_pages：逐页转录文本（续跑跳过已转录页的依据）。终态时清 source_b64 与
-- vision_pages（续跑窗口已结束，结果已落 result_json），任务行保留供轮询历史。
CREATE TABLE IF NOT EXISTS vision_tasks (
  id TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL,
  filename TEXT NOT NULL,
  status TEXT NOT NULL,
  pages_total INTEGER NOT NULL,
  pages_done INTEGER NOT NULL DEFAULT 0,
  result_json TEXT,
  error TEXT,
  meta_json TEXT,
  source_b64 TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS vision_pages (
  task_id TEXT NOT NULL,
  page_index INTEGER NOT NULL,
  text TEXT NOT NULL,
  PRIMARY KEY (task_id, page_index)
);