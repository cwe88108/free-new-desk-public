<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { onBeforeRouteLeave, useRouter } from 'vue-router';
import AppIcon from '../components/AppIcon.vue';
import PlayerSubtitlePanel from '../components/player/PlayerSubtitlePanel.vue';
import type { SubtitlePresetKey } from '../components/player/PlayerSubtitlePanel.vue';
import PlayerAudioPanel from '../components/player/PlayerAudioPanel.vue';
import PlayerSkipPanel from '../components/player/PlayerSkipPanel.vue';
import PlayerEpisodesPanel from '../components/player/PlayerEpisodesPanel.vue';
import type { EpisodeItem } from '../components/player/PlayerEpisodesPanel.vue';
import PlayerMorePanel from '../components/player/PlayerMorePanel.vue';
import PlayerDanmakuPanel from '../components/player/PlayerDanmakuPanel.vue';
import type { DanmakuAreaKey, DanmakuSettings } from '../components/player/PlayerDanmakuPanel.vue';
import PlayerSwitchSourcePanel from '../components/player/PlayerSwitchSourcePanel.vue';
import type { CrossSourceCandidate } from '../components/player/PlayerSwitchSourcePanel.vue';
import type {
  EpgProgram,
  LiveGroup,
  PlaybackHistoryEntry,
  PlayerAspectMode,
  PlayerLoadStatus,
  PlayerStats,
  PlayerToneMapping,
  PlayerTrack,
} from '@free-new-desk/contracts';
import { createNativeSurfaceLease, type NativeSurfaceLease } from '../native-surface';
import { onPlaybackStage } from '../playback-events';
import {
  usePlaybackSessionStore,
  clockStats,
  clockStale,
  clockLoadStatus,
  clockRuntime,
  refreshPlaybackClock,
} from '../stores/playback-session';

type RuntimeSession = {
  generation: number;
  requestId: string;
  domain: 'vod' | 'live' | 'music' | null;
  status: string;
  loadId?: string;
  historyId?: string;
  sourceId?: string;
  channelId?: string;
  channelName?: string;
  group?: string;
  tvgId?: string;
  routeIndex?: number;
  routeCount?: number;
  videoId?: string;
  episodeId?: string;
  flag?: string;
  episodeName?: string;
  trackId?: string;
  embeddedDanmakuUrl?: string;
  controlRevision?: number;
  url?: string;
  error?: string;
  updatedAt: number;
};

type SessionStats = PlayerStats & {
  domain?: 'vod' | 'live' | 'music' | null;
  requestId?: string;
  sessionGeneration?: number;
  sessionStatus?: string;
  sessionLoadId?: string;
};

type PendingVodPlayback = {
  requestId: string;
  createdAt: number;
  request: {
    sourceId: string;
    videoId: string;
    videoName: string;
    flag: string;
    episodeId: string;
    episodeName: string;
    poster?: string;
    episodeListJson: string;
  };
  sourceName: string;
};

type PendingEpisode = { flag: string; id: string; name: string };
type ContextPanel =
  | 'queue'
  | 'danmaku'
  | 'subtitle'
  | 'audio'
  | 'skip'
  | 'episodes'
  | 'live-channels'
  | 'live-epg'
  | 'switch'
  | 'more';

const SPEED_PRESETS = [0.5, 0.75, 1, 1.25, 1.5, 2, 3];
const ASPECT_LABELS: Record<PlayerAspectMode, string> = {
  fit: '适应',
  fill: '满屏裁切',
  '16:9': '16:9',
  '4:3': '4:3',
  stretch: '拉伸',
  original: '原始 1:1',
};
const SUB_PRESET_STYLES: Record<SubtitlePresetKey, { color: string; backColor: string; borderSize: number }> = {
  outline: { color: '#FFFFFFFF', backColor: '#00000000', borderSize: 3 },
  box: { color: '#FFF8F4EE', backColor: '#9914100C', borderSize: 1.2 },
  gold: { color: '#FFF6D68A', backColor: '#44100C08', borderSize: 2.6 },
};

function readStorage(key: string, fallback: string): string {
  try {
    return localStorage.getItem(key) ?? fallback;
  } catch {
    return fallback;
  }
}
function writeStorage(key: string, value: string): void {
  try {
    localStorage.setItem(key, value);
  } catch {
    /* optional */
  }
}

const router = useRouter();
const playbackSession = usePlaybackSessionStore();
const activePanel = ref<ContextPanel>('queue');
const sideCollapsed = ref(readStorage('player.sideCollapsed', '0') === '1');
const surface = ref<HTMLElement | null>(null);
const paused = ref(false);
const muted = ref(false);
const volume = ref(100);
const hwdecEnabled = ref(readStorage('player.hwdec', 'on') !== 'off');
const surfaceError = ref('');
const playbackError = ref('');
const playbackCode = ref('');
const volumeTouched = ref(false);
const autoNext = ref(true);
const lastFailed = ref<PlaybackHistoryEntry | null>(null);
const lastFailedPending = ref<PendingVodPlayback | null>(null);
const draggedIndex = ref(-1);
const speed = ref(1);
const pip = ref(false);
const fullscreen = ref(false);
const status = ref('');
const stats = ref<SessionStats | null>(null);
const tracks = ref<PlayerTrack[]>([]);
const loadStatus = ref<PlayerLoadStatus | null>(null);
const runtimeSession = ref<RuntimeSession>({
  generation: 0,
  requestId: '',
  domain: null,
  status: 'idle',
  updatedAt: 0,
});
const queue = ref<PlaybackHistoryEntry[]>([]);
const queuePersisted = ref(false);
const diagnostics = ref<Record<string, string | number>>({});
const seekValue = ref(0);
const seeking = ref(false);
const controlsHidden = ref(false);
const stageHover = ref(false);
const hoverTimeSec = ref<number | null>(null);
const hoverPercent = ref(0);
const clockText = ref('');

// ── P0 Subtitle / Audio / Video / Skip states ──────────────────────────────
const primarySid = ref('auto');
const secondarySid = ref('no');
const activeAid = ref('auto');
const subtitleDelay = ref(0);
const audioDelay = ref(0);
const subScale = ref(Math.min(1.6, Math.max(0.7, Number(readStorage('player.subScale', '1.0')) || 1.0)));
const subPos = ref(Math.min(100, Math.max(75, Number(readStorage('player.subPos', '96')) || 96)));
const subPreset = ref<SubtitlePresetKey>(
  (['outline', 'box', 'gold'].includes(readStorage('player.subPreset', 'outline'))
    ? readStorage('player.subPreset', 'outline')
    : 'outline') as SubtitlePresetKey,
);
const boundSubtitleName = ref('');
const nightAudio = ref(readStorage('player.nightAudio', '0') === '1');
const preferredAudioLang = ref(readStorage('player.audioLang', ''));
const aspectMode = ref<PlayerAspectMode>(
  (['fit', 'fill', '16:9', '4:3', 'stretch', 'original'].includes(readStorage('player.aspectMode', 'fit'))
    ? readStorage('player.aspectMode', 'fit')
    : 'fit') as PlayerAspectMode,
);
const rotateDeg = ref<0 | 90 | 180 | 270>(0);
const mirror = ref(false);
const toneMapping = ref<PlayerToneMapping>(
  (['auto', 'bt.2446a', 'hable', 'reinhard', 'clip'].includes(readStorage('player.toneMapping', 'auto'))
    ? readStorage('player.toneMapping', 'auto')
    : 'auto') as PlayerToneMapping,
);
const brightness = ref(0);
const contrast = ref(0);
const saturation = ref(0);
const cachePreset = ref<'fast' | 'balanced' | 'large'>(
  (['fast', 'balanced', 'large'].includes(readStorage('player.cachePreset', 'balanced'))
    ? readStorage('player.cachePreset', 'balanced')
    : 'balanced') as 'fast' | 'balanced' | 'large',
);
const seekStep = ref<5 | 10 | 30>(
  ([5, 10, 30].includes(Number(readStorage('player.seekStep', '10')))
    ? (Number(readStorage('player.seekStep', '10')) as 5 | 10 | 30)
    : 10),
);
const autoHideMs = ref(Number(readStorage('player.autoHideMs', '3000')) || 0);
const abLoopA = ref<number | null>(null);
const abLoopB = ref<number | null>(null);

// Skip memory
const skipEnabled = ref(true);
const skipIntroMs = ref(0);
const skipOutroMs = ref(0);
const skipDisplayTitle = ref('');
const skipUndoBanner = ref<{ introSec: number; timer?: ReturnType<typeof setTimeout> } | null>(null);
let introSkippedLoadId = '';
let outroTriggeredLoadId = '';

// P1 Danmaku
const danmakuSettings = ref<DanmakuSettings>({
  enabled: readStorage('player.danmaku.enabled', '0') === '1',
  area: (['TOP_QUARTER', 'TOP_HALF', 'FULL'].includes(readStorage('player.danmaku.area', 'TOP_QUARTER'))
    ? readStorage('player.danmaku.area', 'TOP_QUARTER')
    : 'TOP_QUARTER') as DanmakuAreaKey,
  alphaPercent: Number(readStorage('player.danmaku.alpha', '75')) || 75,
  fontSize: Number(readStorage('player.danmaku.fontSize', '36')) || 36,
  speedPercent: Number(readStorage('player.danmaku.speed', '100')) || 100,
  filterSpecial: readStorage('player.danmaku.filterSpecial', '0') === '1',
  offsetMs: 0,
});
const danmakuLoading = ref(false);
const danmakuKey = ref('');
const danmakuStatusLabel = ref('');
const danmakuTotalCount = ref(0);
const danmakuRenderedCount = ref(0);
const danmakuError = ref('');
let danmakuAppliedLoadId = '';

// P1 Cross-source / Route switch
const switchingTarget = ref('');
let pendingResumeSeekSec: number | null = null;
let pendingResumeLoadIdSeen = '';

// Live adaptive domain data
const liveGroups = ref<LiveGroup[]>([]);
const liveEpgPrograms = ref<EpgProgram[]>([]);
const liveEpgLoading = ref(false);
let loadedLiveSourceId = '';
let loadedEpgKey = '';

// Long-press right arrow temporary 2x speed
let holdSpeedTimer: ReturnType<typeof setTimeout> | undefined;
let holdSpeedActive = false;
let holdSpeedRestore = 1;

// Lifecycle handles
let allowSurfaceSync = true;
let surfaceLease: NativeSurfaceLease | undefined;
let controlsIdleTimer: ReturnType<typeof setTimeout> | undefined;
let removePlaybackStage: (() => void) | undefined;
let removeBackendStage: (() => void) | undefined;
let removeFullscreenChanged: (() => void) | undefined;
let removeRuntimeSessionChanged: (() => void) | undefined;
let removeOverlayAction: (() => void) | undefined;
let removeSubtitleDropped: (() => void) | undefined;
let removeFsOverlayCmd: (() => void) | undefined;
let bufferingStarted = 0;
let videoMetadataStarted = 0;
let autoAdvanceLocked = false;
let consumedEofLoadId = '';
let lastProgressPersist = 0;
let timer: ReturnType<typeof setInterval> | undefined;
let clockTimer: ReturnType<typeof setInterval> | undefined;
let observer: ResizeObserver | undefined;
let surfaceRaf = 0;
let lastSurfaceError = '';
let lastInitializedLoadId = '';

const actualDomain = computed(() => runtimeSession.value.domain ?? stats.value?.domain ?? null);
const liveRetrying = ref(false);
let tracksRefresh: Pick<RuntimeSession, 'generation' | 'requestId' | 'loadId'> | undefined;
let loadedTracksKey = '';
let liveBufferProbe: { loadId: string; position: number; since: number } | undefined;
const liveBufferingLoadId = ref('');
const liveBuffering = computed(
  () =>
    !paused.value &&
    !seeking.value &&
    !clockStale.value &&
    runtimeSession.value.status === 'playing' &&
    Boolean(liveBufferingLoadId.value) &&
    liveBufferingLoadId.value === runtimeSession.value.loadId,
);

function updateLiveBuffering(sample: SessionStats | null) {
  const loadId = sample?.loadId;
  if (
    !loadId ||
    actualDomain.value !== 'live' ||
    runtimeSession.value.status !== 'playing' ||
    sample.sampleFresh !== true ||
    sample.samplePositionStable === false ||
    sample.paused ||
    seeking.value ||
    sample.position <= 0 ||
    sample.cacheDuration > 0.1
  ) {
    liveBufferProbe = undefined;
    liveBufferingLoadId.value = '';
    return;
  }
  const now = performance.now();
  if (liveBufferProbe?.loadId !== loadId || Math.abs(liveBufferProbe.position - sample.position) >= 0.1) {
    liveBufferProbe = { loadId, position: sample.position, since: now };
    liveBufferingLoadId.value = '';
    return;
  }
  if (now - liveBufferProbe.since >= 1500) liveBufferingLoadId.value = loadId;
}

const isVod = computed(() => actualDomain.value === 'vod');
const isLive = computed(() => actualDomain.value === 'live');
const isMusic = computed(() => actualDomain.value === 'music');
const audioTracks = computed(() => tracks.value.filter((track) => track.type === 'audio'));
const subtitleTracks = computed(() => tracks.value.filter((track) => track.type === 'sub' && !track.danmaku));
const resolution = computed(() => (stats.value?.width && stats.value?.height ? stats.value.width + ' × ' + stats.value.height : '—'));

function videoSurfaceStatus(): string {
  if (actualDomain.value === 'music') return '音乐模式，无视频窗口';
  const sample = stats.value;
  const current = runtimeSession.value;
  if (!sample || sample.sampleFresh !== true || sample.requestId !== current.requestId || (current.loadId && sample.loadId !== current.loadId)) return '等待当前会话的画面诊断';
  const s = sample.videoSurface;
  if (!s) return '当前内核未提供窗口诊断';
  if (!s.windowExists) return '视频窗口不存在，请重新挂载';
  if (!s.requestedVisible) return '视频窗口当前未请求显示';
  if (s.mode === 'embedded') {
    if (!s.parentExists || !s.parentMatches) return '视频窗口未挂到当前应用窗口，请重新挂载';
    if (!s.parentVisible) return '应用窗口已隐藏或最小化';
    if (!s.withinParent) return '视频区域超出应用窗口，请重新挂载';
  }
  if (s.width < 2 || s.height < 2) return '视频窗口尺寸异常，请重新挂载';
  if (!s.windowVisible) return '视频窗口处于隐藏状态，请重新挂载';
  return '窗口显示条件满足；实际画面仍需确认';
}
const videoSurfaceMessage = computed(videoSurfaceStatus);

const boundHistory = ref<PlaybackHistoryEntry | null>(null);
async function refreshBoundHistory() {
  const { requestId, historyId, domain } = runtimeSession.value;
  boundHistory.value = null;
  if (domain !== 'vod' || !historyId) return;
  try {
    const rows = await window.desktop.history.list(200);
    if (!allowSurfaceSync || runtimeSession.value.requestId !== requestId || runtimeSession.value.historyId !== historyId) return;
    boundHistory.value = rows.find((item) => item.id === historyId) ?? null;
  } catch {
    /* keep playback usable */
  }
}
watch([() => runtimeSession.value.requestId, () => runtimeSession.value.historyId], () => {
  void refreshBoundHistory();
}, { immediate: true });

const currentQueueEntry = computed(() => {
  if (!isVod.value) return null;
  const session = runtimeSession.value;
  if (
    boundHistory.value?.id === session.historyId &&
    boundHistory.value?.sourceId === session.sourceId &&
    boundHistory.value?.videoId === session.videoId &&
    boundHistory.value?.episodeId === session.episodeId
  )
    return boundHistory.value;
  if (session.sourceId && session.videoId && session.episodeId) {
    return queue.value.find((item) => item.sourceId === session.sourceId && item.videoId === session.videoId && item.episodeId === session.episodeId) ?? null;
  }
  const currentPath = stats.value?.path;
  return currentPath ? queue.value.find((item) => item.url === currentPath) ?? null : null;
});

const mediaTitleRaw = computed(() => {
  if (isVod.value && currentQueueEntry.value) return currentQueueEntry.value.videoName;
  if (lastFailedPending.value) return lastFailedPending.value.request.videoName;
  return '';
});

const currentEpisodeName = computed(() => {
  if (isVod.value && currentQueueEntry.value?.episodeName) return currentQueueEntry.value.episodeName;
  if (runtimeSession.value.episodeName) return runtimeSession.value.episodeName;
  return '';
});

const currentTitle = computed(() => {
  if (isVod.value && currentQueueEntry.value) {
    return `${currentQueueEntry.value.videoName}${currentQueueEntry.value.episodeName ? ' · ' + currentQueueEntry.value.episodeName : ''}`;
  }
  if (actualDomain.value === 'live') return runtimeSession.value.channelName || '电视直播';
  if (actualDomain.value === 'music') {
    const rawPath = stats.value?.path ?? '';
    const leaf = rawPath ? rawPath.split(/[\\/]/).pop()?.split('?')[0] ?? '' : '';
    let clean = leaf.replace(/\.[^.]{1,6}$/, '');
    try { clean = decodeURIComponent(clean); } catch { /* ignore */ }
    return clean || '无损音乐';
  }
  return '沉浸播放器';
});

const subtitleBindingKey = computed(() => {
  const s = runtimeSession.value;
  if (!isVod.value || !s.sourceId || !s.videoId || !s.episodeId) return '';
  return `${s.sourceId}|${s.videoId}|${s.episodeId}`;
});

