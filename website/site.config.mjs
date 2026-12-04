// 官网的部署地址由环境变量决定，astro.config.mjs 与 scripts/sync-docs.mjs 共用。
//
//   SITE_URL   站点源，例如 https://zuoliangyu.github.io 或 https://ai-session-viewer.netlify.app
//   BASE_PATH  站点子路径，GitHub Pages 为 /AI-Session-Viewer，Netlify 与本地开发为 /
//
// 本地开发不需要设置，默认挂在根路径。

export const REPO = 'zuoliangyu/AI-Session-Viewer';
export const REPO_URL = `https://github.com/${REPO}`;
export const HUB_URL = 'https://zuoliangyu.netlify.app/';

export const site = process.env.SITE_URL || 'https://zuoliangyu.github.io';

/** 规范化为以 / 开头、以 / 结尾的形式，例如 "/" 或 "/AI-Session-Viewer/" */
export const base = (() => {
  const raw = (process.env.BASE_PATH || '/').trim();
  const trimmed = raw.replace(/^\/+|\/+$/g, '');
  return trimmed ? `/${trimmed}/` : '/';
})();
