<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue';
import type { PlayerAspectMode, PlayerTrack } from '@free-new-desk/contracts';
import AppIcon from '../components/AppIcon.vue';

interface OverlayState {
  title: string;
  subtitle: string;
  domain: 'vod' | 'live' | 'music' | null;
  resolution: string;
  videoFormat: string;
  audioFormat: string;
  audioChannels: number;
  hwdec: string;
  netSpeed: string;
  cacheDuration: number;
  clock: string;
  position: number;
  duration: number;
  bufferPercent: number;
  paused: boolean;
  muted: boolean;
  volume: number;
  speed: number;
  seekStep: number;
  aspectMode: PlayerAspectMode;
  canPrevious: boolean;
  canNext: boolean;
  danmakuEnabled: boolean;
  danmakuCount: number;
  subtitleLabel: string;
  audioLabel: string;
  nightAudio: boolean;
  audioDelay: number;
  subtitleDelay: number;
  tracks: PlayerTrack[];
  primarySid: string;
  secondarySid: string;
  activeAid: string;
  episodes: Array<{ flag: string; id: string; name: string }>;
  currentEpisodeId: string;
  routeFlags: string[];
  currentFlag: string;
  liveRouteIndex: number;
  liveRouteCount: number;
}

type DrawerTab = '' | 'audio' | 'subtitle' | 'episodes' | 'route';

const state = ref<OverlayState>({
  title: '全屏播放',
  subtitle: '',
  domain: 'vod',
  resolution: '',
  videoFormat: '',
  audioFormat: '',
  audioChannels: 0,
  hwdec: '',
  netSpeed: '',
  cacheDuration: 0,
  clock: '',
  position: 0,
  duration: 0,
  bufferPercent: 0,
  paused: false,
  muted: false,
  volume: 100,
  speed: 1,
  seekStep: 10,
  aspectMode: 'fit',
  canPrevious: false,
  canNext: false,
  danmakuEnabled: false,
  danmakuCount: 0,
  subtitleLabel: '字幕',
  audioLabel: '音轨',
  nightAudio: false,
  audioDelay: 0,
  subtitleDelay: 0,
  tracks: [],
  primarySid: 'auto',
  secondarySid: 'no',
  activeAid: 'auto',
  episodes: [],
  currentEpisodeId: '',
  routeFlags: [],
  currentFlag: '',
  liveRouteIndex: 0,
  liveRouteCount: 0,
});

const drawer = ref<DrawerTab>('');
const seeking = ref(false);
const localSeek = ref(0);
const hoveringChrome = ref(false);
const hoverTimeSec = ref<number | null>(null);
const hoverPercent = ref(0);
let idleTimer: ReturnType<typeof setTimeout> | undefined;
let clickTimer: ReturnType<typeof setTimeout> | undefined;

const ASPECT_OPTIONS: Array<{ key: PlayerAspectMode; label: string }> = [
  { key: 'fit', label: '适应' },
  { key: 'fill', label: '满屏裁切' },
  { key: '16:9', label: '16:9' },
  { key: '4:3', label: '4:3' },
  { key: 'stretch', label: '拉伸' },
  { key: 'original', label: '原始 1:1' },
];
const SPEED_OPTIONS = [0.5, 0.75, 1, 1.25, 1.5, 2, 3];

const isLive = computed(() => state.value.domain === 'live');
const isVod = computed(() => state.value.domain === 'vod');
const audioTracks = computed(() => state.value.tracks.filter((t) => t.type === 'audio'));
const subTracks = computed(() => state.value.tracks.filter((t) => t.type === 'sub' && !t.danmaku));
const playPercent = computed(() => {
  const dur = state.value.duration;
  if (!dur || dur <= 0) return 0;
  const pos = seeking.value ? localSeek.value : state.value.position;
  return Math.min(100, Math.max(0, (pos / dur) * 100));
});

