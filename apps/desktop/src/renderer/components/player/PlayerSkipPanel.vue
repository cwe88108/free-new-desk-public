<script setup lang="ts">
import { computed } from 'vue';
import AppIcon from '../AppIcon.vue';

const props = defineProps<{
  disabled: boolean;
  mediaTitle: string;
  displayTitle: string;
  introMs: number;
  outroMs: number;
  enabled: boolean;
  positionSec: number;
  durationSec: number;
}>();

const emit = defineEmits<{
  (e: 'update', payload: { introMs: number; outroMs: number; enabled: boolean }): void;
  (e: 'clear'): void;
  (e: 'close'): void;
}>();

const MAX_SKIP_MS = 15 * 60 * 1000;

function formatMs(ms: number): string {
  const sec = Math.max(0, Math.round(ms / 1000));
  const m = Math.floor(sec / 60);
  const s = sec % 60;
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

const remainingMs = computed(() => {
  if (props.durationSec <= 0) return 0;
  return Math.max(0, Math.round((props.durationSec - props.positionSec) * 1000));
});

function setIntro(nextMs: number) {
  emit('update', {
    introMs: Math.max(0, Math.min(MAX_SKIP_MS, Math.round(nextMs))),
    outroMs: props.outroMs,
    enabled: props.enabled,
  });
}

function setOutro(nextMs: number) {
  emit('update', {
    introMs: props.introMs,
    outroMs: Math.max(0, Math.min(MAX_SKIP_MS, Math.round(nextMs))),
    enabled: props.enabled,
  });
}
</script>

<template>
  <div class="pp-panel">
    <div class="pp-head">
      <div class="pp-head-title">
        <AppIcon name="player-skip" :size="15" />
        <strong>片头 / 片尾跳过</strong>
      </div>
      <button class="pp-close" title="返回播放队列" aria-label="返回播放队列" @click="emit('close')">
        <AppIcon name="action-close" :size="14" />
      </button>
    </div>

    <div class="pp-meta-box">
      <small>跨源共享剧名记忆</small>
      <strong :title="displayTitle || mediaTitle">{{ displayTitle || mediaTitle || '当前点播剧集' }}</strong>
    </div>

    <div class="pp-toggle-card">
      <div class="pp-toggle-copy">
        <strong>启用自动跳过片头 / 片尾</strong>
        <small>同一剧集切换不同线路或来源时自动复用记忆</small>
      </div>
      <button
        class="pp-switch"
        role="switch"
        :aria-checked="enabled"
        aria-label="启用自动跳过片头片尾"
        :class="{ on: enabled }"
        :disabled="disabled"
        @click="emit('update', { introMs, outroMs, enabled: !enabled })"
      >
        <i />
      </button>
    </div>

    <!-- 片头设置 -->
    <div class="pp-skip-card">
      <div class="pp-skip-head">
        <span>片头跳过时长</span>
        <strong class="tnum">{{ introMs > 0 ? formatMs(introMs) : '未设置' }}</strong>
      </div>
      <div class="pp-skip-ops">
        <button class="pp-btn" :disabled="disabled || introMs <= 0" @click="setIntro(introMs - 15000)">-15s</button>
        <button class="pp-btn" :disabled="disabled" @click="setIntro(introMs + 15000)">+15s</button>
        <button
          class="pp-btn pp-btn-accent"
          :disabled="disabled || positionSec < 1"
          @click="setIntro(positionSec * 1000)"
        >
          设为当前
        </button>
        <button class="pp-btn" :disabled="disabled || introMs === 0" @click="setIntro(0)">清零</button>
      </div>
    </div>

    <!-- 片尾设置 -->
    <div class="pp-skip-card">
      <div class="pp-skip-head">
        <span>片尾跳过（距结尾）</span>
        <strong class="tnum">{{ outroMs > 0 ? formatMs(outroMs) : '未设置' }}</strong>
      </div>
      <div class="pp-skip-ops">
        <button class="pp-btn" :disabled="disabled || outroMs <= 0" @click="setOutro(outroMs - 15000)">-15s</button>
        <button class="pp-btn" :disabled="disabled" @click="setOutro(outroMs + 15000)">+15s</button>
        <button
          class="pp-btn pp-btn-accent"
          :disabled="disabled || remainingMs < 1000"
          @click="setOutro(remainingMs)"
        >
          设为剩余
        </button>
        <button class="pp-btn" :disabled="disabled || outroMs === 0" @click="setOutro(0)">清零</button>
      </div>
    </div>

    <p class="pp-note">
      进度条首尾将以琥珀色区间标记跳过范围。起播自动跳过片头时，控台顶部将出现 4 秒可撤销提示条（也可按 Backspace 立即回退）。
    </p>

    <button
      class="pp-danger-btn"
      :disabled="disabled || (introMs === 0 && outroMs === 0)"
      @click="emit('clear')"
    >
      <AppIcon name="action-trash" :size="13" />
      <span>清空本剧跳过记忆</span>
    </button>
  </div>
</template>

<style scoped>
.pp-panel { display: flex; flex-direction: column; gap: 11px; }
.pp-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding-bottom: 8px; border-bottom: 1px solid var(--line-soft); }
.pp-head-title { display: inline-flex; align-items: center; gap: 6px; font-size: 13px; color: var(--text); }
.pp-close { width: 26px; height: 26px; border: 1px solid var(--line-soft); border-radius: 7px; background: var(--surface-2); color: var(--muted); display: grid; place-items: center; cursor: pointer; }
.pp-close:hover { color: var(--text); border-color: var(--line); }
.pp-meta-box { padding: 8px 10px; border-radius: 9px; background: var(--accent-soft); border: 1px solid color-mix(in srgb, var(--accent) 30%, transparent); display: flex; flex-direction: column; gap: 2px; }
.pp-meta-box small { font-size: 10.5px; color: var(--accent-strong); }
.pp-meta-box strong { font-size: 12.5px; color: var(--text); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.pp-toggle-card { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 9px 10px; border-radius: 9px; border: 1px solid var(--line-soft); background: var(--surface-2); }
.pp-toggle-copy { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
.pp-toggle-copy strong { font-size: 12px; }
.pp-toggle-copy small { font-size: 10.5px; color: var(--muted); }
.pp-switch { flex: none; width: 38px; height: 22px; padding: 2px; border-radius: 99px; border: 1px solid var(--line); background: var(--surface); cursor: pointer; display: flex; align-items: center; }
.pp-switch i { width: 16px; height: 16px; border-radius: 50%; background: var(--muted); transition: transform 0.18s ease, background 0.18s ease; display: block; }
.pp-switch.on { background: var(--accent); border-color: var(--accent); }
.pp-switch.on i { transform: translateX(16px); background: var(--on-accent); }
.pp-skip-card { padding: 9px 10px; border-radius: 9px; border: 1px solid var(--line-soft); background: var(--surface-2); display: flex; flex-direction: column; gap: 8px; }
.pp-skip-head { display: flex; align-items: center; justify-content: space-between; font-size: 11.5px; color: var(--muted); }
.pp-skip-head strong { font-size: 13px; color: #d97706; }
.pp-skip-ops { display: grid; grid-template-columns: repeat(4, 1fr); gap: 5px; }
.pp-btn { height: 28px; padding: 0 6px; border-radius: 7px; border: 1px solid var(--line); background: var(--surface); color: var(--text); font-size: 11px; font-weight: 600; cursor: pointer; white-space: nowrap; }
.pp-btn:hover:not(:disabled) { border-color: var(--accent); color: var(--accent-strong); }
.pp-btn:disabled { opacity: 0.45; cursor: not-allowed; }
.pp-btn-accent { background: var(--accent); border-color: var(--accent); color: var(--on-accent); }
.pp-btn-accent:hover:not(:disabled) { background: var(--accent-strong); color: var(--on-accent); }
.pp-note { margin: 0; font-size: 11px; color: var(--muted); line-height: 1.45; }
.pp-danger-btn { height: 30px; border-radius: 8px; border: 1px solid color-mix(in srgb, var(--danger) 40%, var(--line)); background: color-mix(in srgb, var(--danger) 8%, var(--surface)); color: var(--danger); font-size: 12px; font-weight: 600; display: inline-flex; align-items: center; justify-content: center; gap: 6px; cursor: pointer; }
.pp-danger-btn:disabled { opacity: 0.42; cursor: not-allowed; }
.tnum { font-variant-numeric: tabular-nums; }
</style>
