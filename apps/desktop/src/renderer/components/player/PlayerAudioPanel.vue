<script setup lang="ts">
import { computed } from 'vue';
import type { PlayerTrack } from '@free-new-desk/contracts';
import AppIcon from '../AppIcon.vue';

const props = defineProps<{
  tracks: PlayerTrack[];
  activeAid: string;
  volume: number;
  muted: boolean;
  audioDelay: number;
  nightAudio: boolean;
  preferredLang: string;
}>();

const emit = defineEmits<{
  (e: 'select-track', id: string): void;
  (e: 'update-volume', value: number): void;
  (e: 'toggle-mute'): void;
  (e: 'update-delay', value: number): void;
  (e: 'toggle-night', value: boolean): void;
  (e: 'update-lang', value: string): void;
  (e: 'close'): void;
}>();

const audioTracks = computed(() => props.tracks.filter((t) => t.type === 'audio'));
const delayMs = computed(() => Math.round(props.audioDelay * 1000));

const LANG_OPTIONS = [
  { key: '', label: '默认', title: '遵循片源默认音轨' },
  { key: 'zh,chi,zho,cmn,chs,cht', label: '国语', title: '优先国语/普通话音轨' },
  { key: 'yue,zh-hk', label: '粤语', title: '优先粤语音轨' },
  { key: 'eng,en', label: '英语', title: '优先英语原声音轨' },
  { key: 'jpn,ja', label: '日语', title: '优先日语原声音轨' },
];

function formatChannels(ch?: number): string {
  if (!ch || ch <= 0) return '';
  if (ch === 8) return '7.1 声道';
  if (ch === 6) return '5.1 声道';
  if (ch === 2) return '2.0 立体声';
  if (ch === 1) return '单声道';
  return `${ch} 声道`;
}

function formatTrackSpec(track: PlayerTrack): string {
  const parts: string[] = [];
  if (track.codec) parts.push(track.codec.toUpperCase());
  const ch = formatChannels(track.channels);
  if (ch) parts.push(ch);
  if (track.sampleRate && track.sampleRate > 0) parts.push(`${Math.round(track.sampleRate / 1000)}kHz`);
  if (track.default) parts.push('默认');
  return parts.length ? parts.join(' · ') : '音频轨道';
}

function stepDelayMs(deltaMs: number) {
  const nextMs = Math.max(-2000, Math.min(2000, delayMs.value + deltaMs));
  emit('update-delay', Math.round(nextMs) / 1000);
}
</script>

