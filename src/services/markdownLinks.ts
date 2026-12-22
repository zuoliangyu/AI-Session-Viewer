/** Conversation text must not navigate the privileged desktop WebView. */
export function safeMarkdownHref(href: string | undefined): string | null {
  if (!href || /[\u0000-\u0020\u007f\\]/.test(href)) return null;
  if (href.startsWith("#")) return href;
  try {
    const url = new URL(href.startsWith("//") ? `https:${href}` : href);
    if (!["http:", "https:", "mailto:"].includes(url.protocol)) return null;
    if (url.username || url.password) return null;
    return url.href;
  } catch {
    return null;
  }
}

export type MarkdownImage =
  | { kind: "inline"; src: string }
  | { kind: "remote"; src: string; host: string }
  | { kind: "unavailable" };

/** Conversation text is untrusted: a remote image tells its server who opened
 *  the session, so it needs a click. Embedded images load nothing. */
export function markdownImage(src: string | undefined): MarkdownImage {
  if (!src) return { kind: "unavailable" };
  if (/^data:image\//i.test(src)) return { kind: "inline", src };
  try {
    const url = new URL(src.startsWith("//") ? `https:${src}` : src);
    if (["http:", "https:"].includes(url.protocol) && !url.username && !url.password) {
      return { kind: "remote", src: url.href, host: url.host };
    }
  } catch { /* relative and local paths have no page to resolve against */ }
  return { kind: "unavailable" };
}

export async function openMarkdownExternalLink(href: string): Promise<void> {
  const safeHref = safeMarkdownHref(href);
  if (!safeHref || safeHref.startsWith("#")) return;
  const { open } = await import("@tauri-apps/plugin-shell");
  await open(safeHref);
}
