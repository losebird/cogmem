# UI — `/ui` 控制台

浏览器打开 `http://127.0.0.1:<port>/ui` 得到内置控制台（React 六模块：上下文胶囊 /
中断卡片 / 行动建议 / 批量审阅 / 工作区 / 技能与设置）。前端**编译期焊入**二进制
（rust-embed），数据一律走 `/v1` 鉴权 API。

**外壳渲染已于 2026-12-07 用 headless Chrome 实测跑通**（六模块全部出现在 DOM）。
**带令牌的数据渲染已于 2026-12-13 用 CDP 方法实测跑通**（无令牌 401 错误 vs
带令牌审阅队列渲染种子提案，6/6 断言）——证据见
`.verify-evidence/2026-12-07-ont-pre-cli-ui.md` 与
`.verify-evidence/2026-12-13-ont5-cli5-ui5.md`。
**注意 UI 已演进**：12-07 的六模块名与 "Bearer Token" 输入框形态已过时，
现行导航见下文配方。

## Sub-features

- `UI-1` 静态外壳可达：`GET /ui` 公开（无 token），返回焊入的 HTML。已实测 200。
- `UI-2` 六模块渲染：上下文胶囊 / 中断卡片 / 行动建议 / 批量审阅 / 工作区 / 技能与设置。
  **已实测**（headless Chrome dump-dom，六个名字全在 DOM 里）。
- `UI-3` 数据经鉴权 API：所有真相数据走 `/v1`，Bearer 能力分级不变。已实测（无 token 401）。
- `UI-4` 前端改动需重建：改 `packages/ui-kit` 后必须 `npm run build` 再 `cargo build`。
- `UI-5` 令牌注入：token 存 `localStorage` 的 `cogmem.token`（`api.ts`），
  每个 fetch 带 `authorization: Bearer`。**2026-12-13 已实测**（CDP
  `addScriptToEvaluateOnNewDocument` 写入，见配方）：无令牌 →
  `操作失败: missing or invalid bearer token`；带令牌 → 批量审阅徽章
  `1` + `待处理：提案 1` + 队列行渲染种子提案。旧 "Bearer Token 输入框"
  形态已随 UI 演进消失，别再按它断言。
- `UI-6` B 批治理面（2026-12-14 已实测，CDP 10/10 断言）：
  「我的活动」tab 默认只呈现人本事件——前端给 `/v1/traces` 传
  `types=turn,human_edit,breakdown,impasse`，「含工具流水」开关去掉该
  参数展开 tool_call/tool_result（服务端 types 白名单与游标分页正交，
  缺省 = 全量遗留行为）；阅读列时间戳为本地 `MM-DD HH:MM:SS`（`fmtTs`，
  完整 ISO 在 title）；事件标题 JSON 载荷（`{"prompt":…}`）可读化为
  prompt 原文，截断 JSON 走捞取兜底；蒸馏队列仅真重试时显示
  「重试 {n} 次」；图谱视图密度控制 = 图例可点类型显隐 + 连接数门槛
  select。脚本范本 `batch_b_ui.mjs`（chat-scratch 有副本）。
- `UI-7` C 批文档治理（2026-12-14 隔离实例已实测，CDP 6/6）：资料视图每行
  「记忆」下钻（`GET /v1/ingest/documents/units`，含 removed、lifecycle 原样）
  + 「忘记」两步内联确认（`POST /v1/ingest/documents/forget`，admin，软删除：
  units→removed + 登记行 status='forgotten'，幂等）；被忘记文档离开聚合列表。
  脚本范本 `batch_c_ui.mjs`。**注意**：忘记是破坏性动作，只在隔离实例跑；
  隔离 home 先 `POST /v1/onboarding/complete` 绕首启向导门。

## How to get to it (user POV)

- 用户跑 `cogmem-cli start`，然后浏览器开 `http://127.0.0.1:<port>/ui`
  （端口从 `runtime.json` 读，`cogmem-cli status` 也显示）。
