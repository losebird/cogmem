import { useState } from "react";
import { api, getWs } from "../api";

/**
 * 模块 3 `ActionAdvicesBanner`（SPEC §5.1）：确认抽屉顶部的建议横幅——
 * 制度引文 + 经验提示 + 置信度分量；禁裸 Enter 与输入法合成态误提交
 * （isComposing 期间禁止提交）。「仅修改 rule_fields 类字段才提示记住改法」
 * 由宿主接入时按 diff 触发，此处以提示条呈现。
 */
const MODE_STYLE: Record<string, string> = {
  advisory: "border-[#2a4a2a] bg-[#141c14] text-[#b8dcb8]",
  blocked: "border-[#5a2c2c] bg-[#1c1212] text-[#e8b4b4]",
  breakdown: "border-[#5a4a24] bg-[#1c1a12] text-[#f0e2b6]",
};

export default function ActionAdvicesBanner() {
  const [objectId, setObjectId] = useState("");
  const [actionId, setActionId] = useState("");
  const [params, setParams] = useState("{}");
  const [risk, setRisk] = useState("high");
  const [result, setResult] = useState<any>(null);
  const [error, setError] = useState("");
  const [composing, setComposing] = useState(false);

  const submit = async () => {
    if (composing) return; // 输入法合成态禁止提交
    setError("");
    try {
      const parsed = JSON.parse(params || "{}");
      const r = await api.post("/v1/cognition/precheck", {
        workspace_id: getWs(),
        caller_id: "console",
        session_id: "s-console",
        object_id: objectId || null,
        action_id: actionId || null,
        params: parsed,
        risk_level: risk,
      });
      setResult(r);
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  const onEnter = (e: React.KeyboardEvent) => {
    // 禁裸 Enter：合成态（输入法选词）绝不触发提交
    if (e.key === "Enter" && (e.nativeEvent as any).isComposing) {
      e.preventDefault();
    }
  };

  const c = result?.components;
  return (
    <section className="space-y-3">
      <div className="flex flex-wrap items-center gap-2">
        <input
          className="w-40 rounded-md border border-[#2c3641] bg-[#1a212b] px-2 py-1 text-sm"
          placeholder="object_id"
          value={objectId}
          onChange={(e) => setObjectId(e.target.value)}
          onKeyDown={onEnter}
          onCompositionStart={() => setComposing(true)}
          onCompositionEnd={() => setComposing(false)}
        />
        <input
          className="w-40 rounded-md border border-[#2c3641] bg-[#1a212b] px-2 py-1 text-sm"
          placeholder="action_id"
          value={actionId}
          onChange={(e) => setActionId(e.target.value)}
          onKeyDown={onEnter}
          onCompositionStart={() => setComposing(true)}
          onCompositionEnd={() => setComposing(false)}
        />
        <textarea
          className="h-8 w-56 rounded-md border border-[#2c3641] bg-[#1a212b] px-2 py-1 font-mono text-xs"
          placeholder='params JSON，如 {"amount": 1200}'
          value={params}
          onChange={(e) => setParams(e.target.value)}
          onKeyDown={onEnter}
          onCompositionStart={() => setComposing(true)}
          onCompositionEnd={() => setComposing(false)}
        />
        <select
          className="rounded-md border border-[#2c3641] bg-[#1a212b] px-2 py-1 text-sm"
          value={risk}
          onChange={(e) => setRisk(e.target.value)}
        >
          {["low", "medium", "high", "critical"].map((r) => (
            <option key={r} value={r}>
              {r}
            </option>
          ))}
        </select>
        <button
          className="rounded-md bg-[#24466e] px-3 py-1 text-sm hover:bg-[#2d5788] disabled:opacity-50"
          onClick={submit}
          disabled={composing}
          title={composing ? "输入法合成态禁止提交" : undefined}
        >
          预检
        </button>
        {error && <span className="text-sm text-[#c07070]">{error}</span>}
      </div>

      {result && (
        <div
          className={`rounded-lg border p-3 ${MODE_STYLE[result.mode] ?? "border-[#232a33] bg-[#161c24]"}`}
        >
          <div className="mb-2 flex flex-wrap items-center gap-3 text-sm">
            <span className="rounded bg-black/30 px-2 py-0.5 font-semibold uppercase">
              {result.mode}
            </span>
            <span>confidence {Number(result.confidence).toFixed(2)}</span>
            <span className="text-xs opacity-75">
              probes {result.probe_hops_used}/2
            </span>
            {result.impasse_id && (
              <span className="text-xs">
                Impasse: {result.impasse_id}（去「中断卡片」裁决）
              </span>
            )}
          </div>
          {c && (
            <div className="mb-2 text-xs opacity-80">
              分量：det {Number(c.det).toFixed(2)} · grounding{" "}
              {Number(c.grounding).toFixed(2)} · policy{" "}
              {Number(c.policy).toFixed(2)} · conflict{" "}
              {Number(c.conflict).toFixed(2)}
            </div>
          )}
          {(result.citations ?? []).length > 0 && (
            <div className="mb-2 text-xs">
              <div className="mb-1 font-semibold">制度引文：</div>
              {result.citations.map((ci: any, i: number) => (
                <div key={i} className="opacity-90">
                  · [{ci.effect}] {ci.title} — {ci.rule_text}{" "}
                  <span className="opacity-60">({ci.doc_uri})</span>
                </div>
              ))}
            </div>
          )}
          {(result.advisories ?? []).length > 0 && (
            <div className="text-xs">
              <div className="mb-1 font-semibold">经验提示：</div>
              {result.advisories.map((a: string, i: number) => (
                <div key={i} className="opacity-90">
                  · {a}
                </div>
              ))}
            </div>
          )}
          <div className="mt-2 text-[10px] opacity-60">
            注：仅当修改 rule_fields 类字段时，宿主才应提示「记住改法」
            （ActionAdvicesBanner 接入规范）。
          </div>
        </div>
      )}
    </section>
  );
}