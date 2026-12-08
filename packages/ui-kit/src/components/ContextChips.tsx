import { useEffect, useRef, useState } from "react";
import { api, getWs } from "../api";
import { useI18n } from "../i18n";
import { Icon } from "../shell/icons";
import { Btn, Card, PageHeader, SectionHeader } from "../shell/ui";
import { viewCache } from "../viewCache";

/**
 * 模块 1 `ContextChips`（SPEC §5.1）→ FX2 原型对齐：
 * 用途自明（内容与消费方常显说明）+「组装上下文」即时预览组装结果
 * （来源摘要 / 制度锁定 chips / 记忆 chips / 实体锚点 / 围栏），
 * 不再是裸计数。归因标签（match_reason / trust_tier / via_bridge）、
 * [TRUSTED_POLICY] 锁定不可剔除、每条记忆「本轮跳过」（本地）与
 * 「不再召回 /mute」（API）保持不变。
 *
 * 缓存：最近一次组装按 `context:{ws}` 存模块级缓存，重进视图即时还原。
 */
interface CachedPack {
  pack: any;
  query: string;
}

export default function ContextChips() {
  const { t } = useI18n();
  const ws = getWs();
  const cacheKey = `context:${ws}`;
  const lockedTitle = t("chips.locked.title");

  const cached = viewCache.get<CachedPack>(cacheKey);
  const [query, setQuery] = useState(cached?.data.query ?? "");
  const [pack, setPack] = useState<any>(cached?.data.pack ?? null);
  const [packAt, setPackAt] = useState<number | null>(cached?.at ?? null);
  const [assembling, setAssembling] = useState(false);
  const [skipped, setSkipped] = useState<Set<string>>(new Set());
  const [error, setError] = useState("");
  // 首访自动组装一次（缓存命中则跳过）：让本页打开即展示包的样貌
  const autoDone = useRef(cached !== null);

  const assemble = async (q: string) => {
    setAssembling(true);
    setError("");
    try {
      const p = await api.post("/v1/cognition/context-pack", {
        workspace_id: ws,
        query: q || null,
      });
      setPack(p);
      setPackAt(Date.now());
      setSkipped(new Set());
      viewCache.set(cacheKey, { pack: p, query: q } satisfies CachedPack);
    } catch (e: any) {
      setError(String(e.message ?? e));
    } finally {
      setAssembling(false);
    }
  };

  useEffect(() => {
    if (!autoDone.current) {
      autoDone.current = true;
      assemble(query);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const mute = async (id: string) => {
    try {
      await api.post(`/v1/memories/${encodeURIComponent(id)}/mute`, {
        workspace_id: ws,
        mute: true,
      });
      setPack((p: any) => {
        const next = p
          ? { ...p, memories: p.memories.filter((m: any) => m.id !== id) }
          : p;
        if (next) viewCache.set(cacheKey, { pack: next, query } satisfies CachedPack);
        return next;
      });
    } catch (e: any) {
      setError(`静音失败: ${e.message ?? e}`);
    }
  };

  const memories: any[] = (pack?.memories ?? []).filter(
    (m: any) => !skipped.has(m.id),
  );

  return (
    <section className="space-y-4">
      <PageHeader title={t("nav.context")} subtitle={t("context.subtitle")} />

      {/* FX2 原型对齐追加块：用途常显说明（内容与消费方），替代首跑引导 */}
      <Card>
        <SectionHeader title={t("context.anatomy.title")} />
        <p className="max-w-3xl text-xs leading-relaxed text-[var(--muted)]">
          {t("context.anatomy.body")}
        </p>
      </Card>

      <div className="flex gap-2">
        <input
          className="w-64 rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-sm text-[var(--fg)]"
          placeholder={t("context.query.placeholder")}
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") assemble(query);
          }}
        />
        <Btn variant="primary" disabled={assembling} onClick={() => assemble(query)}>
          {assembling ? t("context.assembling") : t("context.assemble")}
        </Btn>
        {error && <span className="text-sm text-[var(--danger-fg)]">{error}</span>}
      </div>

      {pack && (
        <>
          {/* FX2 追加块：本次组装的来源摘要（替代原底部裸计数行） */}
          <Card>
            <SectionHeader title={t("context.sources.title")} />
            <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-[var(--muted)]">
              <span>
                {query
                  ? `${t("context.sources.query")}: ${query}`
                  : t("context.sources.query_none")}
              </span>
              <span>
                {t("context.sources.counts", {
                  p: (pack.policies ?? []).length,
                  m: (pack.memories ?? []).length,
                  e: (pack.entities ?? []).length,
                })}
              </span>
              {packAt !== null && (
                <span>
                  {t("context.sources.at", {
                    time: new Date(packAt).toLocaleTimeString(),
                  })}
                </span>
              )}
            </div>
          </Card>

          <div className="rounded-xl border border-[var(--border)] bg-[var(--panel)] p-4">
            <h2 className="mb-2 text-sm font-semibold text-[var(--accent-fg)]">
              {t("context.policies.title")}
            </h2>
            <div className="flex flex-wrap gap-2">
              {(pack.policies ?? []).map((p: any) => (
                <span
                  key={p.policy_id}
                  className={`rounded-full px-3 py-1 text-xs ${
                    p.locked
                      ? "border border-[var(--danger-border)] bg-[var(--danger-bg)] text-[var(--danger-fg)]"
                      : "bg-[var(--accent-soft)] text-[var(--accent-fg)]"
                  }`}
                  title={`${p.rule_text}\n${p.doc_uri}${p.locked ? `\n${lockedTitle}` : ""}`}
                >
                  {p.locked && (
                    <span className="mr-1 inline-flex translate-y-[2px]">
                      <Icon name="lock" size={11} />
                    </span>
                  )}
                  {p.locked && "[TRUSTED_POLICY] "}
                  {p.scope_tier}/{p.effect} · {p.title}
                </span>
              ))}
              {(pack.policies ?? []).length === 0 && (
                <span className="text-xs text-[var(--muted)]">
                  {t("context.policies.none")}
                </span>
              )}
            </div>
          </div>

          <div className="rounded-xl border border-[var(--border)] bg-[var(--panel)] p-4">
            <h2 className="mb-2 text-sm font-semibold text-[var(--accent-fg)]">
              {t("context.memories.title", { n: memories.length })}
            </h2>
            <div className="space-y-2">
              {memories.map((m: any) => (
                <div
                  key={m.id}
                  className="flex flex-wrap items-center gap-2 rounded-md border border-[var(--border)] bg-[var(--bg)] px-3 py-2"
                >
                  <span className="text-xs text-[var(--fg)]">{m.snippet}</span>
                  <span className="rounded bg-[var(--accent-soft)] px-2 py-0.5 text-[10px] text-[var(--accent-fg)]">
                    {m.match_reason}
                  </span>
                  <span
                    className={`rounded px-2 py-0.5 text-[10px] ${
                      m.trust_tier === "untrusted_corpus"
                        ? "bg-[var(--warn-bg)] text-[var(--warn-fg)]"
                        : "bg-[var(--success-bg)] text-[var(--success-fg)]"
                    }`}
                    title="外部摄取语料强制不可信（防指令注入）"
                  >
                    {m.trust_tier}
                  </span>
                  {m.via_bridge && (
                    <span className="rounded border border-[var(--accent)] px-2 py-0.5 text-[10px] text-[var(--accent-fg)]">
                      桥接自 {m.via_bridge}
                    </span>
                  )}
                  <span className="ml-auto flex gap-1">
                    <button
                      className="rounded bg-[var(--hover)] px-2 py-0.5 text-[10px] text-[var(--fg)]/80 hover:text-[var(--fg)]"
                      onClick={() => setSkipped((s) => new Set(s).add(m.id))}
                      title="仅本轮不注入（宿主侧行为）"
                    >
                      本轮跳过
                    </button>
                    {m.kind === "semantic" && (
                      <button
                        className="rounded border border-[var(--danger-border)] bg-[var(--danger-bg)] px-2 py-0.5 text-[10px] text-[var(--danger-fg)] hover:opacity-90"
                        onClick={() => mute(m.id)}
                        title="不再召回（可逆静音）"
                      >
                        不再召回
                      </button>
                    )}
                  </span>
                </div>
              ))}
              {memories.length === 0 && (
                <span className="text-xs text-[var(--muted)]">
                  {t("context.memories.none")}
                </span>
              )}
            </div>
          </div>

          {/* FX2 追加块：实体锚点从裸计数升级为 chips */}
          <div className="rounded-xl border border-[var(--border)] bg-[var(--panel)] p-4">
            <h2 className="mb-2 text-sm font-semibold text-[var(--accent-fg)]">
              {t("context.entities.title")}
            </h2>
            <div className="flex flex-wrap gap-2">
              {(pack.entities ?? []).map((e: any) => (
                <span
                  key={e.canonical_entity_id}
                  className="rounded-full bg-[var(--accent-soft)] px-3 py-1 text-xs text-[var(--accent-fg)]"
                  title={`${e.object_type} · ${e.canonical_entity_id}`}
                >
                  {e.canonical_name}
                  <span className="ml-1 text-[10px] opacity-70">
                    {t("context.entities.xrefs", {
                      n: (e.xrefs ?? []).length,
                    })}
                  </span>
                </span>
              ))}
              {(pack.entities ?? []).length === 0 && (
                <span className="text-xs text-[var(--muted)]">
                  {t("context.entities.none")}
                </span>
              )}
            </div>
          </div>

          <div className="text-xs text-[var(--muted)]">
            {t("context.fence", {
              bytes: pack.fence?.read_budget_bytes ?? "—",
              max: pack.fence?.max_memories ?? "—",
              locked: String(pack.fence?.trusted_policy_locked ?? false),
            })}
          </div>
        </>
      )}
    </section>
  );
}