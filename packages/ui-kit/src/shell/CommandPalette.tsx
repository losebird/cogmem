import { useEffect, useMemo, useRef, useState, type ReactElement } from "react";
import { useI18n } from "../i18n";
import { Icon, type IconName } from "./icons";

export interface PaletteItem {
  id: string;
  label: string;
  icon: IconName;
  group: "pages" | "actions" | "memories" | "entities" | "policies";
  /// 行尾徽标（如检索命中「实体辅助 · X」归因）；缺省不渲染
  badge?: string;
  run: () => void;
}

/** 子序列模糊匹配；前缀/连续命中得分更高。返回 -1 表示不匹配。 */
export function fuzzyScore(query: string, text: string): number {
  const q = query.trim().toLowerCase();
  if (!q) return 0;
  const t = text.toLowerCase();
  const idx = t.indexOf(q);
  if (idx >= 0) return 1000 - idx * 2 - (t.length - q.length) * 0.1;
  let ti = 0;
  let first = -1;
  for (const ch of q) {
    const f = t.indexOf(ch, ti);
    if (f < 0) return -1;
    if (first < 0) first = f;
    ti = f + 1;
  }
  return 500 - first * 2;
}

export function CommandPalette({
  open,
  items,
  onClose,
  remote,
}: {
  open: boolean;
  items: PaletteItem[];
  onClose: () => void;
  /** 远端内容检索（记忆搜索）：输入 ≥2 字符防抖调用，返回跳转项+降级标记。 */
  remote?: (
    q: string,
    deep: boolean,
  ) => Promise<{ items: PaletteItem[]; degraded: boolean }>;
}): ReactElement | null {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const [sel, setSel] = useState(0);
  const [remoteItems, setRemoteItems] = useState<PaletteItem[]>([]);
  const [deep, setDeep] = useState(false);
  const [degraded, setDegraded] = useState(false);
  const listRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (open) {
      setQuery("");
      setSel(0);
      setRemoteItems([]);
    }
  }, [open]);

  // remote 由父组件每渲染重建：进 ref 避免 effect 身份抖动重置防抖
  const remoteRef = useRef(remote);
  remoteRef.current = remote;

  useEffect(() => {
    const fn = remoteRef.current;
    if (!open || !fn || query.trim().length < 2) {
      setRemoteItems([]);
      return;
    }
    let live = true;
    const id = window.setTimeout(() => {
      fn(query.trim(), deep)
        .then((r) => {
          if (live) {
            setRemoteItems(r.items);
            setDegraded(r.degraded);
          }
        })
        .catch(() => {
          if (live) {
            setRemoteItems([]);
            setDegraded(false);
          }
        });
    }, 250);
    return () => {
      live = false;
      window.clearTimeout(id);
    };
  }, [open, query, deep]);

  const matched = useMemo(() => {
    const scored = items
      .map((it) => ({ it, s: fuzzyScore(query, `${it.label} ${it.id}`) }))
      .filter((x) => x.s >= 0)
      .sort((a, b) => b.s - a.s);
    const pages = scored.filter((x) => x.it.group === "pages").map((x) => x.it);
    const actions = scored.filter((x) => x.it.group === "actions").map((x) => x.it);
    return { pages, actions };
  }, [items, query]);

  const entities = remoteItems.filter((x) => x.group === "entities");
  const policies = remoteItems.filter((x) => x.group === "policies");
  const memories = remoteItems.filter((x) => x.group === "memories");
  const flat = [...matched.pages, ...memories, ...entities, ...policies, ...matched.actions];

  useEffect(() => {
    listRef.current
      ?.querySelector(`[data-idx="${sel}"]`)
      ?.scrollIntoView({ block: "nearest" });
  }, [sel, flat]);

  if (!open) return null;

  const choose = (it: PaletteItem) => {
    onClose();
    it.run();
  };

  const row = (it: PaletteItem, idx: number) => (
    <button
      key={it.id}
      data-idx={idx}
      onClick={() => choose(it)}
      onMouseEnter={() => setSel(idx)}
      className={
        "flex w-full items-center gap-2.5 rounded-md px-2.5 py-1.5 text-left text-sm " +
        (sel === idx
          ? "bg-[var(--accent-soft)] text-[var(--accent-fg)]"
          : "text-[var(--fg)]/85 hover:bg-[var(--hover)]")
      }
    >
      <Icon name={it.icon} />
      <span className="truncate">{it.label}</span>
      {it.badge && (
        <span className="shrink-0 rounded border border-[var(--border)] px-1 text-[10px] text-[var(--muted)]">
          {it.badge}
        </span>
      )}
    </button>
  );

  let idx = -1;
  return (
    <div
      className="fixed inset-0 z-50 flex justify-center bg-black/45 pt-24"
      onClick={onClose}
    >
      <div
        className="flex max-h-[420px] w-[560px] max-w-[92vw] flex-col overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--panel)] shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <input
          autoFocus
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setSel(0);
          }}
          onKeyDown={(e) => {
            // IME 合成态：Enter/方向键归输入法（确认候选/选字），面板不响应
            if (e.nativeEvent.isComposing && e.key !== "Escape") return;
            if (e.key === "Escape") onClose();
            else if (e.key === "ArrowDown") {
              e.preventDefault();
              setSel((s) => Math.min(s + 1, flat.length - 1));
            } else if (e.key === "ArrowUp") {
              e.preventDefault();
              setSel((s) => Math.max(s - 1, 0));
            } else if (e.key === "Enter" && flat[sel]) {
              choose(flat[sel]);
            }
          }}
          placeholder={t("palette.placeholder")}
          className="border-b border-[var(--border)] bg-transparent px-4 py-3 text-sm text-[var(--fg)] outline-none placeholder:text-[var(--muted)]"
        />
        <div className="flex items-center gap-1 border-b border-[var(--border)] px-3 py-1">
          {(
            [
              [false, t("palette.mode.fast")],
              [true, t("palette.mode.deep")],
            ] as const
          ).map(([m, label]) => (
            <button
              key={String(m)}
              onClick={() => setDeep(m)}
              className={
                "px-2 py-0.5 text-[11px] " +
                (deep === m
                  ? "border-b border-[var(--accent)] font-semibold text-[var(--fg)]"
                  : "text-[var(--muted)] hover:text-[var(--fg)]")
              }
            >
              {label}
            </button>
          ))}
          {degraded && deep && (
            <span className="ml-auto text-[11px] text-[var(--warn-fg)]">
              {t("palette.deep.degraded")}
            </span>
          )}
        </div>
        <div ref={listRef} className="flex-1 overflow-auto p-2">
          {flat.length === 0 && (
            <div className="px-3 py-6 text-center text-sm text-[var(--muted)]">
              {t("palette.empty")}
            </div>
          )}
          {matched.pages.length > 0 && (
            <div className="px-2.5 pb-1 pt-1.5 text-[11px] font-medium uppercase tracking-wider text-[var(--muted)]">
              {t("palette.pages")}
            </div>
          )}
          {matched.pages.map((it) => row(it, ++idx))}
          {memories.length > 0 && (
            <div className="px-2.5 pb-1 pt-2 text-[11px] font-medium uppercase tracking-wider text-[var(--muted)]">
              {t("palette.memories")}
            </div>
          )}
          {memories.map((it) => row(it, ++idx))}
          {entities.length > 0 && (
            <div className="px-2.5 pb-1 pt-2 text-[11px] font-medium uppercase tracking-wider text-[var(--muted)]">
              {t("palette.entities")}
            </div>
          )}
          {entities.map((it) => row(it, ++idx))}
          {policies.length > 0 && (
            <div className="px-2.5 pb-1 pt-2 text-[11px] font-medium uppercase tracking-wider text-[var(--muted)]">
              {t("palette.policies")}
            </div>
          )}
          {policies.map((it) => row(it, ++idx))}
          {matched.actions.length > 0 && (
            <div className="px-2.5 pb-1 pt-2 text-[11px] font-medium uppercase tracking-wider text-[var(--muted)]">
              {t("palette.actions")}
            </div>
          )}
          {matched.actions.map((it) => row(it, ++idx))}
        </div>
        <div className="border-t border-[var(--border)] px-4 py-1.5 text-[11px] text-[var(--muted)]">
          {t("palette.hint")}
        </div>
      </div>
    </div>
  );
}