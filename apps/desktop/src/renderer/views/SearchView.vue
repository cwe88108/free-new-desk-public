<script setup lang="ts">
import { descriptionToText } from '../description-text';
import { computed, onMounted, onUnmounted, ref } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import AppIcon from '../components/AppIcon.vue';
import PosterImage from '../components/PosterImage.vue';
import type { DetailResult, SourceHealth, VideoCard } from '@free-new-desk/contracts';
import { isVodFavorite, listVodFavorites, toggleVodFavorite } from '../favorites';
import { emitPlaybackStage } from '../playback-events';
import { usePageStateStore } from '../stores/page-state';
import { usePlaybackSessionStore } from '../stores/playback-session';
import { useSourceChanges } from '../source-changes';

useSourceChanges(refreshSourceOptions);
function isConfigCenterSource(item: { id: string; name: string; endpoint?: string }) {
  return /配置中心|设置中心|设置[┆｜|·\s]*中心|fishconfig|wexconfig/i.test(`${item.name} ${item.id} ${item.endpoint ?? ''}`);
}
async function refreshSourceOptions() {
  const values = await window.desktop.source.list();
  sourceOptions.value = values.filter((item) => item.enabled && item.searchable !== false && !isConfigCenterSource(item)).map((item) => ({ id: item.id, name: item.name }));
  if (sourceFilter.value !== 'all' && !sourceOptions.value.some((item) => item.id === sourceFilter.value)) sourceFilter.value = 'all';
}

type Group = { sourceId: string; sourceName: string; items: VideoCard[]; latencyMs?: number };
type SearchOutcome = { sourceId: string; sourceName: string; items: VideoCard[]; error: string | null; status: 'success' | 'empty' | 'failed' | 'timeout' | 'canceled'; latencyMs: number };
type SourceOption = { id: string; name: string };
type LiveMatch = { sourceId: string; sourceName: string; channelId: string; name: string; group: string };
interface SearchPageSnapshot {
  keyword: string;
  suggestionPool: string[];
  sourceFilter: string;
  sourceOptions: SourceOption[];
  liveMatches: LiveMatch[];
  searchHistory: string[];
  groups: Group[];
  detail: DetailResult | null;
  detailSource: string;
  detailSourceName: string;
  favorite: boolean;
  expandedGroups: string[];
  expandedLive: boolean;
}

let detailGeneration = 0;
const router = useRouter();
const route = useRoute();
const pageState = usePageStateStore();
const playbackSession = usePlaybackSessionStore();
const keyword = ref('');
const suggestionPool = ref<string[]>([]);
const sourceFilter = ref('all');
const sourceOptions = ref<SourceOption[]>([]);
const liveMatches = ref<LiveMatch[]>([]);
const searchHistory = ref<string[]>([]);
const groups = ref<Group[]>([]);
const outcomes = ref<SearchOutcome[]>([]);
const loading = ref(false);
const searchCompleted = ref(0);
const searchTotal = ref(0);
const error = ref('');
const detail = ref<DetailResult | null>(null);
const detailSource = ref('');
const detailSourceName = ref('');
const selectedFlag = ref('');
const favorite = ref(false);
const expandedGroups = ref(new Set<string>());
const expandedLive = ref(false);
const showFailedDetails = ref(false);
let generation = 0;
const PAGE_SIZE = 12;

const episodeFlags = computed(() => [...new Set(detail.value?.episodes.map((item) => item.flag) ?? [])]);
const visibleEpisodes = computed(() => detail.value?.episodes.filter((item) => !selectedFlag.value || item.flag === selectedFlag.value) ?? []);
const filteredGroups = computed(() => (sourceFilter.value === 'all' ? groups.value : groups.value.filter((group) => group.sourceId === sourceFilter.value)));
const visibleLiveMatches = computed(() => (sourceFilter.value === 'all' ? liveMatches.value : liveMatches.value.filter((item) => item.sourceId === sourceFilter.value)));
const hotSuggestions = computed(() => {
  const histSet = new Set(searchHistory.value);
  const fromPool = [...new Set(suggestionPool.value)].filter((item) => !histSet.has(item)).slice(0, 6);
  if (fromPool.length) return fromPool;
  return ['高分悬疑', '4K 纪录片', '豆瓣 Top250', '科幻大片'].filter((item) => !histSet.has(item));
});
const resultCount = computed(() => groups.value.reduce((sum, group) => sum + group.items.length, 0));
const hasResults = computed(() => filteredGroups.value.length > 0 || visibleLiveMatches.value.length > 0);
const outcomeSummary = computed(() => ({
  success: outcomes.value.filter((item) => item.status === 'success').length,
  empty: outcomes.value.filter((item) => item.status === 'empty').length,
  failed: outcomes.value.filter((item) => item.status === 'failed').length,
  timeout: outcomes.value.filter((item) => item.status === 'timeout').length,
  canceled: outcomes.value.filter((item) => item.status === 'canceled').length,
}));
const failedOutcomes = computed(() => outcomes.value.filter((item) => item.status === 'failed' || item.status === 'timeout'));

