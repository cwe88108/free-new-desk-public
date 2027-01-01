<script setup lang="ts">
import { categoryGroup, categoryShortcutCandidates, categoryShortcutTarget, cmsCategoryCandidates } from '@free-new-desk/contracts';
import { descriptionToText } from '../description-text';
import { extractLocalConfigUrl } from '../desktop-bridge';
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import AppIcon from '../components/AppIcon.vue';
import PosterImage from '../components/PosterImage.vue';
import type { CompanionDialogSnapshot, DetailResult, HomeResult, SourceConfig, VideoCard } from '@free-new-desk/contracts';
import { isVodFavorite, toggleVodFavorite } from '../favorites';
import { emitPlaybackStage } from '../playback-events';
import { usePageStateStore } from '../stores/page-state';
import { usePlaybackSessionStore } from '../stores/playback-session';
import { useToastStore } from '../stores/toast';
import { useSourceChanges } from '../source-changes';

useSourceChanges(refreshSourceList);
let sourceListGeneration = 0;

async function refreshSourceList() {
  const generation = ++sourceListGeneration;
  try {
    const [values] = await Promise.all([window.desktop.source.list(), loadCustomSourceOrder()]);
    if (generation !== sourceListGeneration) return;
    const previous = sources.value.find((item) => item.id === sourceId.value);
    sources.value = values;
    if (!enabledSources.value.some((item) => item.id === sourceId.value)) sourceId.value = enabledSources.value[0]?.id ?? '';
    const current = sources.value.find((item) => item.id === sourceId.value);
    if (JSON.stringify(previous) !== JSON.stringify(current)) {
      if (sourceId.value) await loadSource(false);
      else {
        browseGeneration++;
        detailGeneration++;
        items.value = [];
        homeMeta.value = null;
        detail.value = null;
        loading.value = false;
      }
    }
  } catch (value) {
    error.value = value instanceof Error ? value.message : String(value);
  }
}

const router = useRouter();
const route = useRoute();
const pageState = usePageStateStore();
const playbackSession = usePlaybackSessionStore();
const toast = useToastStore();
const preparingId = ref('');
const playBusy = ref(false);
const actionDialog = ref<CompanionDialogSnapshot | null>(null);
const actionDialogBusy = ref(false);
const actionDialogTitle = ref('');
const actionDialogInputs = ref<Record<string, string>>({});
const actionDialogEl = ref<HTMLDialogElement | null>(null);
const sourceOrder = ref<string[]>([]);
let actionDialogPollTimer: ReturnType<typeof setInterval> | undefined;

function stopActionDialogPoll() {
  if (actionDialogPollTimer) {
    clearInterval(actionDialogPollTimer);
    actionDialogPollTimer = undefined;
  }
}

function startActionDialogPollIfNeeded(snap: CompanionDialogSnapshot | null) {
  stopActionDialogPoll();
  if (!snap?.open || !snap.images?.length || !window.desktop.companion?.dialogSnapshot) return;
  actionDialogPollTimer = setInterval(async () => {
    if (actionDialogBusy.value || !actionDialog.value?.open) return;
    try {
      const latest = await window.desktop.companion?.dialogSnapshot?.();
      if (!latest || !actionDialog.value?.open) return;
      if (!latest.open) {
        applyActionDialogSnapshot(null, true);
      } else if (JSON.stringify(latest) !== JSON.stringify(actionDialog.value)) {
        actionDialog.value = latest;
        if (!latest.images?.length) stopActionDialogPoll();
      }
    } catch {
      /* ignore transient poll errors */
    }
  }, 1500);
}

function syncActionDialogInputs(snap: CompanionDialogSnapshot | null) {
  const next: Record<string, string> = {};
  if (snap) {
    for (const inp of snap.inputs) next[inp.nodeId] = inp.text ?? '';
  }
  actionDialogInputs.value = next;
}

function applyActionDialogSnapshot(snap: CompanionDialogSnapshot | null, refreshIfClosed = false) {
  if (snap && snap.open) {
    actionDialog.value = snap;
    syncActionDialogInputs(snap);
    startActionDialogPollIfNeeded(snap);
    void nextTick(() => {
      const el = actionDialogEl.value;
      if (el && !el.open) el.showModal();
    });
  } else {
    stopActionDialogPoll();
    const wasOpen = Boolean(actionDialog.value?.open);
    actionDialog.value = null;
    actionDialogInputs.value = {};
    const el = actionDialogEl.value;
    if (el?.open) el.close();
    if (wasOpen && refreshIfClosed) {
      toast.success('配置已更新', '正在刷新当前页面状态…');
      if (mode.value === 'category' && categoryId.value) void loadCategory(categoryPage.value, true);
      else void loadHome(true);
    }
  }
}

const actionDialogTexts = computed(() => {
  const snap = actionDialog.value;
  if (!snap) return [];
  const seen = new Set<string>([snap.title, snap.subtitle ?? ''].filter(Boolean));
  const out: string[] = [];
  for (const line of snap.texts) {
    const clean = line.trim();
    if (!clean || seen.has(clean)) continue;
    seen.add(clean);
    out.push(clean);
  }
  return out;
});

const actionDialogConfigUrl = computed(() => {
  const snap = actionDialog.value;
  if (!snap) return null;
  const fromSub = extractLocalConfigUrl(snap.subtitle) ?? extractLocalConfigUrl(snap.title);
  if (fromSub) return fromSub;
  for (const line of actionDialogTexts.value) {
    const u = extractLocalConfigUrl(line);
    if (u) return u;
  }
  for (const item of snap.items ?? []) {
    const u = extractLocalConfigUrl(item.subtitle) ?? extractLocalConfigUrl(item.title);
    if (u) return u;
  }
  return null;
});

async function loadCustomSourceOrder() {
  try {
    const settings = await window.desktop.settings.list();
    const parsed = JSON.parse(settings['source.order'] ?? '[]') as unknown;
    sourceOrder.value = Array.isArray(parsed) ? parsed.filter((item): item is string => typeof item === 'string') : [];
  } catch {
    sourceOrder.value = [];
  }
}

const showFilters = ref(false);
const showManualCategory = ref(false);
const contextItem = ref<VideoCard | null>(null);
const contextX = ref(0);
const contextY = ref(0);
const sources = ref<SourceConfig[]>([]);
const sourceId = ref('');
const items = ref<VideoCard[]>([]);
const homeMeta = ref<HomeResult | null>(null);
const detail = ref<DetailResult | null>(null);
const favorite = ref(false);
const keyword = ref('');
const loading = ref(false);
const loadingMore = ref(false);
const hasKnownTotalPages = ref(false);
const error = ref('');
const categoryId = ref('');
const manualCategoryId = ref('');
const categoryPage = ref(1);
const categoryHasMore = ref(false);
const totalPages = ref(1);
const totalItems = ref<number | null>(null);
const pageInput = ref(1);
const filterValues = ref<Record<string, string>>({});
const mode = ref<'home' | 'category' | 'search'>('home');
const viewMode = ref<'grid' | 'list'>(localStorage.getItem('vod.viewMode') === 'list' ? 'list' : 'grid');
const selectedFlag = ref('');
const nowPlaying = ref<{ videoId: string; episodeId: string } | null>(null);
const sortMode = ref<'default' | 'rating' | 'newest' | 'popular' | 'name'>('default');
const episodePage = ref(1);
const fixedCategories = ['全部', '电影', '剧集', '综艺', '动漫', '纪录片', '短剧'];
let searchTimer: ReturnType<typeof setTimeout> | undefined;

const displayedError = computed(() =>
  error.value.includes('[SOURCE_NETWORK_ERROR]')
    ? '无法连接当前来源，请检查来源地址与网络连接后重试。（SOURCE_NETWORK_ERROR）'
    : error.value,
);

function setViewMode(next: 'grid' | 'list') {
  viewMode.value = next;
  localStorage.setItem('vod.viewMode', next);
}

interface VodSession {
  categoryId?: string;
  page?: number;
  filters?: Record<string, string>;
  sortMode?: typeof sortMode.value;
  showFilters?: boolean;
  detailId?: string | undefined;
}
interface PendingVodPlayback {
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
}
interface VodPageSnapshot {
  sources: SourceConfig[];
  sourceId: string;
  items: VideoCard[];
  homeMeta: HomeResult | null;
  detail: DetailResult | null;
  favorite: boolean;
  categoryId: string;
  manualCategoryId: string;
  categoryPage: number;
  categoryHasMore: boolean;
  totalPages: number;
  totalItems: number | null;
  pageInput: number;
  filterValues: Record<string, string>;
  mode: 'home' | 'category' | 'search';
  sortMode: 'default' | 'rating' | 'newest' | 'popular' | 'name';
  episodePage: number;
  selectedFlag: string;
  showFilters: boolean;
}

function sessionKey(id = sourceId.value) {
  return `vod.session.${id}`;
}
function readSession(id: string): VodSession {
  try {
    const value = JSON.parse(localStorage.getItem(sessionKey(id)) ?? '{}') as VodSession;
    return value && typeof value === 'object' ? value : {};
  } catch {
    return {};
  }
}
function saveSession(extra: Partial<VodSession> = {}) {
  if (!sourceId.value) return;
  const value: VodSession = {
    categoryId: categoryId.value,
    page: categoryPage.value,
    filters: { ...filterValues.value },
    sortMode: sortMode.value,
    showFilters: showFilters.value,
    ...extra,
  };
  localStorage.setItem(sessionKey(), JSON.stringify(value));
  localStorage.setItem('vod.sourceId', sourceId.value);
}
function savePendingPlayback(value: PendingVodPlayback) {
  localStorage.setItem('vod.pendingPlayback', JSON.stringify(value));
}
function clearPendingPlayback(requestId: string) {
  try {
    const pending = JSON.parse(localStorage.getItem('vod.pendingPlayback') ?? 'null') as Partial<PendingVodPlayback> | null;
    if (pending?.requestId === requestId) localStorage.removeItem('vod.pendingPlayback');
  } catch {
    localStorage.removeItem('vod.pendingPlayback');
  }
}

const sortedItems = computed(() => {
  if (findSortOption(sortMode.value)) return items.value;
  return items.value
    .map((item, index) => ({ item, index }))
    .sort((a, b) => {
      let order = 0;
      if (sortMode.value === 'name') order = a.item.name.localeCompare(b.item.name);
      else if (sortMode.value === 'rating') order = (Number(b.item.rating) || 0) - (Number(a.item.rating) || 0);
      else if (sortMode.value === 'popular')
        order = (Number(b.item.remark?.match(/\d+/)?.[0]) || 0) - (Number(a.item.remark?.match(/\d+/)?.[0]) || 0);
      return order || a.index - b.index;
    })
    .map((entry) => entry.item);
});

