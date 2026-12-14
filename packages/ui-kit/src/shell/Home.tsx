import { useCallback, useEffect, useRef, useState, type ReactElement } from "react";
import { api, getWs } from "../api";
import { useI18n } from "../i18n";
import { eventTypeLabel, fmtTs, readableEventTitle, unitTypeLabel } from "../i18n/tokens";
import type { ViewId } from "./nav";
import { Icon } from "./icons";
import { Btn, Card, NotificationStrip, Spinner, StatTile, TabRow } from "./ui";
import { useIngestTask } from "../useIngestTask";

interface Stats {
  memories: number;
  keywords: number;
  crystals: number;
  wiki_topics: number;
}
interface ActivityDay {
  date: string;
  count: number;
}

/** 与服务端 /v1/activity 的 13 周窗口一致。 */
const CAL_DAYS = 91;

/** 机器形态内容判定（ISSUE 4，仅呈现层，不改存储数据）：JSON 对象/数组、
   stdout 转储，或含字面转义序列（\n \t \r \uXXXX）/前缀后内嵌 JSON 的文本。
   与 wiki 生成器的净化口径一致。 */
function isMachineShaped(s: string): boolean {
  const t = s.trim();
  if (!t) return false;
  if (/^[[{]/.test(t)) return true;
  if (/\\[nrt]|\\u[0-9a-fA-F]{4}/.test(t)) return true;
  if (/\{\s*"/.test(t)) return true;
  return false;
}

/** 折叠态一行预览：空白折叠 + 截断。 */
function previewOf(s: string, max = 72): string {
  const flat = s.replace(/\s+/g, " ").trim();
  return flat.length > max ? `${flat.slice(0, max)}…` : flat;
}

/** 任务通知是宿主系统管道（Claude Code 后台任务通知经 UserPromptSubmit
   注入为 prompt），不是人的活动——「我的活动」治理视图不呈现；数据层
   原样保留（API/trace 明细面仍可查）。 */
function isTaskNotification(title: unknown): boolean {
  return String(title ?? "").includes("<task-notification>");
}

/** 三 tab 分页尺寸。 */
const TAB_PAGE = 20;

/** 阅读列条目卡（feed 与三 tab 共用）：徽章+时间固定一行；正文绝不溢出
   （anywhere + 钳制）；机器形态内容收进「原始内容」折叠披露。 */
function ItemCard({ f, onOpen }: { f: any; onOpen?: () => void }) {
  const { t } = useI18n();
  const title: string = String(f.title ?? "");
  // ISSUE 2 呈现层：JSON 载荷取可读标题（turn 的 prompt 原文）；机器形态
  // 判定作用于可读化后的文本，折叠披露里仍是原文（明细面不丢数据）。
  const shown = readableEventTitle(title);
  const machine = isMachineShaped(shown);
  const badge =
    f.kind === "memory"
      ? unitTypeLabel(t, String(f.unit_type ?? "fact"))
      : f.event_type
        ? eventTypeLabel(t, String(f.event_type))
        : t("home.feed.event");
  return (
    <div
      onClick={onOpen}
      className={
        "rounded-lg border border-[var(--border)] bg-[var(--panel)] px-3 py-2 text-sm" +
        (onOpen ? " cursor-pointer" : "")
      }
    >
      <div className="flex items-center gap-2">
        <span className="shrink-0 rounded bg-[var(--accent-soft)] px-1.5 py-0.5 text-xs text-[var(--accent-fg)]">
          {badge}
        </span>
        {f.kind === "memory" && f.trust_tier === "untrusted_corpus" && (
          <span className="shrink-0 rounded border border-[var(--border)] px-1.5 py-0.5 text-xs text-[var(--muted)]">
            {t("home.badge.untrusted")}
          </span>
        )}
        {f.kind !== "memory" && String(f.caller_id ?? "") !== "" && (
          <span className="shrink-0 text-xs text-[var(--muted)]">
            {String(f.caller_id)}
          </span>
        )}
        {/* 脱敏语义可见化（2026-12-14）：redacted=1 = 正文写入时已脱敏、原文不留存，
            仅留审计行——徽章 + 悬停提示，用户能区分「脱敏行」与「完整行」 */}
        {f.redacted && (
          <span
            className="shrink-0 rounded border border-[var(--border)] px-1.5 py-0.5 text-xs text-[var(--muted)]"
            title={t("home.badge.redacted.hint")}
          >
            {t("home.badge.redacted")}
          </span>
        )}
        <span
          className="ml-auto shrink-0 text-xs text-[var(--muted)]"
          title={String(f.at ?? "")}
        >
          {fmtTs(String(f.at ?? ""))}
        </span>
      </div>
      {machine ? (
        <details className="group mt-1.5">
          <summary className="flex cursor-pointer list-none items-center gap-1.5 text-xs text-[var(--muted)] [&::-webkit-details-marker]:hidden">
            <span className="shrink-0 group-open:hidden">▸</span>
            <span className="hidden shrink-0 group-open:inline">▾</span>
            <span className="shrink-0 rounded border border-[var(--border)] px-1.5 py-px">
              {t("home.feed.raw")}
            </span>
            <span className="min-w-0 truncate">{previewOf(title)}</span>
          </summary>
          <pre className="mt-1.5 max-h-40 overflow-auto whitespace-pre-wrap [overflow-wrap:anywhere] rounded-md border border-[var(--border)] bg-[var(--code-bg)] p-2 font-mono text-xs leading-5 text-[var(--fg)]/90">
            {title}
          </pre>
        </details>
      ) : (
        <p className="mt-1 line-clamp-4 [overflow-wrap:anywhere] text-[var(--fg)]/90">
          {shown}
        </p>
      )}
    </div>
  );
}

/** 首页（P1b 对齐参考结构）：大标题 → 统计磁贴+活动日历 → 通知行 →
   时间线 tab+搜索 → 底部提问条（P7 起启用，跳转对话助手）。 */
export function Home({
  onNavigate,
  onOpenSearch,
  onAsk,
}: {
  onNavigate: (v: ViewId) => void;
  onOpenSearch: () => void;
  /** P7：提问条提交 → 跳转对话助手并自动提问 */
  onAsk: (q: string) => void;
}): ReactElement {
  const { t } = useI18n();
  const [ask, setAsk] = useState("");
  const [stats, setStats] = useState<Stats | null>(null);
  const [days, setDays] = useState<ActivityDay[] | null>(null);
  const [digest, setDigest] = useState<any>(null);
  const [tab, setTab] = useState("all");
  // 「我的活动」治理（ISSUE 2）：生产 trace 实测 96% 是工具流水
  // （tool_result 2997 / turn 104）——默认只看人本事件（turn/human_edit/
  // breakdown/impasse），tool_call/tool_result 原始流水经「含工具流水」
  // 开关按需展开（服务端 types 过滤，游标分页不受过滤影响）。
  const [actAllTypes, setActAllTypes] = useState(false);
  // P9 追加：首页追加（labs 隔离；后端开关未开时 feed/briefing 为 null）
  const [extras, setExtras] = useState<any>(null);
  // omni 捕获条（原型时间轴超级输入区）：记一笔/问知识库/导入文档三模式
  const [omniMode, setOmniMode] = useState<"note" | "ask" | "ingest">("note");
  const [noteText, setNoteText] = useState("");
  const [strip, setStrip] = useState<{ tone: "neutral" | "danger"; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  // 在途反馈：导入文档解析期可见的进度行（含文件名），防无感知等待与重复提交
  const [ingesting, setIngesting] = useState<string | null>(null);
  // 视觉 OCR 异步任务：逐页转录进度（progress 非空时进度行显示「第 i/N 页」）
  const { progress, track } = useIngestTask();
  // 三 tab 数据接线：all → /v1/timeline；memories → /v1/memories（既有治理面
  // 同口径 active）；activity → /v1/traces。游标分页（memories 走 offset+total）。
  const [items, setItems] = useState<any[]>([]);
  const [cursor, setCursor] = useState<string | null>(null);
  const [offset, setOffset] = useState(0);
  const [hasMore, setHasMore] = useState(false);
  const [listBusy, setListBusy] = useState(false);
  const [listErr, setListErr] = useState("");
  /** 请求代际：自动推进是多跳循环，切 tab/新请求后旧响应必须作废，
   *   否则陈旧 items/cursor 会覆盖新 tab 的状态（既有竞态，循环放大窗口）。 */
  const loadGen = useRef(0);

  const loadTab = useCallback(
    async (tabId: string, before: string | null, off: number, append: boolean) => {
      const gen = ++loadGen.current;
      setListBusy(true);
      setListErr("");
      const ws = encodeURIComponent(getWs());
      // ISSUE 5 修复（2026-12-14）：「我的活动」治理过滤整页滤空（如最近 20 条
      // 全为任务通知）且尚有下一页时自动推进游标续取（≤8 跳防病理数据死循环），
      // 不把空页交给用户。
      let curBefore = before;
      try {
        for (let hop = 0; hop <= 8; hop++) {
          const cur = curBefore ? `&before=${encodeURIComponent(curBefore)}` : "";
          const url =
            tabId === "memories"
              ? `/v1/memories?workspace_id=${ws}&state=active&sort=newest&limit=${TAB_PAGE}&offset=${off}`
              : tabId === "all"
                ? `/v1/timeline?workspace_id=${ws}&limit=${TAB_PAGE}${cur}`
                : `/v1/traces?workspace_id=${ws}&limit=${TAB_PAGE}${cur}${
                    actAllTypes ? "" : "&types=turn,human_edit,breakdown,impasse"
                  }`;
          const v: any = await api.get(url);
          if (gen !== loadGen.current) return; // 更新代请求已接管：丢弃陈旧响应
          const raw = Array.isArray(v?.items) ? v.items : [];
          // /v1/memories 的行形状（gist/created_at）映射到阅读列条目卡
          const got =
            tabId === "memories"
              ? raw.map((i: any) => ({
                  kind: "memory",
                  id: i.id,
                  unit_type: i.unit_type,
                  title: i.gist,
                  at: i.created_at,
                  trust_tier: i.trust_tier,
                }))
              : tabId === "activity"
                ? raw.filter((i: any) => !isTaskNotification(i.title))
                : raw;
          const more =
            tabId === "memories" ? off + got.length < (v?.total ?? 0) : !!v?.has_more;
          if (tabId === "activity" && got.length === 0 && more && hop < 8) {
            curBefore = v?.next_before ?? null;
            if (!curBefore) break;
            continue;
          }
          if (tabId === "memories") setOffset(off);
          else setCursor(v?.next_before ?? null);
          setHasMore(more);
          setItems((prev) => (append ? [...prev, ...got] : got));
          return;
        }
        // 连续 8 跳仍空：如实空态并停分页
        setHasMore(false);
        if (!append) setItems([]);
      } catch (e: any) {
        if (gen !== loadGen.current) return;
        setListErr(String(e.message ?? e));
        if (!append) setItems([]);
      } finally {
        if (gen === loadGen.current) setListBusy(false);
      }
    },
    [actAllTypes],
  );

  useEffect(() => {
    setItems([]);
    setCursor(null);
    setOffset(0);
    setHasMore(false);
    loadTab(tab, null, 0, false);
  }, [tab, loadTab]);

  const loadMore = () => {
    if (tab === "memories") loadTab(tab, null, offset + TAB_PAGE, true);
    else if (cursor) loadTab(tab, cursor, 0, true);
  };

  const submitNote = () => {
    setBusy(true);
    api
      .post("/v1/memories/propose", { workspace_id: getWs(), gist: noteText.trim() })
      .then(() => {
        setStrip({ tone: "neutral", text: t("home.omni.note.ok") });
        setNoteText("");
      })
      .catch((e: any) =>
        setStrip({ tone: "danger", text: `${t("home.omni.fail")}: ${String(e.message ?? e)}` }),
      )
      .finally(() => setBusy(false));
  };

  const ingestOk = (v: { inserted?: number; skipped?: number }) => {
    setStrip({
      tone: "neutral",
      text: t("home.omni.ingest.ok", { inserted: v.inserted ?? 0, skipped: v.skipped ?? 0 }),
    });
    setBusy(false);
    setIngesting(null);
  };
  const submitIngest = (f: File) => {
    setBusy(true);
    setIngesting(f.name);
    const reader = new FileReader();
    reader.onload = () => {
      const dataUrl = String(reader.result ?? "");
      const b64 = dataUrl.includes(",") ? dataUrl.slice(dataUrl.indexOf(",") + 1) : dataUrl;
      api
        .post("/v1/ingest/document", {
          workspace_id: getWs(),
          filename: f.name,
          content_base64: b64,
        })
        .then((v: any) => {
          // 视觉 OCR 异步任务：接管轮询（busy 由终态回调清）；同步回执：原样完成
          const isAsync = track(v, f.name, {
            onDone: ingestOk,
            onFail: (e: string) => {
              setStrip({ tone: "danger", text: `${t("home.omni.fail")}: ${e}` });
              setBusy(false);
              setIngesting(null);
            },
          });
          if (!isAsync) ingestOk(v);
        })
        .catch((e: any) => {
          setStrip({ tone: "danger", text: `${t("home.omni.fail")}: ${String(e.message ?? e)}` });
          setBusy(false);
          setIngesting(null);
        });
    };
    reader.readAsDataURL(f);
  };

  useEffect(() => {
    let live = true;
    const ws = encodeURIComponent(getWs());
    // 无后端时静默失败：磁贴/日历/通知行按零数据如实渲染
    api
      .get(`/v1/stats?workspace_id=${ws}`)
      .then((s) => live && setStats(s))
      .catch(() => {});
    api
      .get(`/v1/activity?workspace_id=${ws}`)
      .then((a) => live && setDays(Array.isArray(a?.days) ? a.days : []))
      .catch(() => {});
    api
      .get(`/v1/digest?workspace_id=${ws}`)
      .then((d) => live && setDigest(d))
      .catch(() => {});
    api
      .get(`/v1/home-extras?workspace_id=${ws}`)
      .then((e) => live && setExtras(e))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, []);

  const cells: ActivityDay[] =
    days && days.length === CAL_DAYS
      ? days
      : Array.from({ length: CAL_DAYS }, () => ({ date: "", count: 0 }));
  const hasActivity = cells.some((c) => c.count > 0);

  const p = digest?.pending_proposals?.length ?? 0;
  const i = digest?.pending_interventions ?? 0;
  const s = digest?.skills_needs_reverify ?? 0;
  // 待裁决聚合五类：提案/裁决/技能重验/入档（草稿记忆）在批量审阅，
  // 分诊（蒸馏候选）在蒸馏队列——通知条一处看全，按钮各回各家。
  const d = digest?.draft_memories ?? 0;
  const dq = digest?.distill_candidates_pending ?? 0;
  const pending = p + i + s + d + dq;

  const intensity = (count: number) => {
    if (count <= 2) return "color-mix(in srgb, var(--accent) 35%, transparent)";
    if (count <= 6) return "color-mix(in srgb, var(--accent) 65%, transparent)";
    return "var(--accent)";
  };

  const timelineEmpty =
    tab === "all"
      ? t("home.timeline.empty.all")
      : tab === "memories"
        ? t("home.timeline.empty.memories")
        : t("home.timeline.empty.activity");

  return (
    <div className="mx-auto flex min-h-full w-full max-w-5xl flex-col gap-6 px-8 py-8">
      <div>
        <h1 className="font-display text-3xl font-semibold tracking-wide">
          {t("home.hello")}
        </h1>
        <p className="mt-2 text-sm text-[var(--muted)]">{t("home.desc")}</p>
      </div>

      {/* omni 捕获条：三模式 + 试一问 chip；反馈走 NotificationStrip */}
      <Card className="flex flex-col gap-2">
        <div className="flex flex-wrap items-center gap-1">
          {(
            [
              ["note", t("home.omni.note")],
              ["ask", t("home.omni.ask")],
              ["ingest", t("home.omni.ingest")],
            ] as const
          ).map(([m, label]) => (
            <button
              key={m}
              onClick={() => setOmniMode(m)}
              className={
                "px-2.5 py-1 text-sm " +
                (omniMode === m
                  ? "border-b-2 border-[var(--accent)] font-semibold text-[var(--fg)]"
                  : "text-[var(--muted)] hover:text-[var(--fg)]")
              }
            >
              {label}
            </button>
          ))}
          <span className="ml-auto">
            <Btn
              onClick={() => {
                setOmniMode("ask");
                setAsk(t("home.omni.sample.text"));
              }}
            >
              {t("home.omni.sample")}
            </Btn>
          </span>
        </div>
        {omniMode === "note" && (
          <div className="flex flex-col gap-2">
            <textarea
              rows={2}
              value={noteText}
              onChange={(e) => setNoteText(e.target.value)}
              placeholder={t("home.omni.note.ph")}
              className="w-full resize-y rounded-md border border-[var(--border)] bg-transparent px-3 py-2 text-sm outline-none focus:border-[var(--accent)]"
            />
            <div>
              <Btn variant="primary" disabled={busy || noteText.trim().length === 0} onClick={submitNote}>
                {t("home.omni.submit")}
              </Btn>
            </div>
          </div>
        )}
        {omniMode === "ask" && (
          <div className="flex flex-col gap-2">
            <input
              value={ask}
              onChange={(e) => setAsk(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.nativeEvent.isComposing && ask.trim())
                  onAsk(ask.trim());
              }}
              placeholder={t("home.omni.ask.ph")}
              className="w-full rounded-md border border-[var(--border)] bg-transparent px-3 py-2 text-sm outline-none focus:border-[var(--accent)]"
            />
            <div>
              <Btn variant="primary" disabled={ask.trim().length === 0} onClick={() => onAsk(ask.trim())}>
                {t("home.omni.submit")}
              </Btn>
            </div>
          </div>
        )}
        {omniMode === "ingest" && (
          <label
            className={
              "flex cursor-pointer items-center gap-2 rounded-md border border-dashed border-[var(--border)] px-3 py-2 text-sm hover:border-[var(--accent)] " +
              (busy ? "pointer-events-none opacity-60" : "")
            }
          >
            <input
              type="file"
              className="hidden"
              onChange={(e) => {
                const f = e.target.files?.[0];
                e.target.value = "";
                if (f) submitIngest(f);
              }}
            />
            <span className="font-medium">{t("home.omni.ingest")}</span>
            <span className="text-xs text-[var(--muted)]">{t("materials.ingest.hint")}</span>
          </label>
        )}
        {ingesting && (
          <div className="flex items-center gap-2 rounded-md border border-[var(--border)] bg-[var(--hover)] px-3 py-2 text-xs text-[var(--fg)]/85">
            <Spinner />
            <span>
              {progress
                ? t("materials.ingest.transcribing", {
                    name: progress.filename,
                    done: progress.done,
                    total: progress.total,
                  })
                : t("materials.ingest.parsing", { name: ingesting })}
            </span>
          </div>
        )}
        {strip && <NotificationStrip tone={strip.tone}>{strip.text}</NotificationStrip>}
      </Card>

      <Card className="flex flex-col gap-6 lg:flex-row lg:items-center">
        <div className="grid flex-1 grid-cols-2 gap-6 sm:grid-cols-4">
          <StatTile value={stats?.memories ?? 0} label={t("home.stat.memories")} />
          <StatTile value={stats?.keywords ?? 0} label={t("home.stat.keywords")} />
          <StatTile value={stats?.crystals ?? 0} label={t("home.stat.crystals")} />
          <StatTile value={stats?.wiki_topics ?? 0} label={t("home.stat.wiki")} />
        </div>
        <div className="shrink-0">
          <div
            className="grid grid-flow-col grid-rows-7 gap-1"
            role="img"
            aria-label={t("home.calendar.title")}
          >
            {cells.map((c, idx) => (
              <span
                key={idx}
                title={c.date || undefined}
                className={
                  "h-3 w-3 rounded-[3px] " +
                  (c.count > 0
                    ? ""
                    : "border border-[var(--border)]")
                }
                style={c.count > 0 ? { background: intensity(c.count) } : undefined}
              />
            ))}
          </div>
          {!hasActivity && (
            <div className="mt-2 text-xs text-[var(--muted)]">
              {t("home.calendar.empty")}
            </div>
          )}
        </div>
      </Card>

      <NotificationStrip
        icon="bell"
        action={
          pending > 0 ? (
            <>
              <Btn variant="secondary" onClick={() => onNavigate("digest")}>
                {t("home.notif.action")}
              </Btn>
              {dq > 0 && (
                <Btn variant="secondary" onClick={() => onNavigate("distill")}>
                  {t("home.notif.action.distill")}
                </Btn>
              )}
            </>
          ) : undefined
        }
      >
        {pending > 0
          ? t("home.notif.summary", { p, i, s, d, dq })
          : t("home.notif.empty")}
      </NotificationStrip>

      {/* P9 追加：labs 隔离的首页追加（briefing + feed 阅读列；开关未开不渲染） */}
      {extras?.briefing ? (
        <Card className="flex flex-col gap-2">
          <div className="text-sm font-semibold">{t("home.briefing.title")}</div>
          <p className="whitespace-pre-wrap text-sm text-[var(--muted)]">{extras.briefing}</p>
          <div className="flex gap-2">
            <Btn onClick={() => onNavigate("digest")}>
              {t("home.briefing.go.digest", { n: (digest?.pending_proposals ?? []).length })}
            </Btn>
            <Btn onClick={() => onNavigate("materials")}>{t("nav.materials")}</Btn>
          </div>
        </Card>
      ) : extras?.briefing === "" ? (
        <Card>
          <p className="text-sm text-[var(--muted)]">{t("home.briefing.empty")}</p>
        </Card>
      ) : null}
      {Array.isArray(extras?.feed) && (
        <div>
          <div className="text-sm font-semibold">{t("home.feed.title")}</div>
          <div className="mt-2 flex max-w-2xl flex-col gap-2">
            {extras.feed.length === 0 && (
              <Card>
                <p className="text-sm text-[var(--muted)]">{t("home.feed.empty")}</p>
              </Card>
            )}
            {/* ISSUE 4 呈现规则收进 ItemCard（与三 tab 列表共用）：徽章+时间
                固定一行；正文绝不溢出；机器形态内容折叠进「原始内容」披露。 */}
            {extras.feed.map((f: any, idx: number) => (
              <ItemCard
                key={`${f.id}-${idx}`}
                f={f}
                onOpen={() => onNavigate(f.kind === "memory" ? "memories" : "threads")}
              />
            ))}
          </div>
        </div>
      )}

      <div>
        <div className="flex flex-wrap items-center gap-3">
          <TabRow
            label="timeline"
            active={tab}
            onChange={setTab}
            items={[
              { id: "all", label: t("home.tabs.all") },
              { id: "memories", label: t("home.tabs.memories") },
              { id: "activity", label: t("home.tabs.activity") },
            ]}
          />
          {tab === "activity" && (
            <button
              onClick={() => setActAllTypes((v) => !v)}
              title={t("home.act.tools.hint")}
              className={
                "rounded-full border px-2.5 py-1 text-xs transition-opacity " +
                (actAllTypes
                  ? "border-[var(--accent)] text-[var(--accent)]"
                  : "border-[var(--border)] text-[var(--muted)] hover:text-[var(--fg)]")
              }
            >
              {t("home.act.tools")}
            </button>
          )}
          <button
            onClick={onOpenSearch}
            title={t("home.search.title")}
            className="ml-auto flex items-center gap-2 rounded-full border border-[var(--border)] bg-[var(--panel)] px-3 py-1.5 text-sm text-[var(--muted)] hover:border-[var(--accent)] hover:text-[var(--fg)]"
          >
            <Icon name="search" size={14} />
            {t("home.search")}
          </button>
        </div>
        {listErr ? (
          <Card className="mt-3">
            <p className="text-sm text-[var(--danger-fg)]">
              {`${t("home.omni.fail")}: ${listErr}`}
            </p>
          </Card>
        ) : items.length === 0 ? (
          <Card className="mt-3">
            <p className="text-sm text-[var(--muted)]">
              {listBusy ? "…" : timelineEmpty}
            </p>
          </Card>
        ) : (
          <div className="mt-3 flex flex-col gap-2">
            {items.map((f, idx) => (
              <ItemCard
                key={`${f.id}-${idx}`}
                f={f}
                onOpen={f.kind === "memory" ? () => onNavigate("memories") : undefined}
              />
            ))}
            {hasMore && (
              <div className="flex justify-center py-1">
                <Btn variant="secondary" disabled={listBusy} onClick={loadMore}>
                  {t("home.timeline.loadmore")}
                </Btn>
              </div>
            )}
          </div>
        )}
      </div>

      {/* 底部提问条：P7 对话面落地前为禁用态，标注如实 */}
      <div className="mt-auto flex flex-col gap-3 pt-2">
        <svg
          viewBox="0 0 200 90"
          className="mx-auto h-20 w-auto"
          aria-hidden="true"
          fill="none"
          strokeLinecap="round"
          strokeLinejoin="round"
        >
          <path d="M100 78V50" stroke="var(--accent)" strokeWidth="2.5" />
          <path
            d="M100 58c-14 0-22-8-22-20 12 0 22 8 22 20z"
            fill="var(--accent-soft)"
            stroke="var(--accent)"
            strokeWidth="2"
          />
          <path
            d="M100 50c14 0 22-8 22-20-12 0-22 8-22 20z"
            fill="var(--accent-soft)"
            stroke="var(--accent)"
            strokeWidth="2"
          />
          <path
            d="M70 30l2 5 5 2-5 2-2 5-2-5-5-2 5-2z"
            stroke="var(--accent-fg)"
            strokeWidth="1.5"
          />
          <path
            d="M132 22l1.5 4 4 1.5-4 1.5-1.5 4-1.5-4-4-1.5 4-1.5z"
            stroke="var(--accent-fg)"
            strokeWidth="1.5"
          />
          <circle cx="86" cy="16" r="1.6" fill="var(--accent-fg)" />
          <circle cx="120" cy="40" r="1.6" fill="var(--accent-fg)" />
          <path d="M78 78h44" stroke="var(--muted)" strokeWidth="2" />
        </svg>
        {/* P7：提问条已启用——提交跳转对话助手并自动提问 */}
        <form
          className="flex items-center gap-2 rounded-full border border-[var(--border)] bg-[var(--panel)] px-4 py-2.5 shadow-sm"
          onSubmit={(e) => {
            e.preventDefault();
            if (ask.trim()) onAsk(ask);
          }}
        >
          <span className="text-[var(--muted)]">
            <Icon name="chat" size={16} />
          </span>
          <input
            value={ask}
            onChange={(e) => setAsk(e.target.value)}
            placeholder={t("home.ask.placeholder")}
            className="flex-1 bg-transparent text-sm outline-none placeholder:text-[var(--muted)]"
          />
          <button
            type="submit"
            disabled={!ask.trim()}
            title={t("home.ask.send")}
            className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-[var(--accent)] text-white disabled:opacity-50"
          >
            <Icon name="send" size={15} />
          </button>
        </form>
      </div>
    </div>
  );
}