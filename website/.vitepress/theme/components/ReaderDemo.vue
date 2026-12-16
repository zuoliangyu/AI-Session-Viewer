<script setup lang="ts">
import { computed, ref } from 'vue'
import { useData } from 'vitepress'

const { lang } = useData()
const en = computed(() => lang.value === 'en')
const mode = ref('smart')
const expanded = ref(false)
const size = ref(14)
const query = ref(en.value ? 'theme' : '主题')
const current = ref(0)
const showTools = computed(() => mode.value === 'full' || (mode.value === 'smart' && expanded.value))
const lines = computed(() => en.value
  ? ['How do we keep the dashboard theme after a refresh?',
    'Save the selected theme in localStorage and read it before the first paint.',
    'With no saved preference, follow the system theme.']
  : ['仪表盘刷新后，怎么保留用户选的主题？',
    '把用户选择的主题存到 localStorage，在首屏绘制前读取，避免闪烁。',
    '首次访问没有偏好记录时，跟随系统主题。'])
const result = computed(() => {
  const term = query.value.trim()
  let count = 0
  const rows = lines.value.map((line) => {
    const pieces: { text: string; hit?: number }[] = []
    let start = 0
    while (term) {
      const at = line.toLowerCase().indexOf(term.toLowerCase(), start)
      if (at < 0) break
      pieces.push({ text: line.slice(start, at) }, { text: line.slice(at, at + term.length), hit: count++ })
      start = at + term.length
    }
    pieces.push({ text: line.slice(start) })
    return pieces
  })
  return { count, rows }
})

function move(delta: number) {
  const n = result.value.count
  if (n) current.value = (current.value + delta + n) % n
}
</script>

<template>
  <div class="sample" :style="{ '--sample-size': size + 'px' }">
    <div class="settings">
      <select v-model="mode" :aria-label="en ? 'Reading mode' : '阅读模式'">
        <option value="simple">{{ en ? 'Text only' : '精简阅读' }}</option>
        <option value="smart">{{ en ? 'Smart' : '智能阅读' }}</option>
        <option value="full">{{ en ? 'Full' : '完整阅读' }}</option>
      </select>
      <label>Aa <input v-model.number="size" type="range" min="13" max="18" :aria-label="en ? 'Text size' : '正文字号'" /></label>
      <span>{{ en ? 'Sample session' : '示例会话' }}</span>
    </div>
    <div class="find">
      <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><circle cx="10" cy="10" r="7" /><path d="m15 15 6 6" /></svg>
      <input v-model="query" :aria-label="en ? 'Find in conversation' : '搜索当前对话'"
        :placeholder="en ? 'Find in conversation' : '搜索当前对话'" maxlength="60"
        @input="current = 0" @keydown.enter.prevent="move($event.shiftKey ? -1 : 1)" />
      <span aria-live="polite">{{ result.count ? (current + 1) + ' / ' + result.count : '0 / 0' }}</span>
      <button :aria-label="en ? 'Previous match' : '上一处匹配'" :disabled="!result.count" @click="move(-1)">↑</button>
      <button :aria-label="en ? 'Next match' : '下一处匹配'" :disabled="!result.count" @click="move(1)">↓</button>
    </div>
    <div v-for="(row, index) in result.rows" :key="index" class="line" :class="{ prompt: !index }">
      <strong v-if="index === 1"><i aria-hidden="true" /> Codex <small>14:20</small></strong>
      <template v-for="(piece, i) in row" :key="i"><mark v-if="piece.hit != null" :class="{ active: piece.hit === current }">{{ piece.text }}</mark><template v-else>{{ piece.text }}</template></template>
      <button v-if="index === 1 && mode === 'smart'" class="activity" :aria-expanded="expanded" @click="expanded = !expanded">
        {{ expanded ? '⌄' : '›' }} {{ en ? '2 tool calls · 2 outputs' : '2 次工具调用 · 2 条输出' }}
      </button>
      <div v-if="index === 1 && showTools" class="log">
        <code>Read · src/theme.ts</code><span>42 {{ en ? 'lines' : '行' }}</span>
        <code>Vitest · theme.test.ts</code><span>4 {{ en ? 'passed' : '项通过' }}</span>
      </div>
    </div>
  </div>
</template>

<style scoped>
.sample { display: grid; gap: 12px; padding: 16px 18px 20px; color: var(--asv-text); }
.settings, .settings label, .find { display: flex; align-items: center; gap: 10px; font-size: 12px; line-height: 1.5; }
.settings { flex-wrap: wrap; }
.settings select { color: var(--asv-accent-fg); border: 1px solid var(--asv-border); border-radius: 6px; padding: 5px 7px; background: var(--asv-card-subtle); cursor: pointer; appearance: auto; }
.settings input { width: 68px; accent-color: var(--asv-accent); cursor: pointer; }
.settings span { margin-left: auto; color: var(--asv-muted); }
.find { min-width: 0; background: var(--asv-card-subtle); border: 1px solid var(--asv-border-strong); border-radius: 8px; padding: 4px 6px 4px 11px; color: var(--asv-accent-fg); gap: 5px; }
.find:focus-within { border-color: var(--asv-accent); }
.find input { flex: 1; min-width: 0; font-size: 14px; color: var(--asv-text); }
.find button { width: 28px; height: 28px; font-size: 18px; border-radius: 5px; }
.find button:hover { background: var(--asv-accent-soft); }
.find button:disabled { opacity: .4; }
.line { min-width: 0; font-size: var(--sample-size); line-height: 1.65; overflow-wrap: anywhere; }
.prompt { border-left: 3px solid var(--asv-accent); border-radius: 6px; background: var(--asv-accent-soft); padding: 10px 12px; }
.line strong { display: flex; align-items: center; gap: 8px; margin-bottom: 5px; font-size: 13px; }
.line i { width: 9px; height: 9px; border-radius: 50%; background: var(--asv-ok); }
.line small, .activity { color: var(--asv-muted); font-weight: 400; }
mark { background: #ffec99; color: #31240e; border-radius: 3px; }
mark.active { background: #ffb45e; box-shadow: 0 0 0 1px #d87818; }
.activity { display: block; margin-top: 9px; font-size: 12px; color: var(--asv-accent-fg); }
.log { margin-top: 7px; border-left: 2px solid var(--asv-border); padding-left: 8px; display: grid; grid-template-columns: 1fr auto; font-size: 11px; gap: 4px; }
.log span { color: var(--asv-ok); }
@media (max-width: 480px) { .sample { padding: 12px; } .settings span { display: none; } }
</style>
