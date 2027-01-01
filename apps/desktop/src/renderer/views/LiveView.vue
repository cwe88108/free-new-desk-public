<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { appearance } from '../appearance';
import { onBeforeRouteLeave, useRouter } from 'vue-router';
import AppIcon from '../components/AppIcon.vue';
import type { EpgProgram, LiveChannel, LiveFavorite, LiveGroup, LiveRouteSpeed, LiveSourceConfig, PlayerTrack } from '@free-new-desk/contracts';
import { createNativeSurfaceLease, setNativeSurfaceOccluded, type NativeSurfaceLease } from '../native-surface';
import { emitPlaybackStage } from '../playback-events';
import { buildCurrentProgramIndex, buildLiveChannelIndex } from '../live-index';
import { usePageStateStore } from '../stores/page-state';
import { useSourceChanges } from '../source-changes';
import { usePlaybackSessionStore } from '../stores/playback-session';

useSourceChanges(() => loadSources());
let sourceListGeneration = 0;

const router = useRouter();
const pageState = usePageStateStore();
const playbackSession = usePlaybackSessionStore();
const systemTimeZone = Intl.DateTimeFormat().resolvedOptions().timeZone || '系统时区';
const epgTimeZone = ref(localStorage.getItem('live.epgTimeZone') || 'system');
const epgClock = ref(Date.now());
const timeZoneOptions = [
  { value: 'system', label: '系统时区' },
  { value: 'UTC', label: 'UTC' },
  { value: 'Asia/Shanghai', label: 'Asia/Shanghai' },
  { value: 'Asia/Tokyo', label: 'Asia/Tokyo' },
  { value: 'Asia/Hong_Kong', label: 'Asia/Hong_Kong' },
  { value: 'America/New_York', label: 'America/New_York' },
  { value: 'Europe/London', label: 'Europe/London' },
];

function timeZoneLabel(value: string) {
  if (value === 'system') return systemTimeZone;
  try {
    const probe = new Intl.DateTimeFormat('en-US', { timeZone: value, timeZoneName: 'shortOffset' })
      .formatToParts(new Date())
      .find((part) => part.type === 'timeZoneName');
    return `${value}${probe ? `（${probe.value}）` : ''}`;
  } catch {
    return systemTimeZone;
  }
}

function zoneTime(value: string | number | Date, options: Intl.DateTimeFormatOptions) {
  const date = new Date(value);
  if (!Number.isFinite(date.getTime())) return '--:--';
  try {
    return date.toLocaleTimeString([], { ...options, ...(epgTimeZone.value === 'system' ? {} : { timeZone: epgTimeZone.value }) });
  } catch {
    return date.toLocaleTimeString([], options);
  }
}

function setTimeZone(event: Event) {
  epgTimeZone.value = (event.target as HTMLSelectElement).value;
  localStorage.setItem('live.epgTimeZone', epgTimeZone.value);
}

const subtitleTracks = ref<PlayerTrack[]>([]);
const switchReasons = ref<string[]>([]);
const channelInput = ref('');
const channelQuery = ref('');
const channelSort = ref<'default' | 'name' | 'number' | 'custom'>('default');
const customOrder = ref<string[]>([]);
const listScrollTop = ref(0);
const visibleLimit = ref(200);
const autoSpeed = ref(false);
const previewMuted = ref(false);
const previewFullscreen = ref(false);
const programDetail = ref<EpgProgram | null>(null);
const sources = ref<LiveSourceConfig[]>([]);
const sourceId = ref('');
const groups = ref<LiveGroup[]>([]);
const groupName = ref('');
const selected = ref<LiveChannel | null>(null);
const epg = ref<EpgProgram[]>([]);
const allEpg = ref<EpgProgram[]>([]);
const favorites = ref<LiveFavorite[]>([]);
const speeds = ref<LiveRouteSpeed[]>([]);
const showFavorites = ref(false);
const loading = ref(false);
const speedLoading = ref(false);
const error = ref('');
const playStatus = ref('');
const fallbackEnabled = ref(true);
const previewSurface = ref<HTMLElement | null>(null);
const previewActive = ref(false);
const activeRoute = ref<number | null>(null);
const manualRoute = ref<number | null>(null);
const epgUpdatedAt = ref('');
let monitorInFlight = false;
let previewRaf = 0;
let previewLease: NativeSurfaceLease | undefined;
let liveSearchTimer: ReturnType<typeof setTimeout> | undefined;
let liveMonitorTimer: ReturnType<typeof setInterval> | undefined;
let speedTimer: ReturnType<typeof setInterval> | undefined;
let epgClockTimer: ReturnType<typeof setInterval> | undefined;
let removeRouteChanged: (() => void) | undefined;
let removeFullscreenChanged: (() => void) | undefined;
let selectionGeneration = 0;
let sourceLoadGeneration = 0;

const enabledSources = computed(() => sources.value.filter((item) => item.enabled));
const currentSource = computed(() => sources.value.find((item) => item.id === sourceId.value));
const favoriteKeys = computed(() => new Set(favorites.value.map((item) => item.liveSourceId + '\u0000' + item.channelId)));
const allChannels = computed(() => groups.value.find((group) => group.name === groupName.value)?.channels ?? groups.value.flatMap((group) => group.channels));
const customOrderIndex = computed(() => new Map(customOrder.value.map((id, index) => [id, index])));
const favoriteCountInSource = computed(() => allChannels.value.filter((ch) => favoriteKeys.value.has(sourceId.value + '\u0000' + ch.id)).length);
const filteredChannels = computed(() => {
  const term = channelQuery.value.trim().toLowerCase();
  let values = (showFavorites.value ? allChannels.value.filter((channel) => favoriteKeys.value.has(sourceId.value + '\u0000' + channel.id)) : allChannels.value).filter(
    (channel) => !term || channel.name.toLowerCase().includes(term) || channel.group.toLowerCase().includes(term),
  );
  if (channelSort.value === 'name') values = [...values].sort((a, b) => a.name.localeCompare(b.name));
  if (channelSort.value === 'number')
    values = [...values].sort((a, b) => (Number(a.id.match(/\d+/)?.[0]) || 999999) - (Number(b.id.match(/\d+/)?.[0]) || 999999));
  if (channelSort.value === 'custom') values = [...values].sort((a, b) => (customOrderIndex.value.get(a.id) ?? 999999) - (customOrderIndex.value.get(b.id) ?? 999999));
  return values;
});
const channels = computed(() => filteredChannels.value.slice(0, visibleLimit.value));

const channelList = ref<HTMLElement | null>(null);
const listHeight = ref(520);
const channelHeight = computed(() => Math.round(72 * Math.max(1, Number(appearance.value['ui.fontScale']))));
const virtualStart = computed(() => Math.max(0, Math.floor(listScrollTop.value / channelHeight.value) - 4));
const virtualChannels = computed(() => channels.value.slice(virtualStart.value, virtualStart.value + Math.ceil(listHeight.value / channelHeight.value) + 8));
const virtualTop = computed(() => virtualStart.value * channelHeight.value);
const virtualBottom = computed(() => Math.max(0, channels.value.length - virtualStart.value - virtualChannels.value.length) * channelHeight.value);

watch(channelList, (element, _previous, cleanup) => {
  if (!element) return;
  listHeight.value = element.clientHeight;
  const observer = new ResizeObserver(() => {
    listHeight.value = element.clientHeight;
  });
  observer.observe(element);
  cleanup(() => observer.disconnect());
});

watch(channelHeight, (height, previous) => {
  const top = (listScrollTop.value / previous) * height;
  listScrollTop.value = top;
  void nextTick(() => {
    if (channelList.value) channelList.value.scrollTop = top;
  });
});

const reservationDraft = ref<EpgProgram | null>(null);
watch([programDetail, reservationDraft], ([program, reservation]) => {
  setNativeSurfaceOccluded('live-dialog', Boolean(program || reservation));
});
onBeforeUnmount(() => setNativeSurfaceOccluded('live-dialog', false));

