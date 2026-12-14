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
import { unitTypeLabel } from "../i18n/tokens";
import { Btn, Card, NotificationStrip, PageHeader, TabRow } from "../shell/ui";
import { bounds, convexHull, createForceSim, type ForceNode, type ForceSim } from "./graphForce";
import Graph3D from "./graph3d";

/**
 * 知识图谱视图（P5 重设计）：确定性力导向布局（graphForce.ts，分帧收敛不阻塞），
 * 节点大小=重要度/连接数、类型着色、社区凸包底色、confidence 加权曲线边、
 * 缩放分级标签、悬停/选中 focus+context 邻接高亮、图例与缩放控件；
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
/** 边分组（过滤开关口径）：unit-unit 链/语义边、unit→entity 锚定边、entity↔entity 关系边。 */
function edgeGroup(e: GEdge): "chain" | "anchor" | "rel" {
  if (e.family === "ontology_anchor") return e.kind === "mentions" ? "anchor" : "rel";
  return "chain";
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
  fields?: string;
}
interface EntityRow {
  id: string;
  object_type: string;
  canonical_name: string;
  aliases: string[];
  /// 实体间关系边计数（/v1/graph/entities 返回；旧 daemon 缺省 undefined → 显 0）
  relation_count?: number;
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
  entity: "#f97316",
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

const clamp = (v: number, lo: number, hi: number) => (v < lo ? lo : v > hi ? hi : v);

/** fit-to-view：世界包围盒 → 屏幕变换（k 钳制，小图不至于把节点撑爆）。 */
function fitTransform(
  b: { minX: number; minY: number; maxX: number; maxY: number },
  size: { w: number; h: number },
): { k: number; x: number; y: number } {
  const extentW = Math.max(b.maxX - b.minX, 1);
  const extentH = Math.max(b.maxY - b.minY, 1);
  const pad = 52;
  let k = Math.min((size.w - pad * 2) / extentW, (size.h - pad * 2) / extentH);
  k = clamp(k, 0.25, 2.2);
  const cx = (b.minX + b.maxX) / 2;
  const cy = (b.minY + b.maxY) / 2;
  return { k, x: size.w / 2 - cx * k, y: size.h / 2 - cy * k };
}

function distToSegment(px: number, py: number, a: { x: number; y: number }, b: { x: number; y: number }): number {
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  const len2 = dx * dx + dy * dy;
  if (len2 === 0) return Math.hypot(px - a.x, py - a.y);
  let t = ((px - a.x) * dx + (py - a.y) * dy) / len2;
  t = Math.max(0, Math.min(1, t));
  return Math.hypot(px - (a.x + t * dx), py - (a.y + t * dy));
}

function roundRectPath(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, r: number): void {
  ctx.beginPath();
  ctx.moveTo(x + r, y);
  ctx.arcTo(x + w, y, x + w, y + h, r);
  ctx.arcTo(x + w, y + h, x, y + h, r);
  ctx.arcTo(x, y + h, x, y, r);
  ctx.arcTo(x, y, x + w, y, r);
  ctx.closePath();
}

/** 社区凸包底色：≥3 点用平滑凸包，1-2 点退化为圆/椭圆。 */
function drawCommunityHull(ctx: CanvasRenderingContext2D, members: ForceNode[], color: string, alpha: number): void {
  if (members.length === 0) return;
  ctx.fillStyle = color;
  ctx.strokeStyle = color;
  const maxR = members.reduce((m, n) => Math.max(m, n.r), 4);
  if (members.length === 1) {
    const m = members[0];
    ctx.globalAlpha = alpha;
    ctx.beginPath();
    ctx.arc(m.x, m.y, m.r + maxR * 0.5 + 16, 0, 2 * Math.PI);
    ctx.fill();
    return;
  }
  if (members.length === 2) {
    const [a, b] = members;
    const cx = (a.x + b.x) / 2;
    const cy = (a.y + b.y) / 2;
    const dist = Math.hypot(b.x - a.x, b.y - a.y);
    ctx.globalAlpha = alpha;
    ctx.beginPath();
    ctx.ellipse(cx, cy, dist / 2 + maxR + 14, maxR + 14, Math.atan2(b.y - a.y, b.x - a.x), 0, 2 * Math.PI);
    ctx.fill();
    return;
  }
  const hull = convexHull(members.map((m) => ({ x: m.x, y: m.y })));
  let cx = 0;
  let cy = 0;
  for (const h of hull) {
    cx += h.x;
    cy += h.y;
  }
  cx /= hull.length;
  cy /= hull.length;
  const pad = 14 + maxR;
  const exp = hull.map((h) => {
    const dx = h.x - cx;
    const dy = h.y - cy;
    const d = Math.hypot(dx, dy) || 1;
    return { x: h.x + (dx / d) * pad, y: h.y + (dy / d) * pad };
  });
  const n = exp.length;
  const mid = (a: { x: number; y: number }, b: { x: number; y: number }) => ({ x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 });
  ctx.beginPath();
  const m0 = mid(exp[n - 1], exp[0]);
  ctx.moveTo(m0.x, m0.y);
  for (let i = 0; i < n; i++) {
    const p = exp[i];
    const m = mid(p, exp[(i + 1) % n]);
    ctx.quadraticCurveTo(p.x, p.y, m.x, m.y);
  }
  ctx.closePath();
  ctx.globalAlpha = alpha;
  ctx.fill();
  ctx.globalAlpha = Math.min(alpha * 3.2, 0.55);
  ctx.lineWidth = 1.4;
  ctx.stroke();
}

interface ThemeColors {
  fg: string;
  muted: string;
  accent: string;
  panel: string;
}

interface RenderParams {
  ctx: CanvasRenderingContext2D;
  sim: ForceSim;
  transform: { k: number; x: number; y: number };
  size: { w: number; h: number };
  dpr: number;
  hover: string | null;
  selected: string | null;
  edgeSel: GEdge | null;
  ov: Overview;
  nodeById: Map<string, GNode>;
  adj: Map<string, Set<string>>;
  hubOrder: number[]; // 节点下标，按半径降序（标签优先级）
  hubs: Set<number>; // 顶部枢纽下标（柔光）
  colors: ThemeColors;
}

/** 纯绘制：世界坐标（凸包/边/节点）+ 屏幕坐标（标签）两遍。 */
function renderGraph(p: RenderParams): void {
  const { ctx, sim, transform, size, dpr, hover, selected, edgeSel, ov, nodeById, adj, hubOrder, hubs, colors } = p;
  const k = transform.k;
  const tx = transform.x;
  const ty = transform.y;

  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, size.w, size.h);

