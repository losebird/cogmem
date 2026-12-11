#!/usr/bin/env python
"""水印预过滤 e2e（2026-12-11，路径 B 活体验证）。

合成平铺水印 PDF（4 页正文各异 + 每页 6 块旋转灰水印）与干净 PDF，
分别过过滤服务 → docling-serve，断言：
1. 水印发文：md 零水印残留（「卷屋科技」不出现）、正文逐页在位、
   响应带 watermark_filter 统计；
2. 干净发文：原字节直通（无 watermark_filter 键）、正文在位。

用法：~/docling-venv/Scripts/python.exe scripts/watermark-filter-e2e.py
      [--wrapper http://127.0.0.1:18600]
"""

import argparse
import sys

import httpx
import pymupdf

BANNER = "卷屋科技 五十倍"
BODIES = [
    "第零页正文：治理系统负责权限审批与红线拦截。",
    "第一页正文：完整业务流程从日输入开始经倍速验证后输出。",
    "第二页正文：Agent 编排能力把需求快速变成工作流原型交付与反馈。",
    "第三页正文：上限高但验证难，产出可验证结果可度量质量可评估。",
]
# 断言用正文特征子串（避开 Docling 可能的空白归一差异）
BODY_MARKS = ["权限审批与红线拦截", "倍速验证后输出", "工作流原型交付与反馈", "质量可评估"]


def make_pdf(watermarked: bool) -> bytes:
    doc = pymupdf.open()
    for pno, body in enumerate(BODIES):
        page = doc.new_page()
        # fontname="china-s"：内置 CJK 字体；默认 Helvetica 无中文字形，
        # Docling 提取会退化成占位点（2026-12-11 e2e 首跑踩坑）
        page.insert_text((72, 100), body, fontsize=12, fontname="china-s")
        if watermarked:
            for i in range(6):
                page.insert_text(
                    (72 + (i % 3) * 180, 220 + (i // 3) * 220),
                    BANNER,
                    fontsize=20,
                    rotate=90,
                    color=(0.75, 0.75, 0.75),
                    fontname="china-s",
                )
    data = doc.tobytes()
    doc.close()
    return data


def convert(wrapper: str, pdf: bytes, name: str) -> dict:
    r = httpx.post(
        f"{wrapper}/v1/convert/file",
        files={"files": (name, pdf, "application/pdf")},
        timeout=600,
    )
    r.raise_for_status()
    return r.json()


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--wrapper", default="http://127.0.0.1:18600")
    args = ap.parse_args()

    ok = True

    # 1. 水印发文：过滤后 md 零水印、正文在位、带统计
    resp = convert(args.wrapper, make_pdf(True), "watermarked.pdf")
    md = (resp.get("document") or {}).get("md_content", "")
    leak = md.count("卷屋科技")
    checks = [
        ("水印零残留", leak == 0, f"卷屋科技 x{leak}"),
        ("正文逐页在位", all(m in md for m in BODY_MARKS), ""),
        ("watermark_filter 统计在位", "watermark_filter" in resp, ""),
    ]
    if "watermark_filter" in resp:
        wf = resp["watermark_filter"]
        checks.append(("统计含词组计数", bool(wf.get("phrases")), str(wf.get("phrases"))[:60]))

    # 2. 干净发文：直通（无统计键）、正文在位
    resp2 = convert(args.wrapper, make_pdf(False), "clean.pdf")
    md2 = (resp2.get("document") or {}).get("md_content", "")
    checks += [
        ("干净直通无统计键", "watermark_filter" not in resp2, ""),
        ("干净正文在位", all(m in md2 for m in BODY_MARKS), ""),
    ]

    for name, passed, detail in checks:
        print(("PASS " if passed else "FAIL ") + name + (f"  [{detail}]" if detail and not passed else ""))
        ok = ok and passed
    print("E2E", "OK" if ok else "FAILED")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())