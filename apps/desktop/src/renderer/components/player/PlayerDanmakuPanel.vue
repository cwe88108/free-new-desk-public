<script setup lang="ts">
import { ref } from 'vue';
import AppIcon from '../AppIcon.vue';

export type DanmakuAreaKey = 'TOP_QUARTER' | 'TOP_HALF' | 'FULL';

export interface DanmakuSettings {
  enabled: boolean;
  area: DanmakuAreaKey;
  alphaPercent: number;
  fontSize: number;
  speedPercent: number;
  filterSpecial: boolean;
  offsetMs: number;
}

const props = defineProps<{
  disabled: boolean;
  settings: DanmakuSettings;
  loading: boolean;
  statusLabel: string;
  totalCount: number;
  renderedCount: number;
  errorText: string;
  mediaTitle: string;
}>();

const emit = defineEmits<{
  (e: 'toggle-enabled', value: boolean): void;
  (e: 'update-settings', patch: Partial<DanmakuSettings>): void;
  (e: 'research', keyword: string): void;
  (e: 'import-file'): void;
  (e: 'import-url', url: string): void;
  (e: 'close'): void;
}>();

const customKeyword = ref('');
const urlInput = ref('');
const importOpen = ref(false);

const AREAS: Array<{ key: DanmakuAreaKey; label: string }> = [
  { key: 'TOP_QUARTER', label: '顶部 1/4' },
  { key: 'TOP_HALF', label: '上半屏 1/2' },
  { key: 'FULL', label: '全屏' },
];

const ALPHAS = [50, 75, 90, 100];
const SIZES = [
  { value: 28, label: '小 (28)' },
  { value: 36, label: '中 (36)' },
  { value: 44, label: '大 (44)' },
];
const SPEEDS = [
  { value: 80, label: '0.8×' },
  { value: 100, label: '1.0×' },
  { value: 125, label: '1.25×' },
];

function stepOffset(deltaMs: number) {
  const next = Math.max(-30_000, Math.min(30_000, props.settings.offsetMs + deltaMs));
  emit('update-settings', { offsetMs: next });
}

function submitKeyword() {
  const kw = customKeyword.value.trim() || props.mediaTitle.trim();
  if (!kw) return;
  emit('research', kw);
}

function submitUrl() {
  const u = urlInput.value.trim();
  if (!u) return;
  emit('import-url', u);
  urlInput.value = '';
  importOpen.value = false;
}
</script>