function highlightParts(name: string): Array<{ text: string; hit: boolean }> {
  const term = keyword.value.trim();
  if (!term) return [{ text: name, hit: false }];
  const escapedTerm = term.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const parts = name.split(new RegExp(`(${escapedTerm})`, 'gi')).filter((part) => part.length > 0);
  const lower = term.toLowerCase();
  return parts.map((text) => ({ text, hit: text.toLowerCase() === lower }));
}
function visibleGroupItems(group: Group): VideoCard[] {
  return expandedGroups.value.has(group.sourceId) ? group.items : group.items.slice(0, PAGE_SIZE);
}
function toggleGroup(group: Group) {
  const next = new Set(expandedGroups.value);
  next.has(group.sourceId) ? next.delete(group.sourceId) : next.add(group.sourceId);
  expandedGroups.value = next;
}
function clearInput() {
  detailGeneration += 1;
  generation += 1;
  void window.desktop.source.cancelAggregateSearch();
  keyword.value = '';
  groups.value = [];
  outcomes.value = [];
  liveMatches.value = [];
  detail.value = null;
  error.value = '';
  searchCompleted.value = 0;
  searchTotal.value = 0;
  loading.value = false;
  showFailedDetails.value = false;
}
function removeHistoryItem(term: string) {
  searchHistory.value = searchHistory.value.filter((item) => item !== term);
  localStorage.setItem('search.history', JSON.stringify(searchHistory.value));
}
function prioritySources(values: SourceOption[], health: SourceHealth[]): SourceOption[] {
  const map = new Map(health.map((item) => [item.sourceId, item]));
  return [...values].sort((a, b) => {
    const ah = map.get(a.id);
    const bh = map.get(b.id);
    const ar = ah?.ok === true ? 0 : ah?.ok === false ? 2 : 1;
    const br = bh?.ok === true ? 0 : bh?.ok === false ? 2 : 1;
    const al = Number.isFinite(Number(ah?.latencyMs)) ? Number(ah?.latencyMs) : Number.MAX_SAFE_INTEGER;
    const bl = Number.isFinite(Number(bh?.latencyMs)) ? Number(bh?.latencyMs) : Number.MAX_SAFE_INTEGER;
    return ar - br || al - bl || a.name.localeCompare(b.name, 'zh-CN');
  });
}

async function search() {
  detailGeneration += 1;
  const term = keyword.value.trim();
  if (!term) return;
  const current = ++generation;
  loading.value = true;
  error.value = '';
  detail.value = null;
  favorite.value = false;
  groups.value = [];
  outcomes.value = [];
  liveMatches.value = [];
  expandedGroups.value = new Set();
  expandedLive.value = false;
  showFailedDetails.value = false;
  searchCompleted.value = 0;
  const health = await window.desktop.source.health().catch(() => [] as SourceHealth[]);
  if (current !== generation) return;
  const pointSources = prioritySources(sourceOptions.value, health);
  sourceOptions.value = pointSources;
  const targetId = sourceFilter.value !== 'all' ? sourceFilter.value : undefined;
  searchTotal.value = targetId ? 1 : Math.min(pointSources.length, 24);
  const pointWork = (async () => {
    try {
      const values = await window.desktop.source.aggregateSearch(term, targetId);
      if (current !== generation) return;
      outcomes.value = values;
      groups.value = values
        .filter((item) => item.items.length > 0)
        .map((item) => ({ sourceId: item.sourceId, sourceName: item.sourceName, items: item.items, latencyMs: item.latencyMs }));
      searchCompleted.value = values.length;
      searchTotal.value = Math.max(values.length, 1);
    } catch (value) {
      if (current === generation) error.value = '点播聚合搜索失败：' + (value instanceof Error ? value.message : String(value));
    }
  })();
  const liveWork = (async () => {
    try {
      if (typeof window.desktop.live.searchChannels === 'function') {
        const found = await window.desktop.live.searchChannels(term);
        if (current === generation && Array.isArray(found)) liveMatches.value = found;
        return;
      }
      const liveSources = (await window.desktop.live.listSources().catch(() => [])).filter((item) => item.enabled).slice(0, 8);
      await Promise.allSettled(
        liveSources.map(async (source) => {
          const channelGroups = await window.desktop.live.channels(source.id).catch(() => []);
          const matches = channelGroups.flatMap((group) =>
            group.channels
              .filter((channel) => channel.name.toLowerCase().includes(term.toLowerCase()))
              .map((channel) => ({ sourceId: source.id, sourceName: source.name, channelId: channel.id, name: channel.name, group: group.name })),
          );
          if (current === generation && matches.length) liveMatches.value = [...liveMatches.value, ...matches];
        }),
      );
    } catch {
      /* best-effort */
    }
  })();
  try {
    await Promise.allSettled([pointWork, liveWork]);
    if (current === generation) {
      searchHistory.value = [term, ...searchHistory.value.filter((item) => item !== term)].slice(0, 20);
      localStorage.setItem('search.history', JSON.stringify(searchHistory.value));
    }
  } finally {
    if (current === generation) loading.value = false;
  }
}

