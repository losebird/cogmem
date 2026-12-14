import { useCallback, useEffect, useMemo, useState, type ReactElement } from "react";
import { api, getBase, getToken, getWs } from "../api";
import { fmtTs, unitTypeLabel } from "../i18n/tokens";
import { useI18n, type MsgKey } from "../i18n";
import { EmptyState } from "../shell/EmptyState";
import { Btn, Card, PageHeader, TabRow } from "../shell/ui";

/** P6 Wiki 视图：主题页（生成/列表/详情/Markdown 导出）+ 知识树（按类型/标签/日期）。
   零 LLM：页面由服务端确定性作业生成，本视图只做触发与呈现。 */

interface TopicRow {
  slug: string;
  kind: string;
  title: string;
  summary: string;
  source_count: number;
  generated_at: string;
}

interface TopicDetail extends TopicRow {
  body_md: string;
}

interface TreeGroup {
  key: string;
  count: number;
}

interface TreeResp {
  total: number;
  by_type: TreeGroup[];
  by_tag: TreeGroup[];
  by_date: TreeGroup[];
}

interface MemberRow {
  id: string;
  unit_type: string;
  gist: string;
  created_at: string;
  labels: string[];
}

const KIND_KEY: Record<string, MsgKey> = {
  crystal: "wiki.kind.crystal",
  label: "wiki.kind.label",
  community: "wiki.kind.community",
  object: "wiki.kind.object",
};

/** 极简 Markdown 渲染：只覆盖生成器会产出的语法（# / ## / - 列表 / ``` 围栏块）。
   React 默认转义文本，无注入面；围栏块内的原始转储按代码呈现，不混入 prose。 */
function Md({ text }: { text: string }): ReactElement {
  const lines = text.split("\n");
  const out: ReactElement[] = [];
  let i = 0;
  let k = 0;
  while (i < lines.length) {
    const ln = lines[i];
    if (ln.trimStart().startsWith("```")) {
      const code: string[] = [];
      i += 1;
      while (i < lines.length && !lines[i].trimStart().startsWith("```")) {
        code.push(lines[i]);
        i += 1;
      }
      i += 1; // 跳过收尾围栏（或文本结尾）
      out.push(
        <pre
          key={k++}
          className="my-1 overflow-x-auto whitespace-pre rounded-md border border-[var(--border)] bg-[var(--code-bg)] p-2 font-mono text-xs leading-5 text-[var(--fg)]/90"
        >
          {code.join("\n")}
        </pre>,
      );
      continue;
    }
    if (ln.startsWith("## ")) {
      out.push(
        <h4
          key={k++}
          className="mt-3 text-xs font-semibold uppercase tracking-wide text-[var(--muted)]"
        >
          {ln.slice(3)}
        </h4>,
      );
    } else if (ln.startsWith("# ")) {
      out.push(
        <h3 key={k++} className="text-base font-semibold">
          {ln.slice(2)}
        </h3>,
      );
    } else if (ln.startsWith("  - ") || ln.startsWith("\t- ")) {
      // 生成器元信息行（日期 · 类型）：缩进弱化为次要行
      out.push(
        <div key={k++} className="pl-6 text-xs text-[var(--muted)]">
          {ln.trimStart().slice(2)}
        </div>,
      );
    } else if (ln.startsWith("- ")) {
      out.push(
        <div key={k++} className="flex gap-2 pl-1 text-[var(--fg)]/90">
          <span className="text-[var(--muted)]">•</span>
          <span className="min-w-0 [overflow-wrap:anywhere]">
            {ln.slice(2).split("**").map((part, pi) =>
              pi % 2 === 1 ? <strong key={pi}>{part}</strong> : part,
            )}
          </span>
        </div>,
      );
    } else if (ln.trim() === "") {
      out.push(<div key={k++} className="h-1.5" />);
    } else {
      out.push(
        <p key={k++} className="text-[var(--fg)]/90 [overflow-wrap:anywhere]">
          {ln}
        </p>,
      );
    }
    i += 1;
  }
  return <div className="space-y-0.5 text-sm leading-6">{out}</div>;
}

type T = (key: MsgKey, vars?: Record<string, string | number>) => string;

/** 主题标题展示名：生成器产出的 auto:/Community 英文 slug 按 locale 映射。 */
function wikiTitle(lab: string, t: T): string {
  if (lab === "auto:distill") return t("wiki.title.auto_distill");
  if (lab === "auto:learn") return t("wiki.title.auto_learn");
  const cm = /^Community (\d+)$/.exec(lab);
  if (cm) return t("wiki.title.community", { n: cm[1] });
  return lab;
}