<template>
  <div class="pp-panel">
    <div class="pp-head">
      <div class="pp-head-title">
        <AppIcon name="player-danmaku" :size="15" />
        <strong>弹幕设置（原生 libass 合成）</strong>
      </div>
      <button class="pp-close" title="返回" aria-label="返回" @click="emit('close')">
        <AppIcon name="action-close" :size="14" />
      </button>
    </div>

    <!-- 总开关 -->
    <div class="pp-toggle-card">
      <div class="pp-toggle-copy">
        <strong>开启屏幕弹幕（D 键快切）</strong>
        <small>{{ settings.enabled ? 'libass GPU 60fps 合成 · 关闭态零开销' : '当前已关闭 · 零网络与内存开销' }}</small>
      </div>
      <button
        class="pp-switch"
        role="switch"
        :aria-checked="settings.enabled"
        aria-label="弹幕总开关"
        :class="{ on: settings.enabled }"
        :disabled="disabled"
        @click="emit('toggle-enabled', !settings.enabled)"
      >
        <i />
      </button>
    </div>

    <!-- 状态摘要 -->
    <div class="pp-status-box">
      <div class="pp-status-row">
        <span class="pp-dot" :class="{ on: settings.enabled && totalCount > 0 }" />
        <strong class="pp-status-text">
          {{ loading ? '正在检索并编译防碰撞弹幕…' : statusLabel || (settings.enabled ? '等待加载弹幕' : '未开启弹幕') }}
        </strong>
      </div>
      <small v-if="totalCount > 0" class="tnum">已加载 {{ totalCount }} 条 · 防碰撞上屏 {{ renderedCount }} 条</small>
      <p v-if="errorText" class="pp-warn">{{ errorText }}</p>
    </div>

    <!-- 显示区域 -->
    <div class="pp-section">
      <div class="pp-sec-head"><span>显示区域</span></div>
      <div class="pp-grid-3">
        <button
          v-for="a in AREAS"
          :key="a.key"
          class="pp-chip"
          :class="{ active: settings.area === a.key }"
          :disabled="disabled"
          @click="emit('update-settings', { area: a.key })"
        >
          {{ a.label }}
        </button>
      </div>
    </div>

    <!-- 不透明度 -->
    <div class="pp-section">
      <div class="pp-sec-head">
        <span>不透明度</span>
        <strong class="tnum">{{ settings.alphaPercent }}%</strong>
      </div>
      <div class="pp-grid-4">
        <button
          v-for="a in ALPHAS"
          :key="a"
          class="pp-chip tnum"
          :class="{ active: settings.alphaPercent === a }"
          :disabled="disabled"
          @click="emit('update-settings', { alphaPercent: a })"
        >
          {{ a }}%
        </button>
      </div>
    </div>

    <!-- 字号与滚动速度 -->
    <div class="pp-section">
      <div class="pp-sec-head"><span>字号大小</span></div>
      <div class="pp-grid-3">
        <button
          v-for="s in SIZES"
          :key="s.value"
          class="pp-chip tnum"
          :class="{ active: settings.fontSize === s.value }"
          :disabled="disabled"
          @click="emit('update-settings', { fontSize: s.value })"
        >
          {{ s.label }}
        </button>
      </div>
    </div>

    <div class="pp-section">
      <div class="pp-sec-head"><span>滚动速度</span></div>
      <div class="pp-grid-3">
        <button
          v-for="sp in SPEEDS"
          :key="sp.value"
          class="pp-chip tnum"
          :class="{ active: settings.speedPercent === sp.value }"
          :disabled="disabled"
          @click="emit('update-settings', { speedPercent: sp.value })"
        >
          {{ sp.label }}
        </button>
      </div>
    </div>

    <!-- 屏蔽特殊弹幕 -->
    <div class="pp-toggle-card compact">
      <div class="pp-toggle-copy">
        <strong>屏蔽固定与彩色特殊弹幕</strong>
        <small>仅保留纯净白色滚动弹幕，防遮挡画面主体</small>
      </div>
      <button
        class="pp-switch"
        role="switch"
        :aria-checked="settings.filterSpecial"
        aria-label="屏蔽特殊弹幕"
        :class="{ on: settings.filterSpecial }"
        :disabled="disabled"
        @click="emit('update-settings', { filterSpecial: !settings.filterSpecial })"
      >
        <i />
      </button>
    </div>

    <!-- 时间轴偏移 -->
    <div class="pp-section">
      <div class="pp-sec-head">
        <span>弹幕时间轴偏移</span>
        <strong class="tnum">{{ settings.offsetMs >= 0 ? '+' : '' }}{{ (settings.offsetMs / 1000).toFixed(1) }} s</strong>
      </div>
      <div class="pp-grid-5">
        <button class="pp-step-btn" :disabled="disabled" @click="stepOffset(-2000)">-2s</button>
        <button class="pp-step-btn" :disabled="disabled" @click="stepOffset(-500)">-0.5s</button>
        <button class="pp-step-btn" :disabled="disabled || settings.offsetMs === 0" @click="emit('update-settings', { offsetMs: 0 })">归零</button>
        <button class="pp-step-btn" :disabled="disabled" @click="stepOffset(500)">+0.5s</button>
        <button class="pp-step-btn" :disabled="disabled" @click="stepOffset(2000)">+2s</button>
      </div>
    </div>

    <!-- 手动搜索 / 导入 -->
    <div class="pp-section">
      <div class="pp-sec-head"><span>手动匹配或导入弹幕</span></div>
      <div class="pp-inline">
        <input
          v-model="customKeyword"
          class="pp-input"
          :disabled="disabled || loading"
          :placeholder="mediaTitle || '输入片名重搜弹幕…'"
          @keydown.enter.prevent="submitKeyword"
        />
        <button class="pp-btn pp-btn-accent" :disabled="disabled || loading" @click="submitKeyword">重搜</button>
      </div>
      <div class="pp-grid-2">
        <button class="pp-btn" :disabled="disabled || loading" @click="emit('import-file')">
          <AppIcon name="player-upload" :size="13" />
          <span>导入本地 XML/JSON</span>
        </button>
        <button class="pp-btn" :disabled="disabled || loading" @click="importOpen = !importOpen">
          <span>{{ importOpen ? '收起 URL' : '导入网络链接' }}</span>
        </button>
      </div>
      <div v-if="importOpen" class="pp-inline">
        <input v-model="urlInput" class="pp-input" placeholder="https://.../danmaku.xml" @keydown.enter.prevent="submitUrl" />
        <button class="pp-btn" :disabled="!urlInput.trim()" @click="submitUrl">拉取</button>
      </div>
    </div>
  </div>