function formatTime(sec: number): string {
  const total = Math.max(0, Math.floor(sec || 0));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  return (h ? `${String(h).padStart(2, '0')}:` : '') + `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

function formatChannels(ch?: number): string {
  if (ch === 8) return '7.1';
  if (ch === 6) return '5.1';
  if (ch === 2) return '2.0';
  return ch ? `${ch}ch` : '';
}

function sendAction(action: Record<string, unknown>) {
  wake();
  void window.desktop.playback.sendFullscreenOverlayAction?.(action);
}

function scheduleAutoHide() {
  if (idleTimer) clearTimeout(idleTimer);
  idleTimer = setTimeout(() => {
    if (seeking.value || hoveringChrome.value || drawer.value !== '' || state.value.paused) return;
    void window.desktop.playback.hideFullscreenOverlayTemp?.();
  }, 3200);
}

function wake() {
  scheduleAutoHide();
}

function toggleDrawer(tab: DrawerTab) {
  drawer.value = drawer.value === tab ? '' : tab;
  wake();
}

function onBackdropClick() {
  if (drawer.value) {
    drawer.value = '';
    scheduleAutoHide();
    return;
  }
  if (clickTimer) clearTimeout(clickTimer);
  clickTimer = setTimeout(() => {
    clickTimer = undefined;
    sendAction({ type: 'toggle-pause' });
  }, 220);
}

function onBackdropDblClick() {
  if (clickTimer) {
    clearTimeout(clickTimer);
    clickTimer = undefined;
  }
  sendAction({ type: 'exit-fullscreen' });
}

function applyJsonState(raw: string) {
  if (!raw) return;
  try {
    const parsed = JSON.parse(raw) as Partial<OverlayState>;
    const wasPaused = state.value.paused;
    state.value = { ...state.value, ...parsed };
    if (!seeking.value) localSeek.value = state.value.position;
    if (wasPaused && !state.value.paused) scheduleAutoHide();
  } catch {
    /* ignore malformed snapshot */
  }
}

function onTimelineMove(event: PointerEvent) {
  if (!state.value.duration) {
    hoverTimeSec.value = null;
    return;
  }
  const el = event.currentTarget as HTMLElement | null;
  if (!el) return;
  const rect = el.getBoundingClientRect();
  if (rect.width <= 0) return;
  const ratio = Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width));
  hoverPercent.value = ratio * 100;
  hoverTimeSec.value = ratio * state.value.duration;
}

function commitSeek() {
  seeking.value = false;
  sendAction({ type: 'seek-abs', value: localSeek.value });
}

function onKeydown(event: KeyboardEvent) {
  if (event.ctrlKey || event.metaKey || event.altKey) return;
  const step = Math.max(1, state.value.seekStep || 10);
  if (event.key === 'Escape') {
    event.preventDefault();
    if (drawer.value) {
      drawer.value = '';
      scheduleAutoHide();
    } else {
      sendAction({ type: 'exit-fullscreen' });
    }
  } else if (event.code === 'Space') {
    event.preventDefault();
    sendAction({ type: 'toggle-pause' });
  } else if (event.key === 'ArrowLeft' && !isLive.value) {
    event.preventDefault();
    sendAction({ type: 'seek-rel', value: -step });
  } else if (event.key === 'ArrowRight' && !isLive.value) {
    event.preventDefault();
    sendAction({ type: 'seek-rel', value: step });
  } else if (event.key === 'ArrowUp') {
    event.preventDefault();
    sendAction({ type: 'volume', value: Math.min(150, state.value.volume + 5) });
  } else if (event.key === 'ArrowDown') {
    event.preventDefault();
    sendAction({ type: 'volume', value: Math.max(0, state.value.volume - 5) });
  } else {
    const k = event.key.toLowerCase();
    if (k === 'f') sendAction({ type: 'exit-fullscreen' });
    else if (k === 'm') sendAction({ type: 'toggle-mute' });
    else if (k === 'd' && isVod.value) sendAction({ type: 'toggle-danmaku' });
    else if (k === 'a') toggleDrawer('audio');
    else if (k === 's') toggleDrawer('subtitle');
    else if (k === 'e' && isVod.value) toggleDrawer('episodes');
  }
}

const onStateEvent = (event: Event) => {
  const detail = (event as CustomEvent<unknown>).detail;
  if (typeof detail === 'string') applyJsonState(detail);
};
const onWakeEvent = () => {
  wake();
};

onMounted(async () => {
  document.documentElement.classList.add('fs-overlay-mode');
  document.body.classList.add('fs-overlay-mode');
  window.addEventListener('fnd:fs-overlay-state', onStateEvent);
  window.addEventListener('fnd:fs-overlay-wake', onWakeEvent);
  window.addEventListener('keydown', onKeydown);
  const initial = await window.desktop.playback.getFullscreenOverlayState?.().catch(() => '');
  if (initial) applyJsonState(initial);
  wake();
});

onBeforeUnmount(() => {
  document.documentElement.classList.remove('fs-overlay-mode');
  document.body.classList.remove('fs-overlay-mode');
  if (idleTimer) clearTimeout(idleTimer);
  if (clickTimer) clearTimeout(clickTimer);
  window.removeEventListener('fnd:fs-overlay-state', onStateEvent);
  window.removeEventListener('fnd:fs-overlay-wake', onWakeEvent);
  window.removeEventListener('keydown', onKeydown);
});
</script>

<template>
  <div class="fs-root" @pointermove="wake">
    <!-- 中央透明交互区：单击防抖播停、双击无闪烁退出全屏、打开抽屉时点空白收起 -->
    <div
      class="fs-backdrop-hit"
      @click="onBackdropClick"
      @dblclick="onBackdropDblClick"
    />

    <!-- 顶部双暖烟磨砂玻璃胶囊 -->
    <header
      class="fs-top"
      @pointerenter="hoveringChrome = true"
      @pointerleave="hoveringChrome = false; scheduleAutoHide()"
    >
      <div class="fs-glass fs-title-pill">
        <strong :title="state.title">{{ state.title }}</strong>
        <span v-if="state.resolution && state.resolution !== '—'" class="fs-tag accent tnum">
          {{ state.resolution }} {{ state.videoFormat }}
        </span>
        <span v-if="state.hwdec" class="fs-tag">{{ state.hwdec }}</span>
        <span v-if="state.audioFormat" class="fs-tag tnum">
          {{ state.audioFormat.toUpperCase() }} {{ formatChannels(state.audioChannels) }}
        </span>
      </div>

      <div class="fs-glass fs-telemetry-pill tnum">
        <span v-if="state.netSpeed" class="fs-speed">{{ state.netSpeed }}</span>
        <span v-if="state.cacheDuration > 0">缓冲 {{ state.cacheDuration.toFixed(1) }}s</span>
        <span class="fs-clock">{{ state.clock }}</span>
        <button class="fs-icon-btn" title="退出全屏 (Esc)" aria-label="退出全屏" @click="sendAction({ type: 'exit-fullscreen' })">
          <AppIcon name="player-exit-fullscreen" :size="15" />
        </button>
      </div>
    </header>

    <!-- 右侧暖烟磨砂玻璃抽屉（音轨 / 字幕 / 选集 / 线路） -->
    <aside
      v-if="drawer"
      class="fs-glass fs-drawer"
      @pointerenter="hoveringChrome = true"
      @pointerleave="hoveringChrome = false; scheduleAutoHide()"
    >
      <div class="fs-drawer-head">
        <strong>
          {{ drawer === 'audio' ? '音轨与声效' : drawer === 'subtitle' ? '字幕与双语' : drawer === 'episodes' ? '选集列表' : '切换线路' }}
        </strong>
        <button class="fs-icon-btn" aria-label="关闭抽屉" @click="drawer = ''">
          <AppIcon name="action-close" :size="14" />
        </button>
      </div>

      <!-- 音轨抽屉 -->
      <div v-if="drawer === 'audio'" class="fs-drawer-body">
        <div class="fs-list">
          <button class="fs-row" :class="{ active: state.activeAid === 'auto' && !audioTracks.some((t) => t.selected) }" @click="sendAction({ type: 'audio-track', value: 'auto' })">
            <strong>自动首选音轨</strong>
          </button>
          <button
            v-for="t in audioTracks"
            :key="t.id"
            class="fs-row"
            :class="{ active: state.activeAid === t.id || (state.activeAid === 'auto' && t.selected) }"
            @click="sendAction({ type: 'audio-track', value: t.id })"
          >
            <strong>{{ t.title || t.language || `音轨 #${t.id}` }}</strong>
            <small class="tnum">{{ (t.codec || '').toUpperCase() }} {{ formatChannels(t.channels) }}</small>
          </button>
        </div>
        <div class="fs-divider" />
        <button class="fs-row" :class="{ active: state.nightAudio }" @click="sendAction({ type: 'night-audio', value: !state.nightAudio })">
          <strong>夜间人声动态均衡</strong>
          <small>{{ state.nightAudio ? '已开启' : '已关闭' }}</small>
        </button>
        <div class="fs-step-block">
          <span>音画延迟 <b class="tnum">{{ Math.round(state.audioDelay * 1000) }} ms</b></span>
          <div class="fs-step-btns">
            <button @click="sendAction({ type: 'audio-delay', value: state.audioDelay - 0.05 })">-50ms</button>
            <button @click="sendAction({ type: 'audio-delay', value: 0 })">归零</button>
            <button @click="sendAction({ type: 'audio-delay', value: state.audioDelay + 0.05 })">+50ms</button>
          </div>
        </div>
      </div>

      <!-- 字幕抽屉 -->
      <div v-else-if="drawer === 'subtitle'" class="fs-drawer-body">
        <div class="fs-list">
          <button class="fs-row" :class="{ active: state.primarySid === 'no' }" @click="sendAction({ type: 'subtitle-track', value: 'no' })">
            <strong>关闭字幕</strong>
          </button>
          <button class="fs-row" :class="{ active: state.primarySid === 'auto' && !subTracks.some((t) => t.selected) }" @click="sendAction({ type: 'subtitle-track', value: 'auto' })">
            <strong>自动选择</strong>
          </button>
          <div v-for="t in subTracks" :key="t.id" class="fs-sub-row" :class="{ active: state.primarySid === t.id || (state.primarySid === 'auto' && t.selected) }">
            <button class="fs-sub-main" @click="sendAction({ type: 'subtitle-track', value: t.id })">
              <strong>{{ t.title || t.language || `字幕 #${t.id}` }}</strong>
              <small>{{ t.external ? '外挂' : '内封' }} {{ (t.codec || '').toUpperCase() }}</small>
            </button>
            <button
              class="fs-mini-tag"
              :class="{ on: state.secondarySid === t.id }"
              @click="sendAction({ type: 'secondary-subtitle-track', value: state.secondarySid === t.id ? 'no' : t.id })"
            >
              {{ state.secondarySid === t.id ? '副字幕' : '设副' }}
            </button>
          </div>
        </div>
        <div class="fs-step-block">
          <span>字幕偏移 <b class="tnum">{{ state.subtitleDelay.toFixed(1) }} s</b></span>
          <div class="fs-step-btns">
            <button @click="sendAction({ type: 'subtitle-delay', value: state.subtitleDelay - 0.1 })">-0.1s</button>
            <button @click="sendAction({ type: 'subtitle-delay', value: 0 })">归零</button>
            <button @click="sendAction({ type: 'subtitle-delay', value: state.subtitleDelay + 0.1 })">+0.1s</button>
          </div>
        </div>
      </div>

      <!-- 选集抽屉 -->
      <div v-else-if="drawer === 'episodes'" class="fs-drawer-body">
        <div class="fs-ep-grid">
          <button
            v-for="ep in state.episodes"
            :key="`${ep.flag}-${ep.id}`"
            class="fs-ep-btn tnum"
            :class="{ active: ep.id === state.currentEpisodeId }"
            @click="sendAction({ type: 'select-episode', episodeId: ep.id }); drawer = ''"
          >
            {{ ep.name }}
          </button>
        </div>
      </div>

      <!-- 线路抽屉 -->
      <div v-else class="fs-drawer-body">
        <div v-if="isLive" class="fs-list">
          <button
            v-for="idx in Math.max(1, state.liveRouteCount)"
            :key="idx"
            class="fs-row"
            :class="{ active: state.liveRouteIndex === idx - 1 }"
            @click="sendAction({ type: 'live-route', value: idx - 1 }); drawer = ''"
          >
            <strong>直播线路 {{ idx }}</strong>
            <small>{{ state.liveRouteIndex === idx - 1 ? '当前' : '切换' }}</small>
          </button>
        </div>
        <div v-else class="fs-list">
          <button
            v-for="flag in state.routeFlags"
            :key="flag"
            class="fs-row"
            :class="{ active: flag === state.currentFlag }"
            @click="sendAction({ type: 'switch-flag', value: flag }); drawer = ''"
          >
            <strong>{{ flag }}</strong>
            <small>{{ flag === state.currentFlag ? '当前' : '保留进度秒切' }}</small>
          </button>
        </div>
      </div>
    </aside>

    <!-- 底部悬浮双行暖烟磨砂玻璃控台 -->
    <footer
      class="fs-glass fs-bottom"
      @pointerenter="hoveringChrome = true"
      @pointerleave="hoveringChrome = false; scheduleAutoHide()"
    >
      <!-- 第一行：时间轴 / LIVE -->
      <div v-if="isLive" class="fs-live-row">
        <span class="fs-live-badge"><i />LIVE 正在直播</span>
        <strong>{{ state.title }}</strong>
        <small v-if="state.subtitle">{{ state.subtitle }}</small>
      </div>
      <div v-else class="fs-prog-row">
        <span class="fs-time tnum">{{ formatTime(seeking ? localSeek : state.position) }}</span>
        <div class="fs-timeline" @pointermove="onTimelineMove" @pointerleave="hoverTimeSec = null">
          <div v-if="hoverTimeSec !== null" class="fs-hover-tip tnum" :style="{ left: hoverPercent + '%' }">
            {{ formatTime(hoverTimeSec) }}
          </div>
          <div class="fs-rail">
            <i v-if="state.bufferPercent > 0" class="fs-buf" :style="{ width: state.bufferPercent + '%' }" />
            <i class="fs-played" :style="{ width: playPercent + '%' }" />
            <span class="fs-thumb" :style="{ left: playPercent + '%' }" />
          </div>
          <input
            v-model.number="localSeek"
            class="fs-range"
            type="range"
            :min="0"
            :max="Math.max(0.1, state.duration || 0.1)"
            step="0.1"
            aria-label="全屏播放进度"
            :disabled="!state.duration"
            @pointerdown="seeking = true"
            @pointerup="seeking = false"
            @pointercancel="seeking = false"
            @change="commitSeek"
          />
        </div>
        <span class="fs-time right tnum">{{ state.duration > 0 ? formatTime(state.duration) : '--:--' }}</span>
      </div>

      <!-- 第二行：播控核心 + 增强工具带 -->
      <div class="fs-ctrl-row">
        <div class="fs-left">
          <button v-if="isVod" class="fs-icon-btn" :disabled="!state.canPrevious" title="上一集" aria-label="上一集" @click="sendAction({ type: 'prev-ep' })">
            <AppIcon name="player-prev" :size="16" />
          </button>
          <button v-if="!isLive" class="fs-icon-btn" :title="`后退 ${state.seekStep || 10} 秒`" :aria-label="`后退 ${state.seekStep || 10} 秒`" @click="sendAction({ type: 'seek-rel', value: -(state.seekStep || 10) })">
            <AppIcon name="player-rewind" :size="16" />
          </button>
          <button class="fs-play-btn" :aria-label="state.paused ? '播放' : '暂停'" @click="sendAction({ type: 'toggle-pause' })">
            <AppIcon :name="state.paused ? 'player-play' : 'player-pause'" :size="18" />
          </button>
          <button v-if="!isLive" class="fs-icon-btn" :title="`前进 ${state.seekStep || 10} 秒`" :aria-label="`前进 ${state.seekStep || 10} 秒`" @click="sendAction({ type: 'seek-rel', value: state.seekStep || 10 })">
            <AppIcon name="player-forward" :size="16" />
          </button>
          <button v-if="isVod" class="fs-icon-btn" :disabled="!state.canNext" title="下一集" aria-label="下一集" @click="sendAction({ type: 'next-ep' })">
            <AppIcon name="player-next" :size="16" />
          </button>

          <div class="fs-vol">
            <button class="fs-icon-btn" aria-label="静音" @click="sendAction({ type: 'toggle-mute' })">
              <AppIcon :name="state.muted || state.volume === 0 ? 'player-mute' : 'player-volume'" :size="16" />
            </button>
            <input
              type="range"
              min="0"
              max="150"
              :value="state.volume"
              aria-label="全屏音量"
              @input="sendAction({ type: 'volume', value: Number(($event.target as HTMLInputElement).value) })"
            />
            <span class="tnum fs-vol-num">{{ state.volume }}%</span>
          </div>
        </div>

        <div class="fs-right">
          <button v-if="isVod" class="fs-pill" :class="{ active: state.danmakuEnabled }" @click="sendAction({ type: 'toggle-danmaku' })">
            <AppIcon name="player-danmaku" :size="14" />
            <span>弹幕 {{ state.danmakuEnabled ? '开' : '关' }}</span>
          </button>
          <button v-if="!isLive" class="fs-pill" :class="{ active: drawer === 'subtitle' }" @click="toggleDrawer('subtitle')">
            <AppIcon name="player-subtitles" :size="14" />
            <span>{{ state.subtitleLabel }}</span>
          </button>
          <button class="fs-pill" :class="{ active: drawer === 'audio' }" @click="toggleDrawer('audio')">
            <AppIcon name="player-audio" :size="14" />
            <span>{{ state.audioLabel }}</span>
          </button>
          <button v-if="isVod && state.episodes.length" class="fs-pill" :class="{ active: drawer === 'episodes' }" @click="toggleDrawer('episodes')">
            <AppIcon name="player-episodes" :size="14" />
            <span>选集</span>
          </button>
          <button class="fs-pill" :class="{ active: drawer === 'route' }" @click="toggleDrawer('route')">
            <AppIcon name="player-switch" :size="14" />
            <span>线路</span>
          </button>
          <select
            v-if="!isLive"
            class="fs-select tnum"
            :value="state.speed"
            aria-label="全屏倍速"
            @change="sendAction({ type: 'speed', value: Number(($event.target as HTMLSelectElement).value) })"
          >
            <option v-for="s in SPEED_OPTIONS" :key="s" :value="s">{{ s }}×</option>
          </select>
          <select
            class="fs-select"
            :value="state.aspectMode"
            aria-label="全屏画面比例"
            @change="sendAction({ type: 'aspect', value: ($event.target as HTMLSelectElement).value })"
          >
            <option v-for="a in ASPECT_OPTIONS" :key="a.key" :value="a.key">{{ a.label }}</option>
          </select>
          <button class="fs-icon-btn" title="截图保存" aria-label="截图保存" @click="sendAction({ type: 'screenshot' })">
            <AppIcon name="player-screenshot" :size="15" />
          </button>
          <button class="fs-pill primary" @click="sendAction({ type: 'exit-fullscreen' })">
            <AppIcon name="player-exit-fullscreen" :size="14" />
            <span>退出全屏</span>
          </button>
        </div>
      </div>
    </footer>
  </div>
</template>

<style scoped>
.fs-root {
  position: fixed;
  inset: 0;
  background: transparent;
  color: #f8f4ee;
  user-select: none;
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  padding: 20px 26px 24px;
  pointer-events: auto;
}
.fs-backdrop-hit {
  position: fixed;
  inset: 0;
  z-index: 0;
}
.fs-glass {
  position: relative;
  z-index: 2;
  background: rgba(20, 16, 14, 0.78);
  backdrop-filter: blur(20px);
  border: 1px solid rgba(255, 240, 224, 0.14);
  box-shadow: 0 14px 38px rgba(0, 0, 0, 0.48);
  color: #f8f4ee;
}
.fs-top {
  position: relative;
  z-index: 3;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
}
.fs-title-pill {
  display: inline-flex;
  align-items: center;
  gap: 9px;
  padding: 8px 14px;
  border-radius: 99px;
  max-width: 65vw;
}
.fs-title-pill strong {
  font-size: 14px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.fs-tag {
  flex: none;
  padding: 2px 7px;
  border-radius: 6px;
  font-size: 11px;
  font-weight: 600;
  background: rgba(255, 255, 255, 0.1);
  color: rgba(248, 244, 238, 0.88);
}
.fs-tag.accent {
  background: color-mix(in srgb, var(--accent, #d97706) 35%, rgba(20, 16, 14, 0.6));
  color: #fde68a;
}
.fs-telemetry-pill {
  display: inline-flex;
  align-items: center;
  gap: 11px;
  padding: 6px 12px 6px 14px;
  border-radius: 99px;
  font-size: 12px;
  color: rgba(248, 244, 238, 0.82);
}
.fs-speed {
  color: #fbbf24;
  font-weight: 650;
}
.fs-clock {
  color: #ffffff;
  font-weight: 650;
}
.fs-drawer {
  position: fixed;
  right: 26px;
  top: 76px;
  bottom: 132px;
  width: 320px;
  border-radius: 16px;
  padding: 14px;
  display: flex;
  flex-direction: column;
  gap: 10px;
  z-index: 4;
}
.fs-drawer-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding-bottom: 8px;
  border-bottom: 1px solid rgba(255, 240, 224, 0.12);
  font-size: 13.5px;
}
.fs-drawer-body {
  flex: 1;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.fs-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.fs-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 9px 11px;
  border-radius: 10px;
  border: 1px solid rgba(255, 240, 224, 0.1);
  background: rgba(255, 255, 255, 0.06);
  color: #f8f4ee;
  text-align: left;
  cursor: pointer;
}
.fs-row.active {
  background: color-mix(in srgb, var(--accent, #d97706) 38%, rgba(20, 16, 14, 0.5));
  border-color: color-mix(in srgb, var(--accent, #d97706) 70%, transparent);
}
.fs-row strong {
  font-size: 12.5px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.fs-row small {
  font-size: 11px;
  color: rgba(248, 244, 238, 0.72);
  flex: none;
}
.fs-sub-row {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 6px 8px;
  border-radius: 10px;
  border: 1px solid rgba(255, 240, 224, 0.1);
  background: rgba(255, 255, 255, 0.06);
}
.fs-sub-row.active {
  background: color-mix(in srgb, var(--accent, #d97706) 38%, rgba(20, 16, 14, 0.5));
  border-color: color-mix(in srgb, var(--accent, #d97706) 70%, transparent);
}
.fs-sub-main {
  flex: 1;
  min-width: 0;
  border: 0;
  background: transparent;
  color: inherit;
  text-align: left;
  cursor: pointer;
}
.fs-sub-main strong {
  display: block;
  font-size: 12px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.fs-sub-main small {
  font-size: 10.5px;
  color: rgba(248, 244, 238, 0.7);
}
.fs-mini-tag {
  flex: none;
  height: 24px;
  padding: 0 7px;
  border-radius: 6px;
  border: 1px solid rgba(255, 240, 224, 0.22);
  background: transparent;
  color: #f8f4ee;
  font-size: 10.5px;
  cursor: pointer;
}
.fs-mini-tag.on {
  background: var(--accent, #d97706);
  border-color: var(--accent, #d97706);
}
.fs-divider {
  height: 1px;
  background: rgba(255, 240, 224, 0.12);
}
.fs-step-block {
  display: flex;
  flex-direction: column;
  gap: 6px;
  font-size: 12px;
  color: rgba(248, 244, 238, 0.8);
}
.fs-step-btns {
  display: grid;
  grid-template-columns: repeat(3, 1fr);
  gap: 6px;
}
.fs-step-btns button {
  height: 28px;
  border-radius: 8px;
  border: 1px solid rgba(255, 240, 224, 0.18);
  background: rgba(255, 255, 255, 0.08);
  color: #f8f4ee;
  font-size: 11.5px;
  cursor: pointer;
}
.fs-ep-grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 6px;
}
.fs-ep-btn {
  height: 32px;
  padding: 0 6px;
  border-radius: 8px;
  border: 1px solid rgba(255, 240, 224, 0.14);
  background: rgba(255, 255, 255, 0.07);
  color: #f8f4ee;
  font-size: 11.5px;
  cursor: pointer;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.fs-ep-btn.active {
  background: var(--accent, #d97706);
  border-color: var(--accent, #d97706);
  font-weight: 700;
}

.fs-bottom {
  border-radius: 16px;
  padding: 12px 18px 14px;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.fs-live-row {
  display: flex;
  align-items: center;
  gap: 10px;
  font-size: 13px;
}
.fs-live-badge {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 2px 8px;
  border-radius: 99px;
  background: rgba(239, 68, 68, 0.22);
  color: #fca5a5;
  font-size: 11px;
  font-weight: 700;
}
.fs-live-badge i {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: #ef4444;
}
.fs-prog-row {
  display: flex;
  align-items: center;
  gap: 12px;
}
.fs-time {
  font-size: 12.5px;
  font-weight: 600;
  min-width: 48px;
}
.fs-time.right {
  text-align: right;
  color: rgba(248, 244, 238, 0.78);
}
.fs-timeline {
  position: relative;
  flex: 1;
  height: 20px;
  display: flex;
  align-items: center;
}
.fs-hover-tip {
  position: absolute;
  bottom: 24px;
  transform: translateX(-50%);
  padding: 2px 8px;
  border-radius: 6px;
  background: rgba(15, 12, 10, 0.92);
  border: 1px solid rgba(255, 240, 224, 0.2);
  font-size: 11px;
  font-weight: 650;
  pointer-events: none;
}
.fs-rail {
  position: relative;
  flex: 1;
  height: 5px;
  border-radius: 99px;
  background: rgba(255, 255, 255, 0.2);
}
.fs-timeline:hover .fs-rail {
  height: 7px;
}
.fs-buf {
  position: absolute;
  left: 0;
  top: 0;
  bottom: 0;
  background: rgba(255, 255, 255, 0.34);
  border-radius: 99px;
}
.fs-played {
  position: absolute;
  left: 0;
  top: 0;
  bottom: 0;
  background: var(--accent, #e07a3d);
  border-radius: 99px;
}
.fs-thumb {
  position: absolute;
  top: 50%;
  width: 14px;
  height: 14px;
  margin-left: -7px;
  border-radius: 50%;
  background: #ffffff;
  border: 2px solid var(--accent, #e07a3d);
  transform: translateY(-50%);
  pointer-events: none;
}
.fs-range {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  margin: 0;
  opacity: 0;
  cursor: pointer;
}
.fs-ctrl-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}
.fs-left,
.fs-right {
  display: flex;
  align-items: center;
  gap: 7px;
  flex-wrap: wrap;
}
.fs-play-btn {
  width: 38px;
  height: 38px;
  border: 0;
  border-radius: 50%;
  background: var(--accent, #e07a3d);
  color: #ffffff;
  display: grid;
  place-items: center;
  cursor: pointer;
}
.fs-icon-btn {
  width: 32px;
  height: 32px;
  border-radius: 8px;
  border: 1px solid rgba(255, 240, 224, 0.14);
  background: rgba(255, 255, 255, 0.08);
  color: #f8f4ee;
  display: grid;
  place-items: center;
  cursor: pointer;
}
.fs-icon-btn:hover:not(:disabled) {
  background: rgba(255, 255, 255, 0.18);
}
.fs-icon-btn:disabled {
  opacity: 0.4;
  cursor: not-allowed;
}
.fs-vol {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  margin-left: 4px;
}
.fs-vol input[type='range'] {
  width: 88px;
  accent-color: var(--accent, #e07a3d);
}
.fs-vol-num {
  font-size: 11.5px;
  color: rgba(248, 244, 238, 0.8);
  min-width: 34px;
}
.fs-pill {
  height: 31px;
  padding: 0 10px;
  border-radius: 8px;
  border: 1px solid rgba(255, 240, 224, 0.16);
  background: rgba(255, 255, 255, 0.08);
  color: #f8f4ee;
  font-size: 12px;
  font-weight: 500;
  display: inline-flex;
  align-items: center;
  gap: 5px;
  cursor: pointer;
}
.fs-pill.active,
.fs-pill.primary {
  background: var(--accent, #e07a3d);
  border-color: var(--accent, #e07a3d);
  color: #ffffff;
  font-weight: 600;
}
.fs-select {
  height: 31px;
  padding: 0 8px;
  border-radius: 8px;
  border: 1px solid rgba(255, 240, 224, 0.18);
  background: rgba(28, 22, 19, 0.92);
  color: #f8f4ee;
  font-size: 12px;
  cursor: pointer;
}
.tnum {
  font-variant-numeric: tabular-nums;
}
</style>
