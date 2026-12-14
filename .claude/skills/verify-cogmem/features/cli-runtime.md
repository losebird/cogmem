# CLI — 守护进程发现与降级召回

宿主靠 `cogmem-cli` 找到在跑的守护进程并取上下文。关键行为是**降级**：守护进程挂起或
超时时，`recall` 必须在时限内回落到本地缓存的 `today.md`，**永不阻塞宿主**。这条路径
证明发现机制与"底座挂了也不能拖死 agent"的承诺。

**本功能已于 2026-12-07 端到端实测跑通**（CLI-2/3/4 全部验证，含降级路径），
证据见 `.verify-evidence/2026-12-07-observe-ryow.md` 第 5 节与
`.verify-evidence/2026-12-07-ont-pre-cli-ui.md`。
**CLI-5（llm-setup）已于 2026-12-13 实测**（含错误路径），证据见
`.verify-evidence/2026-12-13-ont5-cli5-ui5.md`。

## Sub-features

- `CLI-1` 启动：`cogmem-cli start` 后台拉起守护进程。
- `CLI-2` 状态发现：`cogmem-cli status` 读 `runtime.json` + 端口探活，token 脱敏。
- `CLI-3` live 召回：`cogmem-cli recall` 经 `/v1/fs/cat` 取 `working/today.md`。
- `CLI-4` **降级召回**：守护进程不可用/超时 → 回落 `$HOME/cache/today.md`，恒不失败。
  已实测：杀进程后 1 秒内返回缓存、exit 0（上限 2000ms）。
- `CLI-5` 凭据写入：`cogmem-cli llm-setup`，key 从 stdin 读，0600 落盘，绝不回显。
  **2026-12-13 已实测**：stdout/stderr 零 key 泄漏、credentials.json 内容核验、
  空 key / 非法 provider 均 exit 1 且不覆盖既有文件。0600 是 unix 分支，
  Windows 无等价权限面（边界如实）。
- `CLI-6` 线程 watcher 持久化（2026-12-14 A 批 #5）：`watcher/start` 写
  `$VHOME/watcher.running` 旗标（best-effort，失败仅 warn）、`watcher/stop` 删除；
  daemon 启动检查旗标自动恢复监控。旧状态只活在内存 Mutex 里，每次 daemon 重启
  （换装/重启机）都归零「监控未启动」——用户以为开着、其实每次升级就丢。
  已实测（隔离实例：start→旗标→杀 daemon→重启→`running:true`→stop→旗标删除）。

## How to get to it (user POV)

- 用户在终端 `cogmem-cli start` 起底座，`cogmem-cli status` 确认活着。
- agent 宿主在每次 prompt 前调 `cogmem-cli recall` 注入上下文——这一步对用户不可见，
  但**绝不能卡住**。
- 用户配 LLM 时跑 `cogmem-cli llm-setup --provider <p>`。

## Driving it with curl + cogmem-cli

Preconditions: 按 SKILL.md 的 Launch 起了隔离实例；`$VHOME` 是本次的隔离 home。
所有 CLI 调用都要带 `--home "$VHOME"`，否则会打到用户的 `~/.cogmem`。

- **状态发现（CLI-2）**：

  ```bash
  ./target/release/cogmem-cli.exe --home "$VHOME" status
  ```

  可观察结果：JSON 含 `port_alive: true`、`pid` 与 `$VHOME/runtime.json` 的 `pid` 一致、
  `auth_token` 显示为 `[redacted]`。**pid 不一致就停下来**——你在看别人的实例。

- **live 召回（CLI-3）**：

  ```bash
  ./target/release/cogmem-cli.exe --home "$VHOME" recall
  ```

  可观察结果（实测）：`[cogmem live] today.md:` + 完整 today.md 内容，退出码 0。
  **并写出缓存** `$VHOME/cache/today.md`（`cogmem-cli/src/main.rs:213`）——
  这是下一条降级测试的前提，**必须先跑 live 再跑降级**，否则无缓存可回落。

- **降级召回（CLI-4）** — 先停掉实例，再 recall：

  ```bash
  PID=$(sed -n 's/.*"pid": \([0-9]*\).*/\1/p' "$VHOME/runtime.json")
  taskkill //PID $PID //F
  # 保留 cache/today.md，只杀进程
  ./target/release/cogmem-cli.exe --home "$VHOME" recall
  ```

  可观察结果（实测）：

      [cogmem degraded → today.md 缓存]（2000ms 内降级）:
      # 今日工作记忆 …

  **exit=0，实测耗时 1s**，远低于 2000ms 上限。不报错、不挂起、不非零退出。
  这条是 Phase 4 的验收门禁，也是本功能最值得证明的一条。

  注意 `runtime.json` 仍在（进程被强杀不会清它），CLI 靠端口探活失败判定不可用。