const routeCount = (channel: LiveChannel) => new Set([channel.url, ...(channel.urls ?? [])]).size;
const isFavorite = (channel: LiveChannel) => favoriteKeys.value.has(sourceId.value + '\u0000' + channel.id);
const nowProgram = computed(() => {
  const now = epgClock.value;
  return epg.value.find((item) => new Date(item.start).getTime() <= now && new Date(item.stop).getTime() > now) ?? epg.value[0];
});
const nowProgramPercent = computed(() => {
  const p = nowProgram.value;
  if (!p) return 0;
  const start = Date.parse(p.start);
  const stop = Date.parse(p.stop);
  if (!Number.isFinite(start) || !Number.isFinite(stop) || stop <= start) return 0;
  return Math.min(100, Math.max(0, ((epgClock.value - start) / (stop - start)) * 100));
});
const upcoming = computed(() => {
  const current = nowProgram.value;
  return epg.value.filter((item) => item !== current).slice(0, 10);
});
const rankedSpeeds = computed(() =>
  [...speeds.value].sort(
    (a, b) => Number(!a.ok) - Number(!b.ok) || (a.latencyMs || Number.MAX_SAFE_INTEGER) - (b.latencyMs || Number.MAX_SAFE_INTEGER) || (b.kbps || 0) - (a.kbps || 0) || a.index - b.index,
  ),
);
const epgState = computed(() => (!currentSource.value?.epg ? '未配置 EPG' : epgUpdatedAt.value ? 'EPG 已更新' : 'EPG 已配置'));

interface TimelineSegment {
  program: EpgProgram;
  left: number;
  width: number;
  past: boolean;
  current: boolean;
}
const epgTimeline = computed(() => {
  const programs = epg.value;
  if (!programs.length) return { segments: [] as TimelineSegment[], nowLeft: -1, windowStart: 0, windowEnd: 0 };
  const now = epgClock.value;
  const windowStart = now - 30 * 60 * 1000;
  const windowEnd = now + 150 * 60 * 1000;
  const span = windowEnd - windowStart;
  const clamp = (value: number) => Math.min(100, Math.max(0, value));
  const segments: TimelineSegment[] = [];
  for (const program of programs) {
    const start = Date.parse(program.start);
    const stop = Date.parse(program.stop);
    if (!Number.isFinite(start) || !Number.isFinite(stop) || stop <= start || stop <= windowStart || start >= windowEnd) continue;
    const left = clamp(((start - windowStart) / span) * 100);
    const right = clamp(((stop - windowStart) / span) * 100);
    segments.push({ program, left, width: Math.max(2, right - left), past: stop <= now, current: start <= now && stop > now });
  }
  return { segments, nowLeft: clamp(((now - windowStart) / span) * 100), windowStart, windowEnd };
});

function channelProgressPercent(channel: LiveChannel): number {
  const program = channelProgram(channel);
  if (!program) return 0;
  const start = Date.parse(program.start);
  const stop = Date.parse(program.stop);
  if (!Number.isFinite(start) || !Number.isFinite(stop) || stop <= start) return 0;
  return Math.min(100, Math.max(0, ((epgClock.value - start) / (stop - start)) * 100));
}

function speedBarPercent(route: LiveRouteSpeed): number {
  const best = Math.max(...speeds.value.map((item) => item.kbps ?? 0), 1);
  return Math.round(((route.kbps ?? 0) / best) * 100);
}

const liveChannelIndex = computed(() => buildLiveChannelIndex(groups.value));
const channelsById = computed(() => liveChannelIndex.value.byId);
const currentProgramByChannelKey = computed(() => buildCurrentProgramIndex(allEpg.value, epgClock.value));

interface LiveSession {
  groupName?: string;
  channelId?: string;
  routeIndex?: number | null;
  channelSort?: typeof channelSort.value;
  showFavorites?: boolean;
}
interface LivePageSnapshot {
  sources: LiveSourceConfig[];
  sourceId: string;
  groups: LiveGroup[];
  groupName: string;
  selected: LiveChannel | null;
  epg: EpgProgram[];
  allEpg: EpgProgram[];
  favorites: LiveFavorite[];
  speeds: LiveRouteSpeed[];
  showFavorites: boolean;
  activeRoute: number | null;
  epgUpdatedAt: string;
  channelSort: 'default' | 'name' | 'number' | 'custom';
  customOrder: string[];
}

function liveSessionKey(id = sourceId.value) {
  return `live.session.${id}`;
}
function readLiveSession(id: string): LiveSession {
  try {
    const value = JSON.parse(localStorage.getItem(liveSessionKey(id)) ?? '{}') as LiveSession;
    return value && typeof value === 'object' ? value : {};
  } catch {
    return {};
  }
}
function saveLiveSession(extra: Partial<LiveSession> = {}) {
  if (!sourceId.value) return;
  const channelId = extra.channelId ?? selected.value?.id ?? '';
  const routeIndex = extra.routeIndex ?? activeRoute.value;
  localStorage.setItem('live.sourceId', sourceId.value);
  localStorage.setItem(
    liveSessionKey(),
    JSON.stringify({ groupName: groupName.value, channelId, routeIndex, channelSort: channelSort.value, showFavorites: showFavorites.value, ...extra }),
  );
  if (channelId) {
    const value = {
      kind: 'live' as const,
      sourceId: sourceId.value,
      channelId,
      routeIndex: routeIndex ?? null,
      routeCount: selected.value ? routeCount(selected.value) : 0,
      lastReason: 'live-state',
    };
    if (playbackSession.state.kind !== 'live' || playbackSession.state.sourceId !== sourceId.value || playbackSession.state.channelId !== channelId) playbackSession.begin(value);
    else playbackSession.update(value);
  }
}

function updateLiveView() {
  visibleLimit.value = 200;
  listScrollTop.value = 0;
  saveLiveSession();
}
function scheduleChannelSearch() {
  if (liveSearchTimer) clearTimeout(liveSearchTimer);
  liveSearchTimer = setTimeout(() => {
    channelQuery.value = channelInput.value;
    listScrollTop.value = 0;
  }, 200);
}
function onChannelScroll(event: Event) {
  listScrollTop.value = (event.currentTarget as HTMLElement).scrollTop;
}
const draggedChannel = ref('');
function startChannelDrag(channel: LiveChannel) {
  if (channelSort.value === 'custom') draggedChannel.value = channel.id;
}
function dropChannel(channel: LiveChannel) {
  if (channelSort.value !== 'custom' || !draggedChannel.value || draggedChannel.value === channel.id) return;
  const known = new Set(customOrder.value);
  const ids = [...customOrder.value, ...allChannels.value.map((item) => item.id).filter((id) => !known.has(id))];
  const from = ids.indexOf(draggedChannel.value);
  const to = ids.indexOf(channel.id);
  if (from >= 0 && to >= 0) {
    ids.splice(from, 1);
    ids.splice(to, 0, draggedChannel.value);
    customOrder.value = ids;
    localStorage.setItem('live.channelOrder.' + sourceId.value, JSON.stringify(ids));
  }
  draggedChannel.value = '';
}

function channelProgram(channel: LiveChannel): EpgProgram | undefined {
  for (const key of [channel.tvgId, channel.id, channel.name]) {
    if (!key) continue;
    const program = currentProgramByChannelKey.value.get(key);
    if (program) return program;
  }
  return undefined;
}
function programTime(program: EpgProgram | undefined) {
  return program ? `${zoneTime(program.start, { hour: '2-digit', minute: '2-digit' })}–${zoneTime(program.stop, { hour: '2-digit', minute: '2-digit' })}` : '';
}
async function loadFavorites() {
  favorites.value = await window.desktop.live.favorites();
}

