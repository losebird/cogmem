import { useEffect, useState } from "react";
import type { Lang } from "./i18n";

export type Theme = "light" | "dark";
export type Density = "comfortable" | "compact";

export interface ShellPrefs {
  theme: Theme;
  density: Density;
  lang: Lang;
  rail: boolean; // 侧栏折叠为图标轨
}

const K = "cogmem.shell";

function systemTheme(): Theme {
  return window.matchMedia?.("(prefers-color-scheme: light)").matches
    ? "light"
    : "dark";
}

function systemLang(): Lang {
  return (navigator.language || "zh").toLowerCase().startsWith("zh")
    ? "zh"
    : "en";
}

export function loadShellPrefs(): ShellPrefs {
  let p: Partial<ShellPrefs> = {};
  try {
    p = JSON.parse(localStorage.getItem(K) || "{}");
  } catch {
    /* 损坏的存档按默认值走 */
  }
  return {
    theme: p.theme ?? systemTheme(),
    density: p.density ?? "comfortable",
    lang: p.lang ?? systemLang(),
    rail: p.rail ?? false,
  };
}

export function applyShellPrefs(p: ShellPrefs) {
  const el = document.documentElement;
  el.dataset.theme = p.theme;
  el.dataset.density = p.density;
  el.lang = p.lang === "zh" ? "zh-CN" : "en";
}

export function useShellPrefs(): [
  ShellPrefs,
  (patch: Partial<ShellPrefs>) => void,
] {
  const [prefs, setPrefs] = useState(loadShellPrefs);
  useEffect(() => {
    applyShellPrefs(prefs);
    localStorage.setItem(K, JSON.stringify(prefs));
  }, [prefs]);
  return [prefs, (patch) => setPrefs((p) => ({ ...p, ...patch }))];
}