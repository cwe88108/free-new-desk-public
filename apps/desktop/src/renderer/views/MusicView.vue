<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import type { MusicAlbumSummary, MusicQueueMode, MusicSource, MusicTrack } from '@free-new-desk/contracts';
import AppIcon from '../components/AppIcon.vue';
import MusicNetworkSourceDialog from '../components/MusicNetworkSourceDialog.vue';
import { musicTrackPosition, musicTrackDuration, musicFilePosition, musicLyricPosition, parseLrc, activeLyricIndex, type LrcLine } from '@free-new-desk/contracts';
import {
  clockStats as stats,
  clockRuntime as runtime,
  clockLoadStatus as loadStatus,
  clockPosition,
  clockStale,
  clockDiagnostics,
  startPlaybackClock,
  observePlaybackPosition,
  refreshPlaybackClock,
  seekPlayback,
} from '../stores/playback-clock.js';
import MusicArtwork from '../components/MusicArtwork.vue';
import { adjacentMusicId, readQueue, writeQueue } from '../stores/music-playback.js';
import MusicIcon from '../components/MusicIcon.vue';

const lyricTimeBase = ref<'track' | 'file'>('track');
const musicPosition = computed(() => (runtime.value.domain === 'music' ? musicTrackPosition(clockPosition.value, current.value) : 0));
const musicDuration = computed(() =>
  musicTrackDuration(runtime.value.domain === 'music' ? (stats.value?.duration ?? current.value?.duration ?? 0) : (current.value?.duration ?? 0), current.value),
);
const lyricsElement = ref<HTMLElement | null>(null);
const manualFollowUntil = ref(0);
const lyricOffset = ref(0);
const queueCollapsed = ref(true);
const showSources = ref(false);
const section = ref<'library' | 'playing'>('library');
const selectedAlbum = ref('');
const selectedArtist = ref('');
const queueButton = ref<HTMLButtonElement | null>(null);
const sourceButton = ref<HTMLButtonElement | null>(null);

function albumKey(t: MusicTrack) {
  return t.albumId || JSON.stringify(['legacy', t.sourceId, t.album, t.artist]);
}
function closeQueue() {
  queueCollapsed.value = true;
  void nextTick(() => queueButton.value?.focus());
}
function closeSources() {
  if (!showSources.value) return;
  showSources.value = false;
  void nextTick(() => sourceButton.value?.focus());
}
async function pauseScan(source: MusicSource) {
  await window.desktop.music.pauseScan(source.id);
  await loadSources();
}

let sourceTimer: ReturnType<typeof setInterval> | undefined;
let followTimer: ReturnType<typeof setTimeout> | undefined;
let resizeObserver: ResizeObserver | undefined;
let seekTarget: { loadId: string; requestId: string } | undefined;
let polling = false;

function beginSeek() {
  if (!runtime.value.loadId) return;
  seeking.value = true;
  seekTarget = { loadId: runtime.value.loadId, requestId: runtime.value.requestId };
}
function cancelSeek() {
  seeking.value = false;
  seekTarget = undefined;
}
function previewSeek() {
  if (!seekTarget) beginSeek();
}
function manualLyrics() {
  manualFollowUntil.value = Date.now() + 4000;
  if (followTimer) clearTimeout(followTimer);
  followTimer = setTimeout(resumeFollow, 4100);
}
function followLyrics() {
  const box = lyricsElement.value;
  const item = box?.querySelector<HTMLElement>('.active');
  if (!box || !item || manualFollowUntil.value > Date.now()) return;
  box.scrollTo({
    top: Math.max(0, Math.min(box.scrollHeight - box.clientHeight, box.scrollTop + item.getBoundingClientRect().top - box.getBoundingClientRect().top - box.clientTop - (box.clientHeight - item.clientHeight) / 2)),
    behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth',
  });
}
function resumeFollow() {
  manualFollowUntil.value = 0;
  followLyrics();
}
function adjustLyrics(delta: number) {
  lyricOffset.value += delta;
  if (current.value) localStorage.setItem('music.lyricOffset.' + current.value.id, String(lyricOffset.value));
}
function removeQueue(id: string) {
  queueIds.value = queueIds.value.filter((v) => v !== id);
  persistQueue();
}
function moveQueue(id: string, delta: number) {
  const i = queueIds.value.indexOf(id);
  const j = i + delta;
  if (i < 0 || j < 0 || j >= queueIds.value.length) return;
  const next = [...queueIds.value];
  [next[i], next[j]] = [next[j]!, next[i]!];
  queueIds.value = next;
  persistQueue();
}
async function chooseCurrentArtwork() {
  if (current.value) {
    const result = await window.desktop.music.chooseArtwork({ trackId: current.value.id });
    if (result) artwork.value = result;
  }
}

const TRACK_ROW_HEIGHT = 46;
const VIRTUAL_OVERSCAN = 8;
const VIRTUAL_WINDOW = 48;
const sources = ref<MusicSource[]>([]);
const tracks = ref<MusicTrack[]>([]);
const libraryTracks = ref<MusicTrack[]>([]);
const sourceId = ref('');
const query = ref('');
const tab = ref<'tracks' | 'albums' | 'artists'>('tracks');
const onlyFavorites = ref(false);
const loading = ref(false);
const status = ref('');
const current = ref<MusicTrack | null>(null);
const artwork = ref('');
const lyrics = ref<LrcLine[]>([]);
const rawLyrics = ref('');
const lyricsKind = ref<'synced' | 'plain' | 'instrumental' | 'not-found'>('not-found');
const lyricsProvider = ref('');
const lyricsLoading = ref(false);
const queueIds = ref<string[]>([]);
const mode = ref<MusicQueueMode>((localStorage.getItem('music.mode') as MusicQueueMode) || 'sequence');
const volume = ref(Number(localStorage.getItem('music.volume') ?? 80));
const seeking = ref(false);
const seekValue = ref(0);
const trackScrollTop = ref(0);
const trackList = ref<HTMLElement | null>(null);
const networkSourceOpen = ref(false);
const credentialSource = ref<MusicSource>();
let wasScanning = false;
let timer: ReturnType<typeof setInterval> | undefined;
let searchTimer: ReturnType<typeof setTimeout> | undefined;
let removeRuntime: (() => void) | undefined;
let assetGeneration = 0;
let loadedAssetTrackId = '';
let assetLoadingTrackId = '';
let searchGeneration = 0;
let playGeneration = 0;
let lastProgressSavedAt = 0;

