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
  // vite preview 与 dev 同一代理（预览验证走同一数据面）
  preview: {
    port: 4173,
    proxy: {
      "/v1": { target: "http://127.0.0.1:8787", changeOrigin: true },
    },
  },
});