const currentEpisodes = computed(() => currentQueueEntry.value?.episodes ?? []);
const pendingEpisodes = computed<PendingEpisode[]>(() => {
  try {
    const value = JSON.parse(lastFailedPending.value?.request.episodeListJson ?? '[]') as unknown;
    return Array.isArray(value)
      ? value.filter(
          (item): item is PendingEpisode =>
            Boolean(
              item &&
                typeof item === 'object' &&
                typeof (item as PendingEpisode).flag === 'string' &&
                typeof (item as PendingEpisode).id === 'string' &&
                typeof (item as PendingEpisode).name === 'string',
            ),
        )
      : [];
  } catch {
    return [];
  }
});
const activeEpisodes = computed(() => (currentEpisodes.value.length ? currentEpisodes.value : pendingEpisodes.value));
const currentFlag = computed(() => currentQueueEntry.value?.flag ?? runtimeSession.value.flag ?? lastFailedPending.value?.request.flag ?? '');
const currentFlagEpisodes = computed(() => {
  const fl = currentFlag.value;
  const filtered = fl ? activeEpisodes.value.filter((item) => item.flag === fl) : activeEpisodes.value;
  return filtered.length ? filtered : activeEpisodes.value;
});
const currentEpisodeIndex = computed(() => {
  const current = currentQueueEntry.value;
  if (!current?.episodeId) return -1;
  return currentEpisodes.value.findIndex((item) => item.id === current.episodeId && (!current.flag || item.flag === current.flag));
});
const currentFlagEpisodeIndex = computed(() => {
  const epId = currentQueueEntry.value?.episodeId ?? runtimeSession.value.episodeId;
  if (!epId) return -1;
  return currentFlagEpisodes.value.findIndex((item) => item.id === epId);
});
const canPrevious = computed(() => isVod.value && currentFlagEpisodeIndex.value > 0);
const canNext = computed(() => isVod.value && currentFlagEpisodeIndex.value >= 0 && currentFlagEpisodeIndex.value < currentFlagEpisodes.value.length - 1);
const routeFlags = computed(() => [...new Set(activeEpisodes.value.map((item) => item.flag))]);
const nextRouteFlag = computed(() => {
  if (!isVod.value && !lastFailedPending.value) return '';
  const flags = routeFlags.value;
  if (flags.length < 2) return '';
  const current = currentQueueEntry.value?.flag ?? lastFailedPending.value?.request.flag ?? flags[0]!;
  const position = flags.indexOf(current);
  return flags[(position + 1) % flags.length] ?? '';
});
const failureSourceName = computed(() => currentQueueEntry.value?.sourceName ?? lastFailedPending.value?.sourceName ?? '—');
const failureFlag = computed(() => currentQueueEntry.value?.flag ?? lastFailedPending.value?.request.flag ?? '—');

// Capsule summaries for Layer 3
const subtitleCapsuleText = computed(() => {
  if (primarySid.value === 'no') return '字幕 · 关';
  if (secondarySid.value !== 'no') return '字幕 · 双语';
  if (boundSubtitleName.value) return '字幕 · 外挂';
  const sel = subtitleTracks.value.find((t) => t.selected);
  if (sel) return `字幕 · ${(sel.language || sel.title || '内封').slice(0, 6)}`;
  return '字幕';
});

const audioCapsuleText = computed(() => {
  if (nightAudio.value) return '音轨 · 夜间';
  const sel = audioTracks.value.find((t) => t.selected);
  if (sel?.codec) {
    const ch = sel.channels === 6 ? ' 5.1' : sel.channels === 8 ? ' 7.1' : sel.channels === 2 ? ' 2.0' : '';
    return `音轨 · ${sel.codec.toUpperCase()}${ch}`;
  }
  if (stats.value?.audioFormat) {
    const ch = stats.value.audioChannels === 6 ? ' 5.1' : stats.value.audioChannels === 8 ? ' 7.1' : '';
    return `音轨 · ${stats.value.audioFormat.toUpperCase()}${ch}`;
  }
  return '音轨';
});

const skipCapsuleText = computed(() => {
  if (!skipEnabled.value || (skipIntroMs.value <= 0 && skipOutroMs.value <= 0)) return '片头/尾';
  const intro = skipIntroMs.value > 0 ? formatTime(skipIntroMs.value / 1000) : '';
  return intro ? `跳过 ${intro}` : '跳过已设';
});

const currentLiveEpgNow = computed(() => {
  const now = Date.now();
  for (const p of liveEpgPrograms.value) {
    const s = Date.parse(p.start);
    const e = Date.parse(p.stop);
    if (Number.isFinite(s) && Number.isFinite(e) && now >= s && now <= e) {
      const pct = e > s ? Math.min(100, Math.max(0, Math.round(((now - s) / (e - s)) * 100))) : 0;
      return { title: p.title, percent: pct };
    }
  }
  return null;
});

const netSpeedText = computed(() => {
  const bps = stats.value?.cacheSpeed ?? 0;
  if (!bps || bps <= 0) return '';
  if (bps >= 1024 * 1024) return `↓ ${(bps / (1024 * 1024)).toFixed(1)} MB/s`;
  if (bps >= 1024) return `↓ ${Math.round(bps / 1024)} KB/s`;
  return `↓ ${Math.round(bps)} B/s`;
});

const introMarkerPercent = computed(() => {
  const dur = displayDuration.value;
  if (!isVod.value || !skipEnabled.value || !dur || skipIntroMs.value <= 0) return 0;
  return Math.min(35, (skipIntroMs.value / 1000 / dur) * 100);
});

const outroMarkerPercent = computed(() => {
  const dur = displayDuration.value;
  if (!isVod.value || !skipEnabled.value || !dur || skipOutroMs.value <= 0) return 0;
  return Math.min(35, (skipOutroMs.value / 1000 / dur) * 100);
});

function playbackCodeOf(message: string) {
  return /^\[(P\d{4})\]/.exec(message)?.[1] ?? '';
}
function stripPlaybackCode(message: string) {
  return message.replace(/^\[(P\d{4})\]\s*/, '');
}
function formatTime(value: number | undefined) {
  const total = Math.max(0, Math.floor(value ?? 0));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  return (h ? h.toString().padStart(2, '0') + ':' : '') + m.toString().padStart(2, '0') + ':' + s.toString().padStart(2, '0');
}
function formatRate(value: number | undefined) {
  return value && value > 0 ? (value / 1000).toFixed(value > 1000000 ? 0 : 1) + ' kbps' : '—';
}
function formatBytes(value: number | undefined) {
  if (!value || value <= 0) return '—';
  const units = ['B', 'KB', 'MB', 'GB'];
  let n = value;
  let i = 0;
  while (n >= 1024 && i < units.length - 1) {
    n /= 1024;
    i++;
  }
  return n.toFixed(i ? 1 : 0) + ' ' + units[i];
}

function applyRuntime(value: RuntimeSession) {
  if (value.generation < runtimeSession.value.generation || (value.generation === runtimeSession.value.generation && value.updatedAt < runtimeSession.value.updatedAt)) return;
  if (value.requestId !== runtimeSession.value.requestId || value.loadId !== runtimeSession.value.loadId || value.status === 'stopped') {
    stats.value = null;
    tracks.value = [];
    loadStatus.value = null;
  }
  runtimeSession.value = value;
  if (value.status === 'stopped') {
    paused.value = true;
    seekValue.value = 0;
    seeking.value = false;
    pip.value = false;
    fullscreen.value = false;
  }
  if (value.status === 'paused' || value.status === 'playing') paused.value = value.status === 'paused';
  if (value.status === 'failed' && value.error && (value.domain === 'live' || value.error.startsWith('[PLAYER_TRANSPORT_FAILED]'))) {
    playbackError.value = value.error;
    playbackCode.value = value.error.startsWith('[PLAYER_TRANSPORT_FAILED]') ? 'PLAYER_TRANSPORT_FAILED' : playbackCodeOf(value.error);
    status.value = value.error;
  }
  if (value.domain !== 'vod') {
    lastFailed.value = null;
    autoAdvanceLocked = false;
    consumedEofLoadId = '';
  }
}

let lastHistorySample: { requestId: string; loadId: string; sampleSeq: number; seekRevision: number } | undefined;
function persistCurrentHistoryProgress(sample: SessionStats) {
  const current = runtimeSession.value;
  if (
    current.domain !== 'vod' ||
    !current.historyId ||
    !current.requestId ||
    !current.loadId ||
    sample.requestId !== current.requestId ||
    sample.loadId !== current.loadId ||
    sample.sampleFresh !== true ||
    sample.samplePositionStable === false
  )
    return;
  const sampleSeq = sample.sampleSeq;
  const seekRevision = sample.seekRevision;
  if (!Number.isSafeInteger(sampleSeq) || sampleSeq === undefined || sampleSeq < 1 || !Number.isSafeInteger(seekRevision) || seekRevision === undefined || seekRevision < 0) return;
  if (lastHistorySample?.requestId === current.requestId && lastHistorySample.loadId === current.loadId && (sampleSeq <= lastHistorySample.sampleSeq || seekRevision < lastHistorySample.seekRevision))
    return;
  lastHistorySample = { requestId: current.requestId, loadId: current.loadId, sampleSeq, seekRevision };
  if (Date.now() - lastProgressPersist < 5000) return;
  lastProgressPersist = Date.now();
  void window.desktop.history.updateProgress(current.historyId, sample.position, sample.duration).catch(() => undefined);
}

function refreshTracks(force = false) {
  const { generation, requestId, loadId, status: st } = runtimeSession.value;
  if (!requestId || !loadId || st === 'stopped' || st === 'ended' || st === 'failed') return;
  const key = `${generation}:${requestId}:${loadId}`;
  if (!force && loadedTracksKey === key) return;
  if (tracksRefresh?.generation === generation && tracksRefresh.requestId === requestId && tracksRefresh.loadId === loadId) return;
  const pending = { generation, requestId, loadId };
  tracksRefresh = pending;
  void window.desktop.playback
    .query('tracks')
    .then((result) => {
      if (tracksRefresh !== pending) return;
      const current = runtimeSession.value;
      if (current.generation === generation && current.requestId === requestId && current.loadId === loadId && current.status !== 'stopped') {
        tracks.value = result;
        loadedTracksKey = key;
      }
    })
    .catch(() => {})
    .finally(() => {
      if (tracksRefresh === pending) tracksRefresh = undefined;
    });
}

function triggerVodAutoNext(currentLoadId: string) {
  const requestId = runtimeSession.value.requestId;
  if (!autoNext.value || !canNext.value || !currentLoadId || !requestId || consumedEofLoadId === currentLoadId || autoAdvanceLocked) return;
  consumedEofLoadId = currentLoadId;
  autoAdvanceLocked = true;
  void window.desktop.playback
    .claimNaturalEnd({ loadId: currentLoadId, requestId, domain: 'vod' })
    .then((claimed) => {
      if (claimed) return playAdjacent(1, 'auto-next');
      return undefined;
    })
    .finally(() => {
      autoAdvanceLocked = false;
    });
}

function dismissSkipUndo() {
  if (skipUndoBanner.value?.timer) clearTimeout(skipUndoBanner.value.timer);
  skipUndoBanner.value = null;
}

async function undoIntroSkip() {
  dismissSkipUndo();
  await command({ command: 'seek', value: 0, absolute: true });
  status.value = '已撤销片头跳过，回到 00:00';
}

function checkAutoSkip(sample: SessionStats) {
  if (!isVod.value || !skipEnabled.value || seeking.value || paused.value) return;
  const loadId = runtimeSession.value.loadId ?? '';
  if (!loadId || sample.duration <= 60) return;

  // Intro auto-skip: once per loadId when starting near beginning
  const introSec = skipIntroMs.value / 1000;
  if (introSec >= 5 && introSec < sample.duration - 20 && introSkippedLoadId !== loadId) {
    if (sample.position >= 0.5 && sample.position < Math.min(introSec - 2, 12)) {
      introSkippedLoadId = loadId;
      void command({ command: 'seek', value: introSec, absolute: true }).then((ok) => {
        if (!ok) return;
        dismissSkipUndo();
        const t = setTimeout(() => {
          skipUndoBanner.value = null;
        }, 4200);
        skipUndoBanner.value = { introSec, timer: t };
      });
    }
  }

  // Outro auto-next: once per loadId when entering tail window
  const outroSec = skipOutroMs.value / 1000;
  if (outroSec >= 5 && autoNext.value && canNext.value && outroTriggeredLoadId !== loadId) {
    const remaining = sample.duration - sample.position;
    if (remaining > 0 && remaining <= outroSec && sample.position > introSec + 20) {
      outroTriggeredLoadId = loadId;
      status.value = '进入片尾跳过区间，正在切至下一集…';
      triggerVodAutoNext(loadId);
    }
  }
}

async function refresh() {
  try {
    applyRuntime(clockRuntime.value);
    if (runtimeSession.value.status === 'stopped') return;
    loadStatus.value = clockLoadStatus.value;
    refreshTracks();
    const nextStats = clockStale.value ? null : clockStats.value;
    if (!nextStats || nextStats.requestId !== runtimeSession.value.requestId || !runtimeSession.value.loadId || nextStats.loadId !== runtimeSession.value.loadId) {
      updateLiveBuffering(null);
      const currentLoadId = runtimeSession.value.loadId ?? '';
      const terminal = isVod.value && loadStatus.value?.status === 'ended' && loadStatus.value.error === 'eof' && Boolean(currentLoadId) && loadStatus.value.loadId === currentLoadId;
      if (terminal) triggerVodAutoNext(currentLoadId);
      return;
    }
    stats.value = nextStats;
    const freshState = nextStats.sampleFresh === true;
    const stablePosition = freshState && nextStats.samplePositionStable !== false;
    updateLiveBuffering(nextStats);
    if (freshState) {
      fullscreen.value = Boolean(nextStats.fullscreen);
      pip.value = Boolean(nextStats.pip);
      paused.value = nextStats.paused;
      muted.value = nextStats.muted;
      if (!volumeTouched.value) {
        const persistedRaw = readStorage('player.volume', '');
        const persisted = Number(persistedRaw);
        volume.value =
          Number.isFinite(persisted) && persistedRaw !== ''
            ? Math.min(150, Math.max(0, Math.round(persisted)))
            : Math.min(150, Math.round(nextStats.volume));
        if (persistedRaw !== '' && Math.abs(volume.value - nextStats.volume) >= 1) void command({ command: 'volume', value: volume.value });
      } else volume.value = Math.min(150, Math.round(nextStats.volume));
      speed.value = nextStats.speed;
      if (nextStats.nightAudio !== undefined) nightAudio.value = Boolean(nextStats.nightAudio);
    }
    if (stablePosition && (nextStats.duration ?? 0) > 0 && mediaSwitching.value) markSwitching(false);
    if (stablePosition) {
      if (nextStats.pausedForCache && !bufferingStarted) {
        bufferingStarted = performance.now();
        void window.desktop.diagnostics.recordPerformance('bufferingCount', 1).catch(() => false);
      } else if (!nextStats.pausedForCache && bufferingStarted) {
        void window.desktop.diagnostics.recordPerformance('bufferingDurationMs', performance.now() - bufferingStarted).catch(() => false);
        bufferingStarted = 0;
      }
      if (videoMetadataStarted && isVod.value && (nextStats.width ?? 0) > 0 && (nextStats.height ?? 0) > 0) {
        void window.desktop.diagnostics.recordPerformance('videoMetadataReadyMs', performance.now() - videoMetadataStarted).catch(() => false);
        videoMetadataStarted = 0;
      }
      if (!seeking.value) seekValue.value = nextStats.position;

      // Apply pending cross-source/route resume seek once duration is ready
      const curLoadId = runtimeSession.value.loadId ?? '';
      if (pendingResumeSeekSec !== null && curLoadId && curLoadId !== pendingResumeLoadIdSeen && nextStats.duration > 10) {
        const targetSec = Math.min(Math.max(0, pendingResumeSeekSec), Math.max(0, nextStats.duration - 5));
        pendingResumeSeekSec = null;
        pendingResumeLoadIdSeen = curLoadId;
        if (targetSec >= 3) {
          introSkippedLoadId = curLoadId; // do not override user's resumed progress with intro skip
          void command({ command: 'seek', value: targetSec, absolute: true });
        }
      }

      const current = currentQueueEntry.value;
      if (isVod.value && nextStats.duration > 0) {
        if (current) {
          current.position = nextStats.position;
          current.duration = nextStats.duration;
        }
        persistCurrentHistoryProgress(nextStats);
        checkAutoSkip(nextStats);
      }
      if (fullscreen.value) pushFullscreenOverlayState();
    }
    const currentLoadId = runtimeSession.value.loadId ?? nextStats.sessionLoadId ?? '';
    const naturalEof = isVod.value && loadStatus.value?.status === 'ended' && loadStatus.value.error === 'eof' && Boolean(currentLoadId) && loadStatus.value.loadId === currentLoadId;
    if (naturalEof) triggerVodAutoNext(currentLoadId);
  } catch {
    /* PlayerHost starting */
  }
}

async function command(value: Parameters<typeof window.desktop.playback.control>[0]): Promise<boolean> {
  try {
    const result = await window.desktop.playback.control({ ...value, requestId: value.requestId ?? runtimeSession.value.requestId });
    if (!result.ok) throw new Error(result.detail ?? '命令失败');
    status.value = '操作已确认';
    playbackError.value = '';
    playbackCode.value = '';
    await refreshPlaybackClock().catch(() => undefined);
    await refresh();
    return true;
  } catch (error) {
    playbackError.value = error instanceof Error ? error.message : String(error);
    playbackCode.value = playbackCodeOf(playbackError.value);
    status.value = playbackError.value;
    return false;
  }
}

const removeAfterNavigation = router.afterEach((_to, _from, failure) => {
  if (failure && !allowSurfaceSync) {
    allowSurfaceSync = true;
    scheduleSurfaceSync();
  }
});

async function releaseSurface() {
  const lease = surfaceLease;
  if (!lease) return;
  try {
    await lease.release();
    if (surfaceLease === lease) surfaceLease = undefined;
    surfaceError.value = '';
  } catch (error) {
    surfaceError.value = '播放器区域隐藏失败：' + (error instanceof Error ? error.message : String(error));
    throw error;
  }
}