function useSuggestion(value: string) {
  keyword.value = value;
  void search();
}
function clearHistory() {
  searchHistory.value = [];
  localStorage.removeItem('search.history');
}
function cancel() {
  generation += 1;
  void window.desktop.source.cancelAggregateSearch();
  loading.value = false;
  error.value = '搜索已取消；后台点播请求正在终止。';
}

async function open(sourceId: string, item: VideoCard) {
  const request = ++detailGeneration;
  detail.value = null;
  selectedFlag.value = '';
  favorite.value = false;
  error.value = '';
  detailSource.value = sourceId;
  detailSourceName.value = groups.value.find((group) => group.sourceId === sourceId)?.sourceName ?? sourceId;
  try {
    const result = await window.desktop.source.detail(sourceId, [item.id]);
    if (request !== detailGeneration) return;
    detail.value = result;
    selectedFlag.value = result.episodes[0]?.flag ?? '';
    const selected = await isVodFavorite(sourceId, result.id);
    if (request === detailGeneration) favorite.value = selected;
  } catch (value) {
    if (request === detailGeneration) error.value = value instanceof Error ? value.message : String(value);
  }
}

async function toggleFavorite() {
  if (!detail.value) return;
  const request = detailGeneration;
  const source = detailSource.value;
  const item = detail.value;
  try {
    const result = await toggleVodFavorite(source, detailSourceName.value, item);
    if (request === detailGeneration && detail.value === item) favorite.value = result;
  } catch (value) {
    if (request === detailGeneration) error.value = value instanceof Error ? value.message : String(value);
  }
}

async function play(flag: string, id: string, name: string) {
  if (!detail.value) return;
  error.value = '';
  const request = {
    sourceId: detailSource.value,
    videoId: detail.value.id,
    videoName: detail.value.name,
    flag,
    episodeId: id,
    episodeName: name,
    ...(detail.value.poster ? { poster: detail.value.poster } : {}),
    episodeListJson: JSON.stringify(detail.value.episodes),
  };
  playbackSession.begin({ kind: 'vod', sourceId: detailSource.value, channelId: '', routeIndex: null, routeCount: 0, fullscreen: false, pip: false, lastReason: 'search-play' });
  emitPlaybackStage('source-resolving', '正在解析搜索结果播放线路…');
  void window.desktop.playback
    .play(request)
    .then(() => emitPlaybackStage('playing', '媒体已打开'))
    .catch((value) => {
      const message = value instanceof Error ? value.message : String(value);
      if (message.includes('PLAYBACK_SUPERSEDED')) return;
      emitPlaybackStage('failed', '播放失败', message);
    });
  const navigationStarted = performance.now();
  await router.push('/player');
  const navigationMs = performance.now() - navigationStarted;
  void window.desktop.diagnostics.recordPerformance('playbackNavigationMs', navigationMs).catch(() => false);
  if (window.desktop.app.isUiSmoke() && navigationMs > 150) throw new Error(`Playback navigation exceeded 150ms budget: ${navigationMs.toFixed(1)}ms`);
}

async function playLive(item: LiveMatch) {
  error.value = '';
  playbackSession.begin({ kind: 'live', sourceId: item.sourceId, channelId: item.channelId, routeIndex: null, routeCount: 0, fullscreen: false, pip: false, lastReason: 'search-live' });
  emitPlaybackStage('connecting', `正在连接直播频道「${item.name}」…`);
  void window.desktop.live
    .play({ sourceId: item.sourceId, channelId: item.channelId, allowFallback: true })
    .then((result) => {
      if (!result.ok) throw new Error(result.detail ?? '播放失败');
      playbackSession.update({ routeIndex: result.routeIndex, routeCount: result.routeCount, lastReason: 'playing' });
      emitPlaybackStage('playing', `直播频道「${item.name}」已连接`);
    })
    .catch((value) => {
      const message = value instanceof Error ? value.message : String(value);
      if (message.includes('PLAYBACK_SUPERSEDED')) return;
      emitPlaybackStage('failed', '直播播放失败', message);
    });
  const navigationStarted = performance.now();
  await router.push('/player');
  const navigationMs = performance.now() - navigationStarted;
  void window.desktop.diagnostics.recordPerformance('playbackNavigationMs', navigationMs).catch(() => false);
  if (window.desktop.app.isUiSmoke() && navigationMs > 150) throw new Error(`Playback navigation exceeded 150ms budget: ${navigationMs.toFixed(1)}ms`);
}