  const active = selected ?? hover;
  const neigh = active !== null ? adj.get(active) ?? null : null;
  const isDim = (id: string) => active !== null && id !== active && !(neigh !== null && neigh.has(id));
  const minScreenR = 2 / k; // 世界半径下限，保证缩小时节点仍可见

  // ── 世界坐标遍 ──
  ctx.setTransform(dpr * k, 0, 0, dpr * k, dpr * tx, dpr * ty);
  ctx.lineCap = "round";
  ctx.lineJoin = "round";

  // 1) 社区凸包底色
  const commGroups = new Map<number, ForceNode[]>();
  for (const nd of sim.nodes) {
    if (nd.community < 0) continue;
    const arr = commGroups.get(nd.community) ?? [];
    arr.push(nd);
    commGroups.set(nd.community, arr);
  }
  const activeComm = active !== null ? nodeById.get(active)?.community ?? -2 : -2;
  for (const [c, members] of commGroups) {
    const dim = active !== null && activeComm !== c;
    drawCommunityHull(ctx, members, communityColor(c), dim ? 0.035 : 0.1);
  }

  // 2) 边（confidence 加权曲线；focus 模式高亮邻接、压暗其余）
  for (const e of ov.edges) {
    const ai = sim.indexOf.get(e.source);
    const bi = sim.indexOf.get(e.target);
    if (ai === undefined || bi === undefined) continue;
    const A = sim.nodes[ai];
    const B = sim.nodes[bi];
    const touches = active !== null && (e.source === active || e.target === active);
    const isEdgeSel = edgeSel !== null && e.source === edgeSel.source && e.target === edgeSel.target;
    const hot = touches || isEdgeSel;
    const dimmed = active !== null && !hot;

    const dx = B.x - A.x;
    const dy = B.y - A.y;
    const len = Math.hypot(dx, dy) || 1;
    const ux = dx / len;
    const uy = dy / len;
    const arrowRoom = hot ? 8 : 1;
    const ax = A.x + ux * (A.r + 1);
    const ay = A.y + uy * (A.r + 1);
    const bx = B.x - ux * (B.r + arrowRoom);
    const by = B.y - uy * (B.r + arrowRoom);
    // 轻微曲率：方向决定弯曲符号，使双向边分离
    const sign = e.source < e.target ? 1 : -1;
    const bend = len * 0.1 * sign;
    const cxp = (ax + bx) / 2 - uy * bend;
    const cyp = (ay + by) / 2 + ux * bend;

    ctx.beginPath();
    ctx.moveTo(ax, ay);
    ctx.quadraticCurveTo(cxp, cyp, bx, by);
    if (hot) {
      ctx.strokeStyle = colors.accent;
      ctx.globalAlpha = 0.92;
      ctx.lineWidth = 1 + 2.2 * e.confidence;
    } else {
      ctx.strokeStyle = colors.muted;
      ctx.globalAlpha = dimmed ? 0.05 : 0.2 + 0.4 * e.confidence;
      ctx.lineWidth = 0.6 + 1.6 * e.confidence;
    }
    ctx.stroke();

    // 箭头只在高亮边绘制（focus 模式给方向感，平时保持画面干净）
    if (hot) {
      const tdx = bx - cxp;
      const tdy = by - cyp;
      const td = Math.hypot(tdx, tdy) || 1;
      const nx = tdx / td;
      const ny = tdy / td;
      const s = 7;
      ctx.beginPath();
      ctx.moveTo(bx, by);
      ctx.lineTo(bx - nx * s - ny * s * 0.5, by - ny * s + nx * s * 0.5);
      ctx.lineTo(bx - nx * s + ny * s * 0.5, by - ny * s - nx * s * 0.5);
      ctx.closePath();
      ctx.fillStyle = colors.accent;
      ctx.globalAlpha = 0.92;
      ctx.fill();
    }
  }

  // 3) 枢纽柔光（顶部少量节点，own-color 径向渐变）
  for (const i of hubs) {
    const nd = sim.nodes[i];
    const g = nodeById.get(nd.id);
    const color = TYPE_COLORS[g?.unit_type ?? ""] ?? TYPE_FALLBACK;
    const rad = Math.max(nd.r * 2.3, 10);
    const grad = ctx.createRadialGradient(nd.x, nd.y, nd.r * 0.4, nd.x, nd.y, rad);
    grad.addColorStop(0, color + "55");
    grad.addColorStop(1, color + "00");
    ctx.globalAlpha = isDim(nd.id) ? 0.15 : 0.4;
    ctx.fillStyle = grad;
    ctx.beginPath();
    ctx.arc(nd.x, nd.y, rad, 0, 2 * Math.PI);
    ctx.fill();
  }

  // 4) 节点
  for (let i = 0; i < sim.nodes.length; i++) {
    const nd = sim.nodes[i];
    const g = nodeById.get(nd.id);
    const color = TYPE_COLORS[g?.unit_type ?? ""] ?? TYPE_FALLBACK;
    const dim = isDim(nd.id);
    const r = Math.max(nd.r, minScreenR);
    const isSel = nd.id === selected;
    const isHov = nd.id === hover;

    ctx.globalAlpha = dim ? 0.16 : 1;
    ctx.beginPath();
    ctx.arc(nd.x, nd.y, r, 0, 2 * Math.PI);
    ctx.fillStyle = color;
    ctx.fill();

    if ((isSel || isHov) && !dim) {
      ctx.globalAlpha = 1;
      ctx.beginPath();
      ctx.arc(nd.x, nd.y, r + 2.5, 0, 2 * Math.PI);
      ctx.strokeStyle = isSel ? colors.accent : colors.fg;
      ctx.lineWidth = 2;
      ctx.stroke();
    }
  }

