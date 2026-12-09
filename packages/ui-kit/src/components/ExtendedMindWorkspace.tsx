import { useEffect, useRef, useState } from "react";
import { api, getWs } from "../api";
import { useI18n } from "../i18n";
import { Btn, Card, PageHeader, SectionHeader } from "../shell/ui";
import { viewCache } from "../viewCache";

/**
 * 模块 5 `ExtendedMindWorkspace`（SPEC §5.1）→ FX2 原型对齐：
 * 分节工作记忆 laid out properly（人工置顶区可编辑 + AI 简报区独立成节）
 * + 原始轨迹 / 信念两个一等公民分节（fs ls/cat），VFS 浏览器保留兜底。
 * 内容一律纯文本渲染——React 文本插值天然转义，禁 raw HTML 防 XSS。
 *
 * 缓存（修复「每次打开都要重新加载」）：wm / 轨迹流 / 信念列表按
 * `workspace*:{ws}` 存模块级缓存，重进视图即时渲染；写入（保存置顶区）
 * 与「重新加载」刷新缓存。
 */
const LINE_CHOICES = [50, 100, 200];
const PINNED_MAX = 800;

const inputCls =
  "rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-xs text-[var(--fg)]";
const preCls =
  "max-h-40 overflow-auto whitespace-pre-wrap rounded bg-[var(--code-bg)] p-2 text-[var(--fg)]/90";

interface Wm {
  human_pinned_md: string;
  ai_brief_md: string;
  revision: number;
  updated_at: string;
}