const albumRows = ref<MusicAlbumSummary[]>([]);
const artistRows = ref<string[]>([]);
const totalTracks = ref(0);
const totalAlbums = ref(0);
const nextPage = ref('');
const sourceMap = computed(() => new Map(sources.value.map((item) => [item.id, item])));
const trackMap = computed(() => new Map(libraryTracks.value.map((item) => [item.id, item])));
const queue = computed(() => queueIds.value.map((id) => trackMap.value.get(id)).filter((item): item is MusicTrack => Boolean(item)));
const filtered = computed(() => tracks.value);
const virtualStart = computed(() => Math.max(0, Math.floor(trackScrollTop.value / TRACK_ROW_HEIGHT) - VIRTUAL_OVERSCAN));
const visibleTracks = computed(() => filtered.value.slice(virtualStart.value, virtualStart.value + VIRTUAL_WINDOW));
const virtualTop = computed(() => virtualStart.value * TRACK_ROW_HEIGHT);
const virtualBottom = computed(() => Math.max(0, (filtered.value.length - virtualStart.value - visibleTracks.value.length) * TRACK_ROW_HEIGHT));
const artists = computed(() => artistRows.value);
const albums = computed(() => albumRows.value);
const activeLyric = computed(() =>
  runtime.value.domain === 'music' && runtime.value.trackId === current.value?.id
    ? activeLyricIndex(lyrics.value, musicLyricPosition(clockPosition.value, current.value, lyricTimeBase.value, lyricOffset.value))
    : -1,
);
const nowFormat = computed(() => (current.value?.cueTrack ? `CUE #${String(current.value.cueTrack).padStart(2, '0')} · ${current.value.format}` : current.value?.format || '—'));
const nowSource = computed(() => (current.value ? sourceMap.value.get(current.value.sourceId)?.name ?? '' : ''));
const lyricStatus = computed(() =>
  lyricsLoading.value
    ? '正在加载歌词…'
    : lyricsKind.value === 'synced'
      ? '逐行同步' + (lyricsProvider.value ? ' · ' + lyricsProvider.value : '')
      : lyricsKind.value === 'plain'
        ? '普通文本' + (lyricsProvider.value ? ' · ' + lyricsProvider.value : '')
        : lyricsKind.value === 'instrumental'
          ? '纯音乐 / 器乐曲'
          : '暂无歌词',
);
const seekPercent = computed(() => {
  const dur = musicDuration.value;
  if (!dur) return 0;
  return Math.min(100, Math.max(0, ((seeking.value ? seekValue.value : musicPosition.value) / dur) * 100));
});

function formatBadgeClass(fmt: string | undefined) {
  const u = (fmt ?? '').toUpperCase();
  if (u.includes('DSD') || u.includes('DFF') || u.includes('DSF') || u.includes('WAV')) return 'accent';
  if (u.includes('FLAC') || u.includes('ALAC') || u.includes('APE') || u.includes('CUE')) return 'good';
  return '';
}

function formatTime(value: number | undefined) {
  const total = Math.max(0, Math.floor(value ?? 0));
  return `${Math.floor(total / 60).toString().padStart(2, '0')}:${(total % 60).toString().padStart(2, '0')}`;
}
function persistQueue() {
  queueIds.value = writeQueue(queueIds.value);
}
function restoreQueue() {
  queueIds.value = [...readQueue()];
}
function readProgress(): Record<string, number> {
  try {
    const parsed = JSON.parse(localStorage.getItem('music.progress') ?? '{}') as unknown;
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) return parsed as Record<string, number>;
  } catch {
    /* ignore */
  }
  return {};
}
function saveProgress(trackId: string, position: number, duration?: number) {
  const all = readProgress();
  if (!Number.isFinite(position) || position < 3 || (duration && duration - position < 10)) delete all[trackId];
  else all[trackId] = Math.round(position * 10) / 10;
  const bounded = Object.fromEntries(Object.entries(all).slice(-500));
  localStorage.setItem('music.progress', JSON.stringify(bounded));
}
function resetTrackScroll() {
  trackScrollTop.value = 0;
  if (trackList.value) trackList.value.scrollTop = 0;
}
function onTrackScroll(event: Event) {
  trackScrollTop.value = (event.currentTarget as HTMLElement).scrollTop;
}
function stopSourceScanPoll() {
  if (sourceTimer) {
    clearInterval(sourceTimer);
    sourceTimer = undefined;
  }
}
function ensureSourceScanPoll() {
  if (sourceTimer || disposed) return;
  sourceTimer = setInterval(() => {
    void loadSources()
      .then(() => {
        if (disposed) return;
        const scanningNow = sources.value.some((s) => s.scanState === 'scanning');
        if (scanningNow || wasScanning) {
          wasScanning = scanningNow;
          void refreshLibrary().catch(() => undefined);
        }
        if (!scanningNow) stopSourceScanPoll();
      })
      .catch(() => undefined);
  }, 3000);
}
async function loadSources() {
  sources.value = await window.desktop.music.listSources();
  const scanningNow = sources.value.some((item) => item.scanState === 'scanning');
  if (scanningNow) {
    wasScanning = true;
    ensureSourceScanPoll();
  }
  if (sourceId.value && !sources.value.some((item) => item.id === sourceId.value)) sourceId.value = '';
}
function catalogQuery(after = '') {
  return {
    ...(sourceId.value ? { sourceId: sourceId.value } : {}),
    ...(query.value.trim() ? { query: query.value.trim() } : {}),
    ...(selectedAlbum.value ? { albumId: selectedAlbum.value } : {}),
    ...(selectedArtist.value ? { artist: selectedArtist.value === '未知艺人' ? '' : selectedArtist.value } : {}),
    favorite: onlyFavorites.value,
    after,
  };
}
async function loadTracks(append = false) {
  const generation = ++searchGeneration;
  loading.value = true;
  try {
    const result = await window.desktop.music.catalog(catalogQuery(append ? nextPage.value : ''));
    if (generation !== searchGeneration) return;
    tracks.value = append ? [...tracks.value, ...result.tracks] : result.tracks;
    albumRows.value = result.albums;
    artistRows.value = result.artists.map((a) => a || '未知艺人');
    totalTracks.value = result.total;
    totalAlbums.value = result.albumCount;
    nextPage.value = result.next;
    if (!append) resetTrackScroll();
    const trackIds = new Set(tracks.value.map((t) => t.id));
    const albumIds = new Set(result.albums.map((a) => a.track.id));
    const queuedIds = new Set(queueIds.value);
    const map = new Map(libraryTracks.value.map((t) => [t.id, t]));
    for (const track of result.tracks) map.set(track.id, track);
    for (const album of result.albums) map.set(album.track.id, album.track);
    libraryTracks.value = [...map.values()].filter((t) => queuedIds.has(t.id) || trackIds.has(t.id) || t.id === current.value?.id || albumIds.has(t.id));
  } catch (error) {
    status.value = error instanceof Error ? error.message : String(error);
  } finally {
    if (generation === searchGeneration) loading.value = false;
  }
}

let refreshing = false;
async function refreshLibrary() {
  if (refreshing) return;
  refreshing = true;
  try {
    await loadSources();
    await loadTracks();
    const ids = [...new Set([...queueIds.value, localStorage.getItem('music.currentTrack') ?? ''])].filter((id) => id && !libraryTracks.value.some((t) => t.id === id));
    for (let i = 0; i < ids.length; i += 20) {
      const result = await Promise.all(ids.slice(i, i + 20).map((id) => window.desktop.music.getTrack(id)));
      libraryTracks.value.push(...result.filter((t): t is MusicTrack => Boolean(t)));
    }
  } finally {
    refreshing = false;
  }
}

async function addLocalSource() {
  loading.value = true;
  try {
    const result = await window.desktop.music.addLocalSource();
    if (!result.canceled) {
      status.value = '已添加来源，正在后台扫描';
      await refreshLibrary();
      if (result.source) sourceId.value = result.source.id;
    }
  } catch (error) {
    status.value = error instanceof Error ? error.message : String(error);
  } finally {
    loading.value = false;
  }
}
function openNetworkSource(source?: MusicSource) {
  credentialSource.value = source;
  networkSourceOpen.value = true;
}
function closeNetworkSource() {
  networkSourceOpen.value = false;
  credentialSource.value = undefined;
}
async function onNetworkSourceSaved(source: MusicSource) {
  status.value = credentialSource.value ? `「${source.name}」的凭据已更新，正在后台扫描` : `已添加「${source.name}」，正在后台扫描`;
  closeNetworkSource();
  sourceId.value = source.id;
  onlyFavorites.value = false;
  await refreshLibrary();
  sourceId.value = source.id;
  await loadTracks();
}
async function rescan(source: MusicSource) {
  loading.value = true;
  source.scanState = 'scanning';
  try {
    const result = await window.desktop.music.scan(source.id);
    status.value = result.canceled ? `${source.name}：扫描已取消，保留上次完整结果` : `${source.name}：已加入后台扫描`;
    await refreshLibrary();
  } catch (error) {
    status.value = error instanceof Error ? error.message : String(error);
    await loadSources();
  } finally {
    loading.value = false;
  }
}
async function cancelScan(source: MusicSource) {
  if (await window.desktop.music.cancelScan(source.id)) status.value = `正在取消 ${source.name} 的扫描…`;
}
async function removeSource(source: MusicSource) {
  if (!window.confirm(`删除音乐来源「${source.name}」？不会删除磁盘或服务器上的音乐文件。`)) return;
  await window.desktop.music.removeSource(source.id);
  if (sourceId.value === source.id) sourceId.value = '';
  await refreshLibrary();
}
function scheduleSearch() {
  if (searchTimer) clearTimeout(searchTimer);
  searchTimer = setTimeout(() => {
    void loadTracks();
  }, 250);
}