/** 正文展示层本地化：生成器英文 token（闭合集合）渲染时映射，不改存储数据。 */
function localizeWikiBody(text: string, t: T): string {
  let s = text;
  s = s.replaceAll("## Source memories", t("wiki.sec.source"));
  s = s.replaceAll("## Memories", t("wiki.sec.memories"));
  s = s.replaceAll("## Crystals", t("wiki.sec.crystals"));
  s = s.replaceAll("## Members", t("wiki.sec.members"));
  s = s.replace(/^(\d+) memories · (\d+) crystals\.$/gm, (_, m, c) =>
    t("wiki.intro.label", { m, c }),
  );
  s = s.replace(/^Crystallized from (\d+) memories\.$/gm, (_, n) =>
    t("wiki.intro.crystal", { n }),
  );
  s = s.replace(/^(\d+) members\.$/gm, (_, n) => t("wiki.intro.community", { n }));
  s = s.replace(/^_showing first (\d+) of (\d+)_$/gm, (_, a, b) =>
    t("wiki.showing", { a, b }),
  );
  s = s.replaceAll("type:learning", t("type.learning"));
  s = s.replaceAll("type:crystal", t("type.crystal"));
  s = s.replace(/^# (.+)$/gm, (_, lab: string) => `# ${wikiTitle(lab.trim(), t)}`);
  return s;
}


/** 主题摘要展示名（生成器英文计数行按 locale 映射）。 */
function wikiSummary(s: string, t: T): string {
  const m = /^(\d+) memories$/.exec(s);
  if (m) return t("wiki.summary.memories", { n: m[1] });
  const src = /^(\d+) source memories$/.exec(s);
  if (src) return t("wiki.summary.source", { n: src[1] });
  const mem = /^(\d+) members$/.exec(s);
  if (mem) return t("wiki.summary.members", { n: mem[1] });
  return s;
}

export default function WikiView(): ReactElement {
  const { t } = useI18n();
  const [tab, setTab] = useState<"topics" | "tree">("topics");
  const [toast, setToast] = useState("");
  const showToast = (msg: string) => {
    setToast(msg);
    window.setTimeout(() => setToast(""), 2500);
  };

  // ── 主题页 ──
  const [topics, setTopics] = useState<TopicRow[] | null>(null);
  const [loadError, setLoadError] = useState("");
  const [selected, setSelected] = useState<string | null>(null);
  const [detail, setDetail] = useState<TopicDetail | null>(null);
  const [q, setQ] = useState("");
  const [generating, setGenerating] = useState(false);

  const refreshTopics = useCallback(() => {
    api
      .get(`/v1/wiki/topics?workspace_id=${encodeURIComponent(getWs())}`)
      .then((d: { topics: TopicRow[] }) => {
        setTopics(d.topics);
        setLoadError("");
      })
      .catch((e) => setLoadError(String((e as Error).message ?? e)));
  }, []);

  useEffect(refreshTopics, [refreshTopics]);

  useEffect(() => {
    if (!selected) {
      setDetail(null);
      return;
    }
    let live = true;
    api
      .get(
        `/v1/wiki/topic/${encodeURIComponent(selected)}?workspace_id=${encodeURIComponent(getWs())}`,
      )
      .then((d: TopicDetail) => live && setDetail(d))
      .catch((e) => live && setLoadError(String((e as Error).message ?? e)));
    return () => {
      live = false;
    };
  }, [selected]);

  const filtered = useMemo(() => {
    if (!topics) return [];
    const needle = q.trim().toLowerCase();
    if (!needle) return topics;
    return topics.filter(
      (x) =>
        x.title.toLowerCase().includes(needle) ||
        wikiTitle(x.title, t).toLowerCase().includes(needle) ||
        x.summary.toLowerCase().includes(needle),
    );
  }, [topics, q, t]);

  const generate = () => {
    setGenerating(true);
    api
      .post("/v1/wiki/generate", { workspace_id: getWs() })
      .then((d: { topics: number }) => {
        showToast(t("wiki.generate.ok", { n: d.topics }));
        refreshTopics();
      })
      .catch((e) => showToast(`${t("wiki.generate.fail")}: ${String((e as Error).message ?? e)}`))
      .finally(() => setGenerating(false));
  };

  const exportMd = async () => {
    try {
      const resp = await fetch(`${getBase()}/v1/wiki/export`, {
        headers: { authorization: `Bearer ${getToken()}` },
      });
      if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
      const blob = await resp.blob();
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `cogmem-${getWs()}-wiki.md`;
      a.click();
      URL.revokeObjectURL(url);
    } catch (e) {
      showToast(`${t("wiki.export.fail")}: ${String((e as Error).message ?? e)}`);
    }
  };

  // ── 知识树 ──
  const [tree, setTree] = useState<TreeResp | null>(null);
  const [open, setOpen] = useState<Record<string, boolean>>({
    type: true,
    tag: false,
    date: false,
  });
  const [group, setGroup] = useState<string | null>(null);
  const [members, setMembers] = useState<MemberRow[] | null>(null);

  const refreshTree = useCallback(() => {
    api
      .get(`/v1/wiki/tree?workspace_id=${encodeURIComponent(getWs())}`)
      .then((d: TreeResp) => setTree(d))
      .catch((e) => setLoadError(String((e as Error).message ?? e)));
  }, []);

  useEffect(() => {
    if (tab === "tree" && !tree) refreshTree();
  }, [tab, tree, refreshTree]);

  useEffect(() => {
    if (!group) {
      setMembers(null);
      return;
    }
    let live = true;
    api
      .get(
        `/v1/wiki/tree?workspace_id=${encodeURIComponent(getWs())}&group=${encodeURIComponent(group)}`,
      )
      .then((d: { members: MemberRow[] }) => live && setMembers(d.members))
      .catch((e) => live && setLoadError(String((e as Error).message ?? e)));
    return () => {
      live = false;
    };
  }, [group]);

  const pick = (kind: "type" | "tag" | "date", key: string) => {
    const g = `${kind}:${key}`;
    setGroup(g === group ? null : g);
  };

  const treeSection = (
    id: "type" | "tag" | "date",
    label: string,
    rows: TreeGroup[],
  ): ReactElement => (
    <div>
      <button
        className="flex w-full items-center gap-1.5 rounded-md px-2 py-1 text-left text-sm hover:bg-[var(--hover)]"
        onClick={() => setOpen((o) => ({ ...o, [id]: !o[id] }))}
      >
        <span className="text-[var(--muted)]">{open[id] ? "▾" : "▸"}</span>
        <span className="font-medium">{label}</span>
      </button>
      {open[id] && (
        <div className="ml-4 mt-0.5 flex flex-col gap-0.5 border-l border-[var(--border)] pl-2">
          {rows.length === 0 && (
            <span className="px-1 py-0.5 text-xs text-[var(--muted)]">—</span>
          )}
          {rows.map((r) => (
            <button
              key={r.key}
              className={
                "flex items-center justify-between gap-2 rounded-md px-2 py-1 text-left text-sm " +
                (group === `${id}:${r.key}`
                  ? "bg-[var(--accent)]/10 text-[var(--fg)]"
                  : "text-[var(--muted)] hover:bg-[var(--hover)] hover:text-[var(--fg)]")
              }
              onClick={() => pick(id, r.key)}
            >
              <span className="min-w-0 truncate">{r.key}</span>
              <span className="shrink-0 text-xs tabular-nums">
                {t("wiki.tree.count", { n: r.count })}
              </span>
            </button>
          ))}
        </div>
      )}
    </div>
  );

  return (
    <div className="flex h-full flex-col p-6">
      <PageHeader title={t("wiki.page.title")} subtitle={t("wiki.subtitle")} />

      <div className="mb-3 flex flex-wrap items-center gap-2">
        <TabRow
          items={[
            { id: "topics", label: t("wiki.tab.topics") },
            { id: "tree", label: t("wiki.tab.tree") },
          ]}
          active={tab}
          onChange={(id) => setTab(id as "topics" | "tree")}
          label={t("wiki.page.title")}
        />
        {tab === "topics" && (
          <>
            <input
              className="w-56 rounded-md border border-[var(--border)] bg-[var(--panel)] px-3 py-1 text-sm outline-none placeholder:text-[var(--muted)]"
              placeholder={t("wiki.search")}
              value={q}
              onChange={(e) => setQ(e.target.value)}
            />
            <span className="text-xs text-[var(--muted)]">
              {t("wiki.results.n", { n: filtered.length })}
            </span>
            <div className="ml-auto flex items-center gap-2">
              <Btn variant="primary" onClick={generate} disabled={generating}>
                {t("wiki.action.generate")}
              </Btn>
              <Btn onClick={exportMd}>{t("wiki.action.export")}</Btn>
            </div>
          </>
        )}
      </div>

      {loadError && (
        <div className="mb-3 rounded-md border border-[var(--danger-border)] bg-[var(--danger-bg)] px-3 py-2 text-sm text-[var(--danger-fg)]">
          {t("wiki.load.fail")}: {loadError}
        </div>
      )}

      {tab === "topics" ? (
        !topics || topics.length === 0 ? (
          <EmptyState
            icon="wiki"
            title={t("wiki.empty.title")}
            desc={t("wiki.empty.desc")}
            action={<Btn variant="primary" onClick={generate} disabled={generating}>{t("wiki.action.generate")}</Btn>}
          />
        ) : (
          <div className="grid min-h-0 flex-1 grid-cols-[18rem_1fr] gap-4">
            <div className="min-h-0 overflow-auto rounded-xl border border-[var(--border)] bg-[var(--panel)]">
              {filtered.map((x) => (
                <button
                  key={x.slug}
                  className={
                    "flex w-full flex-col gap-0.5 border-b border-[var(--border)] px-3 py-2 text-left last:border-b-0 " +
                    (selected === x.slug
                      ? "bg-[var(--hover)]"
                      : "hover:bg-[var(--hover)]")
                  }
                  onClick={() => setSelected(x.slug)}
                >
                  <span className="flex items-center gap-2">
                    <span className="rounded border border-[var(--border)] bg-[var(--hover)] px-1.5 py-0.5 text-[10px] text-[var(--muted)]">
                      {t(KIND_KEY[x.kind] ?? "wiki.kind.label")}
                    </span>
                    <span className="min-w-0 truncate text-sm font-medium">
                      {wikiTitle(x.title, t)}
                    </span>
                  </span>
                  <span className="text-xs text-[var(--muted)]">
                    {wikiSummary(x.summary, t)} · {t("wiki.topic.sources", { n: x.source_count })}
                  </span>
                </button>
              ))}
            </div>
            <div className="min-h-0 overflow-auto rounded-xl border border-[var(--border)] bg-[var(--panel)] p-4">
              {detail ? (
                <>
                  <div className="mb-3 flex flex-wrap items-center gap-2">
                    <span className="rounded border border-[var(--border)] bg-[var(--hover)] px-1.5 py-0.5 text-[10px] text-[var(--muted)]">
                      {t(KIND_KEY[detail.kind] ?? "wiki.kind.label")}
                    </span>
                    <span className="text-xs text-[var(--muted)]">
                      {t("wiki.topic.generated", { time: detail.generated_at })}
                    </span>
                  </div>
                  <Md text={localizeWikiBody(detail.body_md, t)} />
                </>
              ) : (
                <span className="text-sm text-[var(--muted)]">…</span>
              )}
            </div>
          </div>
        )
      ) : (
        <div className="grid min-h-0 flex-1 grid-cols-[18rem_1fr] gap-4">
          <div className="min-h-0 overflow-auto rounded-xl border border-[var(--border)] bg-[var(--panel)] p-2">
            <div className="flex items-center justify-between rounded-md px-2 py-1">
              <span className="text-sm font-medium">{t("wiki.tree.total")}</span>
              <span className="text-xs tabular-nums text-[var(--muted)]">
                {tree ? t("wiki.tree.count", { n: tree.total }) : "…"}
              </span>
            </div>
            {tree && (
              <>
                {treeSection("type", t("wiki.tree.by_type"), tree.by_type)}
                {treeSection("tag", t("wiki.tree.by_tag"), tree.by_tag)}
                {treeSection("date", t("wiki.tree.by_date"), tree.by_date)}
              </>
            )}
          </div>
          <div className="min-h-0 overflow-auto rounded-xl border border-[var(--border)] bg-[var(--panel)] p-4">
            {group ? (
              members ? (
                <>
                  <div className="mb-2 text-sm font-medium">
                    {t("wiki.tree.members", { n: members.length })}
                  </div>
                  {members.length === 0 ? (
                    <span className="text-sm text-[var(--muted)]">{t("wiki.tree.empty")}</span>
                  ) : (
                    <div className="flex flex-col gap-1.5">
                      {members.map((m) => (
                        <Card key={m.id} className="py-2">
                          <div className="flex items-center gap-2">
                            <span className="rounded border border-[var(--border)] bg-[var(--hover)] px-1.5 py-0.5 text-[10px] text-[var(--muted)]">
                              {unitTypeLabel(t, m.unit_type)}
                            </span>
                            <span
                              className="text-xs text-[var(--muted)]"
                              title={m.created_at}
                            >
                              {fmtTs(m.created_at)}
                            </span>
                            {m.labels.map((l) => (
                              <span
                                key={l}
                                className="rounded bg-[var(--hover)] px-1.5 py-0.5 text-[10px] text-[var(--muted)]"
                              >
                                {l}
                              </span>
                            ))}
                          </div>
                          <div className="mt-1 text-sm text-[var(--fg)]/90">{m.gist}</div>
                        </Card>
                      ))}
                    </div>
                  )}
                </>
              ) : (
                <span className="text-sm text-[var(--muted)]">…</span>
              )
            ) : (
              <span className="text-sm text-[var(--muted)]">{t("wiki.tree.by_type")} · {t("wiki.tree.by_tag")} · {t("wiki.tree.by_date")}</span>
            )}
          </div>
        </div>
      )}

      {toast && (
        <div className="fixed bottom-4 left-1/2 z-50 -translate-x-1/2 rounded-md border border-[var(--border)] bg-[var(--panel)] px-4 py-2 text-sm shadow-lg">
          {toast}
        </div>
      )}
    </div>
  );
}