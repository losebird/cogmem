import { useState } from "react";
import { api, getWs, uuid, ApiError } from "../api";
import { useI18n } from "../i18n";
import { Card, PageHeader, SectionHeader } from "../shell/ui";

/**
 * 模块 2 `ImpasseCard`（SPEC §5.1）：从 /v1/cognition/pending 断点恢复，
 * options 点选 + 「以后同类照此处理」（remember_rule → 规则提案），
 * idempotency_key 幂等；异键重复裁决 409 → 自动刷新。
 * P1b：重绘到设计令牌，行为不变。
 */
export default function ImpasseCard() {
  const { t } = useI18n();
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
    <section className="space-y-4">
      <PageHeader title={t("nav.impasse")} subtitle={t("impasse.subtitle")} />
      <div className="flex flex-wrap gap-2">
        <input
          className="w-32 rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-sm text-[var(--fg)]"
          placeholder="caller_id"
          value={caller}
          onChange={(e) => setCaller(e.target.value)}
        />
        <input
          className="w-32 rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-sm text-[var(--fg)]"
          placeholder="session_id"
          value={session}
          onChange={(e) => setSession(e.target.value)}
        />
        <button
          className="rounded-md bg-[var(--accent)] px-3 py-1 text-sm text-white hover:opacity-90"
          onClick={load}
        >
          加载待裁决
        </button>
        {error && <span className="text-sm text-[var(--danger-fg)]">{error}</span>}
        {notice && <span className="text-sm text-[var(--success-fg)]">{notice}</span>}
      </div>

      {/* FX 七视图引导追加块：首跑（未加载过）时说明中断从哪来、caller/session 过滤规则 */}
      {items === null && (
        <Card>
          <SectionHeader title={t("impasse.guide.title")} />
          <p className="max-w-3xl text-xs leading-relaxed text-[var(--muted)]">
            {t("impasse.guide.body")}
          </p>
        </Card>
      )}

      {(items ?? []).length === 0 && items !== null && (
        <div className="text-xs text-[var(--muted)]">（无待裁决中断）</div>
      )}

      {(items ?? []).map((it: any) => {
        const payload =
          typeof it.payload === "string" ? JSON.parse(it.payload) : it.payload;
        const options: any[] = payload?.options ?? [];
        const pick = picks[it.id]?.pick ?? "";
        return (
          <div
            key={it.id}
            className="rounded-xl border border-[var(--warn-border)] bg-[var(--warn-bg)] p-4"
          >
            <div className="mb-2 flex flex-wrap items-center gap-2 text-xs">
              <span className="rounded bg-[var(--warn-border)] px-2 py-0.5 text-[var(--warn-fg)]">
                {it.kind} / {it.mode}
              </span>
              <span className="text-[var(--muted)]">{it.id}</span>
              {payload?.confidence !== undefined && (
                <span className="text-[var(--muted)]">
                  confidence {Number(payload.confidence).toFixed(2)} ·
                  probes {payload.probe_hops_used}
                </span>
              )}
            </div>
            {payload?.request && (
              <pre className="mb-2 overflow-auto rounded bg-[var(--code-bg)] p-2 text-[11px] text-[var(--fg)]/90">
                {JSON.stringify(payload.request, null, 2)}
              </pre>
            )}
            {(payload?.citations ?? []).length > 0 && (
              <div className="mb-2 text-[11px] text-[var(--accent-fg)]">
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
                      ? "bg-[var(--accent)] text-white"
                      : "bg-[var(--hover)] text-[var(--fg)]/80 hover:text-[var(--fg)]"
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
                <label className="flex items-center gap-1 text-xs text-[var(--muted)]">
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
                className="rounded-md bg-[var(--accent)] px-3 py-1 text-xs text-white hover:opacity-90"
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