async function loadSources() {
  const generation = ++sourceListGeneration;
  try {
    const values = await window.desktop.live.listSources();
    if (generation !== sourceListGeneration) return;
    const previous = sources.value.find((item) => item.id === sourceId.value);
    sources.value = values;
    const saved = localStorage.getItem('live.sourceId') ?? '';
    if (!enabledSources.value.some((item) => item.id === sourceId.value))
      sourceId.value = enabledSources.value.some((item) => item.id === saved) ? saved : enabledSources.value[0]?.id ?? '';
    const current = sources.value.find((item) => item.id === sourceId.value);
    if (JSON.stringify(previous) !== JSON.stringify(current)) {
      if (sourceId.value) await loadChannels(false);
      else {
        sourceLoadGeneration++;
        selectionGeneration++;
        groups.value = [];
        selected.value = null;
        epg.value = [];
        allEpg.value = [];
        loading.value = false;
        previewActive.value = false;
        await syncPreview(false);
      }
    }
    if (generation === sourceListGeneration) await loadFavorites();
  } catch (value) {
    if (generation === sourceListGeneration) error.value = value instanceof Error ? value.message : String(value);
  }
}

async function loadEpgOverview(expectedSourceId = sourceId.value, generation = sourceLoadGeneration) {
  if (!expectedSourceId) return;
  const [programsResult, settingsResult] = await Promise.allSettled([window.desktop.epg.list(expectedSourceId), window.desktop.settings.list()]);
  if (generation !== sourceLoadGeneration || sourceId.value !== expectedSourceId) return;
  allEpg.value = programsResult.status === 'fulfilled' ? programsResult.value : [];
  if (settingsResult.status === 'fulfilled') {
    const value = settingsResult.value['epg.lastRefresh.' + expectedSourceId];
    epgUpdatedAt.value = value ? new Date(value).toLocaleString() : '';
  }
}

async function loadChannels(force = false) {
  const expectedSourceId = sourceId.value;
  if (!expectedSourceId) return;
  const generation = ++sourceLoadGeneration;
  ++selectionGeneration;
  localStorage.setItem('live.sourceId', expectedSourceId);
  const saved = readLiveSession(expectedSourceId);
  try {
    const value = JSON.parse(localStorage.getItem('live.channelOrder.' + expectedSourceId) ?? '[]') as unknown;
    customOrder.value = Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string') : [];
  } catch {
    customOrder.value = [];
  }
  loading.value = true;
  error.value = '';
  selected.value = null;
  epg.value = [];
  allEpg.value = [];
  speeds.value = [];
  visibleLimit.value = 200;
  try {
    const nextGroups = await window.desktop.live.channels(expectedSourceId, force);
    if (generation !== sourceLoadGeneration || sourceId.value !== expectedSourceId) return;
    groups.value = nextGroups;
    groupName.value = groups.value.some((item) => item.name === saved.groupName) ? saved.groupName! : groups.value[0]?.name ?? '';
    channelSort.value = saved.channelSort ?? 'default';
    showFavorites.value = Boolean(saved.showFavorites);
    await loadEpgOverview(expectedSourceId, generation);
    if (generation !== sourceLoadGeneration || sourceId.value !== expectedSourceId) return;
    const restored = saved.channelId ? liveChannelIndex.value.byId.get(saved.channelId) : undefined;
    if (restored) await choose(restored, false);
    else if (allChannels.value[0]) await choose(allChannels.value[0], false);
    if (generation !== sourceLoadGeneration || sourceId.value !== expectedSourceId) return;
    activeRoute.value = saved.routeIndex ?? null;
    saveLiveSession();
  } catch (value) {
    if (generation !== sourceLoadGeneration || sourceId.value !== expectedSourceId) return;
    error.value = value instanceof Error ? value.message : String(value);
    groups.value = [];
  } finally {
    if (generation === sourceLoadGeneration && sourceId.value === expectedSourceId) loading.value = false;
  }
}

async function changeLiveSource() {
  manualRoute.value = null;
  await loadChannels(false);
}
async function refreshPlaylist() {
  await loadChannels(true);
}

async function choose(channel: LiveChannel, persist = true) {
  const generation = ++selectionGeneration;
  const expectedSourceId = sourceId.value;
  selected.value = channel;
  error.value = '';
  playStatus.value = '';
  speeds.value = [];
  manualRoute.value = null;
  if (!previewActive.value) activeRoute.value = null;
  if (persist) saveLiveSession({ channelId: channel.id });
  const ids = new Set([channel.tvgId, channel.id, channel.name].filter((item): item is string => Boolean(item)));
  const local = allEpg.value.filter((item) => ids.has(item.channelId));
  if (local.length) {
    if (generation === selectionGeneration && sourceId.value === expectedSourceId && selected.value?.id === channel.id) epg.value = local;
    return;
  }
  try {
    const value = await window.desktop.epg.list(expectedSourceId, channel.tvgId ?? channel.name);
    if (generation !== selectionGeneration || sourceId.value !== expectedSourceId || selected.value?.id !== channel.id) return;
    epg.value = value;
  } catch (value) {
    if (generation !== selectionGeneration || sourceId.value !== expectedSourceId || selected.value?.id !== channel.id) return;
    error.value = value instanceof Error ? value.message : String(value);
  }
}

watch(previewSurface, (element, _previous, cleanup) => {
  if (!element) return;
  const observer = new ResizeObserver(() => {
    if (previewActive.value) schedulePreview();
  });
  observer.observe(element);
  const content = document.querySelector('.content');
  if (content) observer.observe(content);
  cleanup(() => observer.disconnect());
});

async function syncPreview(visible = true) {
  const element = previewSurface.value;
  if (!visible) {
    if (previewLease) {
      await previewLease.release();
      previewLease = undefined;
    }
    return;
  }
  if (!element) return;
  const rect = element.getBoundingClientRect();
  if (rect.width < 4 || rect.height < 4) return;
  previewLease ??= createNativeSurfaceLease('live-preview');
  try {
    await previewLease.sync(
      { x: Math.round(rect.left + 1), y: Math.round(rect.top + 1), width: Math.max(1, Math.round(rect.width - 2)), height: Math.max(1, Math.round(rect.height - 2)) },
      true,
    );
  } catch (value) {
    error.value = value instanceof Error ? value.message : String(value);
  }
}

function schedulePreview() {
  if (!previewActive.value || previewRaf) return;
  previewRaf = requestAnimationFrame(() => {
    previewRaf = 0;
    void syncPreview(true);
  });
}

async function play(channel: LiveChannel, routeIndex?: number, openPlayerAfter = false) {
  error.value = '';
  if (routeIndex !== undefined) manualRoute.value = routeIndex;
  else manualRoute.value = null;
  playStatus.value = routeIndex === undefined ? '正在评估并连接最优线路…' : '正在连接指定线路…';
  const pendingPlayback = window.desktop.live.play({
    sourceId: sourceId.value,
    channelId: channel.id,
    ...(routeIndex === undefined ? {} : { routeIndex }),
    allowFallback: fallbackEnabled.value,
  });
  void pendingPlayback.catch(() => undefined);
  if (openPlayerAfter) {
    previewActive.value = false;
    await router.push('/player');
    emitPlaybackStage('connecting', `正在连接直播频道「${channel.name}」…`);
  } else {
    previewActive.value = true;
    await nextTick();
    await syncPreview(true);
  }
  try {
    const result = await pendingPlayback;
    if (!result.ok) throw new Error(result.detail ?? '播放失败');
    activeRoute.value = result.routeIndex;
    saveLiveSession({ channelId: channel.id, routeIndex: result.routeIndex });
    switchReasons.value = (result.attempts ?? []).filter((item) => !item.ok).map((item) => `线路 ${item.index + 1} 失败：${item.detail ?? '未知原因'}`);
    playStatus.value = '线路 ' + (result.routeIndex + 1) + '/' + result.routeCount + ' 已连接' + (switchReasons.value.length ? `（回退 ${switchReasons.value.length} 次后接入）` : '');
    if (openPlayerAfter) {
      emitPlaybackStage('playing', `直播频道「${channel.name}」已连接`);
      return;
    }
    schedulePreview();
  } catch (value) {
    const message = value instanceof Error ? value.message : String(value);
    if (message.includes('PLAYBACK_SUPERSEDED')) return;
    playStatus.value = '';
    error.value = message;
    if (!openPlayerAfter) {
      previewActive.value = false;
      await syncPreview(false);
    } else emitPlaybackStage('failed', '直播播放失败', message);
  }
}

