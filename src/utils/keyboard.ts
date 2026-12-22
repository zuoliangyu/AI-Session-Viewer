/** Whether a key belongs to an input method that is still composing text.
 *  WebKit reports the Enter that commits a composition after it has ended,
 *  so `isComposing` is false there and only keyCode 229 identifies it. */
export function isImeKey(event: { isComposing: boolean; keyCode: number }): boolean {
  return event.isComposing || event.keyCode === 229;
}

/** Command is the shortcut modifier on macOS, where Ctrl+P / Ctrl+K are text
 *  editing keys; every other platform uses Ctrl. */
export function isApplePlatform(platform = globalThis.navigator?.platform ?? ""): boolean {
  return /^(Mac|iP(hone|ad|od))/.test(platform);
}

export function hasShortcutModifier(
  event: { ctrlKey: boolean; metaKey: boolean; altKey: boolean },
  apple = isApplePlatform(),
): boolean {
  return !event.altKey && (apple ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey);
}

/** Label of a shortcut with the platform's modifier, e.g. "Ctrl+P" or "⌘P". */
export function shortcutLabel(key: string, apple = isApplePlatform()): string {
  return apple ? `⌘${key}` : `Ctrl+${key}`;
}
