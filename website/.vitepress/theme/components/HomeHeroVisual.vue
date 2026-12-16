<script setup lang="ts">
import { computed, ref } from 'vue'
import { useData } from 'vitepress'
import ReaderDemo from './ReaderDemo.vue'

const { lang } = useData()
const en = computed(() => lang.value === 'en')

type TabId = 'reader' | 'sessions' | 'search' | 'stats'
const activeTab = ref<TabId>('reader')
const starred = ref<string[]>([])
function toggleStar(id: string) {
  starred.value = starred.value.includes(id) ? starred.value.filter((item) => item !== id) : [...starred.value, id]
}
const selectedId = ref('7f3c2a91')

const t = computed(() =>
  en.value
    ? {
        aria: 'Interactive preview of AI Session Viewer',
        tabs: { reader: 'Reader', sessions: 'Sessions', search: 'Search', stats: 'Stats' },
        sessionsHint: 'Click a session to see its resume command',
        sessionsBadge: '6 sources',
        resume: 'Resume',
        searchHint: 'Full-text search across all projects',
        searchBadge: '3 results',
        query: 'encoding',
        searchFoot: 'Results link straight to the matching message',
        statsHint: 'Last 30 days · all sources',
        statsBadge: 'Estimated',
        statsFoot: 'Priced from the LiteLLM community list; tool-reported costs win',
        totals: [
          { label: 'Cost', value: '$18.42' },
          { label: 'Tokens', value: '12.6M' },
          { label: 'Sessions', value: '248' },
        ],
      }
    : {
        aria: 'AI Session Viewer 功能交互示意',
        tabs: { reader: '阅读', sessions: '会话', search: '搜索', stats: '统计' },
        sessionsHint: '点击会话查看续聊命令',
        sessionsBadge: '六种来源',
        resume: '续聊',
        searchHint: '跨项目全文搜索',
        searchBadge: '3 条结果',
        query: '编码',
        searchFoot: '点击结果直接跳到对应消息',
        statsHint: '近 30 天 · 全部来源',
        statsBadge: '估算',
        statsFoot: '价格来自 LiteLLM 社区价格表，优先采用工具自报费用',
        totals: [
          { label: '花费', value: '$18.42' },
          { label: 'Token', value: '12.6M' },
          { label: '会话', value: '248' },
        ],
      },
)

const tabs = computed(() =>
  (['reader', 'sessions', 'search', 'stats'] as TabId[]).map((id) => ({ id, label: t.value.tabs[id] })),
)

const sessions = computed(() => [
  {
    id: '7f3c2a91',
    title: en.value ? 'Add a dark theme to the dashboard' : '给仪表盘加暗色主题',
    meta: en.value ? 'Today 14:20 · 42 messages' : '今天 14:20 · 42 条消息',
    tag: en.value ? 'frontend' : '前端',
    kind: 'active',
  },
  {
    id: 'b81e04d7',
    title: en.value ? 'Fix encoding when importing CSV' : '修复 CSV 导入时的编码问题',
    meta: en.value ? 'Yesterday 21:05 · 18 messages' : '昨天 21:05 · 18 条消息',
    tag: 'bugfix',
    kind: 'ok',
  },
  {
    id: 'c5d92e10',
    title: en.value ? 'Refactor the chart data layer' : '重构图表组件的数据层',
    meta: en.value ? '3 days ago · 65 messages · forked' : '3 天前 · 65 条消息 · 分叉',
    tag: '',
    kind: 'muted',
  },
])

const selected = computed(() => sessions.value.find((s) => s.id === selectedId.value) ?? sessions.value[0])

const results = computed(() => [
  {
    source: 'Claude',
    title: en.value ? 'Fix encoding when importing CSV' : '修复 CSV 导入时的编码问题',
    before: en.value ? '…detect the file ' : '…读取前自动检测文件',
    after: en.value ? ', so GBK files no longer turn into mojibake…' : '，GBK 文件不再乱码…',
  },
  {
    source: 'Codex',
    title: en.value ? 'Data pipeline: export to parquet' : '数据管道：导出 parquet',
    before: en.value ? '…write everything with UTF-8 ' : '…统一用 UTF-8 ',
    after: en.value ? ' before the upload step…' : '写出，再进入上传步骤…',
  },
  {
    source: 'Gemini',
    title: en.value ? 'Blog: Markdown front matter' : '博客：Markdown 头信息解析',
    before: en.value ? '…the YAML parser guesses the ' : '…YAML 解析前先统一',
    after: en.value ? ' from the BOM…' : '，去掉 BOM…',
  },
])