async function openPlayer() {
  if (!selected.value) return;
  const channel = selected.value;
  emitPlaybackStage('connecting', `正在连接直播频道「${channel.name}」…`);
  void window.desktop.live
    .play({
      sourceId: sourceId.value,
      channelId: channel.id,
      ...(manualRoute.value === null ? {} : { routeIndex: manualRoute.value }),
      allowFallback: fallbackEnabled.value,
    })
    .then((result) => {
      if (!result.ok) throw new Error(result.detail ?? '播放失败');
      activeRoute.value = result.routeIndex;
      saveLiveSession({ channelId: channel.id, routeIndex: result.routeIndex });
      emitPlaybackStage('playing', `直播频道「${channel.name}」已连接`);
    })
    .catch((value) => {
      const message = value instanceof Error ? value.message : String(value);
      if (message.includes('PLAYBACK_SUPERSEDED')) return;
      emitPlaybackStage('failed', '直播播放失败', message);
    });
  const navigationStarted = performance.now();
  previewActive.value = false;
  await router.push('/player');
  const navigationMs = performance.now() - navigationStarted;
  void window.desktop.diagnostics.recordPerformance('playbackNavigationMs', navigationMs).catch(() => false);
  if (window.desktop.app.isUiSmoke() && navigationMs > 150) throw new Error(`Playback navigation exceeded 150ms budget: ${navigationMs.toFixed(1)}ms`);
}

async function testSpeed(channel: LiveChannel) {
  speedLoading.value = true;
  error.value = '';
  try {
    speeds.value = await window.desktop.live.speedTest(sourceId.value, channel.id);
  } catch (value) {
    error.value = value instanceof Error ? value.message : String(value);
  } finally {
    speedLoading.value = false;
  }
}

async function toggleFavorite(channel: LiveChannel) {
  await window.desktop.live.toggleFavorite(sourceId.value, channel.id);
  await loadFavorites();
}

async function refreshEpg() {
  const expectedSourceId = sourceId.value;
  if (!expectedSourceId) return;
  error.value = '';
  try {
    await window.desktop.epg.refresh(expectedSourceId);
    if (sourceId.value !== expectedSourceId) return;
    epgClock.value = Date.now();
    await loadEpgOverview(expectedSourceId, sourceLoadGeneration);
    const channel = selected.value;
    if (channel && sourceId.value === expectedSourceId) await choose(channel);
  } catch (value) {
    if (sourceId.value === expectedSourceId) error.value = value instanceof Error ? value.message : String(value);
  }
}

function openReservation(program: EpgProgram) {
  reservationDraft.value = program;
}
async function confirmReservation() {
  const program = reservationDraft.value;
  if (!program || !selected.value) return;
  await window.desktop.reservation.save({
    liveSourceId: sourceId.value,
    channelId: selected.value.tvgId ?? selected.value.id,
    channelName: selected.value.name,
    programTitle: program.title,
    start: program.start,
  });
  reservationDraft.value = null;
}

async function controlPreview(command: Parameters<typeof window.desktop.playback.control>[0]) {
  const session = playbackSession.state;
  if (session.kind !== 'live' || session.sourceId !== sourceId.value || session.channelId !== selected.value?.id)
    return { ok: false, detail: '[PLAYBACK_SUPERSEDED] 当前预览不再拥有播放器' };
  return window.desktop.playback.control({ ...command, requestId: session.requestId });
}
async function togglePreviewMute() {
  const next = !previewMuted.value;
  const result = await controlPreview({ command: 'mute', value: next });
  if (result.ok) previewMuted.value = next;
}
async function togglePreviewFullscreen() {
  const next = !previewFullscreen.value;
  const result = await controlPreview({ command: 'fullscreen', value: next });
  if (result.ok) {
    previewFullscreen.value = next;
    playbackSession.update({ fullscreen: next });
  }
}

async function monitorLive() {
  if (monitorInFlight || !previewActive.value || !selected.value) return;
  const channel = selected.value;
  const expectedSourceId = sourceId.value;
  const expectedGeneration = selectionGeneration;
  monitorInFlight = true;
  try {
    const [statsResult, tracksResult] = await Promise.allSettled([window.desktop.playback.query('stats'), window.desktop.playback.query('tracks')]);
    if (!previewActive.value || sourceId.value !== expectedSourceId || selectionGeneration !== expectedGeneration || selected.value?.id !== channel.id) return;
    if (tracksResult.status === 'fulfilled') subtitleTracks.value = tracksResult.value.filter((track) => track.type === 'sub');
    if (statsResult.status === 'fulfilled' && statsResult.value.sampleFresh === true) {
      previewFullscreen.value = Boolean(statsResult.value.fullscreen);
      if (statsResult.value.samplePositionStable === false) playStatus.value = '正在定位播放位置，等待稳定样本…';
    }
  } finally {
    monitorInFlight = false;
  }
}

async function selectSubtitleTrack(event: Event) {
  await controlPreview({ command: 'subtitle-track', value: (event.target as HTMLSelectElement).value });
}
function configureAutoSpeed() {
  if (speedTimer) clearInterval(speedTimer);
  speedTimer = undefined;
  if (autoSpeed.value)
    speedTimer = setInterval(() => {
      if (selected.value) void testSpeed(selected.value);
    }, 60_000);
}
function toggleFallback() {
  fallbackEnabled.value = !fallbackEnabled.value;
}
function toggleAutoSpeed() {
  autoSpeed.value = !autoSpeed.value;
  configureAutoSpeed();
}
function dialogEscape(event: KeyboardEvent) {
  if (event.defaultPrevented || event.key !== 'Escape') return;
  if (previewFullscreen.value) {
    event.preventDefault();
    void controlPreview({ command: 'fullscreen', value: false });
    return;
  }
  programDetail.value = null;
  reservationDraft.value = null;
}
function onViewport() {
  schedulePreview();
}

let disposed = false;
onMounted(async () => {
  window.addEventListener('resize', onViewport);
  window.addEventListener('scroll', onViewport, true);
  window.addEventListener('keydown', dialogEscape);
  epgClockTimer = setInterval(() => {
    epgClock.value = Date.now();
  }, 30_000);
  removeFullscreenChanged = window.desktop.playback.onFullscreenChanged((value) => {
    previewFullscreen.value = value;
    if (!value && previewActive.value) void nextTick().then(() => schedulePreview());
  });
  removeRouteChanged = window.desktop.live.onRouteChanged((value) => {
    if (value.sourceId !== sourceId.value) return;
    activeRoute.value = value.routeIndex;
    const channel = channelsById.value.get(value.channelId);
    if (channel && selected.value?.id !== channel.id) void choose(channel, true);
    saveLiveSession({ channelId: value.channelId, routeIndex: value.routeIndex });
    if (value.reason === 'auto-switch') playStatus.value = `检测到卡顿，已自动切换至线路 ${value.routeIndex + 1}/${value.routeCount}`;
    else if (value.reason === 'auto-reconnect') playStatus.value = `线路 ${value.routeIndex + 1}/${value.routeCount} 已自动重连`;
    else if (value.reason === 'channel-switch') playStatus.value = `已切换频道 · 线路 ${value.routeIndex + 1}/${value.routeCount}`;
  });
  try {
    fallbackEnabled.value = (await window.desktop.settings.list())['live.autoFallback'] !== 'false';
  } catch {
    /* keep default */
  }
  if (disposed) return;
  const cached = pageState.read<LivePageSnapshot>('live');
  if (cached) {
    const v = cached.value;
    sources.value = v.sources;
    sourceId.value = v.sourceId;
    groups.value = v.groups;
    groupName.value = v.groupName;
    selected.value = v.selected;
    epg.value = v.epg;
    allEpg.value = v.allEpg;
    favorites.value = v.favorites;
    speeds.value = v.speeds;
    showFavorites.value = v.showFavorites;
    activeRoute.value = v.activeRoute;
    epgUpdatedAt.value = v.epgUpdatedAt;
    channelSort.value = v.channelSort;
    customOrder.value = v.customOrder;
    previewActive.value = false;
    void loadSources();
  } else void loadSources();
  liveMonitorTimer = setInterval(() => {
    void monitorLive();
  }, 5000);
});

