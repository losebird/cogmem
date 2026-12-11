#!/usr/bin/env python
"""PDF 水印预过滤服务（CogMem 解析链，路径 B，2026-12-11 用户拍板）。

位姿：CogMem parser-service 适配器与 docling-serve 之间。
`POST /v1/convert/file` 契约不变（multipart 字段 `files`、响应
`document.md_content`、可选 `X-Api-Key` 透传）。机制分叉：
- 干净文档（无水印候选）：原字节转发 Docling，版面/表格结构全保；
- 水印文档：旁路 Docling，PyMuPDF span 级过滤提取直接成 md 响应——
  水印字符与正文交错渗色（2026-12-11 卷屋科技事故）在提取层消除。
  不用 redaction 改写 PDF：blackout 语义会连带啃掉与水印重叠的正文
  （2026-12-11 实测否决）；代价是水印文档不保 Docling 版面/表格结构。

水印判定（确定性、零 LLM、无随机）：span 文本（归一空白后长 4–40）出现
在 ≥ max(2, 60% 页数) 的页面上 → 候选。无候选 = 原字节直通（干净文档
零改写风险）。

边界（如实记录）：单页水印不覆盖（无跨页信号）；重复页眉/页脚同规则
命中并被移除（样板低信息）；同一短文本作为表格单元值跨 ≥60% 页出现
会被误移（取舍：跨页频率已是水印/横幅的充分信号，占比守护实测会误杀
水印主导页）；检测漏 = 维持现状（Docling 原文进摄取，闸门兜底）；
检测误 = 该词组内容静默丢失——/health 计数与日志缓解。

部署：scripts/run-filter-serve.sh；CogMem parser-service.json 的
base_url 指向本服务（默认 127.0.0.1:18600），本服务转发 DOCLING_URL
（默认 http://127.0.0.1:5001）。依赖 docling-venv：fastapi/uvicorn/
httpx 既有，pymupdf 为 2026-12-11 新增（偏差登记见审计报告）。
"""

import asyncio
import json
import math
import os
from collections import defaultdict

import httpx
import pymupdf
import uvicorn
from fastapi import FastAPI, Request
from fastapi.responses import Response

HOST = os.environ.get("FILTER_HOST", "127.0.0.1")
PORT = int(os.environ.get("FILTER_PORT", "18600"))
DOCLING = os.environ.get("DOCLING_URL", "http://127.0.0.1:5001")
TIMEOUT = float(os.environ.get("FILTER_TIMEOUT", "600"))

MIN_LEN, MAX_LEN = 4, 40
MIN_PAGES = 2
MIN_PAGE_FRAC = 0.6

app = FastAPI(title="cogmem-pdf-watermark-filter")
STATE = {"filters_applied": 0, "last": None}


def _norm(t: str) -> str:
    return " ".join(t.split())


def detect_watermarks(doc: pymupdf.Document) -> list[str]:
    """跨页重复 span 文本 = 水印/横幅候选（带页面占比守护）。"""
    pages = doc.page_count
    if pages < MIN_PAGES:
        return []
    need_pages = max(MIN_PAGES, math.ceil(MIN_PAGE_FRAC * pages))
    page_sets: dict[str, set[int]] = defaultdict(set)
    for pno in range(pages):
        for block in doc[pno].get_text("dict").get("blocks", []):
            for line in block.get("lines", []):
                for span in line.get("spans", []):
                    t = _norm(span.get("text", ""))
                    if len(t) < MIN_LEN or len(t) > MAX_LEN:
                        continue
                    page_sets[t].add(pno)
    cands = []
    for t, pset in page_sets.items():
        if len(pset) < need_pages:
            continue
        cands.append(t)
    return cands


