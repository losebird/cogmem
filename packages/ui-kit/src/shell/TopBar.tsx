import { useState, type ReactElement } from "react";
import { clearCfg, getBase, getToken, getWs, saveCfg } from "../api";
import { useI18n } from "../i18n";
import type { ShellPrefs } from "../prefs";
import { Icon } from "./icons";

export function TopBar({
  rail,
  prefs,
  patch,
  health,
  settingsOpen,
  setSettingsOpen,
  onToggleRail,
  onOpenPalette,
}: {
  rail: boolean;
  prefs: ShellPrefs;
  patch: (p: Partial<ShellPrefs>) => void;
  health: { ok: boolean; detail: string };
  settingsOpen: boolean;
  setSettingsOpen: (v: boolean) => void;
  onToggleRail: () => void;
  onOpenPalette: () => void;
}): ReactElement {
  const { t } = useI18n();
  const [base, setBase] = useState(getBase);
  const [token, setToken] = useState(getToken);
  const [ws, setWs] = useState(getWs);

  const btn =
    "no-drag flex h-8 items-center gap-1.5 rounded-md px-2 text-sm text-[var(--fg)]/80 hover:bg-[var(--hover)] hover:text-[var(--fg)]";
  const inputCls =
    "w-full rounded-md border border-[var(--border)] bg-[var(--hover)] px-2 py-1 text-sm text-[var(--fg)]";

  return (
    <header className="relative flex h-12 shrink-0 items-center gap-1 border-b border-[var(--border)] bg-[var(--panel)] px-2">
      <button
        className={btn}
        title={t("action.rail")}
        onClick={onToggleRail}
        aria-label={t("action.rail")}
      >
        <Icon name="rail" />
      </button>

      {/* 窗口拖拽区（Tauri 下生效；浏览器中无副作用） */}
      <div className="drag-region h-full flex-1" />

      <button className={btn} title={t("nav.search")} onClick={onOpenPalette}>
        <Icon name="search" />
        {!rail && (
          <kbd className="rounded border border-[var(--border)] px-1 text-[10px] text-[var(--muted)]">
            Ctrl K
          </kbd>
        )}
      </button>

      <div
        className="no-drag flex items-center rounded-md border border-[var(--border)] p-0.5"
        role="group"
        aria-label={t("top.density")}
      >
        {(["comfortable", "compact"] as const).map((d) => (
          <button
            key={d}
            className={
              "rounded px-2 py-1 text-xs " +
              (prefs.density === d
                ? "bg-[var(--accent-soft)] text-[var(--accent-fg)]"
                : "text-[var(--muted)] hover:text-[var(--fg)]")
            }
            onClick={() => patch({ density: d })}
          >
            {t(`top.density.${d}`)}
          </button>
        ))}
      </div>

      <button
        className={btn}
        title={prefs.theme === "dark" ? t("top.theme.toLight") : t("top.theme.toDark")}
        aria-label={prefs.theme === "dark" ? t("top.theme.toLight") : t("top.theme.toDark")}
        onClick={() => patch({ theme: prefs.theme === "dark" ? "light" : "dark" })}
      >
        <Icon name={prefs.theme === "dark" ? "sun" : "moon"} />
      </button>

      <button
        className={btn}
        title={t("action.lang")}
        onClick={() => patch({ lang: prefs.lang === "zh" ? "en" : "zh" })}
      >
        <Icon name="globe" />
        <span className="text-xs">{prefs.lang === "zh" ? "EN" : "中文"}</span>
      </button>

      <button
        className={btn}
        title={t("action.settings.advanced")}
        aria-label={t("action.settings.advanced")}
        onClick={() => setSettingsOpen(!settingsOpen)}
      >
        <Icon name="settings" />
      </button>

      <span
        className={
          "no-drag ml-1 max-w-40 truncate text-xs " +
          (health.ok ? "text-[var(--muted)]" : "text-[var(--danger-fg)]")
        }
        title={health.detail}
      >
        {health.ok ? `● ${t("settings.connected")}` : `○ ${t("settings.connection.failed")}`}
        {health.ok && health.detail ? ` v${health.detail}` : ""}
      </span>

      {settingsOpen && (
        <div className="no-drag absolute right-2 top-12 z-20 w-80 rounded-lg border border-[var(--border)] bg-[var(--panel)] p-3 shadow-xl">
          <div className="flex flex-col gap-2 text-sm">
            <p className="text-xs text-[var(--muted)]">{t("settings.advanced.note")}</p>
            <label className="flex flex-col gap-1">
              <span className="text-xs text-[var(--muted)]">{t("settings.base")}</span>
              <input className={inputCls} value={base} onChange={(e) => setBase(e.target.value)} />
            </label>
            <label className="flex flex-col gap-1">
              <span className="text-xs text-[var(--muted)]">{t("settings.token")}</span>
              <input
                className={inputCls}
                type="password"
                value={token}
                onChange={(e) => setToken(e.target.value)}
              />
            </label>
            <label className="flex flex-col gap-1">
              <span className="text-xs text-[var(--muted)]">{t("settings.ws")}</span>
              <input className={inputCls} value={ws} onChange={(e) => setWs(e.target.value)} />
            </label>
            <div className="flex items-center gap-2">
              <button
                className="rounded-md bg-[var(--accent-soft)] px-3 py-1.5 text-sm text-[var(--accent-fg)] hover:opacity-90"
                onClick={() => {
                  saveCfg(base, token, ws);
                  location.reload();
                }}
              >
                {t("settings.save")}
              </button>
              <button
                className="rounded-md border border-[var(--border)] px-3 py-1.5 text-sm text-[var(--muted)] hover:text-[var(--fg)]"
                onClick={() => {
                  clearCfg();
                  location.reload();
                }}
              >
                {t("settings.advanced.reset")}
              </button>
            </div>
          </div>
        </div>
      )}
    </header>
  );
}