onBeforeRouteLeave(async () => {
  const started = performance.now();
  previewActive.value = false;
  ++selectionGeneration;
  ++sourceLoadGeneration;
  await syncPreview(false);
  const elapsed = performance.now() - started;
  void window.desktop.diagnostics.recordPerformance('surfaceHideMs', elapsed).catch(() => false);
  if (window.desktop.app.isUiSmoke() && elapsed > 200) throw new Error(`Live native surface hide exceeded 200ms: ${elapsed.toFixed(1)}ms`);
});

onBeforeUnmount(() => {
  disposed = true;
  sourceListGeneration++;
  ++selectionGeneration;
  ++sourceLoadGeneration;
  pageState.save<LivePageSnapshot>('live', {
    sources: [...sources.value],
    sourceId: sourceId.value,
    groups: [...groups.value],
    groupName: groupName.value,
    selected: selected.value,
    epg: [...epg.value],
    allEpg: [...allEpg.value],
    favorites: [...favorites.value],
    speeds: [...speeds.value],
    showFavorites: showFavorites.value,
    activeRoute: activeRoute.value,
    epgUpdatedAt: epgUpdatedAt.value,
    channelSort: channelSort.value,
    customOrder: [...customOrder.value],
  });
  window.removeEventListener('resize', onViewport);
  window.removeEventListener('scroll', onViewport, true);
  window.removeEventListener('keydown', dialogEscape);
  removeRouteChanged?.();
  removeFullscreenChanged?.();
  if (previewRaf) cancelAnimationFrame(previewRaf);
  if (liveSearchTimer) clearTimeout(liveSearchTimer);
  if (speedTimer) clearInterval(speedTimer);
  if (epgClockTimer) clearInterval(epgClockTimer);
  if (liveMonitorTimer) clearInterval(liveMonitorTimer);
  void syncPreview(false);
});
</script>

