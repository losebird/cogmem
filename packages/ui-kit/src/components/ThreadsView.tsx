import { useEffect, useState, type ReactElement } from "react";
import { api, getWs } from "../api";
import { useI18n } from "../i18n";
import { Btn, Card, NotificationStrip, PageHeader } from "../shell/ui";

/**
 * 会话视图（P3）：本机 AI 工具会话档案。
 * 行 = 标题 + 接入端/消息数/结果 chips + 相对时间；悬停浮现「提炼记忆」
 * （P4：入队蒸馏队列，进度见「蒸馏队列」页）；「扫描增量」打 watcher
 * scan 端点；点击行进转录详情（逐条「提炼此条」）。
 * 结果 chips 全部来自既有表联结，零 LLM。
 */

interface Outcomes {
  impasse: number;
  verified_skills: number;
  crystal_contributions: number;
  preference_extractions: number;
}

interface ThreadRow {
  id: string;
  title: string;
  source_host: string;
  source_session_id: string;
  source_path: string;
  project: string;
  message_count: number;
  first_message_at: string;
  last_message_at: string;
  imported_at: string;
  outcomes: Outcomes;
}

interface ThreadMessage {
  seq: number;
  role: string;
  content: string;
  created_at: string;
}

interface WatcherStatus {
  running: boolean;
  busy: boolean;
  interval_secs: number;
  last_scan: {
    scanned: number;
    imported: number;
    updated: number;
    unchanged: number;
    errors: string[];
    at: string;
  } | null;
}

/** 相对时间（Intl 内置，zh/en 本地化）。 */
function relTime(iso: string, lang: string): string {
  const ts = Date.parse(iso);
  if (!Number.isNaN(ts)) {
    const rtf = new Intl.RelativeTimeFormat(
      lang === "zh" ? "zh-CN" : "en",
      { numeric: "auto" },
    );
    const diff = (ts - Date.now()) / 1000;
    const abs = Math.abs(diff);
    if (abs < 60) return rtf.format(Math.round(diff), "second");
    if (abs < 3600) return rtf.format(Math.round(diff / 60), "minute");
    if (abs < 86400) return rtf.format(Math.round(diff / 3600), "hour");
    if (abs < 86400 * 30) return rtf.format(Math.round(diff / 86400), "day");
    return rtf.format(Math.round(diff / (86400 * 30)), "month");
  }
  return iso;
}

const inputCls =
  "rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-xs text-[var(--fg)]";

function OutcomeChips({ o }: { o: Outcomes }): ReactElement | null {
  const { t } = useI18n();
  const chips: { key: string; label: string }[] = [];
  if (o.impasse > 0)
    chips.push({ key: "imp", label: t("threads.chip.impasse", { n: o.impasse }) });
  if (o.verified_skills > 0)
    chips.push({
      key: "sk",
      label: t("threads.chip.skills", { n: o.verified_skills }),
    });
  if (o.crystal_contributions > 0)
    chips.push({
      key: "cr",
      label: t("threads.chip.crystals", { n: o.crystal_contributions }),
    });
  if (o.preference_extractions > 0)
    chips.push({
      key: "pf",
      label: t("threads.chip.prefs", { n: o.preference_extractions }),
    });
  if (chips.length === 0) return null;
  return (
    <>
      {chips.map((c) => (
        <span
          key={c.key}
          className="rounded bg-[var(--accent-soft)] px-1.5 py-0.5 text-[10px] text-[var(--accent-fg)]"
        >
          {c.label}
        </span>
      ))}
    </>
  );
}

