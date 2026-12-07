import { useState } from "react";
import { api, getWs, uuid, ApiError } from "../api";

/**
 * 模块 4 `DigestReviewPanel`（SPEC §5.1 四合一批量审阅）。
 * 当前后端已接通「提案审阅」（approve/reject + idempotency_key + 409 刷新）；
 * 「入档 / 矛盾三选一 / 低风险清理」等待对应后端增量（明示禁用，不假装可用）。
 */
export default function DigestReviewPanel() {
  const [digest, setDigest] = useState<any>(null);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [error, setError] = useState("");
  const [report, setReport] = useState<any>(null);

  const load = async () => {
    setError("");
    try {
      setDigest(await api.get(`/v1/digest?workspace_id=${encodeURIComponent(getWs())}`));
      setSelected(new Set());
    } catch (e: any) {
      setError(String(e.message ?? e));
    }
  };

  const batch = async (action: "approve" | "reject") => {
    setError("");
    const ids = [...selected];
    if (ids.length === 0) {
      setError("先勾选提案");
      return;
    }
    try {
      const r = await api.post("/v1/digest/batch", {
        workspace_id: getWs(),
        idempotency_key: uuid(),
        decisions: ids.map((id) => ({ proposal_id: id, action })),
      });
      setReport(r);
      await load();
    } catch (e: any) {
      if (e instanceof ApiError && e.status === 409) {
        setError("批量键冲突（409），已刷新队列");
        await load();
      } else {
        setError(String(e.message ?? e));
      }
    }
  };

  const toggle = (id: string) => {
    setSelected((s) => {
      const n = new Set(s);
      if (n.has(id)) n.delete(id);
      else n.add(id);
      return n;
    });
  };

  const proposals: any[] = digest?.pending_proposals ?? [];

  return (
    <section className="space-y-3">
      <div className="flex flex-wrap items-center gap-2">
        <button
          className="rounded-md bg-[#24466e] px-3 py-1 text-sm hover:bg-[#2d5788]"
          onClick={load}
        >
          加载审阅队列
        </button>
        <button
          className="rounded-md bg-[#2a4a2a] px-3 py-1 text-sm hover:bg-[#356035]"
          onClick={() => batch("approve")}
        >
          批量批准（{selected.size}）
        </button>
        <button
          className="rounded-md bg-[#5a2c2c] px-3 py-1 text-sm hover:bg-[#6e3a3a]"
          onClick={() => batch("reject")}
        >
          批量驳回
        </button>
        {error && <span className="text-sm text-[#c07070]">{error}</span>}
      </div>

      {digest && (
        <div className="flex flex-wrap gap-3 text-xs text-[#8b96a5]">
          <span>待审提案 {proposals.length}</span>
          <span>待裁决中断 {digest.pending_interventions}</span>
          <span>草稿记忆 {digest.draft_memories}</span>
          <span>待重验技能 {digest.skills_needs_reverify}</span>
        </div>
      )}

      {proposals.length > 0 && (
        <table className="w-full border-collapse text-sm">
          <thead>
            <tr className="border-b border-[#232a33] text-left text-xs text-[#7c8794]">
              <th className="px-2 py-1"></th>
              <th className="px-2 py-1">kind</th>
              <th className="px-2 py-1">理由 / 标题</th>
              <th className="px-2 py-1">置信度</th>
              <th className="px-2 py-1">时间</th>
            </tr>
          </thead>
          <tbody>
            {proposals.map((p) => (
              <tr key={p.id} className="border-b border-[#1a212b]">
                <td className="px-2 py-1">
                  <input
                    type="checkbox"
                    checked={selected.has(p.id)}
                    onChange={() => toggle(p.id)}
                  />
                </td>
                <td className="px-2 py-1 text-xs">
                  <span className="rounded bg-[#24466e] px-2 py-0.5">
                    {p.proposal_kind}
                  </span>
                </td>
                <td className="max-w-md truncate px-2 py-1 text-xs">
                  {p.reason || p.payload?.title || JSON.stringify(p.payload).slice(0, 80)}
                </td>
                <td className="px-2 py-1 text-xs text-[#7c8794]">
                  {Number(p.confidence).toFixed(2)}
                </td>
                <td className="px-2 py-1 text-xs text-[#7c8794]">
                  {p.created_at?.slice(0, 19)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}

      {report && (
        <pre className="overflow-auto rounded bg-[#0c1015] p-2 text-[11px]">
          {JSON.stringify(report, null, 2)}
        </pre>
      )}

      <div className="rounded-lg border border-[#232a33] bg-[#161c24] p-3 text-xs text-[#7c8794]">
        四合一中的「入档 / 矛盾三选一 / 低风险清理」尚未接后端
        （等待对应增量），当前面板覆盖提案审阅全链路
        （idempotency_key + 409 刷新）。
      </div>
    </section>
  );
}