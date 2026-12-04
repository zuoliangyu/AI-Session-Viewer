import { readFileSync } from 'node:fs'
import { defineConfig, type DefaultTheme } from 'vitepress'

// 部署地址由环境变量决定：GitHub Pages 为 BASE_PATH=/AI-Session-Viewer，Netlify 与本地为 /
const SITE_URL = process.env.SITE_URL || 'https://zuoliangyu.github.io'
const BASE = (() => {
  const trimmed = (process.env.BASE_PATH || '/').trim().replace(/^\/+|\/+$/g, '')
  return trimmed ? `/${trimmed}/` : '/'
})()

const REPO_URL = 'https://github.com/zuoliangyu/AI-Session-Viewer'
const HUB_URL = 'https://zuoliangyu.netlify.app/'
const version: string = JSON.parse(
  readFileSync(new URL('../../package.json', import.meta.url), 'utf8'),
).version

/** 与 GitHub 一致的标题锚点，README、CHANGELOG 中已有的锚点链接在官网同样可用 */
function slugify(text: string): string {
  return text
    .trim()
    .toLowerCase()
    .replace(/[^\p{L}\p{M}\p{N}\p{Pc}\- ]/gu, '')
    .replace(/ /g, '-')
}

/**
 * 生成页面的“编辑此页”指向仓库原文档。
 * VitePress 会把这个函数序列化到浏览器端执行，函数内不能引用外部变量。
 */
function editLinkFor({ filePath }: { filePath: string }): string {
  const base = 'https://github.com/zuoliangyu/AI-Session-Viewer/edit/main/'
  if (filePath === 'changelog.md') return base + 'CHANGELOG.md'
  const zh = filePath.match(/^guide\/(.+)\.md$/)
  if (zh) return base + 'docs/' + zh[1] + '.md'
  const en = filePath.match(/^en\/guide\/(.+)\.md$/)
  if (en) return base + 'docs/' + en[1] + '.en.md'
  return base + 'website/' + filePath
}

function zhSidebar(): DefaultTheme.SidebarItem[] {
  return [
    {
      text: '入门',
      items: [
        { text: '快速开始', link: '/start' },
        { text: '常见问题', link: '/faq' },
      ],
    },
    {
      text: '使用指南',
      items: [
        { text: '功能详解', link: '/guide/features' },
        { text: '界面截图', link: '/guide/screenshots' },
        { text: 'Web 服务器与部署', link: '/guide/deployment' },
      ],
    },
    {
      text: '开发与维护',
      items: [
        { text: '开发指南', link: '/guide/development' },
        { text: '依赖安全维护', link: '/guide/dependency-security' },
        { text: '更新日志', link: '/changelog' },
      ],
    },
  ]
}

function enSidebar(): DefaultTheme.SidebarItem[] {
  return [
    {
      text: 'Start here',
      items: [
        { text: 'Get started', link: '/en/start' },
        { text: 'FAQ', link: '/en/faq' },
      ],
    },
    {
      text: 'Guides',
      items: [
        { text: 'Features', link: '/en/guide/features' },
        { text: 'Screenshots', link: '/en/guide/screenshots' },
        { text: 'Web server and deployment', link: '/en/guide/deployment' },
      ],
    },
    {
      text: 'Development',
      items: [
        { text: 'Development', link: '/en/guide/development' },
        { text: 'Dependency security', link: '/en/guide/dependency-security' },
        { text: 'Changelog', link: '/en/changelog' },
      ],
    },
  ]
}

