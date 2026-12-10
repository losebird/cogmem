import { useEffect, useState, type ReactElement } from "react";
import { api } from "../api";
import { useI18n } from "../i18n";
import { Btn } from "../shell/ui";

/** P9 服务商配置面板（onboarding 向导与设置页共用）。
   api_key 只进 POST 体，绝不回显；保存后运行中路由器重启生效（如实标注）。 */
export function ProviderPanel(): ReactElement {
  const { t } = useI18n();
  const [status, setStatus] = useState<any>(null);
  const [provider, setProvider] = useState("deepseek");
  const [apiKey, setApiKey] = useState("");
  const [label, setLabel] = useState("");
  const [baseUrl, setBaseUrl] = useState("");
  const [reflex, setReflex] = useState("");
  const [synthesis, setSynthesis] = useState("");
  const [embedding, setEmbedding] = useState("");
  const [embeddingBase, setEmbeddingBase] = useState("");
  const [bearer, setBearer] = useState(false);
  const [rerank, setRerank] = useState(false);
  const [note, setNote] = useState<{ ok: boolean; text: string } | null>(null);
  const [models, setModels] = useState<string[] | null>(null);
  const [busy, setBusy] = useState(false);
  const isCustom = provider === "custom";
  // custom（OpenAI 兼容）无默认根地址与模型可回落：base_url 与两个模型名必填
  const missingRequired =
    !apiKey.trim() ||
    (isCustom && (!baseUrl.trim() || !reflex.trim() || !synthesis.trim()));

  useEffect(() => {
    let live = true;
    api
      .get("/v1/settings/llm")
      .then((s) => live && setStatus(s))
      .catch(() => live && setStatus({ configured: false }));
    return () => {
      live = false;
    };
  }, []);

  const body = () => ({
    provider,
    api_key: apiKey,
    ...(label.trim() ? { label: label.trim() } : {}),
    ...(baseUrl ? { base_url: baseUrl } : {}),
    ...(reflex ? { reflex_model: reflex } : {}),
    ...(synthesis ? { synthesis_model: synthesis } : {}),
    ...(embedding.trim() ? { embedding_model: embedding.trim() } : {}),
    ...(embeddingBase.trim() ? { embedding_base_url: embeddingBase.trim() } : {}),
    bearer_auth: bearer,
    rerank,
  });

  const save = async () => {
    setBusy(true);
    setNote(null);
    try {
      const r = await api.post("/v1/settings/llm", body());
      setNote({ ok: true, text: t("settings.provider.saved") });
      setStatus({
        configured: true,
        provider: r.provider,
        label: label.trim() || null,
        reflex_model: reflex || "deepseek-flash",
        synthesis_model: synthesis || "deepseek-v4-pro",
        embedding_model: embedding.trim() || null,
        embedding_base_url: embeddingBase.trim() || null,
        bearer_auth: bearer,
        rerank,
      });
    } catch (e: any) {
      setNote({ ok: false, text: String(e.message ?? e) });
    } finally {
      setBusy(false);
    }
  };

  const validate = async () => {
    setBusy(true);
    setNote(null);
    try {
      const r = await api.post("/v1/settings/llm/validate", body());
      setNote(
        r.ok
          ? { ok: true, text: t("settings.provider.validate.ok", { ms: r.latency_ms }) }
          : { ok: false, text: `${t("settings.provider.validate.fail")}: ${r.error ?? ""}` },
      );
    } catch (e: any) {
      setNote({ ok: false, text: String(e.message ?? e) });
    } finally {
      setBusy(false);
    }
  };

  const fetchModels = async () => {
    setBusy(true);
    setNote(null);
    try {
      const r = await api.post("/v1/settings/llm/models", body());
      const list: string[] = r.models ?? [];
      setModels(list);
      setNote({ ok: true, text: t("settings.provider.models.ok", { n: list.length }) });
    } catch (e: any) {
      setNote({ ok: false, text: t("settings.provider.models.fail") });
    } finally {
      setBusy(false);
    }
  };

  const inputCls =
    "w-full rounded-md border border-[var(--border)] bg-[var(--hover)] px-2 py-1.5 text-sm text-[var(--fg)]";

  const [cycles, setCycles] = useState(240);
  const [yieldFg, setYieldFg] = useState(true);
  useEffect(() => {
    api
      .get("/v1/settings/policy")
      .then((v: any) => {
        setCycles(Number(v?.distill_cycles_per_day ?? 240));
        setYieldFg(Boolean(v?.yield_foreground ?? true));
      })
      .catch(() => {});
  }, []);
  const savePolicy = (c: number, y: boolean) => {
    api
      .put("/v1/settings/policy", {
        distill_cycles_per_day: c,
        yield_foreground: y,
      })
      .catch(() => {});
  };

  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm text-[var(--muted)]">{t("settings.provider.desc")}</p>
      <p className="text-xs text-[var(--muted)]">
        {status?.configured
          ? t("settings.provider.configured", {
              provider: status.label || status.provider,
            })
          : t("settings.provider.notconfigured")}
      </p>
      <label className="flex flex-col gap-1 text-xs text-[var(--muted)]">
        {t("settings.provider.name")}
        <select className={inputCls} value={provider} onChange={(e) => setProvider(e.target.value)}>
          <option value="deepseek">DeepSeek</option>
          <option value="anthropic">Anthropic</option>
          <option value="custom">{t("settings.provider.custom")}</option>
        </select>
      </label>
      {isCustom && (
        <label className="flex flex-col gap-1 text-xs text-[var(--muted)]">
          {t("settings.provider.label")}
          <input className={inputCls} value={label} onChange={(e) => setLabel(e.target.value)} />
        </label>
      )}
      <label className="flex flex-col gap-1 text-xs text-[var(--muted)]">
        {t("settings.provider.key")}
        <input
          className={inputCls}
          type="password"
          placeholder={t("settings.provider.key.placeholder")}
          value={apiKey}
          onChange={(e) => setApiKey(e.target.value)}
          autoComplete="off"
        />
      </label>
      <label className="flex flex-col gap-1 text-xs text-[var(--muted)]">
        {t("settings.provider.base")}
        <input className={inputCls} value={baseUrl} onChange={(e) => setBaseUrl(e.target.value)} />
      </label>
      {isCustom && (
        <p className="text-xs text-[var(--muted)]">{t("settings.provider.custom.base.hint")}</p>
      )}
      <div className="grid grid-cols-2 gap-3">
        <label className="flex flex-col gap-1 text-xs text-[var(--muted)]">
          {t("settings.provider.reflex")}
          <input className={inputCls} value={reflex} onChange={(e) => setReflex(e.target.value)} />
        </label>
        <label className="flex flex-col gap-1 text-xs text-[var(--muted)]">
          {t("settings.provider.synthesis")}
          <input className={inputCls} value={synthesis} onChange={(e) => setSynthesis(e.target.value)} />
        </label>
      </div>
      <label className="flex flex-col gap-1 text-xs text-[var(--muted)]">
        {t("settings.provider.embedding")}
        <input
          className={inputCls}
          value={embedding}
          placeholder={t("settings.provider.embedding.placeholder")}
          onChange={(e) => setEmbedding(e.target.value)}
        />
      </label>
      <label className="flex flex-col gap-1 text-xs text-[var(--muted)]">
        {t("settings.provider.embedding.base")}
        <input
          className={inputCls}
          value={embeddingBase}
          placeholder={t("settings.provider.embedding.base.placeholder")}
          onChange={(e) => setEmbeddingBase(e.target.value)}
        />
      </label>
      <label className="flex items-center gap-2 text-sm">
        <input type="checkbox" checked={bearer} onChange={(e) => setBearer(e.target.checked)} />
        {t("settings.provider.bearer")}
      </label>
      <label className="flex items-center gap-2 text-sm">
        <input type="checkbox" checked={rerank} onChange={(e) => setRerank(e.target.checked)} />
        {t("settings.provider.rerank")}
      </label>
      <div className="flex flex-wrap items-center gap-2">
        <Btn variant="primary" onClick={save} disabled={busy || missingRequired}>
          {t("settings.provider.save")}
        </Btn>
        <Btn onClick={validate} disabled={busy || (!apiKey.trim() && !status?.configured)}>
          {t("settings.provider.validate")}
        </Btn>
        <Btn onClick={fetchModels} disabled={busy || (!apiKey.trim() && !status?.configured)}>
          {t("settings.provider.models")}
        </Btn>
      </div>
      {models && models.length > 0 && (
        <div className="flex flex-wrap gap-1.5">
          {models.map((m) => (
            <button
              key={m}
              className="rounded-full border border-[var(--border)] px-2 py-0.5 text-xs text-[var(--muted)] hover:border-[var(--accent)] hover:text-[var(--fg)]"
              onClick={() => setReflex(m)}
              title={m}
            >
              {m}
            </button>
          ))}
        </div>
      )}
      {note && (
        <p className={"text-sm " + (note.ok ? "text-[var(--success-fg)]" : "text-[var(--danger-fg)]")}>
          {note.text}
        </p>
      )}
      <div className="flex flex-col gap-2 border-t border-[var(--border)] pt-3">
        <div className="text-sm font-semibold">{t("settings.policy.title")}</div>
        <p className="text-xs text-[var(--muted)]">{t("settings.policy.hint")}</p>
        <label className="flex items-center gap-2 text-xs">
          <span className="w-28 shrink-0">{t("settings.policy.cycles")}</span>
          <input
            type="range"
            min={1}
            max={2000}
            step={10}
            value={cycles}
            onChange={(e) => setCycles(Number(e.target.value))}
            onMouseUp={() => savePolicy(cycles, yieldFg)}
            onTouchEnd={() => savePolicy(cycles, yieldFg)}
            className="flex-1"
          />
          <span className="w-12 text-right font-mono">{cycles}</span>
        </label>
        <label className="flex items-center gap-2 text-xs">
          <input
            type="checkbox"
            checked={yieldFg}
            onChange={(e) => {
              setYieldFg(e.target.checked);
              savePolicy(cycles, e.target.checked);
            }}
          />
          {t("settings.policy.yield")}
        </label>
      </div>
    </div>
  );
}