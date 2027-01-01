<script setup lang="ts">
import type { PlayerAspectMode, PlayerStats, PlayerToneMapping } from '@free-new-desk/contracts';
import AppIcon from '../AppIcon.vue';

const props = defineProps<{
  disabled: boolean;
  isLive: boolean;
  aspectMode: PlayerAspectMode;
  rotateDeg: 0 | 90 | 180 | 270;
  mirror: boolean;
  toneMapping: PlayerToneMapping;
  brightness: number;
  contrast: number;
  saturation: number;
  hwdecEnabled: boolean;
  cachePreset: 'fast' | 'balanced' | 'large';
  seekStep: 5 | 10 | 30;
  autoHideMs: number;
  abLoopA: number | null;
  abLoopB: number | null;
  actualDomain: string | null;
  requestId: string;
  resolution: string;
  stats: PlayerStats | null;
  videoSurfaceMessage: string;
  diagnostics: Record<string, string | number>;
}>();

const emit = defineEmits<{
  (e: 'set-aspect', mode: PlayerAspectMode): void;
  (e: 'rotate-90'): void;
  (e: 'toggle-mirror'): void;
  (e: 'set-tone-mapping', tm: PlayerToneMapping): void;
  (e: 'update-color', payload: { brightness?: number; contrast?: number; saturation?: number }): void;
  (e: 'reset-color'): void;
  (e: 'toggle-hwdec'): void;
  (e: 'set-cache-preset', preset: 'fast' | 'balanced' | 'large'): void;
  (e: 'set-seek-step', step: 5 | 10 | 30): void;
  (e: 'set-auto-hide', ms: number): void;
  (e: 'ab-loop', action: 'setA' | 'setB' | 'clear'): void;
  (e: 'close'): void;
}>();

const ASPECTS: Array<{ key: PlayerAspectMode; label: string }> = [
  { key: 'fit', label: '适应画面' },
  { key: 'fill', label: '满屏裁切' },
  { key: '16:9', label: '16:9' },
  { key: '4:3', label: '4:3' },
  { key: 'stretch', label: '拉伸填充' },
  { key: 'original', label: '原始 1:1' },
];

const TONE_MAPPINGS: Array<{ key: PlayerToneMapping; label: string }> = [
  { key: 'auto', label: '自动' },
  { key: 'bt.2446a', label: 'BT.2446a' },
  { key: 'hable', label: '电影 Hable' },
  { key: 'reinhard', label: '柔和' },
  { key: 'clip', label: '原始直通' },
];

function formatRate(value?: number): string {
  return value && value > 0 ? `${(value / 1000).toFixed(value > 1_000_000 ? 0 : 1)} kbps` : '—';
}

function formatBytes(value?: number): string {
  if (!value || value <= 0) return '—';
  const units = ['B', 'KB', 'MB', 'GB'];
  let n = value;
  let i = 0;
  while (n >= 1024 && i < units.length - 1) {
    n /= 1024;
    i++;
  }
  return `${n.toFixed(i ? 1 : 0)} ${units[i]}`;
}

function formatTime(sec: number | null): string {
  if (sec === null || sec < 0) return '--:--';
  const t = Math.floor(sec);
  const m = Math.floor(t / 60);
  const s = t % 60;
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}
</script>

