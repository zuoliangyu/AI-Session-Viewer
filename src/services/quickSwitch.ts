/** Text of an entry in the quick switcher; the label weighs most. */
export interface Matchable {
  label: string;
  /** Secondary text shown with the entry, e.g. a path. */
  detail?: string;
  /** Extra words that find the entry without being shown. */
  keywords?: string;
}

/** Full-width letters, case and compatibility forms compare equal. */
function normalize(text: string): string {
  return text.normalize("NFKC").toLowerCase();
}

/** Words of a query. `\s` includes the full-width space Chinese input types. */
export function queryWords(query: string): string[] {
  return normalize(query).split(/\s+/).filter(Boolean);
}

/** Score of one word in one text; 0 = no match. */
function wordScore(word: string, text: string): number {
  const index = text.indexOf(word);
  if (index === 0) return word.length === text.length ? 100 : 80;
  if (index > 0) return /[\p{L}\p{N}]/u.test(text[index - 1]) ? 50 : 60;
  // Characters in order but apart: "asv" in "ai-session-viewer", "会移" in
  // "会话迁移". Latin letters must start at a word, or long paths would match
  // almost anything.
  const chars = [...word];
  if (chars.length < 2) return 0;
  const anywhere = /\p{Script=Han}/u.test(chars[0]);
  let best = 0;
  for (let start = text.indexOf(chars[0]); start >= 0; start = text.indexOf(chars[0], start + 1)) {
    if (!anywhere && start > 0 && /[\p{L}\p{N}]/u.test(text[start - 1])) continue;
    let position = start;
    let matched = 1;
    while (matched < chars.length) {
      position = text.indexOf(chars[matched], position + 1);
      if (position < 0) break;
      matched++;
    }
    if (matched < chars.length) break; // Later starts have even less text left.
    best = Math.max(best, 30 - Math.floor((position - start) / chars.length), 1);
  }
  return best;
}

/** Entries that contain every word, best first; ties keep the given order. */
export function rankMatches<T extends Matchable>(items: T[], query: string, limit: number): T[] {
  const words = queryWords(query);
  if (words.length === 0) return items.slice(0, limit);
  const scored: { item: T; score: number }[] = [];
  for (const item of items) {
    const label = normalize(item.label);
    const keywords = normalize(item.keywords ?? "");
    const detail = normalize(item.detail ?? "");
    let score = 0;
    for (const word of words) {
      const best = Math.max(wordScore(word, label), wordScore(word, keywords) * 0.8, wordScore(word, detail) * 0.6);
      if (best === 0) { score = 0; break; }
      score += best;
    }
    if (score > 0) scored.push({ item, score });
  }
  return scored.sort((a, b) => b.score - a.score).slice(0, limit).map(({ item }) => item);
}
