# CLI — 守护进程发现与降级召回

宿主靠 `cogmem-cli` 找到在跑的守护进程并取上下文。关键行为是**降级**：守护进程挂起或
超时时，`recall` 必须在时限内回落到本地缓存的 `today.md`，**永不阻塞宿主**。这条路径
证明发现机制与"底座挂了也不能拖死 agent"的承诺。

`status` 与 `recall` 的 live 路径已于 2026-12-07 实测（见
`.verify-evidence/2026-12-07-observe-ryow.md` 第 5 节）；**降级路径尚未实测**。

## Sub-features

- `CLI-1` 启动：`cogmem-cli start` 后台拉起守护进程。
- `CLI-2` 状态发现：`cogmem-cli status` 读 `runtime.json` + 端口探活，token 脱敏。
- `CLI-3` live 召回：`cogmem-cli recall` 经 `/v1/fs/cat` 取 `working/today.md`。
- `CLI-4` **降级召回**：守护进程不可用/超时 → 回落 `$HOME/cache/today.md`，恒不失败。
- `CLI-5` 凭据写入：`cogmem-cli llm-setup`，key 从 stdin 读，0600 落盘，绝不回显。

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

  可观察结果：取到 today.md 内容。退出码 0。

- **降级召回（CLI-4）** — 先停掉实例，再 recall：

  ```bash
  PID=$(sed -n 's/.*"pid": \([0-9]*\).*/\1/p' "$VHOME/runtime.json")
  taskkill //PID $PID //F
  # 保留 cache/today.md，只杀进程
  ./target/release/cogmem-cli.exe --home "$VHOME" recall
  ```

  可观察结果：**在超时内返回缓存内容，退出码 0**。不报错、不挂起、不非零退出。
  这条是 Phase 4 的验收门禁，也是本功能最值得证明的一条。

  注意 `runtime.json` 仍在（进程被强杀不会清它），CLI 靠端口探活失败判定不可用。

- **无 runtime.json 的降级（CLI-4 的极端情形）** — 删掉整个 `$VHOME` 再 recall：
  可观察结果：仍退出 0（回落到无缓存的空结果），**不阻塞**。
  单测 `recall_degrades_without_runtime_json` 覆盖了这条，但真实二进制上值得再跑一次。

- **凭据写入（CLI-5）**：

  ```bash
  echo "sk-test-key" | ./target/release/cogmem-cli.exe --home "$VHOME" llm-setup --provider deepseek
  ```

  可观察结果：stdout **不含** key 明文；`$VHOME` 下凭据文件权限 0600。
  证明"凭据零明文"要看落盘文件，不能只看 stdout。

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
- 降级路径未实测——跑通前不要把上面的可观察结果当已验证事实。