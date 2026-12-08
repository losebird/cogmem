import { useEffect, useState, type ComponentProps, type ReactElement } from "react";
import { api, getWs } from "../api";
import { useI18n } from "../i18n";
import { NAV_GROUPS, type ViewId } from "./nav";
import { Icon, type IconName } from "./icons";

export function Sidebar({
  view,
  rail,
  onNavigate,
  onOpenPalette,
}: {
  view: ViewId;
  rail: boolean;
  onNavigate: (v: ViewId) => void;
  onOpenPalette: () => void;
}): ReactElement {
  const { t } = useI18n();

  // 借鉴清单：导航 digest 徽标（待审提案 + 裁决 + 待重验技能）
  const [pending, setPending] = useState(0);
  useEffect(() => {
    let live = true;
    api
      .get(`/v1/digest?workspace_id=${encodeURIComponent(getWs())}`)
      .then((d: any) =>
        live &&
        setPending(
          (d?.pending_proposals?.length ?? 0) +
            (d?.pending_interventions ?? 0) +
            (d?.skills_needs_reverify ?? 0),
        ),
      )
      .catch(() => {});
    return () => {
      live = false;
    };
  }, []);

  const item = (id: ViewId, icon: IconName, label: string, badge?: number) => (
    <button
      title={label}
      onClick={() => onNavigate(id)}
      className={
        "flex items-center gap-2.5 rounded-md px-2.5 py-1.5 text-sm " +
        (rail ? "justify-center px-0 w-9" : "") +
        (view === id
          ? " bg-[var(--accent-soft)] text-[var(--accent-fg)]"
          : " text-[var(--fg)]/80 hover:bg-[var(--hover)] hover:text-[var(--fg)]")
      }
    >
      <Icon name={icon} />
      {!rail && <span className="truncate">{label}</span>}
      {!rail && badge !== undefined && badge > 0 && (
        <span className="ml-auto rounded-full bg-[var(--accent)] px-1.5 text-[10px] font-medium text-white">
          {badge > 99 ? "99+" : badge}
        </span>
      )}
    </button>
  );

  return (
    <aside
      className={
        "flex shrink-0 flex-col gap-1 border-r border-[var(--border)] bg-[var(--panel)] py-3 " +
        (rail ? "w-14 items-center" : "w-56 px-2.5")
      }
    >
      <div
        className={
          "mb-2 flex items-center gap-2 px-1 " + (rail ? "justify-center" : "")
        }
      >
        <span className="h-5 w-5 shrink-0 rounded-md bg-[var(--accent)]" />
        {!rail && (
          <span className="text-sm font-semibold tracking-wide">
            {t("app.title")}
          </span>
        )}
      </div>

      <button
        title={t("nav.search")}
        onClick={onOpenPalette}
        className={
          "flex items-center gap-2.5 rounded-md py-1.5 text-sm text-[var(--muted)] hover:bg-[var(--hover)] hover:text-[var(--fg)] " +
          (rail
            ? "w-9 justify-center"
            : "w-full border border-[var(--border)] px-2.5")
        }
      >
        <Icon name="search" />
        {!rail && (
          <>
            <span className="flex-1 text-left">{t("nav.search")}</span>
            <kbd className="rounded border border-[var(--border)] px-1 text-[10px]">
              Ctrl K
            </kbd>
          </>
        )}
      </button>

      {item("home", "home", t("nav.home"))}

      {NAV_GROUPS.map((g) => (
        <div
          key={g.id}
          className={
            rail
              ? "mt-2 w-6 border-t border-[var(--border)]"
              : "mt-3"
          }
        >
          {!rail && (
            <div className="mb-1 px-2.5 text-[11px] font-medium uppercase tracking-wider text-[var(--muted)]">
              {t(g.labelKey)}
            </div>
          )}
          <div className="flex flex-col gap-0.5">
            {g.entries.map((e) =>
              item(e.id, e.icon, t(e.labelKey), e.id === "digest" ? pending : undefined),
            )}
          </div>
        </div>
      ))}
    </aside>
  );
}