const bars = [
  { source: 'Claude', share: 62 },
  { source: 'Codex', share: 24 },
  { source: 'Gemini', share: 8 },
  { source: 'Grok', share: 4 },
  { source: 'Oh My Pi', share: 2 },
]
</script>

<template>
  <div class="asv-hero-panel" :aria-label="t.aria">
    <div class="asv-hero-bar">
      <div class="asv-hero-title">
        <span class="asv-window-dots" aria-hidden="true"><i /><i /><i /></span>
        <span class="asv-hero-doc">AI Session Viewer</span>
      </div>
      <div class="asv-hero-tabs" role="group" :aria-label="t.aria">
        <button
          v-for="tab in tabs"
          :key="tab.id"
          type="button"
          :aria-pressed="activeTab === tab.id"
          class="asv-hero-tab"
          :class="{ active: activeTab === tab.id }"
          @click="activeTab = tab.id"
        >
          {{ tab.label }}
        </button>
      </div>
    </div>

    <ReaderDemo v-show="activeTab === 'reader'" />
    <div v-if="activeTab === 'sessions'" class="asv-hero-body">
      <div class="asv-hero-subbar">
        <span>{{ t.sessionsHint }}</span>
        <span class="asv-hero-chip">{{ t.sessionsBadge }}</span>
      </div>
      <div class="asv-list">
        <div
          v-for="item in sessions"
          :key="item.id"
          class="asv-row"
          :class="{ selected: item.id === selectedId }"
        >
          <button class="asv-row-left" :aria-pressed="item.id === selectedId" @click="selectedId = item.id">
            <span class="asv-node" :class="item.kind" />
            <div class="asv-row-text">
              <div class="asv-row-title">
                <span>{{ item.title }}</span>
                <span v-if="item.tag" class="asv-tag">{{ item.tag }}</span>
              </div>
              <div class="asv-row-meta">{{ item.meta }}</div>
            </div>
          </button>
          <button class="asv-star" :aria-pressed="starred.includes(item.id)"
            :aria-label="(en ? 'Bookmark ' : '收藏 ') + item.title" @click="toggleStar(item.id)">
            <svg viewBox="0 0 24 24" width="17" height="17" stroke="currentColor" stroke-width="1.7"
              :fill="starred.includes(item.id) ? 'currentColor' : 'none'" aria-hidden="true">
              <path d="m12 2 3 6.5 7 1-5 5 1.2 7L12 18l-6.2 3.5 1.2-7-5-5 7-1z"/>
            </svg>
          </button>
        </div>
      </div>
      <div class="asv-hero-detail">
        <span class="asv-detail-label">{{ t.resume }}</span>
        <code class="asv-cmd">claude --resume {{ selected.id }}</code>
      </div>
    </div>

    <div v-else-if="activeTab === 'search'" class="asv-hero-body">
      <div class="asv-hero-subbar">
        <span>{{ t.searchHint }}</span>
        <span class="asv-hero-chip">{{ t.searchBadge }}</span>
      </div>
      <div class="asv-search-input" aria-hidden="true">
        <svg viewBox="0 0 24 24" width="14" height="14"><circle cx="11" cy="11" r="7" fill="none" stroke="currentColor" stroke-width="2" /><path d="m20 20-3.5-3.5" stroke="currentColor" stroke-width="2" stroke-linecap="round" /></svg>
        <span>{{ t.query }}</span>
      </div>
      <div class="asv-list">
        <div v-for="r in results" :key="r.source" class="asv-result">
          <div class="asv-result-head">
            <span class="asv-tag">{{ r.source }}</span>
            <span class="asv-result-title">{{ r.title }}</span>
          </div>
          <div class="asv-result-text">{{ r.before }}<mark>{{ t.query }}</mark>{{ r.after }}</div>
        </div>
      </div>
      <div class="asv-hero-detail">
        <span>{{ t.searchFoot }}</span>
      </div>
    </div>

    <div v-else-if="activeTab === 'stats'" class="asv-hero-body">
      <div class="asv-hero-subbar">
        <span>{{ t.statsHint }}</span>
        <span class="asv-hero-chip">{{ t.statsBadge }}</span>
      </div>
      <div class="asv-totals">
        <div v-for="item in t.totals" :key="item.label" class="asv-total">
          <div class="asv-total-label">{{ item.label }}</div>
          <div class="asv-total-value">{{ item.value }}</div>
        </div>
      </div>
      <div class="asv-bars">
        <div v-for="b in bars" :key="b.source" class="asv-bar-row">
          <span class="asv-bar-label">{{ b.source }}</span>
          <span class="asv-bar-track"><span class="asv-bar-fill" :style="{ width: `${b.share}%` }" /></span>
          <span class="asv-bar-value">{{ b.share }}%</span>
        </div>
      </div>
      <div class="asv-hero-detail">
        <span>{{ t.statsFoot }}</span>
      </div>
    </div>
  </div>
