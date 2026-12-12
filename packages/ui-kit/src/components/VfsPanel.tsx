import { useEffect, useState, type ReactElement } from "react";
import { api, getWs } from "../api";
import { useI18n } from "../i18n";
import { Card, SectionHeader } from "../shell/ui";

const PATHS = ["/working", "/traces", "/beliefs", "/entities", "/skills"] as const;
const PAGE_LINES = 40;

/** VFS 透视：目录列表（人读预览）+ 点开读预览（行窗口）。记忆金库子 tab 复用。 */
export default function VfsPanel(): ReactElement {
  const { t } = useI18n();
  const [path, setPath] = useState<string>("/working");
  const [entries, setEntries] = useState<any[] | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [content, setContent] = useState("");
  const [offset, setOffset] = useState(0);

  useEffect(() => {
    setOpen(null);
    api
      .get(
        `/v1/fs/ls?path=${encodeURIComponent(path)}&workspace_id=${encodeURIComponent(getWs())}`,
      )
      .then((v: any) => setEntries(Array.isArray(v?.entries) ? v.entries : []))
      .catch(() => setEntries([]));
  }, [path]);

  const fetchCat = (p: string, off: number) => {
    api
      .get(
        `/v1/fs/cat?path=${encodeURIComponent(p)}&lines=${PAGE_LINES}&offset=${off}&workspace_id=${encodeURIComponent(getWs())}`,
      )
      .then((v: any) => setContent(String(v?.content ?? "")))
      .catch((e: any) => setContent(String(e.message ?? e)));
  };

  const openFile = (name: string) => {
    const p = path === "/" ? `/${name}` : `${path}/${name}`;
    setOpen(p);
    setOffset(0);
    fetchCat(p, 0);
  };

  // C20 分页：内容带分页截断标记时才出现翻页条
  const truncated = content.includes("[truncated at page line");
  const gotoPage = (off: number) => {
    setOffset(off);
    if (open) fetchCat(open, off);
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3">
      <div className="flex gap-1">
        {PATHS.map((p) => (
          <button
            key={p}
            onClick={() => setPath(p)}
            className={
              "px-2.5 py-1 font-mono text-xs " +
              (path === p
                ? "border-b-2 border-[var(--accent)] font-semibold text-[var(--fg)]"
                : "text-[var(--muted)] hover:text-[var(--fg)]")
            }
          >
            {p}
          </button>
        ))}
      </div>
      <Card className="flex min-h-0 flex-1 flex-col gap-1 overflow-auto">
        {entries === null ? (
          <p className="text-xs text-[var(--muted)]">…</p>
        ) : entries.length === 0 ? (
          <p className="text-xs text-[var(--muted)]">{t("vfs.empty")}</p>
        ) : (
          entries.map((e: any) => (
            <button
              key={e.name}
              onClick={() => e.kind === "file" && openFile(e.name)}
              className="flex items-baseline gap-2 rounded px-2 py-1 text-left text-xs hover:bg-[var(--hover)]"
            >
              <span className="font-mono text-[var(--muted)]">
                {e.kind === "dir" ? "▸" : "·"}
              </span>
              <span className="min-w-0 flex-1 truncate">{e.preview ?? e.name}</span>
            </button>
          ))
        )}
      </Card>
      {open && (
        <Card className="max-h-56 overflow-auto">
          <SectionHeader title={open} />
          <pre className="whitespace-pre-wrap font-mono text-[11px] leading-5 text-[var(--fg)]/90">
            {content}
          </pre>
          {truncated && (
            <div className="flex gap-2 border-t border-[var(--border)] pt-1 text-xs">
              <button
                disabled={offset === 0}
                onClick={() => gotoPage(Math.max(0, offset - PAGE_LINES))}
                className="text-[var(--accent-fg)] hover:underline disabled:opacity-40"
              >
                {t("memories.page.prev")}
              </button>
              <button
                onClick={() => gotoPage(offset + PAGE_LINES)}
                className="text-[var(--accent-fg)] hover:underline"
              >
                {t("memories.page.next")}
              </button>
            </div>
          )}
        </Card>
      )}
    </div>
  );
}