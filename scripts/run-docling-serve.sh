#!/usr/bin/env bash
# docling-serve 启动脚本（CogMem 可选文档解析服务，PRD P0 PDF 导入）。
#
# 前置：~/docling-venv 已 pip install docling-serve（专用 venv，勿装进
# 其它工具的 venv——依赖含 torch/ray，体积大）。
#
# 本机环境要点（2026-12-10 实测）：
# - PYTHONUTF8=1 / PYTHONIOENCODING=utf-8：必须。docling-serve 启动 banner
#   含 emoji，Windows GBK 控制台下不设会 UnicodeEncodeError 崩溃。
# - HF_ENDPOINT=https://hf-mirror.com：huggingface.co 直连不通时走镜像
#   （镜像 308 → huggingface.co 亦可，两条路都通）。
# - 首次启动会预下载版面/表格模型（数百 MB），约 3-4 分钟后 /health 才通；
#   模型缓存于 HF 默认目录，二次启动免下载。
# - 服务只绑 127.0.0.1（与 CogMem 守护进程同安全姿态）。
#
# 启动后在 CogMem 侧配置（设置页「服务商」tab 或写文件）：
#   ~/.cogmem/parser-service.json
#   { "provider": "docling", "base_url": "http://127.0.0.1:5001",
#     "timeout_secs": 600, "extensions": ["pdf"] }
set -euo pipefail

VENV="${DOCLING_VENV:-$HOME/docling-venv}"
HOST="${DOCLING_HOST:-127.0.0.1}"
PORT="${DOCLING_PORT:-5001}"
LOG="${DOCLING_LOG:-/tmp/docling-serve.log}"

export HF_ENDPOINT="${HF_ENDPOINT:-https://hf-mirror.com}"
export PYTHONUTF8=1
export PYTHONIOENCODING=utf-8

echo "starting docling-serve on ${HOST}:${PORT} (log: ${LOG})"
nohup "$VENV/Scripts/docling-serve.exe" run --host "$HOST" --port "$PORT" \
  >>"$LOG" 2>&1 &
echo "pid: $!  (首次启动等模型预加载，轮询: curl http://${HOST}:${PORT}/health)"