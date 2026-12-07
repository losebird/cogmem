# UI — `/ui` 控制台

浏览器打开 `http://127.0.0.1:<port>/ui` 得到内置控制台（React 六模块：上下文胶囊 /
中断卡片 / 行动建议 / 批量审阅 / 工作区 / 技能与设置）。前端**编译期焊入**二进制
（rust-embed），数据一律走 `/v1` 鉴权 API。

`GET /ui` 返回 200 已于 2026-12-07 实测（409 字节的静态外壳）。**浏览器内的交互
尚未实测**——本仓库没有配好的 Playwright/Cypress 环境。

## Sub-features

- `UI-1` 静态外壳可达：`GET /ui` 公开（无 token），返回焊入的 HTML。
- `UI-2` 六模块渲染：上下文胶囊 / 中断卡片 / 行动建议 / 批量审阅 / 工作区 / 技能与设置。
- `UI-3` 数据经鉴权 API：所有真相数据走 `/v1`，Bearer 能力分级不变。
- `UI-4` 前端改动需重建：改 `packages/ui-kit` 后必须 `npm run build` 再 `cargo build`。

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

- **浏览器交互（UI-2）**：本仓库无现成浏览器 harness。要用真实浏览器时，
  `playwright` 技能可用（`playwright-cli`）。**当前未验证**——第一次做需要确认
  令牌怎么注入页面（页面自身不带 token，数据请求要带 Bearer），这一步没有现成答案，
  属于未解前提。

## Gotchas

- **`/ui` 返回的 409 字节不是完整应用**，是 rust-embed 焊入的 HTML 外壳，
  JS/CSS 由 `/ui/{*path}` 提供。只看首页字节数会误判"页面是空的"。
- **改前端后不重建 = 验证的是旧代码。** `packages/ui-kit` 改动必须先
  `cd packages/ui-kit && npm install && npm run build`，再 `cargo build --release`，
  产物才焊进二进制。跳过这步，UI 证明的是上一个版本。
- **页面不带令牌**。它的数据请求需要 Bearer，浏览器里怎么拿到 token 是未解前提——
  不要假设打开页面就能看到数据。
- **端口是动态的**（`--port 0`），每次运行都不同。给用户/浏览器的 URL 必须从
  本次 `runtime.json` 读，不能写死。
- **仅绑 127.0.0.1**，从别的机器打不通是设计如此，不是 bug。
- UI-2 与 UI-3 的浏览器部分未实测——见文件顶部的说明。