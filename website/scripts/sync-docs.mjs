// 把仓库里的文档同步为官网页面，保持 docs/*.md 与 CHANGELOG.md 为唯一来源。
//
// - docs/*.md、docs/*.en.md、CHANGELOG.md -> guide/**、en/guide/**、changelog.md（去掉语言切换行）
// - 仓库内相对链接改写为站内绝对路径（VitePress 自动加 base）；站点之外的文件改为 GitHub 链接
// - 正文中的 <占位符> 与 {{ 会被 Vue 当成模板，代码以外的部分转义
// - img/ -> public/img/，应用图标 -> public/logo.png、public/favicon.png
//
// 生成的文件已加入 website/.gitignore，不要直接编辑，改仓库原文档即可。

import { cp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { dirname, posix, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const REPO_URL = 'https://github.com/zuoliangyu/AI-Session-Viewer';
const websiteDir = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const repoRoot = resolve(websiteDir, '..');

/** 仓库文件 -> 站点路径（不带扩展名）。只有中文的页面，英文侧栏直接链到中文页。 */
export const PAGES = [
  { src: 'docs/features.md', slug: 'guide/features' },
  { src: 'docs/features.en.md', slug: 'en/guide/features' },
  { src: 'docs/screenshots.md', slug: 'guide/screenshots' },
  { src: 'docs/screenshots.en.md', slug: 'en/guide/screenshots' },
  { src: 'docs/deployment.md', slug: 'guide/deployment' },
  { src: 'docs/deployment.en.md', slug: 'en/guide/deployment' },
  { src: 'docs/development.md', slug: 'guide/development' },
  { src: 'docs/development.en.md', slug: 'en/guide/development' },
  { src: 'docs/dependency-security.md', slug: 'guide/dependency-security' },
  { src: 'docs/dependency-security.md', slug: 'en/guide/dependency-security', zhOnly: true },
  {
    src: 'CHANGELOG.md',
    slug: 'changelog',
    title: '更新日志',
    description: 'AI Session Viewer 各版本的新增功能、改动与修复。',
    outline: 2,
  },
  {
    src: 'CHANGELOG.md',
    slug: 'en/changelog',
    title: 'Changelog',
    description: 'What changed in each AI Session Viewer release.',
    outline: 2,
    zhOnly: true,
  },
];

/** 链接目标 -> 站点路径。README 对应首页；只有中文的副本不作为链接目标。 */
const LINK_TARGETS = new Map(PAGES.filter((p) => !p.zhOnly).map((p) => [p.src, `/${p.slug}`]));
LINK_TARGETS.set('README.md', '/');
LINK_TARGETS.set('README.en.md', '/en/');

/** 生成的位置，每次同步前清空 */
const GENERATED = ['guide', 'en/guide', 'changelog.md', 'en/changelog.md', 'public/img', 'public/logo.png', 'public/favicon.png'];

/** Markdown 中允许保留的 HTML 标签，其余 <xxx> 一律转义 */
const HTML_TAGS = new Set(
  'a b br code details div em h1 h2 h3 h4 h5 h6 hr i img kbd li ol p picture pre source span strong sub summary sup table tbody td th thead tr ul'.split(
    ' ',
  ),
);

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
    const target = LINK_TARGETS.get(resolved);
    // 首页没有 README 里的锚点，去掉
    return target.endsWith('/') ? target : target + hash;
  }
  if (resolved.startsWith('img/')) return `/${resolved}${hash}`;
  return `${REPO_URL}/blob/main/${encodeURI(resolved)}${hash}`;
}

/** 处理一行（代码块以外）：改写链接，转义 Vue 会误解析的内容；行内代码保持原样 */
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
    .replace(/<(\/?)([^\s>/]*)/g, (match, slash, name) => (HTML_TAGS.has(name.toLowerCase()) ? match : `&lt;${slash}${name}`))
    .replace(/\{\{/g, '&#123;&#123;')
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
  let description = page.description;
  let inFence = false;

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
    if (isLangSwitch(line)) continue;
    if (page.title && /^# /.test(line)) {
      out.push(`# ${page.title}`);
      continue;
    }
    out.push(rewriteInline(line, page.src));
  }

  if (!description) {
    const firstParagraph = out.find((l) => l.trim() && !/^\s*[>|<!\-*#`&]/.test(l));
    if (firstParagraph) description = plainText(firstParagraph);
  }

  const fm = ['---', `# 由 website/scripts/sync-docs.mjs 从 ${page.src} 生成，请修改原文件`];
  if (description) fm.push(`description: ${JSON.stringify(description)}`);
  if (page.outline) fm.push(`outline: ${page.outline}`);
  fm.push(`editLink: true`, '---', '');
  let body = out.join('\n');
  if (page.zhOnly) {
    // 放在 H1 之后
    body = body.replace(/^(# .*\n)/m, '$1\n::: info\nThis page is only available in Chinese.\n:::\n');
  }
  return fm.join('\n') + body;
}

async function main() {
  for (const rel of GENERATED) {
    await rm(resolve(websiteDir, rel), { recursive: true, force: true });
  }

  for (const page of PAGES) {
    const source = await readFile(resolve(repoRoot, page.src), 'utf8');
    const target = resolve(websiteDir, `${page.slug}.md`);
    await mkdir(dirname(target), { recursive: true });
    await writeFile(target, convert(source, page), 'utf8');
  }

  const publicDir = resolve(websiteDir, 'public');
  await mkdir(publicDir, { recursive: true });
  await cp(resolve(repoRoot, 'img'), resolve(publicDir, 'img'), { recursive: true });
  await cp(resolve(repoRoot, 'src-tauri/icons/128x128@2x.png'), resolve(publicDir, 'logo.png'));
  await cp(resolve(repoRoot, 'src-tauri/icons/32x32.png'), resolve(publicDir, 'favicon.png'));

  console.log(`[sync-docs] 已生成 ${PAGES.length} 个页面`);
}

main().catch((err) => {
  console.error('[sync-docs] 失败：', err);
  process.exit(1);
});
