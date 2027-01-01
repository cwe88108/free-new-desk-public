<script setup lang="ts">
import { descriptionToText } from '../description-text';
import { computed, onBeforeUnmount, onMounted, ref } from 'vue';
import { useRouter } from 'vue-router';
import AppIcon from '../components/AppIcon.vue';
import PosterImage from '../components/PosterImage.vue';
import { FAVORITES_MAX_BYTES, favoriteIdentity } from '@free-new-desk/contracts';
import type { DetailResult, LiveFavorite, ProgramReservation } from '@free-new-desk/contracts';
import { removeVodFavorite, removeVodFavorites, renameVodFavorite, type VodFavorite } from '../favorites';

let detailGeneration = 0;
const router = useRouter();
const favoriteRecovery = ref({ invalidCount: 0, recoveryAvailable: false });
type Tab = 'all' | 'vod' | 'live' | 'reservation';
const items = ref<VodFavorite[]>([]);
const liveItems = ref<LiveFavorite[]>([]);
const reservations = ref<ProgramReservation[]>([]);
const availableSources = ref(new Set<string>());
const sourceNames = ref(new Map<string, string>());
const detail = ref<DetailResult | null>(null);
const detailSource = ref('');
const error = ref('');
const tab = ref<Tab>('all');
const query = ref('');
const sourceFilter = ref('all');
const sort = ref<'newest' | 'name'>('newest');
const viewMode = ref<'grid' | 'list'>(localStorage.getItem('favorites.viewMode') === 'list' ? 'list' : 'grid');
const bulk = ref(false);
const selected = ref(new Set<string>());
const menuOpenKey = ref('');
const renamingKey = ref('');
const renameDraft = ref('');

const visibleVod = computed(() =>
  items.value
    .filter(
      (item) =>
        (tab.value === 'all' || tab.value === 'vod') &&
        (item.label ?? item.name).toLowerCase().includes(query.value.trim().toLowerCase()) &&
        (sourceFilter.value === 'all' || item.sourceId === sourceFilter.value),
    )
    .sort((a, b) => (sort.value === 'name' ? (a.label ?? a.name).localeCompare(b.label ?? b.name) : b.createdAt.localeCompare(a.createdAt))),
);
const visibleLive = computed(() =>
  liveItems.value
    .filter(
      (item) =>
        (tab.value === 'all' || tab.value === 'live') &&
        item.channelName.toLowerCase().includes(query.value.trim().toLowerCase()) &&
        (sourceFilter.value === 'all' || item.liveSourceId === sourceFilter.value),
    )
    .sort((a, b) => (sort.value === 'name' ? a.channelName.localeCompare(b.channelName) : b.createdAt.localeCompare(a.createdAt))),
);
const visibleReservations = computed(() =>
  reservations.value.filter(
    (item) => (tab.value === 'all' || tab.value === 'reservation') && (item.programTitle + ' ' + item.channelName).toLowerCase().includes(query.value.trim().toLowerCase()),
  ),
);
const total = computed(() => items.value.length + liveItems.value.length + reservations.value.length);

