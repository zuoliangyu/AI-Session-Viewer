// 把仓库里的文档同步为官网页面，保持 docs/*.md 与 CHANGELOG.md 为唯一来源。
//
// - docs/*.md、docs/*.en.md、CHANGELOG.md -> src/content/docs/**（加 frontmatter，去掉 H1 与语言切换行）
// - 仓库内相对链接改写为站内地址；站点之外的文件改为 GitHub 链接
// - img/ -> public/img/，public/logo.png -> src/assets/logo.png，应用图标 -> public/favicon.png
//
// 生成的文件已加入 website/.gitignore，不要直接编辑，改仓库原文档即可。

import { cp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { dirname, posix, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { base, REPO_URL } from '../site.config.mjs';

const websiteDir = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const repoRoot = resolve(websiteDir, '..');
const docsOut = resolve(websiteDir, 'src/content/docs');

/** 仓库文件 -> 站点 slug。英文页放在 en/ 下；只有中文的页面由 Starlight 回退显示中文。 */
const PAGES = [
  { src: 'docs/features.md', slug: 'guide/features' },
  { src: 'docs/features.en.md', slug: 'en/guide/features' },
  { src: 'docs/screenshots.md', slug: 'guide/screenshots' },
  { src: 'docs/screenshots.en.md', slug: 'en/guide/screenshots' },
  { src: 'docs/deployment.md', slug: 'guide/deployment' },
  { src: 'docs/deployment.en.md', slug: 'en/guide/deployment' },
  { src: 'docs/development.md', slug: 'guide/development' },
  { src: 'docs/development.en.md', slug: 'en/guide/development' },
  { src: 'docs/dependency-security.md', slug: 'guide/dependency-security' },
  {
    src: 'CHANGELOG.md',
    slug: 'changelog',
    title: '更新日志',
    description: 'AI Session Viewer 各版本的新增功能、改动与修复。',
    toc: { min: 2, max: 2 },
  },
];

/** 链接目标 -> slug。README 对应首页。 */
const LINK_TARGETS = new Map(PAGES.map((p) => [p.src, p.slug]));
LINK_TARGETS.set('README.md', '');
LINK_TARGETS.set('README.en.md', 'en/');

/** 生成目录，每次同步前清空 */
const GENERATED = ['guide', 'en/guide', 'changelog.md'];

function pageUrl(slug) {
  if (!slug) return base;
  return `${base}${slug.replace(/\/?$/, '/')}`;
}

/** 改写一个出现在 srcFile 中的 URL */
function rewriteUrl(url, srcFile) {
  if (/^[a-z][a-z0-9+.-]*:/i.test(url) || url.startsWith('#') || url.startsWith('//')) return url;

  const hashIndex = url.indexOf('#');
  const path = hashIndex === -1 ? url : url.slice(0, hashIndex);
  const hash = hashIndex === -1 ? '' : url.slice(hashIndex);
  if (!path) return url;

  const resolved = posix.normalize(posix.join(posix.dirname(srcFile), decodeURI(path))).replace(/^\.\//, '');
  if (resolved.startsWith('../')) return url;

  if (LINK_TARGETS.has(resolved)) {
    const slug = LINK_TARGETS.get(resolved);
    // 首页没有 README 里的锚点，去掉
    const isHome = slug === '' || slug === 'en/';
    return pageUrl(slug) + (isHome ? '' : hash);
  }
  if (resolved.startsWith('img/')) return `${base}${encodeURI(resolved)}${hash}`;
  return `${REPO_URL}/blob/main/${encodeURI(resolved)}${hash}`;
}

/** 只改写行内代码以外的部分：先把行内代码换成占位符，链接文字里的代码也不受影响 */
function rewriteInline(text, srcFile) {
  const codes = [];
  const masked = text.replace(/`+[^`]*`+/g, (code) => {
    codes.push(code);
    return `\u0000${codes.length - 1}\u0000`;
  });
  return masked
    .replace(/(!?\[[^\]]*\]\()([^)\s]+)((?:\s+"[^"]*")?\))/g, (_, open, url, close) => {
      return open + rewriteUrl(url, srcFile) + close;
    })
    .replace(/\b(src|href)="([^"]+)"/g, (_, attr, url) => `${attr}="${rewriteUrl(url, srcFile)}"`)
    .replace(/^(\s*\[[^\]]+\]:\s*)(\S+)/, (_, def, url) => def + rewriteUrl(url, srcFile))
    .replace(/\u0000(\d+)\u0000/g, (_, i) => codes[Number(i)]);
}

const isLangSwitch = (line) =>
  /^(\*\*简体中文\*\*|\[简体中文\])/.test(line.trim()) && line.includes('English');

function plainText(md) {
  return md
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/[*_`]/g, '')
    .replace(/\s+/g, ' ')
    .trim();
}

function convert(source, page) {
  const lines = source.replace(/\r\n/g, '\n').split('\n');
  const out = [];
  let title = page.title;
  let description = page.description;
  let inFence = false;
  let titleTaken = false;

  for (const line of lines) {
    if (/^\s*(```|~~~)/.test(line)) {
      inFence = !inFence;
      out.push(line);
      continue;
    }
    if (inFence) {
      out.push(line);
      continue;
    }
    if (!titleTaken && /^# /.test(line)) {
      titleTaken = true;
      title ??= line.slice(2).trim();
      continue;
    }
    if (isLangSwitch(line)) continue;
    out.push(rewriteInline(line, page.src));
  }

  if (!description) {
    const firstParagraph = out.find((l) => l.trim() && !/^\s*[>|<!\-*#`]/.test(l));
    if (firstParagraph) description = plainText(firstParagraph);
  }

  while (out.length && !out[0].trim()) out.shift();

  const fm = [
    '---',
    `# 由 website/scripts/sync-docs.mjs 从 ${page.src} 生成，请修改原文件`,
    `title: ${JSON.stringify(title)}`,
  ];
  if (description) fm.push(`description: ${JSON.stringify(description)}`);
  if (page.toc) {
    fm.push('tableOfContents:', `  minHeadingLevel: ${page.toc.min}`, `  maxHeadingLevel: ${page.toc.max}`);
  }
  fm.push('---', '');
  return fm.join('\n') + out.join('\n');
}

async function main() {
  for (const rel of GENERATED) {
    await rm(resolve(docsOut, rel), { recursive: true, force: true });
  }

  for (const page of PAGES) {
    const source = await readFile(resolve(repoRoot, page.src), 'utf8');
    const target = resolve(docsOut, `${page.slug}.md`);
    await mkdir(dirname(target), { recursive: true });
    await writeFile(target, convert(source, page), 'utf8');
  }

  const publicDir = resolve(websiteDir, 'public');
  await rm(resolve(publicDir, 'img'), { recursive: true, force: true });
  await cp(resolve(repoRoot, 'img'), resolve(publicDir, 'img'), { recursive: true });
  await cp(resolve(repoRoot, 'src-tauri/icons/128x128.png'), resolve(publicDir, 'favicon.png'));
  await mkdir(resolve(websiteDir, 'src/assets'), { recursive: true });
  await cp(resolve(repoRoot, 'public/logo.png'), resolve(websiteDir, 'src/assets/logo.png'));

  console.log(`[sync-docs] ${PAGES.length} 个页面，base=${base}`);
}

main().catch((err) => {
  console.error('[sync-docs] 失败：', err);
  process.exit(1);
});