async function loadNowPlayingAssets(track: MusicTrack, force = false) {
  if (!force && (assetLoadingTrackId === track.id || (loadedAssetTrackId === track.id && (lyrics.value.length > 0 || Boolean(rawLyrics.value) || lyricsKind.value === 'instrumental'))))
    return;
  const generation = ++assetGeneration;
  const sameTrack = loadedAssetTrackId === track.id || assetLoadingTrackId === track.id;
  assetLoadingTrackId = track.id;
  lyricsLoading.value = true;
  lyricOffset.value = Number(localStorage.getItem('music.lyricOffset.' + track.id) ?? 0);
  if (!sameTrack) {
    artwork.value = '';
    rawLyrics.value = '';
    lyrics.value = [];
    lyricsKind.value = 'not-found';
    lyricsProvider.value = '';
  }
  const applies = () => generation === assetGeneration && current.value?.id === track.id;
  try {
    await Promise.all([
      window.desktop.music
        .artwork(track.id)
        .then((cover) => {
          if (applies() && cover) artwork.value = cover;
        })
        .catch(() => undefined),
      window.desktop.music
        .lyricsInfo(track.id)
        .then((info) => {
          if (!applies() || !info) return;
          lyricTimeBase.value = info.timeBase ?? 'track';
          rawLyrics.value = info.text ?? '';
          const parsed = info.kind === 'synced' ? parseLrc(info.text ?? '') : [];
          lyrics.value = parsed;
          lyricsKind.value = info.kind === 'synced' && !parsed.length && (info.text ?? '').trim() ? 'plain' : info.kind;
          lyricsProvider.value = info.provider ?? '';
        })
        .catch(() => undefined),
    ]);
  } finally {
    if (generation === assetGeneration) {
      lyricsLoading.value = false;
      assetLoadingTrackId = '';
      loadedAssetTrackId = track.id;
    }
  }
}

async function playTrack(track: MusicTrack, initiator: 'user' | 'auto-next' | 'restore' = 'user') {
  const generation = ++playGeneration;
  cancelSeek();
  const switchingTrack = current.value?.id !== track.id;
  if (switchingTrack) {
    assetGeneration++;
    loadedAssetTrackId = '';
    assetLoadingTrackId = '';
    artwork.value = '';
    rawLyrics.value = '';
    lyrics.value = [];
    lyricsKind.value = 'not-found';
    lyricsProvider.value = '';
  }
  current.value = track;
  void loadNowPlayingAssets(track, switchingTrack);
  try {
    if (!queueIds.value.includes(track.id)) {
      queueIds.value.push(track.id);
      queueIds.value = queueIds.value.slice(-2000);
      persistQueue();
    }
    status.value = `正在播放：${track.title}`;
    const result = await window.desktop.music.play({ trackId: track.id, initiator });
    if (generation !== playGeneration) return;
    if (!result.ok) throw new Error(result.detail ?? '音乐加载失败');
    current.value = result.track;
    localStorage.setItem('music.currentTrack', result.track.id);
    runtime.value = result.session;
    if (initiator === 'restore') {
      const position = readProgress()[track.id];
      if (typeof position === 'number' && Number.isFinite(position) && position > 2 && (!track.duration || position < track.duration - 10))
        await seekPlayback(position, result.session.loadId!, result.session.requestId);
    }
    void loadNowPlayingAssets(result.track);
    await nextTick();
    await poll();
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    if (generation === playGeneration && !message.includes('PLAYBACK_SUPERSEDED')) status.value = message;
  }
}

async function queueAll() {
  const all: MusicTrack[] = [];
  let after = '';
  do {
    const page = await window.desktop.music.catalog(catalogQuery(after));
    all.push(...page.tracks);
    after = page.next;
  } while (after && all.length < 2000);
  queueIds.value = all.slice(0, 2000).map((t) => t.id);
  libraryTracks.value = [...new Map([...libraryTracks.value, ...all].map((t) => [t.id, t])).values()];
  persistQueue();
  status.value = `已加入 ${queueIds.value.length} 首到播放列表`;
}
function clearQueue() {
  queueIds.value = [];
  persistQueue();
  status.value = '播放队列已清空';
}
async function toggleFavorite(track: MusicTrack) {
  track.favorite = await window.desktop.music.toggleFavorite(track.id);
  if (current.value?.id === track.id) current.value.favorite = track.favorite;
  if (onlyFavorites.value) await loadTracks();
}
async function playAdjacent(direction: 1 | -1, initiator: 'user' | 'auto-next' = 'user') {
  const id = adjacentMusicId(queueIds.value, current.value?.id, direction, mode.value, initiator === 'auto-next');
  const track = id ? trackMap.value.get(id) : undefined;
  if (track) await playTrack(track, initiator);
}
function setMode(next: MusicQueueMode) {
  mode.value = next;
  localStorage.setItem('music.mode', next);
}
function cycleMode() {
  setMode(mode.value === 'sequence' ? 'repeat-one' : mode.value === 'repeat-one' ? 'shuffle' : 'sequence');
}
function modeLabel() {
  return mode.value === 'sequence' ? '顺序播放' : mode.value === 'repeat-one' ? '单曲循环' : '随机播放';
}
async function togglePause() {
  if (runtime.value.domain !== 'music') {
    if (current.value) await playTrack(current.value, 'restore');
    return;
  }
  await window.desktop.playback.control({ command: 'pause', value: !(stats.value?.paused ?? false), requestId: runtime.value.requestId });
  await poll();
}
async function toggleMute() {
  if (runtime.value.domain !== 'music') return;
  await window.desktop.playback.control({ command: 'mute', value: !(stats.value?.muted ?? false), requestId: runtime.value.requestId });
  await poll();
}
async function persistVolume() {
  if (runtime.value.domain !== 'music') return;
  const safe = Math.max(0, Math.min(100, Math.round(volume.value)));
  volume.value = safe;
  localStorage.setItem('music.volume', String(safe));
  await window.desktop.playback.control({ command: 'volume', value: safe, requestId: runtime.value.requestId });
}
async function seek() {
  const target = seekTarget;
  if (!target) return;
  seekTarget = undefined;
  seeking.value = false;
  try {
    await seekPlayback(musicFilePosition(seekValue.value, current.value), target.loadId, target.requestId);
  } catch (error) {
    status.value = error instanceof Error ? error.message : String(error);
  }
}

