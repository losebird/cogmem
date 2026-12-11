import { useCallback, useEffect, useState, type ReactElement } from "react";
import { useI18n, type MsgKey } from "../i18n";
import { api, getWs } from "../api";
import { EmptyState } from "../shell/EmptyState";
import { PageHeader, Spinner } from "../shell/ui";
import { useIngestTask } from "../useIngestTask";

interface DocRow {
  filename: string;
  chunks: number;
  last_ingested: string;
  /** A5 文档治理状态：active | superseded | expired | pending */
  status?: string;
  effective_from?: string | null;
  effective_to?: string | null;
}

const STATUS_STYLE: Record<string, string> = {
  active: "bg-[var(--success-bg)] text-[var(--success-fg)]",
  pending: "bg-[var(--warn-bg)] text-[var(--warn-fg)]",
  superseded: "bg-[var(--hover)] text-[var(--muted)] line-through",
  expired: "bg-[var(--hover)] text-[var(--muted)]",
};

// MsgKey 为字面量联合，动态模板串不过编译期检查 → 常量映射
const STATUS_LABEL: Record<string, MsgKey> = {
  active: "materials.status.active",
  superseded: "materials.status.superseded",
  expired: "materials.status.expired",
  pending: "materials.status.pending",
};

/** 资料视图（原型「文档导入/解析」面）：入档文档按 filename 聚合 + 摄取入口
    + 文档级治理（生效期/废止替代，PRD P0；过期与未生效文档检索期自动屏蔽）。 */
export default function MaterialsView(): ReactElement {
  const { t } = useI18n();
  const [docs, setDocs] = useState<DocRow[] | null>(null);
  const [notice, setNotice] = useState<{ tone: "neutral" | "danger"; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  // 在途反馈：解析期（Docling 转换秒级到分钟级）可见的进度行，含文件名
  const [ingesting, setIngesting] = useState<string | null>(null);
  const [effFrom, setEffFrom] = useState("");
  const [effTo, setEffTo] = useState("");
  const [supersedes, setSupersedes] = useState("");
  // 视觉 OCR 异步任务：逐页转录进度（progress 非空时进度行显示「第 i/N 页」）
  const { progress, track } = useIngestTask();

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

  const finishOk = (name: string, v: { inserted?: number; skipped?: number }) => {
    setNotice({
      tone: "neutral",
      text: t("materials.ingest.ok", { name, inserted: v.inserted ?? 0, skipped: v.skipped ?? 0 }),
    });
    setEffFrom("");
    setEffTo("");
    setSupersedes("");
    load();
    setBusy(false);
    setIngesting(null);
  };
  const finishFail = (msg: string) => {
    setNotice({ tone: "danger", text: `${t("materials.ingest.fail")}: ${msg}` });
    setBusy(false);
    setIngesting(null);
  };
  const onFile = (f: File) => {
    setBusy(true);
    setIngesting(f.name);
    const reader = new FileReader();
    reader.onload = () => {
      const dataUrl = String(reader.result ?? "");
      const b64 = dataUrl.includes(",") ? dataUrl.slice(dataUrl.indexOf(",") + 1) : dataUrl;
      api
        .post("/v1/ingest/document", {
          workspace_id: getWs(),
          filename: f.name,
          content_base64: b64,
          ...(effFrom ? { effective_from: effFrom } : {}),
          ...(effTo ? { effective_to: effTo } : {}),
          ...(supersedes ? { supersedes } : {}),
        })
        .then((v: any) => {
          // 视觉 OCR 异步任务：接管轮询（busy 由终态回调清）；同步回执：原样入档
          const isAsync = track(v, f.name, {
            onDone: (r: any) => finishOk(f.name, r),
            onFail: finishFail,
          });
          if (!isAsync) finishOk(f.name, v);
        })
        .catch((e: Error) => finishFail(String(e.message ?? e)));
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

      {/* A5 文档治理（可选）：生效期 + 废止替代 */}
      <div className="flex flex-wrap items-center gap-2 text-xs">
        <span className="text-[var(--muted)]">{t("materials.ingest.advanced")}</span>
        <label className="flex items-center gap-1">
          <span className="text-[var(--muted)]">{t("materials.eff.from")}</span>
          <input
            type="date"
            className="rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-xs text-[var(--fg)]"
            value={effFrom}
            onChange={(e) => setEffFrom(e.target.value)}
          />
        </label>
        <label className="flex items-center gap-1">
          <span className="text-[var(--muted)]">{t("materials.eff.to")}</span>
          <input
            type="date"
            className="rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-xs text-[var(--fg)]"
            value={effTo}
            onChange={(e) => setEffTo(e.target.value)}
          />
        </label>
        <label className="flex items-center gap-1">
          <span className="text-[var(--muted)]">{t("materials.supersedes")}</span>
          <select
            className="rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-xs text-[var(--fg)]"
            value={supersedes}
            onChange={(e) => setSupersedes(e.target.value)}
          >
            <option value="">{t("materials.supersedes.none")}</option>
            {(docs ?? [])
              .filter((d) => (d.status ?? "active") === "active")
              .map((d) => (
                <option key={d.filename} value={d.filename}>
                  {d.filename}
                </option>
              ))}
          </select>
        </label>
      </div>

      {ingesting && (
        <div className="flex items-center gap-2 rounded-md border border-[var(--border)] bg-[var(--hover)] px-3 py-2 text-xs text-[var(--fg)]/85">
          <Spinner />
          <span>
            {progress
              ? t("materials.ingest.transcribing", {
                  name: progress.filename,
                  done: progress.done,
                  total: progress.total,
                })
              : t("materials.ingest.parsing", { name: ingesting })}
          </span>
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
              <th className="py-1.5 font-medium">{t("materials.col.status")}</th>
              <th className="py-1.5 font-medium">{t("materials.col.chunks")}</th>
              <th className="py-1.5 font-medium">{t("materials.col.last")}</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-[var(--border)]">
            {docs.map((d) => (
              <tr key={d.filename}>
                <td className="py-2 [overflow-wrap:anywhere]">{d.filename}</td>
                <td className="py-2">
                  <span
                    className={
                      "rounded px-1.5 py-0.5 text-[10px] " +
                      (STATUS_STYLE[d.status ?? "active"] ?? STATUS_STYLE.active)
                    }
                    title={
                      d.effective_from || d.effective_to
                        ? `${d.effective_from ?? ""} → ${d.effective_to ?? ""}`
                        : undefined
                    }
                  >
                    {t(STATUS_LABEL[d.status ?? "active"] ?? STATUS_LABEL.active)}
                  </span>
                </td>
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