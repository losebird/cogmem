import type { MsgKey } from "../i18n/dict";
import type { IconName } from "./icons";

export type ViewId =
  | "home"
  | "memories"
  | "threads"
  | "distill"
  | "materials"
  | "graph"
  | "wiki"
  | "chat"
  | "skills"
  | "context"
  | "identity"
  | "workspace"
  | "digest"
  | "advice"
  | "impasse"
  /* P9 追加 */
  | "settings"
  | "redline";

export interface NavEntry {
  id: ViewId;
  icon: IconName;
  labelKey: MsgKey;
}

export interface NavGroup {
  id: string;
  labelKey: MsgKey;
  entries: NavEntry[];
}

/** 侧栏导航注册表：分组 → 条目。新增页面只改这里 + App 的路由 switch。 */
export const NAV_GROUPS: NavGroup[] = [
  {
    id: "knowledge",
    labelKey: "nav.group.knowledge",
    entries: [
      { id: "memories", icon: "memory", labelKey: "nav.memories" },
      { id: "threads", icon: "threads", labelKey: "nav.threads" },
      { id: "distill", icon: "distill", labelKey: "nav.distill" },
      { id: "materials", icon: "materials", labelKey: "nav.materials" },
      { id: "graph", icon: "graph", labelKey: "nav.graph" },
      { id: "wiki", icon: "wiki", labelKey: "nav.wiki" },
    ],
  },
  {
    id: "ai",
    labelKey: "nav.group.ai",
    entries: [
      { id: "chat", icon: "chat", labelKey: "nav.chat" },
      { id: "skills", icon: "skills", labelKey: "nav.skills" },
      { id: "context", icon: "context", labelKey: "nav.context" },
      { id: "identity", icon: "identity", labelKey: "nav.identity" },
    ],
  },
  {
    id: "console",
    labelKey: "nav.group.console",
    entries: [
      { id: "workspace", icon: "workspace", labelKey: "nav.workspace" },
      { id: "digest", icon: "digest", labelKey: "nav.digest" },
      { id: "advice", icon: "advice", labelKey: "nav.advice" },
      { id: "impasse", icon: "impasse", labelKey: "nav.impasse" },
    ],
  },
  // P9 追加：系统分组（设置 / 红线试跑）
  {
    id: "system",
    labelKey: "nav.group.system",
    entries: [
      { id: "settings", icon: "settings", labelKey: "nav.settings" },
      { id: "redline", icon: "shield", labelKey: "nav.redline" },
    ],
  },
];

export const ALL_ENTRIES: NavEntry[] = NAV_GROUPS.flatMap((g) => g.entries);

/** 尚未构建、渲染空态页的视图。（P6：wiki 已落地，移出占位表） */
export const PLACEHOLDER_VIEWS: ViewId[] = [
  "materials",
  "wiki",
  "chat",
  "identity",
];

export const PLACEHOLDER_KEYS: Record<
  string,
  { title: MsgKey; desc: MsgKey }
> = Object.fromEntries(
  PLACEHOLDER_VIEWS.map((v) => [
    v,
    { title: `empty.${v}.title` as MsgKey, desc: `empty.${v}.desc` as MsgKey },
  ]),
);