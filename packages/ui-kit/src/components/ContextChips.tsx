import { useState } from "react";
import { api, getWs } from "../api";
import { useI18n } from "../i18n";
import { Icon } from "../shell/icons";
import { Card, PageHeader, SectionHeader } from "../shell/ui";

/**
 * 模块 1 `ContextChips`（SPEC §5.1）：
 * 归因标签（match_reason / trust_tier / via_bridge）、[TRUSTED_POLICY]
 * 锁定不可剔除、每条记忆「本轮跳过」（本地）与「不再召回 /mute」（API）。
 * P1b：重绘到设计令牌，行为不变。
 */
export default function ContextChips() {
  const { t } = useI18n();
  const lockedTitle = t("chips.locked.title");
  const [query, setQuery] = useState("");
  const [pack, setPack] = useState<any>(null);
  const [skipped, setSkipped] = useState<Set<string>>(new Set());
  const [error, setError] = useState("");

  const assemble = async () => {
    setError("");
    try {
      const p = await api.post("/v1/cognition/context-pack", {
        workspace_id: getWs(),
        query: query || null,
      });
      setPack(p);
      setSkipped(new Set());
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  const mute = async (id: string) => {
    try {
      await api.post(`/v1/memories/${encodeURIComponent(id)}/mute`, {
        workspace_id: getWs(),
        mute: true,
      });
      setPack((p: any) =>
        p ? { ...p, memories: p.memories.filter((m: any) => m.id !== id) } : p,
      );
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
      <div className="flex gap-2">
        <input
          className="w-64 rounded-md border border-[var(--border)] bg-[var(--input-bg)] px-2 py-1 text-sm text-[var(--fg)]"
          placeholder="查询词（FTS5 词元）"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        <button
          className="rounded-md bg-[var(--accent)] px-3 py-1 text-sm text-white hover:opacity-90"
          onClick={assemble}
        >
          组装上下文
        </button>
        {error && <span className="text-sm text-[var(--danger-fg)]">{error}</span>}
      </div>

      {/* FX 七视图引导追加块：首跑（未组装过）时说明此面用途与数据来源 */}
      {!pack && (
        <Card>
          <SectionHeader title={t("context.guide.title")} />
          <p className="max-w-3xl text-xs leading-relaxed text-[var(--muted)]">
            {t("context.guide.body")}
          </p>
        </Card>
      )}

      {pack && (
        <>
          <div className="rounded-xl border border-[var(--border)] bg-[var(--panel)] p-4">
            <h2 className="mb-2 text-sm font-semibold text-[var(--accent-fg)]">
              制度注入（100% 全量，company 级锁定不可剔除）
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
                <span className="text-xs text-[var(--muted)]">（无 active 制度）</span>
              )}
            </div>
          </div>

          <div className="rounded-xl border border-[var(--border)] bg-[var(--panel)] p-4">
            <h2 className="mb-2 text-sm font-semibold text-[var(--accent-fg)]">
              记忆胶囊（{memories.length} 条命中）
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
                      onClick={() =>
                        setSkipped((s) => new Set(s).add(m.id))
                      }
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
                <span className="text-xs text-[var(--muted)]">（无记忆命中）</span>
              )}
            </div>
          </div>

          <div className="text-xs text-[var(--muted)]">
            围栏：read_budget {pack.fence?.read_budget_bytes}B · max_memories{" "}
            {pack.fence?.max_memories} · trusted_policy_locked{" "}
            {String(pack.fence?.trusted_policy_locked)} · 实体锚点{" "}
            {(pack.entities ?? []).length} 个
          </div>
        </>
      )}
    </section>
  );
}