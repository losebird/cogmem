import type { MsgKey } from "../i18n";

export type T = (key: MsgKey, vars?: Record<string, string | number>) => string;

/** unit_type 展示名：英文枚举值按 locale 映射（闭合集合；其余原样透传）。 */
export function unitTypeLabel(t: T, ty: string): string {
  if (ty === "learning") return t("type.learning");
  if (ty === "crystal") return t("type.crystal");
  return ty;
}