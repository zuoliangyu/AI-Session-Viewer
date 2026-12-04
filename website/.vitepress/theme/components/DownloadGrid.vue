<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { useData, withBase } from 'vitepress'

const REPO = 'zuoliangyu/AI-Session-Viewer'
const RELEASES = `https://github.com/${REPO}/releases`
const LATEST = `${RELEASES}/latest`

/** 发布包文件名规则，与 release.yml 的产物对应 */
const PATTERNS: Record<string, RegExp> = {
  'win-setup': /_x64-setup\.exe$/i,
  'win-msi': /_x64_.*\.msi$/i,
  'win-portable': /windows-portable\.zip$/i,
  'mac-dmg': /\.dmg$/i,
  'linux-deb': /_amd64\.deb$/i,
  'linux-appimage': /\.AppImage$/i,
  'linux-rpm': /\.rpm$/i,
  'web-tar': /^session-web-.*linux-x86_64\.tar\.gz$/i,
}

type Asset = { name: string; url: string }
const assets = ref<Asset[]>([])
const tag = ref('')
const published = ref('')
const currentOs = ref<string | null>(null)

const { lang } = useData()
const en = computed(() => lang.value === 'en')

function asset(key: string): Asset | undefined {
  const pattern = PATTERNS[key]
  return assets.value.find((a) => pattern.test(a.name))
}

const platforms = computed(() => {
  const e = en.value
  const list = [
    {
      os: 'windows',
      name: 'Windows',
      desc: e
        ? 'Windows 10 / 11 x64. The installer updates itself from inside the app; the portable build runs after unzipping.'
        : 'Windows 10 / 11 x64。安装版可在应用内一键更新；便携版解压即用。',
      main: 'win-setup',
      fallback: 'x64-setup.exe',
      extras: [
        { key: 'win-msi', label: '.msi' },
        { key: 'win-portable', label: e ? 'Portable .zip' : '便携版 .zip' },
      ],
    },
    {
      os: 'mac',
      name: 'macOS',
      desc: e
        ? 'Universal build for Apple Silicon and Intel, with in-app updates.'
        : 'Universal 通用包，同时支持 Apple Silicon 与 Intel，支持应用内更新。',
      main: 'mac-dmg',
      fallback: 'universal.dmg',
      extras: [],
    },
    {
      os: 'linux',
      name: 'Linux',
      desc: e
        ? 'x86_64 desktop app. The .deb updates from inside the app.'
        : 'x86_64 桌面应用；.deb 安装版支持应用内更新。',
      main: 'linux-deb',
      fallback: 'amd64.deb',
      extras: [
        { key: 'linux-appimage', label: '.AppImage' },
        { key: 'linux-rpm', label: '.rpm' },
      ],
    },
    {
      os: 'server',
      name: e ? 'Web server' : 'Web 服务器',
      desc: e
        ? 'A static Linux binary for headless servers: open it from a browser, token-protected for remote access. Docker image available.'
        : '无 GUI 服务器用的静态 Linux 程序，浏览器访问，远程访问需令牌；也提供 Docker 镜像。',
      main: 'web-tar',
      fallback: 'linux-x86_64.tar.gz',
      extras: [{ key: '', label: e ? 'Deployment guide' : '部署说明', href: e ? '/en/guide/deployment' : '/guide/deployment' }],
    },
  ]

  return list.map((p) => {
    const main = asset(p.main)
    return {
      ...p,
      current: p.os === currentOs.value,
      file: main?.name ?? p.fallback,
      href: main?.url ?? LATEST,
      extras: p.extras.map((x) => {
        const a = x.key ? asset(x.key) : undefined
        return { label: x.label, href: 'href' in x && x.href ? withBase(x.href) : (a?.url ?? LATEST), internal: 'href' in x }
      }),
    }
  })
})

const ui = computed(() =>
  en.value
    ? {
        download: 'Download',
        current: 'Your system',
        version: tag.value ? `Latest: ${tag.value}${published.value ? ` · ${published.value}` : ''}` : 'Latest release',
        all: 'All releases →',
      }
    : {
        download: '下载',
        current: '当前系统',
        version: tag.value ? `最新版本 ${tag.value}${published.value ? ` · ${published.value}` : ''}` : '最新版本',
        all: '全部版本 →',
      },
)

function detectOs(): string | null {
  const nav = navigator as Navigator & { userAgentData?: { platform?: string } }
  const platform = (nav.userAgentData?.platform || navigator.platform || '').toLowerCase()
  const ua = navigator.userAgent.toLowerCase()
  if (/android|iphone|ipad/.test(ua)) return null
  if (platform.startsWith('win') || ua.includes('windows')) return 'windows'
  if (platform.startsWith('mac') || ua.includes('mac os')) return 'mac'
  if (platform.includes('linux') || ua.includes('linux')) return 'linux'
  return null
}

