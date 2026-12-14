import { useCallback, useEffect, useRef, useState, type ReactElement } from "react";
import { api, getWs, downloadExport, downloadExportMarkdown } from "../api";
import { useI18n, type MsgKey } from "../i18n";
import type { ViewId } from "../shell/nav";
import {
  Btn,
  Card,
  NotificationStrip,
  PageHeader,
  SectionHeader,
  TabRow,
} from "../shell/ui";
import { viewCache } from "../viewCache";
import { unitTypeLabel } from "../i18n/tokens";

/**
 * 模块 6 `SkillAndWorldPanel & CognitiveSettings`（SPEC §5.1）+ P8 技能 UX：
 * 技能列表（状态徽章 + 依赖失效提示）、详情（SKILL.md 渲染 / 依赖指纹对照 /
 * outcome 台账）、手动创建、curator 提案审阅、世界本体与运维。
 *
 * 行为红线：verified 不等于上手态。ready_to_hand 需 skill_match 四门槛
 * （语义 ≥0.88 + 对象/动作精确 + 必填参数齐备 + 依赖全有效）同时成立，
 * 界面只如实展示门槛材料，不暗示结论。
 *
 * FX2 原型对齐追加：空态点名两个数据来源并给出创建入口；提案审阅联动
 * 批量审阅（onNavigate）；详情补来源（巩固沉淀 vs 手动创建）；目录与
 * 提案队列走模块级缓存，重进视图即时打开。
 */

const STATE_STYLE: Record<string, string> = {
  verified: "bg-[var(--success-bg)] text-[var(--success-fg)]",
  draft: "bg-[var(--hover)] text-[var(--muted)]",
  needs_reverify: "bg-[var(--warn-bg)] text-[var(--warn-fg)]",
  deprecated: "bg-[var(--danger-bg)] text-[var(--danger-fg)]",
  // E3 质量门拒绝态（2026-12-14）：留审计痕迹，不混进 draft 队列
  rejected: "bg-[var(--hover)] text-[var(--muted)] line-through",
};

const STATE_KEY: Record<string, MsgKey> = {
  verified: "skills.state.verified",
  draft: "skills.state.draft",
  needs_reverify: "skills.state.needs_reverify",
  deprecated: "skills.state.deprecated",
  rejected: "skills.state.rejected",
};

const inputCls =
  "rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-xs text-[var(--fg)]";
const preCls =
  "mb-2 overflow-auto rounded bg-[var(--code-bg)] p-2 text-[11px] text-[var(--fg)]/90";

interface SkillRow {
  id: string;
  name: string;
  trigger_description: string;
  target_object_id: string;
  target_action_id: string;
  state: string;
  success_count: number;
  failure_count: number;
  version: number;
  updated_at: string;
  bound_deps: { kind?: string; id?: string; version?: number }[];
}

interface DepStatus {
  kind: string;
  id: string;
  valid: boolean;
  reason: string;
  current_version: number | null;
}

interface Outcome {
  id: string;
  eval_kind: string;
  passed: boolean;
  score: number;
  details: { note?: string; mode?: string; steps?: number; passed_steps?: number };
  created_at: string;
}

interface SkillDetail extends SkillRow {
  skill_markdown: string;
  recipe_kind: string;
  steps_json: unknown;
  dep_status: DepStatus[];
  source_trace_ids: string[];
  outcomes: Outcome[];
}

interface SkillProposal {
  id: string;
  proposal_kind: string;
  target_id: string;
  payload: {
    name?: string;
    trigger_description?: string;
    skill_markdown?: string;
    target_object_id?: string;
    target_action_id?: string;
  };
  reason: string;
  confidence: number;
  created_at: string;
}

/** 极简 SKILL.md 渲染：标题 / 列表 / 代码块 / 段落。React 文本节点天然转义，
   不注入 raw HTML（SPEC §5.1 防 XSS）。 */
function Markdown({ md }: { md: string }): ReactElement {
  const out: ReactElement[] = [];
  let inCode = false;
  let code: string[] = [];
  md.split("\n").forEach((line, i) => {
    if (line.trimStart().startsWith("```")) {
      if (inCode) {
        out.push(
          <pre key={i} className={preCls}>
            {code.join("\n")}
          </pre>,
        );
        code = [];
      }
      inCode = !inCode;
      return;
    }
    if (inCode) {
      code.push(line);
      return;
    }
    if (line.startsWith("# ")) {
      out.push(
        <h3 key={i} className="text-sm font-semibold">
          {line.slice(2)}
        </h3>,
      );
    } else if (line.startsWith("## ")) {
      out.push(
        <h4 key={i} className="text-xs font-semibold">
          {line.slice(3)}
        </h4>,
      );
    } else if (line.startsWith("### ")) {
      out.push(
        <h5 key={i} className="text-xs font-semibold text-[var(--muted)]">
          {line.slice(4)}
        </h5>,
      );
    } else if (line.startsWith("- ") || line.startsWith("* ")) {
      out.push(
        <li key={i} className="ml-4 list-disc text-xs">
          {line.slice(2)}
        </li>,
      );
    } else if (line.trim() === "") {
      out.push(<div key={i} className="h-1.5" />);
    } else {
      out.push(
        <p key={i} className="text-xs">
          {line}
        </p>,
      );
    }
  });
  if (inCode && code.length > 0) {
    out.push(
      <pre key="code-tail" className={preCls}>
        {code.join("\n")}
      </pre>,
    );
  }
  return <div className="space-y-1">{out}</div>;
}