<template>
  <section class="page live-page">
    <!-- 恢复精炼顶栏 -->
    <header class="lv-head">
      <div>
        <h1>直播</h1>
        <p>浏览直播频道目录，支持页内预览、多线路测速与 EPG 节目预约。</p>
      </div>
      <div class="lv-head-actions">
        <select v-model="sourceId" class="lv-input lv-source-select" aria-label="选择直播源" @change="changeLiveSource">
          <option disabled value="">选择直播源</option>
          <option v-for="source in enabledSources" :key="source.id" :value="source.id">{{ source.name }}</option>
        </select>
        <button class="lv-btn lv-btn-sm" :disabled="loading || !sourceId" @click="refreshPlaylist">
          <AppIcon name="action-refresh" :size="14" />刷新列表
        </button>
        <button class="lv-btn lv-btn-sm" :disabled="!sourceId" @click="refreshEpg">刷新 EPG</button>
        <label class="lv-switch-wrap" @click.prevent="toggleFallback">
          <button type="button" class="lv-switch" :class="{ on: fallbackEnabled }" :aria-pressed="fallbackEnabled" aria-label="断流自动换线"><i /></button>
          <span>断流自动换线</span>
        </label>
        <RouterLink class="lv-btn lv-btn-primary lv-btn-sm" to="/sources">管理来源</RouterLink>
      </div>
    </header>

    <p v-if="error" class="error-banner">{{ error }}</p>
    <p v-if="playStatus" class="lv-status-bar">{{ playStatus }}</p>

    <div v-if="!sourceId" class="lv-card lv-empty">
      <h3>没有已启用直播源</h3>
      <p>在「来源」页直接导入 M3U / M3U8 / TXT / JSON 文件或网络播放列表。</p>
      <RouterLink class="lv-btn lv-btn-primary" to="/sources">前往来源管理</RouterLink>
    </div>
    <div v-else-if="loading" class="lv-card lv-empty">正在加载直播列表…</div>

    <!-- 黄金三段控制台：左频道树 / 中预览+测速 / 右EPG -->
    <div v-else class="lv-console">
      <!-- 左栏：频道树 -->
      <aside class="lv-card lv-channel-pane">
        <div class="lv-pane-top">
          <div class="lv-pane-row">
            <div class="lv-segmented">
              <button :class="{ active: !showFavorites }" @click="showFavorites = false; updateLiveView()">全部 {{ allChannels.length }}</button>
              <button :class="{ active: showFavorites }" @click="showFavorites = true; updateLiveView()">收藏 {{ favoriteCountInSource }}</button>
            </div>
            <select v-model="groupName" class="lv-input lv-input-xs" aria-label="频道分组" @change="updateLiveView">
              <option v-for="group in groups" :key="group.name" :value="group.name">{{ group.name }}</option>
            </select>
          </div>
          <div class="lv-pane-row">
            <div class="lv-search-wrap">
              <AppIcon name="nav-search" :size="13" />
              <input v-model="channelInput" maxlength="100" placeholder="搜索频道…" aria-label="搜索直播频道" data-search-input @input="scheduleChannelSearch" />
            </div>
            <select v-model="channelSort" class="lv-input lv-input-xs" aria-label="频道排序" @change="updateLiveView">
              <option value="default">默认</option>
              <option value="name">名称</option>
              <option value="number">编号</option>
              <option value="custom">自定义</option>
            </select>
          </div>
        </div>

        <div
          ref="channelList"
          class="lv-channel-list virtual-channel-list"
          :style="{ '--live-channel-row-height': channelHeight + 'px' }"
          @scroll="onChannelScroll"
        >
          <div :style="{ height: virtualTop + 'px' }" />
          <div
            v-for="channel in virtualChannels"
            :key="channel.id"
            class="lv-channel-row"
            :class="{ active: selected?.id === channel.id }"
            role="button"
            tabindex="0"
            :draggable="channelSort === 'custom'"
            @dragstart="startChannelDrag(channel)"
            @dragover.prevent
            @drop="dropChannel(channel)"
            @click="choose(channel)"
            @dblclick="play(channel)"
            @keydown.enter="play(channel)"
          >
            <div class="lv-ch-logo">
              <img v-if="channel.logo" :src="channel.logo" :alt="channel.name + ' 台标'" loading="lazy" decoding="async" />
              <span v-else>{{ channel.name.slice(0, 2) }}</span>
            </div>
            <div class="lv-ch-copy">
              <strong>{{ channel.name }}</strong>
              <small v-if="channelProgram(channel)">{{ programTime(channelProgram(channel)) }} {{ channelProgram(channel)?.title }}</small>
              <small v-else>{{ channel.group }}</small>
              <div v-if="channelProgram(channel)" class="lv-ch-prog"><i :style="{ width: channelProgressPercent(channel) + '%' }" /></div>
            </div>
            <div class="lv-ch-right">
              <button class="lv-fav-btn" :class="{ on: isFavorite(channel) }" :aria-label="isFavorite(channel) ? '取消收藏' : '收藏频道'" @click.stop="toggleFavorite(channel)">
                <AppIcon :name="isFavorite(channel) ? 'nav-star-filled' : 'nav-star'" :size="13" />
              </button>
              <small class="tnum">{{ routeCount(channel) }}线</small>
            </div>
          </div>
          <div :style="{ height: virtualBottom + 'px' }" />
          <button v-if="channels.length < filteredChannels.length" class="lv-more-btn" @click="visibleLimit += 200">加载更多频道</button>
          <div v-if="channels.length === 0" class="lv-empty compact">当前没有匹配频道。</div>
        </div>
      </aside>

      <!-- 中栏：预览画布 + 直达多线路测速卡 -->
      <section class="lv-center">
        <article class="lv-card lv-stage-card">
          <div class="lv-stage-head">
            <div class="lv-stage-title">
              <h2>{{ selected?.name || '选择左侧频道开始观看' }}</h2>
              <span v-if="selected && previewActive" class="lv-badge good"><i class="lv-dot" />LIVE</span>
              <span v-if="selected" class="lv-badge tnum">{{ routeCount(selected) }} 条线路</span>
            </div>
            <div v-if="selected" class="lv-stage-actions">
              <button class="lv-btn lv-btn-sm" @click="play(selected)">页内预览</button>
              <button class="lv-btn lv-btn-primary lv-btn-sm" @click="openPlayer"><AppIcon name="nav-player" :size="14" />在播放器中打开</button>
            </div>
          </div>

          <div ref="previewSurface" class="lv-preview native-live-preview">
            <div v-if="!previewActive" class="lv-preview-empty">
              <span class="lv-live-pill">LIVE</span>
              <strong>{{ selected?.name || '未选择频道' }}</strong>
              <small>{{ selected ? '点击上方「页内预览」或双击左侧频道即可就地播放' : '请从左侧频道列表中选择一个频道' }}</small>
            </div>
          </div>

          <div v-if="selected" class="lv-preview-bar">
            <span class="lv-now-mini">
              <template v-if="nowProgram">正在播出：<b>{{ nowProgram.title }}</b></template>
              <template v-else>{{ currentSource?.name }}</template>
            </span>
            <div class="lv-preview-ctrls">
              <button class="lv-op-btn" @click="togglePreviewMute">{{ previewMuted ? '取消静音' : '静音' }}</button>
              <button class="lv-op-btn" @click="togglePreviewFullscreen">{{ previewFullscreen ? '退出全屏' : '全屏' }}</button>
              <select v-if="subtitleTracks.length" class="lv-input lv-input-xs" aria-label="直播字幕轨" @change="selectSubtitleTrack($event)">
                <option value="auto">字幕：自动</option>
                <option value="no">字幕：关闭</option>
                <option v-for="track in subtitleTracks" :key="track.id" :value="track.id">{{ track.title || track.language || track.id }}</option>
              </select>
              <button class="lv-op-btn" :class="{ active: isFavorite(selected) }" @click="toggleFavorite(selected)">
                <AppIcon :name="isFavorite(selected) ? 'nav-star-filled' : 'nav-star'" :size="12" />{{ isFavorite(selected) ? '已收藏' : '收藏' }}
              </button>
            </div>
          </div>
        </article>

        <!-- 多线路直达测速卡（单行横排不折行） -->
        <article class="lv-card lv-routes-card">
          <div class="lv-sc-head">
            <div>
              <h3>多线路直达切换<template v-if="selected">（{{ routeCount(selected) }} 条）</template></h3>
              <small>支持并发测速、断流自动换线与一键优选线路</small>
            </div>
            <div v-if="selected" class="lv-sc-actions">
              <label class="lv-switch-wrap" @click.prevent="toggleAutoSpeed">
                <button type="button" class="lv-switch" :class="{ on: autoSpeed }" :aria-pressed="autoSpeed" aria-label="每分钟自动测速"><i /></button>
                <span>每分钟测速</span>
              </label>
              <button class="lv-btn lv-btn-sm" :disabled="speedLoading" @click="testSpeed(selected)">
                {{ speedLoading ? '测速中…' : '一键测速' }}
              </button>
            </div>
          </div>

          <div class="lv-route-list">
            <div v-for="route in rankedSpeeds" :key="route.index" class="lv-route-row" :class="{ active: activeRoute === route.index }">
              <strong class="lv-route-name">线路 {{ route.index + 1 }}</strong>
              <span class="lv-badge" :class="route.ok ? (route.index === rankedSpeeds[0]?.index ? 'good' : 'accent') : 'warn'">
                {{ route.ok ? (route.index === rankedSpeeds[0]?.index ? '优选' : '稳定') : '较慢/失败' }}
              </span>
              <div class="lv-route-bar"><i :class="{ good: route.ok }" :style="{ width: (route.ok ? speedBarPercent(route) : 8) + '%' }" /></div>
              <span class="lv-route-ms tnum">{{ route.message || `${route.latencyMs}ms · ${route.kbps}kbps` }}</span>
              <button class="lv-op-btn" :class="{ active: activeRoute === route.index }" @click="selected && play(selected, route.index)">
                {{ activeRoute === route.index ? '当前线路' : '切换播放' }}
              </button>
            </div>
            <div v-if="selected && speeds.length === 0" class="lv-route-hint">
              共有 {{ routeCount(selected) }} 条可用线路；默认播放会自动择优，点击右上角「一键测速」可实时查看各线路延迟与码率。
            </div>
            <p v-if="switchReasons.length" class="lv-route-hint warn">最近切线记录：{{ switchReasons.join('；') }}</p>
          </div>
        </article>
      </section>

      <!-- 右栏：宽裕横排 EPG 节目单 -->
      <aside class="lv-card lv-epg-pane">
        <div class="lv-sc-head">
          <div>
            <h3>EPG 节目单</h3>
            <small>{{ timeZoneLabel(epgTimeZone) }} · {{ epgState }}</small>
          </div>
          <div class="lv-epg-head-right">
            <select v-model="epgTimeZone" class="lv-input lv-input-xs" aria-label="EPG 显示时区" @change="setTimeZone">
              <option v-for="option in timeZoneOptions" :key="option.value" :value="option.value">{{ option.label }}</option>
            </select>
          </div>
        </div>

        <div class="lv-epg-body">
          <div v-if="selected && nowProgram" class="lv-now-card">
            <div class="lv-now-top">
              <span class="lv-badge good"><i class="lv-dot" />正在播出</span>
              <span class="tnum">{{ zoneTime(nowProgram.start, { hour: '2-digit', minute: '2-digit' }) }} – {{ zoneTime(nowProgram.stop, { hour: '2-digit', minute: '2-digit' }) }}</span>
            </div>
            <strong>{{ nowProgram.title }}</strong>
            <div class="lv-now-prog"><i :style="{ width: nowProgramPercent + '%' }" /></div>
            <small v-if="nowProgram.description">{{ nowProgram.description }}</small>
            <div class="lv-now-actions">
              <button class="lv-ghost-btn" @click="programDetail = nowProgram">节目详情</button>
              <button class="lv-op-btn active" @click="play(selected)">页内播放</button>
            </div>
          </div>

          <div v-if="epgTimeline.segments.length" class="lv-timeline" aria-hidden="true">
            <div class="lv-tl-scale tnum">
              <span>{{ zoneTime(epgTimeline.windowStart, { hour: '2-digit', minute: '2-digit' }) }}</span>
              <span>{{ zoneTime(epgTimeline.windowStart + 90 * 60 * 1000, { hour: '2-digit', minute: '2-digit' }) }}</span>
              <span>{{ zoneTime(epgTimeline.windowEnd, { hour: '2-digit', minute: '2-digit' }) }}</span>
            </div>
            <div class="lv-tl-lane">
              <span
                v-for="seg in epgTimeline.segments"
                :key="seg.program.start + seg.program.title"
                class="lv-tl-seg"
                :class="{ past: seg.past, current: seg.current }"
                :style="{ left: seg.left + '%', width: seg.width + '%' }"
                :title="seg.program.title"
              >
                {{ seg.program.title }}
              </span>
              <i class="lv-tl-now" :style="{ left: epgTimeline.nowLeft + '%' }" />
            </div>
          </div>

          <div class="lv-program-list">
            <div v-for="program in upcoming" :key="program.start + program.title" class="lv-program-row">
              <time class="tnum">{{ zoneTime(program.start, { hour: '2-digit', minute: '2-digit' }) }}</time>
              <button class="lv-program-title" :title="program.title" @click="programDetail = program">{{ program.title }}</button>
              <button class="lv-op-btn" :disabled="!currentSource?.epg" @click="openReservation(program)">预约</button>
            </div>
            <div v-if="selected && epg.length === 0" class="lv-empty compact">暂无匹配节目单。</div>
            <div v-if="!selected" class="lv-empty compact">选择频道查看节目单</div>
          </div>
        </div>
      </aside>
    </div>

    <dialog :open="Boolean(programDetail)" class="event-dialog">
      <article v-if="programDetail">
        <h3>{{ programDetail.title }}</h3>
        <p>{{ new Date(programDetail.start).toLocaleString() }} — {{ new Date(programDetail.stop).toLocaleString() }}</p>
        <p>{{ programDetail.description || '暂无节目简介。' }}</p>
        <button class="lv-btn lv-btn-sm" @click="programDetail = null">关闭</button>
      </article>
    </dialog>

    <dialog :open="Boolean(reservationDraft)" class="reservation-dialog">
      <article v-if="reservationDraft">
        <h3>创建节目预约</h3>
        <p>{{ selected?.name }} · {{ reservationDraft.title }}</p>
        <p>{{ new Date(reservationDraft.start).toLocaleString() }}</p>
        <div class="row-actions">
          <button class="lv-btn lv-btn-primary lv-btn-sm" @click="confirmReservation">确认预约</button>
          <button class="lv-btn lv-btn-sm" @click="reservationDraft = null">取消</button>
        </div>
      </article>
    </dialog>
  </section>
