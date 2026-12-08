import { useState } from "react";
import { api, getWs } from "../api";
import { useI18n } from "../i18n";
import { Btn, Card, PageHeader, SectionHeader } from "../shell/ui";

/**
 * 模块 5 `ExtendedMindWorkspace`（SPEC §5.1）：分节 today.md
 * （人工置顶区只读展示，AI 禁改）+ fs_cat 分页浏览器（行数 ≤200，
 * 内容一律作为纯文本渲染——React 文本插值天然转义，禁 raw HTML 防 XSS）。
 * P1b：重绘到设计令牌，行为不变。
 */
const LINE_CHOICES = [50, 100, 200];

const inputCls =
  "rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-xs text-[var(--fg)]";
const preCls =
  "max-h-40 overflow-auto whitespace-pre-wrap rounded bg-[var(--code-bg)] p-2 text-[var(--fg)]/90";

export default function ExtendedMindWorkspace() {
  const { t } = useI18n();
  const [wm, setWm] = useState<any>(null);
  const [path, setPath] = useState("/working/today.md");
  const [lines, setLines] = useState(200);
  const [file, setFile] = useState<any>(null);
  const [entries, setEntries] = useState<any[] | null>(null);
  const [grepQ, setGrepQ] = useState("");
  const [hits, setHits] = useState<any[] | null>(null);
  const [error, setError] = useState("");

  const loadWm = async () => {
    setError("");
    try {
      setWm(
        await api.get(
          `/v1/working-memory?workspace_id=${encodeURIComponent(getWs())}`,
        ),
      );
    } catch (e: any) {
      setError(String(e.message ?? e));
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
            `&workspace_id=${encodeURIComponent(getWs())}`,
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
      setEntries(
        await api.get(
          `/v1/fs/ls?path=${encodeURIComponent(target)}&workspace_id=${encodeURIComponent(getWs())}`,
        ),
      );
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
          `/v1/fs/grep?q=${encodeURIComponent(grepQ)}&workspace_id=${encodeURIComponent(getWs())}&limit=50`,
        ),
      );
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  return (
    <section className="space-y-4">
      <PageHeader title={t("nav.workspace")} subtitle={t("workspace.subtitle")} />

      {/* FX 七视图引导追加块：首跑（什么都没加载过）时说明数据来源与入口 */}
      {wm === null && file === null && entries === null && hits === null && (
        <Card>
          <SectionHeader title={t("workspace.guide.title")} />
          <p className="max-w-3xl text-xs leading-relaxed text-[var(--muted)]">
            {t("workspace.guide.body")}
          </p>
        </Card>
      )}

      <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
        <Card>
          <SectionHeader title="分节工作记忆 today.md" action={<Btn onClick={loadWm}>加载</Btn>} />
          {wm ? (
            <div className="space-y-2 text-xs">
              <div>
                <div className="mb-1 text-[var(--muted)]">
                  📌 人工置顶区（AI 禁改，只读展示）
                </div>
                <pre className={preCls}>{wm.human_pinned_md || "（空）"}</pre>
              </div>
              <div>
                <div className="mb-1 text-[var(--muted)]">🤖 AI 简报区</div>
                <pre className={preCls}>{wm.ai_brief_md || "（空）"}</pre>
              </div>
              <div className="text-[var(--muted)]">
                revision {wm.revision} · updated {wm.updated_at?.slice(0, 19)}
              </div>
            </div>
          ) : (
            <div className="text-xs text-[var(--muted)]">点「加载」读取分节内容</div>
          )}
        </Card>

        <Card>
          <SectionHeader title="VFS 浏览器" />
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
                  {n} 行
                </option>
              ))}
            </select>
            <Btn onClick={() => cat()}>打开</Btn>
            <Btn onClick={() => ls()}>列目录</Btn>
          </div>
          <div className="mb-2 flex gap-2">
            <input
              className={`w-48 ${inputCls}`}
              placeholder="grep 查询"
              value={grepQ}
              onChange={(e) => setGrepQ(e.target.value)}
            />
            <Btn onClick={grep}>搜索</Btn>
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
    </section>
  );
}