export default function ExtendedMindWorkspace() {
  const { t } = useI18n();
  const ws = getWs();
  const wmKey = `workspace:${ws}`;
  const tracesKey = `workspace-traces:${ws}`;
  const beliefsKey = `workspace-beliefs:${ws}`;

  const wmCached = viewCache.get<Wm>(wmKey);
  const tracesCached = viewCache.get<any[]>(tracesKey);
  const beliefsCached = viewCache.get<any[]>(beliefsKey);

  const [wm, setWm] = useState<Wm | null>(wmCached?.data ?? null);
  const [wmAt, setWmAt] = useState<number | null>(wmCached?.at ?? null);
  // null = 未编辑（显示服务端值）；字符串 = 编辑中的草稿
  const [pinnedDraft, setPinnedDraft] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const [traces, setTraces] = useState<any[] | null>(tracesCached?.data ?? null);
  const [openTrace, setOpenTrace] = useState<{ stream: string; content: string } | null>(null);
  const [beliefs, setBeliefs] = useState<any[] | null>(beliefsCached?.data ?? null);
  const [openBelief, setOpenBelief] = useState<{ id: string; content: string } | null>(null);

  const [path, setPath] = useState("/working/today.md");
  const [lines, setLines] = useState(200);
  const [file, setFile] = useState<any>(null);
  const [entries, setEntries] = useState<any[] | null>(null);
  const [grepQ, setGrepQ] = useState("");
  const [hits, setHits] = useState<any[] | null>(null);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  const autoDone = useRef(
    wmCached !== null && tracesCached !== null && beliefsCached !== null,
  );

  const loadWm = async () => {
    setError("");
    try {
      const w: Wm = await api.get(
        `/v1/working-memory?workspace_id=${encodeURIComponent(ws)}`,
      );
      setWm(w);
      setWmAt(Date.now());
      setPinnedDraft(null);
      viewCache.set(wmKey, w);
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  // /v1/fs/ls 返回 { entries: [...] }（信封形态），统一解包后再入缓存
  const loadTraces = async () => {
    try {
      const v = await api.get(
        `/v1/fs/ls?path=/traces&workspace_id=${encodeURIComponent(ws)}`,
      );
      const rows = v.entries ?? [];
      setTraces(rows);
      viewCache.set(tracesKey, rows);
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  const loadBeliefs = async () => {
    try {
      const v = await api.get(
        `/v1/fs/ls?path=/beliefs&workspace_id=${encodeURIComponent(ws)}`,
      );
      const rows = v.entries ?? [];
      setBeliefs(rows);
      viewCache.set(beliefsKey, rows);
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  useEffect(() => {
    if (autoDone.current) return;
    autoDone.current = true;
    if (!wmCached) loadWm();
    if (!tracesCached) loadTraces();
    if (!beliefsCached) loadBeliefs();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const reloadAll = () => {
    loadWm();
    loadTraces();
    loadBeliefs();
  };

  const openTraceStream = async (stream: string) => {
    setError("");
    try {
      const v = await api.get(
        `/v1/fs/cat?path=${encodeURIComponent(`/traces/${stream}`)}&lines=${lines}` +
          `&workspace_id=${encodeURIComponent(ws)}`,
      );
      setOpenTrace({ stream, content: v.content });
      setOpenBelief(null);
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  const openBeliefFile = async (name: string) => {
    setError("");
    const id = name.replace(/\.md$/, "");
    try {
      const v = await api.get(
        `/v1/fs/cat?path=${encodeURIComponent(`/beliefs/${name}`)}&lines=${lines}` +
          `&workspace_id=${encodeURIComponent(ws)}`,
      );
      setOpenBelief({ id, content: v.content });
      setOpenTrace(null);
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  const savePinned = async () => {
    if (!wm || pinnedDraft === null) return;
    setSaving(true);
    setError("");
    setNotice("");
    try {
      const w: Wm = await api.put("/v1/working-memory", {
        workspace_id: ws,
        human_pinned_md: pinnedDraft,
        expected_revision: wm.revision,
      });
      setWm(w);
      setWmAt(Date.now());
      setPinnedDraft(null);
      viewCache.set(wmKey, w);
      setNotice(t("workspace.wm.save_ok"));
    } catch (e: any) {
      if (e?.status === 409) {
        setNotice(t("workspace.wm.conflict"));
        await loadWm();
      } else {
        setError(`${t("workspace.wm.save_fail")}: ${e.message ?? e}`);
      }
    } finally {
      setSaving(false);
    }
  };

  const cat = async (p?: string) => {
    const target = p ?? path;
    if (p) setPath(p);
    setError("");
    try {
      setFile(
        await api.get(
          `/v1/fs/cat?path=${encodeURIComponent(target)}&lines=${lines}` +
            `&workspace_id=${encodeURIComponent(ws)}`,
        ),
      );
      setEntries(null);
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  const ls = async (p?: string) => {
    const target = p ?? path;
    setError("");
    try {
      const v = await api.get(
        `/v1/fs/ls?path=${encodeURIComponent(target)}&workspace_id=${encodeURIComponent(ws)}`,
      );
      setEntries(v.entries ?? []);
      setFile(null);
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  const grep = async () => {
    if (!grepQ.trim()) return;
    setError("");
    try {
      setHits(
        await api.get(
          `/v1/fs/grep?q=${encodeURIComponent(grepQ)}&workspace_id=${encodeURIComponent(ws)}&limit=50`,
        ),
      );
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  const pinnedValue = pinnedDraft ?? wm?.human_pinned_md ?? "";
  const pinnedChars = [...pinnedValue].length;

  return (
    <section className="space-y-4">
      <PageHeader title={t("nav.workspace")} subtitle={t("workspace.subtitle")} />

      <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
        {/* 左列：分节工作记忆（置顶区可编辑 + AI 简报区） */}
        <Card className="self-start">
          <SectionHeader
            title={t("workspace.wm.title")}
            action={<Btn onClick={reloadAll}>{t("workspace.refresh")}</Btn>}
          />
          {wm ? (
            <div className="space-y-4 text-xs">
              <div>
                <div className="mb-1 flex items-baseline justify-between">
                  <span className="text-[var(--muted)]">📌 {t("workspace.wm.pinned")}</span>
                  <span className="text-[10px] text-[var(--muted)]">
                    {pinnedChars}/{PINNED_MAX}
                  </span>
                </div>
                <textarea
                  className={`${inputCls} min-h-24 w-full font-mono leading-relaxed`}
                  value={pinnedValue}
                  onChange={(e) => setPinnedDraft(e.target.value)}
                />
                <div className="mt-1 flex items-center gap-2">
                  <Btn
                    variant="primary"
                    disabled={
                      saving ||
                      pinnedDraft === null ||
                      pinnedChars > PINNED_MAX
                    }
                    onClick={savePinned}
                    title={t("workspace.wm.pinned_note")}
                  >
                    {t("workspace.wm.save")}
                  </Btn>
                  <span className="text-[10px] text-[var(--muted)]">
                    {t("workspace.wm.pinned_note")}
                  </span>
                </div>
              </div>
              <div>
                <div className="mb-1 text-[var(--muted)]">🤖 {t("workspace.wm.brief")}</div>
                <pre className={preCls}>{wm.ai_brief_md || "（空）"}</pre>
                <p className="mt-1 text-[10px] text-[var(--muted)]">
                  {t("workspace.wm.brief_note")}
                </p>
              </div>
              <div className="flex flex-wrap gap-x-3 text-[var(--muted)]">
                <span>revision {wm.revision}</span>
                <span>updated {wm.updated_at?.slice(0, 19)}</span>
                {wmAt !== null && (
                  <span>
                    {t("workspace.wm.loaded_at", {
                      time: new Date(wmAt).toLocaleTimeString(),
                    })}
                  </span>
                )}
              </div>
              {notice && (
                <div className="rounded border border-[var(--warn-border)] bg-[var(--warn-bg)] px-2 py-1 text-[var(--warn-fg)]">
                  {notice}
                </div>
              )}
            </div>
          ) : (
            <div className="text-xs text-[var(--muted)]">{t("workspace.wm.loading")}</div>
          )}
        </Card>

        {/* 右列：轨迹 / 信念 / VFS */}
        <div className="space-y-4">
          <Card>
            <SectionHeader title={t("workspace.traces.title")} />
            <p className="mb-2 text-[10px] text-[var(--muted)]">
              {t("workspace.traces.hint")}
            </p>
            {traces && traces.length === 0 && (
              <p className="text-xs text-[var(--muted)]">{t("workspace.traces.none")}</p>
            )}
            <div className="flex flex-wrap gap-1.5">
              {(traces ?? []).map((s: any) => (
                <button
                  key={s.name}
                  title={s.name}
                  className={
                    "rounded-md border px-2 py-0.5 text-[11px] " +
                    (openTrace?.stream === s.name
                      ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent-fg)]"
                      : "border-[var(--border)] text-[var(--fg)]/85 hover:border-[var(--accent)]")
                  }
                  onClick={() => openTraceStream(s.name)}
                >
                  {/* 人读预览（计数·最近日期）：会话 id 对人无意义 */}
                  {s.preview ?? s.name}
                </button>
              ))}
            </div>
            {openTrace && (
              <pre className="mt-2 max-h-56 overflow-auto whitespace-pre-wrap rounded bg-[var(--code-bg)] p-2 text-[11px] text-[var(--fg)]/90">
                {openTrace.content}
              </pre>
            )}
          </Card>

          <Card>
            <SectionHeader title={t("workspace.beliefs.title")} />
            <p className="mb-2 text-[10px] text-[var(--muted)]">
              {t("workspace.beliefs.hint")}
            </p>
            {beliefs && beliefs.length === 0 && (
              <p className="text-xs text-[var(--muted)]">{t("workspace.beliefs.none")}</p>
            )}
            <div className="flex flex-wrap gap-1.5">
              {(beliefs ?? []).map((b: any) => (
                <button
                  key={b.name}
                  title={b.name.replace(/\.md$/, "")}
                  className={
                    "rounded-md border px-2 py-0.5 text-[11px] " +
                    (openBelief?.id === b.name.replace(/\.md$/, "")
                      ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent-fg)]"
                      : "border-[var(--border)] text-[var(--fg)]/85 hover:border-[var(--accent)]")
                  }
                  onClick={() => openBeliefFile(b.name)}
                >
                  {/* 人读预览（记忆 gist 摘录）：su_ id 对人无意义 */}
                  {b.preview ?? b.name.replace(/\.md$/, "")}
                </button>
              ))}
            </div>
            {openBelief && (
              <pre className="mt-2 max-h-56 overflow-auto whitespace-pre-wrap rounded bg-[var(--code-bg)] p-2 text-[11px] text-[var(--fg)]/90">
                {openBelief.content}
              </pre>
            )}
          </Card>

          <Card>
            <SectionHeader title={t("workspace.vfs")} />
            <div className="mb-2 flex flex-wrap gap-2">
              <input
                className={`w-56 font-mono ${inputCls}`}
                value={path}
                onChange={(e) => setPath(e.target.value)}
              />
              <select
                className={inputCls}
                value={lines}
                onChange={(e) => setLines(Number(e.target.value))}
              >
                {LINE_CHOICES.map((n) => (
                  <option key={n} value={n}>
                    {n} {t("workspace.lines")}
                  </option>
                ))}
              </select>
              <Btn onClick={() => cat()}>{t("workspace.open")}</Btn>
              <Btn onClick={() => ls()}>{t("workspace.ls")}</Btn>
            </div>
            <div className="mb-2 flex gap-2">
              <input
                className={`w-48 ${inputCls}`}
                placeholder={t("workspace.grep_placeholder")}
                value={grepQ}
                onChange={(e) => setGrepQ(e.target.value)}
              />
              <Btn onClick={grep}>{t("workspace.search")}</Btn>
            </div>
            {error && <div className="mb-2 text-xs text-[var(--danger-fg)]">{error}</div>}
            {file && (
              <pre className="max-h-72 overflow-auto whitespace-pre-wrap rounded bg-[var(--code-bg)] p-2 text-[11px] text-[var(--fg)]/90">
                {file.content}
              </pre>
            )}
            {entries && (
              <ul className="max-h-72 space-y-1 overflow-auto text-xs">
                {entries.map((e: any) => {
                  const full = `${path.replace(/\/$/, "")}/${e.name}`;
                  return (
                    <li key={full}>
                      <button
                        className="text-[var(--accent-fg)] hover:underline"
                        onClick={() => (e.kind === "dir" ? ls(full) : cat(full))}
                      >
                        {e.kind === "dir" ? "📁" : "📄"} {e.name}
                      </button>
                      {e.kind === "file" && (
                        <span className="ml-2 text-[var(--muted)]">{e.size}B</span>
                      )}
                    </li>
                  );
                })}
              </ul>
            )}
            {hits && (
              <ul className="max-h-72 space-y-1 overflow-auto text-xs">
                {hits.map((h: any, i: number) => (
                  <li key={i} className="text-[var(--fg)]">
                    <span className="text-[var(--muted)]">
                      {h.path}:{h.line}
                    </span>{" "}
                    {String(h.text ?? "").slice(0, 120)}
                  </li>
                ))}
                {hits.length === 0 && (
                  <li className="text-[var(--muted)]">（无命中）</li>
                )}
              </ul>
            )}
          </Card>
        </div>
      </div>
    </section>
  );
}