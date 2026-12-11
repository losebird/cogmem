#!/usr/bin/env bash
# PDF 水印预过滤服务启动脚本（CogMem 解析链路径 B，2026-12-11）。
#
# 拓扑：CogMem parser-service.json base_url → 本服务（默认 127.0.0.1:18600）
#       → docling-serve（默认 127.0.0.1:5001，scripts/run-docling-serve.sh）。
# 契约：对 CogMem 适配器不变（POST /v1/convert/file multipart `files`、
#       响应 document.md_content、X-Api-Key 透传）；转发前 PyMuPDF redaction
#       移除跨页重复水印 span（干净文档原字节直通）。
#
# 前置：~/docling-venv 已装 fastapi/uvicorn/httpx（docling-serve 既有）与
#       pymupdf（2026-12-11 新增，偏差登记见审计报告）。
# 可选性：本服务不跑 = PDF 摄取清晰失败（unreachable）；parser-service
#       未配置 = 整条解析链不存在（Zero-LLM 底座行为不变）。
set -euo pipefail
cd "$(dirname "$0")/.."

VENV="${DOCLING_VENV:-$HOME/docling-venv}"
HOST="${FILTER_HOST:-127.0.0.1}"
PORT="${FILTER_PORT:-18600}"
LOG="${FILTER_LOG:-/tmp/pdf-filter-serve.log}"

export PYTHONUTF8=1
export PYTHONIOENCODING=utf-8
export FILTER_HOST="$HOST"
export FILTER_PORT="$PORT"
export DOCLING_URL="${DOCLING_URL:-http://127.0.0.1:5001}"

echo "starting pdf watermark filter on ${HOST}:${PORT} -> ${DOCLING_URL} (log: ${LOG})"
nohup "$VENV/Scripts/python.exe" scripts/pdf_filter_service.py >>"$LOG" 2>&1 &
echo "pid: $!  (轮询: curl http://${HOST}:${PORT}/health)"