onMounted(async () => {
  currentOs.value = detectOs()

  const cacheKey = 'asv-latest-release'
  try {
    const cached = sessionStorage.getItem(cacheKey)
    if (cached) {
      const data = JSON.parse(cached)
      tag.value = data.tag
      published.value = data.published
      assets.value = data.assets
      return
    }
  } catch {}

  try {
    const res = await fetch(`https://api.github.com/repos/${REPO}/releases/latest`, {
      headers: { Accept: 'application/vnd.github+json' },
    })
    if (!res.ok) return
    const data = await res.json()
    tag.value = data.tag_name
    published.value = (data.published_at || '').slice(0, 10)
    assets.value = (data.assets as { name: string; browser_download_url: string }[])
      .filter((a) => !a.name.endsWith('.sig'))
      .map((a) => ({ name: a.name, url: a.browser_download_url }))
    sessionStorage.setItem(
      cacheKey,
      JSON.stringify({ tag: tag.value, published: published.value, assets: assets.value }),
    )
  } catch {
    // 网络不可用或触发限流时保留发布页链接
  }
})
</script>

<template>
  <div class="asv-download">
    <div class="asv-download-meta">
      <span class="asv-version-chip">{{ ui.version }}</span>
      <a :href="RELEASES" target="_blank" rel="noopener">{{ ui.all }}</a>
    </div>
    <div class="asv-platform-grid">
      <div v-for="p in platforms" :key="p.os" class="asv-platform-card" :class="{ current: p.current }">
        <div>
          <h3>
            {{ p.name }}
            <span v-if="p.current" class="asv-current">{{ ui.current }}</span>
          </h3>
          <p>{{ p.desc }}</p>
        </div>
        <div class="asv-platform-actions">
          <a class="asv-download-btn" :href="p.href" :title="p.file">{{ ui.download }}</a>
          <a
            v-for="x in p.extras"
            :key="x.label"
            class="asv-extra-link"
            :href="x.href"
            :target="x.internal ? undefined : '_blank'"
            :rel="x.internal ? undefined : 'noopener'"
            >{{ x.label }}</a
          >
        </div>
        <div class="asv-platform-file">
          <code>{{ p.file }}</code>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.asv-download-meta {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  margin-bottom: 14px;
  font-size: 13px;
}

.asv-version-chip {
  padding: 2px 10px;
  border-radius: 999px;
  border: 1px solid var(--asv-border);
  background: var(--asv-accent-soft);
  color: var(--asv-accent-fg);
  font-weight: 500;
}

.asv-download-meta a {
  color: var(--vp-c-brand-1);
  font-weight: 500;
  text-decoration: none;
}

.asv-download-meta a:hover {
  text-decoration: underline;
}

.asv-platform-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(240px, 1fr));
  gap: 14px;
}

.asv-platform-card {
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  gap: 12px;
  padding: 18px;
  border: 1px solid var(--asv-border);
  border-radius: 12px;
  background: var(--asv-card-bg);
  min-width: 0;
  transition: border-color 150ms ease, box-shadow 150ms ease;
}

.asv-platform-card.current {
  border-color: var(--asv-accent);
  box-shadow: 0 0 0 1px var(--asv-accent), var(--asv-shadow);
}

.asv-platform-card h3 {
  display: flex;
  align-items: center;
  gap: 8px;
  margin: 0 0 6px !important;
  font-size: 15px !important;
  font-weight: 600 !important;
  color: var(--asv-text);
}

.asv-current {
  font-size: 11px;
  font-weight: 500;
  padding: 1px 7px;
  border-radius: 999px;
  background: var(--asv-accent-soft);
  color: var(--asv-accent-fg);
}

.asv-platform-card p {
  margin: 0 !important;
  font-size: 13px;
  line-height: 1.65;
  color: var(--asv-muted);
}

.asv-platform-actions {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px 12px;
}

.asv-download-btn {
  padding: 5px 14px;
  border-radius: 8px;
  background: var(--vp-button-brand-bg);
  color: var(--vp-button-brand-text) !important;
  font-size: 13px;
  font-weight: 600;
  text-decoration: none !important;
  transition: background-color 150ms ease;
}

.asv-download-btn:hover {
  background: var(--vp-button-brand-hover-bg);
}

.asv-extra-link {
  font-size: 12.5px;
  font-weight: 500;
  color: var(--vp-c-brand-1);
  text-decoration: none !important;
}

.asv-extra-link:hover {
  text-decoration: underline !important;
}

.asv-platform-file {
  padding-top: 10px;
  border-top: 1px solid var(--asv-border);
}

.asv-platform-file code {
  display: inline-block;
  max-width: 100%;
  vertical-align: bottom;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  font-size: 11.5px;
  padding: 2px 6px;
  border-radius: 5px;
  border: 1px solid var(--asv-border);
  background: var(--asv-badge-bg);
  color: var(--asv-text);
}
</style>
