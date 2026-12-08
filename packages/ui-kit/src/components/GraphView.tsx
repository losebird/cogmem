import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type MouseEvent as RMouseEvent,
  type ReactElement,
} from "react";
import { api, getWs } from "../api";
import { useI18n } from "../i18n";
import { Btn, Card, NotificationStrip, PageHeader, TabRow } from "../shell/ui";

/**
 * 知识图谱视图（P5）：2D canvas 总览（社区椭圆底色 + 节点类型着色 +
 * 悬停高亮邻接边 + 选中 dim 非邻接 focus/context），节点/边检查器 aside，
 * 子 tab：社区图谱 / 业务对象词表 / 跨系统实体消歧；
 * 动作：重算社区聚类 / 同步连接器结构。3D 留 P5b，不在此构建。
 */

interface GNode {
  id: string;
  unit_type: string;
  gist: string;
  community: number;
  importance: number;
  degree: number;
}
interface GEdge {
  source: string;
  target: string;
  family: string;
  kind: string;
  confidence: number;
}
interface Overview {
  nodes: GNode[];
  edges: GEdge[];
  communities: number;
  truncated: boolean;
}
interface EdgeRef {
  peer_id: string;
  peer_type: string;
  peer_gist: string;
  family: string;
  kind: string;
  confidence: number;
}
interface NodeDetail {
  node: GNode & {
    lifecycle_state: string;
    muted: boolean;
    confidence: number;
    created_at: string;
    updated_at: string;
  };
  outgoing: EdgeRef[];
  incoming: EdgeRef[];
}
interface ObjRow {
  id: string;
  system_id: string;
  name: string;
  display_name: string;
  aliases: string[];
  primary_key: string;
  schema_version: number;
  updated_at: string;
}
interface EntityRow {
  id: string;
  object_type: string;
  canonical_name: string;
  aliases: string[];
}
interface XrefRow {
  id: string;
  canonical_entity_id: string;
  system_id: string;
  object_id: string;
  external_pk: string;
  confidence: number;
  verified: boolean;
}

/** 节点类型着色（数据色，双主题共用）。 */
const TYPE_COLORS: Record<string, string> = {
  fact: "#3b82f6",
  preference: "#8b5cf6",
  decision: "#f59e0b",
  plan: "#10b981",
  learning: "#06b6d4",
  event: "#f43f5e",
  context: "#94a3b8",
  crystal: "#eab308",
};
const TYPE_FALLBACK = "#94a3b8";
const COMMUNITY_COLORS = [
  "#6366f1",
  "#0ea5e9",
  "#10b981",
  "#f59e0b",
  "#ef4444",
  "#8b5cf6",
  "#14b8a6",
  "#f97316",
  "#84cc16",
  "#ec4899",
];
const communityColor = (c: number) => COMMUNITY_COLORS[c % COMMUNITY_COLORS.length];

const nodeRadius = (n: GNode) => 3 + n.importance * 4;

interface Pos {
  x: number;
  y: number;
}

/** 确定性布局：社区质心排布 + 社区内黄金角螺旋；孤立节点外环。 */
function computeLayout(
  nodes: GNode[],
  w: number,
  h: number,
): { pos: Map<string, Pos>; boxes: { c: number; cx: number; cy: number; rx: number; ry: number }[] } {
  const pos = new Map<string, Pos>();
  const byComm = new Map<number, GNode[]>();
  const iso: GNode[] = [];
  for (const n of nodes) {
    if (n.community >= 0) {
      const a = byComm.get(n.community) ?? [];
      a.push(n);
      byComm.set(n.community, a);
    } else {
      iso.push(n);
    }
  }
  const comms = [...byComm.keys()].sort((a, b) => a - b);
  const cx = w / 2;
  const cy = h / 2;
  const ring = Math.min(w, h) * 0.33;
  const boxes: { c: number; cx: number; cy: number; rx: number; ry: number }[] = [];
  comms.forEach((c, i) => {
    const members = byComm.get(c)!;
    const ang = (2 * Math.PI * i) / comms.length - Math.PI / 2;
    const ccx = cx + (comms.length > 1 ? ring * Math.cos(ang) : 0);
    const ccy = cy + (comms.length > 1 ? ring * Math.sin(ang) * 0.8 : 0);
    const spread = 26 + 5 * Math.sqrt(members.length);
    let mrx = 10;
    let mry = 10;
    members.forEach((n, j) => {
      const a = j * 2.399963;
      const r = spread * Math.sqrt(j + 0.6);
      const p = { x: ccx + r * Math.cos(a), y: ccy + r * Math.sin(a) };
      pos.set(n.id, p);
      mrx = Math.max(mrx, Math.abs(p.x - ccx));
      mry = Math.max(mry, Math.abs(p.y - ccy));
    });
    boxes.push({ c, cx: ccx, cy: ccy, rx: mrx + 14, ry: mry + 14 });
  });
  iso.forEach((n, j) => {
    const ang = (2 * Math.PI * j) / Math.max(iso.length, 1);
    pos.set(n.id, {
      x: cx + (ring + 80) * Math.cos(ang),
      y: cy + (ring + 80) * Math.sin(ang) * 0.8,
    });
  });
  return { pos, boxes };
}

