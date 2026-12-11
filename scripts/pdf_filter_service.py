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
import base64
import json
import math
import os
import time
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
# 薄文本层阈值：去水印后正文 < 50 字符/页 = 正文不在文本层（截图导出的
# PPT 类，文本层只剩水印碎片），转视觉 OCR 通道（渲染页图交 CogMem 适配器
# 逐页 VLM 转录）。按「过滤后」密度而非原始字数判定——原始字数被水印重复
# 填充抬高会漏判（2026-12-11 卷屋科技真案，见 convert 内注）。
THIN_CHARS_PER_PAGE = 50
VISION_DPI = 150
# 页图长边像素上限：VLM 内部本就把大图降到 ~1568px 再推理，渲染超大图只是
# 白占带宽、还可能撞尺寸/字节上限被拒。按长边封顶既保 OCR 可读（演示页文字
# 比例大，1600px 足够），又把 26 页响应从 ~96MB 压到 ~15MB（2026-12-11 卷屋
# 科技真案：1918×1080pt 大页 150dpi 出 3997px、单页 b64 3.7MB）。小页不受影响。
MAX_VISION_DIM = 1600
MAX_VISION_PAGES = 100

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


def extracted_char_count(doc: pymupdf.Document) -> int:
    """文本层提取字符总量（薄文本层判定的分母分子）。"""
    total = 0
    for pno in range(doc.page_count):
        for block in doc[pno].get_text("dict").get("blocks", []):
            for line in block.get("lines", []):
                for span in line.get("spans", []):
                    total += len(span.get("text", ""))
    return total


def render_pages_b64(doc: pymupdf.Document, dpi: int = VISION_DPI) -> list[str]:
    """逐页渲染 PNG（视觉 OCR 通道的页图来源）。

    长边封顶 MAX_VISION_DIM：大页（演示导出尺度）按目标 dpi 会出数千像素的
    超大图，VLM 侧本就会降采样——封顶避免带宽浪费与尺寸上限拒绝，且不损可读性。
    """
    out = []
    target_zoom = dpi / 72.0
    for p in range(doc.page_count):
        page = doc[p]
        max_pt = max(page.rect.width, page.rect.height) or 1.0
        # 长边封顶：zoom 取目标与封顶两者的较小值（get_pixmap(dpi=) 收 int，
        # 这里用 Matrix 收 float 免精度损失）
        zoom = min(target_zoom, MAX_VISION_DIM / max_pt)
        pix = page.get_pixmap(matrix=pymupdf.Matrix(zoom, zoom))
        out.append(base64.b64encode(pix.tobytes("png")).decode("ascii"))
    return out


# docling 活体探测缓存（5s TTL）：/health 被 UI/CLI 频繁轮询时不每次打 docling；
# docling 挂时探测超时（2.5s）也不拖垮 /health 主体（wrapper 自身视觉/文本过滤
# 能力不依赖 docling 在线）。
_DOC_LIVE = {"ts": 0.0, "up": False}


async def _docling_up() -> bool:
    now = time.time()
    if now - _DOC_LIVE["ts"] < 5.0:
        return _DOC_LIVE["up"]
    up = False
    try:
        async with httpx.AsyncClient(timeout=2.5) as c:
            r = await c.get(f"{DOCLING}/health")
            up = r.status_code == 200
    except Exception:
        up = False
    _DOC_LIVE["ts"] = now
    _DOC_LIVE["up"] = up
    return up


@app.get("/health")
async def health():
    return {
        "ok": True,
        "docling": DOCLING,
        "docling_up": await _docling_up(),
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
                pages_n = doc.page_count
                cands = detect_watermarks(doc)
                # 薄文本层判定按「去水印后正文密度」，而非原始文本层字数：原始
                # 字数被水印重复填充抬高（2026-12-11 卷屋科技真案——文本层 2392
                # 字全是水印碎片，过滤后仅 310 字残渣「十倍/五十倍/卷屋科」，正文
                # 实为页内图像）。按原始字数测 → 不薄 → 回残渣 md → 正文再度丢失；
                # 按过滤后密度测 → 12 字/页 < 50 → 走视觉 OCR（渲染页图、逐页 VLM
                # 转录读真实正文）。无水印候选时 filtered_md 为 None，回退原始字数。
                if cands:
                    filtered_md, removed = filtered_markdown(doc, cands)
                    body_chars = len(filtered_md)
                else:
                    filtered_md, removed = None, {}
                    body_chars = extracted_char_count(doc)
                thin = body_chars < THIN_CHARS_PER_PAGE * pages_n
                if thin:
                    if pages_n > MAX_VISION_PAGES:
                        return Response(
                            content=_dumps(
                                {
                                    "detail": f"image-based PDF exceeds vision OCR cap ({MAX_VISION_PAGES} pages)"
                                }
                            ).encode("utf-8"),
                            status_code=400,
                            media_type="application/json",
                        )
                    page_imgs = render_pages_b64(doc)
                    print(
                        f"[filter] {name}: thin text layer (body {body_chars} chars/"
                        f"{pages_n}p) -> vision pages {len(page_imgs)} @ {VISION_DPI}dpi",
                        flush=True,
                    )
                    direct = _dumps(
                        {
                            "document": {"filename": name, "md_content": ""},
                            "vision_pages": page_imgs,
                            "vision": {"pages": len(page_imgs), "dpi": VISION_DPI},
                        }
                    ).encode("utf-8")
                elif filtered_md:
                    stats = {
                        "phrases": removed,
                        "pages": pages_n,
                        "mode": "text-filter",
                    }
                    STATE["filters_applied"] += 1
                    STATE["last"] = stats
                    print(f"[filter] {name}: {stats}", flush=True)
                    direct = _dumps(
                        {
                            "document": {"filename": name, "md_content": filtered_md},
                            "watermark_filter": stats,
                        }
                    ).encode("utf-8")
                # else: 干净文档（无水印候选）→ 落 Docling 直通（版面/表格结构全保）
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