import { useEffect, useRef, useState, type ReactElement } from "react";
import { api, getWs } from "../api";
import { useI18n, type MsgKey } from "../i18n";
import { Icon } from "../shell/icons";
import { Card, NotificationStrip, PageHeader } from "../shell/ui";

/** P7 对话助手（AI Now 对齐）：消息列表 + 记忆引用 chip + 建议 chips +
   零 LLM 降级横幅。回答来自 /v1/chat（ContextPack 检索 → 合成模型）；
   无模型配置时如实展示检索命中与 today.md 摘要，不假装模型回答。 */

interface Citation {
  id: string;
  kind: string;
  snippet: string;
  match_reason: string;
  trust_tier: string;
  via_bridge?: string | null;
}

interface Msg {
  role: "user" | "assistant";
  /** 模型回答（仅 LLM 成功时在位） */
  content?: string;
  degraded?: boolean;
  citations?: Citation[];
  todayMd?: string;
  llmError?: string;
  model?: string;
}

/** 建议 chips（发现你的知识）：点击即问。 */
const SUGGESTIONS: MsgKey[] = [
  "chat.sugg.themes",
  "chat.sugg.today",
  "chat.sugg.recent",
  "chat.sugg.about",
];

export default function ChatView({
  seedQuestion,
  onSeedConsumed,
  onOpenMemory,
}: {
  seedQuestion?: string | null;
  onSeedConsumed?: () => void;
  onOpenMemory: (id: string) => void;
}): ReactElement {
  const { t } = useI18n();
  const [msgs, setMsgs] = useState<Msg[]>([]);
  const [input, setInput] = useState("");
  const [busy, setBusy] = useState(false);
  const [llmConfigured, setLlmConfigured] = useState<boolean | null>(null);
  const endRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let live = true;
    api
      .get("/v1/health")
      .then((h) => live && setLlmConfigured(h?.llm?.configured === true))
      .catch(() => live && setLlmConfigured(null));
    return () => {
      live = false;
    };
  }, []);

  const ask = async (question: string) => {
    const q = question.trim();
    if (!q || busy) return;
    setBusy(true);
    setInput("");
    setMsgs((m) => [...m, { role: "user", content: q }]);
    try {
      const history = msgs
        .slice(-6)
        .map((m) => ({ role: m.role, content: m.content ?? "" }))
        .filter((m) => m.content);
      const resp = await api.post("/v1/chat", {
        workspace_id: getWs(),
        message: q,
        history,
      });
      setMsgs((m) => [
        ...m,
        {
          role: "assistant",
          content: resp.answer,
          degraded: resp.degraded === true,
          citations: Array.isArray(resp.citations) ? resp.citations : [],
          todayMd: resp.today_md,
          llmError: resp.llm_error,
          model: resp.model,
        },
      ]);
    } catch (e) {
      setMsgs((m) => [
        ...m,
        { role: "assistant", content: t("chat.fail"), degraded: true },
      ]);
      void e;
    } finally {
      setBusy(false);
    }
  };

  // 首页提问条带入的问题：自动问一次
  useEffect(() => {
    if (seedQuestion) {
      ask(seedQuestion);
      onSeedConsumed?.();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [seedQuestion]);

  useEffect(() => {
    endRef.current?.scrollIntoView({ behavior: "smooth", block: "end" });
  }, [msgs, busy]);

  const submit = () => ask(input);

  return (
    <div className="mx-auto flex h-full w-full max-w-3xl flex-col px-6 py-6">
      <PageHeader title={t("nav.chat")} subtitle={t("chat.subtitle")} />

      {llmConfigured === false && (
        <NotificationStrip icon="bell" tone="warn">
          {t("chat.degraded.banner")}
        </NotificationStrip>
      )}

      <div className="mt-4 flex-1 space-y-4 overflow-y-auto pb-4">
        {msgs.length === 0 && (
          <div className="flex flex-col items-center gap-4 pt-10">
            <h2 className="font-display text-2xl font-semibold tracking-wide">
              {t("chat.heading")}
            </h2>
            <p className="text-sm text-[var(--muted)]">{t("chat.subheading")}</p>
            <div className="mt-2 grid w-full grid-cols-1 gap-2 sm:grid-cols-2">
              {SUGGESTIONS.map((k) => (
                <button
                  key={k}
                  onClick={() => ask(t(k))}
                  className="rounded-lg border border-[var(--border)] bg-[var(--panel)] px-3 py-2 text-left text-sm text-[var(--fg)]/85 hover:border-[var(--accent)] hover:text-[var(--fg)]"
                >
                  {t(k)}
                </button>
              ))}
            </div>
          </div>
        )}

        {msgs.map((m, i) =>
          m.role === "user" ? (
            <div key={i} className="flex justify-end">
              <div className="max-w-[80%] rounded-2xl rounded-br-sm bg-[var(--accent)] px-4 py-2 text-sm text-white whitespace-pre-wrap">
                {m.content}
              </div>
            </div>
          ) : (
            <div key={i} className="flex justify-start">
              <Card className="max-w-[90%] w-full space-y-2">
                {m.degraded && (
                  <span className="inline-flex items-center gap-1 rounded-full border border-[var(--warn-border)] bg-[var(--warn-bg)] px-2 py-0.5 text-xs text-[var(--warn-fg)]">
                    <Icon name="bell" size={12} />
                    {t("chat.degraded.badge")}
                  </span>
                )}
                {m.content ? (
                  <p className="text-sm whitespace-pre-wrap">{m.content}</p>
                ) : (
                  m.degraded && (
                    <p className="text-sm text-[var(--muted)]">
                      {t("chat.degraded.lead")}
                    </p>
                  )
                )}
                {m.llmError && (
                  <p className="text-xs text-[var(--warn-fg)]">
                    {t("chat.llm.error")}: {m.llmError}
                  </p>
                )}
                {Array.isArray(m.citations) && m.citations.length > 0 && (
                  <div className="flex flex-wrap gap-1.5 pt-1">
                    {m.citations.map((c) => (
                      <button
                        key={c.id}
                        title={`${c.id} · ${c.match_reason} · ${c.trust_tier}`}
                        onClick={() => onOpenMemory(c.id)}
                        className="inline-flex max-w-full items-center gap-1 rounded-full border border-[var(--border)] bg-[var(--hover)] px-2.5 py-1 text-xs text-[var(--fg)]/85 hover:border-[var(--accent)] hover:text-[var(--fg)]"
                      >
                        <Icon name="memory" size={12} />
                        <span className="truncate">{c.snippet.slice(0, 28)}</span>
                      </button>
                    ))}
                  </div>
                )}
                {!m.content && m.degraded && (!m.citations || m.citations.length === 0) && (
                  <pre className="max-h-64 overflow-y-auto rounded-lg bg-[var(--hover)] p-3 text-xs whitespace-pre-wrap">
                    {m.todayMd}
                  </pre>
                )}
                {m.model && (
                  <p className="text-[10px] text-[var(--muted)]">{m.model}</p>
                )}
              </Card>
            </div>
          ),
        )}

        {busy && (
          <div className="flex justify-start">
            <div className="rounded-2xl border border-[var(--border)] bg-[var(--panel)] px-4 py-2 text-sm text-[var(--muted)]">
              {t("chat.thinking")}
            </div>
          </div>
        )}
        <div ref={endRef} />
      </div>

      <form
        className="mt-2 flex items-center gap-2 rounded-full border border-[var(--border)] bg-[var(--panel)] px-4 py-2.5 shadow-sm"
        onSubmit={(e) => {
          e.preventDefault();
          submit();
        }}
      >
        <span className="text-[var(--muted)]">
          <Icon name="chat" size={16} />
        </span>
        <input
          value={input}
          onChange={(e) => setInput(e.target.value)}
          placeholder={t("chat.placeholder")}
          className="flex-1 bg-transparent text-sm outline-none placeholder:text-[var(--muted)]"
        />
        <button
          type="submit"
          disabled={busy || !input.trim()}
          title={t("chat.send")}
          className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-[var(--accent)] text-white disabled:opacity-50"
        >
          <Icon name="send" size={15} />
        </button>
      </form>
    </div>
  );
}