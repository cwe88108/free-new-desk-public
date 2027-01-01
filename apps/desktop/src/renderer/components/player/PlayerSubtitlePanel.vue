<script setup lang="ts">
import { computed, ref } from 'vue';
import type { PlayerTrack } from '@free-new-desk/contracts';
import AppIcon from '../AppIcon.vue';

export type SubtitlePresetKey = 'outline' | 'box' | 'gold';

export interface OnlineSubItem {
  id: string;
  title: string;
  language: string;
  format: string;
  downloadUrl: string;
  sourceName: string;
}

const props = defineProps<{
  disabled: boolean;
  tracks: PlayerTrack[];
  primarySid: string;
  secondarySid: string;
  subtitleDelay: number;
  subScale: number;
  subPos: number;
  subPreset: SubtitlePresetKey;
  mediaTitle: string;
  episodeName: string;
  bindingKey: string;
  boundSubtitleName: string;
}>();

const emit = defineEmits<{
  (e: 'select-primary', id: string): void;
  (e: 'select-secondary', id: string): void;
  (e: 'remove-track', id: string): void;
  (e: 'add-url', url: string): void;
  (e: 'pick-local'): void;
  (e: 'clear-binding'): void;
  (e: 'apply-preset', preset: SubtitlePresetKey): void;
  (e: 'update-scale', value: number): void;
  (e: 'update-pos', value: number): void;
  (e: 'update-delay', value: number): void;
  (e: 'bound-online', payload: { path: string; name: string }): void;
  (e: 'close'): void;
}>();

const visibleSubTracks = computed(() =>
  props.tracks.filter((t) => t.type === 'sub' && !t.danmaku)
);

const urlInput = ref('');
const searchOpen = ref(false);
const searching = ref(false);
const searchError = ref('');
const searchResults = ref<OnlineSubItem[]>([]);
const downloadingId = ref('');

const PRESETS: Array<{ key: SubtitlePresetKey; label: string; sampleBg: string; sampleColor: string; sampleStroke: string }> = [
  { key: 'outline', label: '白字描边', sampleBg: 'rgba(18,18,20,0.42)', sampleColor: '#ffffff', sampleStroke: '0 1px 2px #000, 0 0 3px #000' },
  { key: 'box', label: '柔和黑底', sampleBg: 'rgba(20,16,12,0.82)', sampleColor: '#f8f4ee', sampleStroke: 'none' },
  { key: 'gold', label: '暖黄影院', sampleBg: 'rgba(20,12,8,0.58)', sampleColor: '#f6d68a', sampleStroke: '0 1px 2px #000' },
];

function trackTitle(track: PlayerTrack, index: number): string {
  const parts = [track.title?.trim(), track.language?.trim()].filter(Boolean);
  return parts.length ? parts.join(' · ') : `字幕轨 #${track.id || index + 1}`;
}

function trackMeta(track: PlayerTrack): string {
  const tags: string[] = [track.external ? '外挂' : '内封'];
  if (track.codec) tags.push(track.codec.toUpperCase());
  if (track.default) tags.push('默认');
  return tags.join(' · ');
}

async function runOnlineSearch() {
  if (props.disabled) return;
  searchOpen.value = true;
  searching.value = true;
  searchError.value = '';
  searchResults.value = [];
  try {
    const title = props.mediaTitle.trim();
    if (!title) {
      searchError.value = '当前无点播片名，请直接使用本地字幕或输入外挂地址';
      return;
    }
    const list = await window.desktop.subtitle.searchOnline(title, props.episodeName);
    searchResults.value = Array.isArray(list) ? list : [];
    if (!searchResults.value.length) {
      searchError.value = '未检索到匹配的公开中文字幕，可使用「选择本地字幕」挂载';
    }
  } catch (err) {
    searchError.value = err instanceof Error ? err.message : String(err);
  } finally {
    searching.value = false;
  }
}

async function downloadCandidate(item: OnlineSubItem) {
  if (downloadingId.value) return;
  downloadingId.value = item.id;
  searchError.value = '';
  try {
    const res = await window.desktop.subtitle.downloadAndBind(item, props.bindingKey);
    if (res?.ok && res.path) {
      emit('bound-online', { path: res.path, name: res.name || item.title });
      searchOpen.value = false;
    }
  } catch (err) {
    searchError.value = err instanceof Error ? err.message : String(err);
  } finally {
    downloadingId.value = '';
  }
}

function stepDelay(delta: number) {
  const next = Math.round((props.subtitleDelay + delta) * 10) / 10;
  emit('update-delay', Math.max(-60, Math.min(60, next)));
}

function submitUrl() {
  const trimmed = urlInput.value.trim();
  if (!trimmed) return;
  emit('add-url', trimmed);
  urlInput.value = '';
}
</script>