<template>
  <div class="pp-panel">
    <div class="pp-head">
      <div class="pp-head-title">
        <AppIcon name="action-more" :size="15" />
        <strong>画质工具与实时诊断</strong>
      </div>
      <button class="pp-close" title="返回" aria-label="返回" @click="emit('close')">
        <AppIcon name="action-close" :size="14" />
      </button>
    </div>

    <!-- 6 档全兼容画面比例（音乐模式隐藏视频专属控件） -->
    <template v-if="actualDomain !== 'music'">
    <div class="pp-section">
      <div class="pp-sec-head"><span>画面比例（6 档全兼容）</span></div>
      <div class="pp-grid-3">
        <button
          v-for="item in ASPECTS"
          :key="item.key"
          class="pp-chip"
          :class="{ active: aspectMode === item.key }"
          :disabled="disabled"
          @click="emit('set-aspect', item.key)"
        >
          {{ item.label }}
        </button>
      </div>
    </div>

    <!-- 旋转与镜像 -->
    <div class="pp-section">
      <div class="pp-sec-head"><span>画面变换</span></div>
      <div class="pp-grid-2">
        <button class="pp-btn" :disabled="disabled" @click="emit('rotate-90')">
          <AppIcon name="player-rotate" :size="13" />
          <span>旋转 90°（{{ rotateDeg }}°）</span>
        </button>
        <button class="pp-btn" :class="{ active: mirror }" :disabled="disabled" @click="emit('toggle-mirror')">
          <AppIcon name="player-mirror" :size="13" />
          <span>{{ mirror ? '已镜像' : '水平镜像' }}</span>
        </button>
      </div>
    </div>

    <!-- HDR 色调映射与色彩微调 -->
    <div class="pp-section">
      <div class="pp-sec-head">
        <span>HDR→SDR 色调映射</span>
        <button class="pp-link-btn" :disabled="disabled" @click="emit('reset-color')">重置色彩</button>
      </div>
      <div class="pp-wrap">
        <button
          v-for="tm in TONE_MAPPINGS"
          :key="tm.key"
          class="pp-chip"
          :class="{ active: toneMapping === tm.key }"
          :disabled="disabled"
          @click="emit('set-tone-mapping', tm.key)"
        >
          {{ tm.label }}
        </button>
      </div>
      <div class="pp-slider-row">
        <div class="pp-slider-label"><span>亮度</span><strong class="tnum">{{ brightness }}</strong></div>
        <input type="range" min="-50" max="50" step="1" :value="brightness" :disabled="disabled" aria-label="画面亮度" @input="emit('update-color', { brightness: Number(($event.target as HTMLInputElement).value) })" />
      </div>
      <div class="pp-slider-row">
        <div class="pp-slider-label"><span>对比度</span><strong class="tnum">{{ contrast }}</strong></div>
        <input type="range" min="-50" max="50" step="1" :value="contrast" :disabled="disabled" aria-label="画面对比度" @input="emit('update-color', { contrast: Number(($event.target as HTMLInputElement).value) })" />
      </div>
      <div class="pp-slider-row">
        <div class="pp-slider-label"><span>饱和度</span><strong class="tnum">{{ saturation }}</strong></div>
        <input type="range" min="-50" max="50" step="1" :value="saturation" :disabled="disabled" aria-label="画面饱和度" @input="emit('update-color', { saturation: Number(($event.target as HTMLInputElement).value) })" />
      </div>
    </div>
    </template>

    <!-- 硬件解码与缓冲预设 -->
    <div class="pp-section">
      <div class="pp-sec-head"><span>解码与缓存策略</span></div>
      <div v-if="actualDomain !== 'music'" class="pp-toggle-card">
        <div class="pp-toggle-copy">
          <strong>GPU 硬件解码（D3D11VA）</strong>
          <small>{{ hwdecEnabled ? '当前已开启硬件加速' : '当前为 CPU 软件解码' }}</small>
        </div>
        <button class="pp-switch" role="switch" :aria-checked="hwdecEnabled" aria-label="硬件解码开关" :class="{ on: hwdecEnabled }" @click="emit('toggle-hwdec')">
          <i />
        </button>
      </div>
      <div class="pp-grid-3">
        <button class="pp-chip" :class="{ active: cachePreset === 'fast' }" @click="emit('set-cache-preset', 'fast')">极速 10s</button>
        <button class="pp-chip" :class="{ active: cachePreset === 'balanced' }" @click="emit('set-cache-preset', 'balanced')">均衡 20s</button>
        <button class="pp-chip" :class="{ active: cachePreset === 'large' }" @click="emit('set-cache-preset', 'large')">大缓冲 60s</button>
      </div>
    </div>

    <!-- 控台习惯 & A-B 区间循环 -->
    <div class="pp-section">
      <div class="pp-sec-head"><span>快进/快退步长</span></div>
      <div class="pp-grid-3">
        <button v-for="s in ([5, 10, 30] as const)" :key="s" class="pp-chip tnum" :class="{ active: seekStep === s }" @click="emit('set-seek-step', s)">{{ s }} 秒</button>
      </div>
      <div class="pp-sec-head" style="margin-top: 4px"><span>控台空闲淡出</span></div>
      <div class="pp-grid-4">
        <button v-for="opt in [{ v: 3000, l: '3s' }, { v: 5000, l: '5s' }, { v: 10000, l: '10s' }, { v: 0, l: '常显' }]" :key="opt.v" class="pp-chip" :class="{ active: autoHideMs === opt.v }" @click="emit('set-auto-hide', opt.v)">
          {{ opt.l }}
        </button>
      </div>
      <template v-if="!isLive && !disabled">
        <div class="pp-sec-head" style="margin-top: 4px">
          <span>A-B 区间循环</span>
          <span class="tnum">{{ formatTime(abLoopA) }} → {{ formatTime(abLoopB) }}</span>
        </div>
        <div class="pp-grid-3">
          <button class="pp-chip" :class="{ active: abLoopA !== null }" @click="emit('ab-loop', 'setA')">设 A 点</button>
          <button class="pp-chip" :class="{ active: abLoopB !== null }" @click="emit('ab-loop', 'setB')">设 B 点</button>
          <button class="pp-chip" :disabled="abLoopA === null && abLoopB === null" @click="emit('ab-loop', 'clear')">清除</button>
        </div>
      </template>
    </div>

    <!-- 快捷键速查 -->
    <div class="pp-section">
      <div class="pp-sec-head"><span>键盘快捷键速查</span></div>
      <div class="pp-kbd-grid">
        <div><kbd>Space</kbd><span>播放/暂停</span></div>
        <div><kbd>← / →</kbd><span>快退/快进</span></div>
        <div><kbd>长按 →</kbd><span>临时 2×</span></div>
        <div><kbd>↑ / ↓</kbd><span>音量 ±5%</span></div>
        <div><kbd>D / S / A</kbd><span>弹幕/字幕/音轨</span></div>
        <div><kbd>E / I</kbd><span>选集/片头尾</span></div>
        <div><kbd>Z / X</kbd><span>字幕偏移</span></div>
        <div><kbd>[ / ]</kbd><span>倍速减/加</span></div>
        <div><kbd>F / P / M</kbd><span>全屏/画中画/静音</span></div>
        <div><kbd>Ctrl+S</kbd><span>立即截图</span></div>
      </div>
    </div>

    <!-- 实时解码与诊断明细 -->
    <dl class="pp-info-list">
      <div><dt>播放域 / 会话</dt><dd class="tnum">{{ actualDomain ?? '—' }} / {{ requestId.slice(0, 8) || '—' }}</dd></div>
      <div><dt>分辨率 / 帧率</dt><dd class="tnum">{{ resolution }} / {{ stats?.fps ? stats.fps.toFixed(2) + ' fps' : '—' }}</dd></div>
      <div><dt>容器 / 视频码率</dt><dd class="tnum">{{ stats?.containerFormat || '—' }} · {{ formatRate(stats?.videoBitrate) }}</dd></div>
      <div><dt>音频采样 / 码率</dt><dd class="tnum">{{ stats?.sampleRate ? Math.round(stats.sampleRate / 1000) + ' kHz' : '—' }} · {{ formatRate(stats?.audioBitrate) }}</dd></div>
      <div><dt>硬件解码</dt><dd>{{ stats?.hwdec || '—' }}</dd></div>
      <div><dt>缓存占用</dt><dd class="tnum">{{ stats ? `${formatBytes(stats.cacheBytes)} / ${formatBytes(stats.cacheMaxBytes)}` : '—' }}</dd></div>
      <div><dt>画面窗口</dt><dd>{{ videoSurfaceMessage }}</dd></div>
      <div><dt>文件大小</dt><dd class="tnum">{{ formatBytes(stats?.fileSize) }}</dd></div>
    </dl>

    <div class="pp-runtime-box">
      <strong>PlayerHost 运行信息</strong>
      <small>应用 V{{ diagnostics.appVersion ?? '—' }} · {{ diagnostics.architecture ?? 'x64' }}</small>
      <small>libmpv：{{ String(diagnostics.libmpv ?? '—').split(';')[0] }}</small>
      <small>GPU：{{ String(diagnostics.gpu ?? '—').slice(0, 56) }}</small>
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
.pp-link-btn { border: 0; background: transparent; color: var(--accent-strong); font-size: 11px; font-weight: 600; cursor: pointer; padding: 0; }
.pp-grid-2 { display: grid; grid-template-columns: 1fr 1fr; gap: 6px; }
.pp-grid-3 { display: grid; grid-template-columns: repeat(3, 1fr); gap: 5px; }
.pp-grid-4 { display: grid; grid-template-columns: repeat(4, 1fr); gap: 5px; }
.pp-wrap { display: flex; flex-wrap: wrap; gap: 5px; }
.pp-chip { height: 27px; padding: 0 7px; border-radius: 7px; border: 1px solid var(--line-soft); background: var(--surface-2); color: var(--text); font-size: 11px; font-weight: 500; cursor: pointer; white-space: nowrap; }
.pp-chip.active { background: var(--accent-soft); border-color: var(--accent); color: var(--accent-strong); font-weight: 650; }
.pp-chip:disabled { opacity: 0.45; cursor: not-allowed; }
.pp-btn { height: 30px; padding: 0 8px; border-radius: 8px; border: 1px solid var(--line); background: var(--surface-2); color: var(--text); font-size: 11.5px; font-weight: 500; display: inline-flex; align-items: center; justify-content: center; gap: 5px; cursor: pointer; }
.pp-btn.active { border-color: var(--accent); background: var(--accent-soft); color: var(--accent-strong); font-weight: 600; }
.pp-btn:disabled { opacity: 0.45; cursor: not-allowed; }
.pp-slider-row { display: flex; flex-direction: column; gap: 2px; }
.pp-slider-label { display: flex; justify-content: space-between; font-size: 11px; color: var(--muted); }
.pp-slider-label strong { color: var(--text); font-weight: 600; }
.pp-slider-row input[type='range'] { width: 100%; accent-color: var(--accent); }
.pp-toggle-card { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 8px 10px; border-radius: 9px; border: 1px solid var(--line-soft); background: var(--surface-2); }
.pp-toggle-copy { display: flex; flex-direction: column; gap: 2px; }
.pp-toggle-copy strong { font-size: 12px; }
.pp-toggle-copy small { font-size: 10.5px; color: var(--muted); }
.pp-switch { flex: none; width: 38px; height: 22px; padding: 2px; border-radius: 99px; border: 1px solid var(--line); background: var(--surface); cursor: pointer; display: flex; align-items: center; }
.pp-switch i { width: 16px; height: 16px; border-radius: 50%; background: var(--muted); transition: transform 0.18s ease, background 0.18s ease; display: block; }
.pp-switch.on { background: var(--accent); border-color: var(--accent); }
.pp-switch.on i { transform: translateX(16px); background: var(--on-accent); }
.pp-kbd-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 4px 8px; padding: 7px 8px; border-radius: 8px; background: var(--surface-2); border: 1px solid var(--line-soft); }
.pp-kbd-grid > div { display: flex; align-items: center; justify-content: space-between; gap: 4px; font-size: 10.5px; color: var(--muted); }
.pp-kbd-grid kbd { padding: 1px 5px; border-radius: 4px; border: 1px solid var(--line); background: var(--surface); color: var(--text); font-family: inherit; font-size: 10px; font-weight: 600; }
.pp-info-list { margin: 0; padding-top: 8px; border-top: 1px solid var(--line-soft); display: flex; flex-direction: column; gap: 5px; }
.pp-info-list > div { display: flex; justify-content: space-between; gap: 8px; font-size: 11px; }
.pp-info-list dt { color: var(--muted); }
.pp-info-list dd { margin: 0; text-align: right; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.pp-runtime-box { padding-top: 8px; border-top: 1px solid var(--line-soft); display: flex; flex-direction: column; gap: 3px; }
.pp-runtime-box strong { font-size: 12px; }
.pp-runtime-box small { font-size: 10.5px; color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.tnum { font-variant-numeric: tabular-nums; }
</style>
