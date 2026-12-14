import { useCallback, useEffect, useState, type ReactElement } from "react";
import { api, getWs, uuid } from "../api";
import { useI18n } from "../i18n";
import {
  Btn,
  Card,
  NotificationStrip,
  PageHeader,
  SectionHeader,
} from "../shell/ui";

/**
 * 蒸馏队列与分诊（P4）：队列状态 + 三选一裁决 + 后台进度。
 *
 * 数据面全部来自 /v1/distill/*；轮询（2.5s）呈现后台 worker 进度。
 * Zero-LLM：蒸馏为确定性抽取，无模型 Key 照常消费——队列如实显示
 * 排队/完成/失败，让路时显示「已让路」而非失败。
 */

interface QueueItem {
  id: string;
  thread_id: string;
  thread_title: string;
  msg_seq: number;
  state: string;
  attempts: number;
  last_error: string;
  candidate_count: number;
  revision: number;
  created_at: string;
  updated_at: string;
}

interface QueueStatus {
  items: QueueItem[];
  counts: { queued: number; done: number; failed: number };
  candidates_pending: number;
}

interface Candidate {
  id: string;
  queue_id: string;
  thread_id: string;
  thread_title: string;
  msg_seq: number;
  role: string;
  source_text: string;
  gist: string;
  unit_type: string;
  confidence: number;
  state: string;
  memory_id: string;
  revision: number;
  created_at: string;
}

type Decision = "accept" | "merge" | "reject";

const POLL_MS = 2500;

const stateCls: Record<string, string> = {
  queued: "bg-[var(--accent-soft)] text-[var(--accent-fg)]",
  done: "bg-[var(--success-bg)] text-[var(--success-fg)]",
  failed: "bg-[var(--danger-bg)] text-[var(--danger-fg)]",
  accepted: "bg-[var(--success-bg)] text-[var(--success-fg)]",
  merged: "bg-[var(--success-bg)] text-[var(--success-fg)]",
  rejected: "bg-[var(--warn-bg)] text-[var(--warn-fg)]",
  pending: "bg-[var(--accent-soft)] text-[var(--accent-fg)]",
};

function StateBadge({ state }: { state: string }): ReactElement {
  const { t } = useI18n();
  const label =
    state === "queued"
      ? t("distill.state.queued")
      : state === "done"
        ? t("distill.state.done")
        : state === "cancelled"
          ? t("distill.state.cancelled")
        : state === "failed"
          ? t("distill.state.failed")
          : state;
  return (
    <span
      className={
        "rounded px-1.5 py-0.5 text-[10px] " + (stateCls[state] ?? stateCls.queued)
      }
    >
      {label}
    </span>
  );
}

