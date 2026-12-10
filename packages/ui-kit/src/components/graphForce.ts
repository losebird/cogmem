/**
 * graphForce — 知识图谱的确定性力导向布局（P5 重设计）。
 *
 * 手写实现（不引 d3/cytoscape 依赖），纯数学、无 React/DOM，便于审阅与复用：
 *  - 速度积分 + 摩擦阻尼（d3-force 的 velocityDecay 同构）；
 *  - 短程斥力经均匀空间网格做邻域裁剪 → O(n·k) 而非 O(n²)，10k 节点可跑；
 *  - 连线弹簧：rest 长度与刚度随边 confidence 变化（高置信度拉得更拢）；
 *  - 微弱原点引力 + 微弱社区向心，保持簇的可读分离；
 *  - alpha 冷却把 tick 数收敛到有界，加载时不阻塞主线程（配合分帧调用）。
 *
 * 确定性：固定 PRNG 种子 + 节点按 id 稳定排序 ⇒ 同一份图永远得到同一布局，
 * 刷新不跳动。布局在世界坐标（原点居中）计算，由视图做 fit-to-view 映射到屏幕。
 */

/** 布局/物理常数（世界单位；改这里即可整体调布局气质）。 */
const REPULSIVE_RANGE = 82; // 斥力作用半径（= 网格边长）
const REPULSIVE_K = 11; // 斥力强度（线性衰减峰值）
const COLLIDE_K = 0.55; // 重叠硬分离系数
const SPRING_REST = 58; // 弹簧原长基准
const SPRING_K = 0.045; // 弹簧刚度基准
const GRAVITY = 0.018; // 原点引力
const COHESION = 0.012; // 社区向心
const FRICTION = 0.6; // 每 tick 速度乘子（1 - velocityDecay）
const MAX_VELOCITY = 14; // 速度钳制，防爆炸
const GOLDEN_ANGLE = 2.399963229728653; // 黄金角（叶序布种）

export interface ForceNode {
  id: string;
  x: number;
  y: number;
  vx: number;
  vy: number;
  r: number; // 世界半径（碰撞 + 渲染共用同一真值）
  community: number;
}

export interface ForceEdge {
  a: number; // 节点下标
  b: number;
  w: number; // confidence（0..1）
}

export interface ForceSim {
  nodes: ForceNode[];
  edges: ForceEdge[];
  /** 节点 id → sim 下标（渲染/命中测试用；与 nodes 同序，确定性）。 */
  indexOf: Map<string, number>;
  alpha: number;
  tick(): void;
  converged: boolean;
  /** 外部重热（节点拖拽等）：抬升 alpha 恢复退火收敛。 */
  reheat(a: number): void;
}

/** mulberry32：小而快的确定性 PRNG。 */
export function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a |= 0;
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const clamp01 = (v: number) => (v < 0 ? 0 : v > 1 ? 1 : v);

/** Andrew 单调链凸包；<3 点原样返回（调用方自行退化处理）。 */
export function convexHull(pts: { x: number; y: number }[]): { x: number; y: number }[] {
  if (pts.length < 3) return pts.slice();
  const p = pts.slice().sort((u, v) => u.x - v.x || u.y - v.y);
  const cross = (o: { x: number; y: number }, a: { x: number; y: number }, b: { x: number; y: number }) =>
    (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x);
  const lower: { x: number; y: number }[] = [];
  for (const q of p) {
    while (lower.length >= 2 && cross(lower[lower.length - 2], lower[lower.length - 1], q) <= 0) lower.pop();
    lower.push(q);
  }
  const upper: { x: number; y: number }[] = [];
  for (let i = p.length - 1; i >= 0; i--) {
    const q = p[i];
    while (upper.length >= 2 && cross(upper[upper.length - 2], upper[upper.length - 1], q) <= 0) upper.pop();
    upper.push(q);
  }
  lower.pop();
  upper.pop();
  return lower.concat(upper);
}

interface SeedNode {
  id: string;
  community: number;
  degree: number;
  importance: number;
}
interface SeedEdge {
  source: string;
  target: string;
  confidence: number;
}

/**
 * 构建力导向模拟器。nodes/edges 来自 /v1/graph/overview（REST 契约不变）。
 * 半径 r 在此统一计算（重要度 + 度归一化），渲染与碰撞共用，保证视觉层级一致。
 */
/** 力参数（模块常量为基准；spread 放大布局尺度：斥力域/弹簧原长/播种半径）。 */
interface ForceParams {
  cell: number;
  repK: number;
  collideK: number;
  restBase: number;
  springK: number;
  gravity: number;
}

