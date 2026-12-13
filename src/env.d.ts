/// <reference types="vite/client" />

/// Compile-time constant: true when building for Tauri, false for web
declare const __IS_TAURI__: boolean;

declare module "virtual:prism-grammars" {
  const grammars: [string[], () => Promise<{ default: unknown }>][];
  export default grammars;
}