const missingCategories = computed(() =>
  fixedCategories.slice(1).filter((name) => !categories.value.some((item) => categoryGroup(item.name) === categoryGroup(name))),
);
const pagedEpisodes = computed(() => visibleEpisodes.value.slice((episodePage.value - 1) * 20, episodePage.value * 20));
const episodePages = computed(() => Math.max(1, Math.ceil(visibleEpisodes.value.length / 20)));
const enabledSources = computed(() => {
  const enabled = sources.value.filter((source) => source.enabled);
  if (!sourceOrder.value.length) return enabled;
  const ranks = new Map<string, number>();
  sourceOrder.value.forEach((id, index) => {
    if (!ranks.has(id)) ranks.set(id, index);
  });
  return enabled
    .map((source, idx) => ({ source, idx }))
    .sort((a, b) => (ranks.get(a.source.id) ?? 1000000 + a.idx) - (ranks.get(b.source.id) ?? 1000000 + b.idx))
    .map((entry) => entry.source);
});
const selectedSource = computed(() => sources.value.find((source) => source.id === sourceId.value));
const categories = computed(() => homeMeta.value?.categories ?? []);
const activeFilters = computed(() => (categoryId.value ? homeMeta.value?.filters?.[categoryId.value] ?? [] : []));
const displayFilters = computed(() => {
  const values = [...activeFilters.value];
  const fallback = [
    { key: 'class', name: '类型', options: ['剧情', '喜剧', '动作', '爱情', '科幻', '悬疑', '惊悚', '犯罪', '冒险', '奇幻', '动画', '纪录片'].map((value) => ({ label: value, value })) },
    { key: 'area', name: '地区', options: ['中国大陆', '中国香港', '中国台湾', '美国', '英国', '法国', '日本', '韩国', '印度', '泰国', '其他'].map((value) => ({ label: value, value })) },
    { key: 'year', name: '年份', options: ['2026', '2025', '2024', '2023', '2022', '2021', '2020', '2010年代', '2000年代', '更早'].map((value) => ({ label: value, value })) },
  ];
  for (const item of fallback) if (!values.some((value) => value.key === item.key)) values.push(item);
  return values;
});
const episodeFlags = computed(() => [...new Set(detail.value?.episodes.map((item) => item.flag) ?? [])]);
const visibleEpisodes = computed(() => detail.value?.episodes.filter((item) => !selectedFlag.value || item.flag === selectedFlag.value) ?? []);
const pageButtons = computed(() => {
  const maxPage = hasKnownTotalPages.value ? totalPages.value : Math.max(categoryPage.value, categoryHasMore.value ? categoryPage.value + 1 : categoryPage.value);
  const start = Math.max(1, categoryPage.value - 2);
  const end = Math.min(maxPage, categoryPage.value + 2);
  return Array.from({ length: Math.max(0, end - start + 1) }, (_, index) => start + index);
});
const firstPageButton = computed(() => pageButtons.value[0] ?? 1);
const lastPageButton = computed(() => pageButtons.value.at(-1) ?? 1);
const nextPageAvailable = computed(() => mode.value === 'category' && items.value.length > 0 && (categoryHasMore.value || (hasKnownTotalPages.value && categoryPage.value < totalPages.value)));

watch(visibleEpisodes, () => {
  episodePage.value = Math.min(Math.max(1, episodePage.value), episodePages.value);
});
function selectEpisodeFlag(flag: string) {
  selectedFlag.value = flag;
  episodePage.value = 1;
}

let browseGeneration = 0;
let detailGeneration = 0;
type BrowseRequest = { sourceId: string; generation: number };
function currentBrowse(request: BrowseRequest) {
  return request.sourceId === sourceId.value && request.generation === browseGeneration;
}
function clearDetail(persist: boolean | MouseEvent = true) {
  detailGeneration += 1;
  detail.value = null;
  favorite.value = false;
  selectedFlag.value = '';
  episodePage.value = 1;
  if (persist === true) saveSession({ detailId: undefined });
}
function resetCategory() {
  categoryId.value = '';
  manualCategoryId.value = '';
  categoryPage.value = 1;
  pageInput.value = 1;
  categoryHasMore.value = false;
  totalPages.value = 1;
  hasKnownTotalPages.value = false;
  totalItems.value = null;
  filterValues.value = {};
}

async function loadHome(force = false) {
  if (!sourceId.value) return;
  const request = { sourceId: sourceId.value, generation: ++browseGeneration };
  loading.value = true;
  error.value = '';
  clearDetail(false);
  resetCategory();
  mode.value = 'home';
  try {
    const result = await window.desktop.source.home(request.sourceId, force);
    if (!currentBrowse(request)) return;
    homeMeta.value = result;
    items.value = result.items;
    saveSession({ detailId: detail.value?.id });
    void router.replace({ query: { source: request.sourceId } });
  } catch (value) {
    if (currentBrowse(request)) {
      error.value = value instanceof Error ? value.message : String(value);
      items.value = [];
      homeMeta.value = null;
    }
  } finally {
    if (currentBrowse(request)) loading.value = false;
  }
}

async function loadCategory(page = 1, force = false, parent?: BrowseRequest, shortcutIds: string[] = [], append = false) {
  if (!sourceId.value || !categoryId.value) return;
  if (append && (loading.value || loadingMore.value)) return;
  const request = parent ?? { sourceId: sourceId.value, generation: ++browseGeneration };
  if (!currentBrowse(request)) return;
  const requested = categoryId.value;
  const source = selectedSource.value;
  const cms = source && ['T0_XML', 'T1_JSON'].includes(source.kind);
  const candidates = cms ? (shortcutIds.length > 1 ? shortcutIds : cmsCategoryCandidates(categories.value, requested)) : [requested];
  const target = candidates[0] ?? requested;
  if (target !== requested) {
    categoryId.value = target;
    manualCategoryId.value = target;
    filterValues.value = {};
    page = 1;
    append = false;
  }
  let category = target;
  const filtersSnapshot = { ...filterValues.value };
  if (append) loadingMore.value = true;
  else loading.value = true;
  error.value = '';
  if (!parent && !append) clearDetail(false);
  mode.value = 'category';
  try {
    const entries = Object.entries(filtersSnapshot).filter(([, value]) => value !== '');
    let combinations: Array<Record<string, string>> = [{}];
    for (const [key, value] of entries) {
      const options = value.split(',').filter(Boolean);
      combinations = combinations.flatMap((base) => options.map((option) => ({ ...base, [key]: option }))).slice(0, 20);
    }
    const filterRequests = combinations.length ? combinations : [{}];
    let results: Awaited<ReturnType<typeof window.desktop.source.category>>[] = [];
    for (let offset = 0; offset < filterRequests.length; offset += 4) {
      if (!currentBrowse(request)) return;
      const batch = filterRequests.slice(offset, offset + 4);
      results.push(...(await Promise.all(batch.map((filters) => window.desktop.source.category(request.sourceId, category, Math.max(1, page), filters, force)))));
    }
    if (!currentBrowse(request)) return;
    if (page === 1 && !append && !entries.length && results.every((value) => value.items.length === 0)) {
      const fallback = candidates.slice(1, 4);
      if (target !== requested && !source?.categories?.length) fallback.push(requested);
      for (const id of fallback) {
        let alternate;
        try {
          alternate = await window.desktop.source.category(request.sourceId, id, 1, {}, force);
        } catch {
          /* keep original */
        }
        if (!currentBrowse(request)) return;
        if (alternate?.items.length) {
          category = id;
          results = [alternate];
          break;
        }
      }
    }
    if (category !== categoryId.value) {
      categoryId.value = category;
      manualCategoryId.value = category;
    }
    if (category !== requested) toast.info(`已打开下级分类：${categories.value.find((item) => item.id === category)?.name ?? category}`);
    const fetchedItems = [...new Map(results.flatMap((value) => value.items).map((item) => [item.id, item])).values()];
    const validTotalPages = results
      .map((value) => value.totalPages)
      .filter((n): n is number => typeof n === 'number' && Number.isFinite(n) && n > 0 && n < 1_000_000);
    const knownTotal = validTotalPages.length > 0;
    const rawTotalItems = results.length === 1 ? results[0]?.totalItems : undefined;
    const saneTotalItems = typeof rawTotalItems === 'number' && rawTotalItems > 0 && rawTotalItems < 1_000_000 ? rawTotalItems : null;
    const resolvedPage = results[0]?.page ?? page;
    let hasMore = results.some((value) => value.hasMore);

    if (append) {
      const existingIds = new Set(items.value.map((item) => item.id));
      const added = fetchedItems.filter((item) => !existingIds.has(item.id));
      if (added.length === 0) {
        hasMore = false;
        toast.info('已加载当前分类全部资源');
      } else {
        items.value = [...items.value, ...added];
      }
    } else {
      items.value = fetchedItems;
    }

    categoryPage.value = resolvedPage;
    pageInput.value = resolvedPage;
    hasKnownTotalPages.value = knownTotal;
    categoryHasMore.value = hasMore;
    totalPages.value = knownTotal ? Math.max(resolvedPage, ...validTotalPages) : Math.max(1, hasMore ? resolvedPage + 1 : resolvedPage);
    totalItems.value = saneTotalItems;
    saveSession({ detailId: detail.value?.id });
    void router.replace({ query: { source: request.sourceId, category, page: String(resolvedPage) } });
  } catch (value) {
    if (currentBrowse(request)) {
      error.value = value instanceof Error ? value.message : String(value);
      if (!append) items.value = [];
    }
  } finally {
    if (currentBrowse(request)) {
      loading.value = false;
      loadingMore.value = false;
    }
  }
}

async function loadMoreCategory() {
  if (!nextPageAvailable.value || loading.value || loadingMore.value) return;
  await loadCategory(categoryPage.value + 1, false, undefined, [], true);
}

