<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useData, withBase } from 'vitepress'

interface Shot {
  id: string
  src: string
  /** 深色主题下改用的截图 */
  dark?: string
  zh: [tab: string, title: string, caption: string]
  en: [tab: string, title: string, caption: string]
}

// 截图由 scripts/demo/ 在 Docker 中用虚构数据生成，文件位于仓库 img/
const shots: Shot[] = [
  {
    id: 'messages',
    src: '/img/messages.png',
    dark: '/img/messages-dark.png',
    zh: ['消息', '连续阅读', '按问题前后跳转，滚动时自动加载相邻消息。下次打开，回到上次停下的地方。'],
    en: ['Messages', 'Continuous reading', 'Jump between prompts, scroll through history and return to your last reading position.'],
  },
  {
    id: 'reading-settings',
    src: '/img/reading-settings.png',
    dark: '/img/reading-settings-dark.png',
    zh: ['阅读设置', '在 Aa 中切换阅读模式', '选择精简、智能或完整阅读，调整字号、行距、宽度和代码换行。'],
    en: ['Reading', 'Choose a reading mode in Aa', 'Switch between Text only, Smart and Full. Adjust type size, spacing, width and code wrapping.'],
  },
  {
    id: 'tool-viewers',
    src: '/img/tool-viewers.png',
    zh: ['工具调用', '工具调用查看器', 'Read、Edit、Bash、Grep 等调用各有专用视图，Edit 直接显示 Diff。'],
    en: ['Tool calls', 'Tool call viewers', 'Dedicated views for Read, Edit, Bash, Grep and more; Edit calls show a diff.'],
  },
  {
    id: 'projects',
    src: '/img/projects.png',
    dark: '/img/projects-dark.png',
    zh: ['项目', '项目列表', '按项目整理所有会话，支持标签、别名和最近项目。'],
    en: ['Projects', 'Projects', 'Sessions grouped by project, with tags, aliases and recent projects.'],
  },
  {
    id: 'sessions',
    src: '/img/sessions.png',
    dark: '/img/sessions-dark.png',
    zh: ['会话', '会话快捷操作', '悬停或聚焦卡片即可收藏、编辑标签、导出或续聊。右键查看完整菜单。'],
    en: ['Sessions', 'Session shortcuts', 'Hover or focus a card to bookmark, edit, export or resume. Right-click for all actions.'],
  },
  {
    id: 'search',
    src: '/img/search.png',
    zh: ['搜索', '全局搜索', '跨项目、跨来源搜索会话内容，结果直接定位到对应消息。'],
    en: ['Search', 'Global search', 'Search across projects and sources; results jump straight to the message.'],
  },
  {
    id: 'stats',
    src: '/img/stats.png',
    zh: ['统计', 'Token 与花费统计', '按日期、模型与项目统计 Token 和花费，六种来源都支持。'],
    en: ['Stats', 'Token and cost statistics', 'Tokens and cost by day, model and project for all six sources.'],
  },
  {
    id: 'request-log',
    src: '/img/request-log.png',
    zh: ['账单', '逐请求账单', '每次请求的模型、Token 拆分、缓存命中与费用。'],
    en: ['Bills', 'Per-request bills', 'Model, token breakdown, cache hits and cost for every request.'],
  },
  {
    id: 'thread-summary',
    src: '/img/thread-summary.png',
    zh: ['提问汇总', '提问汇总', '一个会话里的所有提问列在一页，可从任意一条分叉。'],
    en: ['Prompts', 'Prompt summary', 'Every prompt of a session on one page; fork from any of them.'],
  },
  {
    id: 'repair-thinking',
    src: '/img/repair-thinking.png',
    zh: ['修复 thinking', '修复 thinking 块', '切换供应商后续聊报 400 时，预览并清理异常的 thinking 块，改写前自动备份。'],
    en: ['Repair', 'Repair thinking blocks', 'Preview and clean up broken thinking blocks when resuming fails with 400; a backup is made first.'],
  },
  {
    id: 'codex-session',
    src: '/img/codex-session.png',
    zh: ['Codex', 'Codex 会话', '推理摘要、函数调用与命令输出，Codex 会话同样清楚。'],
    en: ['Codex', 'Codex sessions', 'Reasoning summaries, function calls and command output, just as clear.'],
  },
  {
    id: 'codex-trajectory',
    src: '/img/codex-trajectory.png',
    zh: ['Codex 轨迹', 'Codex 轨迹视图', '按 Turn 查看耗时、工具调用、失败与 Token 拆分。'],
    en: ['Codex trace', 'Codex trace view', 'Timing, tool calls, failures and token breakdown per turn.'],
  },
  {
    id: 'settings',
    src: '/img/settings.png',
    zh: ['设置', '设置', '主题、语言、时区、模型价格与对话设置。'],
    en: ['Settings', 'Settings', 'Theme, language, time zone, model prices and chat settings.'],
  },
]