async function syncSurface(visible = true) {
  const element = surface.value;
  if (!allowSurfaceSync || !element) return;
  if (actualDomain.value === 'music' || runtimeSession.value.status === 'stopped') {
    await releaseSurface().catch(() => undefined);
    return;
  }
  if (visible && (pip.value || fullscreen.value)) return;
  const rect = element.getBoundingClientRect();
  if (rect.width < 1 || rect.height < 1) return;
  surfaceLease ??= createNativeSurfaceLease('player-view');
  const lease = surfaceLease;
  try {
    const syncStarted = performance.now();
    const ok = await lease.sync(
      { x: Math.round(rect.left), y: Math.round(rect.top), width: Math.max(1, Math.round(rect.width)), height: Math.max(1, Math.round(rect.height)) },
      visible,
    );
    void window.desktop.diagnostics.recordPerformance('surfaceSyncMs', performance.now() - syncStarted).catch(() => false);
    if (lease !== surfaceLease) return;
    if (!ok && visible) throw new Error('PlayerHost rejected window sync');
    surfaceError.value = '';
    if (lastSurfaceError) {
      lastSurfaceError = '';
      if (status.value.startsWith('播放器区域同步异常：')) status.value = '';
    }
  } catch (value) {
    if (lease !== surfaceLease) return;
    const message = value instanceof Error ? value.message : String(value);
    surfaceError.value = '播放器区域同步异常：' + message;
    if (message !== lastSurfaceError) {
      lastSurfaceError = message;
      status.value = '播放器区域同步异常：' + message;
    }
  }
}

function scheduleSurfaceSync() {
  if (surfaceRaf) return;
  surfaceRaf = requestAnimationFrame(() => {
    surfaceRaf = 0;
    void syncSurface();
  });
}

// ── Panel switching & sidebar collapse ─────────────────────────────────────
function toggleContextPanel(panel: ContextPanel) {
  if (sideCollapsed.value) {
    sideCollapsed.value = false;
    writeStorage('player.sideCollapsed', '0');
    activePanel.value = panel;
    void nextTick().then(() => scheduleSurfaceSync());
  } else if (activePanel.value === panel) {
    activePanel.value = 'queue';
  } else {
    activePanel.value = panel;
  }
  if (panel === 'live-channels') void ensureLiveChannelsLoaded();
  if (panel === 'live-epg') void ensureLiveEpgLoaded(false);
}

function toggleSideCollapsed() {
  sideCollapsed.value = !sideCollapsed.value;
  writeStorage('player.sideCollapsed', sideCollapsed.value ? '1' : '0');
  void nextTick().then(() => scheduleSurfaceSync());
}

let subStyleTimer: ReturnType<typeof setTimeout> | undefined;
let colorTimer: ReturnType<typeof setTimeout> | undefined;
let volSliderTimer: ReturnType<typeof setTimeout> | undefined;
let mediaReadyLoadId = '';
let lastEmbeddedDanmakuApplied = '';

// ── Subtitle / Audio / Aspect / Transform / Skip / Danmaku handlers ────────
async function applySubtitleStyle() {
  if (isMusic.value) return;
  const preset = SUB_PRESET_STYLES[subPreset.value];
  const overrideAss = subPreset.value !== 'outline' || subPos.value !== 96;
  await command({
    command: 'subtitle-style',
    scale: subScale.value,
    pos: subPos.value,
    color: preset.color,
    backColor: preset.backColor,
    borderSize: preset.borderSize,
    overrideAss,
  });
}

function scheduleApplySubtitleStyle() {
  if (subStyleTimer) clearTimeout(subStyleTimer);
  subStyleTimer = setTimeout(() => {
    subStyleTimer = undefined;
    void applySubtitleStyle();
  }, 60);
}

async function selectPrimarySub(id: string) {
  primarySid.value = id;
  await command({ command: 'subtitle-track', value: id });
  refreshTracks(true);
}

async function selectSecondarySub(id: string) {
  if (id !== 'no' && danmakuSettings.value.enabled) {
    danmakuSettings.value.enabled = false;
    writeStorage('player.danmaku.enabled', '0');
    await command({ command: 'danmaku-overlay', path: null });
    status.value = '已开启双语副字幕（弹幕已自动暂停以防冲突）';
  }
  secondarySid.value = id;
  await command({ command: 'secondary-subtitle-track', value: id });
  refreshTracks(true);
}

async function removeSubtitleTrack(id: string) {
  if (await command({ command: 'subtitle-remove', value: id })) {
    if (primarySid.value === id) primarySid.value = 'auto';
    if (secondarySid.value === id) secondarySid.value = 'no';
    refreshTracks(true);
  }
}

async function addSubtitleUrl(url: string) {
  if (await command({ command: 'subtitle-add', value: url })) {
    primarySid.value = 'auto';
    refreshTracks(true);
    status.value = '已挂载网络外挂字幕';
  }
}

async function pickLocalSubtitle() {
  if (isMusic.value || !window.desktop.subtitle?.pickLocal) return;
  try {
    const res = await window.desktop.subtitle.pickLocal(subtitleBindingKey.value);
    if (res.canceled || !res.path) return;
    if (await command({ command: 'subtitle-add', value: res.path })) {
      boundSubtitleName.value = res.name || '本地字幕';
      primarySid.value = 'auto';
      refreshTracks(true);
      status.value = `已挂载本地字幕：${boundSubtitleName.value}`;
    }
  } catch (err) {
    status.value = err instanceof Error ? err.message : String(err);
  }
}

async function handleOnlineSubtitleBound(payload: { path: string; name: string }) {
  if (await command({ command: 'subtitle-add', value: payload.path })) {
    boundSubtitleName.value = payload.name;
    primarySid.value = 'auto';
    refreshTracks(true);
    status.value = `已下载并绑定字幕：${payload.name}`;
  }
}

async function clearSubtitleBinding() {
  if (subtitleBindingKey.value) {
    await window.desktop.subtitle?.clearBinding(subtitleBindingKey.value).catch(() => false);
  }
  boundSubtitleName.value = '';
  const extSub = tracks.value.find((t) => t.type === 'sub' && t.external && !t.danmaku);
  if (extSub?.id) {
    await command({ command: 'subtitle-remove', value: extSub.id });
    if (primarySid.value === extSub.id) primarySid.value = 'auto';
    if (secondarySid.value === extSub.id) secondarySid.value = 'no';
    refreshTracks(true);
  }
  status.value = '已解除本集外挂字幕绑定';
}

function updateSubPreset(preset: SubtitlePresetKey) {
  subPreset.value = preset;
  writeStorage('player.subPreset', preset);
  void applySubtitleStyle();
}
function updateSubScale(val: number) {
  subScale.value = val;
  writeStorage('player.subScale', String(val));
  scheduleApplySubtitleStyle();
}
function updateSubPos(val: number) {
  subPos.value = val;
  writeStorage('player.subPos', String(val));
  scheduleApplySubtitleStyle();
}
async function updateSubtitleDelay(val: number) {
  subtitleDelay.value = Math.round(val * 10) / 10;
  await command({ command: 'subtitle-delay', value: subtitleDelay.value });
}

async function selectAudioTrack(id: string) {
  activeAid.value = id;
  await command({ command: 'audio-track', value: id });
  refreshTracks(true);
}
async function updateAudioDelay(val: number) {
  audioDelay.value = Math.round(val * 1000) / 1000;
  await command({ command: 'audio-delay', value: audioDelay.value });
}
async function toggleNightAudio(enabled: boolean) {
  nightAudio.value = enabled;
  writeStorage('player.nightAudio', enabled ? '1' : '0');
  await command({ command: 'audio-filter', nightMode: enabled });
}
async function updatePreferredAudioLang(lang: string) {
  preferredAudioLang.value = lang;
  writeStorage('player.audioLang', lang);
  await command({ command: 'audio-lang', value: lang });
  activeAid.value = 'auto';
  await command({ command: 'audio-track', value: 'auto' });
  refreshTracks(true);
}

async function setAspectMode(mode: PlayerAspectMode) {
  if (isMusic.value) return;
  aspectMode.value = mode;
  writeStorage('player.aspectMode', mode);
  await command({ command: 'aspect-mode', value: mode });
}
async function rotateVideo90() {
  if (isMusic.value) return;
  rotateDeg.value = (((rotateDeg.value + 90) % 360) as 0 | 90 | 180 | 270);
  await command({ command: 'video-transform', rotate: rotateDeg.value });
}
async function toggleMirrorVideo() {
  if (isMusic.value) return;
  mirror.value = !mirror.value;
  await command({ command: 'video-transform', mirror: mirror.value });
}
async function setToneMapping(tm: PlayerToneMapping) {
  if (isMusic.value) return;
  toneMapping.value = tm;
  writeStorage('player.toneMapping', tm);
  await command({ command: 'tone-mapping', value: tm });
}
function updateVideoColor(patch: { brightness?: number; contrast?: number; saturation?: number }) {
  if (isMusic.value) return;
  if (patch.brightness !== undefined) brightness.value = patch.brightness;
  if (patch.contrast !== undefined) contrast.value = patch.contrast;
  if (patch.saturation !== undefined) saturation.value = patch.saturation;
  if (colorTimer) clearTimeout(colorTimer);
  colorTimer = setTimeout(() => {
    colorTimer = undefined;
    void command({
      command: 'video-transform',
      brightness: brightness.value,
      contrast: contrast.value,
      saturation: saturation.value,
    });
  }, 60);
}
async function resetVideoColor() {
  brightness.value = 0;
  contrast.value = 0;
  saturation.value = 0;
  rotateDeg.value = 0;
  mirror.value = false;
  await command({ command: 'video-transform', rotate: 0, mirror: false, brightness: 0, contrast: 0, saturation: 0 });
}
async function setCachePreset(preset: 'fast' | 'balanced' | 'large') {
  cachePreset.value = preset;
  writeStorage('player.cachePreset', preset);
  await command({ command: 'cache-preset', value: preset });
}
function setSeekStep(step: 5 | 10 | 30) {
  seekStep.value = step;
  writeStorage('player.seekStep', String(step));
}
function setAutoHideMs(ms: number) {
  autoHideMs.value = ms;
  writeStorage('player.autoHideMs', String(ms));
  controlsHidden.value = false;
  wakeControls();
}
async function handleAbLoop(action: 'setA' | 'setB' | 'clear') {
  if (action === 'clear') {
    abLoopA.value = null;
    abLoopB.value = null;
    await command({ command: 'ab-loop', action: 'clear' });
    return;
  }
  const pos = Math.max(0, stats.value?.position ?? seekValue.value);
  if (action === 'setA') {
    abLoopA.value = pos;
    await command({ command: 'ab-loop', action: 'setA', value: pos });
  } else {
    abLoopB.value = pos;
    await command({ command: 'ab-loop', action: 'setB', value: pos });
  }
}

// ── Skip Memory persistence ────────────────────────────────────────────────
async function loadSkipMemoryForCurrentTitle() {
  const title = mediaTitleRaw.value.trim();
  if (!isVod.value || !title || !window.desktop.skipMemory?.get) {
    skipIntroMs.value = 0;
    skipOutroMs.value = 0;
    skipDisplayTitle.value = '';
    return;
  }
  try {
    const entry = await window.desktop.skipMemory.get(title);
    if (entry) {
      skipIntroMs.value = entry.introMs ?? 0;
      skipOutroMs.value = entry.outroMs ?? 0;
      skipEnabled.value = entry.enabled !== false;
      skipDisplayTitle.value = entry.displayTitle || title;
    } else {
      skipIntroMs.value = 0;
      skipOutroMs.value = 0;
      skipEnabled.value = true;
      skipDisplayTitle.value = title;
    }
  } catch {
    /* non-fatal */
  }
}

async function saveSkipMemory(payload: { introMs: number; outroMs: number; enabled: boolean }) {
  skipIntroMs.value = payload.introMs;
  skipOutroMs.value = payload.outroMs;
  skipEnabled.value = payload.enabled;
  // Suppress immediate auto-next if user just adjusted outro while near the end of current episode
  const dur = displayDuration.value;
  const pos = stats.value?.position ?? seekValue.value;
  if (dur > 0 && payload.outroMs > 0 && dur - pos <= payload.outroMs / 1000 + 3) {
    outroTriggeredLoadId = runtimeSession.value.loadId ?? '';
  }
  const title = mediaTitleRaw.value.trim();
  if (!title || !window.desktop.skipMemory?.save) return;
  try {
    const saved = await window.desktop.skipMemory.save({ title, ...payload });
    if (saved?.displayTitle) skipDisplayTitle.value = saved.displayTitle;
    status.value = '片头/片尾跨源记忆已保存';
  } catch (err) {
    status.value = err instanceof Error ? err.message : String(err);
  }
}

async function clearSkipMemory() {
  const title = mediaTitleRaw.value.trim();
  skipIntroMs.value = 0;
  skipOutroMs.value = 0;
  if (title) await window.desktop.skipMemory?.clear(title).catch(() => false);
  status.value = '已清空本剧片头/片尾记忆';
}

// ── P1 Native libass Danmaku Engine controller ─────────────────────────────
function persistDanmakuPrefs() {
  writeStorage('player.danmaku.enabled', danmakuSettings.value.enabled ? '1' : '0');
  writeStorage('player.danmaku.area', danmakuSettings.value.area);
  writeStorage('player.danmaku.alpha', String(danmakuSettings.value.alphaPercent));
  writeStorage('player.danmaku.fontSize', String(danmakuSettings.value.fontSize));
  writeStorage('player.danmaku.speed', String(danmakuSettings.value.speedPercent));
  writeStorage('player.danmaku.filterSpecial', danmakuSettings.value.filterSpecial ? '1' : '0');
}

async function compileAndApplyDanmakuOverlay() {
  if (!danmakuSettings.value.enabled || !danmakuKey.value || !window.desktop.danmaku?.renderAss) return;
  try {
    const rendered = await window.desktop.danmaku.renderAss({
      key: danmakuKey.value,
      area: danmakuSettings.value.area,
      alphaPercent: danmakuSettings.value.alphaPercent,
      fontSize: danmakuSettings.value.fontSize,
      speedPercent: danmakuSettings.value.speedPercent,
      filterSpecial: danmakuSettings.value.filterSpecial,
      offsetMs: danmakuSettings.value.offsetMs,
    });
    danmakuRenderedCount.value = rendered.renderedCount;
    danmakuTotalCount.value = rendered.totalCount;
    if (rendered.path) {
      if (secondarySid.value !== 'no') {
        secondarySid.value = 'no';
        await command({ command: 'secondary-subtitle-track', value: 'no' });
      }
      await command({ command: 'danmaku-overlay', path: rendered.path });
      danmakuAppliedLoadId = runtimeSession.value.loadId ?? '';
    }
  } catch (err) {
    danmakuError.value = err instanceof Error ? err.message : String(err);
  }
}

async function ensureDanmakuLoaded(customKeyword?: string, force = false) {
  if (!isVod.value || !window.desktop.danmaku?.search) return;
  const title = (customKeyword ?? mediaTitleRaw.value).trim();
  const embeddedUrl = customKeyword ? '' : (runtimeSession.value.embeddedDanmakuUrl ?? '');
  if (!title && !embeddedUrl) {
    danmakuStatusLabel.value = '无片名，无法检索弹幕';
    return;
  }
  danmakuLoading.value = true;
  danmakuError.value = '';
  try {
    const summary = await window.desktop.danmaku.search({
      title,
      episodeName: currentEpisodeName.value,
      durationMs: Math.round((displayDuration.value || 0) * 1000),
      embeddedUrl,
      force,
    });
    danmakuKey.value = summary.key;
    danmakuTotalCount.value = summary.count;
    danmakuStatusLabel.value = summary.label;
    if (embeddedUrl) lastEmbeddedDanmakuApplied = embeddedUrl;
    if (summary.count > 0) {
      danmakuAppliedLoadId = runtimeSession.value.loadId ?? '';
    }
    if (summary.count > 0 && danmakuSettings.value.enabled) {
      await compileAndApplyDanmakuOverlay();
    } else if (summary.count === 0) {
      danmakuRenderedCount.value = 0;
      await command({ command: 'danmaku-overlay', path: null });
    }
  } catch (err) {
    danmakuError.value = err instanceof Error ? err.message : String(err);
  } finally {
    danmakuLoading.value = false;
  }
}

async function toggleDanmaku(nextEnabled: boolean) {
  if (!isVod.value) return;
  danmakuSettings.value.enabled = nextEnabled;
  persistDanmakuPrefs();
  if (!nextEnabled) {
    await command({ command: 'danmaku-overlay', path: null });
    status.value = '弹幕已关闭';
    return;
  }
  status.value = '弹幕已开启';
  if (danmakuKey.value && danmakuTotalCount.value > 0 && danmakuAppliedLoadId === (runtimeSession.value.loadId ?? '')) {
    await compileAndApplyDanmakuOverlay();
  } else {
    await ensureDanmakuLoaded(undefined, false);
  }
}

async function updateDanmakuSettings(patch: Partial<DanmakuSettings>) {
  Object.assign(danmakuSettings.value, patch);
  persistDanmakuPrefs();
  if (danmakuSettings.value.enabled && danmakuKey.value && danmakuTotalCount.value > 0) {
    await compileAndApplyDanmakuOverlay();
    status.value = `弹幕已刷新（上屏 ${danmakuRenderedCount.value} 条）`;
  }
}

async function importDanmakuFile() {
  if (!window.desktop.danmaku?.importFile) return;
  danmakuLoading.value = true;
  danmakuError.value = '';
  try {
    const res = await window.desktop.danmaku.importFile();
    if (res.canceled || !res.key) return;
    danmakuKey.value = res.key;
    danmakuTotalCount.value = res.count ?? 0;
    danmakuStatusLabel.value = res.label ?? '本地弹幕';
    danmakuSettings.value.enabled = true;
    persistDanmakuPrefs();
    await compileAndApplyDanmakuOverlay();
  } catch (err) {
    danmakuError.value = err instanceof Error ? err.message : String(err);
  } finally {
    danmakuLoading.value = false;
  }
}

async function importDanmakuUrl(url: string) {
  if (!window.desktop.danmaku?.importUrl) return;
  danmakuLoading.value = true;
  danmakuError.value = '';
  try {
    const res = await window.desktop.danmaku.importUrl(url);
    danmakuKey.value = res.key;
    danmakuTotalCount.value = res.count;
    danmakuStatusLabel.value = res.label;
    danmakuSettings.value.enabled = true;
    persistDanmakuPrefs();
    await compileAndApplyDanmakuOverlay();
  } catch (err) {
    danmakuError.value = err instanceof Error ? err.message : String(err);
  } finally {
    danmakuLoading.value = false;
  }
}