function toggleFilter(key: string, value: string) {
  const current = new Set((filterValues.value[key] ?? '').split(',').filter(Boolean));
  current.has(value) ? current.delete(value) : current.add(value);
  filterValues.value[key] = [...current].join(',');
  void applyFilters();
}
async function selectStandardCategory(name: string) {
  const ids = categoryShortcutCandidates(categories.value, name);
  if (ids[0]) await selectCategory(ids[0], ids);
}
async function selectCategory(id: string, shortcutIds: string[] = []) {
  categoryId.value = id;
  manualCategoryId.value = id;
  categoryPage.value = 1;
  pageInput.value = 1;
  filterValues.value = {};
  await loadCategory(1, false, undefined, shortcutIds);
}
async function openManualCategory() {
  const id = manualCategoryId.value.trim();
  if (!id) return;
  categoryId.value = id;
  filterValues.value = {};
  showManualCategory.value = false;
  await loadCategory(1);
}
async function applyFilters() {
  await loadCategory(1);
}
async function jumpPage() {
  const requested = Math.floor(pageInput.value || 1);
  if (requested < 1 || (hasKnownTotalPages.value && requested > totalPages.value)) {
    error.value = hasKnownTotalPages.value ? `页码必须在 1–${totalPages.value} 之间` : '页码必须大于等于 1';
    return;
  }
  await loadCategory(requested);
}
async function toggleFiltersPanel() {
  const next = !showFilters.value;
  showFilters.value = next;
  if (next && !categoryId.value && categories.value.length) {
    await selectCategory(categories.value[0]!.id);
    showFilters.value = true;
  }
  saveSession();
}
function scheduleSearch() {
  if (searchTimer) clearTimeout(searchTimer);
  searchTimer = setTimeout(() => {
    if (keyword.value.trim()) void router.push({ path: '/search', query: { q: keyword.value.trim() } });
  }, 300);
}
async function search() {
  const value = keyword.value.trim();
  if (!value) return;
  await router.push({ path: '/search', query: { q: value } });
}

async function loadSource(force = false) {
  if (!sourceId.value) return;
  const request = { sourceId: sourceId.value, generation: ++browseGeneration };
  localStorage.setItem('vod.sourceId', request.sourceId);
  const saved = readSession(request.sourceId);
  clearDetail(false);
  const restoreGeneration = detailGeneration;
  items.value = [];
  homeMeta.value = null;
  loading.value = true;
  error.value = '';
  try {
    const home = await window.desktop.source.home(request.sourceId, force);
    if (!currentBrowse(request)) return;
    homeMeta.value = home;
    showFilters.value = Boolean(saved.showFilters);
    sortMode.value = saved.sortMode ?? 'default';
    categoryId.value = saved.categoryId ?? '';
    manualCategoryId.value = categoryId.value;
    filterValues.value = saved.filters ?? {};
    if (categoryId.value) await loadCategory(Math.max(1, saved.page ?? 1), force, request);
    else if (home.items.length === 0 && home.categories?.length && /配置|设置|config/i.test(`${selectedSource.value?.name ?? ''} ${selectedSource.value?.id ?? ''}`)) {
      categoryId.value = home.categories[0]!.id;
      manualCategoryId.value = categoryId.value;
      await loadCategory(1, force, request);
    } else {
      mode.value = 'home';
      items.value = home.items;
      categoryPage.value = 1;
      pageInput.value = 1;
      totalItems.value = null;
      categoryHasMore.value = false;
      totalPages.value = 1;
    }
    if (!currentBrowse(request) || detailGeneration !== restoreGeneration) return;
    if (saved.detailId) await openVideo({ id: saved.detailId, name: saved.detailId } as VideoCard, force);
    else saveSession({ detailId: undefined });
  } catch (value) {
    if (currentBrowse(request)) {
      error.value = value instanceof Error ? value.message : String(value);
      items.value = [];
      homeMeta.value = null;
    }
  } finally {
    if (currentBrowse(request)) loading.value = false;
  }
}

async function changeSource() {
  await loadSource(false);
}
async function refreshSource() {
  await loadSource(true);
}

async function openVideo(item: VideoCard, force = false, autoOpenConfig = false) {
  const request = ++detailGeneration;
  const source = sourceId.value;
  const current = () => request === detailGeneration && source === sourceId.value;
  detail.value = null;
  favorite.value = false;
  error.value = '';
  try {
    const result = await window.desktop.source.detail(source, [item.id], force);
    if (!current()) return;
    detail.value = result;
    selectedFlag.value = result.episodes[0]?.flag ?? '';
    episodePage.value = 1;
    const selected = await isVodFavorite(source, result.id);
    if (!current()) return;
    favorite.value = selected;
    saveSession({ detailId: result.id });
    if (autoOpenConfig && localConfigUrl.value && (result.episodes.length === 0 || /配置中心|网页配置/i.test(`${item.name} ${result.name}`))) {
      void openConfigWebDialog(localConfigUrl.value, result.name || item.name || '网页配置中心');
    }
  } catch (value) {
    if (current()) error.value = value instanceof Error ? value.message : String(value);
  }
}

function findSortOption(modeValue: typeof sortMode.value) {
  const filter = activeFilters.value.find((item) => /sort|order|排序|按/.test(`${item.key} ${item.name}`.toLowerCase()));
  if (!filter) return null;
  const patterns = { rating: /评分|rating|score/i, newest: /最新|时间|new|time|date/i, popular: /热门|热度|播放|hits|popular/i, name: /名称|name/i };
  const option = modeValue === 'default' ? undefined : filter.options.find((item) => patterns[modeValue].test(`${item.label} ${item.value}`));
  return option ? { filter, option } : null;
}

async function changeSort() {
  if (sortMode.value === 'default') {
    saveSession();
    return;
  }
  const remote = findSortOption(sortMode.value);
  if (remote && categoryId.value) {
    filterValues.value[remote.filter.key] = remote.option.value;
    await loadCategory(1);
    return;
  }
  const supported =
    sortMode.value === 'name' ||
    (sortMode.value === 'rating' && items.value.some((item) => item.rating)) ||
    (sortMode.value === 'popular' && items.value.some((item) => /\d/.test(item.remark ?? '')));
  if (!supported) {
    const label = { rating: '评分', newest: '上架时间', popular: '播放量', name: '名称' }[sortMode.value];
    error.value = `当前来源未提供${label}排序字段，已保持来源默认顺序。`;
    sortMode.value = 'default';
  }
  saveSession();
}

async function toggleFavorite() {
  if (!detail.value || !selectedSource.value) return;
  const request = detailGeneration;
  const source = sourceId.value;
  const item = detail.value;
  try {
    const result = await toggleVodFavorite(source, selectedSource.value.name, item);
    if (request === detailGeneration && source === sourceId.value && detail.value === item) favorite.value = result;
  } catch (value) {
    if (request === detailGeneration && source === sourceId.value) error.value = value instanceof Error ? value.message : String(value);
  }
}

async function play(flag: string, episodeId: string, episodeName: string) {
  const epConfigUrl = extractLocalConfigUrl(episodeId) ?? extractLocalConfigUrl(episodeName);
  if (epConfigUrl) {
    await openConfigWebDialog(epConfigUrl, episodeName || detail.value?.name || '网页配置中心');
    return;
  }
  if (!detail.value || playBusy.value) return;
  playBusy.value = true;
  error.value = '';
  const request = {
    sourceId: sourceId.value,
    videoId: detail.value.id,
    videoName: detail.value.name,
    flag,
    episodeId,
    episodeName,
    ...(detail.value.poster ? { poster: detail.value.poster } : {}),
    episodeListJson: JSON.stringify(detail.value.episodes),
  };
  const pendingRequestId = crypto.randomUUID();
  savePendingPlayback({ requestId: pendingRequestId, createdAt: Date.now(), request, sourceName: selectedSource.value?.name ?? sourceId.value });
  playbackSession.begin({ kind: 'vod', requestId: pendingRequestId, sourceId: sourceId.value, channelId: '', routeIndex: null, routeCount: 0, fullscreen: false, pip: false, lastReason: 'play' });
  nowPlaying.value = { videoId: detail.value.id, episodeId };
  localStorage.setItem('vod.nowPlaying', JSON.stringify(nowPlaying.value));
  emitPlaybackStage('source-resolving', '正在获取点播线路…');
  void window.desktop.playback
    .play(request)
    .then((res) => {
      clearPendingPlayback(pendingRequestId);
      const meta = res as { switchedFromFlag?: string; activeFlag?: string; activeEpisodeId?: string } | undefined;
      const switchedFlag = meta?.switchedFromFlag && meta?.activeFlag ? meta.activeFlag : '';
      emitPlaybackStage('playing', switchedFlag ? `已自动切换至可用线路「${switchedFlag}」` : '媒体已打开');
      if (switchedFlag && detail.value) {
        selectedFlag.value = switchedFlag;
        if (meta?.activeEpisodeId) {
          nowPlaying.value = { videoId: detail.value.id, episodeId: meta.activeEpisodeId };
          localStorage.setItem('vod.nowPlaying', JSON.stringify(nowPlaying.value));
        }
      }
    })
    .catch((value) => {
      const message = value instanceof Error ? value.message : String(value);
      if (message.includes('PLAYBACK_SUPERSEDED')) {
        clearPendingPlayback(pendingRequestId);
        return;
      }
      emitPlaybackStage('failed', '播放失败', message);
      toast.error('播放失败', message);
    })
    .finally(() => {
      playBusy.value = false;
    });
  const navigationStarted = performance.now();
  await router.push('/player');
  const navigationMs = performance.now() - navigationStarted;
  void window.desktop.diagnostics.recordPerformance('playbackNavigationMs', navigationMs).catch(() => false);
  if (window.desktop.app.isUiSmoke() && navigationMs > 150) throw new Error(`Playback navigation exceeded 150ms budget: ${navigationMs.toFixed(1)}ms`);
}

async function openAndPlay(item: VideoCard) {
  if (preparingId.value) return;
  preparingId.value = item.id;
  toast.info(`正在准备播放《${item.name}》…`);
  try {
    await openVideo(item);
    await playFirst();
  } finally {
    preparingId.value = '';
  }
}

async function openContext(event: MouseEvent, item: VideoCard) {
  contextTrigger = event.currentTarget as HTMLElement;
  contextItem.value = item;
  contextX.value = event.clientX;
  contextY.value = event.clientY;
  await nextTick();
  const menu = document.querySelector<HTMLElement>('.vod-context-menu');
  if (!menu || contextItem.value !== item) return;
  const bounds = menu.getBoundingClientRect();
  contextX.value = Math.max(8, Math.min(event.clientX, innerWidth - bounds.width - 8));
  contextY.value = Math.max(8, Math.min(event.clientY, innerHeight - bounds.height - 8));
  menu.querySelector('button')?.focus({ preventScroll: true });
}