function setViewMode(mode: 'grid' | 'list') {
  viewMode.value = mode;
  localStorage.setItem('favorites.viewMode', mode);
}
function checkSources() {
  const unhealthy = items.value.filter((item) => !availableSources.value.has(item.sourceId)).map((item) => item.sourceId);
  if (!unhealthy.length) {
    error.value = '所有收藏的来源当前都可用。';
    return;
  }
  error.value = '';
  const params = new URLSearchParams([
    ['filter', 'unhealthy'],
    ['source', unhealthy[0]!],
  ]);
  void router.push(`/sources?${params.toString()}`);
}
function key(item: VodFavorite) {
  return favoriteIdentity(item);
}
async function reload() {
  const [vod, live, reserved, sources] = await Promise.all([
    window.desktop.vodFavorites.list(),
    window.desktop.live.favorites(),
    window.desktop.reservation.list(),
    window.desktop.source.list().catch(() => []),
  ]);
  items.value = vod.items;
  favoriteRecovery.value = { invalidCount: vod.invalidCount, recoveryAvailable: vod.recoveryAvailable };
  liveItems.value = live;
  reservations.value = reserved;
  availableSources.value = new Set(sources.map((item) => item.id));
  sourceNames.value = new Map(sources.map((item) => [item.id, item.name]));
}
async function open(item: VodFavorite) {
  const request = ++detailGeneration;
  detail.value = null;
  error.value = '';
  detailSource.value = item.sourceId;
  try {
    const result = await window.desktop.source.detail(item.sourceId, [item.videoId]);
    if (request === detailGeneration) detail.value = result;
  } catch (value) {
    if (request === detailGeneration) {
      detail.value = null;
      error.value = '来源不可用：' + (value instanceof Error ? value.message : String(value));
    }
  }
}
async function quickPlay(item: VodFavorite) {
  const request = ++detailGeneration;
  error.value = '';
  try {
    const d = await window.desktop.source.detail(item.sourceId, [item.videoId]);
    if (request !== detailGeneration) return;
    const episode = d.episodes[0];
    if (!episode) {
      error.value = '该收藏没有可播放的剧集。';
      return;
    }
    await window.desktop.playback.play({
      sourceId: item.sourceId,
      videoId: d.id,
      videoName: d.name,
      flag: episode.flag,
      episodeId: episode.id,
      episodeName: episode.name,
      ...(item.poster ? { poster: item.poster } : {}),
      ...(d.episodes?.length ? { episodeListJson: JSON.stringify(d.episodes) } : {}),
    });
    void router.push('/player');
  } catch (value) {
    if (request === detailGeneration) error.value = '无法播放：' + (value instanceof Error ? value.message : String(value));
  }
}
async function remove(item: VodFavorite) {
  menuOpenKey.value = '';
  detailGeneration += 1;
  if (detailSource.value === item.sourceId && detail.value?.id === item.videoId) detail.value = null;
  try {
    await removeVodFavorite(item.sourceId, item.videoId);
    await reload();
  } catch (value) {
    error.value = '删除收藏失败：' + (value instanceof Error ? value.message : String(value));
  }
}
async function play(flag: string, id: string, name: string) {
  if (!detail.value) return;
  try {
    await window.desktop.playback.play({ sourceId: detailSource.value, videoId: detail.value.id, videoName: detail.value.name, flag, episodeId: id, episodeName: name });
    void router.push('/player');
  } catch (value) {
    error.value = value instanceof Error ? value.message : String(value);
  }
}
async function playLive(item: LiveFavorite) {
  try {
    await window.desktop.live.play({ sourceId: item.liveSourceId, channelId: item.channelId, allowFallback: true });
    void router.push('/player');
  } catch (value) {
    error.value = value instanceof Error ? value.message : String(value);
  }
}
async function removeLive(item: LiveFavorite) {
  await window.desktop.live.toggleFavorite(item.liveSourceId, item.channelId);
  await reload();
}
function toggleSelection(value: string) {
  const next = new Set(selected.value);
  next.has(value) ? next.delete(value) : next.add(value);
  selected.value = next;
}
function toggleSelected(item: VodFavorite) {
  toggleSelection('vod:' + key(item));
}
async function removeSelected() {
  if (!selected.value.size || !window.confirm('确认删除选中的 ' + selected.value.size + ' 项？')) return;
  try {
    await removeVodFavorites(items.value.filter((item) => selected.value.has('vod:' + key(item))).map((item) => ({ sourceId: item.sourceId, videoId: item.videoId })));
    for (const item of liveItems.value) if (selected.value.has('live:' + item.liveSourceId + '\u0000' + item.channelId)) await window.desktop.live.removeFavorite(item.liveSourceId, item.channelId);
    for (const item of reservations.value) if (selected.value.has('reservation:' + item.id)) await window.desktop.reservation.remove(item.id);
    selected.value = new Set();
    await reload();
  } catch (value) {
    error.value = '部分删除未完成，请刷新后核对剩余项：' + (value instanceof Error ? value.message : String(value));
    await reload().catch(() => {});
  }
}
function startRename(item: VodFavorite) {
  menuOpenKey.value = '';
  renamingKey.value = key(item);
  renameDraft.value = item.label ?? item.name;
}
function cancelRename() {
  renamingKey.value = '';
  renameDraft.value = '';
}
async function confirmRename(item: VodFavorite) {
  const value = renameDraft.value.trim();
  if (!value) {
    cancelRename();
    return;
  }
  try {
    await renameVodFavorite(item.sourceId, item.videoId, value);
    cancelRename();
    await reload();
  } catch (errorValue) {
    error.value = '修改收藏名称失败：' + (errorValue instanceof Error ? errorValue.message : String(errorValue));
  }
}
function downloadFavorites(value: string, filename: string) {
  const blob = new Blob([value], { type: 'application/json' });
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = filename;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
function exportFavorites() {
  downloadFavorites(JSON.stringify({ version: 1, exportedAt: new Date().toISOString(), vod: items.value, live: liveItems.value }, null, 2), 'Free-New-Desk-Favorites.json');
}
async function exportFavoriteRecovery() {
  try {
    const raw = await window.desktop.vodFavorites.recovery();
    if (!raw) throw new Error('没有可导出的原始备份');
    downloadFavorites(raw, 'Free-New-Desk-Favorites-Recovery.json');
  } catch (value) {
    error.value = '导出原始备份失败：' + (value instanceof Error ? value.message : String(value));
  }
}
async function importFavorites(event: Event) {
  const input = event.target as HTMLInputElement;
  const file = input.files?.[0];
  if (!file) return;
  let imported = false;
  try {
    if (file.size > FAVORITES_MAX_BYTES) throw new Error('收藏文件超过 8MiB');
    const parsed: unknown = JSON.parse(await file.text());
    await window.desktop.vodFavorites.import(parsed);
    imported = true;
    await reload();
    error.value = '';
  } catch (value) {
    error.value = (imported ? '导入已保存，但列表刷新失败：' : '导入失败，未保存本次内容：') + (value instanceof Error ? value.message : String(value));
  } finally {
    input.value = '';
  }
}

onMounted(() => {
  void reload().catch((value) => {
    error.value = '读取收藏失败：' + (value instanceof Error ? value.message : String(value));
  });
});
onBeforeUnmount(() => {
  detailGeneration += 1;
});
const descriptionText = computed(() => descriptionToText(detail.value?.description));
</script>

<template>
  <section class="page favorites-page" @click="menuOpenKey = ''">
    <!-- 低频管理动作上移至页头 -->
    <header class="fv-head">
      <div>
        <h1>收藏</h1>
        <p>集中管理点播片单、常看直播频道与节目预约，点击卡片可快速查看剧集详情。</p>
      </div>
      <div class="fv-head-actions">
        <button class="fv-btn fv-btn-sm" @click="checkSources">检查来源状态</button>
        <button class="fv-btn fv-btn-sm" :class="{ active: bulk }" @click="bulk = !bulk; selected = new Set()">{{ bulk ? '完成管理' : '批量管理' }}</button>
        <button v-if="bulk" class="fv-btn fv-btn-sm fv-danger" :disabled="!selected.size" @click="removeSelected">删除选中（{{ selected.size }}）</button>
        <button class="fv-btn fv-btn-sm" @click="exportFavorites">导出 JSON</button>
        <label class="fv-btn fv-btn-sm fv-import">
          导入 JSON
          <input type="file" accept=".json,application/json" @change="importFavorites" />
        </label>
        <RouterLink class="fv-btn fv-btn-primary fv-btn-sm" to="/vod"><AppIcon name="action-add" :size="13" />前往点播发现</RouterLink>
      </div>
    </header>

    <!-- 清爽二级筛选条 -->
    <section class="fv-card fv-filter-bar">
      <div class="fv-tabs">
        <button class="fv-tab" :class="{ active: tab === 'all' }" @click="tab = 'all'">全部收藏 <span class="fv-cnt tnum">{{ total }}</span></button>
        <button class="fv-tab" :class="{ active: tab === 'vod' }" @click="tab = 'vod'">点播片单 <span class="fv-cnt tnum">{{ items.length }}</span></button>
        <button class="fv-tab" :class="{ active: tab === 'live' }" @click="tab = 'live'">直播频道 <span class="fv-cnt tnum">{{ liveItems.length }}</span></button>
        <button class="fv-tab" :class="{ active: tab === 'reservation' }" @click="tab = 'reservation'">节目预约 <span class="fv-cnt tnum">{{ reservations.length }}</span></button>
      </div>
      <div class="fv-filter-right">
        <div class="fv-search-wrap">
          <AppIcon name="nav-search" :size="13" />
          <input v-model="query" maxlength="100" placeholder="筛选收藏名称…" aria-label="搜索收藏" data-search-input />
        </div>
        <select v-model="sourceFilter" class="fv-input" aria-label="按来源筛选收藏">
          <option value="all">全部来源</option>
          <option v-for="[id, name] in sourceNames" :key="id" :value="id">{{ name }}</option>
        </select>
        <select v-model="sort" class="fv-input" aria-label="收藏排序">
          <option value="newest">按收藏时间</option>
          <option value="name">按名称</option>
        </select>
        <div class="fv-segmented">
          <button :class="{ active: viewMode === 'grid' }" title="网格" @click="setViewMode('grid')"><AppIcon name="action-grid" :size="13" /></button>
          <button :class="{ active: viewMode === 'list' }" title="列表" @click="setViewMode('list')"><AppIcon name="action-list" :size="13" /></button>
        </div>
      </div>
    </section>

    <p v-if="error" class="error-banner">{{ error }}</p>

    <div v-if="favoriteRecovery.recoveryAvailable" class="fv-card fv-recovery" role="status">
      <span>{{ favoriteRecovery.invalidCount ? `发现 ${favoriteRecovery.invalidCount} 项旧收藏数据格式异常，已隔离显示并保留原始内容。` : '历史异常收藏的原始备份仍可导出。' }}</span>
      <button class="fv-ghost-btn" @click="exportFavoriteRecovery">导出原始备份</button>
    </div>

    <div v-if="!visibleVod.length && !visibleLive.length && !visibleReservations.length" class="fv-card fv-empty">
      <AppIcon name="nav-star" :size="24" />
      <h3>当前分类暂无收藏</h3>
      <p>可在点播、搜索或直播页添加常用片单与频道。</p>
    </div>

    <div v-else class="fv-workspace" :class="{ 'has-detail': Boolean(detail) }">
      <div class="fv-main">
        <!-- 点播片单全宽 6 列海报墙 -->
        <section v-if="visibleVod.length" class="fv-card fv-section">
          <div class="fv-sec-head">
            <strong>点播片单 · {{ visibleVod.length }} 部</strong>
            <small>悬停海报一键续播，点击「⋯」重命名或取消收藏</small>
          </div>
          <div :class="viewMode === 'grid' ? 'fv-vod-grid' : 'fv-vod-list'">
            <article v-for="item in visibleVod" :key="key(item)" class="fv-vod-card" :class="{ list: viewMode === 'list' }">
              <label v-if="bulk" class="fv-bulk-check">
                <input type="checkbox" :checked="selected.has('vod:' + key(item))" @change="toggleSelected(item)" />选择
              </label>
              <button
                class="fv-poster-btn"
                :class="{ selected: detailSource === item.sourceId && detail?.id === item.videoId }"
                @dblclick="open(item)"
                @click="bulk ? toggleSelected(item) : open(item)"
              >
                <div class="fv-poster-box">
                  <PosterImage :src="item.poster" :alt="(item.label ?? item.name) + ' 海报'" />
                  <span class="fv-ep" :class="{ bad: !availableSources.has(item.sourceId) }">
                    {{ availableSources.has(item.sourceId) ? item.remark || '点播' : '来源异常' }}
                  </span>
                  <span v-if="viewMode === 'grid'" class="fv-hover-play" role="button" tabindex="-1" :aria-label="`立即播放 ${item.label ?? item.name}`" @click.stop="quickPlay(item)">
                    <AppIcon name="player-play" :size="14" />
                  </span>
                </div>
              </button>
              <div class="fv-card-foot">
                <div class="fv-card-copy">
                  <div v-if="renamingKey === key(item)" class="fv-rename-row" @click.stop>
                    <input
                      v-model="renameDraft"
                      class="fv-rename-input"
                      maxlength="80"
                      aria-label="编辑收藏显示名称"
                      @keyup.enter="confirmRename(item)"
                      @keyup.escape="cancelRename"
                    />
                    <button type="button" class="fv-op-btn active" @click="confirmRename(item)">保存</button>
                    <button type="button" class="fv-op-btn" @click="cancelRename">取消</button>
                  </div>
                  <strong v-else :title="item.label ?? item.name">{{ item.label ?? item.name }}</strong>
                  <small :class="{ bad: !availableSources.has(item.sourceId) }">
                    {{ availableSources.has(item.sourceId) ? item.sourceName : '来源暂不可用 · 收藏已保留' }}
                  </small>
                </div>
                <div class="fv-more-wrap" @click.stop>
                  <button class="fv-more-btn" aria-label="更多操作" @click="menuOpenKey = menuOpenKey === key(item) ? '' : key(item)">
                    <AppIcon name="action-more" :size="13" />
                  </button>
                  <div v-if="menuOpenKey === key(item)" class="fv-pop">
                    <button @click="quickPlay(item)">立即播放</button>
                    <button @click="startRename(item)">重命名</button>
                    <button class="danger" @click="remove(item)">取消收藏</button>
                  </div>
                </div>
              </div>
            </article>
          </div>
        </section>

        <!-- 底部对称双栏：直播频道 & 节目预约 -->
        <div v-if="visibleLive.length || visibleReservations.length" class="fv-bottom-grid" :class="{ single: !visibleLive.length || !visibleReservations.length }">
          <section v-if="visibleLive.length" class="fv-card fv-section">
            <div class="fv-sec-head">
              <strong>常看直播频道 · {{ visibleLive.length }} 个</strong>
              <RouterLink class="fv-ghost-btn" to="/live">进入直播台 →</RouterLink>
            </div>
            <div class="fv-live-grid">
              <article v-for="item in visibleLive" :key="item.liveSourceId + item.channelId" class="fv-mini-row">
                <label v-if="bulk"><input type="checkbox" :checked="selected.has('live:' + item.liveSourceId + '\u0000' + item.channelId)" @change="toggleSelection('live:' + item.liveSourceId + '\u0000' + item.channelId)" /></label>
                <div class="fv-mini-copy">
                  <strong>{{ item.channelName }}</strong>
                  <small>{{ item.group }}</small>
                </div>
                <button class="fv-op-btn active" @click="playLive(item)">播放</button>
                <button class="fv-op-btn" @click="removeLive(item)">移除</button>
              </article>
            </div>
          </section>

          <section v-if="visibleReservations.length" class="fv-card fv-section">
            <div class="fv-sec-head">
              <strong>已预约节目 · {{ visibleReservations.length }} 项</strong>
              <RouterLink class="fv-ghost-btn" to="/settings?section=reservations">预约设置 →</RouterLink>
            </div>
            <div class="fv-res-list">
              <article v-for="item in visibleReservations" :key="item.id" class="fv-mini-row">
                <label v-if="bulk"><input type="checkbox" :checked="selected.has('reservation:' + item.id)" @change="toggleSelection('reservation:' + item.id)" /></label>
                <div class="fv-mini-copy">
                  <strong>{{ item.programTitle }}</strong>
                  <small class="tnum">{{ item.channelName }} · {{ new Date(item.start).toLocaleString() }}</small>
                </div>
                <RouterLink class="fv-op-btn" to="/settings?section=reservations">管理</RouterLink>
              </article>
            </div>
          </section>
        </div>
      </div>

      <!-- 按需滑出详情抽屉 -->
      <aside v-if="detail" class="fv-card fv-drawer">
        <div class="fv-drawer-head">
          <span class="fv-badge accent">收藏详情</span>
          <button class="fv-btn fv-btn-icon" aria-label="关闭详情" @click="detail = null"><AppIcon name="action-close" :size="14" /></button>
        </div>
        <div class="fv-drawer-body">
          <img v-if="detail.poster" class="fv-detail-poster" :src="detail.poster" :alt="detail.name + ' 海报'" />
          <h2>{{ detail.name }}</h2>
          <p class="description-text">{{ descriptionText || '该来源未提供简介。' }}</p>
          <div class="fv-ep-head"><strong>剧集</strong><span class="tnum">{{ detail.episodes.length }} 集</span></div>
          <div class="fv-ep-grid">
            <button v-for="(episode, index) in detail.episodes" :key="episode.flag + episode.id" class="fv-op-btn" @click="play(episode.flag, episode.id, episode.name)">
              {{ episode.name || index + 1 }}
            </button>
          </div>
        </div>
      </aside>
    </div>
  </section>
</template>

<style scoped>
.favorites-page {
  display: flex;
  flex-direction: column;
  gap: 11px;
}
.tnum {
  font-variant-numeric: tabular-nums;
}
.fv-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  flex-wrap: wrap;
}
.fv-head h1 {
  margin: 0;
  font-size: calc(23px * var(--font-scale, 1));
  line-height: 1.2;
}
.fv-head p {
  margin: 3px 0 0;
  font-size: 12px;
  color: var(--muted);
}
.fv-head-actions {
  display: flex;
  align-items: center;
  gap: 7px;
  flex-wrap: wrap;
}
.fv-btn {
  height: 30px;
  padding: 0 11px;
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
.fv-btn.active {
  border-color: var(--accent);
  background: var(--accent-soft);
  color: var(--accent-strong);
}
.fv-btn-primary {
  background: var(--accent);
  border-color: var(--accent);
  color: var(--on-accent);
  font-weight: 600;
}
.fv-btn-icon {
  width: 28px;
  height: 28px;
  padding: 0;
}
.fv-danger {
  color: var(--danger);
  border-color: color-mix(in srgb, var(--danger) 42%, var(--line));
}
.fv-import input {
  display: none;
}
.fv-rename-row {
  display: flex;
  align-items: center;
  gap: 4px;
}
.fv-rename-input {
  min-width: 0;
  flex: 1;
  height: 24px;
  padding: 0 6px;
  border-radius: 5px;
  border: 1px solid var(--accent);
  background: var(--surface);
  color: var(--text);
  font-size: 12px;
}
.fv-card {
  background: var(--surface);
  border: 1px solid var(--line);
  border-radius: var(--radius-l, 12px);
  box-shadow: var(--shadow);
}
.fv-filter-bar {
  padding: 9px 14px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}
.fv-tabs {
  display: flex;
  align-items: center;
  gap: 4px;
  flex-wrap: wrap;
}
.fv-tab {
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
.fv-tab.active {
  background: var(--accent-soft);
  color: var(--accent-strong);
  font-weight: 650;
}
.fv-cnt {
  font-size: 11px;
  padding: 1px 6px;
  border-radius: 999px;
  background: var(--surface-2);
}
.fv-filter-right {
  display: flex;
  align-items: center;
  gap: 7px;
  flex-wrap: wrap;
}
.fv-search-wrap {
  height: 30px;
  width: 190px;
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 0 9px;
  border-radius: 7px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--muted);
}
.fv-search-wrap input {
  border: 0;
  background: transparent;
  outline: none;
  width: 100%;
  font-size: 12px;
  color: var(--text);
}
.fv-input {
  height: 30px;
  padding: 0 8px;
  border-radius: 7px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 12px;
}
.fv-segmented {
  display: inline-flex;
  padding: 2px;
  border-radius: 7px;
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
  gap: 2px;
}
.fv-segmented button {
  width: 27px;
  height: 24px;
  border: 0;
  border-radius: 5px;
  background: transparent;
  color: var(--muted);
  display: grid;
  place-items: center;
  cursor: pointer;
}
.fv-segmented button.active {
  background: var(--surface);
  color: var(--accent-strong);
}
.fv-recovery {
  padding: 10px 14px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  font-size: 12.5px;
}
.fv-workspace {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: 12px;
  align-items: start;
}
.fv-workspace.has-detail {
  grid-template-columns: minmax(0, 1fr) 326px;
}
.fv-main {
  display: flex;
  flex-direction: column;
  gap: 12px;
  min-width: 0;
}
.fv-section {
  padding: 13px 14px;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.fv-sec-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}
.fv-sec-head strong {
  font-size: 13.5px;
}
.fv-sec-head small {
  font-size: 11.5px;
  color: var(--muted);
}
.fv-ghost-btn {
  border: 0;
  background: transparent;
  color: var(--accent-strong);
  font-size: 12px;
  font-weight: 600;
  text-decoration: none;
  cursor: pointer;
}
.fv-vod-grid {
  display: grid;
  grid-template-columns: repeat(6, minmax(0, 1fr));
  gap: 12px;
}
.fv-workspace.has-detail .fv-vod-grid {
  grid-template-columns: repeat(4, minmax(0, 1fr));
}
.fv-vod-list {
  display: flex;
  flex-direction: column;
  gap: 7px;
}
.fv-vod-card {
  display: flex;
  flex-direction: column;
  gap: 5px;
  min-width: 0;
}
.fv-vod-card.list {
  display: grid;
  grid-template-columns: 72px 1fr;
  align-items: center;
  gap: 10px;
  padding: 8px;
  border-radius: 9px;
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
}
.fv-bulk-check {
  font-size: 11.5px;
  display: flex;
  align-items: center;
  gap: 4px;
}
.fv-poster-btn {
  border: 0;
  padding: 0;
  background: transparent;
  cursor: pointer;
  width: 100%;
}
.fv-poster-box {
  position: relative;
  aspect-ratio: 16 / 10.5;
  border-radius: 9px;
  overflow: hidden;
  border: 1px solid var(--line-soft);
  background: var(--surface-2);
}
.fv-poster-btn.selected .fv-poster-box {
  outline: 2px solid var(--accent);
  outline-offset: 2px;
}
.fv-poster-box img {
  width: 100%;
  height: 100%;
  object-fit: cover;
  display: block;
}
.fv-poster-fallback {
  position: absolute;
  inset: 0;
  display: grid;
  place-items: center;
  color: var(--muted);
}
.fv-ep {
  position: absolute;
  right: 6px;
  top: 6px;
  padding: 2px 6px;
  border-radius: 5px;
  font-size: 10px;
  font-weight: 600;
  background: rgba(16, 24, 19, 0.78);
  color: #edf5ef;
}
.fv-ep.bad {
  background: rgba(168, 38, 32, 0.88);
}
.fv-hover-play {
  position: absolute;
  right: 7px;
  bottom: 7px;
  width: 28px;
  height: 28px;
  border-radius: 50%;
  background: var(--accent);
  color: var(--on-accent);
  display: grid;
  place-items: center;
  opacity: 0;
  transition: opacity 0.15s ease;
}
.fv-vod-card:hover .fv-hover-play {
  opacity: 1;
}
.fv-card-foot {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 4px;
}
.fv-card-copy {
  min-width: 0;
  flex: 1;
}
.fv-card-copy strong {
  display: block;
  font-size: 12.5px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.fv-card-copy small {
  display: block;
  font-size: 11px;
  color: var(--muted);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.fv-card-copy small.bad {
  color: var(--danger);
}
.fv-more-wrap {
  position: relative;
}
.fv-more-btn {
  width: 22px;
  height: 22px;
  border: 0;
  border-radius: 5px;
  background: transparent;
  color: var(--muted);
  display: grid;
  place-items: center;
  cursor: pointer;
}
.fv-more-btn:hover {
  background: var(--surface-2);
  color: var(--text);
}
.fv-pop {
  position: absolute;
  right: 0;
  top: 24px;
  z-index: 20;
  min-width: 110px;
  padding: 5px;
  border-radius: 8px;
  border: 1px solid var(--line);
  background: var(--surface);
  box-shadow: var(--shadow-md);
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.fv-pop button {
  border: 0;
  background: transparent;
  text-align: left;
  padding: 6px 8px;
  border-radius: 5px;
  font-size: 12px;
  cursor: pointer;
}
.fv-pop button:hover {
  background: var(--accent-soft);
}
.fv-pop button.danger {
  color: var(--danger);
}
.fv-bottom-grid {
  display: grid;
  grid-template-columns: 1.2fr 1fr;
  gap: 12px;
}
.fv-bottom-grid.single {
  grid-template-columns: 1fr;
}
.fv-live-grid {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 8px;
}
.fv-res-list {
  display: flex;
  flex-direction: column;
  gap: 7px;
}
.fv-mini-row {
  padding: 8px 10px;
  border-radius: 8px;
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
  display: flex;
  align-items: center;
  gap: 8px;
}
.fv-mini-copy {
  min-width: 0;
  flex: 1;
}
.fv-mini-copy strong {
  display: block;
  font-size: 12px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.fv-mini-copy small {
  display: block;
  font-size: 10.5px;
  color: var(--muted);
}
.fv-op-btn {
  height: 25px;
  padding: 0 9px;
  border-radius: 6px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 11.5px;
  font-weight: 500;
  text-decoration: none;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
}
.fv-op-btn.active {
  border-color: color-mix(in srgb, var(--accent) 44%, transparent);
  background: var(--accent-soft);
  color: var(--accent-strong);
  font-weight: 650;
}
.fv-drawer {
  position: sticky;
  top: 0;
  max-height: calc(100vh - 110px);
  display: flex;
  flex-direction: column;
  overflow: hidden;
}
.fv-drawer-head {
  padding: 10px 13px;
  border-bottom: 1px solid var(--line-soft);
  display: flex;
  align-items: center;
  justify-content: space-between;
}
.fv-drawer-body {
  padding: 13px;
  display: flex;
  flex-direction: column;
  gap: 10px;
  overflow: auto;
}
.fv-detail-poster {
  width: 100%;
  max-height: 200px;
  object-fit: cover;
  border-radius: 9px;
}
.fv-drawer-body h2 {
  margin: 0;
  font-size: 16px;
}
.description-text {
  margin: 0;
  font-size: 12px;
  color: var(--muted);
  line-height: 1.5;
  white-space: pre-line;
}
.fv-ep-head {
  display: flex;
  justify-content: space-between;
  font-size: 12px;
}
.fv-ep-grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 6px;
}
.fv-badge {
  display: inline-flex;
  padding: 2px 7px;
  border-radius: 6px;
  font-size: 11px;
  font-weight: 600;
}
.fv-badge.accent {
  background: var(--accent-soft);
  color: var(--accent-strong);
}
.fv-empty {
  padding: 44px 20px;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 8px;
  text-align: center;
  color: var(--muted);
}
.fv-empty h3,
.fv-empty p {
  margin: 0;
}
@container desktop-content (max-width: 1020px) {
  .fv-vod-grid {
    grid-template-columns: repeat(4, minmax(0, 1fr));
  }
  .fv-bottom-grid {
    grid-template-columns: 1fr;
  }
  .fv-workspace.has-detail {
    grid-template-columns: 1fr;
  }
}
</style>