<template>
  <div class="pp-panel">
    <div class="pp-head">
      <div class="pp-head-title">
        <AppIcon name="player-audio" :size="15" />
        <strong>音轨与声音控制</strong>
      </div>
      <button class="pp-close" title="返回播放队列" aria-label="返回播放队列" @click="emit('close')">
        <AppIcon name="action-close" :size="14" />
      </button>
    </div>

    <!-- 音轨列表 -->
    <div class="pp-section">
      <div class="pp-sec-head">
        <span>可选音轨</span>
        <span class="tnum">{{ audioTracks.length }} 条</span>
      </div>
      <div class="pp-track-list">
        <button
          class="pp-track-item"
          :class="{ active: activeAid === 'auto' && !audioTracks.some((t) => t.selected) }"
          @click="emit('select-track', 'auto')"
        >
          <strong>自动首选音轨</strong>
          <small>跟随语言偏好与片源默认轨</small>
        </button>
        <button
          v-for="(track, idx) in audioTracks"
          :key="track.id"
          class="pp-track-item"
          :class="{ active: activeAid === track.id || (activeAid === 'auto' && track.selected) }"
          @click="emit('select-track', track.id)"
        >
          <div class="pp-track-top">
            <strong>{{ track.title || track.language || `音轨 #${track.id || idx + 1}` }}</strong>
            <span v-if="track.selected" class="pp-pill">当前</span>
          </div>
          <small class="tnum">{{ formatTrackSpec(track) }}</small>
        </button>
      </div>
    </div>

    <!-- 软件音量增益 0-150% -->
    <div class="pp-section">
      <div class="pp-sec-head">
        <span>音量与软件增益</span>
        <strong class="tnum" :class="{ boost: volume > 100 }">
          {{ muted ? '已静音' : `${volume}%` }}{{ volume > 100 ? ' 增益' : '' }}
        </strong>
      </div>
      <div class="pp-vol-box">
        <input
          type="range"
          min="0"
          max="150"
          step="1"
          :value="volume"
          aria-label="音量与软件增益"
          @input="emit('update-volume', Number(($event.target as HTMLInputElement).value))"
        />
        <div class="pp-quick-vols">
          <button class="pp-chip" :class="{ active: muted }" @click="emit('toggle-mute')">{{ muted ? '取消静音' : '静音' }}</button>
          <button v-for="v in [50, 100, 125, 150]" :key="v" class="pp-chip tnum" :class="{ active: !muted && volume === v, boostChip: v > 100 }" @click="emit('update-volume', v)">
            {{ v }}%
          </button>
        </div>
      </div>
    </div>

    <!-- 夜间人声均衡 -->
    <div class="pp-toggle-card">
      <div class="pp-toggle-copy">
        <div class="pp-toggle-title">
          <AppIcon name="player-night" :size="14" />
          <strong>夜间人声动态均衡</strong>
        </div>
        <small>dynaudnorm 压制爆炸巨响，清晰增强人物对白</small>
      </div>
      <button
        class="pp-switch"
        role="switch"
        :aria-checked="nightAudio"
        aria-label="夜间人声动态均衡"
        :class="{ on: nightAudio }"
        @click="emit('toggle-night', !nightAudio)"
      >
        <i />
      </button>
    </div>

    <!-- 音画延迟微调 -->
    <div class="pp-section">
      <div class="pp-sec-head">
        <span>音画同步延迟</span>
        <strong class="tnum">{{ delayMs >= 0 ? '+' : '' }}{{ delayMs }} ms</strong>
      </div>
      <div class="pp-step-row">
        <button class="pp-step-btn" @click="stepDelayMs(-200)">-200</button>
        <button class="pp-step-btn" @click="stepDelayMs(-50)">-50</button>
        <button class="pp-step-btn" :disabled="delayMs === 0" @click="emit('update-delay', 0)">归零</button>
        <button class="pp-step-btn" @click="stepDelayMs(50)">+50</button>
        <button class="pp-step-btn" @click="stepDelayMs(200)">+200</button>
      </div>
    </div>

    <!-- 首选语言记忆 -->
    <div class="pp-section">
      <div class="pp-sec-head"><span>首选音轨语言记忆</span></div>
      <div class="pp-lang-grid">
        <button
          v-for="opt in LANG_OPTIONS"
          :key="opt.key || 'default'"
          class="pp-chip"
          :title="opt.title"
          :class="{ active: preferredLang === opt.key }"
          @click="emit('update-lang', opt.key)"
        >
          {{ opt.label }}
        </button>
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
.pp-section { display: flex; flex-direction: column; gap: 6px; }
.pp-sec-head { display: flex; align-items: center; justify-content: space-between; font-size: 11.5px; color: var(--muted); }
.pp-sec-head strong { color: var(--text); font-weight: 650; }
.pp-sec-head strong.boost { color: #d97706; }
.pp-track-list { display: flex; flex-direction: column; gap: 5px; max-height: 185px; overflow: auto; }
.pp-track-item { padding: 8px 10px; border-radius: 8px; border: 1px solid var(--line-soft); background: var(--surface-2); text-align: left; color: inherit; cursor: pointer; display: flex; flex-direction: column; gap: 2px; }
.pp-track-item.active { background: var(--accent-soft); border-color: color-mix(in srgb, var(--accent) 44%, transparent); }
.pp-track-top { display: flex; align-items: center; justify-content: space-between; gap: 6px; }
.pp-track-item strong { font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.pp-track-item small { font-size: 10.5px; color: var(--muted); }
.pp-pill { flex: none; padding: 1px 6px; border-radius: 99px; font-size: 10px; font-weight: 700; background: var(--accent); color: var(--on-accent); }
.pp-vol-box { display: flex; flex-direction: column; gap: 7px; }
.pp-vol-box input[type='range'] { width: 100%; accent-color: var(--accent); }
.pp-quick-vols { display: grid; grid-template-columns: repeat(5, 1fr); gap: 4px; }
.pp-lang-grid { display: grid; grid-template-columns: repeat(5, minmax(0, 1fr)); gap: 4px; }
.pp-chip { height: 26px; padding: 0 8px; border-radius: 7px; border: 1px solid var(--line-soft); background: var(--surface-2); color: var(--text); font-size: 11px; font-weight: 500; cursor: pointer; }
.pp-chip.active { background: var(--accent-soft); border-color: var(--accent); color: var(--accent-strong); font-weight: 650; }
.pp-chip.boostChip.active { background: rgba(217, 119, 6, 0.16); border-color: #d97706; color: #b45309; }
.pp-toggle-card { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 9px 10px; border-radius: 9px; border: 1px solid var(--line-soft); background: var(--surface-2); }
.pp-toggle-copy { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
.pp-toggle-title { display: inline-flex; align-items: center; gap: 5px; font-size: 12px; }
.pp-toggle-copy small { font-size: 10.5px; color: var(--muted); line-height: 1.35; }
.pp-switch { flex: none; width: 38px; height: 22px; padding: 2px; border-radius: 99px; border: 1px solid var(--line); background: var(--surface); cursor: pointer; display: flex; align-items: center; transition: background 0.18s ease; }
.pp-switch i { width: 16px; height: 16px; border-radius: 50%; background: var(--muted); transition: transform 0.18s ease, background 0.18s ease; display: block; }
.pp-switch.on { background: var(--accent); border-color: var(--accent); }
.pp-switch.on i { transform: translateX(16px); background: var(--on-accent); }
.pp-step-row { display: grid; grid-template-columns: repeat(5, 1fr); gap: 4px; }
.pp-step-btn { height: 27px; border-radius: 7px; border: 1px solid var(--line); background: var(--surface-2); color: var(--text); font-size: 11px; font-weight: 600; cursor: pointer; font-variant-numeric: tabular-nums; }
.pp-step-btn:hover:not(:disabled) { border-color: var(--accent); color: var(--accent-strong); }
.pp-step-btn:disabled { opacity: 0.45; cursor: not-allowed; }
.tnum { font-variant-numeric: tabular-nums; }
</style>