<template>
  <div class="pp-panel">
    <div class="pp-head">
      <div class="pp-head-title">
        <AppIcon name="player-subtitles" :size="15" />
        <strong>字幕与双语控制</strong>
      </div>
      <button class="pp-close" title="返回播放队列" aria-label="返回播放队列" @click="emit('close')">
        <AppIcon name="action-close" :size="14" />
      </button>
    </div>

    <!-- 快捷来源操作 -->
    <div class="pp-btn-row">
      <button class="pp-btn pp-btn-accent" :disabled="disabled || searching" @click="runOnlineSearch">
        <AppIcon name="nav-search" :size="13" />
        <span>{{ searching ? '检索中…' : '在线搜中文字幕' }}</span>
      </button>
      <button class="pp-btn" :disabled="disabled" @click="emit('pick-local')">
        <AppIcon name="player-upload" :size="13" />
        <span>本地字幕</span>
      </button>
    </div>

    <div v-if="boundSubtitleName" class="pp-bound-chip">
      <span class="pp-bound-text" :title="boundSubtitleName">已绑定：{{ boundSubtitleName }}</span>
      <button class="pp-link-btn" @click="emit('clear-binding')">解绑</button>
    </div>

    <p class="pp-hint">支持直接拖拽 .srt / .ass / .vtt 文件到窗口自动挂载</p>

    <!-- 在线搜索结果抽屉 -->
    <div v-if="searchOpen" class="pp-search-box">
      <div class="pp-sec-head">
        <span>在线公开字幕候选</span>
        <button class="pp-link-btn" @click="searchOpen = false">收起</button>
      </div>
      <p v-if="searching" class="pp-note">正在检索公开中文字幕源…</p>
      <p v-else-if="searchError" class="pp-warn">{{ searchError }}</p>
      <div v-if="searchResults.length" class="pp-cand-list">
        <button
          v-for="item in searchResults"
          :key="item.id"
          class="pp-cand-item"
          :disabled="Boolean(downloadingId)"
          @click="downloadCandidate(item)"
        >
          <div class="pp-cand-copy">
            <strong :title="item.title">{{ item.title }}</strong>
            <small>{{ item.language }} · {{ item.format }} · {{ item.sourceName }}</small>
          </div>
          <span class="pp-pill">{{ downloadingId === item.id ? '挂载中…' : '挂载' }}</span>
        </button>
      </div>
    </div>

    <!-- 主/副字幕轨列表 -->
    <div class="pp-section">
      <div class="pp-sec-head">
        <span>字幕轨道（主字幕 / 双语副字幕）</span>
        <span class="pp-sec-sub tnum">{{ visibleSubTracks.length }} 条</span>
      </div>
      <div class="pp-track-list">
        <div class="pp-track-row" :class="{ active: primarySid === 'no' }">
          <button class="pp-track-main" :disabled="disabled" @click="emit('select-primary', 'no')">
            <strong>关闭字幕</strong>
            <small>不显示主字幕</small>
          </button>
        </div>
        <div class="pp-track-row" :class="{ active: primarySid === 'auto' && !visibleSubTracks.some((t) => t.selected) }">
          <button class="pp-track-main" :disabled="disabled" @click="emit('select-primary', 'auto')">
            <strong>自动选择</strong>
            <small>跟随片源默认中文轨道</small>
          </button>
          <button
            v-if="secondarySid !== 'no'"
            class="pp-mini-btn"
            :disabled="disabled"
            title="关闭双语副字幕"
            @click="emit('select-secondary', 'no')"
          >
            关副字幕
          </button>
        </div>
        <div
          v-for="(track, idx) in visibleSubTracks"
          :key="track.id"
          class="pp-track-row"
          :class="{ active: primarySid === track.id || (primarySid === 'auto' && track.selected) }"
        >
          <button class="pp-track-main" :disabled="disabled" @click="emit('select-primary', track.id)">
            <strong :title="trackTitle(track, idx)">{{ trackTitle(track, idx) }}</strong>
            <small>{{ trackMeta(track) }}</small>
          </button>
          <button
            class="pp-mini-btn"
            :class="{ on: secondarySid === track.id }"
            :disabled="disabled"
            :aria-pressed="secondarySid === track.id"
            title="作为双语副字幕同屏显示"
            @click="emit('select-secondary', secondarySid === track.id ? 'no' : track.id)"
          >
            {{ secondarySid === track.id ? '副字幕中' : '设为副字幕' }}
          </button>
          <button
            v-if="track.external"
            class="pp-mini-icon"
            :disabled="disabled"
            title="移除此外挂字幕"
            aria-label="移除外挂字幕"
            @click="emit('remove-track', track.id)"
          >
            <AppIcon name="action-close" :size="12" />
          </button>
        </div>
      </div>
    </div>

    <!-- 影院外观预设 -->
    <div class="pp-section">
      <div class="pp-sec-head"><span>影院外观预设</span></div>
      <div class="pp-preset-grid">
        <button
          v-for="p in PRESETS"
          :key="p.key"
          class="pp-preset-card"
          :class="{ active: subPreset === p.key }"
          :disabled="disabled"
          :aria-pressed="subPreset === p.key"
          @click="emit('apply-preset', p.key)"
        >
          <span
            class="pp-preset-preview"
            :style="{ background: p.sampleBg, color: p.sampleColor, textShadow: p.sampleStroke }"
          >
            双语字幕 Aa
          </span>
          <small>{{ p.label }}</small>
        </button>
      </div>
    </div>

    <!-- 字号与垂直位置 -->
    <div class="pp-section">
      <div class="pp-slider-row">
        <div class="pp-slider-label">
          <span>字号缩放</span>
          <strong class="tnum">{{ Math.round(subScale * 100) }}%</strong>
        </div>
        <input
          type="range"
          min="0.7"
          max="1.6"
          step="0.05"
          :value="subScale"
          :disabled="disabled"
          aria-label="字幕字号缩放"
          @input="emit('update-scale', Number(($event.target as HTMLInputElement).value))"
        />
      </div>
      <div class="pp-slider-row">
        <div class="pp-slider-label">
          <span>垂直位置</span>
          <strong class="tnum">{{ subPos }}%</strong>
        </div>
        <input
          type="range"
          min="75"
          max="100"
          step="1"
          :value="subPos"
          :disabled="disabled"
          aria-label="字幕垂直位置"
          @input="emit('update-pos', Number(($event.target as HTMLInputElement).value))"
        />
      </div>
    </div>

    <!-- 字幕延迟微调 -->
    <div class="pp-section">
      <div class="pp-sec-head">
        <span>时间轴偏移（Z / X 键微调）</span>
        <strong class="tnum">{{ subtitleDelay >= 0 ? '+' : '' }}{{ subtitleDelay.toFixed(1) }} s</strong>
      </div>
      <div class="pp-step-row">
        <button class="pp-step-btn" :disabled="disabled" @click="stepDelay(-0.5)">-0.5s</button>
        <button class="pp-step-btn" :disabled="disabled" @click="stepDelay(-0.1)">-0.1s</button>
        <button class="pp-step-btn" :disabled="disabled || subtitleDelay === 0" @click="emit('update-delay', 0)">归零</button>
        <button class="pp-step-btn" :disabled="disabled" @click="stepDelay(0.1)">+0.1s</button>
        <button class="pp-step-btn" :disabled="disabled" @click="stepDelay(0.5)">+0.5s</button>
      </div>
    </div>

    <!-- 外挂字幕 URL -->
    <div class="pp-section">
      <div class="pp-sec-head"><span>网络字幕直链</span></div>
      <div class="pp-inline">
        <input
          v-model="urlInput"
          class="pp-input"
          :disabled="disabled"
          placeholder="https://.../subtitle.srt"
          @keydown.enter.prevent="submitUrl"
        />
        <button class="pp-btn" :disabled="disabled || !urlInput.trim()" @click="submitUrl">挂载</button>
      </div>
    </div>
  </div>
