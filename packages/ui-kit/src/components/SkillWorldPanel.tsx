import { useState } from "react";
import { api, getWs, downloadExport } from "../api";

/**
 * 模块 6 `SkillAndWorldPanel & CognitiveSettings`（SPEC §5.1）：
 * world_* 展示、技能目录（状态/依赖/Dry-run 测试）、降级状态、
 * Rebuild 与 OKF 备份恢复、级联擦除预览、桥接治理、指标。
 */
const STATE_STYLE: Record<string, string> = {
  verified: "bg-[#2a4a2a] text-[#b8dcb8]",
  draft: "bg-[#2c3641] text-[#b9c4d0]",
  needs_reverify: "bg-[#6e5a24] text-[#f0e2b6]",
  deprecated: "bg-[#5a2c2c] text-[#e8b4b4]",
};

export default function SkillWorldPanel() {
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

  return (
    <section className="grid grid-cols-1 gap-3 lg:grid-cols-2">
      {/* 左列：世界与技能 */}
      <div className="space-y-3">
        <div className="rounded-lg border border-[#232a33] bg-[#161c24] p-3">
          <div className="mb-2 flex items-center gap-2">
            <h2 className="text-sm text-[#8fb4e3]">世界本体 & 技能目录</h2>
            <button
              className="rounded bg-[#24466e] px-2 py-0.5 text-xs hover:bg-[#2d5788]"
              onClick={loadAll}
            >
              刷新
            </button>
          </div>
          {world && (
            <div className="mb-2 text-xs text-[#8b96a5]">
              objects {(world.objects ?? []).length} · active policies{" "}
              {world.active_policies} · pending proposals{" "}
              {world.pending_proposals} · entities{" "}
              {world.canonical_entities}
            </div>
          )}
          {world && (world.objects ?? []).length > 0 && (
            <div className="mb-2 flex flex-wrap gap-1">
              {world.objects.map((o: any) => (
                <span
                  key={o.id}
                  className="rounded bg-[#24466e] px-2 py-0.5 text-[10px]"
                  title={o.id}
                >
                  {o.display_name ?? o.name}
                  <span className="opacity-60"> @{o.system_id}</span>
                </span>
              ))}
            </div>
          )}
          {(skills ?? []).length === 0 && skills !== null && (
            <div className="text-xs text-[#7c8794]">（无技能）</div>
          )}
          <table className="w-full border-collapse text-xs">
            <tbody>
              {(skills ?? []).map((s: any) => (
                <tr key={s.id} className="border-b border-[#1a212b]">
                  <td className="px-1 py-1">{s.name}</td>
                  <td className="px-1 py-1 text-[#7c8794]">
                    {s.trigger_description}
                  </td>
                  <td className="px-1 py-1">
                    <span
                      className={`rounded px-2 py-0.5 ${STATE_STYLE[s.state] ?? ""}`}
                    >
                      {s.state}
                    </span>
                  </td>
                  <td className="px-1 py-1 text-[#7c8794]">
                    ✓{s.success_count} ✗{s.failure_count} v{s.version}
                  </td>
                  <td className="px-1 py-1 text-[10px] text-[#7c8794]">
                    {(s.bound_deps ?? [])
                      .map((d: any) => `${d.kind}:${d.id}`)
                      .join(" ")}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          <button
            className="mt-2 rounded bg-[#2a4a2a] px-2 py-0.5 text-xs hover:bg-[#356035]"
            onClick={() =>
              run("Dry-run 巩固", () =>
                api.post("/v1/sleep/run", { workspace_id: getWs() }),
              )
            }
            title="睡眠巩固：结晶 + 技能录像回放晋升 + AI 晨报（admin）"
          >
            Dry-run 巩固测试
          </button>
        </div>

        <div className="rounded-lg border border-[#232a33] bg-[#161c24] p-3">
          <h2 className="mb-2 text-sm text-[#8fb4e3]">跨区桥接</h2>
          <div className="mb-2 flex gap-2">
            <input
              className="w-40 rounded-md border border-[#2c3641] bg-[#1a212b] px-2 py-1 text-xs"
              placeholder="target_workspace_id"
              value={bridgeTarget}
              onChange={(e) => setBridgeTarget(e.target.value)}
            />
            <button
              className="rounded bg-[#24466e] px-2 py-0.5 text-xs hover:bg-[#2d5788]"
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
            </button>
          </div>
          {(bridges ?? []).map((b: any) => (
            <div
              key={b.id}
              className="mb-1 flex items-center gap-2 text-xs text-[#8b96a5]"
            >
              → {b.target_workspace_id}
              <span className="rounded bg-[#2c3641] px-1.5 py-0.5 text-[10px]">
                {b.scope_filter}
              </span>
              <button
                className="rounded bg-[#5a2c2c] px-2 py-0.5 text-[10px] hover:bg-[#6e3a3a]"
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
              </button>
            </div>
          ))}
          {(bridges ?? []).length === 0 && bridges !== null && (
            <div className="text-xs text-[#7c8794]">（无桥接）</div>
          )}
        </div>
      </div>

      {/* 右列：认知设置 */}
      <div className="space-y-3">
        <div className="rounded-lg border border-[#232a33] bg-[#161c24] p-3">
          <h2 className="mb-2 text-sm text-[#8fb4e3]">降级状态 & 指标</h2>
          {health && (
            <div className="mb-1 text-xs text-[#8b96a5]">
              Zero-LLM: {String(health.zero_llm)} · v{health.version} ·
              uptime {health.uptime_secs}s
            </div>
          )}
          {projection && (
            <div className="mb-2 text-xs text-[#8b96a5]">
              投影:{" "}
              {(projection.projections ?? [])
                .map(
                  (p: any) =>
                    `${p.name} v${p.version}${p.up_to_date ? "✓" : "✗"}`,
                )
                .join(" · ")}
            </div>
          )}
          {metrics && (
            <div className="grid grid-cols-2 gap-1 text-xs text-[#8b96a5]">
              <span>observe {metrics.observe_total}</span>
              <span>searches {metrics.searches}</span>
              <span>
                search p95 {metrics.search_fast_p95_ms ?? "—"}ms
              </span>
              <span>
                precheck p95 {metrics.precheck_p95_ms ?? "—"}ms
              </span>
              <span>
                surprise pass {(Number(metrics.surprise_pass_rate ?? 0) * 100).toFixed(0)}%
              </span>
              <span>
                impasse {(Number(metrics.impasse_rate ?? 0) * 100).toFixed(0)}%
              </span>
              <span>token spent {metrics.daily_token_spent}</span>
              <span>
                gate: learn {metrics.gate_decisions?.learn_semantic} ·
                skip {metrics.gate_decisions?.skip_known}
              </span>
            </div>
          )}
        </div>

        <div className="rounded-lg border border-[#232a33] bg-[#161c24] p-3">
          <h2 className="mb-2 text-sm text-[#8fb4e3]">运维（admin）</h2>
          <div className="mb-2 flex flex-wrap gap-2">
            <button
              className="rounded bg-[#24466e] px-2 py-0.5 text-xs hover:bg-[#2d5788]"
              onClick={() => run("重建索引", () => api.post("/v1/rebuild"))}
            >
              Rebuild 全量重建
            </button>
            <button
              className="rounded bg-[#24466e] px-2 py-0.5 text-xs hover:bg-[#2d5788]"
              onClick={() => downloadExport(false, passphrase).catch((e) => setError(String(e.message ?? e)))}
            >
              导出 OKF（加密）
            </button>
            <button
              className="rounded bg-[#2c3641] px-2 py-0.5 text-xs hover:bg-[#3a4652]"
              onClick={() => downloadExport(true, "").catch((e) => setError(String(e.message ?? e)))}
              title="明文导出仅供本机审计"
            >
              导出（明文）
            </button>
          </div>
          <input
            className="mb-2 w-56 rounded-md border border-[#2c3641] bg-[#1a212b] px-2 py-1 text-xs"
            type="password"
            placeholder="加密口令（导出用）"
            value={passphrase}
            onChange={(e) => setPassphrase(e.target.value)}
          />
          <div className="mb-2 flex gap-2">
            <input
              className="w-44 rounded-md border border-[#2c3641] bg-[#1a212b] px-2 py-1 text-xs"
              placeholder="stream_id（级联擦除）"
              value={stream}
              onChange={(e) => setStream(e.target.value)}
            />
            <button
              className="rounded bg-[#6e5a24] px-2 py-0.5 text-xs hover:bg-[#846c2c]"
              onClick={redactPreview}
            >
              擦除预览
            </button>
            <button
              className="rounded bg-[#5a2c2c] px-2 py-0.5 text-xs hover:bg-[#6e3a3a]"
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
            </button>
          </div>
          {preview && (
            <pre className="mb-2 overflow-auto rounded bg-[#0c1015] p-2 text-[11px]">
              {JSON.stringify(preview, null, 2)}
            </pre>
          )}
          {report && (
            <pre className="mb-2 overflow-auto rounded bg-[#0c1015] p-2 text-[11px]">
              {report}
            </pre>
          )}
          {error && <div className="text-xs text-[#c07070]">{error}</div>}
        </div>
      </div>
    </section>
  );
}