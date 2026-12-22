/**
 * Split a global search query the way the backend does (`parse_terms` in
 * session-core/src/search.rs): whitespace separates terms, a double quote at
 * the start of a term opens an exact phrase.
 */
export function parseSearchTerms(query: string): string[] {
  const terms: string[] = [];
  let rest = query.trimStart();
  while (rest) {
    let term: string;
    if (rest.startsWith('"')) {
      const end = rest.indexOf('"', 1);
      term = end < 0 ? rest.slice(1) : rest.slice(1, end);
      rest = end < 0 ? "" : rest.slice(end + 1);
    } else {
      const end = rest.search(/\s/);
      term = end < 0 ? rest : rest.slice(0, end);
      rest = end < 0 ? "" : rest.slice(end);
    }
    rest = rest.trimStart();
    term = term.toLowerCase();
    if (term.trim() && !terms.includes(term)) terms.push(term);
  }
  return terms;
}

/** Cut `text` into plain and matching pieces; overlapping matches are merged. */
export function splitMatches(text: string, terms: string[]): Array<{ text: string; match: boolean }> {
  const lowered = text.toLowerCase();
  // A character whose lowercase has another length would shift every offset.
  if (lowered.length !== text.length) return [{ text, match: false }];
  const ranges: Array<[number, number]> = [];
  for (const term of terms) {
    // Tool arguments are JSON, where `C:\a` reads `C:\\a`.
    for (const form of new Set([term, JSON.stringify(term).slice(1, -1)])) {
      for (let at = lowered.indexOf(form); at >= 0; at = lowered.indexOf(form, at + form.length)) {
        ranges.push([at, at + form.length]);
      }
    }
  }
  ranges.sort((a, b) => a[0] - b[0] || a[1] - b[1]);

  const parts: Array<{ text: string; match: boolean }> = [];
  let cursor = 0;
  for (let i = 0; i < ranges.length;) {
    const start = ranges[i][0];
    let end = ranges[i][1];
    while (++i < ranges.length && ranges[i][0] <= end) end = Math.max(end, ranges[i][1]);
    if (start > cursor) parts.push({ text: text.slice(cursor, start), match: false });
    parts.push({ text: text.slice(start, end), match: true });
    cursor = end;
  }
  if (cursor < text.length) parts.push({ text: text.slice(cursor), match: false });
  return parts;
}