async function contextAction(action: 'favorite' | 'copy' | 'play' | 'window') {
  const item = contextItem.value;
  contextItem.value = null;
  if (!item) return;
  if (action === 'copy') await window.desktop.app.action({ copy: item.name });
  else if (action === 'play') await openAndPlay(item);
  else if (action === 'favorite') {
    await openVideo(item);
    await toggleFavorite();
  } else await window.desktop.app.openRoute(`/vod?source=${encodeURIComponent(sourceId.value)}&video=${encodeURIComponent(item.id)}`);
}

let detailTrigger: HTMLElement | null = null;
let contextTrigger: HTMLElement | null = null;

async function runCardAction(item: VideoCard) {
  if (!sourceId.value || !item.action) return;
  if (!window.desktop.source.action) {
    error.value = '当前客户端暂不支持配置动作协议';
    return;
  }
  error.value = '';
  actionDialogBusy.value = true;
  actionDialogTitle.value = item.name || '配置中心';
  try {
    const res = await window.desktop.source.action(sourceId.value, item.action);
    const urlFromData = extractLocalConfigUrl(res?.data);
    if (urlFromData) {
      await openConfigWebDialog(urlFromData, item.name || '网页配置中心');
      return;
    }
    if (res?.dialog?.open) {
      applyActionDialogSnapshot(res.dialog, false);
      return;
    }
    if (res?.needsForeground) {
      const hint = 'Android 伴侣当前处于后台，系统拦截了配置弹窗。请在电视盒子/手机上打开「Free New Desk 伴侣」界面（或在伴侣端开启“显示在其他应用上层”权限）后再点此项。';
      error.value = hint;
      toast.error('伴侣端在后台，无法弹出配置窗', hint);
      return;
    }
    const text = String(res?.data ?? '').trim();
    if (text) {
      toast.info(item.name || '配置提示', text.slice(0, 200));
    } else {
      toast.info(item.name || '配置中心', '操作已发送至伴侣端；如该项包含子配置请稍后刷新查看状态。');
    }
    if (mode.value === 'category' && categoryId.value) void loadCategory(categoryPage.value, true);
    else void loadHome(true);
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    error.value = `打开配置项失败：${msg}`;
    toast.error('打开配置项失败', msg);
  } finally {
    actionDialogBusy.value = false;
  }
}

async function onActionDialogItemClick(nodeId: string) {
  if (actionDialogBusy.value || !window.desktop.companion?.dialogClick) return;
  actionDialogBusy.value = true;
  try {
    const snap = await window.desktop.companion.dialogClick(nodeId);
    applyActionDialogSnapshot(snap, true);
  } catch (err) {
    toast.error('操作失败', err instanceof Error ? err.message : String(err));
  } finally {
    actionDialogBusy.value = false;
  }
}

async function onActionDialogButtonClick(btn: { nodeId: string; role: string }) {
  if (actionDialogBusy.value) return;
  actionDialogBusy.value = true;
  try {
    const hasInputs = Boolean(actionDialog.value?.inputs.length);
    const snap =
      hasInputs && btn.role !== 'negative' && window.desktop.companion?.dialogSubmit
        ? await window.desktop.companion.dialogSubmit({ ...actionDialogInputs.value }, btn.nodeId)
        : window.desktop.companion?.dialogClick
          ? await window.desktop.companion.dialogClick(btn.nodeId)
          : null;
    applyActionDialogSnapshot(snap, btn.role !== 'negative');
  } catch (err) {
    toast.error('提交失败', err instanceof Error ? err.message : String(err));
  } finally {
    actionDialogBusy.value = false;
  }
}

async function closeActionDialog() {
  if (actionDialogBusy.value) return;
  actionDialogBusy.value = true;
  try {
    if (window.desktop.companion?.dialogDismiss) {
      await window.desktop.companion.dialogDismiss().catch(() => undefined);
    }
  } finally {
    actionDialogBusy.value = false;
    applyActionDialogSnapshot(null, false);
  }
}

async function chooseVideo(item: VideoCard, event: MouseEvent) {
  detailTrigger = event.currentTarget as HTMLElement;
  if (item.action) {
    await runCardAction(item);
    return;
  }
  const directCardUrl = extractLocalConfigUrl(item.id) ?? extractLocalConfigUrl(item.remark) ?? extractLocalConfigUrl(item.name);
  if (directCardUrl) {
    void openConfigWebDialog(directCardUrl, item.name || '网页配置中心');
  }
  await openVideo(item, false, !directCardUrl);
  if (detail.value?.id !== item.id) return;
  await nextTick();
  const rail = document.querySelector<HTMLElement>('.vod-detail');
  if (rail && getComputedStyle(rail).position === 'static') {
    rail.scrollIntoView({ block: 'start', behavior: 'instant' });
    rail.querySelector<HTMLButtonElement>('.rail-close')?.focus({ preventScroll: true });
  }
}

function closeDetailFromUi() {
  clearDetail();
  detailTrigger?.focus();
  detailTrigger = null;
}

function closeTransient(event: KeyboardEvent) {
  if (event.key !== 'Escape' || event.defaultPrevented) return;
  if (contextItem.value) {
    contextItem.value = null;
    contextTrigger?.focus();
  } else if (showFilters.value) {
    showFilters.value = false;
  } else if (detail.value) closeDetailFromUi();
}

async function playFirst() {
  const episode = visibleEpisodes.value[0] ?? detail.value?.episodes[0];
  if (episode) {
    const epConfig = extractLocalConfigUrl(episode.id) ?? extractLocalConfigUrl(episode.name);
    if (epConfig) {
      await openConfigWebDialog(epConfig, detail.value?.name || '网页配置中心');
      return;
    }
    await play(episode.flag, episode.id, episode.name);
  } else if (localConfigUrl.value) {
    await openConfigWebDialog(localConfigUrl.value, detail.value?.name || '网页配置中心');
  }
}

onMounted(async () => {
  window.addEventListener('keydown', closeTransient);
  try {
    const parsed = JSON.parse(localStorage.getItem('vod.nowPlaying') ?? 'null') as { videoId?: string; episodeId?: string } | null;
    if (parsed && typeof parsed.videoId === 'string' && typeof parsed.episodeId === 'string') nowPlaying.value = { videoId: parsed.videoId, episodeId: parsed.episodeId };
  } catch {
    nowPlaying.value = null;
  }
  const cached = pageState.read<VodPageSnapshot>('vod');
  if (cached && !route.query.source && !route.query.category && !route.query.video) {
    const v = cached.value;
    sources.value = v.sources;
    sourceId.value = v.sourceId;
    items.value = v.items;
    homeMeta.value = v.homeMeta;
    detail.value = v.detail;
    favorite.value = v.favorite;
    categoryId.value = v.categoryId;
    manualCategoryId.value = v.manualCategoryId;
    categoryPage.value = v.categoryPage;
    categoryHasMore.value = v.categoryHasMore;
    totalPages.value = v.totalPages;
    totalItems.value = v.totalItems;
    pageInput.value = v.pageInput;
    filterValues.value = { ...v.filterValues };
    mode.value = v.mode;
    sortMode.value = v.sortMode;
    episodePage.value = v.episodePage;
    selectedFlag.value = v.selectedFlag;
    showFilters.value = v.showFilters;
    await refreshSourceList();
    return;
  }
  const listGeneration = ++sourceListGeneration;
  const [sourceValues] = await Promise.all([window.desktop.source.list(), loadCustomSourceOrder()]);
  if (listGeneration !== sourceListGeneration) return;
  sources.value = sourceValues;
  const routeSource = typeof route.query.source === 'string' ? route.query.source : '';
  const savedSource = localStorage.getItem('vod.sourceId') ?? '';
  sourceId.value = [routeSource, savedSource].find((id) => enabledSources.value.some((item) => item.id === id)) ?? enabledSources.value[0]?.id ?? '';
  if (sourceId.value) {
    if (typeof route.query.category === 'string') {
      const saved = readSession(sourceId.value);
      localStorage.setItem(
        sessionKey(sourceId.value),
        JSON.stringify({
          ...saved,
          categoryId: route.query.category,
          page: Number(route.query.page) || 1,
          detailId: typeof route.query.video === 'string' ? route.query.video : saved.detailId,
        }),
      );
    }
    await loadSource(false);
    if (typeof route.query.video === 'string' && detail.value?.id !== route.query.video) await openVideo({ id: route.query.video, name: route.query.video } as VideoCard);
  }
});

onBeforeUnmount(() => {
  stopActionDialogPoll();
  sourceListGeneration++;
  browseGeneration += 1;
  detailGeneration += 1;
  pageState.save<VodPageSnapshot>('vod', {
    sources: [...sources.value],
    sourceId: sourceId.value,
    items: [...items.value],
    homeMeta: homeMeta.value,
    detail: detail.value,
    favorite: favorite.value,
    categoryId: categoryId.value,
    manualCategoryId: manualCategoryId.value,
    categoryPage: categoryPage.value,
    categoryHasMore: categoryHasMore.value,
    totalPages: totalPages.value,
    totalItems: totalItems.value,
    pageInput: pageInput.value,
    filterValues: { ...filterValues.value },
    mode: mode.value,
    sortMode: sortMode.value,
    episodePage: episodePage.value,
    selectedFlag: selectedFlag.value,
    showFilters: showFilters.value,
  });
  window.removeEventListener('keydown', closeTransient);
  if (searchTimer) clearTimeout(searchTimer);
});

const descriptionText = computed(() => descriptionToText(detail.value?.description));
const localConfigUrl = computed(() => {
  const d = detail.value;
  if (!d) return null;
  const fromFields =
    extractLocalConfigUrl(d.description) ??
    extractLocalConfigUrl(descriptionText.value) ??
    extractLocalConfigUrl(d.remark) ??
    extractLocalConfigUrl(d.name) ??
    extractLocalConfigUrl(d.id);
  if (fromFields) return fromFields;
  for (const ep of d.episodes ?? []) {
    const fromEp = extractLocalConfigUrl(ep.id) ?? extractLocalConfigUrl(ep.name);
    if (fromEp) return fromEp;
  }
  return null;
});