// ── Live adaptive channel & EPG loaders ────────────────────────────────────
async function ensureLiveChannelsLoaded() {
  const sid = runtimeSession.value.sourceId;
  if (!isLive.value || !sid || loadedLiveSourceId === sid) return;
  try {
    const groups = await window.desktop.live.channels(sid);
    liveGroups.value = Array.isArray(groups) ? groups : [];
    loadedLiveSourceId = sid;
  } catch {
    /* ignore */
  }
}

function normalizeEpgKey(raw: string | undefined): string {
  return (raw ?? '').trim().toLowerCase().replace(/[\s\-_]+/g, '');
}

async function ensureLiveEpgLoaded(forceRefresh = false) {
  const sid = runtimeSession.value.sourceId;
  const cid = runtimeSession.value.tvgId || runtimeSession.value.channelId;
  const chName = runtimeSession.value.channelName || '';
  if (!isLive.value || !sid) return;
  const key = `${sid}|${cid ?? ''}|${chName}`;
  if (!forceRefresh && loadedEpgKey === key) return;
  liveEpgLoading.value = true;
  try {
    if (forceRefresh) {
      await window.desktop.epg.refresh(sid).catch(() => undefined);
    }
    let list = cid ? await window.desktop.epg.list(sid, cid) : [];
    if (!Array.isArray(list) || list.length === 0) {
      const all = await window.desktop.epg.list(sid);
      if (Array.isArray(all) && all.length) {
        const wanted = new Set(
          [runtimeSession.value.tvgId, runtimeSession.value.channelId, chName]
            .map((v) => normalizeEpgKey(v))
            .filter(Boolean),
        );
        list = all.filter((p) => {
          const pk = normalizeEpgKey(p.channelId);
          return pk && wanted.has(pk);
        });
      }
    }
    liveEpgPrograms.value = Array.isArray(list) ? list : [];
    loadedEpgKey = key;
  } catch {
    liveEpgPrograms.value = [];
  } finally {
    liveEpgLoading.value = false;
  }
}

async function switchLiveChannel(channelId: string) {
  const sid = runtimeSession.value.sourceId;
  if (!sid) return;
  try {
    await window.desktop.live.play({ sourceId: sid, channelId, allowFallback: true });
    status.value = '已切换直播频道';
  } catch (err) {
    status.value = err instanceof Error ? err.message : String(err);
  }
}

async function switchLiveRoute(routeIndex: number) {
  const sid = runtimeSession.value.sourceId;
  const cid = runtimeSession.value.channelId;
  if (!sid || !cid) return;
  try {
    await window.desktop.live.play({ sourceId: sid, channelId: cid, routeIndex, allowFallback: false });
    status.value = `已切换至直播线路 ${routeIndex + 1}`;
  } catch (err) {
    status.value = err instanceof Error ? err.message : String(err);
  }
}

// ── Cross-source & Same-source route switch (preserve playback position) ───
async function switchToFlagPreserveProgress(flag: string) {
  const base = lastFailed.value ?? currentQueueEntry.value;
  if (!base) return;
  const episode =
    matchEpisodeForFlag(activeEpisodes.value, flag, base.episodeId, base.episodeName) ??
    activeEpisodes.value.find((e) => e.flag === flag);
  if (!episode) {
    status.value = `线路「${flag}」中未找到对应剧集`;
    return;
  }
  const keepPos = stats.value?.position ?? seekValue.value;
  if (keepPos >= 3) pendingResumeSeekSec = keepPos;
  switchingTarget.value = `flag:${flag}`;
  try {
    await resumeQueueItem({ ...base, flag: episode.flag, episodeId: episode.id, episodeName: episode.name }, 'user');
    status.value = `已切换线路「${flag}」并保留进度续播`;
  } catch (err) {
    pendingResumeSeekSec = null;
    throw err;
  } finally {
    switchingTarget.value = '';
  }
}

function extractEpNumClient(name: string): number | null {
  const m = /(?:第\s*0*(\d+)|[Ee]\s*0*(\d+)|\b0*(\d{1,4})\b)/.exec(name);
  const raw = m?.[1] || m?.[2] || m?.[3];
  if (!raw) return null;
  const n = Number.parseInt(raw, 10);
  return Number.isFinite(n) && n > 0 ? n : null;
}

async function switchCrossSource(cand: CrossSourceCandidate) {
  switchingTarget.value = `src:${cand.sourceId}`;
  const keepPos = stats.value?.position ?? seekValue.value;
  const targetEpName = currentEpisodeName.value;
  const targetEpNum = extractEpNumClient(targetEpName);
  const preferredIdx = Math.max(0, currentFlagEpisodeIndex.value);
  try {
    const detail = await window.desktop.source.detail(cand.sourceId, [cand.item.id]);
    const eps = detail?.episodes ?? [];
    if (!eps.length) {
      status.value = `来源「${cand.sourceName}」未返回可播剧集`;
      return;
    }
    let chosen =
      (targetEpName && eps.find((e) => normalizedEpisodeIdentity(e.name) === normalizedEpisodeIdentity(targetEpName))) ||
      (targetEpNum !== null && eps.find((e) => extractEpNumClient(e.name) === targetEpNum)) ||
      eps[Math.min(preferredIdx, eps.length - 1)] ||
      eps[0]!;
    if (keepPos >= 3) pendingResumeSeekSec = keepPos;
    await window.desktop.playback.play({
      sourceId: cand.sourceId,
      videoId: detail.id || cand.item.id,
      videoName: detail.name || cand.item.name,
      flag: chosen.flag,
      episodeId: chosen.id,
      episodeName: chosen.name,
      initiator: 'user',
      ...(detail.poster || cand.item.poster ? { poster: detail.poster || cand.item.poster } : {}),
      episodeListJson: JSON.stringify(eps),
    });
    if (!queuePersisted.value) queue.value = await window.desktop.history.list(8);
    status.value = `已跨源切换至「${cand.sourceName}」· ${chosen.name}`;
    await nextTick();
    scheduleSurfaceSync();
  } catch (err) {
    pendingResumeSeekSec = null;
    const msg = err instanceof Error ? err.message : String(err);
    if (!msg.includes('PLAYBACK_SUPERSEDED')) status.value = `跨源换源失败：${msg}`;
  } finally {
    switchingTarget.value = '';
  }
}

async function selectEpisodeFromPanel(ep: EpisodeItem) {
  const base = currentQueueEntry.value ?? lastFailed.value;
  if (!base) return;
  await resumeQueueItem({ ...base, flag: ep.flag, episodeId: ep.id, episodeName: ep.name }, 'user');
}

async function toggleAutoNext(val: boolean) {
  autoNext.value = val;
  await window.desktop.settings.set('player.autoNext', String(val)).catch(() => false);
}

// ── Per-load initialization (phase 1: reset & preferences; phase 2: overlays after FILE_LOADED) ──
async function onNewMediaLoaded(loadId: string) {
  if (!loadId || loadId === lastInitializedLoadId) return;
  lastInitializedLoadId = loadId;
  mediaReadyLoadId = '';
  lastEmbeddedDanmakuApplied = '';
  abLoopA.value = null;
  abLoopB.value = null;
  primarySid.value = 'auto';
  secondarySid.value = 'no';
  activeAid.value = 'auto';
  subtitleDelay.value = 0;
  audioDelay.value = 0;
  danmakuSettings.value.offsetMs = 0;
  boundSubtitleName.value = '';
  dismissSkipUndo();
  danmakuKey.value = '';
  danmakuTotalCount.value = 0;
  danmakuRenderedCount.value = 0;
  danmakuStatusLabel.value = '';
  danmakuError.value = '';

  // Clear stale mpv per-file state cleanly
  void command({ command: 'ab-loop', action: 'clear' });
  void command({ command: 'subtitle-delay', value: 0 });
  void command({ command: 'audio-delay', value: 0 });

  if (isLive.value) {
    void ensureLiveChannelsLoaded();
    void ensureLiveEpgLoaded(false);
  }
  if (isMusic.value) return;

  // Apply persisted preferences cleanly
  if (!hwdecEnabled.value) void command({ command: 'hwdec', value: 'no' });
  if (cachePreset.value !== 'balanced') void command({ command: 'cache-preset', value: cachePreset.value });
  if (aspectMode.value !== 'fit') void command({ command: 'aspect-mode', value: aspectMode.value });
  if (toneMapping.value !== 'auto') void command({ command: 'tone-mapping', value: toneMapping.value });
  if (nightAudio.value) void command({ command: 'audio-filter', nightMode: true });
  if (preferredAudioLang.value) void command({ command: 'audio-lang', value: preferredAudioLang.value });
  void applySubtitleStyle();

  if (isVod.value) {
    await loadSkipMemoryForCurrentTitle();
  }
}

async function onMediaReadyForOverlays(loadId: string) {
  if (!loadId || loadId === mediaReadyLoadId || !isVod.value) return;
  if (runtimeSession.value.loadId !== loadId) return;
  mediaReadyLoadId = loadId;

  // Ensure skip memory is loaded if historyId arrived after initial loading phase
  if (mediaTitleRaw.value && !skipDisplayTitle.value) {
    await loadSkipMemoryForCurrentTitle();
  }

  // Re-evaluate preferred audio language once tracks are ready on first load
  if (preferredAudioLang.value && activeAid.value === 'auto') {
    await command({ command: 'audio-lang', value: preferredAudioLang.value });
    await command({ command: 'audio-track', value: 'auto' });
    refreshTracks(true);
  }

  // Auto-restore bound external subtitle for this episode once mpv has loaded the media
  const key = subtitleBindingKey.value;
  if (key && window.desktop.subtitle?.getBinding) {
    try {
      const bound = await window.desktop.subtitle.getBinding(key);
      if (bound?.path && runtimeSession.value.loadId === loadId) {
        if (await command({ command: 'subtitle-add', value: bound.path })) {
          boundSubtitleName.value = bound.name || '已绑定外挂字幕';
          refreshTracks(true);
        }
      }
    } catch {
      /* non-fatal */
    }
  }

  // Zero-cost when danmaku is disabled; auto-load only if user explicitly enabled it
  if (danmakuSettings.value.enabled) {
    void ensureDanmakuLoaded(undefined, false);
  }
}

watch(
  () => runtimeSession.value.historyId,
  async (hid) => {
    if (!hid || !isVod.value || queuePersisted.value) return;
    if (!queue.value.some((item) => item.id === hid)) {
      try {
        queue.value = await window.desktop.history.list(8);
        if (mediaTitleRaw.value) void loadSkipMemoryForCurrentTitle();
      } catch {
        /* ignore */
      }
    }
  },
);

watch(
  () => [runtimeSession.value.loadId, runtimeSession.value.status, stats.value?.sampleValid] as const,
  ([loadId, st, valid]) => {
    if (!loadId || st === 'stopped') return;
    if (loadId !== lastInitializedLoadId) {
      void onNewMediaLoaded(loadId);
    }
    if ((st === 'playing' || valid === true) && loadId !== mediaReadyLoadId) {
      void onMediaReadyForOverlays(loadId);
    }
  },
);

watch(
  () => runtimeSession.value.embeddedDanmakuUrl,
  (url) => {
    const clean = (url ?? '').trim();
    if (!clean || !isVod.value || !danmakuSettings.value.enabled) return;
    if (clean !== lastEmbeddedDanmakuApplied && mediaReadyLoadId === (runtimeSession.value.loadId ?? '')) {
      void ensureDanmakuLoaded(undefined, true);
    }
  },
);

// ── P2 Fullscreen overlay state publisher ──────────────────────────────────
function buildFullscreenOverlaySnapshot(): string {
  return JSON.stringify({
    title: currentTitle.value,
    subtitle: isVod.value && currentQueueEntry.value
      ? `${currentQueueEntry.value.sourceName} · ${currentQueueEntry.value.flag || '默认线路'}`
      : isLive.value
        ? currentLiveEpgNow.value?.title || '电视直播'
        : '',
    domain: actualDomain.value,
    resolution: resolution.value,
    videoFormat: stats.value?.videoFormat || '',
    audioFormat: stats.value?.audioFormat || '',
    audioChannels: stats.value?.audioChannels || 0,
    hwdec: stats.value?.hwdec || '',
    netSpeed: netSpeedText.value,
    cacheDuration: stats.value?.cacheDuration ?? 0,
    clock: clockText.value,
    position: seekValue.value,
    duration: displayDuration.value,
    bufferPercent: bufferPercent.value,
    paused: paused.value,
    muted: muted.value,
    volume: volume.value,
    speed: speed.value,
    seekStep: seekStep.value,
    aspectMode: aspectMode.value,
    canPrevious: canPrevious.value,
    canNext: canNext.value,
    danmakuEnabled: danmakuSettings.value.enabled,
    danmakuCount: danmakuTotalCount.value,
    subtitleLabel: subtitleCapsuleText.value,
    audioLabel: audioCapsuleText.value,
    nightAudio: nightAudio.value,
    audioDelay: audioDelay.value,
    subtitleDelay: subtitleDelay.value,
    tracks: tracks.value,
    primarySid: primarySid.value,
    secondarySid: secondarySid.value,
    activeAid: activeAid.value,
    episodes: currentFlagEpisodes.value.slice(0, 120),
    currentEpisodeId: currentQueueEntry.value?.episodeId ?? runtimeSession.value.episodeId ?? '',
    routeFlags: routeFlags.value,
    currentFlag: currentFlag.value,
    liveRouteIndex: runtimeSession.value.routeIndex ?? 0,
    liveRouteCount: runtimeSession.value.routeCount ?? 0,
  });
}

function pushFullscreenOverlayState() {
  if (!fullscreen.value || isMusic.value) return;
  void window.desktop.playback.syncFullscreenOverlayState?.(buildFullscreenOverlaySnapshot());
}

watch(fullscreen, (val) => {
  if (isMusic.value) return;
  if (val) {
    void window.desktop.playback.setFullscreenOverlay?.(true, buildFullscreenOverlaySnapshot());
  } else {
    void window.desktop.playback.setFullscreenOverlay?.(false);
  }
});

// ── Core playback actions ──────────────────────────────────────────────────
async function seekAbsolute() {
  seeking.value = false;
  if (skipIntroMs.value > 0 && seekValue.value < skipIntroMs.value / 1000) {
    // Respect manual seek-back into intro without re-triggering auto-skip
    introSkippedLoadId = runtimeSession.value.loadId ?? '';
  }
  await command({ command: 'seek', value: seekValue.value, absolute: true });
}
function onTimelineMove(event: PointerEvent) {
  if (!durationReady.value) {
    hoverTimeSec.value = null;
    return;
  }
  const el = event.currentTarget as HTMLElement | null;
  if (!el) return;
  const rect = el.getBoundingClientRect();
  if (rect.width <= 0) return;
  const ratio = Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width));
  hoverPercent.value = ratio * 100;
  hoverTimeSec.value = ratio * displayDuration.value;
}
function onTimelineLeave() {
  hoverTimeSec.value = null;
}

async function toggleHwdec() {
  const next = !hwdecEnabled.value;
  const mode = next ? 'auto-safe' : 'no';
  if (!(await command({ command: 'hwdec', value: mode }))) return;
  hwdecEnabled.value = next;
  writeStorage('player.hwdec', next ? 'on' : 'off');
  try {
    await window.desktop.settings.set('player.hwdec', mode);
  } catch (error) {
    status.value = '硬解已应用，但偏好保存失败：' + (error instanceof Error ? error.message : String(error));
  }
  window.dispatchEvent(new CustomEvent('fnd:render-mode', { detail: mode }));
}
async function togglePause() {
  const next = !paused.value;
  if (await command({ command: 'pause', value: next })) paused.value = next;
}
async function toggleMute() {
  const next = !muted.value;
  if (await command({ command: 'mute', value: next })) muted.value = next;
}
async function togglePip() {
  if (actualDomain.value === 'music') return;
  const next = !pip.value;
  if (!(await command({ command: 'pip', value: next }))) return;
  pip.value = next;
  playbackSession.update({ pip: next });
  if (!next) {
    await nextTick();
    scheduleSurfaceSync();
  }
}
async function toggleFullscreen() {
  if (actualDomain.value === 'music') return;
  const next = !fullscreen.value;
  if (!(await command({ command: 'fullscreen', value: next }))) return;
  fullscreen.value = next;
  playbackSession.update({ fullscreen: next });
  if (!next) {
    await nextTick();
    scheduleSurfaceSync();
  }
}
async function screenshot() {
  if (actualDomain.value === 'music') {
    status.value = '音乐播放不提供视频截图。';
    return;
  }
  try {
    const result = await window.desktop.playback.screenshot();
    status.value = '截图已保存：' + result.path;
  } catch (error) {
    status.value = error instanceof Error ? error.message : String(error);
  }
}

function readPendingPlayback(): PendingVodPlayback | null {
  try {
    const value = JSON.parse(readStorage('vod.pendingPlayback', 'null')) as Partial<PendingVodPlayback> | null;
    const request = value?.request;
    if (
      !request ||
      typeof value?.requestId !== 'string' ||
      typeof value?.createdAt !== 'number' ||
      Date.now() - value.createdAt > 6 * 60 * 60 * 1000 ||
      typeof value?.sourceName !== 'string' ||
      typeof request.sourceId !== 'string' ||
      typeof request.videoId !== 'string' ||
      typeof request.videoName !== 'string' ||
      typeof request.flag !== 'string' ||
      typeof request.episodeId !== 'string' ||
      typeof request.episodeName !== 'string' ||
      typeof request.episodeListJson !== 'string'
    ) {
      localStorage.removeItem('vod.pendingPlayback');
      return null;
    }
    return { requestId: value.requestId, createdAt: value.createdAt, sourceName: value.sourceName, request };
  } catch {
    try {
      localStorage.removeItem('vod.pendingPlayback');
    } catch {
      /* ignore */
    }
    return null;
  }
}

function replayable(item: PlaybackHistoryEntry) {
  return Boolean(item.flag && item.episodeId);
}

