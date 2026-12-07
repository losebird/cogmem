import { useState } from "react";
import { api, getWs } from "../api";

/**
 * 模块 5 `ExtendedMindWorkspace`（SPEC §5.1）：分节 today.md
 * （人工置顶区只读展示，AI 禁改）+ fs_cat 分页浏览器（行数 ≤200，
 * 内容一律作为纯文本渲染——React 文本插值天然转义，禁 raw HTML 防 XSS）。
 */
const LINE_CHOICES = [50, 100, 200];

export default function ExtendedMindWorkspace() {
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
    <section className="grid grid-cols-1 gap-3 lg:grid-cols-2">
      <div className="rounded-lg border border-[#232a33] bg-[#161c24] p-3">
        <div className="mb-2 flex items-center gap-2">
          <h2 className="text-sm text-[#8fb4e3]">分节工作记忆 today.md</h2>
          <button
            className="rounded bg-[#24466e] px-2 py-0.5 text-xs hover:bg-[#2d5788]"
            onClick={loadWm}
          >
            加载
          </button>
        </div>
        {wm ? (
          <div className="space-y-2 text-xs">
            <div>
              <div className="mb-1 text-[#7c8794]">
                📌 人工置顶区（AI 禁改，只读展示）
              </div>
              <pre className="max-h-40 overflow-auto rounded bg-[#0c1015] p-2 whitespace-pre-wrap">
                {wm.human_pinned_md || "（空）"}
              </pre>
            </div>
            <div>
              <div className="mb-1 text-[#7c8794]">🤖 AI 简报区</div>
              <pre className="max-h-40 overflow-auto rounded bg-[#0c1015] p-2 whitespace-pre-wrap">
                {wm.ai_brief_md || "（空）"}
              </pre>
            </div>
            <div className="text-[#7c8794]">
              revision {wm.revision} · updated {wm.updated_at?.slice(0, 19)}
            </div>
          </div>
        ) : (
          <div className="text-xs text-[#7c8794]">点「加载」读取分节内容</div>
        )}
      </div>

      <div className="rounded-lg border border-[#232a33] bg-[#161c24] p-3">
        <h2 className="mb-2 text-sm text-[#8fb4e3]">VFS 浏览器</h2>
        <div className="mb-2 flex flex-wrap gap-2">
          <input
            className="w-56 rounded-md border border-[#2c3641] bg-[#1a212b] px-2 py-1 font-mono text-xs"
            value={path}
            onChange={(e) => setPath(e.target.value)}
          />
          <select
            className="rounded-md border border-[#2c3641] bg-[#1a212b] px-1 py-1 text-xs"
            value={lines}
            onChange={(e) => setLines(Number(e.target.value))}
          >
            {LINE_CHOICES.map((n) => (
              <option key={n} value={n}>
                {n} 行
              </option>
            ))}
          </select>
          <button
            className="rounded bg-[#24466e] px-2 py-0.5 text-xs hover:bg-[#2d5788]"
            onClick={() => cat()}
          >
            打开
          </button>
          <button
            className="rounded bg-[#2c3641] px-2 py-0.5 text-xs hover:bg-[#3a4652]"
            onClick={() => ls()}
          >
            列目录
          </button>
        </div>
        <div className="mb-2 flex gap-2">
          <input
            className="w-48 rounded-md border border-[#2c3641] bg-[#1a212b] px-2 py-1 text-xs"
            placeholder="grep 查询"
            value={grepQ}
            onChange={(e) => setGrepQ(e.target.value)}
          />
          <button
            className="rounded bg-[#2c3641] px-2 py-0.5 text-xs hover:bg-[#3a4652]"
            onClick={grep}
          >
            搜索
          </button>
        </div>
        {error && <div className="mb-2 text-xs text-[#c07070]">{error}</div>}
        {file && (
          <pre className="max-h-72 overflow-auto rounded bg-[#0c1015] p-2 text-[11px] whitespace-pre-wrap">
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
                    className="text-[#8fb4e3] hover:underline"
                    onClick={() => (e.kind === "dir" ? ls(full) : cat(full))}
                  >
                    {e.kind === "dir" ? "📁" : "📄"} {e.name}
                  </button>
                  {e.kind === "file" && (
                    <span className="ml-2 text-[#7c8794]">{e.size}B</span>
                  )}
                </li>
              );
            })}
          </ul>
        )}
        {hits && (
          <ul className="max-h-72 space-y-1 overflow-auto text-xs">
            {hits.map((h: any, i: number) => (
              <li key={i} className="text-[#d7dee8]">
                <span className="text-[#7c8794]">
                  {h.path}:{h.line}
                </span>{" "}
                {String(h.text ?? "").slice(0, 120)}
              </li>
            ))}
            {hits.length === 0 && (
              <li className="text-[#7c8794]">（无命中）</li>
            )}
          </ul>
        )}
      </div>
    </section>
  );
}