const safeActionDialogImages = computed(() =>
  (actionDialog.value?.images ?? []).filter(
    (img) => typeof img?.dataUrl === 'string' && /^data:image\/(?:png|jpeg|jpg|webp|gif);base64,[A-Za-z0-9+/=\s]+$/i.test(img.dataUrl.trim()),
  ),
);

async function openConfigWebDialog(url = localConfigUrl.value, title = detail.value?.name || '网页配置中心') {
  if (!url) return;
  try {
    if (window.desktop.app.openConfigWebDialog) {
      await window.desktop.app.openConfigWebDialog(url, title);
    } else if (/^https?:\/\//i.test(url.trim())) {
      window.open(url.trim(), '_blank', 'noopener,noreferrer,width=1024,height=740');
    } else {
      throw new Error('仅支持打开 http/https 配置中心地址');
    }
    toast.info('已打开配置中心弹窗');
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    error.value = `打开配置中心失败：${msg}`;
    toast.error('打开配置中心失败', msg);
  }
}

async function copyConfigUrl() {
  if (!localConfigUrl.value) return;
  const ok = await window.desktop.app.action({ copy: localConfigUrl.value });
  if (ok) toast.info('已复制配置中心地址');
}

async function copyActionDialogConfigUrl() {
  if (!actionDialogConfigUrl.value) return;
  const ok = await window.desktop.app.action({ copy: actionDialogConfigUrl.value });
  if (ok) toast.info('已复制配置中心地址');
}
</script>

