import { useEffect, useState } from "react";
import { api, getWs, uuid, ApiError } from "../api";
import { useI18n } from "../i18n";
import { Btn, Card, PageHeader, SectionHeader } from "../shell/ui";

/**
 * 模块 2 `ImpasseCard`（SPEC §5.1；FX2 按原型「僵局求证」重做）：
 * 从 /v1/cognition/pending 断点恢复（打开即加载），options 点选 +
 * 「以后同类照此处理」（remember_rule → 规则提案），idempotency_key 幂等；
 * 异键重复裁决 409 → 自动刷新。不知道中断来自哪个调用时，勾「显示全部
 * 调用方/会话」走 /v1/cognition/pending-all（卡片带来源标识）。
 */
export default function ImpasseCard() {
  const { t } = useI18n();
  const [caller, setCaller] = useState("console");
  const [session, setSession] = useState("s-console");
  const [showAll, setShowAll] = useState(false);
  const [items, setItems] = useState<any[] | null>(null);
  const [picks, setPicks] = useState<Record<string, { pick: string; remember: boolean }>>({});
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  const load = async (all: boolean = showAll) => {
    setError("");
    try {
      // FX2：全量视图（跨 caller/session，带来源标识）或默认隔离视图
      const r = all
        ? await api.get(
            `/v1/cognition/pending-all?workspace_id=${encodeURIComponent(getWs())}`,
          )
        : await api.get(
            `/v1/cognition/pending?workspace_id=${encodeURIComponent(getWs())}` +
              `&caller_id=${encodeURIComponent(caller)}&session_id=${encodeURIComponent(session)}`,
          );
      setItems(r.pending ?? []);
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  // FX2：打开即加载（首跑不必先猜 caller/session）
  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const resolve = async (id: string) => {
    const p = picks[id] ?? { pick: "", remember: false };
    if (!p.pick) {
      setError(t("impasse.pick.first"));
      return;
    }
    try {
      await api.post(`/v1/cognition/interventions/${id}/resolve`, {
        resolution: { pick: p.pick },
        idempotency_key: uuid(),
        remember_rule: p.remember,
      });
      setNotice(`${t("impasse.resolved")} ${id}${p.remember ? "（rule proposal）" : ""}`);
      await load();
    } catch (e: any) {
      if (e instanceof ApiError && e.status === 409) {
        setNotice(t("impasse.resolved409"));
        await load();
      } else {
        setError(`${t("impasse.resolve.fail")}: ${e.message ?? e}`);
      }
    }
  };

  return (
    <section className="space-y-4">
      <PageHeader title={t("nav.impasse")} subtitle={t("impasse.subtitle")} />
      <div className="flex flex-wrap items-center gap-2">
        <label className="flex items-center gap-1 text-xs text-[var(--muted)]">
          <input
            type="checkbox"
            checked={showAll}
            onChange={(e) => {
              setShowAll(e.target.checked);
              // 切换视图后立即按新口径拉取
              void load(e.target.checked);
            }}
          />
          {t("impasse.showall")}
        </label>
        {!showAll && (
          <>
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
          </>
        )}
        <Btn variant="primary" onClick={load}>
          {t("impasse.load")}
        </Btn>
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
        <div className="text-xs text-[var(--muted)]">{t("impasse.empty")}</div>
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
              {/* FX2：来源标识（全量视图下可见；隔离视图无此字段则不显示） */}
              {it.caller_id && (
                <span className="text-[var(--muted)]">
                  {t("impasse.origin")}: {it.caller_id} / {it.session_id}
                </span>
              )}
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
                  {t("impasse.remember")}
                </label>
              )}
              {/* FX2：未点选时禁用提交并如实提示（不再点了才报错） */}
              <Btn
                variant="primary"
                onClick={() => resolve(it.id)}
                disabled={!pick}
                title={pick ? undefined : t("impasse.pick.first")}
              >
                {t("impasse.submit")}
              </Btn>
              {!pick && (
                <span className="text-xs text-[var(--muted)]">
                  {t("impasse.pick.first")}
                </span>
              )}
            </div>
          </div>
        );
      })}
    </section>
  );
}