#!/usr/bin/env python3
"""skill_match 向量阈值校准（C4 波）：0.88 严门槛是 bigram Dice 尺度上标的；
换向量余弦尺度需实测重导。标注正/负样本对 → 真实 Ollama embeddinggemma-2
→ 余弦分布 → 分离点即候选阈值。

运行：python scripts/skill-threshold-calib.py（需 Ollama 在 127.0.0.1:11434）。
"""
import json
import urllib.request

OLLAMA = "http://127.0.0.1:11434/v1/embeddings"
MODEL = "embeddinggemma-2:740m"

POS = [
    ("按最新制度把紧急备件单走特批", "紧急备件采购特批流程需按采购制度执行特批审批"),
    ("客户偏好报表格式", "客户偏好 PDF 报表格式的展示要求"),
    ("发版窗口时间", "发版窗口定在周五下午"),
    ("周报格式要求", "周报统一使用简洁表格格式"),
    ("激活码授权方式", "授权机制仅采用离线签名授权"),
    ("仓库消防检查频率", "仓库消防通道每月检查保持畅通"),
    ("对账周期", "客户对账周期固定为每月五号"),
    ("测试环境网关地址", "测试环境网关走内网段地址"),
]
NEG = [
    ("按最新制度把紧急备件单走特批", "周报统一使用简洁表格格式"),
    ("客户偏好报表格式", "仓库消防通道每月检查保持畅通"),
    ("发版窗口时间", "客户对账周期固定为每月五号"),
    ("周报格式要求", "授权机制仅采用离线签名授权"),
    ("激活码授权方式", "测试环境网关走内网段地址"),
    ("仓库消防检查频率", "发版窗口定在周五下午"),
    ("对账周期", "紧急备件采购特批流程需按采购制度执行特批审批"),
    ("测试环境网关地址", "客户偏好 PDF 报表格式的展示要求"),
]


def embed(texts):
    req = urllib.request.Request(
        OLLAMA,
        data=json.dumps({"model": MODEL, "input": texts}).encode(),
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=60) as r:
        return [d["embedding"] for d in json.load(r)["data"]]


def cos(a, b):
    dot = sum(x * y for x, y in zip(a, b))
    na = sum(x * x for x in a) ** 0.5
    nb = sum(y * y for y in b) ** 0.5
    return dot / (na * nb) if na and nb else 0.0


texts = sorted({t for pair in POS + NEG for t in pair})
vecs = dict(zip(texts, embed(texts)))
pos = [cos(vecs[q], vecs[t]) for q, t in POS]
neg = [cos(vecs[q], vecs[t]) for q, t in NEG]
print("POS cosine:", [round(v, 3) for v in sorted(pos)])
print("NEG cosine:", [round(v, 3) for v in sorted(neg)])
lo, hi = max(neg), min(pos)
print(f"separation: max_neg={lo:.3f} < min_pos={hi:.3f}")
if lo < hi:
    mid = (lo + hi) / 2
    print(f"recommended threshold (midpoint): {mid:.3f}")
else:
    print("NO SEPARATION on this labeled set — threshold needs richer labels")