const { lang, isDark } = useData()
const en = computed(() => lang.value === 'en')

const ui = computed(() =>
  en.value
    ? { nav: 'Screens', zoom: 'Enlarge', zoomAria: 'Enlarge the screenshot', close: 'Esc to close', closeAria: 'Close' }
    : { nav: '界面', zoom: '放大查看', zoomAria: '放大查看当前截图', close: 'Esc 关闭', closeAria: '关闭大图' },
)

const items = computed(() =>
  shots.map((s) => {
    const [tab, title, caption] = en.value ? s.en : s.zh
    return { id: s.id, tab, title, caption, url: withBase(isDark.value && s.dark ? s.dark : s.src) }
  }),
)

const selectedId = ref(shots[0].id)
const active = computed(() => items.value.find((s) => s.id === selectedId.value) ?? items.value[0])
const lightboxOpen = ref(false)

function onKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape') lightboxOpen.value = false
}

onMounted(() => window.addEventListener('keydown', onKeydown))
onUnmounted(() => window.removeEventListener('keydown', onKeydown))
</script>

<template>
  <div class="asv-showcase">
    <div class="asv-showcase-tabs" role="tablist" :aria-label="ui.nav">
      <button
        v-for="shot in items"
        :key="shot.id"
        type="button"
        role="tab"
        :aria-selected="shot.id === selectedId"
        class="asv-showcase-tab"
        :class="{ active: shot.id === selectedId }"
        @click="selectedId = shot.id"
      >
        {{ shot.tab }}
      </button>
    </div>

    <div class="asv-showcase-stage">
      <div class="asv-stage-bar">
        <div class="asv-stage-heading">
          <span class="asv-stage-title">{{ active.title }}</span>
          <span class="asv-stage-caption">{{ active.caption }}</span>
        </div>
        <button type="button" class="asv-stage-zoom" @click="lightboxOpen = true">{{ ui.zoom }}</button>
      </div>
      <button type="button" class="asv-stage-canvas" :aria-label="ui.zoomAria" @click="lightboxOpen = true">
        <img :src="active.url" :alt="active.title" loading="lazy" />
      </button>
    </div>
  </div>

  <Teleport to="body">
    <div v-if="lightboxOpen" class="asv-lightbox" role="dialog" aria-modal="true" @click.self="lightboxOpen = false">
      <div class="asv-lightbox-dialog">
        <div class="asv-lightbox-bar">
          <div>
            <div class="asv-lightbox-title">{{ active.title }}</div>
            <div class="asv-lightbox-caption">{{ active.caption }}</div>
          </div>
          <button type="button" class="asv-lightbox-close" :aria-label="ui.closeAria" @click="lightboxOpen = false">
            {{ ui.close }}
          </button>
        </div>
        <div class="asv-lightbox-body">
          <img :src="active.url" :alt="active.title" />
        </div>
      </div>
    </div>
  </Teleport>
</template>

<style scoped>
.asv-showcase {
  display: flex;
  flex-direction: column;
  gap: 14px;
}