def filtered_markdown(doc: pymupdf.Document, cands: list[str]) -> tuple[str, dict[str, int]]:
    """span 级过滤提取：跳过水印 span，其余文本按行/页组装。

    为何不用 redaction 改写 PDF（2026-12-11 实测否决）：redaction 是
    blackout 语义——rect 与文本相交即删，而水印与正文天然重叠，正文会被
    连带啃掉（合成夹具实证丢字）。span 过滤精确无连带，代价是水印文档
    走纯文本提取、不保 Docling 版面/表格结构（如实记录于模块头）。
    """
    cand_set = set(cands)
    removed: dict[str, int] = defaultdict(int)
    pages = []
    for pno in range(doc.page_count):
        lines = []
        for block in doc[pno].get_text("dict").get("blocks", []):
            for line in block.get("lines", []):
                parts = []
                for span in line.get("spans", []):
                    t = _norm(span.get("text", ""))
                    if t in cand_set:
                        removed[t] += 1
                        continue
                    parts.append(span.get("text", ""))
                s = "".join(parts).strip()
                if s:
                    lines.append(s)
        if lines:
            pages.append("\n".join(lines))
    return "\n\n".join(pages), dict(removed)


@app.get("/health")
async def health():
    return {
        "ok": True,
        "docling": DOCLING,
        "filters_applied": STATE["filters_applied"],
        "last": STATE["last"],
    }


@app.post("/v1/convert/file")
async def convert(request: Request):
    form = await request.form()
    files, data = [], []
    pdf_index = None
    for key, val in form.multi_items():
        if hasattr(val, "filename"):  # UploadFile
            content = await val.read()
            files.append(
                (key, (val.filename, content, val.content_type or "application/octet-stream"))
            )
            if pdf_index is None and content[:5] == b"%PDF-":
                pdf_index = len(files) - 1
        else:
            data.append((key, val))

    stats = None
    direct = None  # 水印文档：过滤文本直接成响应（Docling 旁路）
    if pdf_index is not None:
        key, (name, content, ctype) = files[pdf_index]
        try:
            doc = pymupdf.open(stream=content, filetype="pdf")
        except Exception:
            doc = None  # 打不开 = 直通（Docling 如实报错，不在此吞）
        if doc is not None:
            try:
                cands = detect_watermarks(doc)
                if cands:
                    md, removed = filtered_markdown(doc, cands)
                    # 薄文本层守护（2026-12-11 真案实证）：截图导出的 PPT 正文
                    # 在图像里、文本层只有水印——过滤后剩余密度过低说明文本层
                    # 本无正文，text-filter 只会产出残渣；回落 Docling（其 OCR
                    # 至少有机会读到图像正文），不产残渣 md。
                    thin = len(md) < 50 * doc.page_count
                    if md and not thin:
                        stats = {
                            "phrases": removed,
                            "pages": doc.page_count,
                            "mode": "text-filter",
                        }
                        STATE["filters_applied"] += 1
                        STATE["last"] = stats
                        print(f"[filter] {name}: {stats}", flush=True)
                        direct = _dumps(
                            {
                                "document": {"filename": name, "md_content": md},
                                "watermark_filter": stats,
                            }
                        ).encode("utf-8")
                    elif md:
                        print(
                            f"[filter] {name}: text-layer thin "
                            f"({len(md)} chars / {doc.page_count} pages) -> docling fallback",
                            flush=True,
                        )
            finally:
                doc.close()

    if direct is not None:
        return Response(content=direct, status_code=200,
                        media_type="application/json")

    headers = {}
    api_key = request.headers.get("x-api-key")
    if api_key:
        headers["X-Api-Key"] = api_key
    # httpx 0.29 实测：files= multipart 编码为同步流，AsyncClient 显式拒绝
    # （_send_single_request 的 AsyncByteStream 检查）→ 同步 Client 放工作
    # 线程转发（阻塞 IO，与 CogMem spawn_blocking 同语义）。
    status, ctype, content = await asyncio.to_thread(_forward, files, data, headers)

    return Response(content=content, status_code=status,
                    media_type=ctype or "application/json")


def _forward(files, data, headers):
    # httpx 0.29 实测坑：data 传空 list 会破坏 multipart 的 files 编码
    # （docling-serve 报 files 字段 missing）；空则传 None。
    with httpx.Client(timeout=TIMEOUT) as client:
        resp = client.post(
            f"{DOCLING}/v1/convert/file",
            files=files,
            data=data or None,
            headers=headers,
        )
    return resp.status_code, resp.headers.get("content-type"), resp.content


def _dumps(obj) -> str:
    return json.dumps(obj, ensure_ascii=False)


if __name__ == "__main__":
    uvicorn.run(app, host=HOST, port=PORT, log_level="warning")