</template>

<style scoped>
.pp-panel { display: flex; flex-direction: column; gap: 11px; }
.pp-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding-bottom: 8px; border-bottom: 1px solid var(--line-soft); }
.pp-head-title { display: inline-flex; align-items: center; gap: 6px; font-size: 13px; color: var(--text); }
.pp-close { width: 26px; height: 26px; border: 1px solid var(--line-soft); border-radius: 7px; background: var(--surface-2); color: var(--muted); display: grid; place-items: center; cursor: pointer; }
.pp-close:hover { color: var(--text); border-color: var(--line); }
.pp-btn-row { display: grid; grid-template-columns: 1fr auto; gap: 6px; }
.pp-btn { height: 30px; padding: 0 10px; border-radius: 8px; border: 1px solid var(--line); background: var(--surface-2); color: var(--text); font-size: 12px; font-weight: 500; display: inline-flex; align-items: center; justify-content: center; gap: 5px; cursor: pointer; white-space: nowrap; }
.pp-btn:hover:not(:disabled) { border-color: var(--accent); }
.pp-btn:disabled { opacity: 0.45; cursor: not-allowed; }
.pp-btn-accent { background: var(--accent); border-color: var(--accent); color: var(--on-accent); font-weight: 600; }
.pp-btn-accent:hover:not(:disabled) { background: var(--accent-strong); border-color: var(--accent-strong); }
.pp-bound-chip { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 6px 9px; border-radius: 8px; background: var(--accent-soft); border: 1px solid color-mix(in srgb, var(--accent) 32%, transparent); font-size: 11.5px; }
.pp-bound-text { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--accent-strong); font-weight: 600; }
.pp-hint { margin: -4px 0 0; font-size: 11px; color: var(--muted); }
.pp-search-box { padding: 8px; border-radius: 9px; background: var(--surface-2); border: 1px solid var(--line-soft); display: flex; flex-direction: column; gap: 7px; }
.pp-cand-list { display: flex; flex-direction: column; gap: 5px; max-height: 170px; overflow: auto; }
.pp-cand-item { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 7px 8px; border-radius: 7px; border: 1px solid var(--line-soft); background: var(--surface); text-align: left; color: inherit; cursor: pointer; }
.pp-cand-item:hover:not(:disabled) { border-color: var(--accent); }
.pp-cand-copy { min-width: 0; flex: 1; }
.pp-cand-copy strong { display: block; font-size: 11.5px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.pp-cand-copy small { display: block; font-size: 10.5px; color: var(--muted); margin-top: 2px; }
.pp-pill { flex: none; padding: 2px 7px; border-radius: 99px; font-size: 10.5px; font-weight: 600; background: var(--accent-soft); color: var(--accent-strong); }
.pp-note { margin: 0; font-size: 11.5px; color: var(--muted); }
.pp-warn { margin: 0; font-size: 11.5px; color: var(--danger); }
.pp-section { display: flex; flex-direction: column; gap: 6px; }
.pp-sec-head { display: flex; align-items: center; justify-content: space-between; font-size: 11.5px; color: var(--muted); }
.pp-sec-sub { font-size: 11px; }
.pp-link-btn { border: 0; background: transparent; color: var(--accent-strong); font-size: 11px; font-weight: 600; cursor: pointer; padding: 0; }
.pp-track-list { display: flex; flex-direction: column; gap: 5px; max-height: 176px; overflow: auto; }
.pp-track-row { display: flex; align-items: center; gap: 6px; padding: 5px 7px; border-radius: 8px; border: 1px solid var(--line-soft); background: var(--surface-2); }
.pp-track-row.active { background: var(--accent-soft); border-color: color-mix(in srgb, var(--accent) 44%, transparent); }
.pp-track-main { flex: 1; min-width: 0; border: 0; background: transparent; text-align: left; color: inherit; cursor: pointer; padding: 1px 0; }
.pp-track-main strong { display: block; font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.pp-track-main small { display: block; font-size: 10.5px; color: var(--muted); }
.pp-mini-btn { flex: none; height: 24px; padding: 0 7px; border-radius: 6px; border: 1px solid var(--line); background: var(--surface); color: var(--muted); font-size: 10.5px; font-weight: 600; cursor: pointer; }
.pp-mini-btn.on { background: var(--accent); border-color: var(--accent); color: var(--on-accent); }
.pp-mini-icon { flex: none; width: 22px; height: 22px; border: 0; border-radius: 6px; background: transparent; color: var(--muted); display: grid; place-items: center; cursor: pointer; }
.pp-mini-icon:hover { color: var(--danger); }
.pp-preset-grid { display: grid; grid-template-columns: repeat(3, 1fr); gap: 6px; }
.pp-preset-card { padding: 6px; border-radius: 8px; border: 1px solid var(--line-soft); background: var(--surface-2); display: flex; flex-direction: column; align-items: center; gap: 5px; cursor: pointer; color: inherit; }
.pp-preset-card.active { border-color: var(--accent); background: var(--accent-soft); }
.pp-preset-preview { width: 100%; padding: 4px 2px; border-radius: 5px; font-size: 10.5px; font-weight: 700; text-align: center; }
.pp-preset-card small { font-size: 10.5px; color: var(--text); }
.pp-slider-row { display: flex; flex-direction: column; gap: 4px; }
.pp-slider-label { display: flex; justify-content: space-between; font-size: 11.5px; color: var(--muted); }
.pp-slider-label strong { color: var(--text); font-weight: 600; }
.pp-slider-row input[type='range'] { width: 100%; accent-color: var(--accent); }
.pp-step-row { display: grid; grid-template-columns: repeat(5, 1fr); gap: 4px; }
.pp-step-btn { height: 27px; border-radius: 7px; border: 1px solid var(--line); background: var(--surface-2); color: var(--text); font-size: 11px; font-weight: 600; cursor: pointer; font-variant-numeric: tabular-nums; }
.pp-step-btn:hover:not(:disabled) { border-color: var(--accent); color: var(--accent-strong); }
.pp-step-btn:disabled { opacity: 0.45; cursor: not-allowed; }
.pp-inline { display: flex; gap: 6px; }
.pp-input { flex: 1; min-width: 0; height: 30px; padding: 0 8px; border-radius: 8px; border: 1px solid var(--line); background: var(--surface); color: var(--text); font-size: 12px; }
.tnum { font-variant-numeric: tabular-nums; }
</style>
