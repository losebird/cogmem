import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// 构建产物直接焊入守护进程二进制（rust-embed #[folder = "ui"]）。
// base "/ui/"：资产引用绝对路径，页面挂 /ui 与 /ui/ 都能正确加载。
export default defineConfig({
  plugins: [react(), tailwindcss()],
  base: "/ui/",
  build: {
    outDir: "../../crates/cogmem-server/ui",
    emptyOutDir: true,
  },
  server: {
    port: 5173,
    proxy: {
      "/v1": { target: "http://127.0.0.1:8787", changeOrigin: true },
    },
  },
  // preview 验证与 dev 同源代理同一守护进程端口（本地回环，铁律 7）；
  // 目标端口可经 COGMEM_PREVIEW_TARGET 覆盖（隔离验证实例不用默认 8787）
  preview: {
    port: 4173,
    proxy: {
      "/v1": {
        target:
          (globalThis as { process?: { env?: Record<string, string> } }).process
            ?.env?.COGMEM_PREVIEW_TARGET || "http://127.0.0.1:8787",
        changeOrigin: true,
      },
    },
  },
});