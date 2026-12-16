import type { Root, RootContent } from "hast";

// Only decorate unambiguous literal ranges. If a match is part of syntax,
// a hidden URL or code, keep the exact source view with its navigation mark.
export function decorateMatches(source: string, offsets: number[], length: number, active?: number) {
  return () => (tree: Root) => {
    let next = 0;
    function walk(parent: Root | Extract<RootContent, { type: "element" }>) {
      const result: RootContent[] = [];
      for (const node of parent.children) {
        if (node.type === "element" && node.tagName !== "code" && node.tagName !== "pre") walk(node);
        const start = node.position?.start.offset;
        if (node.type !== "text" || start == null || next >= offsets.length ||
          source.slice(start, start + node.value.length) !== node.value) {
          result.push(node);
          continue;
        }
        let cursor = 0;
        while (next < offsets.length) {
          const at = offsets[next] - start;
          if (at < cursor || at + length > node.value.length) break;
          result.push({ type: "text", value: node.value.slice(cursor, at) });
          result.push({
            type: "element", tagName: "mark",
            properties: offsets[next] === active ? { "data-find-active": "true" } : {},
            children: [{ type: "text", value: node.value.slice(at, at + length) }],
          });
          next++;
          cursor = at + length;
        }
        result.push({ type: "text", value: node.value.slice(cursor) });
      }
      if (parent.type === "root") parent.children = result;
      else parent.children = result.filter((node) => node.type !== "doctype");
    }
    walk(tree);
    if (next !== offsets.length) {
      const children: RootContent[] = [];
      let cursor = 0;
      for (const at of offsets) {
        children.push({ type: "text", value: source.slice(cursor, at) });
        children.push({
          type: "element", tagName: "mark",
          properties: at === active ? { "data-find-active": "true" } : {},
          children: [{ type: "text", value: source.slice(at, at + length) }],
        });
        cursor = at + length;
      }
      children.push({ type: "text", value: source.slice(cursor) });
      tree.children = [{ type: "element", tagName: "div", properties: { className: ["whitespace-pre-wrap"] },
        children: children.filter((node) => node.type !== "doctype") }];
    }
  };
}