export default function ThreadsView(): ReactElement {
  const { t, lang } = useI18n();
  const [rows, setRows] = useState<ThreadRow[] | null>(null);
  const [hosts, setHosts] = useState<string[]>([]);
  const [host, setHost] = useState("");
  const [qInput, setQInput] = useState("");
  const [q, setQ] = useState("");
  const [notice, setNotice] = useState<{
    tone: "neutral" | "warn" | "danger";
    text: string;
  } | null>(null);
  const [watcher, setWatcher] = useState<WatcherStatus | null>(null);
  const [scanning, setScanning] = useState(false);
  const [sel, setSel] = useState<Set<string>>(new Set());
  const [openRow, setOpenRow] = useState<ThreadRow | null>(null);
  const [transcript, setTranscript] = useState<ThreadMessage[] | null>(null);

  const load = () => {
    const params = new URLSearchParams({ workspace_id: getWs() });
    if (host) params.set("host", host);
    if (q) params.set("q", q);
    api
      .get(`/v1/threads?${params.toString()}`)
      .then((v) => {
        setRows(Array.isArray(v?.items) ? v.items : []);
        setHosts(Array.isArray(v?.hosts) ? v.hosts : []);
        setNotice(null);
      })
      .catch((e) =>
        setNotice({ tone: "danger", text: `${t("threads.load.fail")}: ${e.message ?? e}` }),
      );
    api
      .get("/v1/threads/watcher/status")
      .then(setWatcher)
      .catch(() => {});
  };

  useEffect(load, [host, q]);

  // 搜索输入防抖（300ms）
  useEffect(() => {
    const id = window.setTimeout(() => setQ(qInput.trim()), 300);
    return () => window.clearTimeout(id);
  }, [qInput]);

  const scan = () => {
    setScanning(true);
    api
      .post("/v1/threads/watcher/scan")
      .then((rep) => {
        const errs = (rep?.errors ?? []).length as number;
        setNotice({
          tone: errs > 0 ? "warn" : "neutral",
          text:
            t("threads.scan.done", {
              i: rep?.imported ?? 0,
              u: rep?.updated ?? 0,
              s: rep?.unchanged ?? 0,
            }) + (errs > 0 ? " " + t("threads.scan.errors", { n: errs }) : ""),
        });
        load();
      })
      .catch((e) =>
        setNotice({ tone: "danger", text: `${t("threads.load.fail")}: ${e.message ?? e}` }),
      )
      .finally(() => setScanning(false));
  };

  const openThread = (r: ThreadRow) => {
    setOpenRow(r);
    setTranscript(null);
    api
      .get(
        `/v1/threads/${encodeURIComponent(r.id)}/transcript?workspace_id=${encodeURIComponent(getWs())}`,
      )
      .then((v) => setTranscript(Array.isArray(v?.messages) ? v.messages : []))
      .catch(() => setTranscript([]));
  };

  // 入队蒸馏（P4）：msg_seq 0 = 整段会话；>0 = 单条消息
  const enqueue = (threadId: string, msgSeq = 0) => {
    api
      .post("/v1/distill/enqueue", {
        workspace_id: getWs(),
        thread_id: threadId,
        msg_seq: msgSeq,
      })
      .then(() => setNotice({ tone: "neutral", text: t("threads.distill.queued") }))
      .catch((e) =>
        setNotice({
          tone: "danger",
          text: `${t("threads.distill.fail")}: ${e.message ?? e}`,
        }),
      );
  };

  const roleLabel = (role: string) =>
    role === "user"
      ? t("threads.role.user")
      : role === "assistant"
        ? t("threads.role.assistant")
        : role;

  // ── 转录详情 ─────────────────────────────────────────────────────────
  if (openRow) {
    return (
      <div className="mx-auto max-w-3xl p-6">
        <Btn onClick={() => setOpenRow(null)}>‹ {t("threads.detail.back")}</Btn>
        <div className="mt-4">
          <h1 className="font-display text-xl font-semibold tracking-wide">
            {openRow.title || openRow.id}
          </h1>
          <p className="mt-1 text-xs text-[var(--muted)]">
            {t("threads.detail.meta", {
              host: openRow.source_host,
              n: openRow.message_count,
              t: relTime(openRow.last_message_at || openRow.imported_at, lang),
            })}
          </p>
          <div className="mt-2 flex flex-wrap gap-1.5">
            <OutcomeChips o={openRow.outcomes} />
          </div>
        </div>
        <Card className="mt-4">
          {transcript === null ? (
            <p className="text-sm text-[var(--muted)]">…</p>
          ) : transcript.length === 0 ? (
            <p className="text-sm text-[var(--muted)]">{t("threads.empty.title")}</p>
          ) : (
            <div className="space-y-4">
              {transcript.map((m) => (
                <div key={m.seq} className="group/msg">
                  <div className="flex items-baseline gap-2">
                    <div className="text-xs text-[var(--muted)]">
                      {roleLabel(m.role)}
                      {m.created_at ? ` · ${m.created_at}` : ""}
                    </div>
                    <button
                      onClick={() => enqueue(openRow.id, m.seq)}
                      className="ml-auto shrink-0 text-xs text-[var(--accent)] opacity-0 transition-opacity hover:underline group-hover/msg:opacity-100"
                    >
                      {t("threads.action.distill_message")}
                    </button>
                  </div>
                  <div className="mt-0.5 whitespace-pre-wrap text-sm leading-relaxed">
                    {m.content}
                  </div>
                </div>
              ))}
            </div>
          )}
        </Card>
      </div>
    );
  }

  // ── 列表 ─────────────────────────────────────────────────────────────
  return (
    <div className="mx-auto max-w-3xl p-6">
      <PageHeader title={t("nav.threads")} subtitle={t("threads.subtitle")} />

      <div className="mb-4 flex flex-wrap items-center gap-2">
        <input
          className={inputCls + " w-56"}
          placeholder={t("threads.search")}
          value={qInput}
          onChange={(e) => setQInput(e.target.value)}
        />
        <select
          className={inputCls}
          value={host}
          onChange={(e) => setHost(e.target.value)}
          aria-label={t("threads.host.all")}
        >
          <option value="">{t("threads.host.all")}</option>
          {hosts.map((h) => (
            <option key={h} value={h}>
              {h}
            </option>
          ))}
        </select>
        <span className="text-xs text-[var(--muted)]">
          {watcher
            ? watcher.running
              ? t("threads.watcher.running")
              : t("threads.watcher.stopped")
            : ""}
          {watcher?.last_scan
            ? ` · ${t("threads.watcher.last", {
                t: relTime(watcher.last_scan.at, lang),
              })}`
            : ""}
        </span>
        <div className="ml-auto flex items-center gap-2">
          {sel.size > 0 && (
            <Btn
              variant="secondary"
              onClick={() => {
                const ids = [...sel];
                setSel(new Set());
                for (const id of ids) enqueue(id);
              }}
            >
              {t("threads.bulk", { n: sel.size })}
            </Btn>
          )}
          <Btn variant="primary" onClick={scan} disabled={scanning}>
            {t("threads.scan")}
          </Btn>
        </div>
      </div>

      {notice && (
        <div className="mb-4">
          <NotificationStrip tone={notice.tone}>{notice.text}</NotificationStrip>
        </div>
      )}

      <Card className="p-2">
        {rows === null ? (
          <p className="p-3 text-sm text-[var(--muted)]">…</p>
        ) : rows.length === 0 ? (
          <div className="px-3 py-10 text-center">
            <p className="text-sm font-medium">{t("threads.empty.title")}</p>
            <p className="mt-1 text-xs text-[var(--muted)]">{t("threads.empty.desc")}</p>
          </div>
        ) : (
          <div className="divide-y divide-[var(--border)]">
            {rows.map((r) => (
              <div
                key={r.id}
                onClick={() => openThread(r)}
                className="group -mx-2 flex cursor-pointer items-center gap-3 rounded-lg px-2 py-3 hover:bg-[var(--hover)]"
              >
                <div className="min-w-0 flex-1">
                  <div className="truncate text-sm font-medium">
                    {r.title || r.id}
                  </div>
                  <div className="mt-1 flex flex-wrap items-center gap-1.5 text-xs text-[var(--muted)]">
                    <span>{r.source_host}</span>
                    <span>·</span>
                    <span>{t("threads.messages", { n: r.message_count })}</span>
                    <OutcomeChips o={r.outcomes} />
                  </div>
                </div>
                <input
                  type="checkbox"
                  aria-label={t("threads.select")}
                  checked={sel.has(r.id)}
                  onClick={(e) => e.stopPropagation()}
                  onChange={(e) => {
                    setSel((prev) => {
                      const n = new Set(prev);
                      if (e.target.checked) n.add(r.id);
                      else n.delete(r.id);
                      return n;
                    });
                  }}
                  className="shrink-0"
                />
                <button
                  onClick={(e) => {
                    e.stopPropagation();
                    enqueue(r.id);
                  }}
                  className="shrink-0 text-xs text-[var(--accent)] opacity-0 transition-opacity hover:underline group-hover:opacity-100"
                >
                  {t("threads.action.distill")}
                </button>
                <span className="shrink-0 text-xs text-[var(--muted)]">
                  {relTime(r.last_message_at || r.imported_at, lang)}
                </span>
              </div>
            ))}
          </div>
        )}
      </Card>
    </div>
  );
}