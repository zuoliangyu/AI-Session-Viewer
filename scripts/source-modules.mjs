const sourceRoot = new URL("../src/", import.meta.url).href;

/**
 * The file behind an import without extension inside `src/`, which Vite
 * resolves but Node does not; null for every other import. For the
 * `registerHooks` resolvers of the checks that run production modules.
 */
export function sourceModuleUrl(specifier, parentUrl) {
  if (!parentUrl?.startsWith(sourceRoot) || !/^\.\.?\//.test(specifier) || /\.\w+$/.test(specifier)) return null;
  return new URL(`${specifier}.ts`, parentUrl).href;
}