onMounted(async () => {
  try {
    searchHistory.value = JSON.parse(localStorage.getItem('search.history') ?? '[]') as string[];
  } catch {
    searchHistory.value = [];
  }
  const routeTerm = typeof route.query.q === 'string' ? route.query.q.trim() : '';
  const cached = pageState.read<SearchPageSnapshot>('search');
  if (cached && !routeTerm) {
    const v = cached.value;
    keyword.value = v.keyword;
    suggestionPool.value = v.suggestionPool;
    sourceFilter.value = v.sourceFilter;
    sourceOptions.value = v.sourceOptions;
    liveMatches.value = v.liveMatches;
    searchHistory.value = v.searchHistory;
    groups.value = v.groups;
    detail.value = v.detail;
    detailSource.value = v.detailSource;
    detailSourceName.value = v.detailSourceName;
    favorite.value = v.favorite;
    expandedGroups.value = new Set(v.expandedGroups);
    expandedLive.value = v.expandedLive;
    await refreshSourceOptions();
    return;
  }
  const [sourceValues, favorites, history] = await Promise.all([
    window.desktop.source.list(),
    listVodFavorites().catch(() => []),
    window.desktop.history.list(30).catch(() => []),
  ]);
  sourceOptions.value = sourceValues.filter((item) => item.enabled && item.searchable !== false && !isConfigCenterSource(item)).map((item) => ({ id: item.id, name: item.name }));
  suggestionPool.value = [...favorites.map((item) => item.label ?? item.name), ...history.map((item) => item.videoName)];
  if (typeof route.query.q === 'string' && route.query.q.trim()) {
    keyword.value = route.query.q.slice(0, 100);
    await search();
  }
});

onUnmounted(() => {
  detailGeneration += 1;
  void window.desktop.source.cancelAggregateSearch();
  pageState.save<SearchPageSnapshot>('search', {
    keyword: keyword.value,
    suggestionPool: [...suggestionPool.value],
    sourceFilter: sourceFilter.value,
    sourceOptions: [...sourceOptions.value],
    liveMatches: [...liveMatches.value],
    searchHistory: [...searchHistory.value],
    groups: [...groups.value],
    detail: detail.value,
    detailSource: detailSource.value,
    detailSourceName: detailSourceName.value,
    favorite: favorite.value,
    expandedGroups: [...expandedGroups.value],
    expandedLive: expandedLive.value,
  });
  generation += 1;
});

const descriptionText = computed(() => descriptionToText(detail.value?.description));
</script>

