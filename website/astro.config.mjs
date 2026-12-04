// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import { site, base, REPO_URL } from './site.config.mjs';

export default defineConfig({
  site,
  base,
  integrations: [
    starlight({
      title: {
        'zh-CN': 'AI Session Viewer',
        en: 'AI Session Viewer',
      },
      description: 'Claude Code、Codex CLI、Gemini CLI 等 AI 编程工具本地会话的统一浏览器',
      logo: { src: './src/assets/logo.png', alt: 'AI Session Viewer' },
      favicon: '/favicon.png',
      defaultLocale: 'root',
      locales: {
        root: { label: '简体中文', lang: 'zh-CN' },
        en: { label: 'English', lang: 'en' },
      },
      social: [{ icon: 'github', label: 'GitHub', href: REPO_URL }],
      head: [
        { tag: 'meta', attrs: { property: 'og:image', content: `${site}${base}img/messages.png` } },
        { tag: 'meta', attrs: { name: 'twitter:card', content: 'summary_large_image' } },
      ],
      customCss: ['./src/styles/custom.css'],
      components: {
        Footer: './src/components/Footer.astro',
      },
      sidebar: [
        {
          label: '开始',
          translations: { en: 'Start here' },
          items: [{ slug: 'start' }, { slug: 'faq' }],
        },
        {
          label: '使用指南',
          translations: { en: 'Guides' },
          items: [
            { slug: 'guide/features' },
            { slug: 'guide/screenshots' },
            { slug: 'guide/deployment' },
          ],
        },
        {
          label: '开发',
          translations: { en: 'Development' },
          items: [
            { slug: 'guide/development' },
            // 以下两页只有中文，英文站回退显示中文内容，侧栏标签单独翻译
            {
              slug: 'guide/dependency-security',
              label: '依赖安全维护',
              translations: { en: 'Dependency security' },
            },
          ],
        },
        { slug: 'changelog', label: '更新日志', translations: { en: 'Changelog' } },
      ],
    }),
  ],
});
