---
name: verify-cogmem
description: 驱动并证明 CogMem 守护进程（cogmem.exe / cogmem-cli.exe）的真实行为——REST /v1 API、CLI、/ui 控制台。改动 crates/* 后要用真实用户路径证明行为时使用；不要用于单元测试（那是 cargo test）。
---

# 验证 CogMem

CogMem 是单二进制 Rust 服务：`cogmem.exe`（axum 守护进程 + 焊入的 `/ui` 控制台）与
`cogmem-cli.exe`（start/status/recall/llm-setup）。真相源是 rusqlite，图投影是 HawDB。
本技能用真实 HTTP 用户路径证明行为，而不是内部 setter 或测试专用端点。

功能地图在 [`features/`](features/)。**证明只跑一个便利入口是不完整的**——地图列出的
其他功能也要覆盖。

## 前置：构建

```bash
export PATH="/c/mingw64/bin:$HOME/.cargo/bin:$PATH"   # MinGW 必须在 PATH（rusqlite bundled 要编译 sqlite3.c）
cargo build --release                                  # target/release/cogmem.exe + cogmem-cli.exe
```

构建环境的既有约束见记忆 `cogmem-build-environment`（MinGW 位置、zstd 锁版本、dlltool 坑）。
**不要**为了让验证跑起来而升级 Cargo.lock 里的 zstd。

## Launch

始终用**隔离的 `--home`**，绝不驱动用户真实的 `~/.cogmem`（那里面有生产记忆和令牌）。

```bash
VHOME=/tmp/cogmem-verify-$$        # 每次运行用新的
rm -rf "$VHOME" && mkdir -p "$VHOME"
./target/release/cogmem.exe --home "$VHOME" --port 0 > "$VHOME/stderr.log" 2>&1 &
```

**就绪判据**：stderr 出现 `cogmem listening addr=127.0.0.1:<port>`，且 `$VHOME/runtime.json`
已落盘。两者都要等——端口先绑上、`runtime.json` 后写。轮询直到就绪，不要裸 sleep：

```bash
for i in $(seq 1 30); do
  grep -q "cogmem listening" "$VHOME/stderr.log" && [ -f "$VHOME/runtime.json" ] && break
  sleep 0.5
done
```

`--port 0` = 动态分配，这是默认也是唯一安全的做法（固定端口会撞用户实例）。
`Engine::open` 在空目录上自动跑 migrations，无需手工初始化。

从 `runtime.json` 取值（**这是 admin 令牌，等同凭据，绝不回显到日志或证据里**）：

```bash
PORT=$(sed -n 's/.*"port": \([0-9]*\).*/\1/p' "$VHOME/runtime.json")
TOKEN=$(sed -n 's/.*"auth_token": "\([^"]*\)".*/\1/p' "$VHOME/runtime.json")
A="http://127.0.0.1:$PORT"
```

**Teardown**（见 Cleanup，永远不要按进程名杀）。

## Doctor

一条只读检查，回答"这个实例值得驱动吗"。任何异常先跑它：

```bash
curl -s "$A/v1/health"
```

期望 `{"status":"ok","version":"0.1.0",...}`。`/v1/health` 是**唯一**公开端点，
不需要 token——所以它同时证明进程活着且路由已挂载。

再确认端口属于我们这次的实例、而不是用户正在跑的 daemon：

```bash
./target/release/cogmem-cli.exe --home "$VHOME" status
```

`port_alive: true` 且 `pid` 与 `$VHOME/runtime.json` 的 `pid` 一致 → 是我们启的。
不一致就停下来：你在驱动别人的实例。

## Drive

**所有写请求的 body 必须走文件，不能内联在 Git Bash 命令行里。**
内联中文会被 Git Bash 转成非法码点，服务端回
`input_json.q: invalid unicode code point`。用 Write 工具写 UTF-8 文件再传：

```bash
curl -s -X POST "$A/v1/observe" \
  -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' \
  --data-binary @"$BODY_FILE"
```

查询参数用 `--data-urlencode`（`q` 常含中文或空格）：

```bash
curl -s -G "$A/v1/search" -H "authorization: Bearer $TOKEN" \
  --data-urlencode "q=dry-run" --data-urlencode "workspace_id=ws-verify"
