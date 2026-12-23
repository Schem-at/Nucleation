import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { wgslVitePlugin } from "@vgpu/wgsl/loader-vite";

const mcpTarget = process.env.NUCLEATION_MCP_URL ?? "http://127.0.0.1:2565";

export default defineConfig({
  plugins: [react(), wgslVitePlugin()],
  resolve: {
    dedupe: ["nucleation"],
  },
  build: {
    target: "esnext",
    outDir: "dist",
    emptyOutDir: true,
  },
  worker: {
    format: "es",
  },
  server: {
    host: "127.0.0.1",
    port: 5179,
    proxy: {
      "/api": { target: mcpTarget, changeOrigin: true },
      "/events": { target: mcpTarget, changeOrigin: true },
      "/mcp": { target: mcpTarget, changeOrigin: true },
      "/health": { target: mcpTarget, changeOrigin: true },
    },
  },
});