</template>

<style scoped>
.asv-hero-panel {
  width: 100%;
  border: 1px solid var(--asv-border);
  border-radius: 14px;
  background: var(--asv-card-bg);
  box-shadow: var(--asv-shadow);
  overflow: hidden;
  text-align: left;
}

.asv-hero-bar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 10px 14px;
  border-bottom: 1px solid var(--asv-border);
  background: var(--asv-card-subtle);
}

.asv-hero-title {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.asv-window-dots {
  display: inline-flex;
  gap: 5px;
  flex-shrink: 0;
}

.asv-window-dots i {
  width: 9px;
  height: 9px;
  border-radius: 999px;
  background: var(--asv-border-strong);
}

.asv-window-dots i:first-child {
  background: var(--asv-accent);
}

.asv-hero-doc {
  font-size: 13px;
  font-weight: 600;
  color: var(--asv-text);
  white-space: nowrap;
}

.asv-hero-pill {
  font-family: var(--vp-font-family-mono);
  font-size: 11px;
  padding: 1px 6px;
  border-radius: 5px;
  border: 1px solid var(--asv-border);
  background: var(--asv-badge-bg);
  color: var(--asv-badge-fg);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.asv-hero-tabs {
  display: inline-flex;
  gap: 2px;
  padding: 2px;
  border-radius: 8px;
  border: 1px solid var(--asv-border);
  background: var(--asv-card-bg);
  flex-shrink: 0;
}

.asv-hero-tab {
  font-size: 12px;
  padding: 3px 10px;
  border-radius: 6px;
  color: var(--asv-muted);
  cursor: pointer;
  transition: background-color 140ms ease, color 140ms ease;
}

.asv-hero-tab:hover {
  color: var(--asv-text);
}

.asv-hero-tab.active {
  background: var(--vp-button-brand-bg);
  color: var(--vp-button-brand-text);
  font-weight: 500;
}

.asv-hero-body {
  padding: 12px 14px 14px;
  display: flex;
  flex-direction: column;
  gap: 10px;
  min-height: 272px;
}

.asv-hero-subbar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 6px 10px;
  font-size: 12px;
  color: var(--asv-muted);
}

.asv-hero-chip {
  font-size: 11.5px;
  padding: 1px 8px;
  border-radius: 999px;
  border: 1px solid var(--asv-border);
  background: var(--asv-accent-soft);
  color: var(--asv-accent-fg);
}

.asv-list {
  display: flex;
  flex-direction: column;
  gap: 7px;
}

.asv-row {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 10px;
  width: 100%;
  text-align: left;
  padding: 9px 10px;
  border: 1px solid var(--asv-border);
  border-radius: 9px;
  background: var(--asv-card-subtle);
  cursor: pointer;
  transition: border-color 140ms ease, background-color 140ms ease;
}

.asv-row:hover {
  border-color: var(--asv-border-strong);
}

.asv-row.selected {
  border-color: var(--asv-accent);
  background: var(--asv-accent-soft);
}

.asv-row-left {
  flex: 1;
  text-align: left;
  display: flex;
  align-items: flex-start;
  gap: 9px;
  min-width: 0;
}

.asv-star { padding: 6px; border-radius: 6px; color: var(--asv-muted); }
.asv-star:hover, .asv-star[aria-pressed=true] { color: #d58a18; }
@media (hover: hover) and (pointer: fine) {
  .asv-row:not(:hover,:focus-within) .asv-star[aria-pressed=false] { opacity: 0; }
}
.asv-node {
  width: 8px;
  height: 8px;
  border-radius: 999px;
  margin-top: 5px;
  flex-shrink: 0;
  background: var(--asv-border-strong);
}

.asv-node.active {
  background: var(--asv-accent);
}

.asv-node.ok {
  background: var(--asv-ok);
}

.asv-row-text {
  min-width: 0;
}

.asv-row-title {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
  font-size: 13px;
  font-weight: 500;
  color: var(--asv-text);
  line-height: 1.4;
}

.asv-row-meta {
  font-size: 11.5px;
  color: var(--asv-muted);
  margin-top: 2px;
}

.asv-tag {
  font-size: 11px;
  padding: 0 6px;
  border-radius: 5px;
  border: 1px solid var(--asv-border);
  background: var(--asv-card-bg);
  color: var(--asv-accent-fg);
  white-space: nowrap;
}

.asv-hash {
  font-family: var(--vp-font-family-mono);
  font-size: 11.5px;
  color: var(--asv-muted);
  flex-shrink: 0;
}

.asv-hero-detail {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px 8px;
  margin-top: auto;
  padding-top: 9px;
  border-top: 1px solid var(--asv-border);
  font-size: 12px;
  line-height: 1.55;
  color: var(--asv-muted);
}

.asv-detail-label {
  font-size: 11px;
  font-weight: 600;
  padding: 1px 7px;
  border-radius: 5px;
  background: var(--vp-button-brand-bg);
  color: var(--vp-button-brand-text);
  flex-shrink: 0;
}

.asv-cmd {
  font-family: var(--vp-font-family-mono);
  font-size: 12px;
  color: var(--asv-text);
}

.asv-search-input {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 7px 10px;
  border: 1px solid var(--asv-accent);
  border-radius: 8px;
  background: var(--asv-card-bg);
  font-size: 13px;
  color: var(--asv-text);
  box-shadow: 0 0 0 3px var(--vp-c-brand-soft);
}

.asv-search-input svg {
  color: var(--asv-muted);
}

.asv-result {
  padding: 8px 10px;
  border: 1px solid var(--asv-border);
  border-radius: 9px;
  background: var(--asv-card-subtle);
}

.asv-result-head {
  display: flex;
  align-items: center;
  gap: 7px;
  margin-bottom: 3px;
}

.asv-result-title {
  font-size: 12.5px;
  font-weight: 500;
  color: var(--asv-text);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.asv-result-text {
  font-size: 12px;
  line-height: 1.55;
  color: var(--asv-muted);
}

.asv-result-text mark {
  padding: 0 2px;
  border-radius: 3px;
  background: var(--vp-c-brand-soft);
  color: var(--asv-accent-fg);
  font-weight: 600;
}

.asv-totals {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 8px;
}

.asv-total {
  padding: 9px 10px;
  border: 1px solid var(--asv-border);
  border-radius: 9px;
  background: var(--asv-card-subtle);
}

.asv-total-label {
  font-size: 11px;
  color: var(--asv-muted);
}

.asv-total-value {
  margin-top: 2px;
  font-size: 18px;
  font-weight: 650;
  letter-spacing: -0.02em;
  color: var(--asv-text);
}

.asv-bars {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 4px 2px;
}

.asv-bar-row {
  display: grid;
  grid-template-columns: 64px minmax(0, 1fr) 34px;
  align-items: center;
  gap: 10px;
  font-size: 12px;
}

.asv-bar-label {
  color: var(--asv-text);
  white-space: nowrap;
}

.asv-bar-track {
  height: 8px;
  border-radius: 999px;
  background: var(--asv-badge-bg);
  overflow: hidden;
}

.asv-bar-fill {
  display: block;
  height: 100%;
  border-radius: 999px;
  background: linear-gradient(90deg, var(--asv-accent), var(--asv-accent-2));
}

.asv-bar-value {
  text-align: right;
  color: var(--asv-muted);
  font-variant-numeric: tabular-nums;
}

@media (max-width: 480px) {
  .asv-hero-bar {
    padding: 10px 12px;
  }

  .asv-hero-pill {
    display: none;
  }

  .asv-hero-tabs {
    width: 100%;
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
  }

  .asv-hero-tab {
    text-align: center;
    padding: 4px 6px;
  }

  .asv-hero-body {
    padding: 10px 12px 12px;
  }
}
</style>