- 用户在"批量审阅"里批准提案，在"中断卡片"里裁决 Impasse。

## Driving it with curl + cogmem-cli

Preconditions: 按 SKILL.md 的 Launch 起了隔离实例。

- **静态外壳（UI-1）**：

  ```bash
  curl -s -o /dev/null -w "ui=%{http_code} bytes=%{size_download}\n" "$A/ui"
  ```

  可观察结果：`ui=200`。`/ui` 是公开的（`auth.rs` 里显式放行），因为只含静态资产、
  无任何真相数据。**不要**因此推断数据端点也公开。

- **确认数据面仍鉴权（UI-3）** — 无 token 打 API：

  ```bash
  curl -s -o /dev/null -w "%{http_code}\n" -G "$A/v1/search" --data-urlencode "q=x"
  ```

  可观察结果：`401`。这条和 UI-1 一起证明"页面公开、数据不公开"。

- **headless 渲染验证（UI-2）** —— 本机**没装 Playwright**（`npx playwright` 会要求下载
  ~150MB 浏览器二进制）。但 Windows 自带 Edge 和 Chrome，直接 headless 就够，零下载：

  ```bash
  CHROME="/c/Program Files/Google/Chrome/Application/chrome.exe"
  "$CHROME" --headless --disable-gpu --no-sandbox --virtual-time-budget=5000 \
    --dump-dom "http://127.0.0.1:$PORT/ui" > /tmp/ui-dom.html
  grep -o "上下文胶囊\|中断卡片\|行动建议\|批量审阅\|工作区\|技能与设置" /tmp/ui-dom.html | sort -u
  ```

  可观察结果（实测）：DOM 5227 字节，`id="root"` 存在，**六个模块名全部出现**，
  `Bearer Token` 输入框也在 DOM 里。

  截图同理，把 `--dump-dom` 换成
  `--window-size=1280,900 --screenshot=/tmp/ui.png`（实测 18758 字节）。

  **边界**：headless CLI 写不了 `localStorage`，所以**没有注入令牌**，证明的是静态外壳
  渲染出六模块，**不是**带数据渲染。别把它当成 UI 全通。

- **带令牌数据渲染（UI-5，2026-12-13 实测方法）** —— headless CLI 写不了
  localStorage 的死结用 **CDP** 解（node 22 内置 WebSocket，零下载）：

  1. 种子数据：observe 一条独特 token 的记忆 + propose 一条 policy 提案
     （reason 设独特字符串，如 `ui5 seed`）+ `POST /v1/onboarding/complete`
     （公开端点——fresh profile 会被首启向导门挡住）。
  2. `chrome --headless=new --remote-debugging-port=0 --user-data-dir=<临时>`
     拉起，stderr 解析 `DevTools listening on ws://…`。
  3. CDP：`Target.createTarget` → `Target.attachToTarget {flatten:true}` →
     **navigate 之前** `Page.addScriptToEvaluateOnNewDocument` 写
     `localStorage.setItem('cogmem.token', <TOKEN>)` → `Page.navigate` 到
     `/ui` → 等 `readyState=complete` 再 +3.5s（SPA 异步 fetch）→
     `Runtime.evaluate` 取 `document.body.innerText` 断言 →
     `Page.captureScreenshot` 存证。令牌只经环境变量进脚本，不落输出。
  4. 对照跑无令牌 case，断言两侧差异。

  可观察结果（实测 6/6）：

  | 断言 | 无令牌 | 带令牌 |
  |---|---|---|
  | 鉴权错误 | `操作失败: missing or invalid bearer token` | 无 |
  | 审阅徽章/摘要 | 无 | 徽章 `1` + `待处理：提案 1 · 裁决 0 · 技能待重验 0` |
  | 审阅队列 | — | 点进「批量审阅」：`提案 (1)` tab + 行 `policy \| <reason> \| 0.50 \| <ts>` |
  | 连接指示 | — | `● 已连接 v0.1.0`，无断连横幅 |

  脚本范本：`cdp_ui5.mjs`（2026-12-13，chat-scratch 有副本；要点已全在上文）。
  面板内点导航用 JS：找 `textContent.trim()==='批量审阅'` 且可见的元素 `.click()`。

