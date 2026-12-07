import { useState } from "react";
import { api, getWs, uuid, ApiError } from "../api";

/**
 * 模块 2 `ImpasseCard`（SPEC §5.1）：从 /v1/cognition/pending 断点恢复，
 * options 点选 + 「以后同类照此处理」（remember_rule → 规则提案），
 * idempotency_key 幂等；异键重复裁决 409 → 自动刷新。
 */
export default function ImpasseCard() {
  const [caller, setCaller] = useState("console");
  const [session, setSession] = useState("s-console");
  const [items, setItems] = useState<any[] | null>(null);
  const [picks, setPicks] = useState<Record<string, { pick: string; remember: boolean }>>({});
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  const load = async () => {
    setError("");
    try {
      const r = await api.get(
        `/v1/cognition/pending?workspace_id=${encodeURIComponent(getWs())}` +
          `&caller_id=${encodeURIComponent(caller)}&session_id=${encodeURIComponent(session)}`,
      );
      setItems(r.pending ?? []);
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  const resolve = async (id: string) => {
    const p = picks[id] ?? { pick: "", remember: false };
    if (!p.pick) {
      setError("请先点选一个处理选项");
      return;
    }
    try {
      await api.post(`/v1/cognition/interventions/${id}/resolve`, {
        resolution: { pick: p.pick },
        idempotency_key: uuid(),
        remember_rule: p.remember,
      });
      setNotice(`已裁决 ${id}${p.remember ? "（已生成规则提案）" : ""}`);
      await load();
    } catch (e: any) {
      if (e instanceof ApiError && e.status === 409) {
        setNotice("该中断已被他处裁决（409），列表已刷新");
        await load();
      } else {
        setError(`裁决失败: ${e.message ?? e}`);
      }
    }
  };

  return (
    <section className="space-y-3">
      <div className="flex flex-wrap gap-2">
        <input
          className="w-32 rounded-md border border-[#2c3641] bg-[#1a212b] px-2 py-1 text-sm"
          placeholder="caller_id"
          value={caller}
          onChange={(e) => setCaller(e.target.value)}
        />
        <input
          className="w-32 rounded-md border border-[#2c3641] bg-[#1a212b] px-2 py-1 text-sm"
          placeholder="session_id"
          value={session}
          onChange={(e) => setSession(e.target.value)}
        />
        <button
          className="rounded-md bg-[#24466e] px-3 py-1 text-sm hover:bg-[#2d5788]"
          onClick={load}
        >
          加载待裁决
        </button>
        {error && <span className="text-sm text-[#c07070]">{error}</span>}
        {notice && <span className="text-sm text-[#7fbf7f]">{notice}</span>}
      </div>

      {(items ?? []).length === 0 && items !== null && (
        <div className="text-xs text-[#7c8794]">（无待裁决中断）</div>
      )}

      {(items ?? []).map((it: any) => {
        const payload =
          typeof it.payload === "string" ? JSON.parse(it.payload) : it.payload;
        const options: any[] = payload?.options ?? [];
        const pick = picks[it.id]?.pick ?? "";
        return (
          <div
            key={it.id}
            className="rounded-lg border border-[#5a4a24] bg-[#1c1a12] p-3"
          >
            <div className="mb-2 flex flex-wrap items-center gap-2 text-xs">
              <span className="rounded bg-[#6e5a24] px-2 py-0.5 text-[#f0e2b6]">
                {it.kind} / {it.mode}
              </span>
              <span className="text-[#7c8794]">{it.id}</span>
              {payload?.confidence !== undefined && (
                <span className="text-[#7c8794]">
                  confidence {Number(payload.confidence).toFixed(2)} ·
                  probes {payload.probe_hops_used}
                </span>
              )}
            </div>
            {payload?.request && (
              <pre className="mb-2 overflow-auto rounded bg-[#0c1015] p-2 text-[11px]">
                {JSON.stringify(payload.request, null, 2)}
              </pre>
            )}
            {(payload?.citations ?? []).length > 0 && (
              <div className="mb-2 text-[11px] text-[#8fb4e3]">
                制度引文：
                {payload.citations.map((c: any, i: number) => (
                  <div key={i}>
                    · {c.title ?? c.rule_text} {c.doc_uri && `(${c.doc_uri})`}
                  </div>
                ))}
              </div>
            )}
            <div className="flex flex-wrap items-center gap-2">
              {options.map((o: any) => (
                <button
                  key={o.id}
                  className={`rounded-md px-3 py-1 text-xs ${
                    pick === o.id
                      ? "bg-[#2d5788] text-white"
                      : "bg-[#2c3641] hover:bg-[#3a4652]"
                  }`}
                  onClick={() =>
                    setPicks((s) => ({
                      ...s,
                      [it.id]: { pick: o.id, remember: s[it.id]?.remember ?? false },
                    }))
                  }
                >
                  {o.label ?? o.id}
                </button>
              ))}
              {payload?.remember_choice_slot && (
                <label className="flex items-center gap-1 text-xs text-[#8b96a5]">
                  <input
                    type="checkbox"
                    checked={picks[it.id]?.remember ?? false}
                    onChange={(e) =>
                      setPicks((s) => ({
                        ...s,
                        [it.id]: {
                          pick: s[it.id]?.pick ?? "",
                          remember: e.target.checked,
                        },
                      }))
                    }
                  />
                  以后同类照此处理
                </label>
              )}
              <button
                className="rounded-md bg-[#24466e] px-3 py-1 text-xs hover:bg-[#2d5788]"
                onClick={() => resolve(it.id)}
              >
                提交裁决
              </button>
            </div>
          </div>
        );
      })}
    </section>
  );
}