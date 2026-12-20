# ADR-0008: Validity windows / TTL versus Iron Law 2 / 有效窗口与铁律 2

- Status / 状态: **Proposed** — needs a human decision / 需人工拍板
- Date / 日期: 2026-12-20
- Deciders / 决策人: project owner (pending)

## Context / 背景
EN: Iron Law 2 says semantic memory is never forgotten by time; it can only be superseded via `EVOLVES`. Roadmap item M3.5-02 (temporal and update semantics) and M3.5-06 (quality governance: TTL/archive) pull the other way: users want facts with a validity window (for example "address valid until 2027-03") and want stale records archived. Item-level validity windows exist only in a proposal document today. `[VERIFY]`

中文：铁律 2 规定语义记忆不因时间被遗忘，只能经 `EVOLVES` 被取代。路线图 M3.5-02（时间与更新语义）与 M3.5-06（质量治理：TTL/归档）与之方向相反：用户希望事实带有效窗口（如「地址有效至 2027-03」）并归档陈旧记录。条目级有效窗口目前仅存在于提案文档。`[VERIFY]`

## Options / 选项
EN:
- **A.** Validity window is metadata that changes *ranking and recall filters*, never deletes; on expiry the record is marked `superseded-by-time` and remains queryable. Iron Law 2 is kept literally.
- **B.** Amend Iron Law 2: semantic memory may be *archived* (not erased) after an explicit window; archive is reversible.
- **C.** Do not build windows; hosts use `EVOLVES` only.

中文：
- **A.** 有效窗口只是元数据，影响*排序与召回过滤*，不删除；过期后标记为 `superseded-by-time`，仍可查询。字面保持铁律 2。
- **B.** 修订铁律 2：语义记忆在显式窗口后可被*归档*（非擦除），归档可逆。
- **C.** 不做窗口；宿主只用 `EVOLVES`。

## Recommendation / 建议
EN: A. It satisfies the user need without touching the law. Decide before any M3.5-02 / M3.5-06 work starts.
中文：建议 A：满足需求且不触碰铁律。须在 M3.5-02 / M3.5-06 开工前决定。

## Consequences / 影响
EN: Until accepted, agents must not implement TTL, expiry or archive of semantic memory.
中文：接受前，agent 不得实现语义记忆的 TTL、过期或归档。