async function poll() {
  if (polling) return;
  polling = true;
  try {
    await refreshPlaybackClock();
    const s = stats.value;
    const r = runtime.value;
    void loadStatus.value;
    if (r.domain !== 'music') return;
    if (r.trackId && r.trackId !== current.value?.id) {
      const track = trackMap.value.get(r.trackId);
      if (track) {
        current.value = track;
        void loadNowPlayingAssets(track);
      }
    }
    if (s && current.value && Date.now() - lastProgressSavedAt >= 5000) {
      saveProgress(current.value.id, s.position, s.duration);
      lastProgressSavedAt = Date.now();
      void window.desktop.music.syncDiagnostics({ activeIndex: activeLyric.value, offset: lyricOffset.value, stale: clockStale.value, timeBase: lyricTimeBase.value, ...clockDiagnostics });
    }
  } finally {
    polling = false;
  }
}

function selectArtist(artist: string) {
  section.value = 'library';
  selectedArtist.value = artist;
  selectedAlbum.value = '';
  tab.value = 'tracks';
}
function selectAlbum(album: string) {
  section.value = 'library';
  selectedAlbum.value = album;
  selectedArtist.value = '';
  tab.value = 'tracks';
}
function openLibraryTab(next: 'tracks' | 'albums' | 'artists' | 'favorites') {
  section.value = 'library';
  selectedAlbum.value = '';
  selectedArtist.value = '';
  if (next === 'favorites') {
    tab.value = 'tracks';
    onlyFavorites.value = true;
  } else {
    tab.value = next;
    onlyFavorites.value = false;
  }
}

function keydown(event: KeyboardEvent) {
  if (event.key === 'Escape' && showSources.value) {
    showSources.value = false;
    return;
  }
  if (event.key === 'Escape' && !queueCollapsed.value) {
    closeQueue();
    return;
  }
  const target = event.target as HTMLElement | null;
  if (target && ['INPUT', 'SELECT', 'TEXTAREA'].includes(target.tagName)) return;
  if (event.code === 'Space' && runtime.value.domain === 'music') {
    event.preventDefault();
    void togglePause();
    return;
  }
  if ((event.key === 'ArrowLeft' || event.key === 'ArrowRight') && runtime.value.domain === 'music' && runtime.value.loadId) {
    event.preventDefault();
    const next = Math.max(0, clockPosition.value + (event.key === 'ArrowLeft' ? -10 : 10));
    void seekPlayback(next, runtime.value.loadId, runtime.value.requestId).catch((error) => {
      status.value = error instanceof Error ? error.message : String(error);
    });
  }
}

let disposed = false;
onMounted(async () => {
  startPlaybackClock();
  restoreQueue();
  removeRuntime = window.desktop.playback.onRuntimeSessionChanged((value) => {
    runtime.value = value;
    if (value.domain !== 'music' && value.status === 'playing') status.value = `当前播放器已切换到${value.domain === 'live' ? '直播' : '点播'}模式`;
  });
  window.addEventListener('keydown', keydown);
  await refreshLibrary();
  if (disposed) return;
  const savedCurrent = localStorage.getItem('music.currentTrack');
  if (savedCurrent) {
    const track = libraryTracks.value.find((item) => item.id === savedCurrent);
    if (track) current.value = track;
  }
  if (current.value) void loadNowPlayingAssets(current.value);
  if (sources.value.some((s) => s.scanState === 'scanning')) ensureSourceScanPoll();
  timer = setInterval(() => {
    if (runtime.value.domain === 'music') void poll();
  }, 500);
  void poll();
});

onBeforeUnmount(() => {
  disposed = true;
  assetGeneration += 1;
  playGeneration += 1;
  searchGeneration += 1;
  if (timer) clearInterval(timer);
  if (sourceTimer) clearInterval(sourceTimer);
  if (followTimer) clearTimeout(followTimer);
  resizeObserver?.disconnect();
  if (searchTimer) clearTimeout(searchTimer);
  removeRuntime?.();
  window.removeEventListener('keydown', keydown);
  if (current.value) {
    localStorage.setItem('music.currentTrack', current.value.id);
    if (runtime.value.domain === 'music' && stats.value) saveProgress(current.value.id, stats.value.position, stats.value.duration);
  }
});

let releasePosition: (() => void) | undefined;
onMounted(() => {
  releasePosition = observePlaybackPosition();
});
onBeforeUnmount(() => {
  releasePosition?.();
});

watch([selectedAlbum, selectedArtist, onlyFavorites], () => {
  void loadTracks();
});
watch(clockPosition, (value) => {
  if (!seeking.value) seekValue.value = musicTrackPosition(value, current.value);
});
watch([activeLyric, lyrics, section], () => {
  void nextTick(followLyrics);
});
watch(lyricsElement, (element) => {
  resizeObserver?.disconnect();
  if (element) {
    resizeObserver = new ResizeObserver(() => followLyrics());
    resizeObserver.observe(element);
  }
});
watch(
  () => runtime.value.loadId,
  async () => {
    cancelSeek();
    if (runtime.value.domain !== 'music' || !runtime.value.loadId || !runtime.value.trackId) return;
    const tid = runtime.value.trackId;
    if (current.value?.id === tid) {
      void loadNowPlayingAssets(current.value);
      return;
    }
    const track = trackMap.value.get(tid) ?? (await window.desktop.music.getTrack(tid).catch(() => undefined));
    if (track && runtime.value.trackId === tid) {
      current.value = track;
      void loadNowPlayingAssets(track, true);
    }
  },
);
watch(section, (value) => {
  if (value === 'playing' && current.value && !lyricsLoading.value && !lyrics.value.length && !rawLyrics.value && lyricsKind.value !== 'instrumental') {
    void loadNowPlayingAssets(current.value, true);
  }
});
</script>