<template>
  <section class="page vod-page" @click="contextItem = null">
    <!-- 顶部精炼页头 -->
    <header class="vd-head">
      <div>
        <h1>点播</h1>
        <p>浏览已启用点播片库，支持多维筛选、分类翻页与剧集详情查看。</p>
      </div>
      <div class="vd-head-actions">
        <select v-model="sourceId" class="vd-input vd-source-select" aria-label="选择点播来源" @change="changeSource">
          <option disabled value="">选择来源</option>
          <option v-for="source in enabledSources" :key="source.id" :value="source.id">{{ source.name }}</option>
        </select>
        <button class="vd-btn vd-btn-icon" :disabled="loading || !sourceId" title="刷新来源" aria-label="刷新来源" @click="refreshSource">
          <AppIcon name="action-refresh" :size="15" />
        </button>
        <div class="vd-search-wrap">
          <AppIcon name="nav-search" :size="14" />
          <input
            v-model="keyword"
            maxlength="100"
            placeholder="搜索影片、演员、导演…"
            data-search-input
            @input="scheduleSearch"
            @keyup.enter="search"
          />
        </div>
        <div class="vd-segmented">
          <button :class="{ active: viewMode === 'grid' }" title="网格视图" @click="setViewMode('grid')">
            <AppIcon name="action-grid" :size="14" />
          </button>
          <button :class="{ active: viewMode === 'list' }" title="列表视图" @click="setViewMode('list')">
            <AppIcon name="action-list" :size="14" />
          </button>
        </div>
        <button class="vd-btn vd-btn-primary" :class="{ active: showFilters }" :disabled="!sourceId" @click="toggleFiltersPanel">
          <AppIcon name="action-filter" :size="14" />高级筛选
        </button>
      </div>
    </header>

    <!-- 两行精炼控制条 -->
    <section v-if="sourceId" class="vd-card vd-controls">
      <div class="vd-ctrl-row">
        <div class="vd-tabs">
          <button class="vd-tab" :class="{ active: mode === 'category' || Boolean(categoryId) }" @click="categories.length ? selectCategory(categories[0]!.id) : loadHome()">
            全部片库 <span class="vd-cnt tnum">{{ totalItems ?? items.length }}</span>
          </button>
          <button class="vd-tab" :class="{ active: mode === 'home' && !categoryId }" @click="showFilters = false; loadHome()">推荐精选</button>
          <RouterLink class="vd-tab" to="/history">最近观看</RouterLink>
        </div>

        <div class="vd-ctrl-right">
          <select v-model="sortMode" class="vd-input vd-input-sm" aria-label="点播排序" @change="changeSort">
            <option value="default">排序：来源默认</option>
            <option value="rating">排序：评分最高</option>
            <option value="newest">排序：最新上架</option>
            <option value="popular">排序：最多播放</option>
            <option value="name">排序：名称</option>
          </select>

          <div v-if="mode === 'category'" class="vd-pager tnum">
            <span>{{ hasKnownTotalPages ? `第 ${categoryPage} / ${totalPages} 页` : `第 ${categoryPage} 页` }}</span>
            <button class="vd-op-btn" :disabled="categoryPage <= 1 || loading || loadingMore" @click="loadCategory(categoryPage - 1)">‹</button>
            <span v-if="firstPageButton > 1">…</span>
            <button
              v-for="page in pageButtons"
              :key="page"
              class="vd-op-btn"
              :class="{ active: page === categoryPage }"
              :disabled="loading || loadingMore"
              @click="loadCategory(page)"
            >
              {{ page }}
            </button>
            <span v-if="hasKnownTotalPages && lastPageButton < totalPages">…</span>
            <button class="vd-op-btn" :disabled="!nextPageAvailable || loading || loadingMore" @click="loadCategory(categoryPage + 1)">›</button>
            <input v-model.number="pageInput" class="vd-page-input" type="number" min="1" :max="hasKnownTotalPages ? totalPages : undefined" aria-label="跳转页码" @keyup.enter="jumpPage" />
            <button class="vd-op-btn" :disabled="loading || loadingMore" @click="jumpPage">跳转</button>
          </div>
        </div>
      </div>

      <div class="vd-cat-row">
        <button class="vd-chip" :class="{ active: !categoryId && mode === 'home' }" @click="loadHome()">全部</button>
        <button
          v-for="category in categories"
          :key="category.id"
          class="vd-chip"
          :class="{ active: categoryId === category.id }"
          @click="selectCategory(category.id)"
        >
          {{ category.name }}
        </button>
        <button
          v-for="name in missingCategories"
          :key="'missing-' + name"
          class="vd-chip"
          :disabled="!categoryShortcutTarget(categories, name)"
          :title="categoryShortcutTarget(categories, name) ? `打开${name}下的来源分类` : `当前来源暂未提供${name}分类`"
          @click="selectStandardCategory(name)"
        >
          {{ name }}
        </button>

        <div class="vd-manual-wrap">
          <template v-if="showManualCategory || categories.length === 0">
            <input v-model="manualCategoryId" class="vd-input vd-input-xs" placeholder="输入分类 ID…" @keyup.enter="openManualCategory" />
            <button class="vd-op-btn active" :disabled="!manualCategoryId.trim()" @click="openManualCategory">打开</button>
          </template>
          <button v-else class="vd-ghost-btn" @click="showManualCategory = true">+ 手动分类 ID</button>
        </div>
      </div>

      <!-- 高级筛选抽屉 -->
      <div v-if="showFilters && !categoryId" class="vd-filter-hint">
        当前来源尚未返回可用分类。请先点「刷新来源」；如果来源支持 CMS 分类，软件会自动尝试兼容的分类元数据接口。
      </div>
      <div v-if="showFilters && categoryId && displayFilters.length" class="vd-filter-drawer">
        <div v-for="filter in displayFilters" :key="filter.key" class="vd-filter-row">
          <span class="vd-filter-label">{{ filter.name }}</span>
          <div class="vd-filter-opts">
            <button class="vd-chip" :class="{ active: !filterValues[filter.key] }" @click="filterValues[filter.key] = ''; applyFilters()">全部</button>
            <button
              v-for="option in filter.options"
              :key="option.value"
              class="vd-chip"
              :class="{ active: (filterValues[filter.key] ?? '').split(',').includes(option.value) }"
              @click="toggleFilter(filter.key, option.value)"
            >
              {{ option.label }}
            </button>
          </div>
        </div>
      </div>
    </section>

    <p v-if="error" class="error-banner" role="alert">{{ displayedError }}</p>

    <!-- 主内容：全宽 6 列海报墙 / 选中后按需滑出右侧详情抽屉 -->
    <div v-if="!sourceId" class="vd-card vd-empty">
      <div class="vd-empty-icon">＋</div>
      <h3>没有已启用来源</h3>
      <p>添加 TVBox / FongMi 配置后即可浏览点播片库。</p>
      <RouterLink class="vd-btn vd-btn-primary" to="/sources">前往来源管理</RouterLink>
    </div>

    <div v-else class="vd-workspace" :class="{ 'has-detail': Boolean(detail), 'vod-without-detail': !detail }">
      <section class="vd-card vd-wall-card">
        <div v-if="loading" class="vd-skeleton-wall" aria-busy="true">
          <span class="sr-only">正在加载内容…</span>
          <div v-for="n in 12" :key="n" class="vd-skeleton-item">
            <span class="skeleton vd-sk-poster" />
            <span class="skeleton" style="width: 72%; height: 13px" />
            <span class="skeleton" style="width: 46%; height: 11px" />
          </div>
        </div>

        <div v-else-if="error && items.length === 0" class="vd-empty compact">
          <h3>内容加载未完成</h3>
          <p>请根据上方提示处理后，点击「刷新来源」重试。</p>
        </div>

        <div v-else-if="items.length === 0" class="vd-empty compact">
          <h3>当前来源没有返回内容</h3>
          <p>尝试切换分类、筛选条件或搜索其他关键词。</p>
        </div>

        <div v-else :class="viewMode === 'grid' ? 'vd-poster-grid' : 'vd-list-view'">
          <button
            v-for="item in sortedItems"
            :key="item.id"
            class="vd-poster-card"
            :class="{ selected: detail?.id === item.id, list: viewMode === 'list', preparing: preparingId === item.id }"
            :aria-busy="preparingId === item.id"
            @click="chooseVideo(item, $event)"
            @dblclick="openAndPlay(item)"
            @contextmenu.prevent="openContext($event, item)"
          >
            <div class="vd-poster-box">
              <PosterImage :src="item.poster" :alt="item.name + ' 海报'" />
              <span v-if="item.rating" class="vd-score tnum"><AppIcon name="nav-star-filled" :size="10" /> {{ item.rating }}</span>
              <span v-if="item.remark" class="vd-ep">{{ item.remark }}</span>
              <span class="vd-hover-actions">
                <span class="vd-hover-play" role="button" tabindex="-1" :aria-label="`立即播放 ${item.name}`" @click.stop="openAndPlay(item)">
                  <AppIcon name="player-play" :size="15" />
                </span>
                <span class="vd-hover-more" role="button" tabindex="-1" aria-label="更多操作" @click.stop="openContext($event, item)">
                  <AppIcon name="action-more" :size="15" />
                </span>
              </span>
            </div>
            <div class="vd-poster-copy">
              <strong :title="item.name">{{ item.name }}</strong>
              <small v-if="viewMode === 'list'">{{ item.remark || '点击查看详情' }}</small>
            </div>
          </button>
        </div>

        <!-- 底部加载更多与翻页栏 -->
        <div v-if="!loading && mode === 'category' && items.length" class="vd-wall-footer">
          <span class="vd-footer-meta tnum">
            当前已加载 {{ items.length }} 项 · {{ hasKnownTotalPages ? `第 ${categoryPage} / ${totalPages} 页` : `第 ${categoryPage} 页` }}
          </span>
          <div class="vd-footer-actions">
            <button class="vd-btn vd-btn-sm" :disabled="categoryPage <= 1 || loadingMore" @click="loadCategory(categoryPage - 1)">上一页</button>
            <button
              class="vd-btn vd-btn-primary vd-btn-sm load-next-page"
              :disabled="!nextPageAvailable || loadingMore"
              @click="loadMoreCategory"
            >
              {{ loadingMore ? `正在加载第 ${categoryPage + 1} 页…` : nextPageAvailable ? `加载更多资源（追加第 ${categoryPage + 1} 页）` : `已到最后一页（第 ${categoryPage} 页）` }}
            </button>
            <button class="vd-btn vd-btn-sm" :disabled="!nextPageAvailable || loadingMore" @click="loadCategory(categoryPage + 1)">下一页</button>
          </div>
        </div>
        <div v-else-if="!loading && mode === 'home' && items.length && categories.length" class="vd-wall-footer">
          <span class="vd-footer-meta tnum">当前为首页推荐（共 {{ items.length }} 项）</span>
          <button class="vd-btn vd-btn-primary vd-btn-sm" @click="selectCategory(categories[0]!.id)">
            进入「{{ categories[0]!.name }}」浏览更多资源 →
          </button>
        </div>
      </section>

      <!-- 按需滑出右侧详情抽屉 -->
      <aside v-if="detail" class="vd-card vod-detail vd-drawer">
        <div class="vd-drawer-head">
          <div class="vd-drawer-title">
            <span class="vd-badge accent">影片详情</span>
            <small>按 Esc 可快速收起</small>
          </div>
          <button class="vd-btn vd-btn-icon vd-btn-sm rail-close" aria-label="关闭详情" title="收起抽屉" @click="closeDetailFromUi">
            <AppIcon name="action-close" :size="14" />
          </button>
        </div>

        <div class="vd-drawer-body">
          <div class="vd-detail-top">
            <div class="vd-detail-poster-wrap">
              <PosterImage class="detail-poster" :src="detail.poster" :alt="detail.name + ' 海报'" />
            </div>
            <div class="vd-detail-info">
              <h2>{{ detail.name }}</h2>
              <div class="vd-detail-badges">
                <span v-if="detail.rating" class="vd-badge good tnum">★ {{ detail.rating }}</span>
                <span v-if="detail.year" class="vd-badge">{{ detail.year }}</span>
                <span v-if="detail.area" class="vd-badge">{{ detail.area }}</span>
                <span v-if="detail.type" class="vd-badge">{{ detail.type }}</span>
              </div>
              <small v-if="detail.remark" class="vd-detail-remark">{{ detail.remark }}</small>
              <small v-if="detail.director" class="vd-detail-people">导演：{{ detail.director }}</small>
              <small v-if="detail.actors?.length" class="vd-detail-people">主演：{{ detail.actors.slice(0, 6).join(' / ') }}</small>
            </div>
          </div>

          <p class="description-text">{{ descriptionText || '该来源未提供简介。' }}</p>

          <!-- 网页配置中心卡片（完整保留） -->
          <div v-if="localConfigUrl" class="config-web-card">
            <span class="vd-badge accent">网页配置中心</span>
            <code class="config-web-url" :title="localConfigUrl">{{ localConfigUrl }}</code>
            <div class="config-web-actions">
              <button class="vd-btn vd-btn-primary vd-btn-sm" style="flex: 1" @click="openConfigWebDialog()">打开网页配置中心</button>
              <button class="vd-btn vd-btn-sm" @click="copyConfigUrl">复制地址</button>
            </div>
            <small>点击上方按钮将在桌面弹窗中直接打开配置页，完成设置并保存后刷新对应子源即可生效。</small>
          </div>

          <div class="vd-detail-actions">
            <button
              v-if="detail.episodes.length > 0 || !localConfigUrl"
              class="vd-btn vd-btn-primary"
              style="flex: 1"
              :disabled="detail.episodes.length === 0 || playBusy"
              :aria-busy="playBusy"
              @click="playFirst"
            >
              <AppIcon v-if="!playBusy" name="player-play" :size="14" />{{ playBusy ? '正在准备播放…' : '立即播放' }}
            </button>
            <button class="vd-btn vd-btn-icon" :class="{ fav: favorite }" :title="favorite ? '取消收藏' : '加入收藏'" @click="toggleFavorite">
              <AppIcon :name="favorite ? 'nav-star-filled' : 'nav-star'" :size="15" />
            </button>
          </div>

          <div v-if="episodeFlags.length > 1" class="vd-route-section">
            <strong>播放线路</strong>
            <div class="vd-route-pills">
              <button v-for="flag in episodeFlags" :key="flag" class="vd-chip" :class="{ active: selectedFlag === flag }" @click="selectEpisodeFlag(flag)">
                {{ flag }}
              </button>
            </div>
          </div>

          <div class="vd-ep-section">
            <div class="vd-ep-head">
              <strong>选集列表</strong>
              <span class="tnum">{{ visibleEpisodes.length }} 集</span>
            </div>
            <div class="vd-ep-grid">
              <button
                v-for="(episode, index) in pagedEpisodes"
                :key="episode.flag + episode.id"
                class="vd-op-btn tnum"
                :class="{ active: nowPlaying && nowPlaying.videoId === detail.id && nowPlaying.episodeId === episode.id }"
                :title="`${episode.name || index + 1}${nowPlaying && nowPlaying.videoId === detail.id && nowPlaying.episodeId === episode.id ? '（当前正在播放）' : ''}`"
                @click="play(episode.flag, episode.id, episode.name)"
              >
                {{ episode.name || index + 1 }}
              </button>
            </div>
            <div v-if="episodePages > 1" class="vd-ep-pager tnum">
              <button class="vd-op-btn" :disabled="episodePage <= 1" @click="episodePage--">上一组</button>
              <span>{{ episodePage }} / {{ episodePages }}</span>
              <button class="vd-op-btn" :disabled="episodePage >= episodePages" @click="episodePage++">下一组</button>
            </div>
          </div>
        </div>
      </aside>
    </div>

    <!-- 右键菜单 -->
    <div v-if="contextItem" class="vod-context-menu" :style="{ left: contextX + 'px', top: contextY + 'px' }" @click.stop>
      <button @click="contextAction('play')">立即播放</button>
      <button @click="contextAction('favorite')">收藏 / 取消收藏</button>
      <button @click="contextAction('copy')">复制标题</button>
      <button @click="contextAction('window')">新窗口打开</button>
    </div>

    <!-- 伴侣远程配置弹窗（完整保留二维码与扫码轮询） -->
    <dialog ref="actionDialogEl" class="companion-action-dialog" @cancel.prevent="closeActionDialog">
      <article v-if="actionDialog" class="companion-action-card">
        <header class="companion-action-header">
          <div>
            <span class="panel-kicker">配置中心</span>
            <h3>{{ actionDialog.title || actionDialogTitle || '配置选项' }}</h3>
            <p v-if="actionDialog.subtitle" class="companion-action-sub">{{ actionDialog.subtitle }}</p>
          </div>
          <button type="button" class="rail-close" aria-label="关闭配置窗口" :disabled="actionDialogBusy" @click="closeActionDialog">
            <AppIcon name="action-close" :size="16" />
          </button>
        </header>

        <div v-if="actionDialogBusy" class="companion-action-loading">正在与伴侣端同步，请稍候…</div>

        <div v-if="safeActionDialogImages.length" class="companion-action-qr">
          <img v-for="(img, idx) in safeActionDialogImages" :key="idx" :src="img.dataUrl" alt="登录二维码" class="companion-action-qr-img" />
          <small>使用对应网盘 App 扫码并在手机确认，登录完成后此窗口将自动刷新状态。</small>
        </div>

        <div v-if="actionDialogTexts.length" class="companion-action-texts">
          <p v-for="(line, idx) in actionDialogTexts" :key="idx">{{ line }}</p>
        </div>

        <div v-if="actionDialogConfigUrl" class="companion-action-web-row">
          <button
            type="button"
            class="primary-button"
            @click="openConfigWebDialog(actionDialogConfigUrl, actionDialog.title || actionDialogTitle || '网页配置中心')"
          >
            打开网页配置中心
          </button>
          <button
            type="button"
            class="secondary-button"
            @click="copyActionDialogConfigUrl"
          >
            复制配置链接
          </button>
        </div>

        <div v-if="actionDialog.toggles.length" class="companion-action-list">
          <button
            v-for="toggle in actionDialog.toggles"
            :key="toggle.nodeId"
            type="button"
            class="companion-action-row"
            :disabled="actionDialogBusy || toggle.enabled === false"
            @click="onActionDialogItemClick(toggle.nodeId)"
          >
            <span>{{ toggle.label }}</span>
            <strong :class="toggle.checked ? 'state-on' : 'state-off'">{{ toggle.checked ? '已开启' : '已关闭' }}</strong>
          </button>
        </div>

        <div v-if="actionDialog.inputs.length" class="companion-action-inputs">
          <label v-for="inp in actionDialog.inputs" :key="inp.nodeId" class="companion-action-field">
            <span>{{ inp.hint || '请输入配置内容' }}</span>
            <textarea
              v-if="inp.multiline"
              v-model="actionDialogInputs[inp.nodeId]"
              rows="4"
              :placeholder="inp.hint || '粘贴 Cookie / Token 或配置值'"
            />
            <input
              v-else
              v-model="actionDialogInputs[inp.nodeId]"
              :type="inp.password ? 'password' : 'text'"
              :placeholder="inp.hint || '粘贴 Cookie / Token 或配置值'"
            />
          </label>
        </div>

        <div v-if="actionDialog.items.length" class="companion-action-list">
          <button
            v-for="menuItem in actionDialog.items"
            :key="menuItem.nodeId"
            type="button"
            class="companion-action-row"
            :disabled="actionDialogBusy || menuItem.enabled === false"
            @click="onActionDialogItemClick(menuItem.nodeId)"
          >
            <div class="companion-action-row-copy">
              <strong>{{ menuItem.title }}</strong>
              <small v-if="menuItem.subtitle">{{ menuItem.subtitle }}</small>
            </div>
            <span class="companion-action-arrow">›</span>
          </button>
        </div>

        <footer class="companion-action-footer">
          <button
            v-for="btn in actionDialog.buttons"
            :key="btn.nodeId"
            type="button"
            :class="btn.role === 'positive' ? 'primary-button' : 'secondary-button'"
            :disabled="actionDialogBusy || btn.enabled === false"
            @click="onActionDialogButtonClick(btn)"
          >
            {{ btn.text }}
          </button>
          <button v-if="!actionDialog.buttons.length" type="button" class="secondary-button" :disabled="actionDialogBusy" @click="closeActionDialog">关闭</button>
        </footer>
      </article>
    </dialog>
  </section>
