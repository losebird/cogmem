import { useEffect, useState } from "react";
import { api, getWs } from "../api";
import { useI18n } from "../i18n";
import { Card, PageHeader, SectionHeader } from "../shell/ui";

/**
 * 模块 3 `ActionAdvicesBanner`（SPEC §5.1）：确认抽屉顶部的建议横幅——
 * 制度引文 + 经验提示 + 置信度分量；禁裸 Enter 与输入法合成态误提交
 * （isComposing 期间禁止提交）。「仅修改 rule_fields 类字段才提示记住改法」
 * 由宿主接入时按 diff 触发，此处以提示条呈现。
 * P1b：重绘到设计令牌，行为不变。
 */
const MODE_STYLE: Record<string, string> = {
  advisory:
    "border-[var(--success-border)] bg-[var(--success-bg)] text-[var(--success-fg)]",
  blocked:
    "border-[var(--danger-border)] bg-[var(--danger-bg)] text-[var(--danger-fg)]",
  breakdown:
    "border-[var(--warn-border)] bg-[var(--warn-bg)] text-[var(--warn-fg)]",
};

const inputCls =
  "rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-sm text-[var(--fg)]";

export default function ActionAdvicesBanner({
  onOpenImpasse,
}: {
  /** FX2：breakdown 结果一键跳到「中断卡片」页裁决 */
  onOpenImpasse?: () => void;
}) {
  const { t } = useI18n();
  const [objectId, setObjectId] = useState("");
  const [actionId, setActionId] = useState("");
  const [params, setParams] = useState("{}");
  const [risk, setRisk] = useState("high");
  const [result, setResult] = useState<any>(null);
  const [error, setError] = useState("");
  const [composing, setComposing] = useState(false);
  const [live, setLive] = useState<any[] | null>(null);
  useEffect(() => {
    api
      .get(`/v1/cognition/pending-all?workspace_id=${encodeURIComponent(getWs())}`)
      .then((v: any) => setLive(Array.isArray(v?.pending) ? v.pending : []))
      .catch(() => setLive([]));
  }, []);

  const runPrecheck = async (ov?: {
    objectId?: string;
    actionId?: string;
    params?: string;
    risk?: string;
  }) => {
    if (composing) return; // 输入法合成态禁止提交
    setError("");
    const oid = ov?.objectId ?? objectId;
    const aid = ov?.actionId ?? actionId;
    const pstr = ov?.params ?? params;
    const rl = ov?.risk ?? risk;
    try {
      const parsed = JSON.parse(pstr || "{}");
      const r = await api.post("/v1/cognition/precheck", {
        workspace_id: getWs(),
        caller_id: "console",
        session_id: "s-console",
        object_id: oid || null,
        action_id: aid || null,
        params: parsed,
        risk_level: rl,
      });
      setResult(r);
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  const submit = () => runPrecheck();

  // ── FX2 样例追加块（并发合并：样例逻辑只加在本块内） ──
  // 零知识起步：一键预填并运行，看到真实裁决（确定性、零 LLM）。
  // 放行样例：risk=low 走纯规则快路径 → advisory（confidence 1.00）。
  // 僵局样例：无对象/探针 grounding=0 → confidence 0.70 < 0.85 → breakdown + 中断卡片。
  const sample = (ov: {
    objectId: string;
    actionId: string;
    params: string;
    risk: string;
  }) => {
    setObjectId(ov.objectId);
    setActionId(ov.actionId);
    setParams(ov.params);
    setRisk(ov.risk);
    void runPrecheck(ov);
  };

  const onEnter = (e: React.KeyboardEvent) => {
    // 禁裸 Enter：合成态（输入法选词）绝不触发提交
    if (e.key === "Enter" && (e.nativeEvent as any).isComposing) {
      e.preventDefault();
    }
  };

  const c = result?.components;
  return (
    <section className="space-y-4">
      <PageHeader title={t("nav.advice")} subtitle={t("advice.subtitle")} />

      {/* 活体待裁决（波六 12）：arbiter 真实 pending 中断，非样例 */}
      <div className="flex flex-col gap-1">
        <div className="text-xs font-semibold text-[var(--muted)]">
          {t("advice.live.title")}
        </div>
        {live === null ? (
          <p className="text-xs text-[var(--muted)]">…</p>
        ) : live.length === 0 ? (
          <p className="text-xs text-[var(--muted)]">{t("advice.live.none")}</p>
        ) : (
          live.map((it: any) => {
            const reason =
              it?.payload?.reason ??
              it?.payload?.question ??
              it?.payload?.summary ??
              JSON.stringify(it?.payload ?? {}).slice(0, 80);
            return (
              <div
                key={it.id}
                className="flex items-center gap-2 rounded border border-[var(--border)] px-2 py-1 text-xs"
              >
                <span className="shrink-0 rounded bg-[var(--warn-bg)] px-1.5 py-0.5 text-[10px] text-[var(--warn-fg)]">
                  {it.kind}
                </span>
                <span className="min-w-0 flex-1 truncate [overflow-wrap:anywhere]">
                  {reason}
                </span>
                <span className="shrink-0 text-[var(--muted)]">
                  {(it.created_at ?? "").slice(0, 16)}
                </span>
                <button
                  className="shrink-0 text-[var(--accent)] hover:underline"
                  onClick={() => onOpenImpasse?.()}
                >
                  {t("advice.live.go")}
                </button>
              </div>
            );
          })
        )}
      </div>

      {/* FX2 样例追加块：一键预填并运行（不知道填什么时的起点） */}
      <div className="flex flex-wrap items-center gap-2">
        <span className="text-xs text-[var(--muted)]">
          {t("advice.sample.hint")}
        </span>
        <button
          className="rounded-full border border-[var(--success-border)] bg-[var(--success-bg)] px-3 py-1 text-xs text-[var(--success-fg)] hover:opacity-90"
          onClick={() =>
            sample({
              objectId: "",
              actionId: "",
              params: '{"amount": 1200}',
              risk: "low",
            })
          }
        >
          {t("advice.sample.allow")}
        </button>
        <button
          className="rounded-full border border-[var(--warn-border)] bg-[var(--warn-bg)] px-3 py-1 text-xs text-[var(--warn-fg)] hover:opacity-90"
          onClick={() =>
            sample({ objectId: "", actionId: "", params: "{}", risk: "high" })
          }
        >
          {t("advice.sample.impasse")}
        </button>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <input
          className={`w-40 ${inputCls}`}
          placeholder="object_id"
          value={objectId}
          onChange={(e) => setObjectId(e.target.value)}
          onKeyDown={onEnter}
          onCompositionStart={() => setComposing(true)}
          onCompositionEnd={() => setComposing(false)}
        />
        <input
          className={`w-40 ${inputCls}`}
          placeholder="action_id"
          value={actionId}
          onChange={(e) => setActionId(e.target.value)}
          onKeyDown={onEnter}
          onCompositionStart={() => setComposing(true)}
          onCompositionEnd={() => setComposing(false)}
        />
        <textarea
          className="h-8 w-56 rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 font-mono text-xs text-[var(--fg)]"
          placeholder='params JSON，如 {"amount": 1200}'
          value={params}
          onChange={(e) => setParams(e.target.value)}
          onKeyDown={onEnter}
          onCompositionStart={() => setComposing(true)}
          onCompositionEnd={() => setComposing(false)}
        />
        <select
          className={inputCls}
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
          className="rounded-md bg-[var(--accent)] px-3 py-1 text-sm text-white hover:opacity-90 disabled:opacity-50"
          onClick={submit}
          disabled={composing}
          title={composing ? "输入法合成态禁止提交" : undefined}
        >
          预检
        </button>
        {error && <span className="text-sm text-[var(--danger-fg)]">{error}</span>}
      </div>

      {/* FX 七视图引导追加块：首跑（未预检过）时说明此面用途、数据来源与中断去向 */}
      {!result && (
        <Card>
          <SectionHeader title={t("advice.guide.title")} />
          <p className="max-w-3xl text-xs leading-relaxed text-[var(--muted)]">
            {t("advice.guide.body")}
          </p>
        </Card>
      )}

      {result && (
        <div
          className={`rounded-xl border p-4 ${MODE_STYLE[result.mode] ?? "border-[var(--border)] bg-[var(--panel)]"}`}
        >
          <div className="mb-2 flex flex-wrap items-center gap-3 text-sm">
            <span className="rounded bg-[var(--hover)] px-2 py-0.5 font-semibold uppercase">
              {result.mode}
            </span>
            <span>confidence {Number(result.confidence).toFixed(2)}</span>
            <span className="text-xs opacity-75">
              probes {result.probe_hops_used}/2
            </span>
            {result.impasse_id && (
              <span className="text-xs">
                Impasse: {result.impasse_id}{" "}
                {/* FX2：僵局一键跳转裁决页 */}
                <button
                  className="underline hover:opacity-80"
                  onClick={onOpenImpasse}
                >
                  {t("advice.goto.impasse")}
                </button>
              </span>
            )}
          </div>
          {/* FX2：告诉用户去哪找这张中断卡片 */}
          {result.impasse_id && (
            <div className="mb-2 text-xs opacity-75">
              {t("advice.impasse.hint")}
            </div>
          )}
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