<template>
  <section class="page search-page">
    <header class="sr-head">
      <div>
        <h1>全局聚合搜索</h1>
        <p>并行检索全部已启用点播源与直播频道；点击任意海报再按需展开选集详情抽屉。</p>
      </div>
      <div class="sr-head-actions">
        <div class="sr-search-wrap">
          <AppIcon name="nav-search" :size="15" />
          <input
            v-model="keyword"
            autofocus
            maxlength="100"
            placeholder="输入影片或频道关键词…"
            aria-label="聚合搜索关键词"
            data-search-input
            @keyup.enter="search"
          />
          <button v-if="keyword || groups.length || liveMatches.length" class="sr-clear" aria-label="清除搜索" title="清除输入与结果" @click="clearInput">
            <AppIcon name="action-close" :size="13" />
          </button>
        </div>
        <select v-model="sourceFilter" class="sr-input" aria-label="来源筛选">
          <option value="all">全部已启用源</option>
          <option v-for="item in sourceOptions" :key="item.id" :value="item.id">{{ item.name }}</option>
        </select>
        <button class="sr-btn sr-btn-primary" :disabled="loading || !keyword.trim()" @click="search">
          <AppIcon name="nav-search" :size="14" />立即搜索
        </button>
        <button v-if="loading" class="sr-btn" @click="cancel">取消</button>
      </div>
    </header>

    <!-- 区分「最近搜索（可单删）」与「热门建议」 -->
    <section v-if="searchHistory.length || hotSuggestions.length" class="sr-card sr-suggest-card">
      <div v-if="searchHistory.length" class="sr-suggest-row">
        <span class="sr-suggest-label">最近搜索：</span>
        <span v-for="item in searchHistory.slice(0, 10)" :key="item" class="sr-chip" :class="{ active: item === keyword.trim() }">
          <button @click="useSuggestion(item)">{{ item }}</button>
          <button class="sr-chip-x" :aria-label="`删除历史 ${item}`" @click="removeHistoryItem(item)">×</button>
        </span>
        <button class="sr-ghost-btn" style="margin-left: auto" @click="clearHistory">清空历史</button>
      </div>
      <div v-if="hotSuggestions.length" class="sr-suggest-row" :class="{ bordered: searchHistory.length > 0 }">
        <span class="sr-suggest-label">热门建议：</span>
        <button v-for="item in hotSuggestions" :key="item" class="sr-chip-btn" @click="useSuggestion(item)">{{ item }}</button>
      </div>
    </section>

    <!-- 收敛单行状态汇总条 -->
    <div v-if="loading || outcomes.length || hasResults" class="sr-status-bar" role="status">
      <div class="sr-status-left">
        <span class="sr-badge" :class="loading ? 'accent' : 'good'">
          <i class="sr-dot" />{{ loading ? `检索中 ${searchCompleted}/${searchTotal}` : '检索完成' }}
        </span>
        <span v-if="loading">正在并行检索全部已启用来源，点击右上角「取消」可随时中止…</span>
        <span v-else>
          关键词「<strong>{{ keyword }}</strong>」命中 <strong class="tnum">{{ resultCount + liveMatches.length }}</strong> 条
          （直播 {{ liveMatches.length }} · 点播 {{ resultCount }}，来自 {{ groups.length }} 个来源；成功 {{ outcomeSummary.success }} · 空结果 {{ outcomeSummary.empty }}）
        </span>
      </div>
      <button v-if="failedOutcomes.length" class="sr-badge warn clickable" @click="showFailedDetails = !showFailedDetails">
        {{ failedOutcomes.length }} 个来源失败/超时 {{ showFailedDetails ? '▴' : '▾' }}
      </button>
    </div>

    <div v-if="showFailedDetails && failedOutcomes.length" class="sr-card sr-failed-box">
      <p v-for="item in failedOutcomes" :key="item.sourceId">
        <strong>{{ item.sourceName }}</strong> · {{ item.status === 'timeout' ? '超时' : '失败' }} · {{ item.error || '未知错误' }} · <span class="tnum">{{ item.latencyMs }}ms</span>
      </p>
    </div>

    <p v-if="error" class="error-banner">{{ error }}</p>

    <!-- 主内容：默认全宽展示，点击结果后按需滑出右侧详情抽屉 -->
    <div class="sr-workspace" :class="{ 'has-detail': Boolean(detail) }">
      <div class="sr-results">
        <template v-if="hasResults">
          <!-- 直播命中横卡条 -->
          <section v-if="visibleLiveMatches.length" class="sr-card sr-group">
            <div class="sr-group-head">
              <div class="sr-group-title">
                <strong>直播频道命中</strong>
                <span class="sr-badge accent tnum">{{ visibleLiveMatches.length }} 项</span>
              </div>
              <button v-if="visibleLiveMatches.length > 6" class="sr-ghost-btn" @click="expandedLive = !expandedLive">
                {{ expandedLive ? '收起' : `展开全部 ${visibleLiveMatches.length} 项 →` }}
              </button>
            </div>
            <div class="sr-live-grid">
              <div v-for="item in expandedLive ? visibleLiveMatches : visibleLiveMatches.slice(0, 6)" :key="item.sourceId + item.channelId" class="sr-live-card">
                <div class="sr-live-copy">
                  <strong>{{ item.name }}</strong>
                  <small>{{ item.group }} · {{ item.sourceName }}</small>
                </div>
                <button class="sr-op-btn active" @click="playLive(item)">观看</button>
              </div>
            </div>
          </section>

          <!-- 点播来源分组结果 -->
          <section v-for="group in filteredGroups" :key="group.sourceId" class="sr-card sr-group">
            <div class="sr-group-head">
              <div class="sr-group-title">
                <strong>{{ group.sourceName }}</strong>
                <span class="sr-badge good tnum">命中 {{ group.items.length }} 条</span>
                <small v-if="group.latencyMs" class="tnum">响应 {{ group.latencyMs }}ms</small>
              </div>
              <button v-if="group.items.length > PAGE_SIZE" class="sr-ghost-btn" @click="toggleGroup(group)">
                {{ expandedGroups.has(group.sourceId) ? '收起' : `展开全部 ${group.items.length} 条 →` }}
              </button>
            </div>
            <div class="sr-poster-grid">
              <button
                v-for="item in visibleGroupItems(group)"
                :key="item.id"
                class="sr-poster-card"
                :class="{ selected: detailSource === group.sourceId && detail?.id === item.id }"
                @click="open(group.sourceId, item)"
              >
                <div class="sr-poster-box">
                  <PosterImage :src="item.poster" :alt="item.name + ' 海报'" />
                  <span v-if="item.remark" class="sr-ep">{{ item.remark }}</span>
                </div>
                <strong class="sr-poster-title">
                  <template v-for="(part, idx) in highlightParts(item.name)" :key="idx">
                    <mark v-if="part.hit">{{ part.text }}</mark>
                    <template v-else>{{ part.text }}</template>
                  </template>
                </strong>
              </button>
            </div>
          </section>
        </template>

        <div v-else-if="!loading && keyword.trim()" class="sr-card sr-empty">
          <AppIcon name="nav-search" :size="24" />
          <h3>没有搜索到成功结果</h3>
          <p>上方状态条已区分空结果、失败与超时来源，可据此调整关键词或切换指定来源。</p>
        </div>
        <div v-else-if="!loading" class="sr-card sr-empty">
          <AppIcon name="nav-search" :size="24" />
          <h3>输入关键词开始全局聚合搜索</h3>
          <p>将并行检索所有已启用点播源与直播频道，点击结果后按需滑出选集抽屉。</p>
        </div>
      </div>

      <!-- 按需滑出右侧详情抽屉 -->
      <aside v-if="detail" class="sr-card sr-drawer">
        <div class="sr-drawer-head">
          <span class="sr-badge accent">选集详情抽屉</span>
          <button class="sr-btn sr-btn-icon" aria-label="关闭详情" @click="detail = null"><AppIcon name="action-close" :size="14" /></button>
        </div>
        <div class="sr-drawer-body">
          <div class="sr-detail-top">
            <div class="sr-detail-poster">
              <PosterImage :src="detail.poster" :alt="detail.name + ' 海报'" />
            </div>
            <div class="sr-detail-info">
              <h2>{{ detail.name }}</h2>
              <small>{{ detailSourceName }}</small>
              <button class="sr-btn sr-btn-sm" @click="toggleFavorite">
                <AppIcon :name="favorite ? 'nav-star-filled' : 'nav-star'" :size="14" />{{ favorite ? '已收藏' : '加入收藏' }}
              </button>
            </div>
          </div>
          <p class="description-text">{{ descriptionText || '该来源未提供简介。' }}</p>
          <div v-if="episodeFlags.length > 1" class="sr-routes">
            <strong>播放线路</strong>
            <div class="sr-route-pills">
              <button v-for="flag in episodeFlags" :key="flag" class="sr-chip-btn" :class="{ active: selectedFlag === flag }" @click="selectedFlag = flag">
                {{ flag }}
              </button>
            </div>
          </div>
          <div class="sr-ep-section">
            <div class="sr-ep-head">
              <strong>剧集列表</strong>
              <span class="tnum">{{ visibleEpisodes.length }} 集</span>
            </div>
            <div class="sr-ep-grid">
              <button
                v-for="(episode, index) in visibleEpisodes"
                :key="episode.flag + episode.id"
                class="sr-op-btn"
                :title="episode.name || String(index + 1)"
                @click="play(episode.flag, episode.id, episode.name)"
              >
                {{ episode.name || index + 1 }}
              </button>
            </div>
          </div>
        </div>
      </aside>
    </div>
  </section>
