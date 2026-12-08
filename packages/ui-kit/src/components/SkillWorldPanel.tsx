import { useState } from "react";
import { api, getWs, downloadExport } from "../api";
import { useI18n } from "../i18n";
import {
  Btn,
  Card,
  NotificationStrip,
  PageHeader,
  SectionHeader,
  TabRow,
} from "../shell/ui";

/**
 * 模块 6 `SkillAndWorldPanel & CognitiveSettings`（SPEC §5.1）：
 * world_* 展示、技能目录（状态/依赖/Dry-run 测试）、降级状态、
 * Rebuild 与 OKF 备份恢复、级联擦除预览、桥接治理、指标。
 * P1b：重绘到设计令牌 + 内容区原语（页头/tab/卡片/通知条），行为不变。
 */
const STATE_STYLE: Record<string, string> = {
  verified: "bg-[var(--success-bg)] text-[var(--success-fg)]",
  draft: "bg-[var(--hover)] text-[var(--muted)]",
  needs_reverify: "bg-[var(--warn-bg)] text-[var(--warn-fg)]",
  deprecated: "bg-[var(--danger-bg)] text-[var(--danger-fg)]",
};

const inputCls =
  "rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-xs text-[var(--fg)]";
const preCls =
  "mb-2 overflow-auto rounded bg-[var(--code-bg)] p-2 text-[11px] text-[var(--fg)]/90";

export default function SkillWorldPanel() {
  const { t } = useI18n();
  const [tab, setTab] = useState("catalog");
  const [skills, setSkills] = useState<any[] | null>(null);
  const [world, setWorld] = useState<any>(null);
  const [metrics, setMetrics] = useState<any>(null);
  const [health, setHealth] = useState<any>(null);
  const [projection, setProjection] = useState<any>(null);
  const [report, setReport] = useState("");
  const [stream, setStream] = useState("");
  const [preview, setPreview] = useState<any>(null);
  const [passphrase, setPassphrase] = useState("");
  const [bridgeTarget, setBridgeTarget] = useState("");
  const [bridges, setBridges] = useState<any[] | null>(null);
  const [error, setError] = useState("");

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

  const loadAll = async () => {
    setError("");
    const ws = encodeURIComponent(getWs());
    try {
      const [s, w, m, h, p, b] = await Promise.all([
        api.get(`/v1/skills?workspace_id=${ws}`),
        api.get(`/v1/ontology/inspect?workspace_id=${ws}`),
        api.get("/v1/metrics"),
        api.get("/v1/health"),
        api.get("/v1/projection/status"),
        api.get(`/v1/bridges?workspace_id=${ws}`),
      ]);
      setSkills(s);
      setWorld(w);
      setMetrics(m);
      setHealth(h);
      setProjection(p);
      setBridges(b);
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  const redactPreview = () =>
    run("擦除预览", () =>
      api.post("/v1/redact/preview", {
        workspace_id: getWs(),
        stream_id: stream,
      }),
    ).then(setPreview);

  const reverify = (skills ?? []).filter(
    (s: any) => s.state === "needs_reverify",
  ).length;

  // ── 目录 tab：世界本体与技能 + 桥接 ─────────────────────────────────
  const catalogLeft = (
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
          {(skills ?? []).length === 0 && skills !== null && (
            <div className="text-xs text-[var(--muted)]">（无技能）</div>
          )}
          <table className="w-full border-collapse text-xs">
            <tbody>
              {(skills ?? []).map((s: any) => (
                <tr key={s.id} className="border-b border-[var(--border)]">
                  <td className="px-1 py-1">{s.name}</td>
                  <td className="px-1 py-1 text-[var(--muted)]">
                    {s.trigger_description}
                  </td>
                  <td className="px-1 py-1">
                    <span
                      className={`rounded px-2 py-0.5 ${STATE_STYLE[s.state] ?? ""}`}
                    >
                      {s.state}
                    </span>
                  </td>
                  <td className="px-1 py-1 text-[var(--muted)]">
                    ✓{s.success_count} ✗{s.failure_count} v{s.version}
                  </td>
                  <td className="px-1 py-1 text-[10px] text-[var(--muted)]">
                    {(s.bound_deps ?? [])
                      .map((d: any) => `${d.kind}:${d.id}`)
                      .join(" ")}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          <div className="mt-2">
            <Btn
              variant="success"
              onClick={() =>
                run("Dry-run 巩固", () =>
                  api.post("/v1/sleep/run", { workspace_id: getWs() }),
                )
              }
              title="睡眠巩固：结晶 + 技能录像回放晋升 + AI 晨报（admin）"
            >
              Dry-run 巩固测试
            </Btn>
          </div>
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
                    workspace_id: getWs(),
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
                      `/v1/bridges?workspace_id=${encodeURIComponent(getWs())}` +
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

  // ── 运行与运维 tab：降级状态/指标 + 运维 ────────────────────────────
  const runtime = (
    <div className="space-y-4">
      <Card>
        <SectionHeader title="降级状态 & 指标" />
        {health && (
          <div className="mb-1 text-xs text-[var(--muted)]">
            Zero-LLM: {String(health.zero_llm)} · v{health.version} · uptime{" "}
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
                setError(String(e.message ?? e)),
              )
            }
          >
            导出 OKF（加密）
          </Btn>
          <Btn
            onClick={() =>
              downloadExport(true, "").catch((e) => setError(String(e.message ?? e)))
            }
            title="明文导出仅供本机审计"
          >
            导出（明文）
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
          <Btn variant="warn" onClick={redactPreview}>
            擦除预览
          </Btn>
          <Btn
            variant="danger"
            disabled={!stream}
            onClick={() =>
              run(
                "级联擦除",
                () =>
                  api.post("/v1/redact/commit", {
                    workspace_id: getWs(),
                    stream_id: stream,
                  }),
              )
            }
          >
            确认擦除
          </Btn>
        </div>
        {preview && <pre className={preCls}>{JSON.stringify(preview, null, 2)}</pre>}
        {report && <pre className={preCls}>{report}</pre>}
        {error && (
          <div className="text-xs text-[var(--danger-fg)]">{error}</div>
        )}
      </Card>
    </div>
  );

  return (
    <section className="space-y-4">
      <PageHeader title={t("nav.skills")} subtitle={t("skills.subtitle")} />

      <Card>
        <h2 className="text-sm font-semibold">{t("skills.intro.title")}</h2>
        <p className="mt-1 max-w-2xl text-sm text-[var(--muted)]">
          {t("skills.intro.desc")}
        </p>
        <div className="mt-3 flex flex-wrap gap-2">
          <Btn variant="primary" onClick={loadAll}>
            {t("skills.load")}
          </Btn>
        </div>
      </Card>

      {skills !== null && (
        <NotificationStrip icon="bell" tone={reverify > 0 ? "warn" : "neutral"}>
          {reverify > 0
            ? t("skills.strip.reverify", { n: reverify })
            : t("skills.strip.ok")}
        </NotificationStrip>
      )}

      <TabRow
        label={t("nav.skills")}
        active={tab}
        onChange={setTab}
        items={[
          { id: "catalog", label: t("skills.tab.catalog") },
          { id: "ops", label: t("skills.tab.ops") },
        ]}
      />

      {tab === "catalog" ? (
        <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
          {catalogLeft}
          <div className="space-y-4">{runtime}</div>
        </div>
      ) : (
        runtime
      )}
    </section>
  );
}