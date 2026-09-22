import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Tauri がフロントエンドを読み込む前提の設定。
// - clearScreen: false … cargo 側のビルドログを潰さない
// - strictPort      … tauri.conf.json の devUrl と必ず一致させる
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: { ignored: ["**/src-tauri/**"] },
  },
  build: {
    target: "es2021",
    sourcemap: true,
  },
});
