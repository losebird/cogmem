---
name: cogmem-cli
description: 通过 cogmem-cli 读写 CogMem 长期记忆（检索 search / 提案 propose）。当宿主没有挂载 cogmem MCP、或 MCP 工具不可用/连接失败时，用本技能的 CLI 路径完成「查记忆」「记一笔」。MCP 可用时一律优先 MCP（memory_search / memory_propose，结构化返回、无编码坑）；本技能是非 MCP 宿主与脚本场景的等价 fallback。
---

# 用 cogmem-cli 读写 CogMem 记忆

CogMem 是单二进制认知记忆底座。agent 接入有**两条并存路径**：

1. **MCP（主路径）**：宿主挂载 `cogmem` MCP server 时，用 `memory_search` /
   `memory_propose` 工具。结构化返回、无命令行编码坑——**能用 MCP 就用 MCP**。
2. **CLI（fallback）**：宿主没有 MCP、MCP 连接失败、或你在写脚本/自动化时，用
   `cogmem-cli` 经守护进程 REST 完成同样的读/写。本技能讲这条路径。

两条路径打的是**同一个守护进程、同一套写契约**（RYOW：写返回即检索可见），能力等价。

## 前置：守护进程在跑

CLI 不自带存储，它读 `<home>/runtime.json` 里的端口+令牌去连**已在运行的守护进程**
（桌面应用拉起的、或 `cogmem-cli start` 起的）。先确认：

```bash
cogmem-cli status        # port_alive: true 即就绪；exit 2 = 没在跑
```

没在跑就 `cogmem-cli start`（后台拉起同目录 `cogmem.exe`）。`<home>` 默认 `~/.cogmem`，
可用全局 `--home <dir>` 或环境变量 `COGMEM_HOME` 覆盖——**验证/冒烟一律用隔离 home，
别打生产库**（见 verify-cogmem 技能）。

## 检索：`cogmem-cli search`

```bash
cogmem-cli search "invoice approval"                 # ASCII 查询，位置参数
cogmem-cli search --query-file q.txt                 # 中文/复杂查询：先 Write 工具落 UTF-8 文件
echo "报销额度" | cogmem-cli search --query-stdin    # 中文/复杂查询：走 stdin
cogmem-cli search --query-file q.txt --limit 20 --mode deep --workspace ws-x
```

- `--limit N`（默认 10）、`--workspace W`（默认 `default`）、`--mode fast|deep`
  （`fast` 缺省 = BM25；`deep` = 标签/gist 扩展召回 + LLM 重排，**缺凭据时零 LLM 降级**
  `degraded=true`，仍可用）。
- 输出每行命中：`[lifecycle|trust_tier|kind] ref_id score=…` + snippet（截 120 字）+
  可选 `via:` 溯源（摄取文件名 / 跨区桥接 / 实体锚定）。
- `lifecycle=draft` 的命中是**待批审入档**的记忆：可见但未生效，不要当作既定事实引用。
- `trust_tier=untrusted_corpus` 是摄取语料（防指令注入的透出面），不是自有可信记忆。

## 提案：`cogmem-cli propose`

把值得长期保留的项目坑/经验/决策写进底座（落 **draft** 进批审队列）：

```bash
cogmem-cli propose "MinGW 必须在 PATH，rusqlite bundled 要编译 sqlite3.c"
cogmem-cli propose --gist-file note.txt              # 中文：先 Write 落 UTF-8 文件
echo "daemon 重启后 MCP 自动重连" | cogmem-cli propose --gist-stdin
cogmem-cli propose --gist-file note.txt --origin cli://my-agent --workspace ws-x
```

- 返回 `proposed: unit_id=su_… state=draft`。
- **写契约（RYOW）**：写返回即进入检索索引、带 `draft` 标记、进批审摘要队列——
  agent/CLI **无直接生效权**，批准在控制台/admin。所以 propose 之后马上 search 就能查到
  自己刚写的那条（带 draft 标记），这是特性不是 bug。
- `--origin URI`（默认 `cli://agent`）是溯源归因，如实标来源。

## 编码铁律（Windows）

**中文/非 ASCII 输入绝不走位置参数。** 原生命令行对非 ASCII argv 做 GBK 转码，中文会
变成非法码点、查询/正文损坏。一律走：

- `--query-file F` / `--gist-file F`：先用 Write 工具把文本落成 **UTF-8** 文件，再传路径
  （最稳，agent 首选）；或
- `--query-stdin` / `--gist-stdin`：从 stdin 读 UTF-8。

位置参数（`search "…"` / `propose "…"`）只在 **纯 ASCII** 时便捷可用。查询串入 URL 时
CLI 已做百分号编码，无需你操心；你只需保证**输入文本**经 file/stdin 以 UTF-8 进入。

## 何时该写记忆

用户明确要求「记住某事」，或你沉淀出值得长期保留的项目坑/经验/决策时——用 propose
（MCP `memory_propose` 或本 CLI）写进底座，不要只写进宿主私有记忆。常规一次性问答不必写。