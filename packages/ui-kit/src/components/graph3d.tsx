import { useEffect, useRef, type ReactElement } from "react";

interface N3 {
  id: string;
  unit_type: string;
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
      const proj = pos.map((p) => {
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
      if (!rot.current.drag) rot.current.y += 0.0016;
      raf = requestAnimationFrame(draw);
    };
    draw();
    const down = (e: MouseEvent) => {
      rot.current.drag = [e.clientX, e.clientY];
    };
    const move = (e: MouseEvent) => {
      const d = rot.current.drag;
      if (!d) return;
      rot.current.y += (e.clientX - d[0]) * 0.005;
      rot.current.x += (e.clientY - d[1]) * 0.005;
      rot.current.drag = [e.clientX, e.clientY];
    };
    const up = () => {
      rot.current.drag = null;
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