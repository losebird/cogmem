"""生成 Docling E2E 测试 PDF（reportlab，CJK 用内置 CID 字体，无需字体文件）。
输出：.tmp-docling-test.pdf（内容含可检索关键词 总监审批 / 5000）。"""
import sys

from reportlab.lib.pagesizes import A4
from reportlab.pdfbase import pdfmetrics
from reportlab.pdfbase.cidfonts import UnicodeCIDFont
from reportlab.pdfgen import canvas

pdfmetrics.registerFont(UnicodeCIDFont("STSong-Light"))

OUT = sys.argv[1] if len(sys.argv) > 1 else ".tmp-docling-test.pdf"
c = canvas.Canvas(OUT, pagesize=A4)
width, height = A4
c.setFont("STSong-Light", 16)
c.drawString(72, height - 90, "报销制度 2026（测试文档）")
c.setFont("STSong-Light", 11)
y = height - 140
for line in [
    "第一条 报销单金额超过 5000 元时，需要总监审批后方可提交。",
    "第二条 供应商发票备注栏必须填写项目代号。",
    "第三条 紧急备件单走特批通道时，须附特批单号。",
    "第四条 本制度自 2026 年 1 月 1 日起生效，废止 2025 版旧规。",
]:
    c.drawString(72, y, line)
    y -= 24
c.showPage()
c.save()
print("written", OUT)