</template>

<style scoped>
.vod-page {
  display: flex;
  flex-direction: column;
  gap: 11px;
}
.tnum {
  font-variant-numeric: tabular-nums;
}
.vd-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  flex-wrap: wrap;
}
.vd-head h1 {
  margin: 0;
  font-size: calc(23px * var(--font-scale, 1));
  line-height: 1.2;
}
.vd-head p {
  margin: 3px 0 0;
  font-size: 12px;
  color: var(--muted);
}
.vd-head-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.vd-input {
  height: 33px;
  padding: 0 10px;
  border-radius: var(--radius-s, 8px);
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 12.5px;
}
.vd-source-select {
  width: 224px;
  max-width: 100%;
}
.vd-input-sm {
  height: 28px;
  font-size: 12px;
  padding: 0 8px;
}
.vd-input-xs {
  height: 26px;
  width: 116px;
  font-size: 11.5px;
  padding: 0 8px;
}
.vd-search-wrap {
  height: 33px;
  width: 210px;
  display: flex;
  align-items: center;
  gap: 7px;
  padding: 0 10px;
  border-radius: var(--radius-s, 8px);
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--muted);
}
.vd-search-wrap input {
  border: 0;
  background: transparent;
  outline: none;
  width: 100%;
  min-width: 0;
  font-size: 12.5px;
  color: var(--text);
}
.vd-btn {
  height: 33px;
  padding: 0 13px;
  border-radius: var(--radius-s, 8px);
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 12.5px;
  font-weight: 500;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  text-decoration: none;
  white-space: nowrap;
  cursor: pointer;
}
.vd-btn-primary {
  background: var(--accent);
  border-color: var(--accent);
  color: var(--on-accent);
  font-weight: 600;
}
.vd-btn-primary:hover:not(:disabled) {
  background: var(--accent-strong);
}
.vd-btn-sm {
  height: 28px;
  padding: 0 10px;
  font-size: 12px;
}
.vd-btn-icon {
  width: 33px;
  padding: 0;
}
.vd-btn-icon.vd-btn-sm {
  width: 28px;
  height: 28px;
}
.vd-btn.fav {
  color: var(--warn);
  border-color: color-mix(in srgb, var(--warn) 45%, var(--line));
  background: color-mix(in srgb, var(--warn) 10%, var(--surface));
}
.vd-segmented {
  display: inline-flex;
  padding: 2px;
  border-radius: var(--radius-s, 8px);
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
  gap: 2px;
}
.vd-segmented button {
  height: 27px;
  width: 30px;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--muted);
  display: grid;
  place-items: center;
  cursor: pointer;
}
.vd-segmented button.active {
  background: var(--surface);
  color: var(--accent-strong);
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.08);
}
.vd-card {
  background: var(--surface);
  border: 1px solid var(--line);
  border-radius: var(--radius-l, 12px);
  box-shadow: var(--shadow);
}
.vd-controls {
  padding: 9px 14px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.vd-ctrl-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}