  // ── 屏幕坐标遍：标签（缩放分级 + 数量上限，避免糊屏） ──
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.font = "10px system-ui, 'Microsoft YaHei', sans-serif";
  ctx.textBaseline = "middle";
  // 标签预算收紧：默认只标 ~8 个枢纽（聚焦/悬停时另算），避免白盒糊屏
  const labelBudget = Math.min(40, Math.round(8 * Math.max(0.6, k)));
  const labeled = new Set<string>();
  if (active !== null) {
    // focus 模式：只标 active + 邻居
    labeled.add(active);
    const nb = adj.get(active);
    if (nb) for (const id of nb) labeled.add(id);
  } else {
    for (let c = 0; c < Math.min(labelBudget, hubOrder.length); c++) {
      const nd = sim.nodes[hubOrder[c]];
      if (nd.r * k < 3) continue; // 太小的节点不标
      labeled.add(nd.id);
    }
  }
  for (const id of labeled) {
    const idx = sim.indexOf.get(id);
    if (idx === undefined) continue;
    const nd = sim.nodes[idx];
    const g = nodeById.get(id);
    if (!g) continue;
    const sx = nd.x * k + tx;
    const sy = nd.y * k + ty;
    if (sx < -60 || sx > size.w + 60 || sy < -40 || sy > size.h + 40) continue;
    const r = Math.max(nd.r, minScreenR) * k;
    let text = g.gist.length > 12 ? g.gist.slice(0, 12) + "…" : g.gist;
    if (!text) text = id.slice(0, 8);
    const tw = ctx.measureText(text).width;
    const px = 5;
    const bw = tw + px * 2;
    const bh = 15;
    const bx = clamp(sx - bw / 2, 4, size.w - bw - 4);
    const byy = sy + r + 6;
    if (byy + bh > size.h) continue;
    ctx.globalAlpha = 0.82;
    ctx.fillStyle = colors.panel;
    roundRectPath(ctx, bx, byy, bw, bh, 5);
    ctx.fill();
    ctx.globalAlpha = 1;
    ctx.fillStyle = colors.fg;
    ctx.fillText(text, bx + px, byy + bh / 2 + 0.5);
  }
  ctx.globalAlpha = 1;
}

/** 本体关系图渲染（objects tab）：边 = world_links，节点 = 业务对象
 * （按系统着色，半径随链接度），标签 = 显示名（屏空间纯文本，无底盒）。 */
function renderObjectGraph(
  ctx: CanvasRenderingContext2D,
  sim: ForceSim,
  tr: { k: number; x: number; y: number },
  size: { w: number; h: number },
  dpr: number,
  colors: ThemeColors,
  selected: string | null,
  labelOf: (id: string) => string,
): void {
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, size.w, size.h);
  ctx.setTransform(dpr * tr.k, 0, 0, dpr * tr.k, dpr * tr.x, dpr * tr.y);
  const k = tr.k;
  ctx.strokeStyle = colors.muted;
  ctx.globalAlpha = 0.4;
  ctx.lineWidth = 1 / k;
  ctx.beginPath();
  for (const e of sim.edges) {
    const a = sim.nodes[e.a];
    const b = sim.nodes[e.b];
    ctx.moveTo(a.x, a.y);
    ctx.lineTo(b.x, b.y);
  }
  ctx.stroke();
  ctx.globalAlpha = 1;
  for (const nd of sim.nodes) {
    ctx.beginPath();
    ctx.arc(nd.x, nd.y, nd.r, 0, Math.PI * 2);
    ctx.fillStyle = communityColor(nd.community);
    ctx.fill();
    if (nd.id === selected) {
      ctx.strokeStyle = colors.accent;
      ctx.lineWidth = 2 / k;
      ctx.stroke();
    }
  }
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.font = "10px system-ui, 'Microsoft YaHei', sans-serif";
  ctx.textBaseline = "middle";
  ctx.fillStyle = colors.fg;
  ctx.globalAlpha = 0.85;
  for (const nd of sim.nodes) {
    const sx = nd.x * k + tr.x;
    const sy = nd.y * k + tr.y;
    if (sx < -60 || sx > size.w + 60 || sy < -40 || sy > size.h + 40) continue;
    const text = labelOf(nd.id);
    if (!text) continue;
    ctx.fillText(text, sx + nd.r * k + 4, sy);
  }
  ctx.globalAlpha = 1;
}

