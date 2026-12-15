import { Fragment, useCallback, useEffect, useState, type ReactElement } from "react";
import { useI18n, type MsgKey } from "../i18n";
import { api, getWs } from "../api";
import { fmtTs } from "../i18n/tokens";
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
  /** 源文件路径（2026-12-15 原文链接功能）：CLI 摄取自动登记 / 手动补录；
      打开原文据此经 daemon ShellExecute 打开真原文 */
  source_path?: string | null;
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

/** 文档下钻的记忆块行（/v1/ingest/documents/units）。 */
interface UnitRow {
  id: string;
  unit_type: string;
  lifecycle_state: string;
  created_at: string;
  gist: string;
}

const LIFECYCLE_LABEL: Record<string, MsgKey> = {
  active: "materials.lifecycle.active",
  draft: "materials.lifecycle.draft",
  removed: "materials.lifecycle.removed",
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
  // C 批文档治理（2026-12-14 用户拍板）：下钻（每文档记忆块）+ 忘记
  // （软删除：units→removed、登记行 forgotten；两步内联确认防误触）
  const [expanded, setExpanded] = useState<string | null>(null);
  const [units, setUnits] = useState<UnitRow[] | null>(null);
  const [confirmForget, setConfirmForget] = useState<string | null>(null);
  const [forgetBusy, setForgetBusy] = useState(false);
  // 查看原文（2026-12-15 功能补全）：由记忆块还原（/v1/ingest/documents/raw）
  const [viewOrig, setViewOrig] = useState<string | null>(null);
  const [original, setOriginal] = useState<string | null>(null);
  // 打开原文（2026-12-15 原文链接功能 C）：daemon 侧 ShellExecute 打开真原文
  const [openBusy, setOpenBusy] = useState<string | null>(null);
  // 补录源路径（B1）：控制台上传无路径，手动粘贴登记（set-path 端点）
  const [setPathFor, setSetPathFor] = useState<string | null>(null);
  const [setPathVal, setSetPathVal] = useState("");
  const [setPathBusy, setSetPathBusy] = useState(false);

  const toggleDrill = (filename: string) => {
    if (expanded === filename) {
      setExpanded(null);
      setUnits(null);
      return;
    }
    setExpanded(filename);
    setUnits(null);
    api
      .get(
        `/v1/ingest/documents/units?workspace_id=${encodeURIComponent(getWs())}&filename=${encodeURIComponent(filename)}`,
      )
      .then((v: { units?: UnitRow[] }) => setUnits(v.units ?? []))
      .catch(() => setUnits([]));
  };

  const toggleOrig = (filename: string) => {
    if (viewOrig === filename) {
      setViewOrig(null);
      setOriginal(null);
      return;
    }
    setViewOrig(filename);
    setOriginal(null);
    api
      .get(
        `/v1/ingest/documents/raw?workspace_id=${encodeURIComponent(getWs())}&filename=${encodeURIComponent(filename)}`,
      )
      .then((v: { content?: string }) => setOriginal(v.content ?? ""))
      .catch(() => setOriginal(""));
  };

  // 打开原文：经 daemon 用系统默认应用打开登记的源文件（真原文，非还原）
  const openOriginal = (filename: string) => {
    setOpenBusy(filename);
    api
      .post("/v1/ingest/documents/open", { workspace_id: getWs(), filename })
      .then(() => setNotice({ tone: "neutral", text: t("materials.open.done") }))
      .catch((e: Error) =>
        setNotice({
          tone: "danger",
          text: `${t("materials.open.fail")}: ${String(e.message ?? e)}`,
        }),
      )
      .finally(() => setOpenBusy(null));
  };

  // 补录源路径：粘贴绝对路径登记（B1）。已有路径时同入口改路径。
  const toggleSetPath = (filename: string, current: string | null | undefined) => {
    if (setPathFor === filename) {
      setSetPathFor(null);
      setSetPathVal("");
      return;
    }
    setSetPathFor(filename);
    setSetPathVal(current ?? "");
  };
  const saveSetPath = (filename: string) => {
    const p = setPathVal.trim();
    if (!p) return;
    setSetPathBusy(true);
    api
      .post("/v1/ingest/documents/set-path", {
        workspace_id: getWs(),
        filename,
        source_path: p,
      })
      .then(() => {
        setNotice({ tone: "neutral", text: t("materials.setpath.ok") });
        setSetPathFor(null);
        setSetPathVal("");
        load();
      })
      .catch((e: Error) =>
        setNotice({
          tone: "danger",
          text: `${t("materials.setpath.fail")}: ${String(e.message ?? e)}`,
        }),
      )
      .finally(() => setSetPathBusy(false));
  };

  const doForget = (filename: string) => {
    setForgetBusy(true);
    api
      .post("/v1/ingest/documents/forget", { workspace_id: getWs(), filename })
      .then((v: { forgotten?: number }) => {
        setNotice({
          tone: "neutral",
          text: t("materials.forget.ok", { n: v.forgotten ?? 0 }),
        });
        setConfirmForget(null);
        setExpanded(null);
        setUnits(null);
        load();
      })
      .catch((e: Error) =>
        setNotice({
          tone: "danger",
          text: `${t("materials.forget.fail")}: ${String(e.message ?? e)}`,
        }),
      )
      .finally(() => setForgetBusy(false));
  };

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
              <th className="py-1.5 font-medium">{t("materials.col.source")}</th>
              <th className="py-1.5 font-medium">{t("materials.col.actions")}</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-[var(--border)]">
            {docs.map((d) => (
              <Fragment key={d.filename}>
              <tr>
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
                {/* 源路径（2026-12-15 原文链接功能）：有路径 → 显示 + 打开原文；
                    无路径（控制台上传拿不到）→ 补录入口（B1 手动登记） */}
                <td className="py-2">
                  <div className="flex items-center gap-1.5">
                    {d.source_path ? (
                      <>
                        <span
                          className="max-w-40 truncate text-[10px] text-[var(--muted)]"
                          title={d.source_path}
                        >
                          {d.source_path}
                        </span>
                        <button
                          className="rounded border border-[var(--border)] px-1.5 py-0.5 text-[10px] text-[var(--muted)] hover:text-[var(--fg)] disabled:opacity-50"
                          title={t("materials.open.hint")}
                          disabled={openBusy === d.filename}
                          onClick={() => openOriginal(d.filename)}
                        >
                          {t("materials.open")}
                        </button>
                        <button
                          className="rounded border border-[var(--border)] px-1.5 py-0.5 text-[10px] text-[var(--muted)] hover:text-[var(--fg)]"
                          title={t("materials.setpath.hint")}
                          onClick={() => toggleSetPath(d.filename, d.source_path)}
                        >
                          {t("materials.setpath")}
                        </button>
                      </>
                    ) : (
                      <>
                        <span className="text-[10px] text-[var(--muted)]">
                          {t("materials.source.none")}
                        </span>
                        <button
                          className="rounded border border-[var(--border)] px-1.5 py-0.5 text-[10px] text-[var(--muted)] hover:text-[var(--fg)]"
                          title={t("materials.setpath.hint")}
                          onClick={() => toggleSetPath(d.filename, null)}
                        >
                          {t("materials.setpath")}
                        </button>
                      </>
                    )}
                  </div>
                </td>
                <td className="py-2">
                  <div className="flex items-center gap-1.5">
                    <button
                      className="rounded border border-[var(--border)] px-1.5 py-0.5 text-[10px] text-[var(--muted)] hover:text-[var(--fg)]"
                      title={t("materials.drill.hint")}
                      onClick={() => toggleDrill(d.filename)}
                    >
                      {expanded === d.filename
                        ? t("materials.drill.close")
                        : t("materials.drill")}
                    </button>
                    <button
                      className="rounded border border-[var(--border)] px-1.5 py-0.5 text-[10px] text-[var(--muted)] hover:text-[var(--fg)]"
                      title={t("materials.orig.note")}
                      onClick={() => toggleOrig(d.filename)}
                    >
                      {viewOrig === d.filename
                        ? t("materials.orig.close")
                        : t("materials.orig")}
                    </button>
                    {confirmForget === d.filename ? (
                      <>
                        <button
                          className="rounded border border-[var(--warn-border)] bg-[var(--warn-bg)] px-1.5 py-0.5 text-[10px] text-[var(--warn-fg)] disabled:opacity-50"
                          title={t("materials.forget.hint")}
                          disabled={forgetBusy}
                          onClick={() => doForget(d.filename)}
                        >
                          {t("materials.forget.confirm")}
                        </button>
                        <button
                          className="px-0.5 text-[10px] text-[var(--muted)] hover:text-[var(--fg)]"
                          onClick={() => setConfirmForget(null)}
                        >
                          ✕
                        </button>
                      </>
                    ) : (
                      <button
                        className="rounded border border-[var(--border)] px-1.5 py-0.5 text-[10px] text-[var(--muted)] hover:text-[var(--warn-fg)]"
                        title={t("materials.forget.hint")}
                        onClick={() => setConfirmForget(d.filename)}
                      >
                        {t("materials.forget")}
                      </button>
                    )}
                  </div>
                </td>
              </tr>
              {setPathFor === d.filename && (
                <tr>
                  <td colSpan={6} className="bg-[var(--hover)] px-3 py-2">
                    <div className="mb-1 text-[10px] text-[var(--muted)]">
                      {t("materials.setpath.hint")}
                    </div>
                    <div className="flex items-center gap-1.5">
                      <input
                        className="min-w-0 flex-1 rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-xs text-[var(--fg)]"
                        value={setPathVal}
                        placeholder={t("materials.setpath.placeholder")}
                        onChange={(e) => setSetPathVal(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") saveSetPath(d.filename);
                        }}
                      />
                      <button
                        className="rounded border border-[var(--border)] px-1.5 py-0.5 text-[10px] text-[var(--muted)] hover:text-[var(--fg)] disabled:opacity-50"
                        disabled={setPathBusy || setPathVal.trim().length === 0}
                        onClick={() => saveSetPath(d.filename)}
                      >
                        {t("materials.setpath.save")}
                      </button>
                      <button
                        className="px-0.5 text-[10px] text-[var(--muted)] hover:text-[var(--fg)]"
                        onClick={() => {
                          setSetPathFor(null);
                          setSetPathVal("");
                        }}
                      >
                        ✕
                      </button>
                    </div>
                  </td>
                </tr>
              )}
              {expanded === d.filename && (
                <tr>
                  <td colSpan={6} className="bg-[var(--hover)] px-3 py-2">
                    {units === null ? (
                      <Spinner />
                    ) : units.length === 0 ? (
                      <span className="text-xs text-[var(--muted)]">
                        {t("materials.units.empty")}
                      </span>
                    ) : (
                      <ul className="space-y-1">
                        {units.map((u) => (
                          <li key={u.id} className="flex items-start gap-2 text-xs">
                            <span
                              className={
                                "shrink-0 rounded px-1.5 py-0.5 text-[10px] " +
                                (u.lifecycle_state === "removed"
                                  ? STATUS_STYLE.superseded
                                  : STATUS_STYLE.active)
                              }
                            >
                              {t(LIFECYCLE_LABEL[u.lifecycle_state] ?? "materials.lifecycle.active")}
                            </span>
                            <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">
                              {u.gist}
                            </span>
                            <span
                              className="shrink-0 font-mono text-[var(--muted)]"
                              title={u.created_at}
                            >
                              {fmtTs(u.created_at)}
                            </span>
                          </li>
                        ))}
                      </ul>
                    )}
                  </td>
                </tr>
              )}
              {viewOrig === d.filename && (
                <tr>
                  <td colSpan={6} className="bg-[var(--hover)] px-3 py-2">
                    <div className="mb-1 text-[10px] text-[var(--muted)]">
                      {t("materials.orig.note")}
                    </div>
                    {original === null ? (
                      <Spinner />
                    ) : original === "" ? (
                      <span className="text-xs text-[var(--muted)]">
                        {t("materials.orig.empty")}
                      </span>
                    ) : (
                      <pre className="max-h-72 overflow-auto whitespace-pre-wrap [overflow-wrap:anywhere] text-xs text-[var(--fg)]/90">
                        {original}
                      </pre>
                    )}
                  </td>
                </tr>
              )}
              </Fragment>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}