.vd-tabs {
  display: flex;
  align-items: center;
  gap: 4px;
}
.vd-tab {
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
  text-decoration: none;
  cursor: pointer;
}
.vd-tab.active {
  background: var(--accent-soft);
  color: var(--accent-strong);
  font-weight: 650;
}
.vd-cnt {
  font-size: 11px;
  padding: 1px 6px;
  border-radius: 999px;
  background: var(--surface-2);
  color: var(--muted);
}
.vd-tab.active .vd-cnt {
  background: color-mix(in srgb, var(--accent) 18%, transparent);
  color: var(--accent-strong);
}
.vd-ctrl-right {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.vd-pager {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  font-size: 12px;
  color: var(--muted);
}
.vd-page-input {
  width: 48px;
  height: 26px;
  padding: 0 6px;
  border-radius: 6px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 11.5px;
}
.vd-op-btn {
  height: 26px;
  min-width: 26px;
  padding: 0 8px;
  border-radius: 6px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 11.5px;
  font-weight: 500;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
}
.vd-op-btn.active {
  border-color: color-mix(in srgb, var(--accent) 44%, transparent);
  background: var(--accent-soft);
  color: var(--accent-strong);
  font-weight: 650;
}
.vd-op-btn:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
.vd-cat-row {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
  padding-top: 7px;
  border-top: 1px solid var(--line-soft);
}
.vd-chip {
  height: 27px;
  padding: 0 10px;
  border-radius: 999px;
  border: 1px solid var(--line-soft);
  background: var(--surface);
  color: var(--muted);
  font-size: 12px;
  font-weight: 500;
  white-space: nowrap;
  cursor: pointer;
}
.vd-chip.active {
  background: var(--accent-soft);
  border-color: color-mix(in srgb, var(--accent) 45%, transparent);
  color: var(--accent-strong);
  font-weight: 600;
}
.vd-chip:disabled {
  opacity: 0.42;
  cursor: not-allowed;
}
.vd-manual-wrap {
  margin-left: auto;
  display: inline-flex;
  align-items: center;
  gap: 6px;
}
.vd-ghost-btn {
  border: 0;
  background: transparent;
  color: var(--accent-strong);
  font-size: 11.5px;
  font-weight: 550;
  cursor: pointer;
}
.vd-filter-hint {
  padding: 9px 11px;
  border-radius: 8px;
  background: var(--surface-2);
  color: var(--muted);
  font-size: 12px;
}
.vd-filter-drawer {
  display: flex;
  flex-direction: column;
  gap: 7px;
  padding-top: 8px;
  border-top: 1px solid var(--line-soft);
  max-height: 220px;
  overflow: auto;
}
.vd-filter-row {
  display: grid;
  grid-template-columns: 56px 1fr;
  gap: 8px;
  align-items: start;
}
.vd-filter-label {
  font-size: 12px;
  font-weight: 600;
  color: var(--muted);
  padding-top: 4px;
}
.vd-filter-opts {
  display: flex;
  flex-wrap: wrap;
  gap: 5px;
}
.vd-workspace {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: 12px;
  align-items: start;
}
.vd-workspace.has-detail {
  grid-template-columns: minmax(0, 1fr) 340px;
}
.vd-wall-card {
  padding: 14px;
  min-width: 0;
}
.vd-wall-footer {
  margin-top: 16px;
  padding-top: 12px;
  border-top: 1px solid var(--line-soft);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}
.vd-footer-meta {
  font-size: 12px;
  color: var(--muted);
}
.vd-footer-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.vd-poster-grid {
  display: grid;
  grid-template-columns: repeat(6, minmax(0, 1fr));
  gap: 14px 12px;
}
.vd-workspace.has-detail .vd-poster-grid {
  grid-template-columns: repeat(5, minmax(0, 1fr));
}
.vd-list-view {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.vd-poster-card {
  display: flex;
  flex-direction: column;
  gap: 6px;
  min-width: 0;
  padding: 0;
  border: 0;
  background: transparent;
  text-align: left;
  color: inherit;
  cursor: pointer;
}
.vd-poster-card.list {
  display: grid;
  grid-template-columns: 62px 1fr;
  align-items: center;
  gap: 12px;
  padding: 8px;
  border: 1px solid var(--line-soft);
  border-radius: 10px;
  background: var(--surface-2);
}
.vd-poster-box {
  position: relative;
  display: block;
  aspect-ratio: 2 / 3;
  border-radius: 10px;
  overflow: hidden;
  border: 1px solid var(--line-soft);
  background: var(--surface-2);
  width: 100%;
  transition: transform 0.16s ease, box-shadow 0.16s ease;
}
.vd-poster-box :deep(img) {
  width: 100%;
  height: 100%;
  display: block;
  object-fit: cover;
  object-position: center 20%;
}
.vd-poster-card.list .vd-poster-box {
  width: 62px;
  height: 93px;
}
.vd-poster-card:hover .vd-poster-box {
  transform: translateY(-2px);
  box-shadow: var(--shadow-md);
}
.vd-poster-card.selected .vd-poster-box {
  outline: 2px solid var(--accent);
  outline-offset: 2px;
}
.vd-score {
  position: absolute;
  left: 6px;
  top: 6px;
  padding: 2px 6px;
  border-radius: 5px;
  font-size: 10.5px;
  font-weight: 700;
  background: rgba(16, 24, 19, 0.8);
  color: #f3d27a;
  display: inline-flex;
  align-items: center;
  gap: 3px;
  z-index: 2;
}
.vd-ep {
  position: absolute;
  right: 6px;
  top: 6px;
  max-width: calc(100% - 14px);
  padding: 2px 6px;
  border-radius: 5px;
  font-size: 10px;
  font-weight: 600;
  background: rgba(16, 24, 19, 0.76);
  color: #edf5ef;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  z-index: 2;
}
.vd-hover-actions {
  position: absolute;
  inset: auto 6px 6px;
  display: flex;
  justify-content: space-between;
  opacity: 0;
  transition: opacity 0.15s ease;
  z-index: 3;
}
.vd-poster-card:hover .vd-hover-actions {
  opacity: 1;
}
.vd-hover-play,
.vd-hover-more {
  width: 28px;
  height: 28px;
  border-radius: 50%;
  display: grid;
  place-items: center;
  background: rgba(16, 24, 19, 0.82);
  color: #fff;
}
.vd-hover-play {
  background: var(--accent);
}
.vd-poster-copy {
  min-width: 0;
}
.vd-poster-copy strong {
  display: block;
  font-size: 12.5px;
  font-weight: 600;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.vd-poster-copy small {
  display: block;
  font-size: 11px;
  color: var(--muted);
  margin-top: 2px;
}
.vd-poster-card.preparing .vd-poster-box::after {
  content: '';
  position: absolute;
  inset: 0;
  z-index: 4;
  background: color-mix(in srgb, var(--canvas) 55%, transparent);
}
.vd-drawer {
  position: sticky;
  top: 0;
  max-height: calc(100vh - 110px);
  display: flex;
  flex-direction: column;
  overflow: hidden;
}
.vd-drawer-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 10px 13px;
  border-bottom: 1px solid var(--line-soft);
}
.vd-drawer-title {
  display: flex;
  align-items: center;
  gap: 7px;
  min-width: 0;
}
.vd-drawer-title small {
  font-size: 11px;
  color: var(--muted);
}
.vd-badge {
  display: inline-flex;
  align-items: center;
  padding: 2px 7px;
  border-radius: 6px;
  font-size: 11px;
  font-weight: 600;
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
  color: var(--muted);
  white-space: nowrap;
}
.vd-badge.accent {
  color: var(--accent-strong);
  background: var(--accent-soft);
  border-color: color-mix(in srgb, var(--accent) 30%, transparent);
}
.vd-badge.good {
  color: var(--good);
  background: color-mix(in srgb, var(--good) 12%, var(--surface));
  border-color: color-mix(in srgb, var(--good) 32%, var(--line-soft));
}
.vd-drawer-body {
  padding: 13px 14px;
  display: flex;
  flex-direction: column;
  gap: 11px;
  overflow: auto;
}
.vd-detail-top {
  display: grid;
  grid-template-columns: 88px 1fr;
  gap: 12px;
  align-items: start;
}
.vd-detail-poster-wrap {
  width: 88px;
  aspect-ratio: 2 / 3;
  border-radius: 9px;
  overflow: hidden;
  border: 1px solid var(--line-soft);
  background: var(--surface-2);
}
.vd-detail-poster-wrap :deep(img) {
  width: 100%;
  height: 100%;
  display: block;
  object-fit: cover;
  object-position: center 20%;
}
.vd-detail-info {
  display: flex;
  flex-direction: column;
  gap: 5px;
  min-width: 0;
}
.vd-detail-info h2 {
  margin: 0;
  font-size: 16.5px;
  line-height: 1.25;
}
.vd-detail-badges {
  display: flex;
  flex-wrap: wrap;
  gap: 5px;
}
.vd-detail-remark,
.vd-detail-people {
  font-size: 11.5px;
  color: var(--muted);
  line-height: 1.4;
}
.description-text {
  margin: 0;
  font-size: 12px;
  color: var(--muted);
  line-height: 1.55;
  white-space: pre-line;
  overflow-wrap: anywhere;
}
.config-web-card {
  display: grid;
  gap: 8px;
  padding: 11px;
  border: 1px solid color-mix(in srgb, var(--accent) 32%, var(--line));
  border-radius: 10px;
  background: color-mix(in srgb, var(--accent-soft) 55%, var(--surface));
}
.config-web-url {
  display: block;
  padding: 6px 8px;
  border-radius: 6px;
  background: var(--surface);
  border: 1px solid var(--line-soft);
  font-size: 11.5px;
  color: var(--accent-strong);
  overflow-wrap: anywhere;
}
.config-web-actions {
  display: flex;
  gap: 8px;
  align-items: center;
}
.config-web-card small {
  color: var(--muted);
  font-size: 11.5px;
  line-height: 1.45;
}
.vd-detail-actions {
  display: flex;
  gap: 8px;
}
.vd-route-section,
.vd-ep-section {
  border-top: 1px solid var(--line-soft);
  padding-top: 10px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.vd-route-section strong,
.vd-ep-head strong {
  font-size: 12.5px;
}
.vd-route-pills {
  display: flex;
  flex-wrap: wrap;
  gap: 5px;
}
.vd-ep-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
}
.vd-ep-head span {
  font-size: 11px;
  color: var(--muted);
}
.vd-ep-grid {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 6px;
}
.vd-ep-grid .vd-op-btn {
  height: auto;
  min-height: 31px;
  padding: 4px 5px;
  line-height: 1.25;
  word-break: break-word;
}
.vd-ep-pager {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 8px;
  font-size: 11.5px;
  color: var(--muted);
}
.vd-skeleton-wall {
  display: grid;
  grid-template-columns: repeat(6, minmax(0, 1fr));
  gap: 14px 12px;
}
.vd-skeleton-item {
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.vd-sk-poster {
  display: block;
  aspect-ratio: 2 / 3;
  border-radius: 10px;
}
.vd-empty {
  padding: 44px 20px;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 8px;
  text-align: center;
}
.vd-empty.compact {
  padding: 28px 16px;
}
.vd-empty-icon {
  width: 44px;
  height: 44px;
  border-radius: 12px;
  background: var(--accent-soft);
  color: var(--accent-strong);
  display: grid;
  place-items: center;
  font-size: 20px;
}
.vd-empty h3,
.vd-empty p {
  margin: 0;
}
.vd-empty p {
  font-size: 12.5px;
  color: var(--muted);
}
.vod-context-menu {
  position: fixed;
  z-index: 5000;
  display: grid;
  min-width: 150px;
  padding: 6px;
  border: 1px solid var(--line);
  border-radius: 9px;
  background: var(--surface);
  box-shadow: 0 12px 32px rgba(0, 0, 0, 0.2);
}
.vod-context-menu button {
  border: 0;
  background: transparent;
  text-align: left;
  padding: 8px 10px;
  border-radius: 6px;
  font-size: 12.5px;
  cursor: pointer;
}
.vod-context-menu button:hover {
  background: var(--accent-soft);
  color: var(--accent-strong);
}
.companion-action-dialog {
  position: fixed;
  inset: 0;
  margin: auto;
  width: min(520px, calc(100vw - 40px));
  max-height: calc(100dvh - 48px);
  padding: 0;
  border: 1px solid var(--line);
  border-radius: 14px;
  background: var(--surface);
  color: var(--text);
  box-shadow: 0 24px 64px rgba(0, 0, 0, 0.28);
  overflow: auto;
}
.companion-action-dialog::backdrop {
  background: rgba(12, 18, 15, 0.46);
  backdrop-filter: blur(2px);
}
.companion-action-card {
  display: grid;
  gap: 12px;
  padding: 18px 20px;
}
.companion-action-header {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
}
.companion-action-header h3 {
  margin: 2px 0 0;
  font-size: 17px;
}
.companion-action-sub {
  margin: 4px 0 0;
  color: var(--muted);
  font-size: 12.5px;
}
.companion-action-loading {
  padding: 7px 10px;
  border-radius: 8px;
  background: var(--accent-soft);
  color: var(--accent-strong);
  font-size: 12px;
  font-weight: 500;
}
.companion-action-qr {
  display: grid;
  justify-items: center;
  gap: 10px;
  padding: 14px;
  border: 1px solid var(--line-soft);
  border-radius: 12px;
  background: var(--surface-2);
  text-align: center;
}
.companion-action-qr-img {
  width: 220px;
  height: 220px;
  object-fit: contain;
  padding: 10px;
  border-radius: 10px;
  background: #fff;
  box-shadow: 0 4px 16px rgba(0, 0, 0, 0.08);
  image-rendering: pixelated;
}
.companion-action-qr small {
  color: var(--muted);
  font-size: 12px;
  line-height: 1.45;
}
.companion-action-texts {
  display: grid;
  gap: 4px;
  padding: 10px 12px;
  border-radius: 9px;
  background: var(--surface-2);
  font-size: 12.5px;
  color: var(--muted);
  line-height: 1.5;
}
.companion-action-texts p {
  margin: 0;
  white-space: pre-line;
  overflow-wrap: anywhere;
}
.companion-action-web-row {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.companion-action-inputs {
  display: grid;
  gap: 10px;
}
.companion-action-field {
  display: grid;
  gap: 6px;
  font-size: 12.5px;
  color: var(--muted);
}
.companion-action-field input,
.companion-action-field textarea {
  width: 100%;
  box-sizing: border-box;
  padding: 9px 11px;
  border: 1px solid var(--line);
  border-radius: 8px;
  background: var(--surface-2);
  color: var(--text);
  font-size: 13px;
  font-family: inherit;
}
.companion-action-list {
  display: grid;
  gap: 7px;
  max-height: 320px;
  overflow: auto;
}
.companion-action-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  width: 100%;
  padding: 10px 12px;
  border: 1px solid var(--line-soft);
  border-radius: 9px;
  background: var(--surface-2);
  color: var(--text);
  text-align: left;
  cursor: pointer;
}
.companion-action-row:hover:not(:disabled) {
  border-color: var(--accent);
  background: var(--accent-soft);
}
.companion-action-row-copy {
  display: grid;
  gap: 2px;
  min-width: 0;
}
.companion-action-row-copy strong {
  font-size: 13.5px;
}
.companion-action-row-copy small {
  color: var(--muted);
  font-size: 11.5px;
  overflow-wrap: anywhere;
}
.companion-action-arrow {
  color: var(--muted);
  font-size: 18px;
  line-height: 1;
}
.companion-action-row .state-on {
  color: var(--good);
  font-size: 12px;
}
.companion-action-row .state-off {
  color: var(--muted);
  font-size: 12px;
}
.companion-action-footer {
  display: flex;
  justify-content: flex-end;
  flex-wrap: wrap;
  gap: 8px;
  padding-top: 4px;
  border-top: 1px solid var(--line-soft);
}
@container desktop-content (max-width: 1080px) {
  .vd-poster-grid {
    grid-template-columns: repeat(4, minmax(0, 1fr));
  }
  .vd-workspace.has-detail {
    grid-template-columns: minmax(0, 1fr);
  }
  .vd-workspace.has-detail .vd-poster-grid {
    grid-template-columns: repeat(4, minmax(0, 1fr));
  }
  .vd-drawer {
    position: static;
    max-height: none;
  }
}
@container desktop-content (max-width: 680px) {
  .vd-poster-grid,
  .vd-workspace.has-detail .vd-poster-grid {
    grid-template-columns: repeat(3, minmax(0, 1fr));
  }
}
</style>