export default function DistillQueue(): ReactElement {
  const { t } = useI18n();
  const [queue, setQueue] = useState<QueueStatus | null>(null);
  const [candidates, setCandidates] = useState<Candidate[] | null>(null);
  const [notice, setNotice] = useState<{
    tone: "neutral" | "warn" | "danger";
    text: string;
  } | null>(null);
  const [processing, setProcessing] = useState(false);
  const [deciding, setDeciding] = useState<string | null>(null);

  const load = useCallback(() => {
    const ws = encodeURIComponent(getWs());
    api
      .get(`/v1/distill/queue?workspace_id=${ws}`)
      .then(setQueue)
      .catch((e) =>
        setNotice({
          tone: "danger",
          text: `${t("distill.load.fail")}: ${e.message ?? e}`,
        }),
      );
    api
      .get(`/v1/distill/candidates?workspace_id=${ws}&state=pending`)
      .then((v) => setCandidates(Array.isArray(v?.items) ? v.items : []))
      .catch(() => {});
  }, [t]);

  // 后台进度：轮询呈现 worker 消费与候选变化（只读，不与让路门争抢）
  useEffect(() => {
    load();
    const id = window.setInterval(load, POLL_MS);
    return () => window.clearInterval(id);
  }, [load]);

  const act = (op: "retry" | "cancel", id: string) => {
    api
      .post(`/v1/distill/${op}`, { workspace_id: getWs(), id })
      .then(load)
      .catch((e: any) => setNotice({ tone: "danger", text: String(e.message ?? e) }));
  };

  const processNow = () => {
    setProcessing(true);
    api
      .post("/v1/distill/process", { workspace_id: getWs() })
      .then((v) => {
        const yielded = v?.yielded as string | null | undefined;
        if (yielded) {
          setNotice({
            tone: "warn",
            text:
              yielded === "foreground_active"
                ? t("distill.process.yielded.foreground")
                : t("distill.process.yielded.quiet"),
          });
        } else if ((v?.processed ?? 0) === 0) {
          // 队列空也要给诚实反馈（三轮真机反馈：点了像没反应）
          setNotice({
            tone: "neutral",
            text: t("distill.process.empty"),
          });
        } else {
          setNotice({
            tone: "neutral",
            text: t("distill.process.done", { n: v?.processed ?? 0 }),
          });
        }
        load();
      })
      .catch((e) =>
        setNotice({
          tone: "danger",
          text: `${t("distill.load.fail")}: ${e.message ?? e}`,
        }),
      )
      .finally(() => setProcessing(false));
  };

  const decide = (c: Candidate, decision: Decision) => {
    setDeciding(c.id);
    api
      .post(`/v1/distill/candidates/${encodeURIComponent(c.id)}/decide`, {
        workspace_id: getWs(),
        decision,
        idempotency_key: uuid(),
        expected_revision: c.revision,
      })
      .then(() => {
        setNotice({ tone: "neutral", text: t("distill.decide.ok") });
        load();
      })
      .catch((e) => {
        if (e?.status === 409) {
          // 陈旧 revision / 已裁决：刷新列表如实呈现
          setNotice({ tone: "warn", text: t("distill.decide.conflict") });
          load();
        } else {
          setNotice({
            tone: "danger",
            text: `${t("distill.decide.fail")}: ${e.message ?? e}`,
          });
        }
      })
      .finally(() => setDeciding(null));
  };

  const counts = queue?.counts;
  const items = queue?.items ?? [];

  return (
    <div className="mx-auto max-w-3xl p-6">
      <PageHeader title={t("nav.distill")} subtitle={t("distill.subtitle")} />

      <div className="mb-4 flex flex-wrap items-center gap-2">
        {counts && (
          <>
            <span className="rounded bg-[var(--accent-soft)] px-2 py-0.5 text-xs text-[var(--accent-fg)]">
              {t("distill.count.queued", { n: counts.queued })}
            </span>
            <span className="rounded bg-[var(--success-bg)] px-2 py-0.5 text-xs text-[var(--success-fg)]">
              {t("distill.count.done", { n: counts.done })}
            </span>
            <span className="rounded bg-[var(--danger-bg)] px-2 py-0.5 text-xs text-[var(--danger-fg)]">
              {t("distill.count.failed", { n: counts.failed })}
            </span>
            <span className="rounded bg-[var(--hover)] px-2 py-0.5 text-xs text-[var(--muted)]">
              {t("distill.count.pending", { n: queue?.candidates_pending ?? 0 })}
            </span>
          </>
        )}
        <span className="text-xs text-[var(--muted)]">{t("distill.zero_llm")}</span>
        <div className="ml-auto">
          <Btn variant="primary" onClick={processNow} disabled={processing}>
            {processing ? t("distill.processing") : t("distill.process")}
          </Btn>
        </div>
      </div>

      {notice && (
        <div className="mb-4">
          <NotificationStrip tone={notice.tone}>{notice.text}</NotificationStrip>
        </div>
      )}

      <SectionHeader title={t("distill.queue.title")} />
      <Card className="p-2">
        {queue === null ? (
          <p className="p-3 text-sm text-[var(--muted)]">…</p>
        ) : items.length === 0 ? (
          <p className="px-3 py-8 text-center text-sm text-[var(--muted)]">
            {t("distill.queue.empty")}
          </p>
        ) : (
          <div className="divide-y divide-[var(--border)]">
            {items.map((it) => (
              <div key={it.id} className="px-2 py-2.5">
                <div className="flex items-center gap-2">
                  <span className="min-w-0 flex-1 truncate text-sm font-medium">
                    {it.thread_title || it.thread_id}
                  </span>
                  <span className="shrink-0 text-xs text-[var(--muted)]">
                    {it.msg_seq > 0
                      ? t("distill.scope.message", { n: it.msg_seq })
                      : t("distill.scope.thread")}
                  </span>
                  <StateBadge state={it.state} />
                  {it.state === "failed" && (
                    <Btn variant="secondary" onClick={() => act("retry", it.id)}>
                      {t("distill.retry")}
                    </Btn>
                  )}
                  {it.state === "queued" && (
                    <Btn variant="secondary" onClick={() => act("cancel", it.id)}>
                      {t("distill.cancel")}
                    </Btn>
                  )}
                </div>
                <div className="mt-1 flex flex-wrap items-center gap-2 text-xs text-[var(--muted)]">
                  <span>{t("distill.col.candidates")}: {it.candidate_count}</span>
                  {/* attempts 是队列任务的消费次数（处理前先落账、跨重试
                      保留）；单次成功 = 1 次消费、零重试——只在真有重试时
                      显示「重试 N 次」（N = attempts − 1），消除「尝试 1 次」噪音 */}
                  {it.attempts > 1 && (
                    <span>{t("distill.retries", { n: it.attempts - 1 })}</span>
                  )}
                  {it.state === "failed" && it.last_error && (
                    <span className="text-[var(--danger-fg)]">{it.last_error}</span>
                  )}
                </div>
              </div>
            ))}
          </div>
        )}
      </Card>

      <div className="mt-6">
        <SectionHeader
          title={t("distill.candidates.title")}
          hint={t("distill.candidates.hint")}
        />
        <Card className="p-2">
          {candidates === null ? (
            <p className="p-3 text-sm text-[var(--muted)]">…</p>
          ) : candidates.length === 0 ? (
            <p className="px-3 py-8 text-center text-sm text-[var(--muted)]">
              {t("distill.candidates.empty")}
            </p>
          ) : (
            <div className="divide-y divide-[var(--border)]">
              {candidates.map((c) => (
                <div key={c.id} className="px-2 py-3">
                  <div className="flex flex-wrap items-center gap-2 text-xs text-[var(--muted)]">
                    <span className="font-medium text-[var(--fg)]">
                      {c.thread_title || c.thread_id}
                    </span>
                    <span>
                      {t("distill.scope.message", { n: c.msg_seq })} · {c.role}
                    </span>
                    <span className="rounded bg-[var(--hover)] px-1.5 py-0.5">
                      {c.unit_type === "preference"
                        ? t("distill.type.preference")
                        : t("distill.type.learning")}
                    </span>
                    <span>
                      {t("distill.confidence", { v: Math.round(c.confidence * 100) })}
                    </span>
                  </div>
                  <p className="mt-1.5 whitespace-pre-wrap text-sm leading-relaxed">
                    {c.gist}
                  </p>
                  {c.source_text && c.source_text !== c.gist && (
                    <p className="mt-1 whitespace-pre-wrap border-l-2 border-[var(--border)] pl-2 text-xs text-[var(--muted)]">
                      {t("distill.source")}: {c.source_text}
                    </p>
                  )}
                  <div className="mt-2 flex flex-wrap gap-2">
                    <Btn
                      variant="success"
                      disabled={deciding === c.id}
                      onClick={() => decide(c, "accept")}
                      title={t("distill.decide.accept.hint")}
                    >
                      {t("distill.decide.accept")}
                    </Btn>
                    <Btn
                      variant="secondary"
                      disabled={deciding === c.id}
                      onClick={() => decide(c, "merge")}
                      title={t("distill.decide.merge.hint")}
                    >
                      {t("distill.decide.merge")}
                    </Btn>
                    <Btn
                      variant="danger"
                      disabled={deciding === c.id}
                      onClick={() => decide(c, "reject")}
                      title={t("distill.decide.reject.hint")}
                    >
                      {t("distill.decide.reject")}
                    </Btn>
                  </div>
                </div>
              ))}
            </div>
          )}
        </Card>
      </div>
    </div>
  );
}