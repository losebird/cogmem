import type { MsgKey } from "../i18n";

export type T = (key: MsgKey, vars?: Record<string, string | number>) => string;

/** unit_type 展示名：英文枚举值按 locale 映射（闭合集合；其余原样透传）。 */
export function unitTypeLabel(t: T, ty: string): string {
  if (ty === "learning") return t("type.learning");
  if (ty === "crystal") return t("type.crystal");
  if (ty === "context") return t("type.context");
  if (ty === "entity") return t("type.entity");
  if (ty === "fact") return t("type.fact");
  if (ty === "preference") return t("type.preference");
  if (ty === "decision") return t("type.decision");
  if (ty === "event") return t("type.event");
  if (ty === "plan") return t("type.plan");
  return ty;
}

/** scope_tier 展示名（company/workspace/personal 按 locale 映射）。 */
export function scopeLabel(t: T, s: string): string {
  if (s === "company") return t("memories.scope.company");
  if (s === "workspace") return t("memories.scope.workspace");
  if (s === "personal") return t("memories.scope.personal");
  return s;
}

/** event_type 展示名（闭合集合；其余原样透传）。 */
export function eventTypeLabel(t: T, et: string): string {
  if (et === "turn") return t("act.type.turn");
  if (et === "tool_call") return t("act.type.tool_call");
  if (et === "tool_result") return t("act.type.tool_result");
  if (et === "human_edit") return t("act.type.human_edit");
  if (et === "breakdown") return t("act.type.breakdown");
  if (et === "impasse") return t("act.type.impasse");
  return et;
}

/** L1 认识论归因（metadata_json.epistemics；后端加性扩展，无标注为 null）。 */
export interface Epistemics {
  speaker?: string;
  adoption?: string;
  basis?: Record<string, unknown> | null;
}

/** speaker 展示名（L1 闭合集合；assistant_echo 留 L2 语义位，未知值原样透传）。 */
export function epistemicsSpeakerLabel(t: T, s: string): string {
  if (s === "user") return t("epi.speaker.user");
  if (s === "document") return t("epi.speaker.document");
  if (s === "note") return t("epi.speaker.note");
  if (s === "observed") return t("epi.speaker.observed");
  return s;
}

/** adoption 展示名（L1 闭合集合；未知值原样透传）。 */
export function epistemicsAdoptionLabel(t: T, a: string): string {
  if (a === "human_accepted") return t("epi.adoption.human_accepted");
  if (a === "digest_promoted") return t("epi.adoption.digest_promoted");
  if (a === "gate_learned") return t("epi.adoption.gate_learned");
  if (a === "proposed") return t("epi.adoption.proposed");
  if (a === "ingested") return t("epi.adoption.ingested");
  return a;
}

/** 时间戳展示（ISSUE 3）：本地时区 `MM-DD HH:MM:SS`——时间线精确到分秒；
   完整原值（ISO/UTC）走 title 悬停，不挤阅读列。非法/缺失回退空串。 */
export function fmtTs(iso: string | null | undefined): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  const p = (n: number) => String(n).padStart(2, "0");
  return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}

/** 事件标题可读化（ISSUE 2 呈现层）：hook 送来的 title 多为 JSON 载荷——
   `{"prompt": …}`（turn）取 prompt 原文；其余形状原样返回（机器形态仍由
   ItemCard 折叠进「原始内容」披露，明细面不丢原文）。
   截断兜底：title 有服务端截断窗口，长 prompt 的 JSON 会被拦腰截半成非法
   JSON——正则捞 prompt 前缀并还原基本转义，尾部以 … 如实标记截断。 */
export function readableEventTitle(raw: string): string {
  const t = raw.trim();
  if (!t.startsWith("{")) return raw;
  try {
    const o = JSON.parse(t);
    if (o && typeof o.prompt === "string" && o.prompt.trim()) return o.prompt.trim();
    return raw;
  } catch {
    /* 非法 JSON（多为截断）：走捞取兜底 */
  }
  const m = /"prompt"\s*:\s*"([\s\S]*)$/.exec(t);
  if (!m) return raw;
  const s = m[1].replace(/\\(u[0-9a-fA-F]{4}|.)/g, (_mm, g: string) => {
    if (g[0] === "u") return String.fromCharCode(parseInt(g.slice(1), 16));
    if (g === "n" || g === "r") return "\n";
    if (g === "t") return "\t";
    return g; // " \ / 等：还原本字符
  });
  return s.trim() ? s.trim() + "…" : raw;
}

/** 归因悬停提示：speaker · adoption · basis 键值（仅溯源在示的信息，诚实呈现）。 */
export function epistemicsTooltip(t: T, ep: Epistemics | null | undefined): string {
  if (!ep?.speaker) return "";
  const parts = [epistemicsSpeakerLabel(t, ep.speaker)];
  if (ep.adoption) parts.push(epistemicsAdoptionLabel(t, ep.adoption));
  if (ep.basis && typeof ep.basis === "object") {
    const b = Object.entries(ep.basis)
      .filter(([, v]) => v != null && v !== "")
      .map(([k, v]) => `${k}: ${typeof v === "object" ? JSON.stringify(v) : String(v)}`);
    if (b.length) parts.push(b.join(" · "));
  }
  return parts.join(" · ");
}
