/** Items whose text contains every whitespace-separated word, ignoring case. */
export function filterByTerms<T>(items: T[], query: string, text: (item: T) => string): T[] {
  const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (terms.length === 0) return items;
  return items.filter((item) => {
    const lowered = text(item).toLowerCase();
    return terms.every((term) => lowered.includes(term));
  });
}