async function resumePendingPlayback(value: PendingVodPlayback) {
  try {
    const source = (await window.desktop.source.list()).find((item) => item.id === value.request.sourceId && item.enabled);
    if (!source) {
      localStorage.removeItem('vod.pendingPlayback');
      lastFailedPending.value = null;
      status.value = '原失败请求的来源已删除或停用，请重新选择来源。';
      return;
    }
    const current = readPendingPlayback();
    if (!current || current.requestId !== value.requestId) {
      lastFailedPending.value = current;
      status.value = '旧的失败请求已经过期或被新的播放意图替代。';
      return;
    }
    await window.desktop.playback.play({ ...value.request, initiator: 'user' });
    localStorage.removeItem('vod.pendingPlayback');
    lastFailedPending.value = null;
    lastFailed.value = null;
    playbackError.value = '';
    playbackCode.value = '';
    status.value = '已重新解析并播放：' + value.request.videoName + ' · ' + value.request.episodeName;
    if (!queuePersisted.value) queue.value = await window.desktop.history.list(8);
    await nextTick();
    scheduleSurfaceSync();
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    if (message.includes('PLAYBACK_SUPERSEDED')) return;
    lastFailedPending.value = value;
    playbackError.value = message;
    playbackCode.value = playbackCodeOf(message);
    status.value = message;
  }
}

async function resumeQueueItem(item: PlaybackHistoryEntry, initiator: 'user' | 'auto-next' | 'history' = 'history', fromEpisodeId?: string) {
  if (!item.flag || !item.episodeId) {
    status.value = '该记录来自旧版本，缺少重播参数；请从点播详情重新播放一次。';
    return;
  }
  try {
    await window.desktop.playback.play({
      sourceId: item.sourceId,
      videoId: item.videoId,
      videoName: item.videoName,
      flag: item.flag,
      episodeId: item.episodeId,
      episodeName: item.episodeName,
      initiator,
      ...(initiator === 'auto-next' && fromEpisodeId
        ? {
            fromEpisodeId,
            parentRequestId: runtimeSession.value.requestId,
            expectedLoadId: runtimeSession.value.loadId,
            expectedControlRevision: runtimeSession.value.controlRevision ?? 0,
          }
        : {}),
      ...(item.poster ? { poster: item.poster } : {}),
      ...(item.episodes?.length ? { episodeListJson: JSON.stringify(item.episodes) } : {}),
    });
    if (!queuePersisted.value) queue.value = await window.desktop.history.list(8);
    consumedEofLoadId = '';
    lastFailed.value = null;
    playbackError.value = '';
    playbackCode.value = '';
    status.value = '已继续播放：' + item.videoName + ' · ' + item.episodeName;
    await nextTick();
    scheduleSurfaceSync();
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    if (message.includes('PLAYBACK_SUPERSEDED')) return;
    lastFailed.value = item;
    playbackError.value = message;
    playbackCode.value = playbackCodeOf(playbackError.value);
    status.value = playbackError.value;
  }
}

async function retryPlayback() {
  if (actualDomain.value === 'live') {
    if (liveRetrying.value) return;
    liveRetrying.value = true;
    try {
      await window.desktop.live.retry(runtimeSession.value.requestId);
    } catch {
      /* published */
    } finally {
      liveRetrying.value = false;
    }
    return;
  }
  if (lastFailedPending.value) await resumePendingPlayback(lastFailedPending.value);
  else if (lastFailed.value) await resumeQueueItem(lastFailed.value, 'user');
  else status.value = '没有可重试的点播请求，请从点播详情重新播放。';
}

async function switchRoute() {
  const flag = nextRouteFlag.value;
  if (!flag) return;
  const pending = lastFailedPending.value;
  if (pending && !currentQueueEntry.value) {
    const episode = matchEpisodeForFlag(activeEpisodes.value, flag, pending.request.episodeId, pending.request.episodeName);
    if (!episode) {
      status.value = '无法可靠匹配其他线路中的同一集，请返回点播详情手动选择线路和剧集。';
      return;
    }
    status.value = `切换到线路「${flag}」…`;
    await resumePendingPlayback({ ...pending, request: { ...pending.request, flag: episode.flag, episodeId: episode.id, episodeName: episode.name } });
    return;
  }
  await switchToFlagPreserveProgress(flag);
}

function openDiagnostics() {
  void router.push('/settings?section=diagnostics');
}
function normalizedEpisodeIdentity(value: string): string {
  return value.normalize('NFKC').trim().toLowerCase().replace(/\s+/g, ' ');
}
function matchEpisodeForFlag(episodes: PendingEpisode[], flag: string, episodeId: string | undefined, episodeName: string | undefined): PendingEpisode | undefined {
  const candidates = episodes.filter((item) => item.flag === flag);
  if (episodeId) {
    const exact = candidates.filter((item) => item.id === episodeId);
    if (exact.length === 1) return exact[0];
  }
  if (episodeName) {
    const key = normalizedEpisodeIdentity(episodeName);
    const named = candidates.filter((item) => normalizedEpisodeIdentity(item.name) === key);
    if (named.length === 1) return named[0];
    const num = extractEpNumClient(episodeName);
    if (num !== null) {
      const byNum = candidates.filter((item) => extractEpNumClient(item.name) === num);
      if (byNum.length === 1) return byNum[0];
    }
  }
  return undefined;
}
async function playAdjacent(offset: number, initiator: 'user' | 'auto-next' = 'user') {
  if (!isVod.value) return;
  const base = currentQueueEntry.value;
  const index = currentFlagEpisodeIndex.value;
  if (!base || index < 0) return;
  const episode = currentFlagEpisodes.value[index + offset];
  if (!episode) return;
  await resumeQueueItem({ ...base, flag: episode.flag, episodeId: episode.id, episodeName: episode.name }, initiator, initiator === 'auto-next' ? base.episodeId : undefined);
}
async function saveQueue() {
  try {
    await window.desktop.settings.set('player.savedQueue', JSON.stringify(queue.value));
    queuePersisted.value = true;
    status.value = '播放队列已保存到本机设置。';
  } catch (error) {
    status.value = '保存播放队列失败：' + (error instanceof Error ? error.message : String(error));
  }
}
async function clearQueue() {
  if (!window.confirm('确认清空当前播放队列？播放历史不会被删除。')) return;
  try {
    await window.desktop.settings.set('player.savedQueue', '[]');
    queue.value = [];
    queuePersisted.value = true;
    status.value = '已清空并保存当前播放队列（不会删除播放历史）。';
  } catch (error) {
    status.value = '清空播放队列失败，当前队列保持不变：' + (error instanceof Error ? error.message : String(error));
  }
}
function dropQueue(target: number) {
  const source = draggedIndex.value;
  if (source < 0 || source === target) return;
  const next = [...queue.value];
  const moved = next.splice(source, 1)[0];
  if (moved) next.splice(target, 0, moved);
  queue.value = next;
  draggedIndex.value = -1;
  void saveQueue();
}
async function persistVolume(nextVal?: number) {
  if (typeof nextVal === 'number') volume.value = Math.min(150, Math.max(0, Math.round(nextVal)));
  volumeTouched.value = true;
  const requested = volume.value;
  if (await command({ command: 'volume', value: requested })) writeStorage('player.volume', String(requested));
  else volume.value = Math.min(150, Math.round(stats.value?.volume ?? requested));
}
function onVolumeWheel(event: WheelEvent) {
  event.preventDefault();
  const delta = event.deltaY < 0 ? 5 : -5;
  void persistVolume(volume.value + delta);
}
function wakeControls(delayMs?: number) {
  controlsHidden.value = false;
  if (controlsIdleTimer) clearTimeout(controlsIdleTimer);
  const effectiveDelay = delayMs ?? autoHideMs.value;
  if (!effectiveDelay || effectiveDelay <= 0) return;
  controlsIdleTimer = setTimeout(() => {
    if (seeking.value || paused.value || actualDomain.value === 'music' || activePanel.value !== 'queue') return;
    controlsHidden.value = true;
  }, effectiveDelay);
}
function onStageLeave() {
  stageHover.value = false;
  if (autoHideMs.value > 0) wakeControls(1200);
}

const mediaSwitching = ref(false);
let switchTimer: ReturnType<typeof setTimeout> | undefined;
const switchTitle = computed(() => currentQueueEntry.value?.videoName ?? lastFailedPending.value?.request.videoName ?? '准备播放');
const switchSubtitle = computed(() => (currentQueueEntry.value?.episodeName ? `${currentQueueEntry.value.episodeName} · 正在解析片源…` : '正在解析片源…'));
function markSwitching(active: boolean) {
  if (switchTimer) {
    clearTimeout(switchTimer);
    switchTimer = undefined;
  }
  if (active) {
    if (!mediaSwitching.value) {
      mediaSwitching.value = true;
      void syncSurface(false);
    }
    return;
  }
  switchTimer = setTimeout(() => {
    mediaSwitching.value = false;
    scheduleSurfaceSync();
  }, 300);
}
function clearPendingPlayback(requestId: string) {
  try {
    const pending = JSON.parse(readStorage('vod.pendingPlayback', 'null')) as { requestId?: string } | null;
    if (pending?.requestId === requestId) localStorage.removeItem('vod.pendingPlayback');
  } catch {
    try {
      localStorage.removeItem('vod.pendingPlayback');
    } catch {
      /* ignore */
    }
  }
}

const displayDuration = computed(() => {
  if (runtimeSession.value.status === 'stopped') return 0;
  const sampled = stats.value?.duration ?? 0;
  if (sampled > 0) return sampled;
  const queued = currentQueueEntry.value?.duration ?? 0;
  return queued > 0 ? queued : 0;
});
const durationReady = computed(() => displayDuration.value > 0);
const playPercent = computed(() => {
  const total = displayDuration.value;
  if (!total) return 0;
  return Math.min(100, Math.max(0, (seekValue.value / total) * 100));
});
const bufferPercent = computed(() => {
  const total = displayDuration.value;
  if (!total) return 0;
  const buffered = stats.value?.cacheDuration ?? 0;
  return Math.min(100, Math.max(0, Math.round((buffered / total) * 100)));
});
async function persistSpeed() {
  const requested = speed.value;
  if (!(await command({ command: 'speed', value: requested }))) speed.value = stats.value?.speed ?? 1;
}

function stepSpeed(dir: -1 | 1) {
  if (isLive.value) return;
  let idx = SPEED_PRESETS.findIndex((s) => Math.abs(s - speed.value) < 0.05);
  if (idx < 0) idx = 2;
  const next = SPEED_PRESETS[Math.min(SPEED_PRESETS.length - 1, Math.max(0, idx + dir))]!;
  speed.value = next;
  void persistSpeed();
}

function keydown(event: KeyboardEvent) {
  const target = event.target as HTMLElement | null;
  if (target && ['INPUT', 'SELECT', 'TEXTAREA'].includes(target.tagName)) return;

  if ((event.ctrlKey || event.metaKey) && !event.altKey && event.key.toLowerCase() === 's') {
    if (!isMusic.value) {
      event.preventDefault();
      void screenshot();
    }
    return;
  }
  if (event.ctrlKey || event.metaKey || event.altKey) return;

  if (event.key === 'Escape') {
    if (activePanel.value !== 'queue') {
      event.preventDefault();
      activePanel.value = 'queue';
      return;
    }
    if (fullscreen.value) {
      event.preventDefault();
      void toggleFullscreen();
    }
    return;
  }
  if (event.key === 'Backspace' && skipUndoBanner.value) {
    event.preventDefault();
    void undoIntroSkip();
    return;
  }
  if (event.code === 'Space') {
    event.preventDefault();
    void togglePause();
  } else if (event.key === 'ArrowLeft') {
    if (isLive.value) return;
    event.preventDefault();
    void command({ command: 'seek', value: -seekStep.value });
  } else if (event.key === 'ArrowRight') {
    if (isLive.value) return;
    event.preventDefault();
    if (event.repeat) {
      if (!holdSpeedActive && !isLive.value) {
        holdSpeedActive = true;
        holdSpeedRestore = speed.value;
        speed.value = 2;
        void command({ command: 'speed', value: 2 });
        status.value = '临时 2.0× 倍速播放中（松手恢复）';
      }
      return;
    }
    if (holdSpeedTimer) clearTimeout(holdSpeedTimer);
    holdSpeedTimer = setTimeout(() => {
      if (!isLive.value) {
        holdSpeedActive = true;
        holdSpeedRestore = speed.value;
        speed.value = 2;
        void command({ command: 'speed', value: 2 });
        status.value = '临时 2.0× 倍速播放中（松手恢复）';
      }
    }, 360);
  } else if (event.key === 'ArrowUp') {
    event.preventDefault();
    void persistVolume(volume.value + 5);
  } else if (event.key === 'ArrowDown') {
    event.preventDefault();
    void persistVolume(volume.value - 5);
  } else if (event.key === '[') {
    stepSpeed(-1);
  } else if (event.key === ']') {
    stepSpeed(1);
  } else {
    const k = event.key.toLowerCase();
    if (k === 'f' && !isMusic.value) void toggleFullscreen();
    else if (k === 'm') void toggleMute();
    else if (k === 'p' && !isMusic.value) void togglePip();
    else if (k === 'd' && isVod.value) void toggleDanmaku(!danmakuSettings.value.enabled);
    else if (k === 's' && !isMusic.value) toggleContextPanel('subtitle');
    else if (k === 'a') toggleContextPanel('audio');
    else if (k === 'e' && isVod.value) toggleContextPanel('episodes');
    else if (k === 'i' && isVod.value) toggleContextPanel('skip');
    else if (k === 'z' && !isMusic.value) void updateSubtitleDelay(subtitleDelay.value - 0.1);
    else if (k === 'x' && !isMusic.value) void updateSubtitleDelay(subtitleDelay.value + 0.1);
  }
}

function releaseHoldSpeed() {
  if (holdSpeedTimer) {
    clearTimeout(holdSpeedTimer);
    holdSpeedTimer = undefined;
  }
  if (holdSpeedActive) {
    holdSpeedActive = false;
    speed.value = holdSpeedRestore;
    void command({ command: 'speed', value: holdSpeedRestore });
    status.value = `已恢复 ${holdSpeedRestore}× 倍速`;
    return true;
  }
  return false;
}

function keyup(event: KeyboardEvent) {
  if (event.key !== 'ArrowRight') return;
  if (releaseHoldSpeed()) return;
  if (event.ctrlKey || event.metaKey || event.altKey || isLive.value) return;
  const target = event.target as HTMLElement | null;
  if (!target || !['INPUT', 'SELECT', 'TEXTAREA'].includes(target.tagName)) {
    void command({ command: 'seek', value: seekStep.value });
  }
}

function onWindowBlur() {
  releaseHoldSpeed();
}

function onVolumeInput() {
  volumeTouched.value = true;
  if (volSliderTimer) clearTimeout(volSliderTimer);
  volSliderTimer = setTimeout(() => {
    volSliderTimer = undefined;
    void persistVolume(volume.value);
  }, 50);
}

