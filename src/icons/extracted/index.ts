// Source brand marks, taken unchanged from cc-switch's `src/icons/extracted/`
// (https://github.com/farion1231/cc-switch), which in turn ships the
// lobe-icons set (https://github.com/lobehub/lobe-icons, MIT).
//
// - Marks without ids are inlined, so `currentColor` (Codex, Grok) follows
//   the text colour in light and dark mode.
// - Marks that define gradients / masks / filters by id (Gemini, Oh My Pi,
//   Antigravity) load as <img>: each copy is its own document, so ids never
//   collide when the same mark appears several times on a page.
import claude from "./claude.svg?raw";
import openai from "./openai.svg?raw";
import grok from "./grok.svg?raw";
import gemini from "./gemini.svg?url";
import omp from "./omp.svg?url";
import antigravity from "./antigravity.svg?url";

export const icons: Record<string, string> = { claude, openai, grok };

export const iconUrls: Record<string, string> = { gemini, omp, antigravity };