.asv-showcase-tabs {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.asv-showcase-tab {
  padding: 5px 14px;
  border: 1px solid var(--asv-border);
  border-radius: 999px;
  background: var(--asv-card-bg);
  color: var(--vp-c-text-2);
  font-size: 13px;
  font-weight: 500;
  cursor: pointer;
  transition: background-color 140ms ease, border-color 140ms ease, color 140ms ease;
}

.asv-showcase-tab:hover {
  border-color: var(--asv-border-strong);
  color: var(--asv-text);
}

.asv-showcase-tab.active {
  background: var(--vp-button-brand-bg);
  border-color: var(--vp-button-brand-bg);
  color: var(--vp-button-brand-text);
}

.asv-showcase-stage {
  border: 1px solid var(--asv-border);
  border-radius: 14px;
  background: var(--asv-card-bg);
  overflow: hidden;
  box-shadow: var(--asv-shadow);
}

.asv-stage-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 12px 16px;
  border-bottom: 1px solid var(--asv-border);
  background: var(--asv-card-subtle);
}

.asv-stage-heading {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 4px 12px;
  min-width: 0;
}

.asv-stage-title {
  font-size: 14px;
  font-weight: 600;
  color: var(--asv-text);
}

.asv-stage-caption {
  font-size: 13px;
  line-height: 1.5;
  color: var(--asv-muted);
}

.asv-stage-zoom {
  font-size: 12px;
  padding: 4px 10px;
  border-radius: 6px;
  border: 1px solid var(--asv-border);
  background: var(--asv-card-bg);
  color: var(--asv-accent-fg);
  cursor: pointer;
  flex-shrink: 0;
  transition: border-color 140ms ease;
}

.asv-stage-zoom:hover {
  border-color: var(--asv-border-strong);
}

.asv-stage-canvas {
  display: block;
  width: 100%;
  padding: 0;
  background: var(--asv-card-subtle);
  cursor: zoom-in;
}

.asv-stage-canvas img {
  display: block;
  width: 100%;
  height: auto;
}

@media (max-width: 640px) {
  .asv-showcase-tabs {
    flex-wrap: nowrap;
    overflow-x: auto;
    -webkit-overflow-scrolling: touch;
    padding-bottom: 4px;
  }

  .asv-showcase-tab {
    flex: 0 0 auto;
  }

  .asv-stage-caption {
    display: none;
  }
}

.asv-lightbox {
  position: fixed;
  inset: 0;
  z-index: 200;
  background: rgba(15, 18, 24, 0.78);
  backdrop-filter: blur(3px);
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 20px;
}

@media (max-width: 640px) {
  .asv-lightbox {
    padding: 10px;
  }
}

.asv-lightbox-dialog {
  max-width: 1400px;
  width: 100%;
  max-height: 94vh;
  display: flex;
  flex-direction: column;
  border: 1px solid var(--asv-border-strong);
  border-radius: 12px;
  background: var(--asv-card-bg);
  overflow: hidden;
}

.asv-lightbox-bar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 10px 16px;
  padding: 12px 16px;
  border-bottom: 1px solid var(--asv-border);
  background: var(--asv-card-subtle);
}

.asv-lightbox-title {
  font-size: 14px;
  font-weight: 600;
  color: var(--asv-text);
}

.asv-lightbox-caption {
  font-size: 12px;
  color: var(--asv-muted);
  margin-top: 2px;
}

.asv-lightbox-close {
  font-size: 12px;
  padding: 5px 10px;
  border-radius: 6px;
  border: 1px solid var(--asv-border);
  background: var(--asv-card-bg);
  color: var(--asv-text);
  cursor: pointer;
  flex-shrink: 0;
}

.asv-lightbox-close:hover {
  border-color: var(--asv-border-strong);
}

.asv-lightbox-body {
  padding: 16px;
  overflow: auto;
  display: flex;
  align-items: center;
  justify-content: center;
}

.asv-lightbox-body img {
  max-width: 100%;
  max-height: 82vh;
  object-fit: contain;
  border: 1px solid var(--asv-border);
  border-radius: 8px;
}
</style>
