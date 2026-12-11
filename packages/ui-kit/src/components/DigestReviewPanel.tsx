import { Fragment, useEffect, useState } from "react";
import { api, getWs, uuid, ApiError } from "../api";
import { useI18n } from "../i18n";
import { unitTypeLabel } from "../i18n/tokens";
import { Btn, Card, PageHeader, SectionHeader, TabRow } from "../shell/ui";

/**
 * 模块 4 `DigestReviewPanel`（SPEC §5.1 四合一批量审阅；FX2 按原型「待审中心」重做）。
 * 四个队列：
 * - 提案：本体/技能/链接提案 + 规则提案（approve/reject + idempotency_key + 409 刷新）；
 *   entity_merge/alias 提案结构化摘要（候选→既有 + 相似度），entity_merge 可展开
 *   详情（双侧实体定位、依据、批准效果提示）；
 * - 入档：草稿记忆点头转正（draft → active）或丢弃（draft → removed，RYOW 退出检索）；
 * - 矛盾裁决：同主题新旧冲突三选一（采用新版取代旧版 / 保留旧版 / 两者并存）；
 * - 低风险清理：并行增量契约面（GET /v1/digest/machine-scan + POST /v1/digest/cleanup/apply），
 *   端点未合并时如实提示，不假装可用。
 */

type Tab = "proposals" | "drafts" | "conflicts" | "cleanup";

interface CleanupItem {
  id: string;
  gist_preview: string;
  unit_type: string;
  created_at: string;
}