</template>

<style scoped>
.search-page {
  display: flex;
  flex-direction: column;
  gap: 11px;
}
.tnum {
  font-variant-numeric: tabular-nums;
}
.sr-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  flex-wrap: wrap;
}
.sr-head h1 {
  margin: 0;
  font-size: calc(23px * var(--font-scale, 1));
  line-height: 1.2;
}
.sr-head p {
  margin: 3px 0 0;
  font-size: 12px;
  color: var(--muted);
}
.sr-head-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.sr-search-wrap {
  height: 34px;
  width: 340px;
  max-width: 100%;
  display: flex;
  align-items: center;
  gap: 7px;
  padding: 0 10px;
  border-radius: 8px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--muted);
}
.sr-search-wrap:focus-within {
  border-color: var(--accent);
}
.sr-search-wrap input {
  border: 0;
  background: transparent;
  outline: none;
  width: 100%;
  min-width: 0;
  font-size: 13px;
  color: var(--text);
}
.sr-clear {
  border: 0;
  background: transparent;
  color: var(--muted);
  cursor: pointer;
  display: grid;
  place-items: center;
}
.sr-input {
  height: 34px;
  padding: 0 10px;
  border-radius: 8px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 12.5px;
}
.sr-btn {
  height: 34px;
  padding: 0 13px;
  border-radius: 8px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 12.5px;
  font-weight: 500;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  white-space: nowrap;
  cursor: pointer;
}
.sr-btn-primary {
  background: var(--accent);
  border-color: var(--accent);
  color: var(--on-accent);
  font-weight: 600;
}
.sr-btn-sm {
  height: 28px;
  padding: 0 10px;
  font-size: 12px;
}
.sr-btn-icon {
  width: 28px;
  height: 28px;
  padding: 0;
}
.sr-card {
  background: var(--surface);
  border: 1px solid var(--line);
  border-radius: var(--radius-l, 12px);
  box-shadow: var(--shadow);
}
.sr-suggest-card {
  padding: 10px 14px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.sr-suggest-row {
  display: flex;
  align-items: center;
  gap: 7px;
  flex-wrap: wrap;
}
.sr-suggest-row.bordered {
  padding-top: 7px;
  border-top: 1px solid var(--line-soft);
}
.sr-suggest-label {
  font-size: 11.5px;
  font-weight: 600;
  color: var(--muted);
}
.sr-chip {
  display: inline-flex;
  align-items: center;
  height: 26px;
  border-radius: 999px;
  border: 1px solid var(--line-soft);
  background: var(--surface);
  overflow: hidden;
}
.sr-chip.active {
  background: var(--accent-soft);
  border-color: color-mix(in srgb, var(--accent) 44%, transparent);
}
.sr-chip button {
  border: 0;
  background: transparent;
  padding: 0 7px 0 10px;
  font-size: 12px;
  cursor: pointer;
}
.sr-chip-x {
  padding: 0 8px 0 2px !important;
  color: var(--muted);
}
.sr-chip-btn {
  height: 26px;
  padding: 0 10px;
  border-radius: 999px;
  border: 1px solid var(--line-soft);
  background: var(--surface);
  color: var(--muted);
  font-size: 12px;
  cursor: pointer;
}
.sr-chip-btn.active {
  background: var(--accent-soft);
  border-color: color-mix(in srgb, var(--accent) 44%, transparent);
  color: var(--accent-strong);
  font-weight: 600;
}
.sr-ghost-btn {
  border: 0;
  background: transparent;
  color: var(--accent-strong);
  font-size: 12px;
  font-weight: 600;
  cursor: pointer;
}
.sr-status-bar {
  padding: 8px 14px;
  border-radius: 10px;
  background: color-mix(in srgb, var(--surface) 88%, var(--accent-soft));
  border: 1px solid var(--line);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
  font-size: 12.5px;
}
.sr-status-left {
  display: flex;
  align-items: center;
  gap: 9px;
  flex-wrap: wrap;
}
.sr-failed-box {
  padding: 10px 14px;
  display: flex;
  flex-direction: column;
  gap: 5px;
  font-size: 12px;
  color: var(--muted);
}
.sr-failed-box p {
  margin: 0;
}
.sr-badge {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 2px 8px;
  border-radius: 6px;
  font-size: 11px;
  font-weight: 600;
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
  color: var(--muted);
  white-space: nowrap;
}
.sr-badge.clickable {
  cursor: pointer;
}
.sr-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: currentColor;
}
.sr-badge.good {
  color: var(--good);
  background: color-mix(in srgb, var(--good) 12%, var(--surface));
  border-color: color-mix(in srgb, var(--good) 34%, var(--line-soft));
}
.sr-badge.warn {
  color: var(--warn);
  background: color-mix(in srgb, var(--warn) 13%, var(--surface));
  border-color: color-mix(in srgb, var(--warn) 36%, var(--line-soft));
}
.sr-badge.accent {
  color: var(--accent-strong);
  background: var(--accent-soft);
  border-color: color-mix(in srgb, var(--accent) 30%, transparent);
}
.sr-workspace {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: 12px;
  align-items: start;
}
.sr-workspace.has-detail {
  grid-template-columns: minmax(0, 1fr) 332px;
}
.sr-results {
  display: flex;
  flex-direction: column;
  gap: 11px;
  min-width: 0;
}
.sr-group {
  padding: 12px 14px;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.sr-group-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}
