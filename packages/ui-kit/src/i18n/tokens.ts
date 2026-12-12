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
