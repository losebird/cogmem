import { useCallback, useEffect, useState, type ReactElement } from "react";
import { useI18n } from "../i18n";
import { api, getWs } from "../api";
import { EmptyState } from "../shell/EmptyState";
import { PageHeader } from "../shell/ui";

interface DocRow {
  filename: string;
  chunks: number;
  last_ingested: string;
}

/** 资料视图（原型「文档导入/解析」面）：入档文档按 filename 聚合 + 摄取入口。 */
export default function MaterialsView(): ReactElement {
  const { t } = useI18n();
  const [docs, setDocs] = useState<DocRow[] | null>(null);
  const [notice, setNotice] = useState<{ tone: "neutral" | "danger"; text: string } | null>(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(() => {
    api
      .get(`/v1/ingest/documents?workspace_id=${encodeURIComponent(getWs())}`)
      .then((v: { documents?: DocRow[] }) => setDocs(v.documents ?? []))
      .catch((e: Error) => {
        setDocs([]);
        setNotice({ tone: "danger", text: String(e.message ?? e) });
      });
  }, []);

  useEffect(load, [load]);

  const onFile = (f: File) => {
    setBusy(true);
    const reader = new FileReader();
    reader.onload = () => {
      const dataUrl = String(reader.result ?? "");
      const b64 = dataUrl.includes(",") ? dataUrl.slice(dataUrl.indexOf(",") + 1) : dataUrl;
      api
        .post("/v1/ingest/document", {
          workspace_id: getWs(),
          filename: f.name,
          content_base64: b64,
        })
        .then((v: { inserted?: number; skipped?: number }) => {
          setNotice({
            tone: "neutral",
            text: t("materials.ingest.ok", {
              name: f.name,
              inserted: v.inserted ?? 0,
              skipped: v.skipped ?? 0,
            }),
          });
          load();
        })
        .catch((e: Error) =>
          setNotice({ tone: "danger", text: `${t("materials.ingest.fail")}: ${String(e.message ?? e)}` }),
        )
        .finally(() => setBusy(false));
    };
    reader.readAsDataURL(f);
  };

  return (
    <div className="mx-auto max-w-3xl space-y-4">
      <PageHeader title={t("nav.materials")} subtitle={t("materials.subtitle")} />
      {notice && (
        <div
          className={
            "rounded-md border px-3 py-2 text-xs " +
            (notice.tone === "danger"
              ? "border-[var(--warn-border)] bg-[var(--warn-bg)] text-[var(--warn-fg)]"
              : "border-[var(--border)] bg-[var(--hover)] text-[var(--fg)]/85")
          }
        >
          {notice.text}
        </div>
      )}
      <label
        className={
          "flex cursor-pointer items-center gap-2 rounded-lg border border-dashed border-[var(--border)] px-4 py-3 text-sm text-[var(--fg)]/85 hover:border-[var(--accent)] " +
          (busy ? "pointer-events-none opacity-60" : "")
        }
      >
        <input
          type="file"
          className="hidden"
          onChange={(e) => {
            const f = e.target.files?.[0];
            e.target.value = "";
            if (f) onFile(f);
          }}
        />
        <span className="font-medium">{t("materials.ingest")}</span>
        <span className="text-xs text-[var(--muted)]">{t("materials.ingest.hint")}</span>
      </label>
      {docs === null ? (
        <p className="px-3 py-6 text-center text-sm text-[var(--muted)]">…</p>
      ) : docs.length === 0 ? (
        <EmptyState icon="materials" title={t("materials.empty.title")} desc={t("materials.empty")} />
      ) : (
        <table className="w-full text-left text-xs">
          <thead className="text-[var(--muted)]">
            <tr>
              <th className="py-1.5 font-medium">{t("materials.col.doc")}</th>
              <th className="py-1.5 font-medium">{t("materials.col.chunks")}</th>
              <th className="py-1.5 font-medium">{t("materials.col.last")}</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-[var(--border)]">
            {docs.map((d) => (
              <tr key={d.filename}>
                <td className="py-2 [overflow-wrap:anywhere]">{d.filename}</td>
                <td className="py-2 font-mono">{d.chunks}</td>
                <td className="py-2 font-mono text-[var(--muted)]">
                  {(d.last_ingested ?? "").slice(0, 19).replace("T", " ")}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}