export function createForceSim(nodes: SeedNode[], edges: SeedEdge[], spread = 1): ForceSim {
  // 稳定顺序（按 id），保证确定性。
  const order = nodes.map((_, i) => i).sort((i, j) => (nodes[i].id < nodes[j].id ? -1 : nodes[i].id > nodes[j].id ? 1 : 0));
  const sorted = order.map((i) => nodes[i]);
  const indexOf = new Map<string, number>();
  sorted.forEach((n, i) => indexOf.set(n.id, i));
  const params: ForceParams = {
    cell: REPULSIVE_RANGE * spread,
    repK: REPULSIVE_K,
    collideK: COLLIDE_K,
    restBase: SPRING_REST * spread,
    springK: SPRING_K,
    gravity: GRAVITY,
  };

  // 归一化基准。
  let maxImp = 0;
  let maxDeg = 1;
  for (const n of sorted) {
    if (n.importance > maxImp) maxImp = n.importance;
    if (n.degree > maxDeg) maxDeg = n.degree;
  }

  const rng = mulberry32(0xc0ffee);
  const fnodes: ForceNode[] = sorted.map((n) => {
    const impN = maxImp > 0 ? clamp01(n.importance / maxImp) : 0;
    const degN = Math.sqrt(clamp01(n.degree / maxDeg));
    // 半径 3..10：度/重要度只决定轻微层级差，避免密集图里枢纽圆点压屏
    const r = 3 + 7 * (0.6 * impN + 0.4 * degN);
    return { id: n.id, x: 0, y: 0, vx: 0, vy: 0, r, community: n.community };
  });

  seedPositions(fnodes, rng, spread);

  const fedges: ForceEdge[] = [];
  const seen = new Set<string>();
  for (const e of edges) {
    const a = indexOf.get(e.source);
    const b = indexOf.get(e.target);
    if (a === undefined || b === undefined || a === b) continue;
    const key = a < b ? `${a}:${b}` : `${b}:${a}`;
    if (seen.has(key)) continue;
    seen.add(key);
    fedges.push({ a, b, w: clamp01(e.confidence) });
  }

  const totalTicks = fnodes.length <= 800 ? 260 : fnodes.length <= 3000 ? 180 : 120;
  const alphaDecay = 1 - Math.pow(0.001, 1 / totalTicks);
  let alpha = 1;
  const sim: ForceSim = {
    nodes: fnodes,
    edges: fedges,
    indexOf,
    alpha: 1,
    get converged() {
      return alpha <= 0.001;
    },
    tick() {
      alpha = step(fnodes, fedges, alphaDecay, alpha, params);
      sim.alpha = alpha;
    },
    reheat(a: number) {
      alpha = Math.max(alpha, a);
    },
  };
  return sim;
}

/** 叶序布种：社区质心排布 + 社区内黄金角螺旋；孤立节点（无社区）中央叶序盘。 */
function seedPositions(nodes: ForceNode[], rng: () => number, spread = 1): void {
  const byComm = new Map<number, number[]>();
  const iso: number[] = [];
  nodes.forEach((n, i) => {
    if (n.community >= 0) {
      const arr = byComm.get(n.community) ?? [];
      arr.push(i);
      byComm.set(n.community, arr);
    } else {
      iso.push(i);
    }
  });

  if (byComm.size === 0) {
    // 全部孤立：中央叶序盘，读作「记忆星野」而非一环。
    phyllotaxis(nodes, iso, 0, 0, (26 + 7 * Math.sqrt(iso.length)) * spread, rng);
    return;
  }

  const comms = [...byComm.keys()].sort((a, b) => a - b);
  const ringR = (60 + 26 * Math.sqrt(nodes.length)) * spread;
  comms.forEach((c, i) => {
    const members = byComm.get(c)!;
    const ang = (2 * Math.PI * i) / comms.length - Math.PI / 2;
    const ccx = comms.length > 1 ? ringR * Math.cos(ang) : 0;
    const ccy = comms.length > 1 ? ringR * Math.sin(ang) * 0.82 : 0;
    phyllotaxis(nodes, members, ccx, ccy, (22 + 6 * Math.sqrt(members.length)) * spread, rng);
  });
  if (iso.length > 0) {
    // 孤立节点撒在社区环外圈，力导向会再收编。
    const outer = ringR + 90 * spread;
    iso.forEach((idx, j) => {
      const ang = (2 * Math.PI * j) / iso.length + rng() * 0.5;
      nodes[idx].x = outer * Math.cos(ang);
      nodes[idx].y = outer * Math.sin(ang) * 0.82;
    });
  }
}

function phyllotaxis(
  nodes: ForceNode[],
  idxs: number[],
  cx: number,
  cy: number,
  spread: number,
  rng: () => number,
): void {
  const count = idxs.length;
  idxs.forEach((idx, j) => {
    const a = j * GOLDEN_ANGLE + rng() * 0.2;
    const r = spread * Math.sqrt((j + 0.5) / Math.max(count, 1));
    nodes[idx].x = cx + r * Math.cos(a);
    nodes[idx].y = cy + r * Math.sin(a);
  });
}

const gridKey = (cx: number, cy: number) => (cx + 32768) * 65536 + (cy + 32768);