</template>

<style scoped>
.pp-panel { display: flex; flex-direction: column; gap: 10px; }
.pp-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding-bottom: 8px; border-bottom: 1px solid var(--line-soft); }
.pp-head-title { display: inline-flex; align-items: center; gap: 6px; font-size: 13px; color: var(--text); }
.pp-close { width: 26px; height: 26px; border: 1px solid var(--line-soft); border-radius: 7px; background: var(--surface-2); color: var(--muted); display: grid; place-items: center; cursor: pointer; }
.pp-close:hover { color: var(--text); border-color: var(--line); }
.pp-toggle-card { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 9px 10px; border-radius: 9px; border: 1px solid var(--line-soft); background: var(--surface-2); }
.pp-toggle-card.compact { padding: 8px 10px; }
.pp-toggle-copy { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
.pp-toggle-copy strong { font-size: 12px; }
.pp-toggle-copy small { font-size: 10.5px; color: var(--muted); line-height: 1.35; }
.pp-switch { flex: none; width: 38px; height: 22px; padding: 2px; border-radius: 99px; border: 1px solid var(--line); background: var(--surface); cursor: pointer; display: flex; align-items: center; }
.pp-switch i { width: 16px; height: 16px; border-radius: 50%; background: var(--muted); transition: transform 0.18s ease, background 0.18s ease; display: block; }
.pp-switch.on { background: var(--accent); border-color: var(--accent); }
.pp-switch.on i { transform: translateX(16px); background: var(--on-accent); }
.pp-status-box { padding: 8px 10px; border-radius: 9px; background: var(--surface-2); border: 1px solid var(--line-soft); display: flex; flex-direction: column; gap: 3px; }
.pp-status-row { display: flex; align-items: center; gap: 6px; min-width: 0; }
.pp-dot { width: 7px; height: 7px; border-radius: 50%; background: var(--muted); flex: none; }
.pp-dot.on { background: var(--good); }
.pp-status-text { font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.pp-status-box small { font-size: 10.5px; color: var(--muted); }
.pp-warn { margin: 2px 0 0; font-size: 11px; color: var(--danger); }
.pp-section { display: flex; flex-direction: column; gap: 6px; }
.pp-sec-head { display: flex; align-items: center; justify-content: space-between; font-size: 11.5px; color: var(--muted); }
.pp-sec-head strong { color: var(--text); font-weight: 600; }
.pp-grid-2 { display: grid; grid-template-columns: 1fr 1fr; gap: 6px; }
.pp-grid-3 { display: grid; grid-template-columns: repeat(3, 1fr); gap: 5px; }
.pp-grid-4 { display: grid; grid-template-columns: repeat(4, 1fr); gap: 5px; }
.pp-grid-5 { display: grid; grid-template-columns: repeat(5, 1fr); gap: 4px; }
.pp-chip { height: 27px; padding: 0 6px; border-radius: 7px; border: 1px solid var(--line-soft); background: var(--surface-2); color: var(--text); font-size: 11px; font-weight: 500; cursor: pointer; white-space: nowrap; }
.pp-chip.active { background: var(--accent-soft); border-color: var(--accent); color: var(--accent-strong); font-weight: 650; }
.pp-chip:disabled { opacity: 0.45; cursor: not-allowed; }
.pp-step-btn { height: 27px; border-radius: 7px; border: 1px solid var(--line); background: var(--surface-2); color: var(--text); font-size: 11px; font-weight: 600; cursor: pointer; font-variant-numeric: tabular-nums; }
.pp-step-btn:hover:not(:disabled) { border-color: var(--accent); color: var(--accent-strong); }
.pp-step-btn:disabled { opacity: 0.45; cursor: not-allowed; }
.pp-inline { display: flex; gap: 6px; }
.pp-input { flex: 1; min-width: 0; height: 30px; padding: 0 8px; border-radius: 8px; border: 1px solid var(--line); background: var(--surface); color: var(--text); font-size: 12px; }
.pp-btn { height: 30px; padding: 0 9px; border-radius: 8px; border: 1px solid var(--line); background: var(--surface-2); color: var(--text); font-size: 11.5px; font-weight: 500; display: inline-flex; align-items: center; justify-content: center; gap: 5px; cursor: pointer; white-space: nowrap; }
.pp-btn-accent { background: var(--accent); border-color: var(--accent); color: var(--on-accent); font-weight: 600; }
.pp-btn:disabled { opacity: 0.45; cursor: not-allowed; }
.tnum { font-variant-numeric: tabular-nums; }
</style>
