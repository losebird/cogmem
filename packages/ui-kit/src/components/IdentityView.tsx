import { useCallback, useEffect, useState, type ReactElement } from "react";
import { useI18n } from "../i18n";
import { fmtTs, unitTypeLabel } from "../i18n/tokens";
import { api, getWs } from "../api";
import { EmptyState } from "../shell/EmptyState";
import { PageHeader } from "../shell/ui";

interface MemRow {
  id: string;
  gist: string;
  unit_type: string;
  created_at: string;
}

const SECTIONS: { type: string; labelKey: "identity.section.crystal" | "identity.section.preference" | "identity.section.fact" }[] = [
  { type: "crystal", labelKey: "identity.section.crystal" },
  { type: "preference", labelKey: "identity.section.preference" },
  { type: "fact", labelKey: "identity.section.fact" },
];

/** 身份视图：结晶（悟晶）与蒸馏提取的偏好/事实聚合（零后端新增，读 memories）。 */
export default function IdentityView(): ReactElement {
  const { t } = useI18n();
  const [rows, setRows] = useState<Record<string, MemRow[]> | null>(null);

  const load = useCallback(() => {
    Promise.all(
      SECTIONS.map((s) =>
        api
          .get(`/v1/memories?workspace_id=${encodeURIComponent(getWs())}&type=${s.type}&state=active`)
          .then((v: { items?: MemRow[] }) => v.items ?? [])
          .catch(() => [] as MemRow[]),
      ),
    ).then((lists) => {
      const out: Record<string, MemRow[]> = {};
      SECTIONS.forEach((s, i) => {
        out[s.type] = lists[i];
      });
      setRows(out);
    });
  }, []);

  useEffect(load, [load]);

  const total = rows ? Object.values(rows).reduce((n, l) => n + l.length, 0) : 0;

  return (
    <div className="mx-auto max-w-3xl space-y-5">
      <PageHeader title={t("nav.identity")} subtitle={t("identity.subtitle")} />
      {rows === null ? (
        <p className="px-3 py-6 text-center text-sm text-[var(--muted)]">…</p>
      ) : total === 0 ? (
        <EmptyState icon="identity" title={t("identity.empty.title")} desc={t("identity.empty")} />
      ) : (
        SECTIONS.map((s) => {
          const list = rows[s.type] ?? [];
          if (list.length === 0) return null;
          return (
            <section key={s.type} className="space-y-2">
              <h3 className="text-sm font-semibold">
                {t(s.labelKey)}
                <span className="ml-2 text-xs font-normal text-[var(--muted)]">
                  {t("identity.count", { n: list.length })}
                </span>
              </h3>
              <ul className="divide-y divide-[var(--border)]">
                {list.map((m) => (
                  <li key={m.id} className="flex items-start gap-2 py-2">
                    <span className="mt-0.5 shrink-0 rounded bg-[var(--hover)] px-1.5 py-0.5 text-[10px] text-[var(--muted)]">
                      {unitTypeLabel(t, m.unit_type)}
                    </span>
                    <span className="min-w-0 flex-1 text-sm [overflow-wrap:anywhere]">{m.gist}</span>
                    <span
                      className="shrink-0 font-mono text-[11px] text-[var(--muted)]"
                      title={m.created_at ?? ""}
                    >
                      {fmtTs(m.created_at)}
                    </span>
                  </li>
                ))}
              </ul>
            </section>
          );
        })
      )}
    </div>
  );
}