export default function DigestReviewPanel() {
  const { t } = useI18n();
  const [tab, setTab] = useState<Tab>("proposals");

  // 提案队列
  const [digest, setDigest] = useState<any>(null);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [expanded, setExpanded] = useState<Set<string>>(new Set()); // entity_merge 详情展开
  const [error, setError] = useState("");
  const [report, setReport] = useState<any>(null);

  // 草稿 / 矛盾队列（同一数据源：GET /v1/digest/drafts）
  const [drafts, setDrafts] = useState<any[] | null>(null);
  const [draftsError, setDraftsError] = useState("");
  const [notice, setNotice] = useState("");

  // 清理队列（并行增量契约面）
  const [scanItems, setScanItems] = useState<CleanupItem[] | null>(null);
  const [cleanupSelected, setCleanupSelected] = useState<Set<string>>(new Set());
  const [cleanupError, setCleanupError] = useState("");

  const load = async () => {
    setError("");
    try {
      setDigest(
        await api.get(`/v1/digest?workspace_id=${encodeURIComponent(getWs())}`),
      );
      setSelected(new Set());
      setExpanded(new Set());
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  const loadDrafts = async () => {
    setDraftsError("");
    try {
      const r = await api.get(
        `/v1/digest/drafts?workspace_id=${encodeURIComponent(getWs())}`,
      );
      setDrafts(Array.isArray(r.items) ? r.items : []);
    } catch (e: any) {
      setDrafts(null);
      setDraftsError(String(e.message ?? e));
    }
  };

  // 打开即加载（修复「点进去什么都看不到」）
  useEffect(() => {
    void load();
    void loadDrafts();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const batch = async (action: "approve" | "reject", only?: Set<string>) => {
    setError("");
    const ids = [...(only ?? selected)];
    if (ids.length === 0) {
      setError(t("digest.select.first"));
      return;
    }
    try {
      const r = await api.post("/v1/digest/batch", {
        workspace_id: getWs(),
        idempotency_key: uuid(),
        decisions: ids.map((id) => ({ proposal_id: id, action })),
      });
      setReport(r);
      await load();
    } catch (e: any) {
      if (e instanceof ApiError && e.status === 409) {
        setError(t("digest.conflict409"));
        await load();
      } else {
        setError(String(e.message ?? e));
      }
    }
  };

  const toggle = (id: string) => {
    setSelected((s) => {
      const n = new Set(s);
      if (n.has(id)) n.delete(id);
      else n.add(id);
      return n;
    });
  };

  const toggleExpand = (id: string) => {
    setExpanded((s) => {
      const n = new Set(s);
      if (n.has(id)) n.delete(id);
      else n.add(id);
      return n;
    });
  };

  // FX2：草稿裁决（入档/丢弃/矛盾三选一；同幂等键重放返回既有结果）
  const decide = async (
    id: string,
    decision: "archive" | "discard" | "adopt_new" | "keep_old" | "keep_both",
  ) => {
    setDraftsError("");
    try {
      await api.post(`/v1/digest/drafts/${encodeURIComponent(id)}/decide`, {
        workspace_id: getWs(),
        decision,
        idempotency_key: uuid(),
      });
      setNotice(`${t("digest.decide.ok")} · ${decision}`);
      await loadDrafts();
      void load();
    } catch (e: any) {
      setDraftsError(`${t("digest.decide.fail")}: ${e.message ?? e}`);
      await loadDrafts();
    }
  };

  // FX2：低风险清理扫描（端点已合并；错误如实呈现）
  const scan = async () => {
    setCleanupError("");
    try {
      const r = await api.get("/v1/digest/machine-scan");
      setScanItems(Array.isArray(r.items) ? r.items : []);
      setCleanupSelected(new Set());
    } catch (e: any) {
      setCleanupError(String(e.message ?? e));
    }
  };

  const toggleCleanup = (id: string) => {
    setCleanupSelected((s) => {
      const n = new Set(s);
      if (n.has(id)) n.delete(id);
      else n.add(id);
      return n;
    });
  };

  const selectAllCleanup = () => {
    setCleanupSelected(
      cleanupSelected.size === (scanItems?.length ?? 0)
        ? new Set()
        : new Set((scanItems ?? []).map((i) => i.id)),
    );
  };

  // FX2：清理执行（mute 可逆 / delete 软删；结果以提示条呈现）
  const applyCleanup = async (action: "mute" | "delete") => {
    const ids = [...cleanupSelected];
    if (ids.length === 0) {
      setCleanupError(t("digest.cleanup.select.first"));
      return;
    }
    setCleanupError("");
    try {
      const r = await api.post("/v1/digest/cleanup/apply", {
        ids,
        action,
        idempotency_key: uuid(),
      });
      const n =
        typeof r.applied === "number"
          ? r.applied
          : Array.isArray(r.ids)
            ? r.ids.length
            : ids.length;
      setNotice(t("digest.cleanup.applied", { action, n }));
      setCleanupSelected(new Set());
      await scan();
    } catch (e: any) {
      setCleanupError(String(e.message ?? e));
    }
  };

  const proposals: any[] = digest?.pending_proposals ?? [];
  const conflictDrafts = (drafts ?? []).filter(
    (d) => (d.conflicts_with ?? []).length > 0,
  );

  return (
    <section className="space-y-4">
      <PageHeader title={t("nav.digest")} subtitle={t("digest.subtitle")} />

      <TabRow
        label={t("nav.digest")}
        items={[
          { id: "proposals", label: `${t("digest.tab.proposals")} (${proposals.length})` },
          { id: "drafts", label: `${t("digest.tab.drafts")} (${drafts?.length ?? 0})` },
          { id: "conflicts", label: `${t("digest.tab.conflicts")} (${conflictDrafts.length})` },
          { id: "cleanup", label: `${t("digest.tab.cleanup")} (${scanItems?.length ?? 0})` },
        ]}
        active={tab}
        onChange={(id) => setTab(id as Tab)}
      />

      {notice && (
        <div className="rounded-xl border border-[var(--success-border)] bg-[var(--success-bg)] px-4 py-2 text-sm text-[var(--success-fg)]">
          {notice}
        </div>
      )}

      {/* FX 七视图引导追加块：首跑（未加载过队列）时说明此面用途与各队列来源 */}
      {!digest && drafts === null && (
        <Card>
          <SectionHeader title={t("digest.guide.title")} />
          <p className="max-w-3xl text-xs leading-relaxed text-[var(--muted)]">
            {t("digest.guide.body")}
          </p>
        </Card>
      )}

      {tab === "proposals" && (
        <>
          <div className="flex flex-wrap items-center gap-2">
            <Btn variant="primary" onClick={load}>
              {t("digest.load")}
            </Btn>
            <Btn variant="success" onClick={() => batch("approve")}>
              {t("digest.batch.approve", { n: selected.size })}
            </Btn>
            <Btn variant="danger" onClick={() => batch("reject")}>
              {t("digest.batch.reject")}
            </Btn>
            <Btn
              variant="success"
              onClick={() => {
                const low = proposals
                  .filter((p) => Number(p.confidence) >= 0.85)
                  .map((p) => p.id);
                if (low.length === 0) {
                  setNotice(t("digest.batch.lowrisk.empty"));
                  return;
                }
                batch("approve", new Set(low));
              }}
            >
              {t("digest.batch.lowrisk")}
            </Btn>
            {error && (
              <span className="text-sm text-[var(--danger-fg)]">{error}</span>
            )}
          </div>

          {digest && (
            <div className="flex flex-wrap gap-3 text-xs text-[var(--muted)]">
              <span>待审提案 {proposals.length}</span>
              <span>待裁决中断 {digest.pending_interventions}</span>
              <span>草稿记忆 {digest.draft_memories}</span>
              <span>待重验技能 {digest.skills_needs_reverify}</span>
            </div>
          )}

          {proposals.length > 0 && (
            <table className="w-full border-collapse text-sm">
              <thead>
                <tr className="border-b border-[var(--border)] text-left text-xs text-[var(--muted)]">
                  <th className="px-2 py-1"></th>
                  <th className="px-2 py-1">kind</th>
                  <th className="px-2 py-1">理由 / 标题</th>
                  <th className="px-2 py-1">置信度</th>
                  <th className="px-2 py-1">时间</th>
                </tr>
              </thead>
              <tbody>
                {proposals.map((p) => {
                  // entity_merge 结构化审查：payload 自带双侧名（resolver 写入），
                  // 缺字段（agent 手供 payload）时退回通用呈现
                  const merge =
                    p.proposal_kind === "entity_merge" &&
                    p.payload?.candidate?.canonical_name &&
                    p.payload?.existing_name;
                  return (
                    <Fragment key={p.id}>
                      <tr className="border-b border-[var(--border)]">
                        <td className="px-2 py-1">
                          <input
                            type="checkbox"
                            checked={selected.has(p.id)}
                            onChange={() => toggle(p.id)}
                          />
                        </td>
                        <td className="px-2 py-1 text-xs">
                          <span className="rounded bg-[var(--accent-soft)] px-2 py-0.5 text-[var(--accent-fg)]">
                            {p.proposal_kind}
                          </span>
                        </td>
                        <td className="max-w-md px-2 py-1 text-xs">
                          {merge ? (
                            <span className="flex flex-wrap items-center gap-1.5">
                              <span className="font-medium">
                                {p.payload.candidate.canonical_name}
                              </span>
                              <span className="text-[var(--muted)]">→</span>
                              <span>{p.payload.existing_name}</span>
                              {typeof p.payload.similarity === "number" && (
                                <span className="rounded bg-[var(--accent-soft)] px-1.5 py-0.5 text-[10px] text-[var(--accent-fg)]">
                                  {t("digest.merge.sim", {
                                    s: p.payload.similarity.toFixed(2),
                                  })}
                                </span>
                              )}
                              <button
                                type="button"
                                className="text-[10px] text-[var(--accent-fg)] underline"
                                onClick={() => toggleExpand(p.id)}
                              >
                                {expanded.has(p.id)
                                  ? t("digest.merge.hide")
                                  : t("digest.merge.detail")}
                              </button>
                            </span>
                          ) : p.proposal_kind === "alias" && p.payload?.alias ? (
                            <span>
                              {p.payload.alias} → {p.payload.object_id}
                            </span>
                          ) : (
                            p.reason ||
                            p.payload?.title ||
                            JSON.stringify(p.payload).slice(0, 80)
                          )}
                        </td>
                        <td className="px-2 py-1 text-xs text-[var(--muted)]">
                          {Number(p.confidence).toFixed(2)}
                        </td>
                        <td className="px-2 py-1 text-xs text-[var(--muted)]">
                          {p.created_at?.slice(0, 19)}
                        </td>
                      </tr>
                      {merge && expanded.has(p.id) && (
                        <tr className="border-b border-[var(--border)] bg-[var(--hover)]">
                          <td />
                          <td colSpan={4} className="px-2 py-2">
                            <div className="space-y-1 text-xs">
                              <div>
                                {t("digest.merge.candidate")}
                                {p.payload.candidate.canonical_name}
                                {p.payload.candidate.object_type
                                  ? ` · ${p.payload.candidate.object_type}`
                                  : ""}
                                {p.payload.candidate.system_id
                                  ? ` · ${p.payload.candidate.system_id}/${p.payload.candidate.external_pk}`
                                  : ""}
                              </div>
                              <div>
                                {t("digest.merge.existing")}
                                {p.payload.existing_name}
                                {p.payload.existing_entity_id
                                  ? ` · ${p.payload.existing_entity_id}`
                                  : ""}
                              </div>
                              <div className="text-[var(--muted)]">
                                {p.payload.basis === "name_similarity_only"
                                  ? t("digest.merge.basis.name")
                                  : ""}
                                {p.reason ? ` · ${p.reason}` : ""}
                              </div>
                              <div className="text-[var(--warn-fg)]">
                                {t("digest.merge.effect")}
                              </div>
                            </div>
                          </td>
                        </tr>
                      )}
                    </Fragment>
                  );
                })}
              </tbody>
            </table>
          )}

          {report && (
            <div className="space-y-1">
              <div className="text-xs font-semibold">{t("digest.report")}</div>
              <pre className="overflow-auto rounded bg-[var(--code-bg)] p-2 text-[11px] text-[var(--fg)]/90">
                {JSON.stringify(report, null, 2)}
              </pre>
            </div>
          )}
        </>
      )}

      {tab === "drafts" && (
        <div className="space-y-2">
          {draftsError && (
            <span className="text-sm text-[var(--danger-fg)]">
              {draftsError}
            </span>
          )}
          {drafts !== null && drafts.length === 0 && (
            <div className="text-xs text-[var(--muted)]">
              {t("digest.drafts.empty")}
            </div>
          )}
          {(drafts ?? []).map((d) => (
            <div
              key={d.id}
              className="flex flex-wrap items-center gap-2 rounded-xl border border-[var(--border)] bg-[var(--panel)] p-3"
            >
              <div className="min-w-0 flex-1">
                <p className="text-sm">{d.gist}</p>
                <p className="text-[11px] text-[var(--muted)]">
                  {unitTypeLabel(t, d.unit_type)} · {d.created_at?.slice(0, 19)}
                  {(d.conflicts_with ?? []).length > 0 &&
                    ` · ${t("digest.tab.conflicts")} ×${d.conflicts_with.length}`}
                </p>
              </div>
              <Btn variant="success" onClick={() => decide(d.id, "archive")}>
                {t("digest.act.archive")}
              </Btn>
              <Btn variant="danger" onClick={() => decide(d.id, "discard")}>
                {t("digest.act.discard")}
              </Btn>
            </div>
          ))}
        </div>
      )}

      {tab === "conflicts" && (
        <div className="space-y-3">
          {draftsError && (
            <span className="text-sm text-[var(--danger-fg)]">
              {draftsError}
            </span>
          )}
          {drafts !== null && conflictDrafts.length === 0 && (
            <div className="text-xs text-[var(--muted)]">
              {t("digest.drafts.empty")}
            </div>
          )}
          {conflictDrafts.map((d) => (
            <Card key={d.id} className="space-y-3">
              <div className="text-xs font-semibold text-[var(--warn-fg)]">
                {t("digest.tab.conflicts")}
              </div>
              {/* 原型「待审中心」演化冲突：旧版 vs 新版两栏对照 */}
              <div className="grid grid-cols-1 gap-4 text-xs sm:grid-cols-2">
                <div className="space-y-2">
                  {(d.conflicts_with ?? []).map((c: any) => (
                    <div
                      key={c.id}
                      className="border-l-2 border-[var(--border)] pl-3"
                    >
                      <div className="mb-0.5 text-[var(--muted)]">
                        {t("digest.old.label")} · {c.id}
                      </div>
                      <div className="text-[var(--fg)]/85">{c.gist}</div>
                    </div>
                  ))}
                </div>
                <div className="border-l-2 border-[var(--success-border)] pl-3">
                  <div className="mb-0.5 text-[var(--success-fg)]">
                    {t("digest.new.label")} · {d.id}
                  </div>
                  <div className="text-[var(--fg)]">{d.gist}</div>
                </div>
              </div>
              <div className="flex flex-wrap gap-2">
                <Btn variant="success" onClick={() => decide(d.id, "adopt_new")}>
                  {t("digest.act.adopt")}
                </Btn>
                <Btn variant="secondary" onClick={() => decide(d.id, "keep_old")}>
                  {t("digest.act.keepold")}
                </Btn>
                <Btn variant="secondary" onClick={() => decide(d.id, "keep_both")}>
                  {t("digest.act.keepboth")}
                </Btn>
              </div>
            </Card>
          ))}
        </div>
      )}

      {tab === "cleanup" && (
        <div className="space-y-3">
          <Card className="space-y-3">
            <p className="max-w-3xl text-xs leading-relaxed text-[var(--muted)]">
              {t("digest.cleanup.desc")}
            </p>
            <div className="flex flex-wrap items-center gap-2">
              <Btn variant="primary" onClick={scan}>
                {t("digest.cleanup.scan")}
              </Btn>
              {scanItems !== null && scanItems.length > 0 && (
                <>
                  <Btn variant="secondary" onClick={selectAllCleanup}>
                    {t("digest.cleanup.selectall")}
                  </Btn>
                  <Btn
                    variant="warn"
                    onClick={() => applyCleanup("mute")}
                    disabled={cleanupSelected.size === 0}
                  >
                    {t("digest.cleanup.mute")}（{cleanupSelected.size}）
                  </Btn>
                  <Btn
                    variant="danger"
                    onClick={() => applyCleanup("delete")}
                    disabled={cleanupSelected.size === 0}
                  >
                    {t("digest.cleanup.delete")}（{cleanupSelected.size}）
                  </Btn>
                </>
              )}
            </div>
            {cleanupError && (
              <span className="text-sm text-[var(--danger-fg)]">
                {cleanupError}
              </span>
            )}
          </Card>

          {scanItems !== null && scanItems.length === 0 && (
            <div className="text-xs text-[var(--muted)]">
              {t("digest.cleanup.empty")}
            </div>
          )}

          {scanItems !== null && scanItems.length > 0 && (
            <table className="w-full border-collapse text-sm">
              <thead>
                <tr className="border-b border-[var(--border)] text-left text-xs text-[var(--muted)]">
                  <th className="px-2 py-1"></th>
                  <th className="px-2 py-1">preview</th>
                  <th className="px-2 py-1">type</th>
                  <th className="px-2 py-1">时间</th>
                </tr>
              </thead>
              <tbody>
                {scanItems.map((item) => (
                  <tr key={item.id} className="border-b border-[var(--border)]">
                    <td className="px-2 py-1">
                      <input
                        type="checkbox"
                        checked={cleanupSelected.has(item.id)}
                        onChange={() => toggleCleanup(item.id)}
                      />
                    </td>
                    <td className="max-w-md truncate px-2 py-1 text-xs">
                      {item.gist_preview}
                    </td>
                    <td className="px-2 py-1 text-xs">
                      <span className="rounded bg-[var(--accent-soft)] px-2 py-0.5 text-[var(--accent-fg)]">
                        {unitTypeLabel(t, item.unit_type)}
                      </span>
                    </td>
                    <td className="px-2 py-1 text-xs text-[var(--muted)]">
                      {item.created_at?.slice(0, 19)}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      )}
    </section>
  );
}