- **过期登记实证（CLI-2 的边界）** — 杀完进程后再 `status`：

  ```bash
  ./target/release/cogmem-cli.exe --home "$VHOME" status
  ```

  可观察结果（实测）：仍显示**已死进程的 pid**（如 `pid: 30104`），但 `port_alive: false`。
  这证明 `runtime.json` 的 pid 字段不可信——判活只看 `port_alive`。

- **无 runtime.json 的降级（CLI-4 的极端情形）** — 删掉整个 `$VHOME` 再 recall：
  可观察结果：仍退出 0（回落到无缓存的空结果），**不阻塞**。
  单测 `recall_degrades_without_runtime_json` 覆盖了这条，但**真实二进制上未实测**。

- **凭据写入（CLI-5）** — 用一个**独立临时 home**（不需要 daemon，假凭据
  也不该进验证实例的 home）：

  ```bash
  VH_CLI=/tmp/cogmem-cli5 && rm -rf "$VH_CLI" && mkdir -p "$VH_CLI"
  echo "sk-fake-verify-key-000" | ./target/release/cogmem-cli.exe \
    --home "$VH_CLI" llm-setup --provider deepseek > /tmp/ls_out.txt 2> /tmp/ls_err.txt
  echo "exit=$?"
  grep -c "sk-fake-verify-key-000" /tmp/ls_out.txt /tmp/ls_err.txt   # 都应为 0
  ```

  可观察结果（实测）：exit 0；stdout 只有提示语 + 路径 + 参数回显
  （`provider=deepseek reflex=deepseek-flash synthesis=deepseek-v4-pro …`），
  **不含 key**；`$VH_CLI/credentials.json` 落盘，`api_key`/`provider`/
  `reflex_model`/`synthesis_model` 内容核验通过（比对不回显）。

  **错误路径**：空 stdin → `Error: API key 为空，未写入`、**exit 1**、
  不覆盖既有文件；`--provider openai` → `Error: 不支持的 provider`、exit 1。

  **边界**：0600 权限是 `cfg(unix)` 分支——Windows 上无等价权限面，
  这条断言只在 unix 成立；"重启 daemon 后生效"是 CLI 自述，未在此验证。

- **watcher 跨重启保持（CLI-6）** — `POST /v1/threads/watcher/start`（admin）→
  `$VHOME/watcher.running` 落盘；杀 daemon（pid 取本次 `runtime.json`，**绝不按
  进程名杀**）后同 home 重启 → `GET /v1/threads/watcher/status` →
  `running: true`（自动恢复）；`POST /v1/threads/watcher/stop` → 旗标文件删除。
  可观察结果：旗标文件随 start/stop 生灭；重启后 status 自述 running。

## Gotchas

- **每条 CLI 命令都要带 `--home`。** 漏了就打到 `~/.cogmem`——那是用户生产数据，
  `start` 还会真起一个 daemon。
- **`recall` 恒不失败阻塞宿主**，所以退出码 0 **不能**用来区分 live 与降级。
  要区分就看输出内容来源，或先确认进程已死（`cogmem-cli status` 的 `port_alive`）。
- **降级有超时上限**，别用无限等。CLI 内部有 deadline，读超时受总时限约束。
- **Git Bash 下 `taskkill` 的 `//PID` 要双斜杠**，单斜杠会被 path 转义吃掉。
- **`llm-setup` 的 key 从 stdin 读**，不要写成命令行参数（会进 shell 历史和进程列表）。
  验证"不回显"要检查 stdout **和** stderr。
- **强杀进程不会清 `runtime.json` 或 `daemon.pid`**。优雅退出（ctrl-C）才会删 pid 文件。
  用 `taskkill` 后残留的 `runtime.json` 是正常的，不影响下次启动（会覆盖）。
  反过来也成立：**`runtime.json` 里的 pid 可能早就死了**。清之前先确认进程真在
  （`powershell -NoProfile -Command "Get-CimInstance Win32_Process -Filter 'ProcessId=<pid>'"`），
  别把过期登记当成活实例。
- **`cogmem.exe --mcp` 不是残留进程，不要清。** 它由宿主（如 claude.exe）拉起，
  走 stdio 而非端口——不监听任何端口、**不写 `runtime.json`**（`main.rs` 显式如此），
  所以"按 `runtime.json` 的 pid 清理"这套规则对它无效。它的父进程就是宿主，
  杀掉会当场打断宿主正在用的 MCP 会话。判定方法：
  `CommandLine` 含 `--mcp` 且 `netstat -ano` 里查不到它的监听端口 → 是 stdio MCP，留下。
  同理，**按进程名清理（`taskkill -im cogmem.exe`）会连带打死宿主的 MCP 会话**，
  这是 SKILL.md「Cleanup」那条禁令最现实的触发场景。
- **`status` 的 pid 字段不可信**，强杀后仍指向死进程。判活只看 `port_alive`。
  清理前要用 `Get-CimInstance` 确认进程真在，别对着已死的 pid 反复 taskkill。
- **降级测试依赖 live 先跑过**：缓存是 live 成功时才写的。没跑过 live 就杀进程，
  回落的是空缓存，证明不了内容正确。