</template>

<style scoped>
.live-page {
  display: flex;
  flex-direction: column;
  gap: 11px;
}
.tnum {
  font-variant-numeric: tabular-nums;
}
.lv-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  flex-wrap: wrap;
}
.lv-head h1 {
  margin: 0;
  font-size: calc(23px * var(--font-scale, 1));
  line-height: 1.2;
}
.lv-head p {
  margin: 3px 0 0;
  font-size: 12px;
  color: var(--muted);
}
.lv-head-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.lv-input {
  height: 31px;
  padding: 0 9px;
  border-radius: 7px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 12px;
}
.lv-source-select {
  width: 224px;
  max-width: 100%;
}
.lv-input-xs {
  height: 27px;
  font-size: 11.5px;
  padding: 0 7px;
  max-width: 112px;
}
.lv-btn {
  height: 31px;
  padding: 0 12px;
  border-radius: 7px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 12px;
  font-weight: 500;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 5px;
  text-decoration: none;
  white-space: nowrap;
  cursor: pointer;
}
.lv-btn-primary {
  background: var(--accent);
  border-color: var(--accent);
  color: var(--on-accent);
  font-weight: 600;
}
.lv-btn-sm {
  height: 28px;
  padding: 0 10px;
}
.lv-switch-wrap {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  color: var(--muted);
  cursor: pointer;
  user-select: none;
}
.lv-switch {
  width: 34px;
  height: 19px;
  border: 0;
  border-radius: 999px;
  padding: 2px;
  background: color-mix(in srgb, var(--muted) 36%, var(--surface-2));
  display: inline-flex;
  align-items: center;
  cursor: pointer;
}
.lv-switch i {
  display: block;
  width: 15px;
  height: 15px;
  border-radius: 50%;
  background: #fff;
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.2);
  transition: transform 0.15s ease;
}
.lv-switch.on {
  background: var(--accent);
}
.lv-switch.on i {
  transform: translateX(15px);
}
.lv-status-bar {
  margin: 0;
  padding: 7px 12px;
  border-radius: 8px;
  background: var(--accent-soft);
  color: var(--accent-strong);
  font-size: 12px;
  font-weight: 500;
}
.lv-card {
  background: var(--surface);
  border: 1px solid var(--line);
  border-radius: var(--radius-l, 12px);
  box-shadow: var(--shadow);
}
.lv-console {
  display: grid;
  grid-template-columns: 256px minmax(0, 1fr) 286px;
  gap: 12px;
  align-items: stretch;
  min-height: 620px;
}
.lv-channel-pane {
  display: flex;
  flex-direction: column;
  overflow: hidden;
  min-width: 0;
}
.lv-pane-top {
  padding: 10px;
  border-bottom: 1px solid var(--line-soft);
  display: flex;
  flex-direction: column;
  gap: 7px;
}
.lv-pane-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
}
.lv-segmented {
  display: inline-flex;
  padding: 2px;
  border-radius: 7px;
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
  gap: 2px;
}
.lv-segmented button {
  height: 24px;
  padding: 0 8px;
  border: 0;
  border-radius: 5px;
  background: transparent;
  color: var(--muted);
  font-size: 11.5px;
  font-weight: 500;
  cursor: pointer;
  white-space: nowrap;
}
.lv-segmented button.active {
  background: var(--surface);
  color: var(--accent-strong);
  font-weight: 650;
}
.lv-search-wrap {
  height: 27px;
  flex: 1;
  min-width: 0;
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 0 8px;
  border-radius: 7px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--muted);
}
.lv-search-wrap input {
  border: 0;
  background: transparent;
  outline: none;
  width: 100%;
  min-width: 0;
  font-size: 12px;
  color: var(--text);
}
.virtual-channel-list {
  flex: 1;
  height: 540px;
  overflow: auto;
  padding: 6px;
  contain: strict;
}
.lv-channel-row {
  height: var(--live-channel-row-height);
  min-height: var(--live-channel-row-height);
  padding: 7px 8px;
  border-radius: 8px;
  display: grid;
  grid-template-columns: 36px minmax(0, 1fr) 34px;
  gap: 8px;
  align-items: center;
  border: 1px solid transparent;
  cursor: pointer;
  box-sizing: border-box;
}
.lv-channel-row:hover {
  background: var(--surface-2);
}
.lv-channel-row.active {
  background: var(--accent-soft);
  border-color: color-mix(in srgb, var(--accent) 34%, transparent);
}
.lv-ch-logo {
  width: 36px;
  height: 28px;
  border-radius: 6px;
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
  display: grid;
  place-items: center;
  overflow: hidden;
  font-size: 10px;
  font-weight: 700;
  color: var(--accent-strong);
}
.lv-ch-logo img {
  width: 100%;
  height: 100%;
  object-fit: contain;
}
.lv-ch-copy {
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.lv-ch-copy strong {
  font-size: 12px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.lv-channel-row.active .lv-ch-copy strong {
  color: var(--accent-strong);
}
.lv-ch-copy small {
  font-size: 10.5px;
  color: var(--muted);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.lv-ch-prog {
  height: 2.5px;
  border-radius: 99px;
  background: var(--line-soft);
  margin-top: 2px;
  overflow: hidden;
}
.lv-ch-prog i {
  display: block;
  height: 100%;
  background: var(--accent);
}
.lv-ch-right {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 3px;
}
.lv-ch-right small {
  font-size: 10px;
  color: var(--muted);
}
.lv-fav-btn {
  border: 0;
  background: transparent;
  color: var(--muted);
  padding: 2px;
  cursor: pointer;
}
.lv-fav-btn.on {
  color: var(--warn);
}
.lv-more-btn {
  width: 100%;
  margin-top: 6px;
  padding: 6px;
  border: 1px dashed var(--line);
  border-radius: 7px;
  background: transparent;
  color: var(--accent-strong);
  font-size: 12px;
  cursor: pointer;
}
.lv-center {
  display: flex;
  flex-direction: column;
  gap: 11px;
  min-width: 0;
}
.lv-stage-card {
  padding: 12px;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.lv-stage-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}
.lv-stage-title {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}
.lv-stage-title h2 {
  margin: 0;
  font-size: 16px;
}
.lv-stage-actions {
  display: flex;
  align-items: center;
  gap: 7px;
}
.native-live-preview {
  position: relative;
  aspect-ratio: 16 / 9;
  min-height: 260px;
  border-radius: 10px;
  overflow: hidden;
  isolation: isolate;
  background: #0f1714;
  border: 1px solid var(--line-soft);
}
.lv-preview-empty {
  position: absolute;
  inset: 0;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 6px;
  color: #edf5ef;
  text-align: center;
  padding: 16px;
}
.lv-live-pill {
  padding: 2px 9px;
  border-radius: 999px;
  background: var(--accent);
  color: var(--on-accent);
  font-size: 10.5px;
  font-weight: 700;
  letter-spacing: 0.08em;
}
.lv-preview-empty small {
  color: rgba(237, 245, 239, 0.72);
  font-size: 12px;
}
.lv-preview-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}
.lv-now-mini {
  font-size: 12px;
  color: var(--muted);
}
.lv-now-mini b {
  color: var(--text);
}
.lv-preview-ctrls {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
}
.lv-routes-card {
  display: flex;
  flex-direction: column;
  flex: 1;
}
.lv-sc-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: 10px 14px;
  border-bottom: 1px solid var(--line-soft);
}
.lv-sc-head h3 {
  margin: 0;
  font-size: 13.5px;
}
.lv-sc-head small {
  display: block;
  font-size: 11px;
  color: var(--muted);
}
.lv-sc-actions {
  display: flex;
  align-items: center;
  gap: 8px;
}
.lv-route-list {
  padding: 6px 14px 10px;
  display: flex;
  flex-direction: column;
}
.lv-route-row {
  display: grid;
  grid-template-columns: 1fr auto 76px 110px auto;
  gap: 10px;
  align-items: center;
  padding: 8px 4px;
  border-bottom: 1px solid var(--line-soft);
}
.lv-route-row:last-child {
  border-bottom: 0;
}
.lv-route-row.active {
  background: color-mix(in srgb, var(--accent-soft) 55%, transparent);
  border-radius: 7px;
  padding-inline: 8px;
}
.lv-route-name {
  font-size: 12.5px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.lv-route-bar {
  height: 5px;
  border-radius: 99px;
  background: var(--line-soft);
  overflow: hidden;
}
.lv-route-bar i {
  display: block;
  height: 100%;
  background: var(--warn);
}
.lv-route-bar i.good {
  background: var(--good);
}
.lv-route-ms {
  font-size: 11.5px;
  color: var(--muted);
  text-align: right;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.lv-route-hint {
  padding: 10px 2px;
  font-size: 12px;
  color: var(--muted);
  margin: 0;
}
.lv-route-hint.warn {
  color: var(--warn);
}
.lv-epg-pane {
  display: flex;
  flex-direction: column;
  overflow: hidden;
  min-width: 0;
}
.lv-epg-body {
  padding: 11px 12px;
  display: flex;
  flex-direction: column;
  gap: 10px;
  flex: 1;
  overflow: auto;
}
.lv-now-card {
  padding: 11px 12px;
  border-radius: 10px;
  background: var(--accent-soft);
  border: 1px solid color-mix(in srgb, var(--accent) 28%, transparent);
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.lv-now-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  font-size: 11px;
  color: var(--accent-strong);
}
.lv-now-card strong {
  font-size: 14px;
  color: var(--accent-strong);
}
.lv-now-card small {
  font-size: 11px;
  color: var(--muted);
  line-height: 1.45;
}
.lv-now-prog {
  height: 4px;
  border-radius: 99px;
  background: rgba(255, 255, 255, 0.55);
  overflow: hidden;
}
.lv-now-prog i {
  display: block;
  height: 100%;
  background: var(--accent);
}
.lv-now-actions {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-top: 2px;
}
.lv-ghost-btn {
  border: 0;
  background: transparent;
  color: var(--accent-strong);
  font-size: 11.5px;
  font-weight: 600;
  padding: 0;
  cursor: pointer;
}
.lv-timeline {
  padding: 8px 10px;
  border-radius: 9px;
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
}
.lv-tl-scale {
  display: flex;
  justify-content: space-between;
  font-size: 10px;
  color: var(--muted);
  margin-bottom: 5px;
}
.lv-tl-lane {
  position: relative;
  height: 26px;
}
.lv-tl-seg {
  position: absolute;
  top: 0;
  height: 100%;
  display: flex;
  align-items: center;
  padding: 0 6px;
  border-radius: 5px;
  background: var(--line-soft);
  font-size: 10px;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}
.lv-tl-seg.past {
  opacity: 0.45;
}
.lv-tl-seg.current {
  background: var(--accent-soft);
  color: var(--accent-strong);
  font-weight: 650;
}
.lv-tl-now {
  position: absolute;
  top: -3px;
  bottom: -3px;
  width: 2px;
  background: var(--danger);
}
.lv-program-list {
  display: flex;
  flex-direction: column;
}
.lv-program-row {
  display: grid;
  grid-template-columns: 42px minmax(0, 1fr) auto;
  gap: 8px;
  align-items: center;
  padding: 8px 2px;
  border-bottom: 1px solid var(--line-soft);
}
.lv-program-row:last-child {
  border-bottom: 0;
}
.lv-program-row time {
  font-size: 11.5px;
  color: var(--muted);
}
.lv-program-title {
  border: 0;
  background: transparent;
  text-align: left;
  padding: 0;
  font-size: 12px;
  color: var(--text);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  cursor: pointer;
}
.lv-program-title:hover {
  color: var(--accent-strong);
}
.lv-badge {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 2px 7px;
  border-radius: 6px;
  font-size: 11px;
  font-weight: 600;
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
  color: var(--muted);
  white-space: nowrap;
}
.lv-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: currentColor;
}
.lv-badge.good {
  color: var(--good);
  background: color-mix(in srgb, var(--good) 12%, var(--surface));
  border-color: color-mix(in srgb, var(--good) 34%, var(--line-soft));
}
.lv-badge.warn {
  color: var(--warn);
  background: color-mix(in srgb, var(--warn) 13%, var(--surface));
  border-color: color-mix(in srgb, var(--warn) 34%, var(--line-soft));
}
.lv-badge.accent {
  color: var(--accent-strong);
  background: var(--accent-soft);
  border-color: color-mix(in srgb, var(--accent) 30%, transparent);
}
.lv-op-btn {
  height: 25px;
  padding: 0 9px;
  border-radius: 6px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 11.5px;
  font-weight: 500;
  display: inline-flex;
  align-items: center;
  gap: 4px;
  white-space: nowrap;
  cursor: pointer;
}
.lv-op-btn.active {
  border-color: color-mix(in srgb, var(--accent) 44%, transparent);
  background: var(--accent-soft);
  color: var(--accent-strong);
  font-weight: 650;
}
.lv-op-btn:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
.lv-empty {
  padding: 36px 20px;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 8px;
  text-align: center;
  color: var(--muted);
}
.lv-empty.compact {
  padding: 18px 10px;
  font-size: 12px;
}
.lv-empty h3,
.lv-empty p {
  margin: 0;
}
.event-dialog,
.reservation-dialog {
  position: fixed;
  inset: 0;
  margin: auto;
  z-index: 6000;
  max-width: 460px;
  border: 1px solid var(--line);
  border-radius: 12px;
  background: var(--surface);
  color: var(--text);
  box-shadow: var(--shadow-md);
}
.event-dialog article,
.reservation-dialog article {
  display: grid;
  gap: 10px;
  padding: 18px;
}
.row-actions {
  display: flex;
  gap: 8px;
  justify-content: flex-end;
}
@container desktop-content (max-width: 1040px) {
  .lv-console {
    grid-template-columns: 240px minmax(0, 1fr);
  }
  .lv-epg-pane {
    grid-column: 1 / -1;
  }
}
@container desktop-content (max-width: 720px) {
  .lv-console {
    grid-template-columns: minmax(0, 1fr);
  }
}
</style>