```

鉴权是 `authorization: Bearer <token>`。三档能力令牌 `read_only < agent_standard < admin`；
`runtime.json` 里的 `auth_token` 是 admin，能打到全部路由（含 `/v1/redact/*`、
`/v1/proposals/*/approve`、`/v1/sleep/run`）。要证明**权限降级**正确，得另取低档令牌——
`$VHOME/tokens.json` 是**扁平**结构，键就是档位名、值就是令牌字符串：

```json
{"admin":"cgm_…","agent_standard":"cgm_…","read_only":"cgm_…"}
```

```bash
AGENT=$(python -c "import json;print(json.load(open('$VHOME/tokens.json'))['agent_standard'])")
```

没有 `.token` 子字段，也没有 `read_only_token` 这种命名。取错会得到空串，
发出去的请求变成"无令牌" → **401 而不是 403**，看起来像权限测试通过其实根本没测到。

Origin 白名单：写请求带非白名单 `origin` 头会被拒（防 DNS rebinding）。用 curl 默认不发
`origin`，这是正常路径。

## Evidence

证据写到仓库内 `.verify-evidence/<日期>-<功能>.md`。该目录在 `.gitignore` 里——
证据是每次运行的产物，不进版本库。但它**必须在 Cleanup 之后仍存在于磁盘上**：
清理删的是实例与 scratch 状态，不是证明。

证明标准：

- **走真实用户路径**：`/v1/observe` → `/v1/search`，不是直接写 SQLite，也不是测试专用端点。
- **捕获动作与结果两侧**：不只贴最后的响应，也要贴写入时返回的 `id`/`seq`，再证明检索侧
  出现同一个 `ref_id`。RYOW 的实质就是这个对应关系。
- **验证副作用**：写路径要证明落盘（重开实例后仍可检索），不只证明返回 200。
- **门控决策要如实记录**：`observe` 返回的 `gate.decision` 可能是 `skip_known` /
  `duplicate_count` / `novelty_trace` / `learn_semantic`。常规重复事件**本来就该**是
  `skip_known`（零新增语义记忆，只留 trace）。这不是失败，不要为了让"记忆出现了"而
  调高 `surprise_score` 去凑。
- **Zero-LLM 是特性不是故障**：`/v1/health` 的 `zero_llm: true` + `llm.configured: false`
  是默认且正确的状态，全部功能应在无凭据下降级可用。需要 LLM 路径时先
  `cogmem-cli llm-setup`（key 从 stdin 读，绝不回显）。

## Cleanup

只杀自己启动的进程，pid 取自本次的 `runtime.json`：

```bash
PID=$(sed -n 's/.*"pid": \([0-9]*\).*/\1/p' "$VHOME/runtime.json")
taskkill //PID $PID //F     # Git Bash 下 // 转义
rm -rf "$VHOME"
```

**绝不**用 `taskkill //IM cogmem.exe` 之类按进程名杀。这条不是假想风险：本技能编写过程中
就用它误杀过宿主会话挂载的 `cogmem.exe --mcp`（不监听端口、不写 `runtime.json`，
因此按 pid 清理的规则对它无效），当场打断了宿主正在使用的 MCP 工具。
按名字清理还会打死用户真实实例，丢失其生产记忆上下文。

清理删除实例与 scratch 状态，**不删证据**。`.verify-evidence/` 下的文件必须存活。
清理后 `ls .verify-evidence/` 确认一下。

## 控制台全量审计（回归入口）

改动 `packages/ui-kit`（前端）或怀疑 `/ui` 控制台回归时，跑全量审计：视图级 17 视图逐个
渲染/加载/报错采集 + 动作级写/交互流触发并验证效果。方法与踩坑（首启向导竞态、按钮标签、
受控输入、隔离稀疏≠损坏）见 [`features/console-audit.md`](features/console-audit.md)；
可复跑 CDP 脚本在 [`scripts/`](scripts/)。**视图级可跑生产（只读导航），动作级只跑隔离
实例**（会变更数据）。

## Helpers

ad-hoc 验证无需脚本——上面的 `sed` 取值与 `curl` 配方已内联可直接复制。控制台全量审计的
CDP 回归脚本在 [`scripts/`](scripts/)（入口见上节与 [`features/console-audit.md`](features/console-audit.md)）。