import { useEffect, useRef, type ReactElement } from "react";

interface N3 {
  id: string;
  unit_type: string;
  gist: string;
  importance: number;
}
interface E3 {
  source: string;
  target: string;
}

const COLOR: Record<string, string> = {
  crystal: "#19644B",
  learning: "#B45309",
  context: "#646760",
};

/** 3D 投影（软件实现、无 WebGL 依赖）：斐波那契球面布点 + 拖拽旋转 + 正交投影；
 * 深度用透明度与半径表达，边按端点连线。P5b 的可交付形态。 */
export default function Graph3D({
  nodes,
  edges,
}: {
  nodes: N3[];
  edges: E3[];
}): ReactElement {
  const ref = useRef<HTMLCanvasElement>(null);
  const rot = useRef({ x: 0.4, y: 0.6, drag: null as null | [number, number] });

  useEffect(() => {
    const cv = ref.current;
    if (!cv) return;
    const ctx = cv.getContext("2d");
    if (!ctx) return;
    let raf = 0;
    const n = Math.max(nodes.length, 1);
    const pos = nodes.map((node, i) => {
      const k = i + 0.5;
      const phi = Math.acos(1 - (2 * k) / n);
      const theta = Math.PI * (1 + Math.sqrt(5)) * k;
      return {
        x: Math.sin(phi) * Math.cos(theta),
        y: Math.cos(phi),
        z: Math.sin(phi) * Math.sin(theta),
        node,
      };
    });
    const idx = new Map(nodes.map((node, i) => [node.id, i]));
    // 枢纽标签预算（重要度降序前 8）+ 悬停/点击钉选标签
    const hubOrder = nodes
      .map((_, i) => i)
      .sort((a, b) => nodes[b].importance - nodes[a].importance);
    const hubs = new Set(hubOrder.slice(0, Math.min(8, hubOrder.length)));
    const styles = getComputedStyle(document.documentElement);
    const fg = styles.getPropertyValue("--fg").trim() || "#20242b";
    const panel = styles.getPropertyValue("--panel").trim() || "#161c24";
    const accent = styles.getPropertyValue("--accent").trim() || "#6366f1";
    let hovered = -1;
    let pinned = -1;
    let proj: { x: number; y: number; z: number; node: N3 }[] = [];
    const draw = () => {
      const w = cv.clientWidth;
      const h = cv.clientHeight;
      cv.width = w * devicePixelRatio;
      cv.height = h * devicePixelRatio;
      ctx.setTransform(devicePixelRatio, 0, 0, devicePixelRatio, 0, 0);
      ctx.clearRect(0, 0, w, h);
      const { x: rx, y: ry } = rot.current;
      const cx = Math.cos(ry);
      const sx = Math.sin(ry);
      const cy = Math.cos(rx);
      const sy = Math.sin(rx);
      const scale = Math.min(w, h) * 0.36;
      proj = pos.map((p) => {
        const x1 = p.x * cx - p.z * sx;
        const z1 = p.x * sx + p.z * cx;
        const y1 = p.y * cy - z1 * sy;
        const z2 = p.y * sy + z1 * cy;
        return { x: w / 2 + x1 * scale, y: h / 2 + y1 * scale, z: z2, node: p.node };
      });
      ctx.lineWidth = 1;
      ctx.strokeStyle = "rgba(154,157,148,0.35)";
      for (const e of edges) {
        const a = idx.get(e.source);
        const b = idx.get(e.target);
        if (a === undefined || b === undefined) continue;
        ctx.beginPath();
        ctx.moveTo(proj[a].x, proj[a].y);
        ctx.lineTo(proj[b].x, proj[b].y);
        ctx.stroke();
      }
      const order = [...proj].sort((a, b) => a.z - b.z);
      for (const p of order) {
        const depth = (p.z + 1) / 2;
        ctx.beginPath();
        ctx.arc(p.x, p.y, 2.5 + depth * 3.5, 0, Math.PI * 2);
        ctx.fillStyle = COLOR[p.node.unit_type] ?? "#161715";
        ctx.globalAlpha = 0.35 + depth * 0.65;
        ctx.fill();
        ctx.globalAlpha = 1;
      }
      // 标签：枢纽常标 + 悬停/点击钉选（屏空间小底盒，深度感知透明度）
      const labelIdx = new Set<number>(hubs);
      if (hovered >= 0) labelIdx.add(hovered);
      if (pinned >= 0) labelIdx.add(pinned);
      ctx.font = "10px system-ui, 'Microsoft YaHei', sans-serif";
      ctx.textBaseline = "middle";
      for (const i of labelIdx) {
        const p = proj[i];
        if (!p) continue;
        const depth = (p.z + 1) / 2;
        const text =
          p.node.gist.length > 14 ? p.node.gist.slice(0, 14) + "…" : p.node.gist || p.node.id;
        const tw = ctx.measureText(text).width;
        const bw = tw + 10;
        const bh = 15;
        let bx = p.x + 7;
        let by = p.y - bh - 5;
        if (bx + bw > w - 4) bx = p.x - bw - 7;
        if (by < 4) by = p.y + 8;
        ctx.globalAlpha = 0.6 + depth * 0.4;
        ctx.fillStyle = panel;
        ctx.fillRect(bx, by, bw, bh);
        ctx.fillStyle = fg;
        ctx.fillText(text, bx + 5, by + bh / 2 + 0.5);
        ctx.globalAlpha = 1;
      }
      // 悬停/钉选环（accent 描边）
      for (const i of [pinned, hovered]) {
        if (i < 0 || !proj[i]) continue;
        const p = proj[i];
        ctx.beginPath();
        ctx.arc(p.x, p.y, 4 + ((p.z + 1) / 2) * 3.5 + 2.5, 0, Math.PI * 2);
        ctx.strokeStyle = accent;
        ctx.lineWidth = 1.5;
        ctx.stroke();
      }
      // 自转在悬停时暂停（否则标签追着节点跑）
      if (!rot.current.drag && hovered < 0) rot.current.y += 0.0016;
      raf = requestAnimationFrame(draw);
    };
    draw();
    let downAt: [number, number] | null = null;
    const hitAt = (mx: number, my: number): number => {
      // 从前往后命中（z 大者后画、在前景）
      const order = proj.map((_, i) => i).sort((a, b) => proj[b].z - proj[a].z);
      for (const i of order) {
        const p = proj[i];
        const r = 2.5 + ((p.z + 1) / 2) * 3.5;
        if (Math.hypot(p.x - mx, p.y - my) <= r + 4) return i;
      }
      return -1;
    };
    const down = (e: MouseEvent) => {
      rot.current.drag = [e.clientX, e.clientY];
      downAt = [e.clientX, e.clientY];
    };
    const move = (e: MouseEvent) => {
      const d = rot.current.drag;
      if (!d) {
        const rect = cv.getBoundingClientRect();
        hovered = hitAt(e.clientX - rect.left, e.clientY - rect.top);
        cv.style.cursor = hovered >= 0 ? "pointer" : "grab";
        return;
      }
      rot.current.y += (e.clientX - d[0]) * 0.005;
      rot.current.x += (e.clientY - d[1]) * 0.005;
      rot.current.drag = [e.clientX, e.clientY];
    };
    const up = (e: MouseEvent) => {
      const d0 = downAt;
      downAt = null;
      rot.current.drag = null;
      // 位移 <3px 算点击：钉选/取消钉选悬停节点；点空白取消钉选
      if (d0 && Math.hypot(e.clientX - d0[0], e.clientY - d0[1]) < 3) {
        if (hovered >= 0) pinned = pinned === hovered ? -1 : hovered;
        else pinned = -1;
      }
    };
    cv.addEventListener("mousedown", down);
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
    return () => {
      cancelAnimationFrame(raf);
      cv.removeEventListener("mousedown", down);
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
  }, [nodes, edges]);

  return (
    <canvas
      ref={ref}
      className="h-[420px] w-full cursor-grab rounded-lg border border-[var(--border)] bg-[var(--panel)]"
    />
  );
}