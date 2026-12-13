import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import path from "path";
import { readdirSync } from "node:fs";
import { createRequire } from "node:module";

const host = process.env.TAURI_DEV_HOST;

// Build literal imports from the installed PrismLight grammars, not the
// highlighter's larger catalogue. Aliases share one loader per language.
const load = createRequire(import.meta.url);
const grammars = path.join(path.dirname(load.resolve("refractor/core")), "lang");
const loaders: string[] = [];
for (const file of readdirSync(grammars)) {
  if (!file.endsWith(".js")) continue;
  const grammar = load(path.join(grammars, file));
  const names = [grammar.displayName, ...grammar.aliases];
  const specifier = JSON.stringify(`refractor/lang/${file}`);
  loaders.push(`[${JSON.stringify(names)}, () => import(${specifier})]`);
}

const grammarModule = "virtual:prism-grammars";

export default defineConfig(async () => {
  const pkg = await import("./package.json", { with: { type: "json" } });
  return {
    plugins: [react(), {
      name: "prism-grammars",
      resolveId(id) {
        if (id === grammarModule) return "\0" + id;
      },
      load(id) {
        if (id === "\0" + grammarModule) return `export default [${loaders.join(",")}];`;
      },
    }],
    resolve: {
      alias: {
        "@": path.resolve(__dirname, "./src"),
      },
    },
    define: {
      __IS_TAURI__: JSON.stringify(!!process.env.TAURI_ENV_PLATFORM),
      __APP_VERSION__: JSON.stringify(pkg.default.version),
    },
    build: {
      target: "es2022",
      rollupOptions: {
        output: {
          manualChunks(id) {
            if (!id.includes("node_modules")) {
              return;
            }
            if (
              id.includes("react-markdown") ||
              id.includes("remark-gfm") ||
              id.includes("rehype")
            ) {
              return "markdown-vendor";
            }
            // Don't let the broad React rule pull Prism into the entry bundle.
            if (id.includes("react-syntax-highlighter")) return;
            if (id.includes("recharts") || id.includes("d3-")) {
              return "charts-vendor";
            }
            if (id.includes("lucide-react")) {
              return "icons-vendor";
            }
            if (id.includes("react-router") || id.includes("@tanstack/")) {
              return "routing-vendor";
            }
            if (
              id.includes("react") ||
              id.includes("scheduler") ||
              id.includes("zustand")
            ) {
              return "react-vendor";
            }
          },
        },
      },
    },
    clearScreen: false,
    server: {
      port: 1420,
      strictPort: true,
      host: host || false,
      hmr: host
        ? {
            protocol: "ws",
            host,
            port: 1421,
          }
        : undefined,
      watch: {
        ignored: ["**/src-tauri/**"],
      },
    },
  };
});
