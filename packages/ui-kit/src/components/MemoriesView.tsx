import { useCallback, useEffect, useMemo, useState, type ReactElement } from "react";
import { api, getWs, uuid, ApiError } from "../api";
import { useI18n, type MsgKey } from "../i18n";
import {
  scopeLabel,
  unitTypeLabel,
  epistemicsSpeakerLabel,
  epistemicsTooltip,
  type Epistemics,
} from "../i18n/tokens";
import { Icon } from "../shell/icons";
import { Btn, Card, PageHeader, TabRow } from "../shell/ui";
import VfsPanel from "./VfsPanel";

/** P2 记忆视图（借鉴清单）：tab + 搜索 + 类型/范围 pills + 排序 + 悬停行操作 +
   批量 preview→commit + 右侧 360px 检查器（非模态）。 */

interface MemoryRow {
  id: string;
  unit_type: string;
  scope_tier: string;
  lifecycle_state: string;
  muted: boolean;
  gist: string;
  labels: string[];
  importance: number;
  confidence: number;
  trust_tier: string;
  created_at: string;
  updated_at: string;
  revision: string;
  /** L1 认识论归因（无标注为 null/缺省——列表端点加性字段）。 */
  epistemics?: Epistemics | null;
}

interface ListResp {
  items: MemoryRow[];
  total: number;
  limit: number;
  offset: number;
  counts: Record<string, number>;
}

interface PreviewItem {
  id: string;
  gist?: string;
  unit_type?: string;
  lifecycle_state?: string;
  muted?: boolean;
  eligible: boolean;
  reason?: string;
  revision: string;
}

interface PreviewResp {
  op: string;
  target_state: string | null;
  count: number;
  skipped: number;
  items: PreviewItem[];
}

type Tab = "all" | "active" | "archived";
type Op = "move" | "delete";

const TYPES = ["fact", "preference", "decision", "plan", "learning", "event", "context", "crystal"];
const SCOPES = ["company", "workspace", "personal"];
const SORTS: { id: string; labelKey: MsgKey }[] = [
  { id: "newest", labelKey: "memories.sort.newest" },
  { id: "oldest", labelKey: "memories.sort.oldest" },
  { id: "updated", labelKey: "memories.sort.updated" },
  { id: "importance", labelKey: "memories.sort.importance" },
  { id: "gist", labelKey: "memories.sort.gist" },
];
const PAGE = 50;