.sr-group-title {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.sr-group-title strong {
  font-size: 13.5px;
}
.sr-group-title small {
  font-size: 11.5px;
  color: var(--muted);
}
.sr-live-grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 10px;
}
.sr-live-card {
  padding: 9px 11px;
  border-radius: 9px;
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}
.sr-live-copy {
  min-width: 0;
}
.sr-live-copy strong {
  display: block;
  font-size: 12.5px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.sr-live-copy small {
  display: block;
  font-size: 11px;
  color: var(--muted);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.sr-poster-grid {
  display: grid;
  grid-template-columns: repeat(6, minmax(0, 1fr));
  gap: 12px;
}
.sr-workspace.has-detail .sr-poster-grid {
  grid-template-columns: repeat(5, minmax(0, 1fr));
}
.sr-poster-card {
  display: flex;
  flex-direction: column;
  gap: 5px;
  min-width: 0;
  padding: 0;
  border: 0;
  background: transparent;
  text-align: left;
  color: inherit;
  cursor: pointer;
}
.sr-poster-box {
  position: relative;
  aspect-ratio: 2 / 2.65;
  border-radius: 9px;
  overflow: hidden;
  border: 1px solid var(--line-soft);
  background: var(--surface-2);
}
.sr-poster-card.selected .sr-poster-box {
  outline: 2px solid var(--accent);
  outline-offset: 2px;
}
.sr-poster-box img {
  width: 100%;
  height: 100%;
  object-fit: cover;
  display: block;
}
.sr-poster-fallback {
  position: absolute;
  inset: 0;
  display: grid;
  place-items: center;
  color: var(--muted);
}
.sr-ep {
  position: absolute;
  right: 6px;
  top: 6px;
  max-width: calc(100% - 12px);
  padding: 2px 6px;
  border-radius: 5px;
  font-size: 10px;
  font-weight: 600;
  background: rgba(16, 24, 19, 0.78);
  color: #edf5ef;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.sr-poster-title {
  font-size: 12.5px;
  font-weight: 600;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.sr-poster-title :deep(mark) {
  background: var(--accent-soft);
  color: var(--accent-strong);
  padding: 0 2px;
  border-radius: 3px;
}
.sr-drawer {
  position: sticky;
  top: 0;
  max-height: calc(100vh - 110px);
  display: flex;
  flex-direction: column;
  overflow: hidden;
}
.sr-drawer-head {
  padding: 10px 13px;
  border-bottom: 1px solid var(--line-soft);
  display: flex;
  align-items: center;
  justify-content: space-between;
}
.sr-drawer-body {
  padding: 13px;
  display: flex;
  flex-direction: column;
  gap: 10px;
  overflow: auto;
}
.sr-detail-top {
  display: grid;
  grid-template-columns: 82px 1fr;
  gap: 11px;
  align-items: start;
}
.sr-detail-poster {
  position: relative;
  aspect-ratio: 2 / 3;
  border-radius: 8px;
  overflow: hidden;
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
}
.sr-detail-poster img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}
.sr-detail-info {
  display: flex;
  flex-direction: column;
  gap: 6px;
  min-width: 0;
}
.sr-detail-info h2 {
  margin: 0;
  font-size: 16px;
  line-height: 1.25;
}
.sr-detail-info small {
  font-size: 11.5px;
  color: var(--muted);
}
.description-text {
  margin: 0;
  font-size: 12px;
  color: var(--muted);
  line-height: 1.55;
  white-space: pre-line;
  overflow-wrap: anywhere;
}
.sr-routes,
.sr-ep-section {
  border-top: 1px solid var(--line-soft);
  padding-top: 9px;
  display: flex;
  flex-direction: column;
  gap: 7px;
}
.sr-routes strong,
.sr-ep-head strong {
  font-size: 12.5px;
}
.sr-route-pills {
  display: flex;
  flex-wrap: wrap;
  gap: 5px;
}
.sr-ep-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  font-size: 11.5px;
  color: var(--muted);
}
.sr-ep-grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 6px;
}
.sr-op-btn {
  min-height: 28px;
  padding: 4px 8px;
  border-radius: 6px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 11.5px;
  font-weight: 500;
  cursor: pointer;
  word-break: break-word;
}
.sr-op-btn.active {
  border-color: color-mix(in srgb, var(--accent) 44%, transparent);
  background: var(--accent-soft);
  color: var(--accent-strong);
  font-weight: 650;
}
.sr-empty {
  padding: 44px 20px;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 8px;
  text-align: center;
  color: var(--muted);
}
.sr-empty h3,
.sr-empty p {
  margin: 0;
}
@container desktop-content (max-width: 1020px) {
  .sr-poster-grid,
  .sr-workspace.has-detail .sr-poster-grid {
    grid-template-columns: repeat(4, minmax(0, 1fr));
  }
  .sr-live-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
  .sr-workspace.has-detail {
    grid-template-columns: minmax(0, 1fr);
  }
}
</style>
