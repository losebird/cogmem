import { useState } from "react";
import { api, getWs } from "../api";

/**
 * 模块 1 `ContextChips`（SPEC §5.1）：
 * 归因标签（match_reason / trust_tier / via_bridge）、[TRUSTED_POLICY]
 * 锁定不可剔除、每条记忆「本轮跳过」（本地）与「不再召回 /mute」（API）。
 */
export default function ContextChips() {
  const [query, setQuery] = useState("");
  const [pack, setPack] = useState<any>(null);
  const [skipped, setSkipped] = useState<Set<string>>(new Set());
  const [error, setError] = useState("");

  const assemble = async () => {
    setError("");
    try {
      const p = await api.post("/v1/cognition/context-pack", {
        workspace_id: getWs(),
        query: query || null,
      });
      setPack(p);
      setSkipped(new Set());
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  const mute = async (id: string) => {
    try {
      await api.post(`/v1/memories/${encodeURIComponent(id)}/mute`, {
        workspace_id: getWs(),
        mute: true,
      });
      setPack((p: any) =>
        p ? { ...p, memories: p.memories.filter((m: any) => m.id !== id) } : p,
      );
    } catch (e: any) {
      setError(`静音失败: ${e.message ?? e}`);
    }
  };

  const memories: any[] = (pack?.memories ?? []).filter(
    (m: any) => !skipped.has(m.id),
  );

  return (
    <section className="space-y-3">
      <div className="flex gap-2">
        <input
          className="w-64 rounded-md border border-[#2c3641] bg-[#1a212b] px-2 py-1 text-sm"
          placeholder="查询词（FTS5 词元）"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        <button
          className="rounded-md bg-[#24466e] px-3 py-1 text-sm hover:bg-[#2d5788]"
          onClick={assemble}
        >
          组装上下文
        </button>
        {error && <span className="text-sm text-[#c07070]">{error}</span>}
      </div>

      {pack && (
        <>
          <div className="rounded-lg border border-[#232a33] bg-[#161c24] p-3">
            <h2 className="mb-2 text-sm text-[#8fb4e3]">
              制度注入（100% 全量，company 级锁定不可剔除）
            </h2>
            <div className="flex flex-wrap gap-2">
              {(pack.policies ?? []).map((p: any) => (
                <span
                  key={p.policy_id}
                  className={`rounded-full px-3 py-1 text-xs ${
                    p.locked
                      ? "border border-[#7a2f2f] bg-[#3a1d1d] text-[#e8b4b4]"
                      : "bg-[#24466e] text-[#dce7f5]"
                  }`}
                  title={`${p.rule_text}\n${p.doc_uri}`}
                >
                  {p.locked && "[TRUSTED_POLICY] "}
                  {p.scope_tier}/{p.effect} · {p.title}
                </span>
              ))}
              {(pack.policies ?? []).length === 0 && (
                <span className="text-xs text-[#7c8794]">（无 active 制度）</span>
              )}
            </div>
          </div>

          <div className="rounded-lg border border-[#232a33] bg-[#161c24] p-3">
            <h2 className="mb-2 text-sm text-[#8fb4e3]">
              记忆胶囊（{memories.length} 条命中）
            </h2>
            <div className="space-y-2">
              {memories.map((m: any) => (
                <div
                  key={m.id}
                  className="flex flex-wrap items-center gap-2 rounded-md border border-[#232a33] bg-[#10141a] px-3 py-2"
                >
                  <span className="text-xs text-[#d7dee8]">{m.snippet}</span>
                  <span className="rounded bg-[#24466e] px-2 py-0.5 text-[10px]">
                    {m.match_reason}
                  </span>
                  <span
                    className={`rounded px-2 py-0.5 text-[10px] ${
                      m.trust_tier === "untrusted_corpus"
                        ? "bg-[#6e5a24] text-[#f0e2b6]"
                        : "bg-[#2a3a2a] text-[#b8dcb8]"
                    }`}
                    title="外部摄取语料强制不可信（防指令注入）"
                  >
                    {m.trust_tier}
                  </span>
                  {m.via_bridge && (
                    <span className="rounded bg-[#4a2a5a] px-2 py-0.5 text-[10px]">
                      桥接自 {m.via_bridge}
                    </span>
                  )}
                  <span className="ml-auto flex gap-1">
                    <button
                      className="rounded bg-[#2c3641] px-2 py-0.5 text-[10px] hover:bg-[#3a4652]"
                      onClick={() =>
                        setSkipped((s) => new Set(s).add(m.id))
                      }
                      title="仅本轮不注入（宿主侧行为）"
                    >
                      本轮跳过
                    </button>
                    {m.kind === "semantic" && (
                      <button
                        className="rounded bg-[#5a2c2c] px-2 py-0.5 text-[10px] hover:bg-[#6e3a3a]"
                        onClick={() => mute(m.id)}
                        title="不再召回（可逆静音）"
                      >
                        不再召回
                      </button>
                    )}
                  </span>
                </div>
              ))}
              {memories.length === 0 && (
                <span className="text-xs text-[#7c8794]">（无记忆命中）</span>
              )}
            </div>
          </div>

          <div className="text-xs text-[#7c8794]">
            围栏：read_budget {pack.fence?.read_budget_bytes}B · max_memories{" "}
            {pack.fence?.max_memories} · trusted_policy_locked{" "}
            {String(pack.fence?.trusted_policy_locked)} · 实体锚点{" "}
            {(pack.entities ?? []).length} 个
          </div>
        </>
      )}
    </section>
  );
}