function distToSegment(px: number, py: number, a: Pos, b: Pos): number {
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  const len2 = dx * dx + dy * dy;
  if (len2 === 0) return Math.hypot(px - a.x, py - a.y);
  let t = ((px - a.x) * dx + (py - a.y) * dy) / len2;
  t = Math.max(0, Math.min(1, t));
  return Math.hypot(px - (a.x + t * dx), py - (a.y + t * dy));
}

export default function GraphView(): ReactElement {
  const { t } = useI18n();
  const [tab, setTab] = useState("community");
  const [ov, setOv] = useState<Overview | null>(null);
  const [notice, setNotice] = useState<{ tone: "neutral" | "warn" | "danger"; text: string } | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [edgeSel, setEdgeSel] = useState<GEdge | null>(null);
  const [hover, setHover] = useState<string | null>(null);
  const [detail, setDetail] = useState<NodeDetail | null>(null);
  const [objects, setObjects] = useState<ObjRow[] | null>(null);
  const [ents, setEnts] = useState<{ entities: EntityRow[]; xrefs: XrefRow[] } | null>(null);
  const [size, setSize] = useState({ w: 800, h: 520 });

  const wrapRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);

  const load = () => {
    api
      .get(`/v1/graph/overview?workspace_id=${encodeURIComponent(getWs())}`)
      .then((v) => {
        setOv({
          nodes: Array.isArray(v?.nodes) ? v.nodes : [],
          edges: Array.isArray(v?.edges) ? v.edges : [],
          communities: v?.communities ?? 0,
          truncated: Boolean(v?.truncated),
        });
      })
      .catch((e) =>
        setNotice({ tone: "danger", text: `${t("graph.load.fail")}: ${e.message ?? e}` }),
      );
  };
  useEffect(load, []);

  // 子 tab 数据按需加载
  useEffect(() => {
    if (tab === "objects" && objects === null) {
      api
        .get(`/v1/graph/objects?workspace_id=${encodeURIComponent(getWs())}`)
        .then((v) => setObjects(Array.isArray(v?.objects) ? v.objects : []))
        .catch(() => setObjects([]));
    }
    if (tab === "entities" && ents === null) {
      api
        .get(`/v1/graph/entities?workspace_id=${encodeURIComponent(getWs())}`)
        .then((v) =>
          setEnts({
            entities: Array.isArray(v?.entities) ? v.entities : [],
            xrefs: Array.isArray(v?.xrefs) ? v.xrefs : [],
          }),
        )
        .catch(() => setEnts({ entities: [], xrefs: [] }));
    }
  }, [tab, objects, ents]);

  // 容器尺寸 → canvas
  useEffect(() => {
    const el = wrapRef.current;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      setSize({ w: el.clientWidth, h: el.clientHeight });
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [tab]);

  // 节点详情（检查器）
  useEffect(() => {
    if (!selected) {
      setDetail(null);
      return;
    }
    api
      .get(
        `/v1/graph/node/${encodeURIComponent(selected)}?workspace_id=${encodeURIComponent(getWs())}`,
      )
      .then(setDetail)
      .catch(() => setDetail(null));
  }, [selected]);

  const layout = useMemo(
    () => computeLayout(ov?.nodes ?? [], size.w, size.h),
    [ov, size],
  );
  const nodeById = useMemo(() => {
    const m = new Map<string, GNode>();
    for (const n of ov?.nodes ?? []) m.set(n.id, n);
    return m;
  }, [ov]);
  const adj = useMemo(() => {
    const m = new Map<string, Set<string>>();
    for (const e of ov?.edges ?? []) {
      if (!m.has(e.source)) m.set(e.source, new Set());
      if (!m.has(e.target)) m.set(e.target, new Set());
      m.get(e.source)!.add(e.target);
      m.get(e.target)!.add(e.source);
    }
    return m;
  }, [ov]);

  // ── canvas 绘制 ─────────────────────────────────────────────────────
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || tab !== "community" || !ov) return;
    const dpr = window.devicePixelRatio || 1;
    canvas.width = size.w * dpr;
    canvas.height = size.h * dpr;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, size.w, size.h);

    const styles = getComputedStyle(document.documentElement);
    const muted = styles.getPropertyValue("--muted").trim() || "#8a8f98";
    const accent = styles.getPropertyValue("--accent").trim() || "#6366f1";
    const fg = styles.getPropertyValue("--fg").trim() || "#20242b";

    const active = selected ?? hover;
    const neigh = active ? (adj.get(active) ?? new Set<string>()) : null;
    const nodeDim = (id: string) =>
      active !== null && id !== active && !neigh!.has(id);

    // 社区椭圆底色
    for (const b of layout.boxes) {
      ctx.beginPath();
      ctx.ellipse(b.cx, b.cy, b.rx, b.ry, 0, 0, 2 * Math.PI);
      ctx.globalAlpha = 0.09;
      ctx.fillStyle = communityColor(b.c);
      ctx.fill();
      ctx.globalAlpha = 0.35;
      ctx.strokeStyle = communityColor(b.c);
      ctx.lineWidth = 1;
      ctx.stroke();
    }

    // 边
    ctx.lineWidth = 1;
    for (const e of ov.edges) {
      const a = layout.pos.get(e.source);
      const b = layout.pos.get(e.target);
      if (!a || !b) continue;
      const touches = active !== null && (e.source === active || e.target === active);
      ctx.globalAlpha = active === null ? 0.35 : touches ? 0.95 : 0.06;
      ctx.strokeStyle = touches ? accent : muted;
      ctx.lineWidth = touches ? 1.8 : 1;
      ctx.beginPath();
      ctx.moveTo(a.x, a.y);
      ctx.lineTo(b.x, b.y);
      ctx.stroke();
    }

    // 节点
    for (const n of ov.nodes) {
      const p = layout.pos.get(n.id);
      if (!p) continue;
      ctx.globalAlpha = nodeDim(n.id) ? 0.25 : 1;
      ctx.beginPath();
      ctx.arc(p.x, p.y, nodeRadius(n), 0, 2 * Math.PI);
      ctx.fillStyle = TYPE_COLORS[n.unit_type] ?? TYPE_FALLBACK;
      ctx.fill();
      if (n.id === hover || n.id === selected) {
        ctx.globalAlpha = 1;
        ctx.strokeStyle = n.id === selected ? accent : fg;
        ctx.lineWidth = 2;
        ctx.stroke();
      }
    }

    // 悬停标签
    if (hover && nodeById.has(hover)) {
      const p = layout.pos.get(hover)!;
      const n = nodeById.get(hover)!;
      ctx.globalAlpha = 1;
      ctx.font = "11px system-ui, sans-serif";
      const label = n.gist.length > 24 ? n.gist.slice(0, 24) + "…" : n.gist;
      const tw = ctx.measureText(label).width;
      ctx.fillStyle = fg;
      ctx.fillText(label, Math.min(p.x + 8, size.w - tw - 4), p.y - 8);
    }
    ctx.globalAlpha = 1;
  }, [ov, layout, size, hover, selected, adj, nodeById, tab]);

  // ── 鼠标交互 ────────────────────────────────────────────────────────
  const toLocal = (e: RMouseEvent): Pos => {
    const rect = canvasRef.current!.getBoundingClientRect();
    return { x: e.clientX - rect.left, y: e.clientY - rect.top };
  };

  const onMove = (e: RMouseEvent) => {
    if (!ov) return;
    const p = toLocal(e);
    let best: string | null = null;
    let bestD = 12;
    for (const n of ov.nodes) {
      const q = layout.pos.get(n.id);
      if (!q) continue;
      const d = Math.hypot(p.x - q.x, p.y - q.y);
      if (d < bestD) {
        bestD = d;
        best = n.id;
      }
    }
    setHover(best);
  };

  const onClick = (e: RMouseEvent) => {
    if (!ov) return;
    const p = toLocal(e);
    if (hover) {
      setSelected(hover);
      setEdgeSel(null);
      return;
    }
    // 边命中测试
    let hit: GEdge | null = null;
    let bestD = 5;
    for (const ed of ov.edges) {
      const a = layout.pos.get(ed.source);
      const b = layout.pos.get(ed.target);
      if (!a || !b) continue;
      const d = distToSegment(p.x, p.y, a, b);
      if (d < bestD) {
        bestD = d;
        hit = ed;
      }
    }
    if (hit) {
      setEdgeSel(hit);
      setSelected(null);
    } else {
      setSelected(null);
      setEdgeSel(null);
    }
  };

  const recompute = () => {
    api
      .post("/v1/graph/communities/recompute", { workspace_id: getWs() })
      .then((v) => {
        setNotice({
          tone: "neutral",
          text: t("graph.recompute.ok", { c: v?.communities ?? 0, n: v?.nodes ?? 0 }),
        });
        setSelected(null);
        setEdgeSel(null);
        load();
      })
      .catch((e) =>
        setNotice({ tone: "danger", text: `${t("graph.recompute.fail")}: ${e.message ?? e}` }),
      );
  };

  const syncConnectors = () => {
    api
      .post("/v1/graph/sync-connectors", { workspace_id: getWs() })
      .then((v) => {
        setNotice({
          tone: "neutral",
          text: t("graph.sync.ok", {
            s: (v?.systems ?? []).length,
            o: countObjects(v),
            e: v?.entities ?? 0,
            x: v?.xrefs ?? 0,
          }),
        });
      })
      .catch((e) =>
        setNotice({ tone: "danger", text: `${t("graph.sync.fail")}: ${e.message ?? e}` }),
      );
  };
  const countObjects = (v: any): number =>
    (v?.systems ?? []).reduce((acc: number, s: any) => acc + (s.objects ?? 0), 0);

  const communitySizes = useMemo(() => {
    const m = new Map<number, number>();
    for (const n of ov?.nodes ?? []) {
      if (n.community >= 0) m.set(n.community, (m.get(n.community) ?? 0) + 1);
    }
    return [...m.entries()].sort((a, b) => a[0] - b[0]);
  }, [ov]);

  const empty = ov !== null && ov.nodes.length === 0;

  return (
    <div className="flex h-full flex-col p-6">
      <PageHeader title={t("graph.page.title")} subtitle={t("graph.subtitle")} />

      <div className="mb-3 flex flex-wrap items-center gap-2">
        <TabRow
          label={t("nav.graph")}
          active={tab}
          onChange={(id) => setTab(id)}
          items={[
            { id: "community", label: t("graph.tab.community") },
            { id: "objects", label: t("graph.tab.objects") },
            { id: "entities", label: t("graph.tab.entities") },
          ]}
        />
        {ov && tab === "community" && (
          <span className="text-xs text-[var(--muted)]">
            {t("graph.stats", {
              n: ov.nodes.length,
              e: ov.edges.length,
              c: ov.communities,
            })}
          </span>
        )}
        <div className="ml-auto flex items-center gap-2">
          <Btn variant="secondary" onClick={syncConnectors}>
            {t("graph.action.sync")}
          </Btn>
          <Btn variant="primary" onClick={recompute}>
            {t("graph.action.recompute")}
          </Btn>
        </div>
      </div>

      {notice && (
        <div className="mb-3">
          <NotificationStrip tone={notice.tone}>{notice.text}</NotificationStrip>
        </div>
      )}

      {tab === "community" && (
        <div className="flex min-h-0 flex-1 gap-4">
          <div
            ref={wrapRef}
            className="relative min-w-0 flex-1 overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--panel)]"
          >
            {ov === null ? (
              <p className="p-4 text-sm text-[var(--muted)]">…</p>
            ) : empty ? (
              <div className="flex h-full flex-col items-center justify-center gap-1 text-center">
                <p className="text-sm font-medium">{t("graph.empty.title")}</p>
                <p className="text-xs text-[var(--muted)]">{t("graph.empty.desc")}</p>
              </div>
            ) : (
              <canvas
                ref={canvasRef}
                style={{ width: size.w, height: size.h, display: "block" }}
                onMouseMove={onMove}
                onMouseLeave={() => setHover(null)}
                onClick={onClick}
              />
            )}
            {ov && ov.truncated && (
              <div className="absolute left-3 top-3">
                <NotificationStrip tone="warn">
                  {t("graph.truncated", { n: ov.nodes.length })}
                </NotificationStrip>
              </div>
            )}
            {communitySizes.length > 0 && (
              <div className="absolute bottom-3 left-3 flex flex-wrap gap-1.5">
                {communitySizes.map(([c, n]) => (
                  <span
                    key={c}
                    className="flex items-center gap-1 rounded bg-[var(--hover)] px-1.5 py-0.5 text-[10px] text-[var(--muted)]"
                  >
                    <span
                      className="inline-block h-2 w-2 rounded-full"
                      style={{ background: communityColor(c) }}
                    />
                    {t("graph.community.n", { n: c })} · {n}
                  </span>
                ))}
              </div>
            )}
          </div>

          {(selected || edgeSel) && (
            <aside className="w-80 shrink-0 overflow-auto">
              <Card className="p-3">
                <div className="mb-2 flex items-center justify-between">
                  <h3 className="text-sm font-semibold">
                    {selected ? t("graph.inspector.node") : t("graph.inspector.edge")}
                  </h3>
                  <button
                    className="text-xs text-[var(--muted)] hover:text-[var(--fg)]"
                    onClick={() => {
                      setSelected(null);
                      setEdgeSel(null);
                    }}
                  >
                    {t("graph.inspector.close")}
                  </button>
                </div>
                {selected && detail && (
                  <div className="space-y-2 text-xs">
                    <p className="break-all font-medium text-[var(--fg)]">{detail.node.gist}</p>
                    <dl className="grid grid-cols-2 gap-x-2 gap-y-1 text-[var(--muted)]">
                      <dt>{t("graph.field.type")}</dt>
                      <dd className="text-[var(--fg)]">{detail.node.unit_type}</dd>
                      <dt>{t("graph.field.community")}</dt>
                      <dd className="text-[var(--fg)]">
                        {detail.node.community >= 0
                          ? t("graph.community.n", { n: detail.node.community })
                          : t("graph.community.unclustered")}
                      </dd>
                      <dt>{t("graph.field.importance")}</dt>
                      <dd className="text-[var(--fg)]">{detail.node.importance.toFixed(2)}</dd>
                      <dt>{t("graph.field.degree")}</dt>
                      <dd className="text-[var(--fg)]">{detail.node.degree}</dd>
                    </dl>
                    {(["outgoing", "incoming"] as const).map((dir) => (
                      <div key={dir}>
                        <p className="mb-1 font-medium text-[var(--fg)]">
                          {dir === "outgoing" ? t("graph.section.out") : t("graph.section.in")}{" "}
                          ({detail[dir].length})
                        </p>
                        <ul className="space-y-1">
                          {detail[dir].map((r) => (
                            <li key={r.peer_id + r.kind}>
                              <button
                                className="block w-full truncate rounded px-1 py-0.5 text-left hover:bg-[var(--hover)]"
                                onClick={() => setSelected(r.peer_id)}
                                title={`${r.peer_gist} · ${r.family}/${r.kind}`}
                              >
                                {r.kind} → {r.peer_gist || r.peer_id}
                              </button>
                            </li>
                          ))}
                        </ul>
                      </div>
                    ))}
                  </div>
                )}
                {selected && !detail && <p className="text-xs text-[var(--muted)]">…</p>}
                {edgeSel && (
                  <dl className="grid grid-cols-2 gap-x-2 gap-y-1 text-xs text-[var(--muted)]">
                    <dt>{t("graph.field.type")}</dt>
                    <dd className="text-[var(--fg)]">
                      {edgeSel.family} / {edgeSel.kind}
                    </dd>
                    <dt>{t("graph.edge.confidence")}</dt>
                    <dd className="text-[var(--fg)]">{edgeSel.confidence.toFixed(2)}</dd>
                    <dt>{edgeSel.source}</dt>
                    <dd className="truncate text-[var(--fg)]" title={nodeById.get(edgeSel.source)?.gist}>
                      {nodeById.get(edgeSel.source)?.gist || edgeSel.source}
                    </dd>
                    <dt>{edgeSel.target}</dt>
                    <dd className="truncate text-[var(--fg)]" title={nodeById.get(edgeSel.target)?.gist}>
                      {nodeById.get(edgeSel.target)?.gist || edgeSel.target}
                    </dd>
                  </dl>
                )}
              </Card>
            </aside>
          )}
        </div>
      )}

      {tab === "objects" && (
        <Card className="p-2">
          {objects === null ? (
            <p className="p-3 text-sm text-[var(--muted)]">…</p>
          ) : objects.length === 0 ? (
            <p className="p-3 text-sm text-[var(--muted)]">{t("graph.objects.empty")}</p>
          ) : (
            <table className="w-full text-left text-xs">
              <thead className="text-[var(--muted)]">
                <tr>
                  <th className="px-2 py-1.5 font-medium">{t("graph.col.object")}</th>
                  <th className="px-2 py-1.5 font-medium">{t("graph.col.system")}</th>
                  <th className="px-2 py-1.5 font-medium">{t("graph.col.aliases")}</th>
                  <th className="px-2 py-1.5 font-medium">{t("graph.col.key")}</th>
                  <th className="px-2 py-1.5 font-medium">{t("graph.col.version")}</th>
                  <th className="px-2 py-1.5 font-medium">{t("graph.col.updated")}</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-[var(--border)]">
                {objects.map((o) => (
                  <tr key={o.id}>
                    <td className="px-2 py-1.5 font-medium">{o.display_name || o.name}</td>
                    <td className="px-2 py-1.5 text-[var(--muted)]">{o.system_id}</td>
                    <td className="px-2 py-1.5 text-[var(--muted)]">
                      {o.aliases.join(", ") || "—"}
                    </td>
                    <td className="px-2 py-1.5 text-[var(--muted)]">{o.primary_key}</td>
                    <td className="px-2 py-1.5 text-[var(--muted)]">v{o.schema_version}</td>
                    <td className="px-2 py-1.5 text-[var(--muted)]">{o.updated_at}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </Card>
      )}

      {tab === "entities" && (
        <div className="space-y-4">
          <Card className="p-2">
            {ents === null ? (
              <p className="p-3 text-sm text-[var(--muted)]">…</p>
            ) : ents.entities.length === 0 ? (
              <p className="p-3 text-sm text-[var(--muted)]">{t("graph.entities.empty")}</p>
            ) : (
              <table className="w-full text-left text-xs">
                <thead className="text-[var(--muted)]">
                  <tr>
                    <th className="px-2 py-1.5 font-medium">{t("graph.col.entity")}</th>
                    <th className="px-2 py-1.5 font-medium">{t("graph.field.type")}</th>
                    <th className="px-2 py-1.5 font-medium">{t("graph.col.aliases")}</th>
                    <th className="px-2 py-1.5 font-medium">{t("graph.col.xrefs")}</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--border)]">
                  {ents.entities.map((e) => (
                    <tr key={e.id}>
                      <td className="px-2 py-1.5 font-medium">{e.canonical_name}</td>
                      <td className="px-2 py-1.5 text-[var(--muted)]">{e.object_type}</td>
                      <td className="px-2 py-1.5 text-[var(--muted)]">
                        {e.aliases.join(", ") || "—"}
                      </td>
                      <td className="px-2 py-1.5 text-[var(--muted)]">
                        {ents.xrefs.filter((x) => x.canonical_entity_id === e.id).length}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </Card>
          {ents && ents.xrefs.length > 0 && (
            <Card className="p-2">
              <table className="w-full text-left text-xs">
                <thead className="text-[var(--muted)]">
                  <tr>
                    <th className="px-2 py-1.5 font-medium">{t("graph.col.xref.system")}</th>
                    <th className="px-2 py-1.5 font-medium">{t("graph.col.xref.object")}</th>
                    <th className="px-2 py-1.5 font-medium">{t("graph.col.xref.pk")}</th>
                    <th className="px-2 py-1.5 font-medium">{t("graph.edge.confidence")}</th>
                    <th className="px-2 py-1.5 font-medium">{t("graph.col.verified")}</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--border)]">
                  {ents.xrefs.map((x) => (
                    <tr key={x.id}>
                      <td className="px-2 py-1.5 text-[var(--muted)]">{x.system_id}</td>
                      <td className="px-2 py-1.5 text-[var(--muted)]">{x.object_id}</td>
                      <td className="px-2 py-1.5 text-[var(--muted)]">{x.external_pk}</td>
                      <td className="px-2 py-1.5 text-[var(--muted)]">{x.confidence.toFixed(2)}</td>
                      <td className="px-2 py-1.5">
                        {x.verified ? (
                          <span className="rounded bg-[var(--success-bg)] px-1.5 py-0.5 text-[10px] text-[var(--success-fg)]">
                            {t("graph.col.verified")}
                          </span>
                        ) : (
                          "—"
                        )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </Card>
          )}
        </div>
      )}
    </div>
  );
}