<template>
  <section class="music-page" :class="{ 'now-view': section === 'playing' }">
    <!-- 单行清爽顶栏（消除双层标签冲突） -->
    <header class="ms-head">
      <div>
        <h1>音乐</h1>
        <p>聚合本地目录、家庭 NAS SMB 与 WebDAV 无损曲库，支持 CUE 分轨与同步歌词。</p>
      </div>
      <div class="ms-head-actions">
        <button ref="sourceButton" class="ms-btn ms-mobile-src" aria-controls="music-source-panel" :aria-expanded="showSources" @click="showSources = !showSources">
          音乐来源
        </button>
        <div class="ms-search-wrap">
          <AppIcon name="nav-search" :size="14" />
          <input
            v-model="query"
            data-search-input
            aria-label="搜索音乐"
            placeholder="搜索歌曲、歌手或专辑名…"
            @input="section = 'library'; selectedAlbum = ''; selectedArtist = ''; scheduleSearch()"
          />
        </div>
        <button class="ms-btn" @click="addLocalSource">添加文件夹</button>
        <button class="ms-btn ms-btn-primary" @click="openNetworkSource()">＋ 添加 NAS / WebDAV</button>
      </div>
    </header>

    <div class="ms-body">
      <!-- 扩宽至 238px 的清爽音乐源栏 -->
      <aside id="music-source-panel" class="ms-card ms-source-panel" :class="{ open: showSources }" aria-label="音乐来源" @keydown.esc="closeSources">
        <div class="ms-src-head">
          <strong>音乐来源</strong>
          <span class="tnum">{{ sources.length }} 个已配置</span>
        </div>

        <button class="ms-src-item" :class="{ active: !sourceId }" @click="sourceId = ''; closeSources(); loadTracks(false)">
          <span class="ms-src-icon"><AppIcon name="nav-music" :size="14" /></span>
          <div class="ms-src-copy">
            <strong>全部音乐</strong>
            <small class="tnum">{{ totalTracks }} 首曲目</small>
          </div>
        </button>

        <div class="ms-src-list">
          <div v-for="source in sources" :key="source.id" class="ms-src-card" :class="{ active: sourceId === source.id }">
            <button class="ms-src-main" @click="sourceId = source.id; closeSources(); loadTracks(false)">
              <span class="ms-dot" :class="source.scanState" />
              <div class="ms-src-copy">
                <strong>{{ source.name }}</strong>
                <small>{{ source.kind === 'smb' ? 'SMB · NAS' : source.kind === 'webdav' ? 'WebDAV' : '本地音乐' }}</small>
              </div>
            </button>
            <p v-if="source.scanJob" class="ms-src-meta tnum">
              {{
                source.scanJob.state === 'paused'
                  ? '已暂停'
                  : source.scanState === 'scanning'
                    ? '后台扫描'
                    : source.scanJob.state === 'interrupted'
                      ? '上次中断'
                      : source.scanState === 'awaiting_credentials'
                        ? '等待凭据'
                        : source.scanState === 'error'
                          ? '扫描失败'
                          : '已扫描'
              }}
              · {{ source.scanJob.processed }} 首
            </p>
            <p v-if="source.message" class="ms-src-msg" :title="source.message">{{ source.message }}</p>
            <div class="ms-src-tools">
              <template v-if="source.scanState === 'scanning'">
                <button @click="pauseScan(source)">暂停</button>
                <button @click="cancelScan(source)">取消</button>
              </template>
              <button v-else @click="rescan(source)">{{ source.scanJob?.state === 'paused' ? '继续' : '扫描' }}</button>
              <button v-if="source.scanState === 'awaiting_credentials'" @click="openNetworkSource(source)">更新凭据</button>
              <button @click="removeSource(source)">移除</button>
            </div>
          </div>
          <p v-if="!sources.length" class="ms-empty-note">添加本地文件夹或 NAS，建立你的无损音乐库。</p>
        </div>

        <div class="ms-output-card">
          <div class="ms-output-top">
            <strong>音频输出状态</strong>
            <span class="ms-badge good">PlayerHost</span>
          </div>
          <small class="tnum">{{ nowFormat }}<template v-if="nowSource"> · {{ nowSource }}</template></small>
        </div>
      </aside>

      <!-- 主音乐库区：统一 5 个单层 Tab -->
      <section class="ms-card ms-main">
        <div class="ms-tabs-bar">
          <nav class="ms-tabs" aria-label="音乐视图与分类">
            <button class="ms-tab" :class="{ active: section === 'library' && tab === 'tracks' && !onlyFavorites }" @click="openLibraryTab('tracks')">
              全部曲目 <span class="ms-cnt tnum">{{ totalTracks }}</span>
            </button>
            <button class="ms-tab" :class="{ active: section === 'library' && tab === 'albums' }" @click="openLibraryTab('albums')">
              精选专辑 <span class="ms-cnt tnum">{{ totalAlbums }}</span>
            </button>
            <button class="ms-tab" :class="{ active: section === 'library' && tab === 'artists' }" @click="openLibraryTab('artists')">
              歌手 <span class="ms-cnt tnum">{{ artists.length }}</span>
            </button>
            <button class="ms-tab" :class="{ active: section === 'library' && onlyFavorites }" @click="openLibraryTab('favorites')">
              我喜欢的
            </button>
            <button class="ms-tab" :class="{ active: section === 'playing' }" @click="section = 'playing'">
              正在播放与歌词
            </button>
          </nav>
          <button v-if="section === 'library'" class="ms-btn ms-btn-sm" @click="queueAll">
            <AppIcon name="player-play" :size="13" />全部加入队列
          </button>
        </div>

        <!-- 音乐库视图 -->
        <div v-if="section === 'library'" class="ms-lib-body">
          <div v-if="selectedAlbum || selectedArtist" class="ms-filter-note">
            <span>正在查看{{ selectedAlbum ? '专辑' : '歌手' }}中的歌曲</span>
            <button @click="selectedAlbum = ''; selectedArtist = ''">显示全部</button>
          </div>

          <div v-if="tab === 'albums'" class="ms-entity-grid">
            <button v-for="album in albums" :key="album.key" class="ms-album-card" @click="selectAlbum(album.key)">
              <span class="ms-entity-art"><MusicArtwork :track-id="album.track.id" /></span>
              <strong>{{ album.title }}</strong>
              <span>{{ album.artist || '未知专辑歌手' }}</span>
              <small class="tnum">{{ album.track.releaseDate || '年份未知' }} · {{ album.count }} 首</small>
            </button>
          </div>

          <div v-else-if="tab === 'artists'" class="ms-entity-grid">
            <button v-for="artist in artists" :key="artist" class="ms-album-card artist" @click="selectArtist(artist)">
              <span class="ms-entity-art"><MusicArtwork :artist="artist" /></span>
              <strong>{{ artist }}</strong>
            </button>
          </div>

          <div v-else class="ms-track-section">
            <div class="ms-track-head">
              <span>#</span><span>曲目</span><span>歌手</span><span>专辑</span><span>音质格式</span><span class="right">时长</span><span class="center">收藏</span>
            </div>
            <div ref="trackList" class="ms-track-list" @scroll="onTrackScroll">
              <div :style="{ height: virtualTop + 'px' }" />
              <div
                v-for="(track, index) in visibleTracks"
                :key="track.id"
                class="ms-track-row"
                :class="{ playing: current?.id === track.id }"
                @dblclick="playTrack(track)"
              >
                <span class="tnum ms-no">{{ String(virtualStart + index + 1).padStart(2, '0') }}</span>
                <button class="ms-track-title" @click="playTrack(track)">{{ track.title }}</button>
                <button class="ms-muted-btn" @click="selectArtist(track.artist)">{{ track.artist || '未知歌手' }}</button>
                <button class="ms-muted-btn" @click="selectAlbum(albumKey(track))">{{ track.album || '未知专辑' }}</button>
                <span><span class="ms-badge tnum" :class="formatBadgeClass(track.format)">{{ track.format || 'AUDIO' }}</span></span>
                <small class="tnum right">{{ formatTime(musicTrackDuration(track.duration ?? 0, track)) }}</small>
                <button class="ms-heart-btn" :class="{ favorite: track.favorite }" :aria-label="track.favorite ? '取消收藏' : '收藏歌曲'" @click="toggleFavorite(track)">
                  <MusicIcon name="heart" />
                </button>
              </div>
              <div :style="{ height: virtualBottom + 'px' }" />
              <button v-if="nextPage" class="ms-load-more" :disabled="loading" @click="loadTracks(true)">加载更多歌曲</button>
              <p v-if="!filtered.length" class="ms-empty-note">{{ loading ? '正在读取音乐库…' : '暂无匹配歌曲，请添加音乐来源或调整筛选条件。' }}</p>
            </div>
          </div>
        </div>

        <!-- 正在播放与同步歌词 -->
        <div v-else class="ms-now-playing" aria-label="正在播放">
          <div class="ms-album-stage">
            <button class="ms-cover-frame" aria-label="更换当前歌曲封面" :disabled="!current" @click="chooseCurrentArtwork" @contextmenu.prevent="chooseCurrentArtwork">
              <img v-if="artwork" :src="artwork" alt="当前专辑封面" />
              <MusicArtwork v-else-if="current" :track-id="current.id" />
              <MusicIcon v-else name="play" />
            </button>
            <h2>{{ current?.title || '选择一首音乐' }}</h2>
            <p>{{ current?.artist || '让音乐陪伴此刻' }}<template v-if="current?.album"> · {{ current.album }}</template></p>
            <span class="ms-badge accent tnum">{{ nowFormat }}<template v-if="nowSource"> · {{ nowSource }}</template></span>
          </div>
          <div class="ms-lyrics-pane">
            <header>
              <span>{{ lyricStatus }}</span>
              <small v-if="clockStale && runtime.domain === 'music'">正在等待播放采样</small>
            </header>
            <div ref="lyricsElement" class="lyrics" tabindex="0" aria-label="歌曲歌词" @wheel.passive="manualLyrics" @touchmove.passive="manualLyrics" @keydown="manualLyrics">
              <template v-if="lyrics.length">
                <p v-for="(line, index) in lyrics" :key="index" :class="{ active: index === activeLyric }" :aria-current="index === activeLyric ? 'true' : 'false'">
                  {{ line.text || '♪' }}
                </p>
              </template>
              <pre v-else-if="rawLyrics">{{ rawLyrics }}</pre>
              <p v-else class="lyric-empty">{{ lyricsLoading ? '正在获取歌词…' : lyricsKind === 'instrumental' ? '纯音乐，静静聆听' : '暂无歌词' }}</p>
            </div>
            <footer>
              <button aria-label="歌词提前零点一秒" @click="adjustLyrics(-0.1)">−</button>
              <span class="tnum">歌词偏移 {{ lyricOffset.toFixed(1) }} 秒</span>
              <button aria-label="歌词延后零点一秒" @click="adjustLyrics(0.1)">＋</button>
              <span class="spacer" />
              <button @click="resumeFollow">回到当前歌词</button>
            </footer>
          </div>
        </div>
      </section>
    </div>

    <!-- 单层浮岛式底部音乐 Dock -->
    <footer class="ms-card ms-dock">
      <div class="ms-dock-prog">
        <div class="ms-dock-fill" :style="{ width: seekPercent + '%' }" />
        <input
          v-model.number="seekValue"
          class="ms-dock-range"
          type="range"
          min="0"
          :max="musicDuration || 1"
          step="0.1"
          aria-label="播放进度"
          :disabled="runtime.domain !== 'music'"
          @pointerdown="beginSeek"
          @input="previewSeek"
          @change="seek"
          @pointercancel="cancelSeek"
        />
      </div>

      <button class="ms-mini-now" @click="section = section === 'playing' ? 'library' : 'playing'">
        <span class="ms-mini-cover">
          <img v-if="artwork" :src="artwork" alt="" />
          <MusicIcon v-else name="play" />
        </span>
        <span class="ms-mini-copy">
          <span class="ms-mini-title-row">
            <strong>{{ current?.title || '尚未播放' }}</strong>
            <span v-if="current?.format" class="ms-badge tnum" :class="formatBadgeClass(current.format)">{{ current.format }}</span>
          </span>
          <small class="tnum">{{ current?.artist || '选择音乐开始播放' }} · {{ formatTime(seeking ? seekValue : musicPosition) }} / {{ formatTime(musicDuration) }}</small>
        </span>
      </button>

      <div class="ms-transport">
        <button class="ms-icon-btn" aria-label="切换播放模式" :title="modeLabel()" @click="cycleMode">
          <MusicIcon :name="mode === 'shuffle' ? 'shuffle' : 'repeat'" />
        </button>
        <button class="ms-icon-btn" aria-label="上一首" @click="playAdjacent(-1)"><MusicIcon name="previous" /></button>
        <button
          class="ms-play-main"
          :class="{ paused: stats?.paused || runtime.domain !== 'music' }"
          :aria-label="stats?.paused || runtime.domain !== 'music' ? '播放' : '暂停'"
          @click="togglePause"
        >
          <MusicIcon :name="stats?.paused || runtime.domain !== 'music' ? 'play' : 'pause'" />
        </button>
        <button class="ms-icon-btn" aria-label="下一首" @click="playAdjacent(1)"><MusicIcon name="next" /></button>
        <button class="ms-icon-btn" :disabled="!current" :class="{ favorite: current?.favorite }" aria-label="收藏当前歌曲" @click="current && toggleFavorite(current)">
          <MusicIcon name="heart" />
        </button>
      </div>

      <div class="ms-dock-right">
        <button class="ms-btn ms-btn-sm" :class="{ active: section === 'playing' }" @click="section = section === 'playing' ? 'library' : 'playing'">歌词</button>
        <button ref="queueButton" class="ms-btn ms-btn-sm" aria-controls="music-queue" :aria-expanded="!queueCollapsed" @click="queueCollapsed = !queueCollapsed">
          <MusicIcon name="queue" /><span>队列 {{ queue.length }}</span>
        </button>
        <div class="ms-vol">
          <button class="ms-icon-btn" :aria-label="stats?.muted ? '取消静音' : '静音'" @click="toggleMute">
            <MusicIcon :name="stats?.muted ? 'mute' : 'volume'" />
          </button>
          <input v-model.number="volume" type="range" min="0" max="100" aria-label="音量" @change="persistVolume" />
        </div>
      </div>
    </footer>

    <!-- 播放队列抽屉 -->
    <aside v-if="!queueCollapsed" id="music-queue" class="ms-queue-drawer" aria-label="播放列表">
      <header>
        <h2>播放列表 <small class="tnum">{{ queue.length }}</small></h2>
        <button aria-label="关闭播放列表" @click="closeQueue"><AppIcon name="action-close" :size="16" /></button>
      </header>
      <div class="ms-queue-actions">
        <button @click="clearQueue">清空列表</button>
        <span>{{ modeLabel() }}</span>
      </div>
      <div class="ms-queue-items">
        <div v-for="track in queue" :key="track.id" :class="{ current: track.id === current?.id }">
          <button class="ms-q-main" @click="playTrack(track)">
            <strong>{{ track.title }}</strong>
            <small>{{ track.artist || '未知歌手' }}</small>
          </button>
          <button aria-label="上移歌曲" @click="moveQueue(track.id, -1)"><AppIcon name="action-arrow-up" :size="14" /></button>
          <button aria-label="下移歌曲" @click="moveQueue(track.id, 1)"><AppIcon name="action-arrow-down" :size="14" /></button>
          <button aria-label="移出播放列表" @click="removeQueue(track.id)"><AppIcon name="action-close" :size="14" /></button>
        </div>
        <p v-if="!queue.length" class="ms-empty-note">播放列表为空</p>
      </div>
    </aside>

    <p v-if="status" class="ms-status" role="status">
      {{ status }}
      <button aria-label="关闭提示" @click="status = ''"><AppIcon name="action-close" :size="13" /></button>
    </p>

    <MusicNetworkSourceDialog v-if="networkSourceOpen" :open="networkSourceOpen" :source="credentialSource" @close="closeNetworkSource" @saved="onNetworkSourceSaved" />
  </section>