function updateClock() {
  const d = new Date();
  clockText.value = `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

// Handle commands dispatched from P2 Fullscreen Overlay window
async function handleFullscreenOverlayCommand(cmd: Record<string, unknown>) {
  const type = String(cmd.type ?? '');
  if (type === 'toggle-pause') await togglePause();
  else if (type === 'seek-rel') await command({ command: 'seek', value: Number(cmd.value ?? 0) });
  else if (type === 'seek-abs') {
    seekValue.value = Number(cmd.value ?? 0);
    await seekAbsolute();
  } else if (type === 'prev-ep') await playAdjacent(-1);
  else if (type === 'next-ep') await playAdjacent(1);
  else if (type === 'volume') await persistVolume(Number(cmd.value ?? 100));
  else if (type === 'toggle-mute') await toggleMute();
  else if (type === 'speed') {
    speed.value = Number(cmd.value ?? 1);
    await persistSpeed();
  } else if (type === 'aspect') await setAspectMode((cmd.value as PlayerAspectMode) || 'fit');
  else if (type === 'exit-fullscreen') {
    if (fullscreen.value) await toggleFullscreen();
  } else if (type === 'screenshot') await screenshot();
  else if (type === 'toggle-danmaku') await toggleDanmaku(!danmakuSettings.value.enabled);
  else if (type === 'audio-track') await selectAudioTrack(String(cmd.value ?? 'auto'));
  else if (type === 'audio-delay') await updateAudioDelay(Number(cmd.value ?? 0));
  else if (type === 'night-audio') await toggleNightAudio(Boolean(cmd.value));
  else if (type === 'subtitle-track') await selectPrimarySub(String(cmd.value ?? 'auto'));
  else if (type === 'secondary-subtitle-track') await selectSecondarySub(String(cmd.value ?? 'no'));
  else if (type === 'subtitle-delay') await updateSubtitleDelay(Number(cmd.value ?? 0));
  else if (type === 'switch-flag') await switchToFlagPreserveProgress(String(cmd.value ?? ''));
  else if (type === 'select-episode') {
    const ep = currentFlagEpisodes.value.find((item) => item.id === String(cmd.episodeId ?? ''));
    if (ep) await selectEpisodeFromPanel(ep);
  } else if (type === 'live-route') await switchLiveRoute(Number(cmd.value ?? 0));
  pushFullscreenOverlayState();
}

let disposed = false;
onMounted(async () => {
  updateClock();
  clockTimer = setInterval(updateClock, 15_000);
  lastFailedPending.value = readPendingPlayback();
  window.addEventListener('keydown', keydown);
  window.addEventListener('keyup', keyup);
  window.addEventListener('blur', onWindowBlur);
  removeRuntimeSessionChanged = window.desktop.playback.onRuntimeSessionChanged((value) => {
    applyRuntime(value);
    if (runtimeSession.value.domain === 'music') void releaseSurface().catch(() => undefined);
    else void nextTick().then(() => scheduleSurfaceSync());
  });
  removeFullscreenChanged = window.desktop.playback.onFullscreenChanged((value) => {
    fullscreen.value = value;
    if (!value) void nextTick().then(() => scheduleSurfaceSync());
  });
  removeOverlayAction = window.desktop.playback.onOverlayAction((value) => {
    if (value.action !== 'next' || value.requestId !== runtimeSession.value.requestId || !isVod.value || !canNext.value) return;
    void playAdjacent(1, 'user');
  });
  removeSubtitleDropped = window.desktop.subtitle?.onDropped((paths) => {
    const first = paths[0];
    if (!first || isMusic.value) return;
    void window.desktop.subtitle
      .bindLocal(first, subtitleBindingKey.value)
      .then(async (bound) => {
        if (bound?.ok && bound.path && (await command({ command: 'subtitle-add', value: bound.path }))) {
          boundSubtitleName.value = bound.name || '拖入字幕';
          primarySid.value = 'auto';
          refreshTracks(true);
          status.value = `已拖入并挂载字幕：${boundSubtitleName.value}`;
        }
      })
      .catch((err) => {
        status.value = err instanceof Error ? err.message : String(err);
      });
  });
  removeFsOverlayCmd = window.desktop.playback.onFullscreenOverlayCommand?.((cmd) => {
    void handleFullscreenOverlayCommand(cmd);
  });
  removePlaybackStage = onPlaybackStage((detail) => {
    status.value = detail.message;
    if (detail.stage === 'source-resolving' || detail.stage === 'connecting') {
      videoMetadataStarted = performance.now();
      markSwitching(true);
    }
    if (detail.stage === 'playing') markSwitching(false);
    if (detail.stage === 'failed') {
      playbackError.value = detail.error ?? detail.message;
      playbackCode.value = playbackCodeOf(playbackError.value);
    } else if (detail.stage === 'playing') {
      playbackError.value = '';
      playbackCode.value = '';
    }
  });
  removeBackendStage = window.desktop.playback.onStageChanged((detail) => {
    status.value = detail.message;
    if (detail.stage === 'source-resolving' || detail.stage === 'connecting') {
      videoMetadataStarted = performance.now();
      markSwitching(true);
    }
    if (detail.stage === 'playing') markSwitching(false);
    if (detail.stage === 'failed') {
      playbackError.value = detail.error ?? detail.message;
      playbackCode.value = playbackCodeOf(playbackError.value);
    } else if (detail.stage === 'playing') {
      playbackError.value = '';
      playbackCode.value = '';
    }
  });
  window.addEventListener('resize', scheduleSurfaceSync);
  window.addEventListener('scroll', scheduleSurfaceSync, true);
  const [recent, diag, savedSettings, runtime] = await Promise.all([
    window.desktop.history.list(8).catch(() => []),
    window.desktop.diagnostics.get().catch(() => ({})),
    window.desktop.settings.list().catch(() => ({} as Record<string, string>)),
    window.desktop.playback.runtimeSession().catch(() => ({ generation: 0, requestId: '', domain: null, status: 'idle', updatedAt: 0 } as RuntimeSession)),
  ]);
  if (disposed) return;
  applyRuntime(runtime);
  autoNext.value = savedSettings['player.autoNext'] !== 'false';
  const pendingOnMount = readPendingPlayback();
  if (pendingOnMount && runtime.domain !== 'live' && runtime.domain !== 'music' && (!runtime.domain || runtime.status === 'idle' || runtime.status === 'failed')) {
    void window.desktop.playback
      .play(pendingOnMount.request)
      .then(() => clearPendingPlayback(pendingOnMount.requestId))
      .catch((value) => {
        const message = value instanceof Error ? value.message : String(value);
        if (!message.includes('PLAYBACK_SUPERSEDED')) status.value = message;
      });
  }
  let saved: PlaybackHistoryEntry[] = [];
  try {
    const parsed = JSON.parse(savedSettings['player.savedQueue'] ?? '[]') as unknown;
    if (Array.isArray(parsed)) saved = parsed as PlaybackHistoryEntry[];
  } catch {
    /* ignore */
  }
  queuePersisted.value = Object.prototype.hasOwnProperty.call(savedSettings, 'player.savedQueue');
  queue.value = queuePersisted.value ? saved : recent;
  diagnostics.value = diag;
  await nextTick();
  if (disposed) return;
  observer = new ResizeObserver(() => scheduleSurfaceSync());
  if (surface.value) observer.observe(surface.value);
  void refresh();
  scheduleSurfaceSync();
  timer = setInterval(() => {
    void refresh();
  }, 1000);
});

onBeforeRouteLeave(async () => {
  allowSurfaceSync = false;
  const started = performance.now();
  try {
    await releaseSurface();
    const elapsed = performance.now() - started;
    if (window.desktop.app.isUiSmoke() && elapsed > 200) throw new Error(`Player native surface hide exceeded 200ms: ${elapsed.toFixed(1)}ms`);
  } catch (error) {
    allowSurfaceSync = true;
    scheduleSurfaceSync();
    throw error;
  } finally {
    void window.desktop.diagnostics.recordPerformance('surfaceHideMs', performance.now() - started).catch(() => false);
  }
});

onBeforeUnmount(() => {
  disposed = true;
  tracksRefresh = undefined;
  allowSurfaceSync = false;
  removeAfterNavigation();
  dismissSkipUndo();
  if (controlsIdleTimer) clearTimeout(controlsIdleTimer);
  if (switchTimer) clearTimeout(switchTimer);
  if (holdSpeedTimer) clearTimeout(holdSpeedTimer);
  if (subStyleTimer) clearTimeout(subStyleTimer);
  if (colorTimer) clearTimeout(colorTimer);
  if (volSliderTimer) clearTimeout(volSliderTimer);
  if (clockTimer) clearInterval(clockTimer);
  window.removeEventListener('keydown', keydown);
  window.removeEventListener('keyup', keyup);
  window.removeEventListener('blur', onWindowBlur);
  window.removeEventListener('resize', scheduleSurfaceSync);
  window.removeEventListener('scroll', scheduleSurfaceSync, true);
  removePlaybackStage?.();
  removeBackendStage?.();
  removeFullscreenChanged?.();
  removeRuntimeSessionChanged?.();
  removeOverlayAction?.();
  removeSubtitleDropped?.();
  removeFsOverlayCmd?.();
  observer?.disconnect();
  if (timer) clearInterval(timer);
  if (surfaceRaf) cancelAnimationFrame(surfaceRaf);
  void window.desktop.playback.setFullscreenOverlay?.(false);
  void releaseSurface().catch(() => undefined);
});
</script>

<template>
  <section class="page player-page">
    <!-- 精简顶栏：释放画布视觉焦点，比例/截图/画中画/全屏归位底部控台 -->
    <header class="pl-head">
      <div class="pl-head-left">
        <button class="pl-btn pl-btn-icon" title="返回上页" aria-label="返回上页" @click="router.back()">
          <AppIcon name="action-back" :size="15" />
        </button>
        <div class="pl-title-block">
          <div class="pl-title-row">
            <h1 :title="currentTitle">{{ currentTitle }}</h1>
            <span v-if="stats?.width" class="pl-badge accent tnum">{{ resolution }} · {{ stats.videoFormat || 'VIDEO' }}</span>
            <span class="pl-badge" :class="hwdecEnabled ? 'good' : ''">{{ hwdecEnabled ? stats?.hwdec || 'D3D11VA' : '软件解码' }}</span>
            <span v-if="stats?.audioFormat" class="pl-badge tnum">
              {{ stats.audioFormat.toUpperCase() }}{{ stats.audioChannels === 6 ? ' 5.1' : stats.audioChannels === 8 ? ' 7.1' : '' }}
            </span>
          </div>
          <p>
            {{
              isVod && currentQueueEntry
                ? `${currentQueueEntry.sourceName} · ${currentQueueEntry.flag || '默认线路'}`
                : actualDomain === 'live'
                  ? `${runtimeSession.group ? runtimeSession.group + ' · ' : ''}直播流媒体会话 · 原生 libmpv 渲染`
                  : actualDomain === 'music'
                    ? '音频独占会话 · 无视频窗口'
                    : '原生 libmpv 播放核心 · 零遮挡影院控台'
            }}
            <template v-if="status"> · {{ status }}</template>
          </p>
        </div>
      </div>

      <div class="pl-head-right">
        <!-- 顶栏运行状态徽章（从底部工具带归位顶栏，避免孤儿换行） -->
        <span
          class="pl-badge"
          :class="playbackError ? 'danger' : runtimeSession.status === 'playing' && !liveBuffering ? 'good' : ''"
        >
          <i class="pl-dot" />
          {{
            playbackError
              ? '播放失败'
              : runtimeSession.status === 'paused'
                ? '已暂停'
                : runtimeSession.status === 'playing'
                  ? paused
                    ? '已暂停'
                    : liveBuffering
                      ? '正在缓冲'
                      : '播放中'
                  : runtimeSession.status === 'loading'
                    ? '正在连接'
                    : runtimeSession.status === 'ended'
                      ? '播放结束'
                      : '待播放'
          }}
        </span>
        <div class="pl-telemetry tnum" aria-label="实时网络与缓冲状态">
          <span v-if="netSpeedText" class="pl-tel-speed">{{ netSpeedText }}</span>
          <span v-if="stats && stats.cacheDuration > 0">缓冲 {{ stats.cacheDuration.toFixed(1) }}s</span>
          <span class="pl-tel-clock">{{ clockText }}</span>
        </div>
        <button
          class="pl-btn pl-btn-sm"
          :class="{ active: !sideCollapsed }"
          :title="sideCollapsed ? '展开右侧功能抽屉' : '折叠右侧功能抽屉'"
          :aria-label="sideCollapsed ? '展开右侧功能抽屉' : '折叠右侧功能抽屉'"
          @click="toggleSideCollapsed"
        >
          <AppIcon name="player-sidebar" :size="14" />
          <span>{{ sideCollapsed ? '展开侧栏' : '收起侧栏' }}</span>
        </button>
      </div>
    </header>

    <div class="pl-workspace" :class="{ collapsed: sideCollapsed }">
      <!-- 左侧影院画布 + 三层融合式影院控制台 -->
      <section
        class="pl-stage-col"
        :class="{ 'controls-hidden': controlsHidden }"
        @pointermove="wakeControls()"
        @pointerenter="stageHover = true; wakeControls()"
        @pointerleave="onStageLeave"
      >
        <div ref="surface" class="pl-surface concept-surface" role="region" aria-label="视频播放区域" @dblclick="!isMusic && toggleFullscreen()">
          <div class="pl-surface-placeholder">
            <span class="pl-seal">山河无恙<br />人间皆安</span>
            <strong>{{ actualDomain === 'music' ? '音乐模式不创建视频窗口' : 'Native libmpv Video Surface' }}</strong>
            <small>{{ actualDomain === 'music' ? '音乐由同一 PlayerHost 输出，视频画布已释放。' : '开始播放后，原生视频窗口严格嵌入此区域；所有设置均在右侧无遮挡联动调节。' }}</small>
          </div>
          <transition name="switch-fade">
            <div v-if="mediaSwitching" class="switch-overlay" aria-live="polite">
              <div class="switch-card">
                <span class="panel-kicker">正在切换片源</span>
                <strong>{{ switchTitle }}</strong>
                <small>{{ switchSubtitle }}</small>
                <div class="switch-skeleton" aria-hidden="true"><i /><i /><i /></div>
              </div>
            </div>
          </transition>
        </div>

        <!-- 片头自动跳过撤销提示条（锚定在控制台卡片顶沿 DOM 区，零 HWND 遮挡） -->
        <transition name="switch-fade">
          <div v-if="skipUndoBanner" class="pl-skip-banner" role="status" aria-live="polite">
            <span class="pl-skip-dot" />
            <span>已自动跳过片头 <b class="tnum">{{ formatTime(skipUndoBanner.introSec) }}</b>（本剧跨源已记忆）</span>
            <button class="pl-skip-undo" @click="undoIntroSkip">撤销 (Backspace)</button>
            <button class="pl-skip-dismiss" aria-label="关闭提示" @click="dismissSkipUndo">
              <AppIcon name="action-close" :size="12" />
            </button>
          </div>
        </transition>

        <!-- 三层融合式影院控制台 -->
        <div class="pl-card pl-dock">
          <!-- Layer 1: 时间轴与区间标记层（直播自适应切换为 LIVE + EPG 栏） -->
          <div v-if="isLive" class="pl-live-bar">
            <span class="pl-live-pill"><i class="pl-live-dot" />LIVE 正在直播</span>
            <strong class="pl-live-ch">{{ runtimeSession.channelName || '直播频道' }}</strong>
            <span v-if="currentLiveEpgNow" class="pl-live-epg">
              正在播出：{{ currentLiveEpgNow.title }}
              <span class="pl-live-epg-track" aria-hidden="true"><i :style="{ width: currentLiveEpgNow.percent + '%' }" /></span>
            </span>
            <span v-else class="pl-live-epg muted">
              线路 {{ (runtimeSession.routeIndex ?? 0) + 1 }} / {{ Math.max(1, runtimeSession.routeCount ?? 1) }}
            </span>
            <button
              v-if="displayDuration > 0 && displayDuration - seekValue > 8"
              class="pl-btn pl-btn-sm pl-btn-primary"
              @click="command({ command: 'seek', value: displayDuration, absolute: true })"
            >
              回到直播
            </button>
          </div>
          <div v-else class="pl-prog-row">
            <span class="tnum pl-time">{{ formatTime(seekValue) }}</span>
            <div
              class="player-timeline"
              :class="{ seeking }"
              @pointermove="onTimelineMove"
              @pointerleave="onTimelineLeave"
            >
              <div v-if="hoverTimeSec !== null" class="tl-hover-tip tnum" :style="{ left: hoverPercent + '%' }">
                {{ formatTime(hoverTimeSec) }}
              </div>
              <div class="tl-rail" aria-hidden="true">
                <i v-if="introMarkerPercent > 0" class="tl-skip-intro" :style="{ width: introMarkerPercent + '%' }" />
                <i v-if="outroMarkerPercent > 0" class="tl-skip-outro" :style="{ width: outroMarkerPercent + '%' }" />
                <i v-if="bufferPercent > 0" class="tl-buffer" :style="{ width: bufferPercent + '%' }" />
                <i class="tl-played" :style="{ width: playPercent + '%' }" />
                <span class="tl-thumb" :style="{ left: playPercent + '%' }" />
              </div>
              <input
                v-model.number="seekValue"
                class="tl-input"
                type="range"
                :min="0"
                :max="Math.max(0.1, displayDuration || 0.1)"
                step="0.1"
                aria-label="播放进度"
                :disabled="!durationReady"
                @pointerdown="seeking = true"
                @pointerup="seeking = false"
                @pointercancel="seeking = false"
                @change="seekAbsolute"
              />
            </div>
            <span class="tnum pl-time right" :class="{ muted: !durationReady }">{{ durationReady ? formatTime(displayDuration) : '--:--' }}</span>
          </div>

          <!-- Layer 2: 播控核心与视窗高频行 -->
          <div class="pl-ctrl-row">
            <div class="pl-transport">
              <button v-if="isVod" class="pl-btn pl-btn-icon pl-btn-sm" :disabled="!canPrevious" title="上一集" aria-label="上一集" @click="playAdjacent(-1)">
                <AppIcon name="player-prev" :size="15" />
              </button>
              <button v-if="!isLive" class="pl-btn pl-btn-icon pl-btn-sm" :title="`后退 ${seekStep} 秒`" :aria-label="`后退 ${seekStep} 秒`" @click="command({ command: 'seek', value: -seekStep })">
                <AppIcon name="player-rewind" :size="15" />
              </button>
              <button
                class="pl-play-main"
                :disabled="runtimeSession.status === 'stopped'"
                :aria-label="paused ? '播放' : '暂停'"
                :title="paused ? '播放 (Space)' : '暂停 (Space)'"
                @click="togglePause"
              >
                <AppIcon :name="paused ? 'player-play' : 'player-pause'" :size="17" />
              </button>
              <button v-if="!isLive" class="pl-btn pl-btn-icon pl-btn-sm" :title="`前进 ${seekStep} 秒`" :aria-label="`前进 ${seekStep} 秒`" @click="command({ command: 'seek', value: seekStep })">
                <AppIcon name="player-forward" :size="15" />
              </button>
              <button v-if="isVod" class="pl-btn pl-btn-icon pl-btn-sm" :disabled="!canNext" title="下一集" aria-label="下一集" @click="playAdjacent(1)">
                <AppIcon name="player-next" :size="15" />
              </button>
              <button class="pl-btn pl-btn-icon pl-btn-sm" title="停止播放" aria-label="停止播放" @click="command({ command: 'stop' })">
                <AppIcon name="player-stop" :size="13" />
              </button>
            </div>

            <div class="pl-vol-wrap" @wheel="onVolumeWheel">
              <button class="pl-btn pl-btn-icon pl-btn-sm" :title="muted ? '取消静音 (M)' : '静音 (M)'" :aria-label="muted ? '取消静音' : '静音'" @click="toggleMute">
                <AppIcon :name="muted || volume === 0 ? 'player-mute' : 'player-volume'" :size="15" />
              </button>
              <input
                v-model.number="volume"
                class="pl-vol-slider"
                :class="{ boost: volume > 100 }"
                type="range"
                min="0"
                max="150"
                aria-label="音量与软件增益"
                @input="onVolumeInput"
                @change="persistVolume()"
              />
              <span class="tnum pl-vol-num" :class="{ boost: volume > 100 }">{{ volume }}%</span>
            </div>

            <div class="pl-viewport-ctrls">
              <select
                v-if="!isLive"
                v-model.number="speed"
                class="pl-input pl-compact-select tnum"
                title="播放倍速"
                aria-label="播放倍速"
                @change="persistSpeed"
              >
                <option v-for="value in SPEED_PRESETS" :key="value" :value="value">{{ value }}×</option>
              </select>
              <select
                v-if="!isMusic"
                :value="aspectMode"
                class="pl-input pl-compact-select"
                title="画面比例"
                aria-label="画面比例"
                @change="setAspectMode(($event.target as HTMLSelectElement).value as PlayerAspectMode)"
              >
                <option v-for="(label, key) in ASPECT_LABELS" :key="key" :value="key">{{ label }}</option>
              </select>
              <button v-if="!isMusic" class="pl-btn pl-btn-icon pl-btn-sm" title="截图保存 (Ctrl+S)" aria-label="截图保存" @click="screenshot">
                <AppIcon name="player-screenshot" :size="15" />
              </button>
              <button v-if="!isMusic" class="pl-btn pl-btn-icon pl-btn-sm" :class="{ active: pip }" :title="pip ? '退出画中画 (P)' : '画中画 (P)'" :aria-label="pip ? '退出画中画' : '画中画'" @click="togglePip">
                <AppIcon name="player-pip" :size="15" />
              </button>
              <button v-if="!isMusic" class="pl-btn pl-btn-primary pl-btn-sm pl-fs-btn" :title="fullscreen ? '退出全屏 (F)' : '全屏播放 (F)'" @click="toggleFullscreen">
                <AppIcon :name="fullscreen ? 'player-exit-fullscreen' : 'player-fullscreen'" :size="14" />
                <span>{{ fullscreen ? '退出全屏' : '全屏' }}</span>
              </button>
            </div>
          </div>

          <!-- Layer 3: 专业观影增强工具带（三域自适应，点击右侧原地无遮挡切换） -->
          <div class="pl-tools-row">
            <div class="pl-tools-pills">
              <!-- 点播专属 7 项胶囊 -->
              <template v-if="isVod || (!isLive && !isMusic)">
                <!-- 分离式弹幕胶囊：左半快切开/关，右半展开设置 -->
                <div class="pl-split-pill" :class="{ active: danmakuSettings.enabled, open: activePanel === 'danmaku' }">
                  <button
                    class="pl-split-main"
                    :disabled="!isVod"
                    :aria-pressed="danmakuSettings.enabled"
                    title="单击快速开/关弹幕 (D)"
                    @click="toggleDanmaku(!danmakuSettings.enabled)"
                  >
                    <AppIcon name="player-danmaku" :size="14" />
                    <span>弹幕 {{ danmakuSettings.enabled ? '开' : '关' }}</span>
                    <i v-if="danmakuSettings.enabled" class="pl-pill-dot" />
                  </button>
                  <button
                    class="pl-split-caret"
                    :disabled="!isVod"
                    :aria-expanded="activePanel === 'danmaku'"
                    aria-label="弹幕详细设置"
                    title="展开弹幕设置面板"
                    @click="toggleContextPanel('danmaku')"
                  >
                    <AppIcon name="action-chevron-down" :size="12" />
                  </button>
                </div>

                <button
                  class="pl-tool-pill"
                  :class="{ active: primarySid !== 'no' && (secondarySid !== 'no' || Boolean(boundSubtitleName)), open: activePanel === 'subtitle' }"
                  :aria-expanded="activePanel === 'subtitle'"
                  title="字幕与双语控制 (S)"
                  @click="toggleContextPanel('subtitle')"
                >
                  <AppIcon name="player-subtitles" :size="14" />
                  <span>{{ subtitleCapsuleText }}</span>
                </button>

                <button
                  class="pl-tool-pill"
                  :class="{ active: nightAudio || audioDelay !== 0 || volume > 100, open: activePanel === 'audio' }"
                  :aria-expanded="activePanel === 'audio'"
                  title="音轨与声音控制 (A)"
                  @click="toggleContextPanel('audio')"
                >
                  <AppIcon name="player-audio" :size="14" />
                  <span>{{ audioCapsuleText }}</span>
                </button>

                <button
                  class="pl-tool-pill"
                  :class="{ active: skipEnabled && (skipIntroMs > 0 || skipOutroMs > 0), open: activePanel === 'skip' }"
                  :disabled="!isVod"
                  :aria-expanded="activePanel === 'skip'"
                  title="片头/片尾跳过设置 (I)"
                  @click="toggleContextPanel('skip')"
                >
                  <AppIcon name="player-skip" :size="14" />
                  <span class="tnum">{{ skipCapsuleText }}</span>
                </button>

                <button
                  class="pl-tool-pill"
                  :class="{ open: activePanel === 'episodes' }"
                  :disabled="!isVod"
                  :aria-expanded="activePanel === 'episodes'"
                  title="选集列表 (E)"
                  @click="toggleContextPanel('episodes')"
                >
                  <AppIcon name="player-episodes" :size="14" />
                  <span class="tnum">
                    选集{{ currentFlagEpisodes.length ? ` ${Math.max(1, currentFlagEpisodeIndex + 1)}/${currentFlagEpisodes.length}` : '' }}
                  </span>
                </button>

                <button
                  class="pl-tool-pill"
                  :class="{ open: activePanel === 'switch' }"
                  :disabled="!isVod"
                  :aria-expanded="activePanel === 'switch'"
                  title="本源线路与跨源快速换源"
                  @click="toggleContextPanel('switch')"
                >
                  <AppIcon name="player-switch" :size="14" />
                  <span>换源/线路</span>
                </button>
              </template>

              <!-- 直播自适应精简胶囊 -->
              <template v-else-if="isLive">
                <button class="pl-tool-pill" :class="{ open: activePanel === 'live-channels' }" @click="toggleContextPanel('live-channels')">
                  <AppIcon name="nav-live" :size="14" />
                  <span>频道列表</span>
                </button>
                <button class="pl-tool-pill" :class="{ open: activePanel === 'switch' }" @click="toggleContextPanel('switch')">
                  <AppIcon name="player-route" :size="14" />
                  <span class="tnum">线路 ({{ Math.max(1, runtimeSession.routeCount ?? 1) }})</span>
                </button>
                <button class="pl-tool-pill" :class="{ open: activePanel === 'live-epg' }" @click="toggleContextPanel('live-epg')">
                  <AppIcon name="action-epg" :size="14" />
                  <span>节目单 EPG</span>
                </button>
                <button class="pl-tool-pill" :class="{ active: nightAudio, open: activePanel === 'audio' }" @click="toggleContextPanel('audio')">
                  <AppIcon name="player-audio" :size="14" />
                  <span>{{ audioCapsuleText }}</span>
                </button>
              </template>

              <!-- 音乐模式精简胶囊 -->
              <template v-else>
                <button class="pl-tool-pill" :class="{ active: nightAudio, open: activePanel === 'audio' }" @click="toggleContextPanel('audio')">
                  <AppIcon name="player-audio" :size="14" />
                  <span>音轨与声效</span>
                </button>
                <button class="pl-tool-pill" @click="router.push('/music')">
                  <AppIcon name="nav-music" :size="14" />
                  <span>返回音乐库</span>
                </button>
              </template>

              <!-- 通用「更多」高级工具与诊断入口 -->
              <button
                class="pl-tool-pill"
                :class="{ open: activePanel === 'more' }"
                :aria-expanded="activePanel === 'more'"
                title="画质、比例、硬件解码、快捷键与实时诊断"
                @click="toggleContextPanel('more')"
              >
                <AppIcon name="action-more" :size="14" />
                <span>更多</span>
              </button>
            </div>
          </div>
        </div>

        <div v-if="surfaceError" class="player-error" role="alert">
          <strong>视频画面未挂载</strong>
          <p>{{ surfaceError }}</p>
          <div class="row-actions">
            <button class="pl-btn pl-btn-primary pl-btn-sm" @click="syncSurface()">重新挂载画面</button>
            <button class="pl-btn pl-btn-sm" @click="openDiagnostics">打开诊断</button>
          </div>
        </div>

        <div v-if="playbackError" class="player-error" role="alert">
          <div class="player-error-head">
            <strong>播放失败</strong>
            <span v-if="playbackCode" class="error-code">错误码 {{ playbackCode }}</span>
          </div>
          <p>{{ stripPlaybackCode(playbackError) }}</p>
          <p class="error-context">播放域：{{ actualDomain ?? (lastFailedPending ? 'vod' : '未知') }} · 来源：{{ failureSourceName }} · 线路：{{ failureFlag }}</p>
          <div class="row-actions">
            <button class="pl-btn pl-btn-primary pl-btn-sm" :disabled="liveRetrying" @click="retryPlayback">重试</button>
            <button
              v-if="isVod || lastFailedPending"
              class="pl-btn pl-btn-sm"
              :disabled="!nextRouteFlag"
              :title="nextRouteFlag ? `切换到线路「${nextRouteFlag}」` : ''"
              @click="switchRoute"
            >
              切换线路
            </button>
            <button class="pl-btn pl-btn-sm" @click="openDiagnostics">打开诊断</button>
          </div>
        </div>
      </section>

      <!-- 右侧上下文联动抽屉（336px 宽，零 HWND 遮挡原地切换） -->
      <aside v-if="!sideCollapsed" class="pl-card pl-side">
        <!-- 默认播放队列视图 -->
        <template v-if="activePanel === 'queue'">
          <div class="pl-side-tabs">
            <div class="pl-segmented">
              <button class="active">{{ isVod ? '播放队列' : '点播历史' }}（{{ queue.length }}）</button>
              <button @click="toggleContextPanel('more')">画质与诊断</button>
            </div>
          </div>

          <div class="pl-side-body">
            <div class="pl-queue-head">
              <small>{{ isVod ? '拖拽排序 · 播完自动下一集' : '浏览点播历史，点击可切换播放' }}</small>
              <div class="pl-queue-ops">
                <button class="pl-ghost-btn" :disabled="!queue.length" @click="saveQueue">保存</button>
                <button class="pl-ghost-btn" :disabled="!queue.length" @click="clearQueue">清空</button>
              </div>
            </div>

            <div v-if="queue.length" class="pl-queue-list">
              <button
                v-for="(item, index) in queue"
                :key="item.id"
                class="pl-queue-item"
                draggable="true"
                :class="{ active: item.id === currentQueueEntry?.id, legacy: !replayable(item) }"
                :title="replayable(item) ? '点击播放此条记录' : '旧记录缺少重播参数'"
                @dragstart="draggedIndex = index"
                @dragover.prevent
                @drop="dropQueue(index)"
                @click="resumeQueueItem(item, 'history')"
              >
                <div class="pl-q-copy">
                  <div class="pl-q-top">
                    <span class="pl-q-ep">{{ item.episodeName || '剧集' }}</span>
                    <span v-if="item.id === currentQueueEntry?.id" class="pl-badge good">播放中</span>
                  </div>
                  <strong>{{ item.videoName }}</strong>
                  <small>{{ item.sourceName }} · {{ formatTime(item.position) }} / {{ formatTime(item.duration) }}</small>
                </div>
              </button>
            </div>
            <div v-else class="pl-empty">当前队列为空。</div>

            <!-- 底部实时解码速览 -->
            <div class="pl-quick-diag">
              <strong>实时解码与轨道速览</strong>
              <div class="pl-diag-grid">
                <div class="pl-diag-cell"><small>视频编码</small><strong class="tnum">{{ stats?.videoFormat || '—' }}</strong></div>
                <div class="pl-diag-cell"><small>音频规格</small><strong class="tnum">{{ stats?.audioFormat || '—' }} {{ stats?.audioChannels ? stats.audioChannels + 'ch' : '' }}</strong></div>
                <div class="pl-diag-cell"><small>缓冲时长</small><strong class="tnum">{{ stats ? stats.cacheDuration.toFixed(1) + ' 秒' : '—' }}</strong></div>
                <div class="pl-diag-cell"><small>弹幕 / 字幕</small><strong class="tnum">{{ danmakuSettings.enabled ? `${danmakuRenderedCount} 条` : '关' }} · {{ subtitleDelay.toFixed(1) }}s</strong></div>
              </div>
              <div class="pl-quick-actions">
                <button class="pl-btn pl-btn-sm" :disabled="isMusic" @click="toggleContextPanel('subtitle')">字幕设置</button>
                <button class="pl-btn pl-btn-sm" @click="toggleContextPanel('audio')">音轨声效</button>
              </div>
            </div>
          </div>
        </template>

        <!-- 上下文联动面板：弹幕 -->
        <div v-else-if="activePanel === 'danmaku'" class="pl-side-body pl-side-scroll">
          <PlayerDanmakuPanel
            :disabled="!isVod"
            :settings="danmakuSettings"
            :loading="danmakuLoading"
            :status-label="danmakuStatusLabel"
            :total-count="danmakuTotalCount"
            :rendered-count="danmakuRenderedCount"
            :error-text="danmakuError"
            :media-title="mediaTitleRaw"
            @toggle-enabled="toggleDanmaku"
            @update-settings="updateDanmakuSettings"
            @research="(kw) => ensureDanmakuLoaded(kw, true)"
            @import-file="importDanmakuFile"
            @import-url="importDanmakuUrl"
            @close="activePanel = 'queue'"
          />
        </div>

        <!-- 上下文联动面板：字幕与双语 -->
        <div v-else-if="activePanel === 'subtitle'" class="pl-side-body pl-side-scroll">
          <PlayerSubtitlePanel
            :disabled="isMusic"
            :tracks="tracks"
            :primary-sid="primarySid"
            :secondary-sid="secondarySid"
            :subtitle-delay="subtitleDelay"
            :sub-scale="subScale"
            :sub-pos="subPos"
            :sub-preset="subPreset"
            :media-title="mediaTitleRaw"
            :episode-name="currentEpisodeName"
            :binding-key="subtitleBindingKey"
            :bound-subtitle-name="boundSubtitleName"
            @select-primary="selectPrimarySub"
            @select-secondary="selectSecondarySub"
            @remove-track="removeSubtitleTrack"
            @add-url="addSubtitleUrl"
            @pick-local="pickLocalSubtitle"
            @clear-binding="clearSubtitleBinding"
            @apply-preset="updateSubPreset"
            @update-scale="updateSubScale"
            @update-pos="updateSubPos"
            @update-delay="updateSubtitleDelay"
            @bound-online="handleOnlineSubtitleBound"
            @close="activePanel = 'queue'"
          />
        </div>

        <!-- 上下文联动面板：音轨与声效 -->
        <div v-else-if="activePanel === 'audio'" class="pl-side-body pl-side-scroll">
          <PlayerAudioPanel
            :tracks="tracks"
            :active-aid="activeAid"
            :volume="volume"
            :muted="muted"
            :audio-delay="audioDelay"
            :night-audio="nightAudio"
            :preferred-lang="preferredAudioLang"
            @select-track="selectAudioTrack"
            @update-volume="persistVolume"
            @toggle-mute="toggleMute"
            @update-delay="updateAudioDelay"
            @toggle-night="toggleNightAudio"
            @update-lang="updatePreferredAudioLang"
            @close="activePanel = 'queue'"
          />
        </div>

        <!-- 上下文联动面板：片头片尾跳过 -->
        <div v-else-if="activePanel === 'skip'" class="pl-side-body pl-side-scroll">
          <PlayerSkipPanel
            :disabled="!isVod"
            :media-title="mediaTitleRaw"
            :display-title="skipDisplayTitle"
            :intro-ms="skipIntroMs"
            :outro-ms="skipOutroMs"
            :enabled="skipEnabled"
            :position-sec="seekValue"
            :duration-sec="displayDuration"
            @update="saveSkipMemory"
            @clear="clearSkipMemory"
            @close="activePanel = 'queue'"
          />
        </div>

        <!-- 上下文联动面板：选集 / 直播频道 / 直播 EPG -->
        <div v-else-if="activePanel === 'episodes' || activePanel === 'live-channels' || activePanel === 'live-epg'" class="pl-side-body pl-side-scroll">
          <PlayerEpisodesPanel
            :mode="activePanel === 'episodes' ? 'vod-episodes' : activePanel"
            :episodes="activeEpisodes"
            :current-flag="currentFlag"
            :current-episode-id="currentQueueEntry?.episodeId ?? runtimeSession.episodeId ?? ''"
            :auto-next="autoNext"
            :live-groups="liveGroups"
            :live-channel-id="runtimeSession.channelId ?? ''"
            :live-route-index="runtimeSession.routeIndex ?? 0"
            :live-route-count="runtimeSession.routeCount ?? 0"
            :epg-programs="liveEpgPrograms"
            :epg-loading="liveEpgLoading"
            @select-episode="selectEpisodeFromPanel"
            @toggle-auto-next="toggleAutoNext"
            @select-live-channel="switchLiveChannel"
            @select-live-route="switchLiveRoute"
            @refresh-epg="ensureLiveEpgLoaded(true)"
            @close="activePanel = 'queue'"
          />
        </div>

        <!-- 上下文联动面板：本源换线与跨源快切 -->
        <div v-else-if="activePanel === 'switch'" class="pl-side-body pl-side-scroll">
          <PlayerSwitchSourcePanel
            :disabled="isMusic"
            :is-live="isLive"
            :media-title="mediaTitleRaw"
            :current-source-id="runtimeSession.sourceId ?? ''"
            :current-flag="currentFlag"
            :route-flags="routeFlags"
            :live-route-index="runtimeSession.routeIndex ?? 0"
            :live-route-count="runtimeSession.routeCount ?? 0"
            :switching-target="switchingTarget"
            @switch-flag="switchToFlagPreserveProgress"
            @switch-live-route="switchLiveRoute"
            @switch-cross-source="switchCrossSource"
            @close="activePanel = 'queue'"
          />
        </div>

        <!-- 上下文联动面板：画质工具、比例、快捷键与实时诊断 -->
        <div v-else class="pl-side-body pl-side-scroll">
          <PlayerMorePanel
            :disabled="isMusic"
            :is-live="isLive"
            :aspect-mode="aspectMode"
            :rotate-deg="rotateDeg"
            :mirror="mirror"
            :tone-mapping="toneMapping"
            :brightness="brightness"
            :contrast="contrast"
            :saturation="saturation"
            :hwdec-enabled="hwdecEnabled"
            :cache-preset="cachePreset"
            :seek-step="seekStep"
            :auto-hide-ms="autoHideMs"
            :ab-loop-a="abLoopA"
            :ab-loop-b="abLoopB"
            :actual-domain="actualDomain"
            :request-id="runtimeSession.requestId"
            :resolution="resolution"
            :stats="stats"
            :video-surface-message="videoSurfaceMessage"
            :diagnostics="diagnostics"
            @set-aspect="setAspectMode"
            @rotate-90="rotateVideo90"
            @toggle-mirror="toggleMirrorVideo"
            @set-tone-mapping="setToneMapping"
            @update-color="updateVideoColor"
            @reset-color="resetVideoColor"
            @toggle-hwdec="toggleHwdec"
            @set-cache-preset="setCachePreset"
            @set-seek-step="setSeekStep"
            @set-auto-hide="setAutoHideMs"
            @ab-loop="handleAbLoop"
            @close="activePanel = 'queue'"
          />
        </div>
      </aside>
    </div>
  </section>
</template>

<style scoped>
.player-page {
  display: flex;
  flex-direction: column;
  gap: 8px;
  height: 100%;
  min-height: 0;
  padding: 12px 18px 12px;
  box-sizing: border-box;
  overflow: hidden;
}
.tnum {
  font-variant-numeric: tabular-nums;
}
.pl-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex: none;
  flex-wrap: nowrap;
}
.pl-head-left {
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 0;
  flex: 1;
}
.pl-title-block {
  min-width: 0;
  flex: 1;
}
.pl-title-row {
  display: flex;
  align-items: center;
  gap: 7px;
  flex-wrap: wrap;
}
.pl-title-row h1 {
  margin: 0;
  font-size: calc(19px * var(--font-scale, 1));
  line-height: 1.2;
  max-width: 480px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.pl-title-block p {
  margin: 2px 0 0;
  font-size: 12px;
  color: var(--muted);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.pl-head-right {
  display: flex;
  align-items: center;
  gap: 8px;
  flex: none;
}
.pl-telemetry {
  display: inline-flex;
  align-items: center;
  gap: 9px;
  height: 29px;
  padding: 0 10px;
  border-radius: 99px;
  background: var(--surface);
  border: 1px solid var(--line-soft);
  font-size: 11.5px;
  color: var(--muted);
}
.pl-tel-speed {
  color: var(--accent-strong);
  font-weight: 600;
}
.pl-tel-clock {
  color: var(--text);
  font-weight: 600;
}
.pl-input {
  height: 30px;
  padding: 0 8px;
  border-radius: 8px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 12px;
}
.pl-compact-select {
  height: 28px;
  padding: 0 5px;
  font-size: 11.5px;
}
.pl-btn {
  height: 30px;
  padding: 0 9px;
  border-radius: 8px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 12px;
  font-weight: 500;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 4px;
  white-space: nowrap;
  cursor: pointer;
}
.pl-btn:hover:not(:disabled) {
  border-color: var(--accent);
}
.pl-btn-primary {
  background: var(--accent);
  border-color: var(--accent);
  color: var(--on-accent);
  font-weight: 600;
}
.pl-btn-primary:hover:not(:disabled) {
  background: var(--accent-strong);
  border-color: var(--accent-strong);
}
.pl-btn.active {
  border-color: var(--accent);
  background: var(--accent-soft);
  color: var(--accent-strong);
  font-weight: 600;
}
.pl-btn-sm {
  height: 28px;
  padding: 0 8px;
}
.pl-fs-btn {
  padding: 0 9px;
}
.pl-btn-icon {
  width: 30px;
  padding: 0;
}
.pl-btn-icon.pl-btn-sm {
  width: 28px;
  height: 28px;
}
.pl-btn:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
.pl-badge {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 2px 7px;
  border-radius: 6px;
  font-size: 11px;
  font-weight: 600;
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
  color: var(--muted);
  white-space: nowrap;
}
.pl-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: currentColor;
}
.pl-badge.good {
  color: var(--good);
  background: color-mix(in srgb, var(--good) 12%, var(--surface));
  border-color: color-mix(in srgb, var(--good) 34%, var(--line-soft));
}
.pl-badge.danger {
  color: var(--danger);
  background: color-mix(in srgb, var(--danger) 12%, var(--surface));
  border-color: color-mix(in srgb, var(--danger) 34%, var(--line-soft));
}
.pl-badge.accent {
  color: var(--accent-strong);
  background: var(--accent-soft);
  border-color: color-mix(in srgb, var(--accent) 30%, transparent);
}
.pl-card {
  background: var(--surface);
  border: 1px solid var(--line);
  border-radius: var(--radius-l, 12px);
  box-shadow: var(--shadow);
}
.pl-workspace {
  display: grid;
  grid-template-columns: minmax(0, 1fr) 336px;
  gap: 10px;
  flex: 1;
  min-height: 0;
  align-items: stretch;
}
.pl-workspace.collapsed {
  grid-template-columns: minmax(0, 1fr);
}
.pl-stage-col {
  display: flex;
  flex-direction: column;
  gap: 8px;
  min-width: 0;
  min-height: 0;
  height: 100%;
}
.pl-surface {
  position: relative;
  flex: 1;
  min-height: 200px;
  border-radius: 12px;
  overflow: hidden;
  isolation: isolate;
  background: #0d1411;
  border: 1px solid var(--line);
  box-shadow: var(--shadow-md);
}
.pl-surface-placeholder {
  position: absolute;
  inset: 0;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  padding: 24px;
  text-align: center;
  color: #edf5ef;
}
.pl-seal {
  padding: 6px 10px;
  border: 1px solid rgba(255, 255, 255, 0.24);
  border-radius: 8px;
  font-size: 12px;
  letter-spacing: 0.14em;
  color: rgba(255, 255, 255, 0.72);
}
.pl-surface-placeholder small {
  color: rgba(237, 245, 239, 0.68);
  font-size: 12px;
  max-width: 460px;
}

/* 片头跳过撤销提示条（DOM 区域，零 HWND 遮挡） */
.pl-skip-banner {
  display: flex;
  align-items: center;
  gap: 9px;
  padding: 7px 12px;
  border-radius: 10px;
  background: color-mix(in srgb, #d97706 14%, var(--surface));
  border: 1px solid color-mix(in srgb, #d97706 42%, var(--line));
  font-size: 12px;
  color: var(--text);
}
.pl-skip-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: #d97706;
  flex: none;
}
.pl-skip-undo {
  margin-left: auto;
  height: 24px;
  padding: 0 9px;
  border-radius: 6px;
  border: 1px solid color-mix(in srgb, #d97706 50%, var(--line));
  background: var(--surface);
  color: #b45309;
  font-size: 11.5px;
  font-weight: 650;
  cursor: pointer;
}
.pl-skip-dismiss {
  width: 22px;
  height: 22px;
  border: 0;
  background: transparent;
  color: var(--muted);
  display: grid;
  place-items: center;
  cursor: pointer;
}

/* 三层融合式影院控制台 */
.pl-dock {
  flex: none;
  padding: 9px 12px 10px;
  display: flex;
  flex-direction: column;
  gap: 7px;
  transition: opacity 0.22s ease;
}
.controls-hidden .pl-dock {
  opacity: 0.22;
}
.pl-dock:hover {
  opacity: 1;
}

/* Layer 1: 进度条 / 直播 EPG 栏 */
.pl-live-bar {
  display: flex;
  align-items: center;
  gap: 10px;
  min-height: 24px;
  flex-wrap: wrap;
}
.pl-live-pill {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 2px 8px;
  border-radius: 99px;
  background: color-mix(in srgb, var(--danger) 14%, var(--surface));
  border: 1px solid color-mix(in srgb, var(--danger) 38%, transparent);
  color: var(--danger);
  font-size: 11px;
  font-weight: 700;
}
.pl-live-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: currentColor;
}
.pl-live-ch {
  font-size: 12.5px;
}
.pl-live-epg {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  font-size: 12px;
  color: var(--muted);
  flex: 1;
  min-width: 0;
}
.pl-live-epg-track {
  width: 96px;
  height: 4px;
  border-radius: 99px;
  background: var(--line-soft);
  overflow: hidden;
  display: inline-block;
}
.pl-live-epg-track i {
  display: block;
  height: 100%;
  background: var(--accent);
}
.pl-prog-row {
  display: flex;
  align-items: center;
  gap: 11px;
}
.pl-time {
  font-size: 12px;
  font-weight: 600;
  min-width: 46px;
}
.pl-time.right {
  text-align: right;
  font-weight: 500;
}
.pl-time.muted {
  color: var(--muted);
}
.player-timeline {
  position: relative;
  display: flex;
  align-items: center;
  flex: 1;
  height: 20px;
}
.tl-hover-tip {
  position: absolute;
  bottom: 22px;
  transform: translateX(-50%);
  padding: 2px 7px;
  border-radius: 6px;
  background: var(--text);
  color: var(--surface);
  font-size: 11px;
  font-weight: 650;
  pointer-events: none;
  white-space: nowrap;
  z-index: 4;
}
.tl-rail {
  position: relative;
  flex: 1;
  height: 5px;
  border-radius: 99px;
  background: color-mix(in srgb, var(--accent) 18%, var(--line-soft));
  transition: height 0.14s ease;
}
.player-timeline:hover .tl-rail,
.player-timeline.seeking .tl-rail {
  height: 7px;
}
.tl-skip-intro {
  position: absolute;
  left: 0;
  top: 0;
  bottom: 0;
  background: rgba(217, 119, 6, 0.45);
  border-radius: 99px 0 0 99px;
  z-index: 1;
}
.tl-skip-outro {
  position: absolute;
  right: 0;
  top: 0;
  bottom: 0;
  background: rgba(217, 119, 6, 0.45);
  border-radius: 0 99px 99px 0;
  z-index: 1;
}
.tl-buffer {
  position: absolute;
  left: 0;
  top: 0;
  bottom: 0;
  background: color-mix(in srgb, var(--accent) 32%, transparent);
  border-radius: 99px;
}
.tl-played {
  position: absolute;
  left: 0;
  top: 0;
  bottom: 0;
  background: var(--accent);
  border-radius: 99px;
  z-index: 2;
}
.tl-thumb {
  position: absolute;
  top: 50%;
  width: 14px;
  height: 14px;
  margin-left: -7px;
  border-radius: 50%;
  background: var(--accent);
  border: 2px solid var(--surface);
  box-shadow: 0 1px 4px rgba(0, 0, 0, 0.25);
  transform: translateY(-50%);
  pointer-events: none;
  z-index: 3;
}
.tl-input {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  margin: 0;
  opacity: 0;
  cursor: pointer;
  z-index: 4;
}

/* Layer 2: 播控核心与视窗高频行 */
.pl-ctrl-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
  flex-wrap: nowrap;
}
.pl-transport {
  display: flex;
  align-items: center;
  gap: 4px;
  flex: none;
}
.pl-play-main {
  width: 34px;
  height: 34px;
  border: 0;
  border-radius: 50%;
  background: var(--accent);
  color: var(--on-accent);
  display: grid;
  place-items: center;
  cursor: pointer;
  box-shadow: 0 3px 10px -3px color-mix(in srgb, var(--accent-strong) 45%, transparent);
}
.pl-play-main:hover:not(:disabled) {
  background: var(--accent-strong);
}
.pl-vol-wrap {
  display: flex;
  align-items: center;
  gap: 4px;
  flex: none;
}
.pl-vol-slider {
  width: 68px;
  accent-color: var(--accent);
}
.pl-vol-slider.boost {
  accent-color: #d97706;
}
.pl-vol-num {
  font-size: 11px;
  color: var(--muted);
  min-width: 31px;
}
.pl-vol-num.boost {
  color: #d97706;
  font-weight: 700;
}
.pl-viewport-ctrls {
  display: flex;
  align-items: center;
  gap: 4px;
  flex: none;
  flex-wrap: nowrap;
}

/* Layer 3: 专业增强工具带 */
.pl-tools-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
  padding-top: 7px;
  border-top: 1px solid var(--line-soft);
  flex-wrap: nowrap;
  overflow-x: auto;
  scrollbar-width: none;
}
.pl-tools-row::-webkit-scrollbar {
  display: none;
}
.pl-tools-pills {
  display: flex;
  align-items: center;
  gap: 5px;
  flex-wrap: nowrap;
}
.pl-split-pill {
  display: inline-flex;
  align-items: stretch;
  height: 28px;
  border-radius: 8px;
  border: 1px solid var(--line);
  background: var(--surface-2);
  overflow: hidden;
  flex: none;
}
.pl-split-pill.active {
  border-color: color-mix(in srgb, var(--accent) 55%, var(--line));
  background: var(--accent-soft);
}
.pl-split-pill.open {
  border-color: var(--accent);
  box-shadow: 0 0 0 1px color-mix(in srgb, var(--accent) 30%, transparent);
}
.pl-split-main {
  border: 0;
  background: transparent;
  padding: 0 7px 0 8px;
  color: var(--text);
  font-size: 11.5px;
  font-weight: 500;
  display: inline-flex;
  align-items: center;
  gap: 4px;
  white-space: nowrap;
  cursor: pointer;
}
.pl-split-pill.active .pl-split-main {
  color: var(--accent-strong);
  font-weight: 650;
}
.pl-split-caret {
  border: 0;
  border-left: 1px solid var(--line-soft);
  background: transparent;
  width: 22px;
  color: var(--muted);
  display: grid;
  place-items: center;
  cursor: pointer;
}
.pl-split-caret:hover:not(:disabled) {
  background: color-mix(in srgb, var(--accent) 12%, transparent);
  color: var(--accent-strong);
}
.pl-pill-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: var(--good);
}
.pl-tool-pill {
  height: 28px;
  padding: 0 8px;
  border-radius: 8px;
  border: 1px solid var(--line);
  background: var(--surface-2);
  color: var(--text);
  font-size: 11.5px;
  font-weight: 500;
  display: inline-flex;
  align-items: center;
  gap: 4px;
  cursor: pointer;
  white-space: nowrap;
  flex: none;
}
.pl-tool-pill:hover:not(:disabled) {
  border-color: var(--accent);
  color: var(--accent-strong);
}
.pl-tool-pill.active {
  background: var(--accent-soft);
  border-color: color-mix(in srgb, var(--accent) 52%, var(--line));
  color: var(--accent-strong);
  font-weight: 600;
}
.pl-tool-pill.open {
  background: var(--accent);
  border-color: var(--accent);
  color: var(--on-accent);
  font-weight: 600;
}
.pl-tool-pill:disabled,
.pl-split-main:disabled,
.pl-split-caret:disabled {
  opacity: 0.68;
  color: var(--muted);
  cursor: not-allowed;
}

/* 右侧上下文联动抽屉 */
.pl-side {
  display: flex;
  flex-direction: column;
  height: 100%;
  min-height: 0;
  overflow: hidden;
  min-width: 0;
}
.pl-side-tabs {
  flex: none;
  padding: 9px 11px;
  border-bottom: 1px solid var(--line-soft);
}
.pl-segmented {
  display: grid;
  grid-template-columns: 1fr 1fr;
  padding: 2px;
  border-radius: 8px;
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
  gap: 2px;
}
.pl-segmented button {
  height: 28px;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--muted);
  font-size: 12px;
  font-weight: 500;
  cursor: pointer;
}
.pl-segmented button.active {
  background: var(--surface);
  color: var(--accent-strong);
  font-weight: 650;
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.08);
}
.pl-side-body {
  flex: 1;
  min-height: 0;
  padding: 10px 11px;
  display: flex;
  flex-direction: column;
  gap: 8px;
  overflow: hidden;
}
.pl-side-scroll {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
}
.pl-queue-head {
  flex: none;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}
.pl-queue-head small {
  font-size: 11px;
  color: var(--muted);
}
.pl-queue-ops {
  display: flex;
  gap: 8px;
}
.pl-ghost-btn {
  border: 0;
  background: transparent;
  color: var(--accent-strong);
  font-size: 11.5px;
  font-weight: 600;
  cursor: pointer;
  padding: 0;
}
.pl-queue-list {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  gap: 6px;
  overflow-y: auto;
}
.pl-queue-item {
  padding: 8px 10px;
  border-radius: 8px;
  border: 1px solid var(--line-soft);
  background: var(--surface-2);
  text-align: left;
  color: inherit;
  cursor: pointer;
}
.pl-queue-item.active {
  background: var(--accent-soft);
  border-color: color-mix(in srgb, var(--accent) 40%, transparent);
}
.pl-queue-item.legacy {
  opacity: 0.6;
}
.pl-q-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
}
.pl-q-ep {
  font-size: 10.5px;
  font-weight: 700;
  color: var(--accent-strong);
}
.pl-q-copy strong {
  display: block;
  font-size: 12px;
  margin-top: 2px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.pl-q-copy small {
  display: block;
  font-size: 10.5px;
  color: var(--muted);
  margin-top: 2px;
}
.pl-quick-diag {
  flex: none;
  padding-top: 8px;
  border-top: 1px solid var(--line-soft);
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.pl-quick-diag strong {
  font-size: 12px;
}
.pl-diag-grid {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 6px;
}
.pl-diag-cell {
  padding: 6px 8px;
  border-radius: 7px;
  background: var(--surface-2);
}
.pl-diag-cell small {
  display: block;
  font-size: 10px;
  color: var(--muted);
}
.pl-diag-cell strong {
  font-size: 11.5px;
}
.pl-quick-actions {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 6px;
}
.pl-empty {
  padding: 20px 10px;
  text-align: center;
  font-size: 12px;
  color: var(--muted);
}
.switch-overlay {
  position: absolute;
  inset: 0;
  z-index: 6;
  display: grid;
  place-items: center;
  background: color-mix(in srgb, var(--canvas) 94%, transparent);
}
.switch-card {
  display: grid;
  gap: 5px;
  max-width: min(440px, 82%);
  padding: 18px 24px 20px;
  text-align: center;
  border: 1px solid var(--line);
  border-radius: 12px;
  background: var(--surface);
  box-shadow: var(--shadow-md);
}
.switch-skeleton {
  display: grid;
  gap: 6px;
  margin-top: 10px;
}
.switch-skeleton i {
  display: block;
  height: 8px;
  border-radius: 4px;
  background: var(--surface-2);
}
.player-error {
  display: grid;
  gap: 6px;
  padding: 12px 14px;
  border: 1px solid var(--danger);
  border-radius: 10px;
  background: color-mix(in srgb, var(--danger) 10%, var(--surface));
  color: var(--danger);
}
.player-error-head {
  display: flex;
  align-items: center;
  gap: 10px;
}
.error-code {
  font-size: 11px;
  padding: 2px 7px;
  border-radius: 999px;
  border: 1px solid currentColor;
}
.error-context {
  color: var(--muted);
  font-size: 11.5px;
  margin: 0;
}
.row-actions {
  display: flex;
  gap: 8px;
}
@media (prefers-reduced-motion: reduce) {
  .pl-dock,
  .tl-rail {
    transition: none;
  }
}
@container desktop-content (max-width: 1020px) {
  .pl-workspace {
    grid-template-columns: minmax(0, 1fr);
  }
}
@container desktop-content (max-width: 760px) {
  .pl-ctrl-row {
    flex-wrap: wrap;
  }
}
</style>