## Gotchas

- **`/ui` 返回的 409 字节不是完整应用**，是 rust-embed 焊入的 HTML 外壳，
  JS/CSS 由 `/ui/{*path}` 提供。只看首页字节数会误判"页面是空的"。
- **改前端后不重建 = 验证的是旧代码。** `packages/ui-kit` 改动必须先
  `cd packages/ui-kit && npm install && npm run build`，再 `cargo build --release`，
  产物才焊进二进制。跳过这步，UI 证明的是上一个版本。
- **页面不自动带令牌**。数据请求要 Bearer，得用户手动粘进 "Bearer Token" 输入框。
  不要假设打开页面就能看到数据。
- **headless 渲染证明不了数据路径**。DOM 里有六个模块名 ≠ 六个模块加载了数据。
  要证明数据渲染必须解决 localStorage 注入（见上），否则只证明了外壳。
- **Git Bash 会把 curl 的 `/ui` 当路径转换掉**，`-w "... /ui ..."` 里的 `/ui` 会被换成
  `E:/Program Files/Git/ui`。加 `MSYS_NO_PATHCONV=1` 前缀，或别在 `-w` 里放斜杠路径。
- **端口是动态的**（`--port 0`），每次运行都不同。给用户/浏览器的 URL 必须从
  本次 `runtime.json` 读，不能写死。
- **仅绑 127.0.0.1**，从别的机器打不通是设计如此，不是 bug。
- **UI 结构随波次演进，断言别用旧快照**：12-07 的六模块名（上下文胶囊等）
  与 "Bearer Token" 输入框在现版已不存在；现行导航含
  首页/知识/记忆/会话/蒸馏队列/资料/图谱/知识库/AI/技能/上下文/身份/控制台/
  工作区/批量审阅/行动建议/中断卡片/系统/设置/红线试跑。写断言前先
  dump 一次 DOM 看现状。
- **fresh profile 有首启向导门**（onboarding status `fresh: true` 时向导优先）：
  数据渲染验证前先 `POST /v1/onboarding/complete`（公开端点），否则测到的是向导。
- **审阅队列的"理由/标题"列显示的是提案 `reason` 字段**，不是 payload 里的
  title——种子数据要让 reason 独特好断言（payload title 在展开行里）。
- **「我的活动」治理视图不呈现 `<task-notification>` 任务通知**（宿主系统
  管道经 UserPromptSubmit 注入，不是人的活动；数据层原样保留）。别断言
  它在场；该过滤与「含工具流水」开关正交（开关只改 types 参数）。
- **历史乱码 trace 三态**（2026-12-14 验证收口定档）：2026-12-14 前
  `observe_hook.py` 按 Windows locale（GBK）解码 stdin，非 ASCII prompt
  写入即乱码（family A，hook 已修、新数据干净）；其中 250 个可恢复格已
  往返修复+备份（`trace_mojibake_backup`、投影 v5 重投）；残存 76 trace 格
  为 family B（Windows 控制台 GBK stdout 在采集端被 UTF-8-replace 解码，
  U+FFFD 字节丢失）不可逆、原样保留；同族污染的 3 条语义记忆已核实
  `lifecycle_state='removed'`（检索/列表全口径排除，无需动作）。断言 prompt
  可读性时区分三态。
  **判据坑**：往返判据（`gbk strict` → `utf-8 strict`）对正确中文有 ~2%
  巧合命中率（GBK 字节恰构成合法 UTF-8）——「可剥」≠「乱码」，迭代剥离前
  必须做方向核查（现值 vs 剥离产物的 CJK 语境）。