export default defineConfig({
  title: 'AI Session Viewer',
  base: BASE,
  cleanUrls: true,
  appearance: true,

  head: [
    ['link', { rel: 'icon', type: 'image/png', href: `${BASE}favicon.png` }],
    ['meta', { name: 'theme-color', content: '#607098' }],
    ['meta', { property: 'og:type', content: 'website' }],
    ['meta', { property: 'og:image', content: `${SITE_URL}${BASE}img/messages.png` }],
    ['meta', { name: 'twitter:card', content: 'summary_large_image' }],
  ],

  sitemap: { hostname: `${SITE_URL}${BASE}` },

  markdown: {
    anchor: { slugify },
    headers: { slugify },
  },

  locales: {
    root: {
      label: '简体中文',
      lang: 'zh-CN',
      description: 'Claude Code、Codex CLI、Gemini CLI 等 AI 编程工具本地会话的统一浏览器：全文搜索、花费统计、一键续聊，只读本机文件。',
      themeConfig: {
        nav: [
          { text: '使用手册', link: '/start', activeMatch: '^/(start|guide/)' },
          { text: '常见问题', link: '/faq', activeMatch: '^/faq' },
          { text: '更新日志', link: '/changelog', activeMatch: '^/changelog' },
          {
            text: `v${version}`,
            items: [
              { text: '下载发布包（Releases）', link: `${REPO_URL}/releases` },
              { text: '反馈问题（Issues）', link: `${REPO_URL}/issues` },
              { text: '左岚的站点导航', link: HUB_URL },
            ],
          },
        ],
        sidebar: zhSidebar(),
        outline: { level: [2, 3], label: '本页目录' },
        docFooter: { prev: '上一篇', next: '下一篇' },
        editLink: { pattern: editLinkFor, text: '在 GitHub 上编辑此页' },
        darkModeSwitchLabel: '外观',
        lightModeSwitchTitle: '切换到浅色模式',
        darkModeSwitchTitle: '切换到深色模式',
        sidebarMenuLabel: '菜单',
        returnToTopLabel: '回到顶部',
        langMenuLabel: '语言',
        notFound: {
          title: '页面不存在',
          quote: '可能是链接已过期，或者地址输错了。',
          linkText: '返回首页',
        },
        footer: {
          message: 'MIT 许可发布 · 只处理本地会话文件，不上传任何数据',
          copyright: `Copyright © 2026 zuoliangyu · <a href="${HUB_URL}">左岚的站点导航</a>`,
        },
      },
    },
    en: {
      label: 'English',
      lang: 'en',
      link: '/en/',
      description: 'One viewer for local Claude Code, Codex CLI, Gemini CLI and other AI coding sessions: full-text search, cost statistics, one-click resume. Reads local files only.',
      themeConfig: {
        nav: [
          { text: 'Guide', link: '/en/start', activeMatch: '^/en/(start|guide/)' },
          { text: 'FAQ', link: '/en/faq', activeMatch: '^/en/faq' },
          { text: 'Changelog', link: '/en/changelog', activeMatch: '^/en/changelog' },
          {
            text: `v${version}`,
            items: [
              { text: 'Releases', link: `${REPO_URL}/releases` },
              { text: 'Issues', link: `${REPO_URL}/issues` },
              { text: "Zuolan's site hub", link: HUB_URL },
            ],
          },
        ],
        sidebar: enSidebar(),
        outline: { level: [2, 3], label: 'On this page' },
        editLink: { pattern: editLinkFor, text: 'Edit this page on GitHub' },
        footer: {
          message: 'Released under the MIT License · Reads local session files only, nothing is uploaded',
          copyright: `Copyright © 2026 zuoliangyu · <a href="${HUB_URL}">Site hub</a>`,
        },
      },
    },
  },

  themeConfig: {
    logo: '/logo.png',
    siteTitle: 'AI Session Viewer',
    socialLinks: [{ icon: 'github', link: REPO_URL }],
    search: {
      provider: 'local',
      options: {
        locales: {
          root: {
            translations: {
              button: { buttonText: '搜索文档', buttonAriaLabel: '搜索文档' },
              modal: {
                noResultsText: '未找到相关内容',
                resetButtonTitle: '清除查询条件',
                footer: { selectText: '选择', navigateText: '切换', closeText: '关闭' },
              },
            },
          },
        },
      },
    },
  },
})