</template>

<style scoped>
.music-page {
  --music-accent: var(--accent);
  display: flex;
  flex-direction: column;
  gap: 11px;
  height: calc(100dvh - 82px);
  min-height: 520px;
  position: relative;
  color: var(--text);
}
.tnum {
  font-variant-numeric: tabular-nums;
}
.ms-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  flex-wrap: wrap;
  flex: none;
}
.ms-head h1 {
  margin: 0;
  font-size: calc(23px * var(--font-scale, 1));
  line-height: 1.2;
}
.ms-head p {
  margin: 3px 0 0;
  font-size: 12px;
  color: var(--muted);
}
.ms-head-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.ms-search-wrap {
  height: 32px;
  width: 230px;
  display: flex;
  align-items: center;
  gap: 7px;
  padding: 0 10px;
  border-radius: 8px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--muted);
}
.ms-search-wrap input {
  border: 0;
  background: transparent;
  outline: none;
  width: 100%;
  min-width: 0;
  font-size: 12.5px;
  color: var(--text);
}
.ms-btn {
  height: 32px;
  padding: 0 12px;
  border-radius: 8px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 12px;
  font-weight: 500;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 5px;
  white-space: nowrap;
  cursor: pointer;
}
.ms-btn.active {
  border-color: var(--accent);
  background: var(--accent-soft);
  color: var(--accent-strong);
}
.ms-btn-primary {
  background: var(--accent);
  border-color: var(--accent);
  color: var(--on-accent);
  font-weight: 600;
}
.ms-btn-sm {
  height: 28px;
  padding: 0 10px;
}
.ms-mobile-src {
  display: none;
}
.ms-card {
  background: var(--surface);
  border: 1px solid var(--line);
  border-radius: var(--radius-l, 12px);
  box-shadow: var(--shadow);
}
.ms-body {
  display: grid;
  grid-template-columns: 238px minmax(0, 1fr);
  gap: 12px;
  flex: 1;
  min-height: 0;
}
.ms-source-panel {
  padding: 11px;
  display: flex;
  flex-direction: column;
  gap: 7px;
  overflow: hidden;
  min-width: 0;
}
.ms-src-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 2px 4px 6px;
  border-bottom: 1px solid var(--line-soft);
  font-size: 12px;
}
.ms-src-head span {
  font-size: 11px;
  color: var(--muted);
}
.ms-src-item {
  width: 100%;
  padding: 8px 9px;
  border-radius: 9px;
  border: 1px solid transparent;
  background: transparent;
  display: flex;
  align-items: center;
  gap: 8px;
  text-align: left;
  cursor: pointer;
}
.ms-src-item.active,
.ms-src-card.active {
  background: var(--accent-soft);
  border-color: color-mix(in srgb, var(--accent) 32%, transparent);
}
.ms-src-icon {
  width: 28px;
  height: 28px;
  border-radius: 7px;
  background: var(--surface-2);
  color: var(--accent-strong);
  display: grid;
  place-items: center;
  flex: none;
}
.ms-src-list {
  flex: 1;
  overflow: auto;
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.ms-src-card {
  padding: 8px 9px;
  border-radius: 9px;
  border: 1px solid var(--line-soft);
  background: var(--surface-2);
}
.ms-src-main {
  width: 100%;
  border: 0;
  background: transparent;
  padding: 0;
  display: flex;
  align-items: center;
  gap: 8px;
  text-align: left;
  cursor: pointer;
}
.ms-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--good);
  flex: none;
}
.ms-dot.scanning {
  background: var(--warn);
}
.ms-dot.error {
  background: var(--danger);
}
.ms-src-copy {
  min-width: 0;
  flex: 1;
}
.ms-src-copy strong {
  display: block;
  font-size: 12.5px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.ms-src-copy small {
  display: block;
  font-size: 10.5px;
  color: var(--muted);
}
.ms-src-meta,
.ms-src-msg {
  margin: 4px 0 0;
  font-size: 10.5px;
  color: var(--muted);
  line-height: 1.4;
}
.ms-src-tools {
  display: flex;
  gap: 5px;
  margin-top: 6px;
}
.ms-src-tools button {
  padding: 2px 7px;
  border: 1px solid var(--line);
  border-radius: 6px;
  background: var(--surface);
  font-size: 11px;
  cursor: pointer;
}
.ms-output-card {
  margin-top: auto;
  padding: 9px 10px;
  border-radius: 9px;
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.ms-output-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  font-size: 11.5px;
}
.ms-output-card small {
  font-size: 10.5px;
  color: var(--muted);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.ms-main {
  display: flex;
  flex-direction: column;
  overflow: hidden;
  min-width: 0;
}
.ms-tabs-bar {
  padding: 9px 14px;
  border-bottom: 1px solid var(--line-soft);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex: none;
}
.ms-tabs {
  display: flex;
  align-items: center;
  gap: 4px;
  flex-wrap: wrap;
}
.ms-tab {
  height: 29px;
  padding: 0 11px;
  border: 0;
  border-radius: 7px;
  background: transparent;
  color: var(--muted);
  font-size: 12.5px;
  font-weight: 500;
  display: inline-flex;
  align-items: center;
  gap: 6px;
  cursor: pointer;
}
.ms-tab.active {
  background: var(--accent-soft);
  color: var(--accent-strong);
  font-weight: 650;
}
.ms-cnt {
  font-size: 11px;
  padding: 1px 6px;
  border-radius: 999px;
  background: var(--surface-2);
  color: var(--muted);
}
.ms-tab.active .ms-cnt {
  background: color-mix(in srgb, var(--accent) 18%, transparent);
  color: var(--accent-strong);
}
.ms-lib-body {
  display: flex;
  flex-direction: column;
  flex: 1;
  min-height: 0;
  padding: 10px 14px;
}
.ms-filter-note {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 6px 10px;
  margin-bottom: 8px;
  border-radius: 8px;
  background: var(--surface-2);
  font-size: 12px;
  color: var(--muted);
}
.ms-filter-note button {
  border: 0;
  background: transparent;
  color: var(--accent-strong);
  font-weight: 600;
  cursor: pointer;
}
.ms-entity-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(176px, 1fr));
  gap: 14px;
  overflow: auto;
  padding-bottom: 12px;
}
.ms-album-card {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 0;
  text-align: left;
  border: 0;
  padding: 0;
  background: transparent;
  cursor: pointer;
}
.ms-entity-art {
  aspect-ratio: 1;
  width: 100%;
  border-radius: 10px;
  overflow: hidden;
  border: 1px solid var(--line-soft);
  background: var(--surface-2);
}
.ms-album-card.artist .ms-entity-art {
  border-radius: 50%;
}
.ms-album-card strong {
  font-size: 13px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.ms-album-card > span:not(.ms-entity-art),
.ms-album-card small {
  font-size: 11.5px;
  color: var(--muted);
}
.ms-track-section {
  display: flex;
  flex-direction: column;
  flex: 1;
  min-height: 0;
}
.ms-track-head,
.ms-track-row {
  display: grid;
  grid-template-columns: 38px minmax(160px, 1.7fr) minmax(90px, 1fr) minmax(100px, 1.1fr) 92px 58px 40px;
  gap: 10px;
  align-items: center;
  padding: 0 10px;
}
.ms-track-head {
  height: 34px;
  font-size: 11.5px;
  font-weight: 600;
  color: var(--muted);
  border-bottom: 1px solid var(--line);
  flex: none;
}
.ms-track-list {
  flex: 1;
  min-height: 0;
  overflow: auto;
}
.ms-track-row {
  height: 46px;
  border-bottom: 1px solid var(--line-soft);
  font-size: 12.5px;
}
.ms-track-row:hover {
  background: color-mix(in srgb, var(--accent-soft) 36%, transparent);
}
.ms-track-row.playing {
  background: color-mix(in srgb, var(--accent-soft) 62%, var(--surface));
}
.ms-track-row.playing .ms-no,
.ms-track-row.playing .ms-track-title {
  color: var(--accent-strong);
  font-weight: 650;
}
.ms-no {
  font-size: 11.5px;
  color: var(--muted);
}
.ms-track-title,
.ms-muted-btn {
  border: 0;
  background: transparent;
  padding: 0;
  text-align: left;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  cursor: pointer;
}
.ms-muted-btn {
  color: var(--muted);
}
.ms-muted-btn:hover {
  color: var(--text);
}
.right {
  text-align: right;
  color: var(--muted);
}
.center {
  text-align: center;
}
.ms-heart-btn {
  border: 0;
  background: transparent;
  color: var(--muted);
  display: grid;
  place-items: center;
  cursor: pointer;
}
.ms-heart-btn.favorite,
.favorite {
  color: var(--danger) !important;
}
.ms-badge {
  display: inline-flex;
  align-items: center;
  padding: 2px 7px;
  border-radius: 6px;
  font-size: 10.5px;
  font-weight: 600;
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
  color: var(--muted);
  white-space: nowrap;
}
.ms-badge.good {
  color: var(--good);
  background: color-mix(in srgb, var(--good) 12%, var(--surface));
  border-color: color-mix(in srgb, var(--good) 34%, var(--line-soft));
}
.ms-badge.accent {
  color: var(--accent-strong);
  background: var(--accent-soft);
  border-color: color-mix(in srgb, var(--accent) 30%, transparent);
}
.ms-now-playing {
  flex: 1;
  min-height: 0;
  padding: 18px 22px;
  display: grid;
  grid-template-columns: minmax(210px, 0.85fr) minmax(0, 1.35fr);
  gap: 32px;
  align-items: center;
}
.ms-album-stage {
  text-align: center;
  min-width: 0;
}
.ms-cover-frame {
  display: grid;
  place-items: center;
  aspect-ratio: 1;
  width: min(100%, 300px);
  margin: auto;
  padding: 0;
  border: 1px solid var(--line-soft);
  border-radius: 14px;
  overflow: hidden;
  background: var(--surface-2);
  box-shadow: var(--shadow-md);
  cursor: pointer;
}
.ms-cover-frame img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}
.ms-album-stage h2 {
  margin: 14px 0 4px;
  font-size: 22px;
}
.ms-album-stage p {
  margin: 0 0 8px;
  font-size: 13px;
  color: var(--muted);
}
.ms-lyrics-pane {
  height: 100%;
  min-height: 0;
  display: flex;
  flex-direction: column;
}
.ms-lyrics-pane > header {
  display: flex;
  justify-content: space-between;
  font-size: 11.5px;
  color: var(--muted);
  padding-bottom: 10px;
}
.lyrics {
  flex: 1;
  min-height: 0;
  overflow: auto;
  padding: 20px 10px;
  text-align: center;
}
.lyrics p {
  font-size: 18px;
  line-height: 1.65;
  color: var(--muted);
  margin: 18px 0;
  white-space: pre-line;
}
.lyrics p.active {
  font-size: 24px;
  font-weight: 650;
  color: var(--accent-strong);
}
.lyrics pre {
  font: inherit;
  white-space: pre-wrap;
  line-height: 2;
  color: var(--muted);
}
.ms-lyrics-pane > footer {
  display: flex;
  align-items: center;
  gap: 8px;
  padding-top: 10px;
  border-top: 1px solid var(--line-soft);
  font-size: 11.5px;
  color: var(--muted);
}
.ms-lyrics-pane > footer button {
  border: 1px solid var(--line);
  border-radius: 6px;
  background: var(--surface);
  padding: 3px 9px;
  cursor: pointer;
}
.spacer {
  flex: 1;
}
.ms-dock {
  position: relative;
  padding: 11px 16px 10px;
  display: flex;
  align-items: center;
  gap: 14px;
  flex: none;
  overflow: hidden;
}
.ms-dock-prog {
  position: absolute;
  left: 0;
  right: 0;
  top: 0;
  height: 4px;
  background: var(--line-soft);
}
.ms-dock-fill {
  height: 100%;
  background: var(--progress-fill, var(--accent));
}
.ms-dock-range {
  position: absolute;
  inset: -4px 0;
  width: 100%;
  opacity: 0;
  cursor: pointer;
}
.ms-mini-now {
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 0;
  width: 260px;
  border: 0;
  background: transparent;
  padding: 0;
  text-align: left;
  cursor: pointer;
}
.ms-mini-cover {
  width: 42px;
  height: 42px;
  border-radius: 8px;
  overflow: hidden;
  border: 1px solid var(--line-soft);
  background: var(--surface-2);
  display: grid;
  place-items: center;
  flex: none;
}
.ms-mini-cover img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}
.ms-mini-copy {
  min-width: 0;
  flex: 1;
}
.ms-mini-title-row {
  display: flex;
  align-items: center;
  gap: 6px;
}
.ms-mini-title-row strong {
  font-size: 13px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.ms-mini-copy small {
  display: block;
  font-size: 11px;
  color: var(--muted);
  margin-top: 2px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.ms-transport {
  display: flex;
  align-items: center;
  gap: 7px;
  margin: 0 auto;
}
.ms-icon-btn {
  width: 30px;
  height: 30px;
  border-radius: 7px;
  border: 1px solid var(--line-soft);
  background: var(--surface);
  color: var(--text);
  display: grid;
  place-items: center;
  cursor: pointer;
}
.ms-play-main {
  width: 38px;
  height: 38px;
  border: 0;
  border-radius: 50%;
  background: var(--accent);
  color: var(--on-accent);
  display: grid;
  place-items: center;
  cursor: pointer;
}
.ms-dock-right {
  display: flex;
  align-items: center;
  gap: 8px;
}
.ms-vol {
  display: flex;
  align-items: center;
  gap: 6px;
}
.ms-vol input {
  width: 88px;
  accent-color: var(--accent);
}
.ms-queue-drawer {
  position: absolute;
  right: 0;
  top: 0;
  bottom: 74px;
  width: min(350px, 90%);
  background: var(--surface);
  border: 1px solid var(--line);
  border-radius: 12px;
  box-shadow: var(--shadow-md);
  z-index: 15;
  display: flex;
  flex-direction: column;
  padding: 16px;
}
.ms-queue-drawer > header {
  display: flex;
  align-items: center;
  justify-content: space-between;
}
.ms-queue-drawer h2 {
  margin: 0;
  font-size: 16px;
}
.ms-queue-drawer button {
  border: 0;
  background: transparent;
  cursor: pointer;
}
.ms-queue-actions {
  display: flex;
  justify-content: space-between;
  margin: 10px 0;
  font-size: 12px;
  color: var(--muted);
}
.ms-queue-items {
  flex: 1;
  overflow: auto;
}
.ms-queue-items > div {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 7px 0;
  border-bottom: 1px solid var(--line-soft);
}
.ms-q-main {
  flex: 1;
  min-width: 0;
  text-align: left;
}
.ms-q-main strong,
.ms-q-main small {
  display: block;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.ms-q-main strong {
  font-size: 12.5px;
}
.ms-q-main small {
  font-size: 11px;
  color: var(--muted);
}
.ms-queue-items .current .ms-q-main strong {
  color: var(--accent-strong);
}
.ms-load-more {
  display: block;
  margin: 12px auto;
  padding: 6px 16px;
  border: 1px solid var(--line);
  border-radius: 7px;
  background: var(--surface);
  cursor: pointer;
}
.ms-empty-note {
  padding: 24px 12px;
  color: var(--muted);
  text-align: center;
  font-size: 12px;
}
.ms-status {
  position: absolute;
  bottom: 76px;
  right: 14px;
  margin: 0;
  padding: 8px 12px;
  border-radius: 8px;
  background: var(--surface);
  border: 1px solid var(--line);
  box-shadow: var(--shadow-md);
  font-size: 12px;
  display: flex;
  align-items: center;
  gap: 8px;
  z-index: 16;
}
.ms-status button {
  border: 0;
  background: transparent;
  cursor: pointer;
}
@container desktop-content (max-width: 900px) {
  .ms-body {
    grid-template-columns: minmax(0, 1fr);
  }
  .ms-mobile-src {
    display: inline-flex;
  }
  .ms-source-panel {
    display: none;
  }
  .ms-source-panel.open {
    display: flex;
    position: absolute;
    left: 0;
    top: 56px;
    bottom: 74px;
    width: 248px;
    z-index: 16;
  }
}
</style>
