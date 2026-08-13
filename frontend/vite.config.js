import { existsSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

const __dirname = dirname(fileURLToPath(import.meta.url));

// 读取仓库根目录 .env，让 Vite 代理与后端共享 API_KEY（不覆盖已有环境变量）
function loadParentEnv(filePath) {
  if (!existsSync(filePath)) return;
  for (const line of readFileSync(filePath, "utf8").split("\n")) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;
    const eq = trimmed.indexOf("=");
    if (eq <= 0) continue;
    const key = trimmed.slice(0, eq).trim();
    let value = trimmed.slice(eq + 1).trim();
    if (
      (value.startsWith('"') && value.endsWith('"')) ||
      (value.startsWith("'") && value.endsWith("'"))
    ) {
      value = value.slice(1, -1);
    }
    if (process.env[key] === undefined) {
      process.env[key] = value;
    }
  }
}

loadParentEnv(resolve(__dirname, "../.env"));

const backendUrl = process.env.BACKEND_URL ?? "http://127.0.0.1:3100";
const apiKey = process.env.API_KEY;
// 把同一个 API_KEY 注入构建产物（__VL_API_KEY__），让生产模式(make start，Rust 托管 dist)
// 下的前端也能在请求里带上 x-api-key；dev 代理已单独注入，这里不影响它。
const apiKeyDefine = JSON.stringify(apiKey ?? "");

export default defineConfig({
  plugins: [react()],
  define: {
    __VL_API_KEY__: apiKeyDefine,
  },
  server: {
    host: "127.0.0.1",
    port: 5173,
    strictPort: true,
    proxy: {
      "/api": {
        target: backendUrl,
        changeOrigin: true,
        headers: apiKey ? { "x-api-key": apiKey } : {}
      },
      "/health": { target: backendUrl, changeOrigin: true }
    }
  }
});