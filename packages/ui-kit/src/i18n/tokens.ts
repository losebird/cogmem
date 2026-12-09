import type { MsgKey } from "../i18n";

export type T = (key: MsgKey, vars?: Record<string, string | number>) => string;

/** unit_type 展示名：英文枚举值按 locale 映射（闭合集合；其余原样透传）。 */
export function unitTypeLabel(t: T, ty: string): string {
  if (ty === "learning") return t("type.learning");
  if (ty === "crystal") return t("type.crystal");
  if (ty === "context") return t("type.context");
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