# UI — `/ui` 控制台

浏览器打开 `http://127.0.0.1:<port>/ui` 得到内置控制台（React 六模块：上下文胶囊 /
中断卡片 / 行动建议 / 批量审阅 / 工作区 / 技能与设置）。前端**编译期焊入**二进制
（rust-embed），数据一律走 `/v1` 鉴权 API。

**外壳渲染已于 2026-12-07 用 headless Chrome 实测跑通**（六模块全部出现在 DOM）。
**带令牌的数据渲染未验证**——证据见 `.verify-evidence/2026-12-07-ont-pre-cli-ui.md`。

## Sub-features

- `UI-1` 静态外壳可达：`GET /ui` 公开（无 token），返回焊入的 HTML。已实测 200。
- `UI-2` 六模块渲染：上下文胶囊 / 中断卡片 / 行动建议 / 批量审阅 / 工作区 / 技能与设置。
  **已实测**（headless Chrome dump-dom，六个名字全在 DOM 里）。
- `UI-3` 数据经鉴权 API：所有真相数据走 `/v1`，Bearer 能力分级不变。已实测（无 token 401）。
- `UI-4` 前端改动需重建：改 `packages/ui-kit` 后必须 `npm run build` 再 `cargo build`。
- `UI-5` 令牌注入：用户把 token 粘进页面的 "Bearer Token" 输入框，存
  `localStorage` 的 `cogmem.token`。**未实测**（headless 无法写 localStorage）。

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

- **令牌怎么进页面（UI-5）** —— 这个曾经的"未解前提"已查明：
  `packages/ui-kit/src/App.tsx:52` 有 `placeholder="Bearer Token"` 的输入框，
  用户手动粘贴，存 `localStorage` 的 `cogmem.token`（`api.ts:7,21`），
  之后每个 `fetch` 带上 `authorization: Bearer`（`api.ts:42`）。
  页面**不会**自动获得令牌。要在浏览器里证明数据渲染，得先想办法写入 localStorage
  （Playwright 的 `addInitScript`，或手动在 devtools 里 `localStorage.setItem`）。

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
- UI-5（带令牌的数据渲染）未实测。