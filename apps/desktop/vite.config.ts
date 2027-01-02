import { resolve } from "node:path";
import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

export default defineConfig({
  base: "./",
  worker: { format: "es" },
  server: {
    host: "0.0.0.0",
    allowedHosts: true,
    cors: {
      origin: [
        /^https?:\/\/(?:(?:[^:]+\.)?localhost|127\.0\.0\.1|\[::1\])(?::\d+)?$/,
        /^tauri:\/\/localhost$/,
        /^capacitor:\/\/localhost$/,
      ],
      credentials: true,
    },
    proxy: process.env.VITE_DEV_API_PROXY
      ? {
          "/api": {
            target: process.env.VITE_DEV_API_PROXY,
            ws: true,
            timeout: 0,
            proxyTimeout: 0,
            configure(proxy) {
              // A LAN client must not become a local owner via the dev proxy.
              proxy.on("proxyReq", (outgoing, incoming) => {
                const peer = incoming.socket.remoteAddress;
                if (!["127.0.0.1", "::1", "::ffff:127.0.0.1"].includes(peer ?? "")) {
                  outgoing.setHeader("X-Forwarded-For", peer ?? "unknown");
                }
              });
            },
          },
        }
      : undefined,
  },
  plugins: [react(), tailwindcss()],
  esbuild: {
    target: "es2022",
  },
  optimizeDeps: {
    // Discover worker-only dependencies before the first preview opens.
    include: ["mammoth/mammoth.browser.js", "xlsx", "jszip", "@xmldom/xmldom"],
    esbuildOptions: {
      target: "es2022",
    },
  },
  build: {
    target: "es2022",
    sourcemap: false,
    rollupOptions: {
      input: {
        main: resolve(__dirname, "index.html"),
        "bot-screen": resolve(__dirname, "bot-screen.html"),
        screenbot: resolve(__dirname, "screenbot.html"),
        botdock: resolve(__dirname, "botdock.html"),
        "screen-control-overlay": resolve(__dirname, "screen-control-overlay.html"),
        "screen-control-confirm": resolve(__dirname, "screen-control-confirm.html"),
      },
      output: {
        manualChunks(id) {
          if (id.includes("node_modules/echarts") || id.includes("node_modules/zrender")) {
            return "echarts-vendor";
          }
          if (
            /\/src\/lib\/cn\.ts$/.test(id) ||
            /\/src\/components\/ui\/(Button|Spinner|Input|Badge|Card|Switch)\.tsx$/.test(id)
          ) {
            return "ui-core";
          }
          if (
            id.includes("node_modules/@radix-ui/react-dialog") ||
            id.includes("node_modules/@radix-ui/react-dropdown-menu") ||
            id.includes("node_modules/@radix-ui/react-popover") ||
            id.includes("node_modules/@radix-ui/react-tooltip") ||
            id.includes("node_modules/@floating-ui") ||
            id.includes("node_modules/react-remove-scroll")
          ) {
            return "radix-overlays";
          }
          if (id.includes("node_modules/lucide-react")) return "icons";
          if (id.includes("node_modules/react")) return "react-vendor";
          return undefined;
        },
      },
    },
  },
  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: ["./src/test/setup.ts"],
    // Let `?raw` imports of the design-system stylesheets resolve to real source
    // for WCAG contrast and GPU performance guard tests.
    css: { include: [/styles\/(tokens|glass|components|chat-transcript|mobile|entry)\.css/] },
  },
});