function StateBadge({ state }: { state: string }): ReactElement {
  const { t } = useI18n();
  return (
    <span className={`shrink-0 rounded px-1.5 py-0.5 text-[10px] ${STATE_STYLE[state] ?? ""}`}>
      {t(STATE_KEY[state] ?? "skills.state.draft")}
    </span>
  );
}

export default function SkillWorldPanel({
  onNavigate,
}: {
  /** FX2：联动批量审阅（App 注入；缺省时不渲染跳转按钮）。 */
  onNavigate?: (v: ViewId) => void;
} = {}): ReactElement {
  const { t } = useI18n();
  const [tab, setTab] = useState("skills");
  // FX2 缓存键：目录与提案队列按工作区存模块级缓存，重进视图即时打开
  const skillsKey = `skills:${getWs()}`;
  const proposalsKey = `skills-proposals:${getWs()}`;
  const skillsCached = viewCache.get<SkillRow[]>(skillsKey);
  const proposalsCached = viewCache.get<SkillProposal[]>(proposalsKey);
  const [skills, setSkills] = useState<SkillRow[] | null>(skillsCached?.data ?? null);
  const [world, setWorld] = useState<any>(null);
  const [metrics, setMetrics] = useState<any>(null);
  const [health, setHealth] = useState<any>(null);
  const [projection, setProjection] = useState<any>(null);
  const [bridges, setBridges] = useState<any[] | null>(null);
  // 评测历史 + 因果血缘切片（波六）：eval_runs 台账只读 + causal-trace 切片
  const [evals, setEvals] = useState<any[] | null>(null);
  const [causalId, setCausalId] = useState("");
  const [causal, setCausal] = useState<any>(null);
  const [causalErr, setCausalErr] = useState("");

  useEffect(() => {
    if (tab !== "eval" || evals !== null) return;
    api
      .get(`/v1/skills/evals?workspace_id=${encodeURIComponent(getWs())}`)
      .then((v: any) => setEvals(Array.isArray(v?.items) ? v.items : []))
      .catch(() => setEvals([]));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tab]);
  const [proposals, setProposals] = useState<SkillProposal[] | null>(
    proposalsCached?.data ?? null,
  );
  const [detail, setDetail] = useState<SkillDetail | null>(null);
  const [error, setError] = useState("");
  const [toast, setToast] = useState("");
  const [busy, setBusy] = useState(false);

  // 手动创建表单
  const [createOpen, setCreateOpen] = useState(false);
  const [form, setForm] = useState({
    name: "",
    trigger_description: "",
    skill_markdown: "",
    recipe_kind: "deterministic_steps",
    target_object_id: "",
    target_action_id: "",
  });
  const [objectActions, setObjectActions] = useState<any[]>([]);

  // 运维表单（原有）
  const [report, setReport] = useState("");
  const [stream, setStream] = useState("");
  const [preview, setPreview] = useState<any>(null);
  const [passphrase, setPassphrase] = useState("");
  const [bridgeTarget, setBridgeTarget] = useState("");

  const ws = getWs();

  const showToast = (msg: string) => {
    setToast(msg);
    window.setTimeout(() => setToast(""), 2500);
  };

  const loadSkills = useCallback(() => {
    const p = encodeURIComponent(ws);
    api
      .get(`/v1/skills?workspace_id=${p}`)
      .then((rows: SkillRow[]) => {
        setSkills(rows);
        viewCache.set(skillsKey, rows);
        setError("");
      })
      .catch((e) => setError(String((e as Error).message ?? e)));
  }, [ws, skillsKey]);

  const loadProposals = useCallback(() => {
    const p = encodeURIComponent(ws);
    api
      .get(`/v1/skills/proposals?workspace_id=${p}`)
      .then((v: { proposals: SkillProposal[] }) => {
        const rows = v.proposals ?? [];
        setProposals(rows);
        viewCache.set(proposalsKey, rows);
      })
      .catch((e) => setError(String((e as Error).message ?? e)));
  }, [ws, proposalsKey]);

  const loadWorld = useCallback(() => {
    const p = encodeURIComponent(ws);
    api
      .get(`/v1/ontology/inspect?workspace_id=${p}`)
      .then(setWorld)
      .catch((e) => setError(String((e as Error).message ?? e)));
  }, [ws]);

  const loadAll = useCallback(() => {
    loadSkills();
    loadProposals();
    loadWorld();
    const p = encodeURIComponent(ws);
    Promise.all([
      api.get("/v1/metrics"),
      api.get("/v1/health"),
      api.get("/v1/projection/status"),
      api.get(`/v1/bridges?workspace_id=${p}`),
    ])
      .then(([m, h, pr, b]) => {
        setMetrics(m);
        setHealth(h);
        setProjection(pr);
        setBridges(b);
      })
      .catch((e) => setError(String((e as Error).message ?? e)));
  }, [loadSkills, loadProposals, loadWorld, ws]);

  // FX2：首访（无缓存）全量加载；缓存命中即时渲染，不自动重发请求
  //（数据新鲜度由「加载目录」按钮与写路径刷新保证）
  const bootstrapped = useRef(skillsCached !== null && proposalsCached !== null);
  useEffect(() => {
    if (!bootstrapped.current) {
      bootstrapped.current = true;
      loadAll();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const openDetail = (id: string) => {
    api
      .get(`/v1/skills/${encodeURIComponent(id)}?workspace_id=${encodeURIComponent(ws)}`)
      .then(setDetail)
      .catch((e) => setError(String((e as Error).message ?? e)));
  };

  const refreshAfterMutation = () => {
    loadSkills();
    loadProposals();
    if (detail) openDetail(detail.id);
  };

  const runDryRun = async (id: string) => {
    setBusy(true);
    try {
      const v = await api.post(`/v1/skills/${encodeURIComponent(id)}/dry-run`, {
        workspace_id: ws,
      });
      showToast(v.passed ? t("skills.toast.dryrun.ok") : t("skills.toast.dryrun.fail"));
      refreshAfterMutation();
    } catch (e) {
      showToast(String((e as Error).message ?? e));
    } finally {
      setBusy(false);
    }
  };

  const recordOutcome = async (id: string, success: boolean) => {
    setBusy(true);
    try {
      await api.post(`/v1/skills/${encodeURIComponent(id)}/outcomes`, {
        workspace_id: ws,
        success,
        note: success ? "manual outcome" : "manual outcome (failure)",
      });
      refreshAfterMutation();
    } catch (e) {
      showToast(String((e as Error).message ?? e));
    } finally {
      setBusy(false);
    }
  };

  const submitCreate = async () => {
    setBusy(true);
    try {
      const body: Record<string, unknown> = {
        workspace_id: ws,
        name: form.name,
        trigger_description: form.trigger_description,
        skill_markdown: form.skill_markdown,
        recipe_kind: form.recipe_kind,
      };
      if (form.target_object_id) body.target_object_id = form.target_object_id;
      if (form.target_action_id) body.target_action_id = form.target_action_id;
      // FX2：创建成功即打开详情——用户当场看到可用的 draft 技能
      const v = await api.post("/v1/skills", body);
      showToast(t("skills.toast.created_detail"));
      setCreateOpen(false);
      setForm({
        name: "",
        trigger_description: "",
        skill_markdown: "",
        recipe_kind: "deterministic_steps",
        target_object_id: "",
        target_action_id: "",
      });
      loadSkills();
      if (v?.skill_id) openDetail(v.skill_id);
    } catch (e) {
      showToast(String((e as Error).message ?? e));
    } finally {
      setBusy(false);
    }
  };

  const pickObject = (objectId: string) => {
    setForm((f) => ({ ...f, target_object_id: objectId, target_action_id: "" }));
    setObjectActions([]);
    if (!objectId) return;
    api
      .get(
        `/v1/ontology/inspect?workspace_id=${encodeURIComponent(ws)}&object_id=${encodeURIComponent(objectId)}`,
      )
      .then((v) => setObjectActions(v.actions ?? []))
      .catch(() => setObjectActions([]));
  };

  const reviewProposal = async (id: string, action: "approve" | "reject") => {
    setBusy(true);
    try {
      await api.post(`/v1/proposals/${encodeURIComponent(id)}/${action}`, {
        workspace_id: ws,
      });
      refreshAfterMutation();
    } catch (e) {
      showToast(String((e as Error).message ?? e));
    } finally {
      setBusy(false);
    }
  };

  const run = async (label: string, fn: () => Promise<any>) => {
    setError("");
    setReport("");
    try {
      const r = await fn();
      setReport(`${label}: ${JSON.stringify(r)}`);
      return r;
    } catch (e: any) {
      setError(`${label} 失败: ${e.message ?? e}`);
      return null;
    }
  };

  const reverifyCount = (skills ?? []).filter((s) => s.state === "needs_reverify").length;

  // ── 技能 tab：列表 + 详情抽屉 + 创建 ─────────────────────────────────
  const skillsTab = (
    <div className="flex min-h-0 gap-4">
      <div className="min-w-0 flex-1 space-y-4">
        <Card>
          <SectionHeader
            title={t("skills.tab.skills")}
            hint={`${(skills ?? []).length}`}
            action={
              <div className="flex gap-2">
                <Btn variant="primary" onClick={() => setCreateOpen(true)}>
                  {t("skills.new")}
                </Btn>
                <Btn onClick={loadAll}>{t("skills.load")}</Btn>
              </div>
            }
          />
          <p className="mb-3 max-w-2xl text-sm text-[var(--muted)]">{t("skills.intro.desc")}</p>
          {/* E 批可见性（2026-12-14）：状态汇总行——rejected 行排序在列表末，
              没有汇总行时治理状态的变化在首屏完全不可见（用户实证「没有任何改变」） */}
          {skills !== null && (
            <p className="mb-3 text-xs text-[var(--muted)]">
              {t("skills.summary", {
                d: (skills ?? []).filter((s) => s.state === "draft").length,
                r: (skills ?? []).filter((s) => s.state === "rejected").length,
                v: (skills ?? []).filter((s) => s.state === "verified").length,
              })}
            </p>
          )}
          {/* FX2 追加块：空态点名两个数据来源，创建按钮直达表单 */}
          {(skills ?? []).length === 0 && skills !== null && (
            <div className="rounded-lg border border-dashed border-[var(--border)] p-4">
              <p className="text-sm font-medium">{t("skills.empty.title")}</p>
              <ul className="mt-2 space-y-1.5 text-xs leading-relaxed text-[var(--muted)]">
                <li>· {t("skills.empty.source.auto")}</li>
                <li>· {t("skills.empty.source.manual")}</li>
              </ul>
              <div className="mt-3">
                <Btn variant="primary" onClick={() => setCreateOpen(true)}>
                  {t("skills.empty.create")}
                </Btn>
              </div>
            </div>
          )}
          <div className="space-y-1.5">
            {(skills ?? []).map((s) => (
              <div
                key={s.id}
                className={
                  "group flex cursor-pointer items-center gap-2.5 rounded-lg border px-3 py-2 text-sm hover:bg-[var(--hover)] " +
                  (detail?.id === s.id
                    ? "border-[var(--accent)] bg-[var(--accent-soft)]/40"
                    : "border-[var(--border)]")
                }
                onClick={() => openDetail(s.id)}
              >
                <span className="min-w-0 flex-1">
                  <span className="block truncate font-medium">{s.name}</span>
                  <span className="block truncate text-xs text-[var(--muted)]">
                    {s.trigger_description}
                  </span>
                </span>
                {s.state === "needs_reverify" && (
                  <span
                    className="shrink-0 rounded bg-[var(--warn-bg)] px-1.5 py-0.5 text-[10px] text-[var(--warn-fg)]"
                    title={t("skills.warn.reverify")}
                  >
                    ⚠ {t("skills.warn.short")}
                  </span>
                )}
                <StateBadge state={s.state} />
                <span className="shrink-0 text-[10px] text-[var(--muted)]">
                  ✓{s.success_count} ✗{s.failure_count} v{s.version}
                </span>
              </div>
            ))}
          </div>
        </Card>
      </div>

      {detail && (
        <aside className="flex w-[420px] shrink-0 flex-col gap-3 overflow-auto rounded-xl border border-[var(--border)] bg-[var(--panel)] p-4 text-sm">
          <div className="flex items-center gap-2">
            <h3 className="truncate text-sm font-semibold">{detail.name}</h3>
            <StateBadge state={detail.state} />
            <button
              className="ml-auto rounded px-1.5 py-0.5 text-xs text-[var(--muted)] hover:bg-[var(--hover)] hover:text-[var(--fg)]"
              onClick={() => setDetail(null)}
              title={t("skills.detail.close")}
            >
              ✕
            </button>
          </div>

          {detail.dep_status.some((d) => !d.valid) && (
            <NotificationStrip icon="bell" tone="warn">
              {t("skills.warn.reverify")}
            </NotificationStrip>
          )}

          <div>
            <h4 className="mb-1 text-xs font-semibold text-[var(--muted)]">
              {t("skills.detail.deps")}
            </h4>
            {detail.dep_status.length === 0 && (
              <p className="text-xs text-[var(--muted)]">{t("skills.detail.deps_none")}</p>
            )}
            <ul className="space-y-1">
              {detail.dep_status.map((d) => (
                <li key={`${d.kind}:${d.id}`} className="flex items-center gap-2 text-xs">
                  <span
                    className={
                      d.valid
                        ? "text-[var(--success-fg)]"
                        : "text-[var(--danger-fg)]"
                    }
                  >
                    {d.valid ? "✓" : "✗"}
                  </span>
                  <span className="min-w-0 flex-1 truncate" title={d.reason || undefined}>
                    {d.kind}:{d.id}
                    {d.current_version !== null && (
                      <span className="text-[var(--muted)]"> v{d.current_version}</span>
                    )}
                  </span>
                  {!d.valid && (
                    <span className="shrink-0 text-[10px] text-[var(--danger-fg)]">
                      {d.reason}
                    </span>
                  )}
                </li>
              ))}
            </ul>
          </div>

          <div>
            <h4 className="mb-1 text-xs font-semibold text-[var(--muted)]">
              {t("skills.detail.md")}
            </h4>
            <div className="rounded-md border border-[var(--border)] bg-[var(--code-bg)] p-2">
              <Markdown md={detail.skill_markdown} />
            </div>
          </div>

          <div>
            <h4 className="mb-1 text-xs font-semibold text-[var(--muted)]">
              {t("skills.detail.outcomes")}
            </h4>
            {detail.outcomes.length === 0 && (
              <p className="text-xs text-[var(--muted)]">{t("skills.detail.outcomes_none")}</p>
            )}
            <ul className="space-y-1">
              {detail.outcomes.map((o) => (
                <li
                  key={o.id}
                  className="flex items-center gap-2 rounded border border-[var(--border)] px-2 py-1 text-[11px]"
                >
                  <span
                    className={
                      "shrink-0 rounded px-1.5 py-0.5 text-[10px] " +
                      (o.eval_kind === "skill_dry_run"
                        ? "bg-[var(--accent-soft)] text-[var(--accent-fg)]"
                        : "bg-[var(--hover)] text-[var(--muted)]")
                    }
                  >
                    {o.eval_kind === "skill_dry_run"
                      ? t("skills.badge.dryrun")
                      : t("skills.badge.outcome")}
                  </span>
                  <span className={o.passed ? "text-[var(--success-fg)]" : "text-[var(--danger-fg)]"}>
                    {o.passed ? "✓" : "✗"}
                  </span>
                  <span className="min-w-0 flex-1 truncate text-[var(--muted)]">
                    {o.details.note ??
                      (o.details.mode === "replay"
                        ? `${o.details.passed_steps ?? 0}/${o.details.steps ?? 0}`
                        : "")}
                  </span>
                  <span className="shrink-0 text-[var(--muted)]">{o.created_at}</span>
                </li>
              ))}
            </ul>
          </div>

          <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs">
            <dt className="text-[var(--muted)]">{t("skills.detail.recipe")}</dt>
            <dd>{detail.recipe_kind}</dd>
            <dt className="text-[var(--muted)]">{t("skills.detail.version")}</dt>
            <dd>v{detail.version}</dd>
            <dt className="text-[var(--muted)]">{t("skills.detail.targets")}</dt>
            <dd className="truncate">
              {detail.target_object_id || "—"} / {detail.target_action_id || "—"}
            </dd>
            {/* FX2 追加块：来源行（接口早已返回 source_trace_ids，此前未展示） */}
            <dt className="text-[var(--muted)]">{t("skills.detail.source")}</dt>
            <dd>
              {(detail.source_trace_ids ?? []).length > 0
                ? t("skills.detail.source.auto", {
                    n: (detail.source_trace_ids ?? []).length,
                  })
                : t("skills.detail.source.manual")}
            </dd>
            <dt className="text-[var(--muted)]">{t("skills.detail.updated")}</dt>
            <dd>{detail.updated_at}</dd>
          </dl>

          <div className="flex flex-wrap gap-2">
            <Btn variant="primary" disabled={busy} onClick={() => runDryRun(detail.id)}>
              {t("skills.action.dryrun")}
            </Btn>
            <Btn variant="success" disabled={busy} onClick={() => recordOutcome(detail.id, true)}>
              {t("skills.action.success")}
            </Btn>
            <Btn variant="danger" disabled={busy} onClick={() => recordOutcome(detail.id, false)}>
              {t("skills.action.fail")}
            </Btn>
          </div>
          <p className="text-[10px] leading-relaxed text-[var(--muted)]">
            {t("skills.detail.match_note")}
          </p>
        </aside>
      )}

      {createOpen && (
        <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/40 p-6">
          <Card className="flex max-h-[80vh] w-[560px] flex-col gap-3 overflow-auto">
            <h3 className="text-sm font-semibold">{t("skills.form.title")}</h3>
            <label className="flex flex-col gap-1 text-xs">
              <span className="text-[var(--muted)]">{t("skills.form.name")}</span>
              <input
                className={inputCls}
                value={form.name}
                onChange={(e) => setForm((f) => ({ ...f, name: e.target.value }))}
              />
            </label>
            <label className="flex flex-col gap-1 text-xs">
              <span className="text-[var(--muted)]">{t("skills.form.trigger")}</span>
              <input
                className={inputCls}
                value={form.trigger_description}
                onChange={(e) =>
                  setForm((f) => ({ ...f, trigger_description: e.target.value }))
                }
              />
            </label>
            <div className="flex gap-2">
              <label className="flex flex-1 flex-col gap-1 text-xs">
                <span className="text-[var(--muted)]">{t("skills.form.object")}</span>
                <select
                  className={inputCls}
                  value={form.target_object_id}
                  onChange={(e) => pickObject(e.target.value)}
                >
                  <option value="">{t("skills.form.object_none")}</option>
                  {(world?.objects ?? []).map((o: any) => (
                    <option key={o.id} value={o.id}>
                      {o.display_name ?? o.name}
                    </option>
                  ))}
                </select>
              </label>
              <label className="flex flex-1 flex-col gap-1 text-xs">
                <span className="text-[var(--muted)]">{t("skills.form.action")}</span>
                <select
                  className={inputCls}
                  value={form.target_action_id}
                  disabled={!form.target_object_id}
                  onChange={(e) => setForm((f) => ({ ...f, target_action_id: e.target.value }))}
                >
                  <option value="">{t("skills.form.object_none")}</option>
                  {objectActions.map((a: any) => (
                    <option key={a.id} value={a.id}>
                      {a.name}
                    </option>
                  ))}
                </select>
              </label>
            </div>
            {/* FX2 追加块：配方类型选择（API/状态早有此字段，表单补齐入口） */}
            <label className="flex flex-col gap-1 text-xs">
              <span className="text-[var(--muted)]">{t("skills.form.recipe")}</span>
              <select
                className={inputCls}
                value={form.recipe_kind}
                onChange={(e) =>
                  setForm((f) => ({ ...f, recipe_kind: e.target.value }))
                }
              >
                <option value="deterministic_steps">
                  {t("skills.form.recipe.steps")}
                </option>
                <option value="prompt_playbook">
                  {t("skills.form.recipe.playbook")}
                </option>
              </select>
            </label>
            <label className="flex flex-col gap-1 text-xs">
              <span className="text-[var(--muted)]">{t("skills.form.markdown")}</span>
              <textarea
                className={`${inputCls} min-h-32 font-mono`}
                value={form.skill_markdown}
                onChange={(e) => setForm((f) => ({ ...f, skill_markdown: e.target.value }))}
              />
            </label>
            <div className="flex justify-end gap-2">
              <Btn variant="secondary" onClick={() => setCreateOpen(false)}>
                {t("skills.form.cancel")}
              </Btn>
              <Btn
                variant="primary"
                disabled={busy || !form.name.trim() || !form.trigger_description.trim()}
                onClick={submitCreate}
              >
                {t("skills.form.submit")}
              </Btn>
            </div>
          </Card>
        </div>
      )}
    </div>
  );

  // ── 提案 tab：curator 审阅队列 ───────────────────────────────────────
  const proposalsTab = (
    <Card>
      <SectionHeader
        title={t("skills.proposals.title")}
        hint={`${(proposals ?? []).length}`}
        // FX2 追加块：技能提案同样汇入批量审阅队列，给出统一处理入口
        action={
          onNavigate ? (
            <Btn onClick={() => onNavigate("digest")}>
              {t("skills.proposals.go_digest")}
            </Btn>
          ) : undefined
        }
      />
      {(proposals ?? []).length === 0 && proposals !== null && (
        <p className="text-xs text-[var(--muted)]">{t("skills.proposals.empty")}</p>
      )}
      <div className="space-y-2">
        {(proposals ?? []).map((p) => (
          <div
            key={p.id}
            className="rounded-lg border border-[var(--border)] px-3 py-2 text-sm"
          >
            <div className="flex items-center gap-2">
              <span className="rounded bg-[var(--accent-soft)] px-1.5 py-0.5 text-[10px] text-[var(--accent-fg)]">
                {p.proposal_kind}
              </span>
              <span className="min-w-0 flex-1 truncate font-medium">
                {p.payload.name ?? p.id}
              </span>
              <span className="shrink-0 text-[10px] text-[var(--muted)]">
                {p.target_id
                  ? `${t("skills.proposals.target_update")} ${p.target_id}`
                  : t("skills.proposals.target_new")}
              </span>
            </div>
            <p className="mt-1 text-xs text-[var(--muted)]">
              {p.payload.trigger_description}
            </p>
            {p.reason && (
              <p className="mt-1 text-[11px] text-[var(--muted)]">理由：{p.reason}</p>
            )}
            <div className="mt-2 flex gap-2">
              <Btn
                variant="primary"
                disabled={busy}
                onClick={() => reviewProposal(p.id, "approve")}
              >
                {t("skills.proposals.approve")}
              </Btn>
              <Btn
                variant="danger"
                disabled={busy}
                onClick={() => reviewProposal(p.id, "reject")}
              >
                {t("skills.proposals.reject")}
              </Btn>
            </div>
          </div>
        ))}
      </div>
    </Card>
  );

  // ── 世界 tab：本体 + 桥接（原有内容） ────────────────────────────────
  const worldTab = (
    <div className="space-y-4">
      <Card>
        <SectionHeader title="世界本体 & 技能目录" action={<Btn onClick={loadAll}>刷新</Btn>} />
        {world && (
          <div className="mb-2 text-xs text-[var(--muted)]">
            objects {(world.objects ?? []).length} · active policies{" "}
            {world.active_policies} · pending proposals{" "}
            {world.pending_proposals} · entities {world.canonical_entities}
          </div>
        )}
        {world && (world.objects ?? []).length > 0 && (
          <div className="mb-2 flex flex-wrap gap-1">
            {world.objects.map((o: any) => (
              <span
                key={o.id}
                className="rounded bg-[var(--accent-soft)] px-2 py-0.5 text-[10px] text-[var(--accent-fg)]"
                title={o.id}
              >
                {o.display_name ?? o.name}
                <span className="opacity-60"> @{o.system_id}</span>
              </span>
            ))}
          </div>
        )}
      </Card>

      <Card>
        <SectionHeader title="跨区桥接" />
        <div className="mb-2 flex gap-2">
          <input
            className={`w-40 ${inputCls}`}
            placeholder="target_workspace_id"
            value={bridgeTarget}
            onChange={(e) => setBridgeTarget(e.target.value)}
          />
          <Btn
            onClick={() =>
              run("建桥", () =>
                api.post("/v1/bridges", {
                  workspace_id: ws,
                  target_workspace_id: bridgeTarget,
                }),
              ).then(loadAll)
            }
          >
            建立（beliefs_only）
          </Btn>
        </div>
        {(bridges ?? []).map((b: any) => (
          <div
            key={b.id}
            className="mb-1 flex items-center gap-2 text-xs text-[var(--muted)]"
          >
            → {b.target_workspace_id}
            <span className="rounded bg-[var(--hover)] px-1.5 py-0.5 text-[10px]">
              {b.scope_filter}
            </span>
            <Btn
              variant="danger"
              onClick={() =>
                run("拆桥", () =>
                  api.del(
                    `/v1/bridges?workspace_id=${encodeURIComponent(ws)}` +
                      `&target_workspace_id=${encodeURIComponent(b.target_workspace_id)}`,
                  ),
                ).then(loadAll)
              }
            >
              拆除
            </Btn>
          </div>
        ))}
        {(bridges ?? []).length === 0 && bridges !== null && (
          <div className="text-xs text-[var(--muted)]">（无桥接）</div>
        )}
      </Card>
    </div>
  );

  // ── 运维 tab：降级状态/指标 + 运维（原有内容） ───────────────────────
  const evalTab = (
    <div className="flex flex-col gap-4">
      <Card>
        <SectionHeader title={t("skills.eval.title")} />
        {evals === null ? (
          <p className="text-xs text-[var(--muted)]">…</p>
        ) : evals.length === 0 ? (
          <p className="text-xs text-[var(--muted)]">{t("skills.eval.none")}</p>
        ) : (
          <table className="w-full text-left text-xs">
            <thead className="text-[var(--muted)]">
              <tr>
                <th className="py-1 font-medium">{t("skills.eval.col.target")}</th>
                <th className="py-1 font-medium">{t("skills.eval.col.kind")}</th>
                <th className="py-1 font-medium">{t("skills.eval.col.result")}</th>
                <th className="py-1 font-medium">{t("skills.eval.col.score")}</th>
                <th className="py-1 font-medium">{t("skills.eval.col.time")}</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-[var(--border)]">
              {evals.map((e: any) => (
                <tr key={e.id}>
                  <td className="py-1.5 [overflow-wrap:anywhere]">{e.skill_name}</td>
                  <td className="py-1.5">{e.eval_kind}</td>
                  <td
                    className={
                      "py-1.5 " +
                      (e.passed
                        ? "text-[var(--success-fg)]"
                        : "text-[var(--danger-fg)]")
                    }
                  >
                    {e.passed ? t("skills.eval.passed") : t("skills.eval.failed")}
                  </td>
                  <td className="py-1.5 font-mono">{Number(e.score ?? 0).toFixed(2)}</td>
                  <td className="py-1.5 font-mono text-[var(--muted)]">
                    {(e.created_at ?? "").slice(0, 19).replace("T", " ")}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </Card>
      <Card className="flex flex-col gap-2">
        <SectionHeader title={t("skills.causal.title")} />
        <p className="text-xs text-[var(--muted)]">{t("skills.causal.hint")}</p>
        <div className="flex gap-2">
          <input
            value={causalId}
            onChange={(e) => setCausalId(e.target.value)}
            placeholder="evt_…"
            className="flex-1 rounded-md border border-[var(--border)] bg-transparent px-3 py-1.5 text-xs outline-none focus:border-[var(--accent)]"
          />
          <Btn
            disabled={causalId.trim().length === 0}
            onClick={() => {
              setCausalErr("");
              setCausal(null);
              api
                .get(
                  `/v1/cognition/causal-trace?workspace_id=${encodeURIComponent(getWs())}&event_id=${encodeURIComponent(causalId.trim())}`,
                )
                .then(setCausal)
                .catch((e: any) => setCausalErr(String(e.message ?? e)));
            }}
          >
            {t("skills.causal.go")}
          </Btn>
        </div>
        {causalErr && <p className="text-xs text-[var(--danger-fg)]">{causalErr}</p>}
        {causal && Array.isArray(causal.events) && (
          <div className="flex flex-col gap-1">
            {causal.events.map((ev: any) => (
              <div key={ev.id} className="flex items-center gap-2 text-xs">
                <span className="font-mono text-[var(--muted)]">#{ev.seq}</span>
                <span
                  className={
                    ev.event_type === "impasse" || ev.event_type === "breakdown"
                      ? "text-[var(--warn-fg)]"
                      : ev.event_type === "human_edit"
                        ? "text-[var(--success-fg)]"
                        : "text-[var(--fg)]/85"
                  }
                >
                  {ev.event_type}
                </span>
                <span className="text-[var(--muted)]">
                  {(ev.stream_id ?? "").slice(0, 12)}
                </span>
                <span className="ml-auto font-mono text-[var(--muted)]">
                  {(ev.created_at ?? "").slice(0, 19)}
                </span>
              </div>
            ))}
            {Array.isArray(causal.derived) && causal.derived.length > 0 && (
              <div className="mt-1 flex flex-col gap-1">
                <div className="text-xs font-medium text-[var(--muted)]">
                  {t("skills.causal.derived")}
                </div>
                {causal.derived.map((d: any) => (
                  <div key={d.id} className="text-xs [overflow-wrap:anywhere]">
                    {unitTypeLabel(t, d.unit_type)} · {d.gist}
                  </div>
                ))}
              </div>
            )}
          </div>
        )}
      </Card>
    </div>
  );

  const opsTab = (
    <div className="space-y-4">
      <Card>
        <SectionHeader title="降级状态 & 指标" />
        {health && (
          <div className="mb-1 text-xs text-[var(--muted)]">
            Zero-LLM: {String(health.zero_llm)} · Embedding: {health.embedding?.configured
              ? health.embedding.model
              : "off (BM25)"}{" "}
            · v{health.version} · uptime{" "}
            {health.uptime_secs}s
          </div>
        )}
        {projection && (
          <div className="mb-2 text-xs text-[var(--muted)]">
            投影:{" "}
            {(projection.projections ?? [])
              .map(
                (p: any) => `${p.name} v${p.version}${p.up_to_date ? "✓" : "✗"}`,
              )
              .join(" · ")}
          </div>
        )}
        {metrics && (
          <div className="grid grid-cols-2 gap-1 text-xs text-[var(--muted)]">
            <span>observe {metrics.observe_total}</span>
            <span>searches {metrics.searches}</span>
            <span>search p95 {metrics.search_fast_p95_ms ?? "—"}ms</span>
            <span>precheck p95 {metrics.precheck_p95_ms ?? "—"}ms</span>
            <span>
              surprise pass{" "}
              {(Number(metrics.surprise_pass_rate ?? 0) * 100).toFixed(0)}%
            </span>
            <span>
              impasse {(Number(metrics.impasse_rate ?? 0) * 100).toFixed(0)}%
            </span>
            <span>token spent {metrics.daily_token_spent}</span>
            <span>
              gate: learn {metrics.gate_decisions?.learn_semantic} · skip{" "}
              {metrics.gate_decisions?.skip_known}
            </span>
          </div>
        )}
      </Card>

      <Card>
        <SectionHeader title="运维（admin）" />
        <div className="mb-2 flex flex-wrap gap-2">
          <Btn onClick={() => run("重建索引", () => api.post("/v1/rebuild"))}>
            Rebuild 全量重建
          </Btn>
          <Btn
            onClick={() =>
              downloadExport(false, passphrase).catch((e) =>
                setError(String((e as Error).message ?? e)),
              )
            }
          >
            导出 OKF（加密）
          </Btn>
          <Btn
            onClick={() =>
              downloadExport(true, "").catch((e) => setError(String((e as Error).message ?? e)))
            }
            title="明文导出仅供本机审计"
          >
            导出（明文）
          </Btn>
          <Btn
            onClick={() =>
              downloadExportMarkdown().catch((e) => setError(String((e as Error).message ?? e)))
            }
            title="开放可读 Markdown 导出（PRD P0）"
          >
            导出（Markdown）
          </Btn>
          <Btn
            variant="success"
            onClick={() =>
              run("Dry-run 巩固", () =>
                api.post("/v1/sleep/run", { workspace_id: ws }),
              ).then((r) => {
                if (r === null) return r;
                // FX2 追加块：巩固会写 AI 晨报 / 结晶 / 新技能，
                // 失效工作区与上下文缓存并重拉目录，保持跨视图新鲜
                viewCache.removePrefix("workspace");
                viewCache.removePrefix("context");
                loadSkills();
                loadProposals();
                return r;
              })
            }
            title="睡眠巩固：结晶 + 技能录像回放晋升 + AI 晨报（admin）"
          >
            {t("skills.dryrun")}
          </Btn>
        </div>
        <input
          className={`mb-2 w-56 ${inputCls}`}
          type="password"
          placeholder="加密口令（导出用）"
          value={passphrase}
          onChange={(e) => setPassphrase(e.target.value)}
        />
        <div className="mb-2 flex gap-2">
          <input
            className={`w-44 ${inputCls}`}
            placeholder="stream_id（级联擦除）"
            value={stream}
            onChange={(e) => setStream(e.target.value)}
          />
          <Btn
            variant="warn"
            onClick={() =>
              run("擦除预览", () =>
                api.post("/v1/redact/preview", { workspace_id: ws, stream_id: stream }),
              ).then(setPreview)
            }
          >
            擦除预览
          </Btn>
          <Btn
            variant="danger"
            disabled={!stream}
            onClick={() =>
              run("级联擦除", () =>
                api.post("/v1/redact/commit", { workspace_id: ws, stream_id: stream }),
              )
            }
          >
            确认擦除
          </Btn>
        </div>
        {preview && <pre className={preCls}>{JSON.stringify(preview, null, 2)}</pre>}
        {report && <pre className={preCls}>{report}</pre>}
      </Card>
    </div>
  );

  return (
    <section className="space-y-4">
      <PageHeader title={t("nav.skills")} subtitle={t("skills.subtitle")} />

      {skills !== null && (
        <NotificationStrip icon="bell" tone={reverifyCount > 0 ? "warn" : "neutral"}>
          {reverifyCount > 0
            ? t("skills.strip.reverify", { n: reverifyCount })
            : t("skills.strip.ok")}
        </NotificationStrip>
      )}

      <TabRow
        label={t("nav.skills")}
        active={tab}
        onChange={setTab}
        items={[
          { id: "skills", label: t("skills.tab.skills") },
          { id: "proposals", label: t("skills.tab.proposals") },
          { id: "world", label: t("skills.tab.world") },
          { id: "ops", label: t("skills.tab.ops") },
          { id: "eval", label: t("skills.tab.eval") },
        ]}
      />

      {tab === "skills" && skillsTab}
      {tab === "proposals" && proposalsTab}
      {tab === "world" && worldTab}
      {tab === "ops" && opsTab}
      {tab === "eval" && evalTab}

      {error && <div className="text-xs text-[var(--danger-fg)]">{error}</div>}

      {toast && (
        <div className="fixed bottom-4 left-1/2 z-50 -translate-x-1/2 rounded-md border border-[var(--border)] bg-[var(--panel)] px-4 py-2 text-sm shadow-lg">
          {toast}
        </div>
      )}
    </section>
  );
}