export default function GraphView(): ReactElement {
  const { t } = useI18n();
  const [tab, setTab] = useState("community");
  const [ov, setOv] = useState<Overview | null>(null);
  const [notice, setNotice] = useState<{ tone: "neutral" | "warn" | "danger"; text: string } | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [edgeSel, setEdgeSel] = useState<GEdge | null>(null);
  const [hover, setHover] = useState<string | null>(null);
  const [selObj, setSelObj] = useState<string | null>(null);
  const [selActions, setSelActions] = useState<any[] | null>(null);
  const [detail, setDetail] = useState<NodeDetail | null>(null);
  const [objects, setObjects] = useState<ObjRow[] | null>(null);
  const [objLinks, setObjLinks] = useState<any[] | null>(null);
  const [objSize, setObjSize] = useState({ w: 800, h: 320 });
  const [objTr, setObjTr] = useState({ k: 1, x: 0, y: 0 });
  const [objFrame, setObjFrame] = useState(0); // 本体图分帧推进的渲染触发器
  const [ents, setEnts] = useState<{ entities: EntityRow[]; xrefs: XrefRow[] } | null>(null);
  // 关系词表统计（/v1/graph/relation-stats；实体 tab 按需加载）
  const [relStats, setRelStats] = useState<{ vocab: { kind: string; count: number }[]; pairs: number } | null>(null);
  const [size, setSize] = useState({ w: 800, h: 520 });
  const [transform, setTransform] = useState({ k: 1, x: 0, y: 0 });
  const [frame, setFrame] = useState(0); // 力导向分帧推进的渲染触发器

  const wrapRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const objWrapRef = useRef<HTMLDivElement>(null);
  const objCanvasRef = useRef<HTMLCanvasElement>(null);
  const objMovedRef = useRef(false);
  const objSizeRef = useRef(objSize);
  const userMovedRef = useRef(false); // 用户手动缩放/平移后停止自动 fit
  const sizeRef = useRef(size);
  // node >= 0：正在拖节点（直接搬位置+重热）；否则拖空白=平移
  const dragRef = useRef({ active: false, moved: 0, lastX: 0, lastY: 0, node: -1 });
  const objDragRef = useRef({ active: false, moved: 0, lastX: 0, lastY: 0, node: -1 });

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
        .then((v) => {
          setObjects(Array.isArray(v?.objects) ? v.objects : []);
          setObjLinks(Array.isArray(v?.links) ? v.links : []);
        })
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

  // 关系词表统计：实体 tab 按需加载（观察开放集收敛；失败留空不报错）
  useEffect(() => {
    if (tab === "entities" && relStats === null) {
      api
        .get(`/v1/graph/relation-stats?workspace_id=${encodeURIComponent(getWs())}`)
        .then((v) =>
          setRelStats({
            vocab: Array.isArray(v?.vocab) ? v.vocab : [],
            pairs: Number(v?.pairs ?? 0),
          }),
        )
        .catch(() => setRelStats({ vocab: [], pairs: 0 }));
    }
  }, [tab, relStats]);

  useEffect(() => {
    if (tab !== "objects" || !selObj) {
      setSelActions(null);
      return;
    }
    api
      .get(
        `/v1/ontology/inspect?workspace_id=${encodeURIComponent(getWs())}&object_id=${encodeURIComponent(selObj)}`,
      )
      .then((v: any) => setSelActions(Array.isArray(v?.actions) ? v.actions : []))
      .catch(() => setSelActions([]));
  }, [tab, selObj]);

  const alignOf = (eid: string) => {
    const xs = (ents?.xrefs ?? []).filter((x: any) => x.canonical_entity_id === eid);
    if (xs.some((x: any) => x.verified)) return t("graph.ent.align.verified");
    const systems = new Set(xs.map((x: any) => x.system_id));
    if (systems.size >= 2) return t("graph.ent.align.multi");
    return t("graph.ent.align.single");
  };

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
  useEffect(() => {
    sizeRef.current = size;
  }, [size]);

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

  // ── 边家族过滤（链/锚定/关系边显隐）：数据层过滤，sim/adj/draw/3D 同口径 ──
  const [hiddenFams, setHiddenFams] = useState<Record<string, boolean>>({});
  // ── 密度控制（ISSUE 8）：节点类型显隐（图例可点）+ 连接数门槛 ──
  // 与边家族过滤同在 view 数据层：sim/adj/draw/3D 全部同口径受益。
  const [hiddenTypes, setHiddenTypes] = useState<Set<string>>(new Set());
  const [minDegree, setMinDegree] = useState(0);
  const view = useMemo(() => {
    if (!ov) return null;
    const nodes = ov.nodes.filter(
      (n) => !hiddenTypes.has(n.unit_type) && n.degree >= minDegree,
    );
    const ids = new Set(nodes.map((n) => n.id));
    const edges = ov.edges.filter(
      (e) => !hiddenFams[edgeGroup(e)] && ids.has(e.source) && ids.has(e.target),
    );
    return { ...ov, nodes, edges };
  }, [ov, hiddenFams, hiddenTypes, minDegree]);
  const toggleType = (ty: string) =>
    setHiddenTypes((h) => {
      const n = new Set(h);
      if (n.has(ty)) n.delete(ty);
      else n.add(ty);
      return n;
    });
  const famCounts = useMemo(() => {
    const c = { chain: 0, anchor: 0, rel: 0 };
    for (const e of ov?.edges ?? []) c[edgeGroup(e)]++;
    return c;
  }, [ov]);

  // ── 力导向模拟器（view 变化时重建；确定性布局） ─────────────────────
  const sim = useMemo<ForceSim | null>(
    () => (view && view.nodes.length > 0 ? createForceSim(view.nodes, view.edges) : null),
    [view],
  );

  const nodeById = useMemo(() => {
    const m = new Map<string, GNode>();
    for (const n of ov?.nodes ?? []) m.set(n.id, n);
    return m;
  }, [ov]);

  const adj = useMemo(() => {
    const m = new Map<string, Set<string>>();
    for (const e of view?.edges ?? []) {
      if (!m.has(e.source)) m.set(e.source, new Set());
      if (!m.has(e.target)) m.set(e.target, new Set());
      m.get(e.source)!.add(e.target);
      m.get(e.target)!.add(e.source);
    }
    return m;
  }, [view]);

  // 标签优先级（半径降序）+ 顶部枢纽（柔光）
  const simMeta = useMemo(() => {
    if (!sim) return { hubOrder: [] as number[], hubs: new Set<number>() };
    const hubOrder = sim.nodes.map((_, i) => i).sort((a, b) => sim.nodes[b].r - sim.nodes[a].r);
    const hubs = new Set(hubOrder.slice(0, Math.min(20, hubOrder.length)));
    return { hubOrder, hubs };
  }, [sim]);

  const typesPresent = useMemo(() => {
    const s = new Set<string>();
    for (const n of ov?.nodes ?? []) s.add(n.unit_type);
    return [...s].sort();
  }, [ov]);

  // ── 分帧推进模拟（不阻塞主线程；收敛即停） ─────────────────────────
  useEffect(() => {
    if (!sim || tab !== "community") return;
    userMovedRef.current = false;
    let cancelled = false;
    let raf = 0;
    const n = sim.nodes.length;
    const ticksPerFrame = n <= 800 ? 3 : n <= 3000 ? 2 : 1;
    const fitNow = () => {
      if (userMovedRef.current) return;
      setTransform(fitTransform(bounds(sim.nodes), sizeRef.current));
    };
    const loop = () => {
      if (cancelled) return;
      let ticks = 0;
      while (ticks < ticksPerFrame && !sim.converged) {
        sim.tick();
        ticks++;
      }
      fitNow();
      setFrame((f) => f + 1);
      if (!sim.converged) raf = requestAnimationFrame(loop);
    };
    fitNow();
    setFrame((f) => f + 1);
    raf = requestAnimationFrame(loop);
    return () => {
      cancelled = true;
      cancelAnimationFrame(raf);
    };
  }, [sim, tab]);

  // ── 本体关系图（objects tab）：对象 × world_links 力导向 + 点选 ─────
  const objSim = useMemo<ForceSim | null>(() => {
    if (!objects || objects.length === 0 || !objLinks) return null;
    const sysIdx = new Map<string, number>();
    for (const o of objects) {
      const s = (o as any).system_id as string;
      if (!sysIdx.has(s)) sysIdx.set(s, sysIdx.size);
    }
    const deg = new Map<string, number>();
    for (const l of objLinks) {
      deg.set(l.from, (deg.get(l.from) ?? 0) + 1);
      deg.set(l.to, (deg.get(l.to) ?? 0) + 1);
    }
    const ids = new Set(objects.map((o) => (o as any).id as string));
    const nodes = objects.map((o) => ({
      id: (o as any).id as string,
      community: sysIdx.get((o as any).system_id as string) ?? 0,
      degree: deg.get((o as any).id as string) ?? 0,
      importance: 0.5,
    }));
    const edges = objLinks
      .filter((l: any) => ids.has(l.from) && ids.has(l.to))
      .map((l: any) => ({ source: l.from as string, target: l.to as string, confidence: 1 }));
    // spread 1.4：对象图链接密（31×70），放大布局尺度避免中心糊团
    return createForceSim(nodes, edges, 1.4);
  }, [objects, objLinks]);

  useEffect(() => {
    objSizeRef.current = objSize;
  }, [objSize]);

  useEffect(() => {
    const el = objWrapRef.current;
    if (!el) return;
    const ro = new ResizeObserver(() =>
      setObjSize({ w: el.clientWidth, h: el.clientHeight }),
    );
    ro.observe(el);
    return () => ro.disconnect();
  }, [tab]);

  useEffect(() => {
    if (!objSim || tab !== "objects") return;
    objMovedRef.current = false;
    let cancelled = false;
    let raf = 0;
    const fitNow = () => {
      if (objMovedRef.current) return;
      setObjTr(fitTransform(bounds(objSim.nodes), objSizeRef.current));
    };
    const loop = () => {
      if (cancelled) return;
      let ticks = 0;
      while (ticks < 3 && !objSim.converged) {
        objSim.tick();
        ticks++;
      }
      fitNow();
      setObjFrame((f) => f + 1);
      if (!objSim.converged) raf = requestAnimationFrame(loop);
    };
    fitNow();
    setObjFrame((f) => f + 1);
    raf = requestAnimationFrame(loop);
    return () => {
      cancelled = true;
      cancelAnimationFrame(raf);
    };
  }, [objSim, tab]);

  useEffect(() => {
    const canvas = objCanvasRef.current;
    if (!canvas || tab !== "objects") return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const rect = canvas.getBoundingClientRect();
      const mx = e.clientX - rect.left;
      const my = e.clientY - rect.top;
      setObjTr((tr) => {
        const factor = Math.exp(-e.deltaY * 0.0015);
        const k2 = clamp(tr.k * factor, 0.2, 4);
        const wx = (mx - tr.x) / tr.k;
        const wy = (my - tr.y) / tr.k;
        return { k: k2, x: mx - wx * k2, y: my - wy * k2 };
      });
      objMovedRef.current = true;
    };
    canvas.addEventListener("wheel", onWheel, { passive: false });
    return () => canvas.removeEventListener("wheel", onWheel);
  }, [tab]);

  useEffect(() => {
    const canvas = objCanvasRef.current;
    if (!canvas || tab !== "objects" || !objSim) return;
    const dpr = window.devicePixelRatio || 1;
    canvas.width = objSize.w * dpr;
    canvas.height = objSize.h * dpr;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    const styles = getComputedStyle(document.documentElement);
    const colors: ThemeColors = {
      fg: styles.getPropertyValue("--fg").trim() || "#20242b",
      muted: styles.getPropertyValue("--muted").trim() || "#8a8f98",
      accent: styles.getPropertyValue("--accent").trim() || "#6366f1",
      panel: styles.getPropertyValue("--panel").trim() || "#161c24",
    };
    renderObjectGraph(ctx, objSim, objTr, objSize, dpr, colors, selObj, (id) => {
      const o = (objects ?? []).find((x: any) => x.id === id);
      const name = ((o as any)?.display_name || (o as any)?.name || id) as string;
      return name.length > 12 ? name.slice(0, 12) + "…" : name;
    });
  }, [objFrame, objSim, objTr, objSize, objects, selObj, tab]);

  // ── 本体图交互：拖节点 / 拖空白平移 / 点击选对象 ──
  const toObjWorld = (e: RMouseEvent) => {
    const rect = objCanvasRef.current!.getBoundingClientRect();
    const mx = e.clientX - rect.left;
    const my = e.clientY - rect.top;
    return { mx, my, wx: (mx - objTr.x) / objTr.k, wy: (my - objTr.y) / objTr.k };
  };

  const objHit = (wx: number, wy: number): string | null => {
    if (!objSim) return null;
    const tol = 6 / objTr.k;
    let best: string | null = null;
    let bestD = Infinity;
    for (const nd of objSim.nodes) {
      const d = Math.hypot(nd.x - wx, nd.y - wy);
      const hitR = Math.max(nd.r, 2 / objTr.k) + tol;
      if (d < hitR && d < bestD) {
        bestD = d;
        best = nd.id;
      }
    }
    return best;
  };

  const onObjDown = (e: RMouseEvent) => {
    if (!objSim) return;
    const { wx, wy } = toObjWorld(e);
    const hit = objHit(wx, wy);
    objDragRef.current = {
      active: true,
      moved: 0,
      lastX: e.clientX,
      lastY: e.clientY,
      node: hit !== null ? (objSim.indexOf.get(hit) ?? -1) : -1,
    };
  };

  const onObjMove = (e: RMouseEvent) => {
    const d = objDragRef.current;
    if (!d.active) return;
    const dx = e.clientX - d.lastX;
    const dy = e.clientY - d.lastY;
    d.moved += Math.abs(dx) + Math.abs(dy);
    d.lastX = e.clientX;
    d.lastY = e.clientY;
    if (d.node >= 0 && objSim) {
      const { wx, wy } = toObjWorld(e);
      const nd = objSim.nodes[d.node];
      nd.x = wx;
      nd.y = wy;
      nd.vx = 0;
      nd.vy = 0;
      objSim.reheat(0.3);
      objSim.tick();
      objSim.tick();
      setObjFrame((f) => f + 1);
    } else if (d.moved > 3) {
      setObjTr((tr) => ({ ...tr, x: tr.x + dx, y: tr.y + dy }));
      objMovedRef.current = true;
    }
  };

  const onObjUp = (e: RMouseEvent) => {
    const d = objDragRef.current;
    d.active = false;
    d.node = -1;
    if (d.moved > 3) return; // 拖拽，不算点击
    if (!objSim) return;
    const { wx, wy } = toObjWorld(e);
    setSelObj(objHit(wx, wy));
  };

  // 尺寸变化重新 fit（用户未手动调整时）
  useEffect(() => {
    if (!sim || userMovedRef.current) return;
    setTransform(fitTransform(bounds(sim.nodes), size));
  }, [size, sim]);

  // 滚轮缩放（非 passive，才能 preventDefault）
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || tab !== "community") return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const rect = canvas.getBoundingClientRect();
      const mx = e.clientX - rect.left;
      const my = e.clientY - rect.top;
      setTransform((tr) => {
        const factor = Math.exp(-e.deltaY * 0.0015);
        const k2 = clamp(tr.k * factor, 0.2, 4);
        const wx = (mx - tr.x) / tr.k;
        const wy = (my - tr.y) / tr.k;
        return { k: k2, x: mx - wx * k2, y: my - wy * k2 };
      });
      userMovedRef.current = true;
    };
    canvas.addEventListener("wheel", onWheel, { passive: false });
    return () => canvas.removeEventListener("wheel", onWheel);
  }, [tab, sim]);

  // ── canvas 绘制 ─────────────────────────────────────────────────────
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || tab !== "community" || !sim || !view) return;
    const dpr = window.devicePixelRatio || 1;
    canvas.width = size.w * dpr;
    canvas.height = size.h * dpr;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    const styles = getComputedStyle(document.documentElement);
    const colors: ThemeColors = {
      fg: styles.getPropertyValue("--fg").trim() || "#20242b",
      muted: styles.getPropertyValue("--muted").trim() || "#8a8f98",
      accent: styles.getPropertyValue("--accent").trim() || "#6366f1",
      panel: styles.getPropertyValue("--panel").trim() || "#161c24",
    };
    renderGraph({
      ctx,
      sim,
      transform,
      size,
      dpr,
      hover,
      selected,
      edgeSel,
      ov: view,
      nodeById,
      adj,
      hubOrder: simMeta.hubOrder,
      hubs: simMeta.hubs,
      colors,
    });
  }, [frame, view, sim, transform, size, hover, selected, edgeSel, adj, nodeById, simMeta, tab]);

  // ── 鼠标交互（平移 / 悬停 / 点选） ──────────────────────────────────
  const toWorld = (e: { clientX: number; clientY: number }) => {
    const rect = canvasRef.current!.getBoundingClientRect();
    const mx = e.clientX - rect.left;
    const my = e.clientY - rect.top;
    return { mx, my, wx: (mx - transform.x) / transform.k, wy: (my - transform.y) / transform.k };
  };

  const hitNode = (wx: number, wy: number): string | null => {
    if (!sim) return null;
    const tol = 6 / transform.k;
    let best: string | null = null;
    let bestD = Infinity;
    for (const nd of sim.nodes) {
      const d = Math.hypot(nd.x - wx, nd.y - wy);
      const hitR = Math.max(nd.r, 2 / transform.k) + tol;
      if (d < hitR && d < bestD) {
        bestD = d;
        best = nd.id;
      }
    }
    return best;
  };

  const onMove = (e: RMouseEvent) => {
    const d = dragRef.current;
    if (d.active) {
      const dx = e.clientX - d.lastX;
      const dy = e.clientY - d.lastY;
      d.moved += Math.abs(dx) + Math.abs(dy);
      d.lastX = e.clientX;
      d.lastY = e.clientY;
      if (d.node >= 0 && sim) {
        // 拖节点：搬到光标 + 重热，邻居随之收敛
        const { wx, wy } = toWorld(e);
        const nd = sim.nodes[d.node];
        nd.x = wx;
        nd.y = wy;
        nd.vx = 0;
        nd.vy = 0;
        sim.reheat(0.3);
        sim.tick();
        sim.tick();
        setFrame((f) => f + 1);
      } else if (d.moved > 3) {
        setTransform((tr) => ({ ...tr, x: tr.x + dx, y: tr.y + dy }));
        userMovedRef.current = true;
      }
      return;
    }
    if (!sim) return;
    const { wx, wy } = toWorld(e);
    setHover(hitNode(wx, wy));
  };

  const onDown = (e: RMouseEvent) => {
    let node = -1;
    if (sim) {
      const { wx, wy } = toWorld(e);
      const hit = hitNode(wx, wy);
      if (hit !== null) node = sim.indexOf.get(hit) ?? -1;
    }
    dragRef.current = {
      active: true,
      moved: 0,
      lastX: e.clientX,
      lastY: e.clientY,
      node,
    };
  };

  const onUp = (e: RMouseEvent) => {
    const d = dragRef.current;
    d.active = false;
    d.node = -1;
    if (d.moved > 3 || !sim || !view) return; // 拖拽平移，不算点击
    const { wx, wy } = toWorld(e);
    const nodeHit = hitNode(wx, wy);
    if (nodeHit) {
      setSelected(nodeHit);
      setEdgeSel(null);
      return;
    }
    let hit: GEdge | null = null;
    let bestD = 5 / transform.k;
    for (const ed of view.edges) {
      const ai = sim.indexOf.get(ed.source);
      const bi = sim.indexOf.get(ed.target);
      if (ai === undefined || bi === undefined) continue;
      const dd = distToSegment(wx, wy, sim.nodes[ai], sim.nodes[bi]);
      if (dd < bestD) {
        bestD = dd;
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

  const onLeave = () => {
    setHover(null);
    dragRef.current.active = false;
  };

  const zoomBy = (factor: number) => {
    const cx = size.w / 2;
    const cy = size.h / 2;
    setTransform((tr) => {
      const k2 = clamp(tr.k * factor, 0.2, 4);
      const wx = (cx - tr.x) / tr.k;
      const wy = (cy - tr.y) / tr.k;
      return { k: k2, x: cx - wx * k2, y: cy - wy * k2 };
    });
    userMovedRef.current = true;
  };

  const fitView = () => {
    if (!sim) return;
    setTransform(fitTransform(bounds(sim.nodes), size));
    userMovedRef.current = false;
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

  // 存量相似合并扫描（admin 治理动作）：相似名对入队 entity_merge 提案，
  // 不动图——提案到批审中心审查批准才改图
  const mergeScan = () => {
    api
      .post("/v1/graph/entities/merge-scan", { workspace_id: getWs() })
      .then((v) => {
        setNotice({
          tone: "neutral",
          text: t("graph.mergeskan.ok", {
            p: v?.proposed ?? 0,
            s: v?.skipped_pending ?? 0,
          }),
        });
      })
      .catch((e) =>
        setNotice({ tone: "danger", text: `${t("graph.mergeskan.fail")}: ${e.message ?? e}` }),
      );
  };

  const communitySizes = useMemo(() => {
    const m = new Map<number, number>();
    for (const n of ov?.nodes ?? []) {
      if (n.community >= 0) m.set(n.community, (m.get(n.community) ?? 0) + 1);
    }
    return [...m.entries()].sort((a, b) => a[0] - b[0]);
  }, [ov]);

  const empty = ov !== null && ov.nodes.length === 0;
  const cursor = dragRef.current.active ? "grabbing" : hover !== null ? "pointer" : "grab";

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
            { id: "3d", label: t("graph.tab.three_d") },
          ]}
        />
        {view && (tab === "community" || tab === "3d") && (
          <div className="flex items-center gap-1">
            {(
              [
                ["chain", t("graph.filter.chain")],
                ["anchor", t("graph.filter.anchor")],
                ["rel", t("graph.filter.rel")],
              ] as const
            ).map(([g, label]) => (
              <button
                key={g}
                type="button"
                onClick={() => setHiddenFams((h) => ({ ...h, [g]: !h[g] }))}
                className={`rounded-md border px-2 py-1 text-xs transition-opacity ${
                  hiddenFams[g]
                    ? "border-[var(--border)] text-[var(--muted)] opacity-50"
                    : "border-[var(--accent)] text-[var(--accent)]"
                }`}
                title={t("graph.filter.hint")}
              >
                {label} {famCounts[g]}
              </button>
            ))}
            <label
              className="ml-2 flex items-center gap-1 text-xs text-[var(--muted)]"
              title={t("graph.density.hint")}
            >
              {t("graph.density")}
              <select
                value={minDegree}
                onChange={(e) => setMinDegree(Number(e.target.value))}
                className="rounded-md border border-[var(--border)] bg-[var(--panel)] px-1.5 py-1 text-xs text-[var(--fg)]"
              >
                <option value={0}>{t("graph.density.all")}</option>
                <option value={1}>≥ 1</option>
                <option value={2}>≥ 2</option>
                <option value={3}>≥ 3</option>
              </select>
            </label>
          </div>
        )}
        {view && tab === "3d" && (
          <div className="flex flex-col gap-2">
            <Graph3D nodes={view.nodes} edges={view.edges} />
            <p className="text-xs text-[var(--muted)]">
              {t("graph.tab.three_d.hint")}
            </p>
          </div>
        )}
        {view && tab === "community" && (
          <span className="text-xs text-[var(--muted)]">
            {t("graph.stats", {
              n: view.nodes.length,
              e: view.edges.length,
              c: view.communities,
            })}
          </span>
        )}
        <div className="ml-auto flex items-center gap-2">
          <Btn variant="secondary" onClick={mergeScan}>
            {t("graph.action.mergeskan")}
          </Btn>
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
                style={{ width: size.w, height: size.h, display: "block", cursor }}
                onMouseDown={onDown}
                onMouseMove={onMove}
                onMouseUp={onUp}
                onMouseLeave={onLeave}
                onDoubleClick={fitView}
              />
            )}
            {ov && ov.truncated && (
              <div className="absolute left-3 top-3">
                <NotificationStrip tone="warn">
                  {t("graph.truncated", { n: ov.nodes.length })}
                </NotificationStrip>
              </div>
            )}

            {/* 类型图例（右上） */}
            {ov && !empty && typesPresent.length > 0 && (
              <div className="absolute right-3 top-3 rounded-lg border border-[var(--border)] bg-[var(--panel)]/90 px-3 py-2 text-[10px] shadow-sm backdrop-blur">
                <p className="mb-1.5 font-medium text-[var(--fg)]">{t("graph.legend.title")}</p>
                <div className="grid grid-cols-2 gap-x-3 gap-y-1">
                  {typesPresent.map((ty) => (
                    <button
                      key={ty}
                      type="button"
                      onClick={() => toggleType(ty)}
                      title={t("graph.legend.click")}
                      className={
                        "flex items-center gap-1.5 text-left text-[var(--muted)] transition-opacity " +
                        (hiddenTypes.has(ty) ? "opacity-35" : "hover:opacity-75")
                      }
                    >
                      <span
                        className="inline-block h-2.5 w-2.5 rounded-full"
                        style={{ background: TYPE_COLORS[ty] ?? TYPE_FALLBACK }}
                      />
                      {ty}
                    </button>
                  ))}
                </div>
                <p className="mt-1.5 border-t border-[var(--border)] pt-1.5 text-[var(--muted)]">
                  {t("graph.legend.size")}
                </p>
              </div>
            )}

            {/* 缩放控件（右下） */}
            {ov && !empty && (
              <div className="absolute bottom-3 right-3 flex flex-col overflow-hidden rounded-lg border border-[var(--border)] bg-[var(--panel)]/90 shadow-sm backdrop-blur">
                <button
                  className="px-2.5 py-1 text-sm leading-none text-[var(--fg)] hover:bg-[var(--hover)]"
                  title={t("graph.zoom.in")}
                  onClick={() => zoomBy(1.3)}
                >
                  +
                </button>
                <button
                  className="border-t border-[var(--border)] px-2.5 py-1 text-sm leading-none text-[var(--fg)] hover:bg-[var(--hover)]"
                  title={t("graph.zoom.out")}
                  onClick={() => zoomBy(1 / 1.3)}
                >
                  −
                </button>
                <button
                  className="border-t border-[var(--border)] px-2.5 py-1 text-[10px] leading-none text-[var(--muted)] hover:bg-[var(--hover)] hover:text-[var(--fg)]"
                  title={t("graph.zoom.fit")}
                  onClick={fitView}
                >
                  {t("graph.zoom.fit.short")}
                </button>
              </div>
            )}

            {/* 社区徽标（左下） */}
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

            {/* 操作提示（顶部居中） */}
            {ov && !empty && (
              <div className="pointer-events-none absolute left-1/2 top-3 -translate-x-1/2 rounded-full bg-[var(--panel)]/80 px-3 py-1 text-[10px] text-[var(--muted)] backdrop-blur">
                {t("graph.hint")}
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
                      <dd className="text-[var(--fg)]">{unitTypeLabel(t, detail.node.unit_type)}</dd>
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
        <div className="flex flex-col gap-3">
          <div
            ref={objWrapRef}
            className="relative h-[460px] shrink-0 overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--panel)]"
          >
            {objects === null ? (
              <p className="p-4 text-sm text-[var(--muted)]">…</p>
            ) : objects.length === 0 || !objLinks || objLinks.length === 0 ? (
              <p className="p-4 text-sm text-[var(--muted)]">
                {t("graph.obj.rel_empty")}
              </p>
            ) : (
              <canvas
                ref={objCanvasRef}
                className="h-full w-full cursor-pointer"
                onPointerDown={onObjDown}
                onPointerMove={onObjMove}
                onPointerUp={onObjUp}
              />
            )}
          </div>
          <div className="grid grid-cols-1 gap-3 lg:grid-cols-[220px_1fr_1fr]">
          <Card className="p-2">
            <div className="mb-1 text-xs font-semibold text-[var(--muted)]">
              {t("graph.obj.pick")}
            </div>
            {objects === null ? (
              <p className="p-2 text-xs text-[var(--muted)]">…</p>
            ) : objects.length === 0 ? (
              <p className="p-2 text-xs text-[var(--muted)]">{t("graph.objects.empty")}</p>
            ) : (
              <div className="flex max-h-72 flex-col gap-1 overflow-auto">
                {objects.map((o: any) => (
                  <button
                    key={o.id}
                    onClick={() => setSelObj(o.id)}
                    className={
                      "rounded px-2 py-1 text-left text-xs " +
                      (selObj === o.id
                        ? "bg-[var(--accent-soft)] text-[var(--accent-fg)]"
                        : "hover:bg-[var(--hover)]")
                    }
                  >
                    {o.display_name || o.name}
                    <span className="ml-1 text-[var(--muted)]">· {o.system_id}</span>
                  </button>
                ))}
              </div>
            )}
          </Card>
          <Card className="p-2">
            <div className="mb-1 text-xs font-semibold text-[var(--muted)]">
              {t("graph.obj.fields")}
            </div>
            {(() => {
              const o = (objects ?? []).find((x: any) => x.id === selObj);
              if (!o)
                return (
                  <p className="p-2 text-xs text-[var(--muted)]">
                    {t("graph.obj.pick_hint")}
                  </p>
                );
              let fields: any[] = [];
              try {
                fields = JSON.parse(o.fields ?? "[]");
              } catch {
                fields = [];
              }
              if (!Array.isArray(fields) || fields.length === 0)
                return (
                  <p className="p-2 text-xs text-[var(--muted)]">
                    {t("graph.obj.fields_none")}
                  </p>
                );
              return (
                <ul className="flex max-h-72 flex-col gap-1 overflow-auto text-xs">
                  {fields.map((f: any, i: number) => (
                    <li key={i} className="flex gap-2">
                      <span className="font-mono text-[var(--muted)]">
                        {typeof f === "string"
                          ? f
                          : (f.name ?? f.label ?? JSON.stringify(f))}
                      </span>
                      {typeof f === "object" &&
                        (f.desc ?? f.description ?? f.type) && (
                          <span className="text-[var(--muted)]">
                            {f.desc ?? f.description ?? f.type}
                          </span>
                        )}
                    </li>
                  ))}
                </ul>
              );
            })()}
          </Card>
          <Card className="p-2">
            <div className="mb-1 text-xs font-semibold text-[var(--muted)]">
              {t("graph.obj.actions")}
            </div>
            {selActions === null ? (
              <p className="p-2 text-xs text-[var(--muted)]">…</p>
            ) : selActions.length === 0 ? (
              <p className="p-2 text-xs text-[var(--muted)]">
                {t("graph.obj.noaction")}
              </p>
            ) : (
              <ul className="flex max-h-72 flex-col gap-1 overflow-auto text-xs">
                {selActions.map((a: any, i: number) => (
                  <li key={i} className="flex items-center gap-2">
                    <span className="font-medium">
                      {a.action_name ?? a.name}
                    </span>
                    {a.risk_level && (
                      <span className="rounded bg-[var(--warn-bg)] px-1 text-[10px] text-[var(--warn-fg)]">
                        {a.risk_level}
                      </span>
                    )}
                    {a.requires_confirmation && (
                      <span className="text-[var(--muted)]">
                        {t("graph.obj.confirm")}
                      </span>
                    )}
                  </li>
                ))}
              </ul>
            )}
          </Card>
          </div>
        </div>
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
                    <th className="px-2 py-1.5 font-medium">{t("graph.col.rels")}</th>
                    <th className="px-2 py-1.5 font-medium">{t("graph.col.aliases")}</th>
                    <th className="px-2 py-1.5 font-medium">{t("graph.col.xrefs")}</th>
                    <th className="px-2 py-1.5 font-medium">{t("graph.ent.align")}</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--border)]">
                  {ents.entities.map((e) => (
                    <tr key={e.id}>
                      <td className="px-2 py-1.5 font-medium">{e.canonical_name}</td>
                      <td className="px-2 py-1.5 text-[var(--muted)]">{e.object_type}</td>
                      <td className="px-2 py-1.5 text-[var(--muted)]">
                        {e.relation_count ?? 0}
                      </td>
                      <td className="px-2 py-1.5 text-[var(--muted)]">
                        {e.aliases.join(", ") || "—"}
                      </td>
                      <td className="px-2 py-1.5 text-[var(--muted)]">
                        {ents.xrefs.filter((x) => x.canonical_entity_id === e.id).length}
                      </td>
                      <td className="px-2 py-1.5 text-[var(--muted)]">
                        {alignOf(e.id)}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </Card>
          {relStats && relStats.vocab.length > 0 && (
            <Card className="p-2">
              <div className="flex flex-wrap items-center gap-1.5 px-1 py-1 text-xs">
                <span className="text-[var(--muted)]">{t("graph.rels.vocab")}</span>
                {relStats.vocab.map((v) => (
                  <span
                    key={v.kind}
                    className="rounded bg-[var(--hover)] px-1.5 py-0.5 text-[var(--muted)]"
                  >
                    {v.kind} ×{v.count}
                  </span>
                ))}
                <span className="text-[var(--muted)]">
                  {t("graph.rels.pairs", { n: relStats.pairs })}
                </span>
              </div>
            </Card>
          )}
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