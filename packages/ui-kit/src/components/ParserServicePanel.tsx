import { useCallback, useEffect, useState, type ReactElement } from "react";
import { api } from "../api";
import { useI18n } from "../i18n";
import { Btn, SectionHeader } from "../shell/ui";

/** 文档解析服务配置面板（parser-service.json）。
    PDF 等重格式经外部服务（Docling）转 Markdown 后入档；未配置时
    PDF 走清晰拒绝（Zero-LLM 铁律 8）。api_key 只进 POST 体，绝不回显。 */
export function ParserServicePanel(): ReactElement {
  const { t } = useI18n();
  const [st, setSt] = useState<any>(null);
  const [baseUrl, setBaseUrl] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [exts, setExts] = useState("pdf");
  const [timeoutSecs, setTimeoutSecs] = useState("300");
  const [note, setNote] = useState<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  // 解析链活体（daemon 实探 wrapper + docling）：配置在不在是一回事，链活不活是另一回事
  const [health, setHealth] = useState<any>(null);

  const load = useCallback(() => {
    api
      .get("/v1/settings/parser-service")
      .then((v: any) => {
        setSt(v);
        if (v?.configured) {
          setBaseUrl(v.base_url ?? "");
          setExts((v.extensions ?? []).join(",") || "pdf");
          setTimeoutSecs(String(v.timeout_secs ?? 300));
        }
      })
      .catch(() => setSt({ configured: false }));
  }, []);

  const loadHealth = useCallback(() => {
    api
      .get("/v1/settings/parser-service/health")
      .then((v: any) => setHealth(v))
      .catch(() => setHealth(null));
  }, []);

  useEffect(load, [load]);
  useEffect(loadHealth, [loadHealth]);

  const save = async () => {
    setBusy(true);
    setNote(null);
    try {
      await api.put("/v1/settings/parser-service", {
        base_url: baseUrl.trim(),
        ...(apiKey.trim() ? { api_key: apiKey.trim() } : {}),
        extensions: exts
          .split(",")
          .map((s) => s.trim().toLowerCase())
          .filter(Boolean),
        timeout_secs: Number(timeoutSecs) || 300,
      });
      setNote({ ok: true, text: t("settings.parser.saved") });
      setApiKey("");
      load();
    } catch (e) {
      setNote({ ok: false, text: String((e as Error).message ?? e) });
    } finally {
      setBusy(false);
    }
  };

  const remove = async () => {
    setBusy(true);
    setNote(null);
    try {
      await api.del("/v1/settings/parser-service");
      setNote({ ok: true, text: t("settings.parser.removed") });
      setBaseUrl("");
      setApiKey("");
      setExts("pdf");
      setTimeoutSecs("300");
      load();
    } catch (e) {
      setNote({ ok: false, text: String((e as Error).message ?? e) });
    } finally {
      setBusy(false);
    }
  };

  const inputCls =
    "rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-sm text-[var(--fg)]";

  return (
    <div className="flex flex-col gap-2">
      <SectionHeader title={t("settings.parser.title")} />
      <p className="text-xs text-[var(--muted)]">{t("settings.parser.hint")}</p>
      {st && (
        <p className="text-xs">
          {st.configured ? (
            <>
              <span className="text-[var(--success-fg)]">
                {t("settings.parser.configured")}
              </span>
              {" · "}
              {st.base_url} · {(st.extensions ?? []).join(", ")}
              {st.api_key_set ? ` · ${t("settings.parser.key_set")}` : ""}
            </>
          ) : (
            t("settings.parser.not_configured")
          )}
        </p>
      )}
      {health?.configured && (
        <p className="text-xs">
          {t("settings.parser.chain")}:{" "}
          {health.wrapper_up ? (
            health.docling_up ? (
              <span className="text-[var(--success-fg)]">
                {t("settings.parser.chain.healthy")}
              </span>
            ) : (
              <span className="text-[var(--warn-fg)]">
                {t("settings.parser.chain.docling_down")}
              </span>
            )
          ) : (
            <span className="text-[var(--danger-fg)]">
              {t("settings.parser.chain.wrapper_down")}
            </span>
          )}
        </p>
      )}
      <div className="flex flex-wrap items-center gap-2">
        <input
          className={`${inputCls} w-64`}
          placeholder={t("settings.parser.base_url")}
          value={baseUrl}
          onChange={(e) => setBaseUrl(e.target.value)}
        />
        <input
          className={`${inputCls} w-44`}
          type="password"
          placeholder={
            st?.api_key_set ? t("settings.parser.key_set") : t("settings.parser.api_key")
          }
          value={apiKey}
          onChange={(e) => setApiKey(e.target.value)}
        />
        <input
          className={`${inputCls} w-32`}
          placeholder={t("settings.parser.extensions")}
          value={exts}
          onChange={(e) => setExts(e.target.value)}
        />
        <input
          className={`${inputCls} w-20`}
          placeholder={t("settings.parser.timeout")}
          value={timeoutSecs}
          onChange={(e) => setTimeoutSecs(e.target.value)}
        />
        <Btn
          variant="primary"
          onClick={save}
          disabled={busy || !baseUrl.trim()}
        >
          {t("settings.parser.save")}
        </Btn>
        {st?.configured && (
          <Btn onClick={remove} disabled={busy}>
            {t("settings.parser.remove")}
          </Btn>
        )}
      </div>
      {note && (
        <p
          className={
            "text-xs " +
            (note.ok ? "text-[var(--success-fg)]" : "text-[var(--danger-fg)]")
          }
        >
          {note.text}
        </p>
      )}
    </div>
  );
}