/** 单个 tick：斥力（网格邻域）→ 弹簧 → 引力/向心 → 积分。返回新的 alpha。 */
function step(
  nodes: ForceNode[],
  edges: ForceEdge[],
  alphaDecay: number,
  alpha: number,
  p: ForceParams,
): number {
  const n = nodes.length;
  if (n === 0 || alpha <= 0.001) return alpha;

  // 1) 空间网格。
  const cell = p.cell;
  const grid = new Map<number, number[]>();
  for (let i = 0; i < n; i++) {
    const key = gridKey(Math.floor(nodes[i].x / cell), Math.floor(nodes[i].y / cell));
    const arr = grid.get(key);
    if (arr) arr.push(i);
    else grid.set(key, [i]);
  }

  // 2) 斥力 + 碰撞（每对只算一次）。
  for (let i = 0; i < n; i++) {
    const a = nodes[i];
    const cx = Math.floor(a.x / cell);
    const cy = Math.floor(a.y / cell);
    for (let gx = cx - 1; gx <= cx + 1; gx++) {
      for (let gy = cy - 1; gy <= cy + 1; gy++) {
        const arr = grid.get(gridKey(gx, gy));
        if (!arr) continue;
        for (const j of arr) {
          if (j <= i) continue;
          const b = nodes[j];
          let dx = a.x - b.x;
          let dy = a.y - b.y;
          let d2 = dx * dx + dy * dy;
          if (d2 > cell * cell) continue;
          if (d2 < 1e-6) {
            // 重合：确定性微扰分开。
            dx = (i % 2 === 0 ? 1 : -1) * 0.5;
            dy = (j % 2 === 0 ? 1 : -1) * 0.5;
            d2 = dx * dx + dy * dy;
          }
          const d = Math.sqrt(d2);
          const ux = dx / d;
          const uy = dy / d;
          let mag = p.repK * (1 - d / cell);
          const minDist = a.r + b.r + 2;
          if (d < minDist) mag += p.collideK * (minDist - d);
          const fx = ux * mag * alpha;
          const fy = uy * mag * alpha;
          a.vx += fx;
          a.vy += fy;
          b.vx -= fx;
          b.vy -= fy;
        }
      }
    }
  }

  // 3) 弹簧（confidence 越高拉得越拢、越 stiff）。
  for (const e of edges) {
    const a = nodes[e.a];
    const b = nodes[e.b];
    const dx = b.x - a.x;
    const dy = b.y - a.y;
    const d = Math.sqrt(dx * dx + dy * dy) || 0.01;
    const rest = p.restBase * (1.25 - 0.5 * e.w);
    const k = p.springK * (0.4 + 0.6 * e.w);
    const f = (k * (d - rest) * alpha) / d;
    const fx = dx * f;
    const fy = dy * f;
    a.vx += fx;
    a.vy += fy;
    b.vx -= fx;
    b.vy -= fy;
  }

  // 4) 社区质心（向心力用）。
  const commSum = new Map<number, { x: number; y: number; n: number }>();
  for (const nd of nodes) {
    if (nd.community < 0) continue;
    const c = commSum.get(nd.community) ?? { x: 0, y: 0, n: 0 };
    c.x += nd.x;
    c.y += nd.y;
    c.n += 1;
    commSum.set(nd.community, c);
  }

  // 5) 引力/向心 + 积分。
  for (const nd of nodes) {
    nd.vx -= nd.x * p.gravity * alpha;
    nd.vy -= nd.y * p.gravity * alpha;
    if (nd.community >= 0) {
      const c = commSum.get(nd.community);
      if (c && c.n > 1) {
        nd.vx += (c.x / c.n - nd.x) * COHESION * alpha;
        nd.vy += (c.y / c.n - nd.y) * COHESION * alpha;
      }
    }
    nd.vx *= FRICTION;
    nd.vy *= FRICTION;
    const v = Math.hypot(nd.vx, nd.vy);
    if (v > MAX_VELOCITY) {
      nd.vx = (nd.vx / v) * MAX_VELOCITY;
      nd.vy = (nd.vy / v) * MAX_VELOCITY;
    }
    nd.x += nd.vx;
    nd.y += nd.vy;
  }

  return alpha + (0 - alpha) * alphaDecay;
}

/** 节点位置包围盒（fit-to-view 用）。 */
export function bounds(nodes: ForceNode[]): { minX: number; minY: number; maxX: number; maxY: number } {
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const nd of nodes) {
    if (nd.x - nd.r < minX) minX = nd.x - nd.r;
    if (nd.y - nd.r < minY) minY = nd.y - nd.r;
    if (nd.x + nd.r > maxX) maxX = nd.x + nd.r;
    if (nd.y + nd.r > maxY) maxY = nd.y + nd.r;
  }
  if (minX === Infinity) return { minX: -1, minY: -1, maxX: 1, maxY: 1 };
  return { minX, minY, maxX, maxY };
}