export default function MemoriesView({
  initialInspector,
}: {
  /** P7：对话引用 chip 深链——挂载时打开该记忆的检查器 */
  initialInspector?: string | null;
} = {}): ReactElement {
  const { t } = useI18n();
  const [tab, setTab] = useState<Tab>("all");
  const [view, setView] = useState<"cards" | "vfs">("cards");
  const [q, setQ] = useState("");
  const [qDebounced, setQDebounced] = useState("");
  const [typeF, setTypeF] = useState("");
  const [scopeF, setScopeF] = useState("");
  const [sort, setSort] = useState("newest");
  const [offset, setOffset] = useState(0);

  const [data, setData] = useState<ListResp | null>(null);
  const [loadError, setLoadError] = useState("");
  const [sel, setSel] = useState<Set<string>>(new Set());
  const [inspectorId, setInspectorId] = useState<string | null>(
    initialInspector ?? null,
  );
  const [preview, setPreview] = useState<{ op: Op; target?: string; ids: string[] } | null>(null);
  const [previewData, setPreviewData] = useState<PreviewResp | null>(null);
  const [busy, setBusy] = useState(false);
  const [toast, setToast] = useState("");

  useEffect(() => {
    const h = window.setTimeout(() => setQDebounced(q), 300);
    return () => window.clearTimeout(h);
  }, [q]);

  const refresh = useCallback(() => {
    const ws = encodeURIComponent(getWs());
    const p = new URLSearchParams({ workspace_id: getWs(), state: tab, sort });
    if (qDebounced.trim()) p.set("q", qDebounced.trim());
    if (typeF) p.set("type", typeF);
    if (scopeF) p.set("scope", scopeF);
    p.set("limit", String(PAGE));
    p.set("offset", String(offset));
    api
      .get(`/v1/memories?${p.toString()}`)
      .then((d: ListResp) => {
        setData(d);
        setLoadError("");
      })
      .catch((e) => setLoadError(String((e as Error).message ?? e)));
  }, [tab, sort, qDebounced, typeF, scopeF, offset]);

  useEffect(refresh, [refresh]);

  const showToast = (msg: string) => {
    setToast(msg);
    window.setTimeout(() => setToast(""), 2500);
  };

  const changeTab = (id: string) => {
    setTab(id as Tab);
    setOffset(0);
    setSel(new Set());
  };

  const setMute = async (row: MemoryRow, mute: boolean) => {
    try {
      await api.post(`/v1/memories/${encodeURIComponent(row.id)}/mute`, {
        workspace_id: getWs(),
        mute,
      });
      refresh();
    } catch (e) {
      showToast(String((e as Error).message ?? e));
    }
  };

  const openPreview = (op: Op, ids: string[], target?: string) =>
    setPreview({ op, ids, target });

  // preview 拉取（选中集合变化时）
  useEffect(() => {
    if (!preview) {
      setPreviewData(null);
      return;
    }
    let live = true;
    api
      .post("/v1/memories/bulk/preview", {
        workspace_id: getWs(),
        op: preview.op,
        target_state: preview.target,
        ids: preview.ids,
      })
      .then((d: PreviewResp) => live && setPreviewData(d))
      .catch((e) => live && showToast(String((e as Error).message ?? e)));
    return () => {
      live = false;
    };
  }, [preview]);

  const commit = async () => {
    if (!preview || !previewData) return;
    setBusy(true);
    try {
      const expected = previewData.items
        .filter((i) => i.eligible)
        .map((i) => ({ id: i.id, revision: i.revision }));
      const res = await api.post("/v1/memories/bulk/commit", {
        workspace_id: getWs(),
        op: preview.op,
        target_state: preview.target,
        idempotency_key: uuid(),
        expected,
      });
      showToast(
        preview.op === "delete"
          ? t("memories.toast.delete.ok", { n: res.ok })
          : t("memories.toast.move.ok", { n: res.ok }),
      );
      setPreview(null);
      setSel(new Set());
      setInspectorId(null);
      refresh();
    } catch (e) {
      if (e instanceof ApiError && e.status === 409) {
        showToast(t("memories.toast.stale"));
        setPreview(null);
        refresh();
      } else {
        showToast(String((e as Error).message ?? e));
      }
    } finally {
      setBusy(false);
    }
  };

  const inspectorRow = useMemo(
    () => data?.items.find((r) => r.id === inspectorId) ?? null,
    [data, inspectorId],
  );

  const pageShown = data ? Math.min(PAGE, data.total - data.offset) : 0;

  const rowActions = (row: MemoryRow) => (
    <span className="ml-auto flex shrink-0 gap-1 opacity-0 transition-opacity group-hover:opacity-100 group-focus-within:opacity-100">
      <Btn variant="secondary" title={row.muted ? t("memories.row.unmute") : t("memories.row.mute")}
        onClick={() => setMute(row, !row.muted)}>
        <Icon name="mute" size={13} />
      </Btn>
      {row.lifecycle_state !== "removed" && (
        <Btn
          variant="secondary"
          title={row.lifecycle_state === "archived" ? t("memories.row.activate") : t("memories.row.archive")}
          onClick={() =>
            openPreview("move", [row.id], row.lifecycle_state === "archived" ? "active" : "archived")
          }
        >
          {row.lifecycle_state === "archived" ? t("memories.row.activate") : t("memories.row.archive")}
        </Btn>
      )}
      <Btn variant="danger" title={t("memories.row.delete")}
        onClick={() => openPreview("delete", [row.id])}>
        {t("memories.row.delete")}
      </Btn>
    </span>
  );

  if (view === "vfs") {
    return (
      <div className="flex h-full min-h-0 flex-col gap-4 p-6">
        <PageHeader title={t("memories.title")} subtitle={t("memories.subtitle")} />
        <TabRow
          label={t("memories.view.label")}
          active={view}
          onChange={(id) => setView(id as "cards" | "vfs")}
          items={[
            { id: "cards", label: t("memories.view.cards") },
            { id: "vfs", label: t("memories.view.vfs") },
          ]}
        />
        <VfsPanel />
      </div>
    );
  }

  return (
    <div className="flex h-full min-h-0">
      <div className="flex min-w-0 flex-1 flex-col gap-4 p-6">
        <PageHeader title={t("memories.title")} subtitle={t("memories.subtitle")} />

        <div className="flex flex-wrap items-center gap-3">
        <TabRow
          label={t("memories.view.label")}
          active={view}
          onChange={(id) => setView(id as "cards" | "vfs")}
          items={[
            { id: "cards", label: t("memories.view.cards") },
            { id: "vfs", label: t("memories.view.vfs") },
          ]}
        />
          <TabRow
            label="memory tabs"
            active={tab}
            onChange={changeTab}
            items={[
              { id: "all", label: `${t("memories.tab.all")} ${data?.counts.all ?? ""}`.trim() },
              { id: "active", label: `${t("memories.tab.active")} ${data?.counts.active ?? ""}`.trim() },
              { id: "archived", label: `${t("memories.tab.archived")} ${data?.counts.archived ?? ""}`.trim() },
            ]}
          />
          <div className="flex items-center gap-2 rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1">
            <Icon name="search" size={14} />
            <input
              className="w-48 bg-transparent text-sm outline-none placeholder:text-[var(--muted)]"
              placeholder={t("memories.search")}
              value={q}
              onChange={(e) => {
                setQ(e.target.value);
                setOffset(0);
              }}
            />
          </div>
          <select
            className="rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-sm"
            value={typeF}
            onChange={(e) => {
              setTypeF(e.target.value);
              setOffset(0);
            }}
            aria-label={t("memories.filter.type")}
          >
            <option value="">{t("memories.filter.type")}: {t("memories.opt.all")}</option>
            {TYPES.map((x) => (
              <option key={x} value={x}>{unitTypeLabel(t, x)}</option>
            ))}
          </select>
          <select
            className="rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-sm"
            value={scopeF}
            onChange={(e) => {
              setScopeF(e.target.value);
              setOffset(0);
            }}
            aria-label={t("memories.filter.scope")}
          >
            <option value="">{t("memories.filter.scope")}: {t("memories.opt.all")}</option>
            {SCOPES.map((x) => (
              <option key={x} value={x}>{scopeLabel(t, x)}</option>
            ))}
          </select>
          <select
            className="rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-sm"
            value={sort}
            onChange={(e) => {
              setSort(e.target.value);
              setOffset(0);
            }}
            aria-label={t("memories.sort")}
          >
            {SORTS.map((s) => (
              <option key={s.id} value={s.id}>{t(s.labelKey)}</option>
            ))}
          </select>
        </div>

        {sel.size > 0 && (
          <div className="flex flex-wrap items-center gap-2 rounded-xl border border-[var(--border)] bg-[var(--panel)] px-4 py-2 text-sm">
            <span>{t("memories.selected", { n: sel.size })}</span>
            <Btn variant="secondary" onClick={() => openPreview("move", [...sel], "archived")}>
              {t("memories.bulk.archive")}
            </Btn>
            <Btn variant="secondary" onClick={() => openPreview("move", [...sel], "active")}>
              {t("memories.bulk.activate")}
            </Btn>
            <Btn variant="danger" onClick={() => openPreview("delete", [...sel])}>
              {t("memories.bulk.delete")}
            </Btn>
            <Btn variant="secondary" onClick={() => setSel(new Set())}>
              {t("memories.bulk.clear")}
            </Btn>
          </div>
        )}

        {loadError && (
          <div className="text-sm text-[var(--danger-fg)]">{loadError}</div>
        )}

        <div className="flex min-h-0 flex-1 gap-4">
          <Card className="min-w-0 flex-1 overflow-auto p-0">
            {(data?.items.length ?? 0) === 0 && !loadError && (
              <p className="p-4 text-sm text-[var(--muted)]">{t("memories.empty")}</p>
            )}
            {(data?.items ?? []).map((row) => (
              <div
                key={row.id}
                className={
                  "group flex cursor-pointer items-center gap-2.5 border-b border-[var(--border)] px-4 py-2.5 text-sm last:border-b-0 hover:bg-[var(--hover)] " +
                  (row.id === inspectorId ? "bg-[var(--accent-soft)]/40" : "")
                }
                onClick={() => setInspectorId(row.id === inspectorId ? null : row.id)}
              >
                <input
                  type="checkbox"
                  className="accent-[var(--accent)]"
                  checked={sel.has(row.id)}
                  onClick={(e) => e.stopPropagation()}
                  onChange={() =>
                    setSel((s) => {
                      const n = new Set(s);
                      if (n.has(row.id)) n.delete(row.id);
                      else n.add(row.id);
                      return n;
                    })
                  }
                />
                <span className="min-w-0 flex-1 truncate">{row.gist}</span>
                <span className="shrink-0 rounded bg-[var(--accent-soft)] px-1.5 py-0.5 text-[10px] text-[var(--accent-fg)]">
                  {unitTypeLabel(t, row.unit_type)}
                </span>
                <span
                  className={
                    "flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-[10px] " +
                    (row.scope_tier === "company"
                      ? "border border-[var(--danger-border)] bg-[var(--danger-bg)] text-[var(--danger-fg)]"
                      : "bg-[var(--hover)] text-[var(--muted)]")
                  }
                  title={row.scope_tier === "company" ? t("chips.locked.title") : undefined}
                >
                  {row.scope_tier === "company" && <Icon name="lock" size={10} />}
                  {scopeLabel(t, row.scope_tier)}
                </span>
                {row.epistemics?.speaker && (
                  <span
                    className="shrink-0 rounded bg-[var(--hover)] px-1.5 py-0.5 text-[10px] text-[var(--muted)]"
                    title={epistemicsTooltip(t, row.epistemics)}
                  >
                    {epistemicsSpeakerLabel(t, row.epistemics.speaker)}
                  </span>
                )}
                {row.lifecycle_state !== "active" && (
                  <span className="shrink-0 rounded bg-[var(--warn-bg)] px-1.5 py-0.5 text-[10px] text-[var(--warn-fg)]">
                    {row.lifecycle_state}
                  </span>
                )}
                {row.muted && (
                  <span className="shrink-0 rounded bg-[var(--hover)] px-1.5 py-0.5 text-[10px] text-[var(--muted)]">
                    {t("memories.badge.muted")}
                  </span>
                )}
                <span onClick={(e) => e.stopPropagation()} className="contents">
                  {rowActions(row)}
                </span>
              </div>
            ))}
          </Card>

          {inspectorRow && (
            <aside className="flex w-[360px] shrink-0 flex-col gap-3 overflow-auto rounded-xl border border-[var(--border)] bg-[var(--panel)] p-4 text-sm">
              <div className="flex items-center gap-2">
                <h3 className="text-sm font-semibold">{t("memories.inspector.title")}</h3>
                <button
                  className="ml-auto rounded px-1.5 py-0.5 text-xs text-[var(--muted)] hover:bg-[var(--hover)] hover:text-[var(--fg)]"
                  onClick={() => setInspectorId(null)}
                  title={t("memories.inspector.close")}
                >
                  ✕
                </button>
              </div>
              <p className="text-[var(--fg)]">{inspectorRow.gist}</p>
              <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs">
                <dt className="text-[var(--muted)]">{t("memories.f.type")}</dt>
                <dd>{unitTypeLabel(t, inspectorRow.unit_type)}</dd>
                <dt className="text-[var(--muted)]">{t("memories.f.scope")}</dt>
                <dd>{inspectorRow.scope_tier}</dd>
                <dt className="text-[var(--muted)]">{t("memories.f.state")}</dt>
                <dd>{inspectorRow.lifecycle_state}{inspectorRow.muted ? ` · ${t("memories.badge.muted")}` : ""}</dd>
                <dt className="text-[var(--muted)]">{t("memories.f.trust")}</dt>
                <dd>{inspectorRow.trust_tier}</dd>
                {inspectorRow.epistemics?.speaker && (
                  <>
                    <dt className="text-[var(--muted)]">{t("memories.f.epistemics")}</dt>
                    <dd>{epistemicsTooltip(t, inspectorRow.epistemics)}</dd>
                  </>
                )}
                <dt className="text-[var(--muted)]">{t("memories.f.importance")}</dt>
                <dd>{inspectorRow.importance.toFixed(2)}</dd>
                <dt className="text-[var(--muted)]">{t("memories.f.confidence")}</dt>
                <dd>{inspectorRow.confidence.toFixed(2)}</dd>
                <dt className="text-[var(--muted)]">{t("memories.f.created")}</dt>
                <dd>{inspectorRow.created_at}</dd>
                <dt className="text-[var(--muted)]">{t("memories.f.updated")}</dt>
                <dd>{inspectorRow.updated_at}</dd>
              </dl>
              {inspectorRow.labels.length > 0 && (
                <div className="flex flex-wrap gap-1">
                  {inspectorRow.labels.map((l) => (
                    <span key={l} className="rounded bg-[var(--hover)] px-1.5 py-0.5 text-[10px]">
                      {l}
                    </span>
                  ))}
                </div>
              )}
              <div className="mt-auto flex flex-wrap gap-2">
                <Btn variant="secondary" onClick={() => setMute(inspectorRow, !inspectorRow.muted)}>
                  {inspectorRow.muted ? t("memories.row.unmute") : t("memories.row.mute")}
                </Btn>
                {inspectorRow.lifecycle_state !== "removed" && (
                  <Btn
                    variant="secondary"
                    onClick={() =>
                      openPreview(
                        "move",
                        [inspectorRow.id],
                        inspectorRow.lifecycle_state === "archived" ? "active" : "archived",
                      )
                    }
                  >
                    {inspectorRow.lifecycle_state === "archived"
                      ? t("memories.row.activate")
                      : t("memories.row.archive")}
                  </Btn>
                )}
                <Btn variant="danger" onClick={() => openPreview("delete", [inspectorRow.id])}>
                  {t("memories.row.delete")}
                </Btn>
              </div>
            </aside>
          )}
        </div>

        {data && data.total > PAGE && (
          <div className="flex items-center gap-2 text-sm">
            <Btn variant="secondary" disabled={data.offset === 0}
              onClick={() => setOffset(Math.max(0, data.offset - PAGE))}>
              {t("memories.page.prev")}
            </Btn>
            <span className="text-[var(--muted)]">
              {t("memories.page.info", { a: data.offset + 1, b: data.offset + pageShown, total: data.total })}
            </span>
            <Btn variant="secondary" disabled={data.offset + PAGE >= data.total}
              onClick={() => setOffset(data.offset + PAGE)}>
              {t("memories.page.next")}
            </Btn>
          </div>
        )}
      </div>

      {preview && (
        <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/40 p-6">
          <Card className="flex max-h-[80vh] w-[560px] flex-col gap-3">
            <h3 className="text-sm font-semibold">
              {preview.op === "delete" ? t("memories.preview.delete") : t("memories.preview.move")}
            </h3>
            {!previewData ? (
              <p className="text-sm text-[var(--muted)]">…</p>
            ) : (
              <>
                <p className="text-xs text-[var(--muted)]">
                  {t("memories.preview.affected", { n: previewData.count })}
                  {previewData.items.some((i) => !i.eligible) &&
                    ` · ${t("memories.preview.ineligible", {
                      n: previewData.items.filter((i) => !i.eligible).length,
                    })}`}
                </p>
                <div className="min-h-0 flex-1 overflow-auto rounded-md border border-[var(--border)]">
                  {previewData.items.map((i) => (
                    <div
                      key={i.id}
                      className={
                        "flex items-center gap-2 border-b border-[var(--border)] px-3 py-1.5 text-xs last:border-b-0 " +
                        (i.eligible ? "" : "opacity-50")
                      }
                    >
                      <span className="min-w-0 flex-1 truncate">{i.gist ?? i.id}</span>
                      {i.unit_type && (
                        <span className="rounded bg-[var(--hover)] px-1.5 py-0.5">{unitTypeLabel(t, i.unit_type)}</span>
                      )}
                      {!i.eligible && (
                        <span className="rounded bg-[var(--warn-bg)] px-1.5 py-0.5 text-[var(--warn-fg)]">
                          {i.reason}
                        </span>
                      )}
                    </div>
                  ))}
                </div>
              </>
            )}
            <div className="flex justify-end gap-2">
              <Btn variant="secondary" onClick={() => setPreview(null)}>
                {t("memories.preview.cancel")}
              </Btn>
              <Btn
                variant={preview.op === "delete" ? "danger" : "primary"}
                disabled={busy || !previewData || previewData.count === 0}
                onClick={commit}
              >
                {t("memories.preview.confirm")}
              </Btn>
            </div>
          </Card>
        </div>
      )}

      {toast && (
        <div className="fixed bottom-4 left-1/2 z-50 -translate-x-1/2 rounded-md border border-[var(--border)] bg-[var(--panel)] px-4 py-2 text-sm shadow-lg">
          {toast}
        </div>
      )}
    </div>
  );
}