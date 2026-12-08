import { createContext, useContext, type ReactNode } from "react";
import { en, zh, type MsgKey } from "./dict";

export type { MsgKey };
export { en, zh };

export type Lang = "zh" | "en";

interface I18nCtx {
  lang: Lang;
  t: (key: MsgKey, vars?: Record<string, string | number>) => string;
}

const Ctx = createContext<I18nCtx>({ lang: "zh", t: (k) => String(k) });

export function I18nProvider({
  lang,
  children,
}: {
  lang: Lang;
  children: ReactNode;
}) {
  const t = (key: MsgKey, vars?: Record<string, string | number>) => {
    let s = (lang === "zh" ? zh[key] : en[key]) ?? key;
    if (vars) {
      for (const [k, v] of Object.entries(vars)) {
        s = s.replaceAll(`{${k}}`, String(v));
      }
    }
    return s;
  };
  return <Ctx.Provider value={{ lang, t }}>{children}</Ctx.Provider>;
}

export function useI18n(): I18nCtx {
  return useContext(Ctx);
}