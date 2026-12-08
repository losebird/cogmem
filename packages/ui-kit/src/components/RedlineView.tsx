import { useEffect, useState, type ReactElement } from "react";
import { api } from "../api";
import { useI18n } from "../i18n";
import { Btn, Card, NotificationStrip, PageHeader, SectionHeader } from "../shell/ui";

/** P9 红线规则实时试跑器（零 LLM 干跑）+ 制度文档替代链。
   干跑走 /v1/redline/dryrun（只读、不落 Impasse、不触 Critic），
   与 /v1/cognition/precheck 的规则求值同一真相路径。 */
export default function RedlineView(): ReactElement {
  const { t } = useI18n();
  const [objectId, setObjectId] = useState("obj_order");
  const [actionId, setActionId] = useState("act_approve");
  const [paramsText, setParamsText] = useState('{ "amount": 80000 }');
  const [result, setResult] = useState<any>(null);
  const [error, setError] = useState("");

  const [docs, setDocs] = useState<any[] | null>(null);

  useEffect(() => {
    let live = true;
    api
      .get("/v1/policies/docs")
      .then((r) => live && setDocs(r.docs ?? []))
      .catch(() => live && setDocs([]));
    return () => {
      live = false;
    };
  }, []);

  const run = async () => {
    setError("");
    let params: any;
    try {
      params = JSON.parse(paramsText || "{}");
      if (typeof params !== "object" || params === null || Array.isArray(params)) {
        setError(t("redline.params.bad"));
        return;
      }
    } catch {
      setError(t("redline.params.bad"));
      return;
    }
    try {
      setResult(
        await api.post("/v1/redline/dryrun", {
          object_id: objectId || null,
          action_id: actionId || null,
          params,
        }),
      );
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  const inputCls =
    "w-full rounded-md border border-[var(--border)] bg-[var(--hover)] px-2 py-1.5 text-sm text-[var(--fg)]";

  const decisionTone =
    result?.decision === "deny"
      ? "danger"
      : result?.decision === "require_confirm"
        ? "warn"
        : "neutral";

  return (
    <section className="mx-auto flex max-w-3xl flex-col gap-5 p-6">
      <PageHeader title={t("redline.title")} subtitle={t("redline.desc")} />
      <NotificationStrip icon="shield">{t("redline.zero_llm")}</NotificationStrip>

      <Card className="flex flex-col gap-3">
        <div className="grid grid-cols-2 gap-3">
          <label className="flex flex-col gap-1 text-xs text-[var(--muted)]">
            {t("redline.object")}
            <input className={inputCls} value={objectId} onChange={(e) => setObjectId(e.target.value)} />
          </label>
          <label className="flex flex-col gap-1 text-xs text-[var(--muted)]">
            {t("redline.action")}
            <input className={inputCls} value={actionId} onChange={(e) => setActionId(e.target.value)} />
          </label>
        </div>
        <label className="flex flex-col gap-1 text-xs text-[var(--muted)]">
          {t("redline.params")}
          <textarea
            className={inputCls + " min-h-24 font-mono"}
            value={paramsText}
            onChange={(e) => setParamsText(e.target.value)}
          />
        </label>
        <div>
          <Btn variant="primary" onClick={run}>
            {t("redline.run")}
          </Btn>
        </div>
        {error && <p className="text-sm text-[var(--danger-fg)]">{error}</p>}
      </Card>

      {result && (
        <Card className="flex flex-col gap-3">
          <div className="flex items-center gap-3">
            <span className="text-sm font-medium">{t("redline.decision")}</span>
            <span
              className={
                "rounded-md px-2 py-0.5 text-sm font-semibold " +
                (decisionTone === "danger"
                  ? "bg-[var(--danger-bg)] text-[var(--danger-fg)]"
                  : decisionTone === "warn"
                    ? "bg-[var(--warn-bg)] text-[var(--warn-fg)]"
                    : "bg-[var(--success-bg)] text-[var(--success-fg)]")
              }
            >
              {t(`redline.decision.${result.decision}` as any)}
            </span>
            <span className="text-xs text-[var(--muted)]">
              {t("redline.evaluated", { n: result.evaluated })}
            </span>
          </div>
          <SectionHeader title={t("redline.rules")} />
          {result.rules.length === 0 ? (
            <p className="text-sm text-[var(--muted)]">{t("redline.rules.empty")}</p>
          ) : (
            <ul className="flex flex-col gap-2">
              {result.rules.map((r: any) => (
                <li
                  key={r.id}
                  className={
                    "rounded-md border px-3 py-2 text-sm " +
                    (r.hit
                      ? "border-[var(--danger-border)] bg-[var(--danger-bg)]"
                      : "border-[var(--border)] bg-[var(--hover)]")
                  }
                >
                  <div className="flex flex-wrap items-center gap-2">
                    <span
                      className={
                        "rounded px-1.5 py-0.5 text-xs font-semibold " +
                        (r.hit ? "bg-[var(--danger-fg)] text-white" : "bg-[var(--border)] text-[var(--muted)]")
                      }
                    >
                      {r.hit ? t("redline.hit") : t("redline.miss")}
                    </span>
                    <span className="text-xs text-[var(--muted)]">{t(`redline.effect.${r.effect}` as any)}</span>
                    <span className="text-xs text-[var(--muted)]">{r.scope_tier}</span>
                    <span className="font-medium">{r.title}</span>
                  </div>
                  <div className="mt-1 text-xs text-[var(--muted)]">{r.rule_text}</div>
                  <div className="mt-0.5 break-all text-xs text-[var(--muted)]">{r.doc_uri}</div>
                </li>
              ))}
            </ul>
          )}
        </Card>
      )}

      <div>
        <SectionHeader title={t("docs.title")} hint={t("docs.desc")} />
        {(docs ?? []).length === 0 ? (
          <Card>
            <p className="text-sm text-[var(--muted)]">{t("docs.empty")}</p>
          </Card>
        ) : (
          <div className="flex flex-col gap-3">
            {docs!.map((d: any) => (
              <Card key={d.doc_uri} className="flex flex-col gap-2">
                <div className="flex flex-wrap items-center gap-3 text-sm">
                  <span className="font-medium">{t("docs.doc")}:</span>
                  <span className="break-all">{d.doc_uri}</span>
                  <span className="ml-auto flex items-center gap-2 text-xs">
                    <span className="rounded bg-[var(--success-bg)] px-1.5 py-0.5 text-[var(--success-fg)]">
                      {t("docs.active")} {d.active}
                    </span>
                    <span className="rounded bg-[var(--hover)] px-1.5 py-0.5 text-[var(--muted)]">
                      {t("docs.superseded")} {d.superseded}
                    </span>
                    <span className="rounded bg-[var(--danger-bg)] px-1.5 py-0.5 text-[var(--danger-fg)]">
                      {t("docs.redlines")} {d.redlines}
                    </span>
                  </span>
                </div>
                <div className="flex flex-col gap-1">
                  {(d.policies ?? []).map((p: any, idx: number) => (
                    <div key={p.id} className="flex flex-wrap items-center gap-2 text-xs">
                      <span className="text-[var(--muted)]">
                        {t("docs.v", { n: idx + 1 })}
                      </span>
                      <span
                        className={
                          "rounded px-1.5 py-0.5 " +
                          (p.state === "active"
                            ? "bg-[var(--success-bg)] text-[var(--success-fg)]"
                            : "bg-[var(--hover)] text-[var(--muted)] line-through")
                        }
                      >
                        {p.state}
                      </span>
                      <span className="text-[var(--muted)]">{p.scope_tier}/{p.effect}</span>
                      <span>{p.title}</span>
                      {p.supersedes_id && (
                        <span className="text-[var(--muted)]">→ {p.supersedes_id}</span>
                      )}
                    </div>
                  ))}
                </div>
              </Card>
            ))}
          </div>
        )}
      </div>
    </section>
  );
}