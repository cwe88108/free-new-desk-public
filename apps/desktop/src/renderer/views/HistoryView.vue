<script setup lang="ts">
import { computed, onMounted, ref } from 'vue';
import { useRouter } from 'vue-router';
import AppIcon from '../components/AppIcon.vue';
import type { PlaybackHistoryEntry } from '@free-new-desk/contracts';

type SortMode = 'recent' | 'name' | 'progress';
const router = useRouter();
const history = ref<PlaybackHistoryEntry[]>([]);
const query = ref('');
const source = ref('all');
const sort = ref<SortMode>('recent');
const selecting = ref(false);
const selected = ref(new Set<string>());
const busyId = ref('');
const error = ref('');
const cleanMenuOpen = ref(false);
const rowMenuId = ref('');

const sources = computed(() => [...new Map(history.value.map((item) => [item.sourceId, item.sourceName])).entries()]);
const visible = computed(() => {
  const needle = query.value.trim().toLowerCase();
  const rows = history.value.filter(
    (item) => (source.value === 'all' || item.sourceId === source.value) && (!needle || `${item.videoName} ${item.episodeName} ${item.sourceName}`.toLowerCase().includes(needle)),
  );
  return [...rows].sort((a, b) =>
    sort.value === 'name' ? a.videoName.localeCompare(b.videoName, 'zh-CN') : sort.value === 'progress' ? progress(b) - progress(a) : b.playedAt.localeCompare(a.playedAt),
  );
});

interface HistoryDayGroup {
  key: string;
  label: string;
  items: PlaybackHistoryEntry[];
}
const groupedVisible = computed<HistoryDayGroup[]>(() => {
  const buckets = new Map<string, HistoryDayGroup>();
  const startOfToday = new Date();
  startOfToday.setHours(0, 0, 0, 0);
  const startOfYesterday = new Date(startOfToday);
  startOfYesterday.setDate(startOfYesterday.getDate() - 1);
  for (const item of visible.value) {
    const played = new Date(item.playedAt);
    played.setHours(0, 0, 0, 0);
    let key = 'earlier';
    let label = '昨天与更早';
    if (played.getTime() >= startOfToday.getTime()) {
      key = 'today';
      label = '今天';
    } else if (played.getTime() >= startOfYesterday.getTime()) {
      key = 'yesterday';
      label = '昨天';
    }
    let group = buckets.get(key);
    if (!group) {
      group = { key, label, items: [] };
      buckets.set(key, group);
    }
    group.items.push(item);
  }
  return ['today', 'yesterday', 'earlier'].map((k) => buckets.get(k)).filter((group): group is HistoryDayGroup => Boolean(group));
});

const latest = computed(() => history.value.find(canResume));
const totalHoursLabel = computed(() => {
  const totalSec = history.value.reduce((sum, item) => sum + (item.position ?? 0), 0);
  const hours = totalSec / 3600;
  return hours >= 1 ? `${hours.toFixed(1)} h` : `${Math.max(0, Math.round(totalSec / 60))} min`;
});
const allVisibleSelected = computed(() => visible.value.length > 0 && visible.value.every((item) => selected.value.has(item.id)));

function toggleAllVisible() {
  if (allVisibleSelected.value) {
    selected.value = new Set();
  } else {
    selecting.value = true;
    selected.value = new Set(visible.value.map((item) => item.id));
  }
}

function formatTime(value: number | undefined) {
  const total = Math.max(0, Math.floor(value ?? 0));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  return (h ? h.toString().padStart(2, '0') + ':' : '') + m.toString().padStart(2, '0') + ':' + s.toString().padStart(2, '0');
}
function progress(item: PlaybackHistoryEntry) {
  return item.duration ? Math.min(1, Math.max(0, (item.position ?? 0) / item.duration)) : 0;
}
function canResume(item: PlaybackHistoryEntry | undefined): item is PlaybackHistoryEntry {
  return Boolean(item?.sourceId && item.videoId && item.flag !== undefined && item.episodeId);
}
function toggle(id: string) {
  selecting.value = true;
  const next = new Set(selected.value);
  next.has(id) ? next.delete(id) : next.add(id);
  selected.value = next;
}
async function reload() {
  history.value = await window.desktop.history.list(200);
}
async function resume(item: PlaybackHistoryEntry) {
  if (!canResume(item)) return;
  busyId.value = item.id;
  error.value = '';
  try {
    const played = await window.desktop.playback.play({
      sourceId: item.sourceId,
      videoId: item.videoId,
      videoName: item.videoName,
      flag: item.flag ?? '',
      episodeId: item.episodeId!,
      episodeName: item.episodeName,
      ...(item.poster ? { poster: item.poster } : {}),
      ...(item.episodes?.length ? { episodeListJson: JSON.stringify(item.episodes) } : {}),
    });
    if ((item.position ?? 0) > 5) {
      if (!played.session) throw new Error('播放回执缺少会话身份，已取消定位');
      await window.desktop.playback.control({
        command: 'seek',
        value: item.position ?? 0,
        absolute: true,
        requestId: played.session.requestId,
        loadId: played.session.loadId,
      });
    }
    await router.push('/player');
  } catch (value) {
    error.value = `无法继续播放：${value instanceof Error ? value.message : String(value)}`;
  } finally {
    busyId.value = '';
  }
}
async function playFromStart(item: PlaybackHistoryEntry) {
  rowMenuId.value = '';
  if (!canResume(item)) return;
  busyId.value = item.id;
  error.value = '';
  try {
    const played = await window.desktop.playback.play({
      sourceId: item.sourceId,
      videoId: item.videoId,
      videoName: item.videoName,
      flag: item.flag ?? '',
      episodeId: item.episodeId!,
      episodeName: item.episodeName,
      ...(item.poster ? { poster: item.poster } : {}),
      ...(item.episodes?.length ? { episodeListJson: JSON.stringify(item.episodes) } : {}),
    });
    if (!played.session) throw new Error('播放回执缺少会话身份，已取消定位');
    await window.desktop.playback.control({ command: 'seek', value: 0, absolute: true, requestId: played.session.requestId, loadId: played.session.loadId });
    await router.push('/player');
  } catch (value) {
    error.value = `无法从头播放：${value instanceof Error ? value.message : String(value)}`;
  } finally {
    busyId.value = '';
  }
}
function openDetail(item: PlaybackHistoryEntry) {
  rowMenuId.value = '';
  if (!item.sourceId || !item.videoId) return;
  void router.push({ path: '/vod', query: { source: item.sourceId, video: item.videoId } });
}
async function cleanCorrupted() {
  cleanMenuOpen.value = false;
  const corrupted = history.value.filter((item) => !(item.sourceId && item.videoId && item.flag !== undefined && item.episodeId));
  if (!corrupted.length) {
    error.value = '没有发现损坏的历史记录。';
    return;
  }
  if (!window.confirm(`检测到 ${corrupted.length} 条损坏记录（缺少来源/剧集参数，无法续播），是否删除？`)) return;
  for (const item of corrupted) await window.desktop.history.remove(item.id);
  error.value = `已清理 ${corrupted.length} 条损坏记录。`;
  await reload();
}
async function removeOne(id: string) {
  rowMenuId.value = '';
  await window.desktop.history.remove(id);
  selected.value.delete(id);
  await reload();
}
async function removeSelected() {
  if (!selected.value.size || !window.confirm(`确认删除选中的 ${selected.value.size} 条播放记录？`)) return;
  for (const id of selected.value) await window.desktop.history.remove(id);
  selected.value = new Set();
  selecting.value = false;
  await reload();
}
async function clearAll() {
  cleanMenuOpen.value = false;
  if (!history.value.length || !window.confirm('确认清空全部播放历史？收藏、来源与预约不会被删除。')) return;
  await window.desktop.history.clear();
  selected.value = new Set();
  await reload();
}
async function cleanDuplicates() {
  cleanMenuOpen.value = false;
  const seen = new Set<string>();
  const duplicates = history.value.filter((item) => {
    const k = `${item.sourceId}\u0000${item.videoId}\u0000${item.episodeId ?? item.episodeName}`;
    if (seen.has(k)) return true;
    seen.add(k);
    return false;
  });
  if (!duplicates.length) {
    error.value = '未发现重复记录。';
    return;
  }
  if (!window.confirm(`检测到 ${duplicates.length} 条重复记录，是否保留每组最新一条？`)) return;
  for (const item of duplicates) await window.desktop.history.remove(item.id);
  error.value = `已清理 ${duplicates.length} 条重复记录。`;
  await reload();
}

onMounted(reload);
</script>

<template>
  <section class="page history-page" @click="cleanMenuOpen = false; rowMenuId = ''">
    <header class="hs-head">
      <div>
        <h1>观看历史</h1>
        <p>按时间线查看观看记录，支持断点续播、条件筛选与批量清理。</p>
      </div>
      <div class="hs-head-actions">
        <div class="hs-search-wrap">
          <AppIcon name="nav-search" :size="14" />
          <input v-model="query" maxlength="100" placeholder="按片名或来源筛选历史…" aria-label="搜索播放历史" data-search-input />
        </div>
        <select v-model="source" class="hs-input" aria-label="历史来源筛选">
          <option value="all">全部来源</option>
          <option v-for="item in sources" :key="item[0]" :value="item[0]">{{ item[1] }}</option>
        </select>
        <select v-model="sort" class="hs-input" aria-label="历史排序">
          <option value="recent">最近观看</option>
          <option value="name">按名称</option>
          <option value="progress">按观看进度</option>
        </select>
        <button class="hs-btn hs-btn-sm" :class="{ active: selecting }" @click="selecting = !selecting; selected = new Set()">
          {{ selecting ? '退出选择' : '批量选择' }}
        </button>
        <button v-if="selecting && selected.size" class="hs-btn hs-btn-sm hs-danger" @click="removeSelected">删除所选（{{ selected.size }}）</button>
        <div class="hs-menu-wrap" @click.stop>
          <button class="hs-btn hs-btn-sm" @click="cleanMenuOpen = !cleanMenuOpen">清理工具 ▾</button>
          <div v-if="cleanMenuOpen" class="hs-pop">
            <button @click="cleanDuplicates">清理重复记录</button>
            <button @click="cleanCorrupted">清理损坏记录</button>
            <button class="danger" :disabled="!history.length" @click="clearAll">清空全部历史</button>
          </div>
        </div>
      </div>
    </header>

    <p v-if="error" class="hs-notice">{{ error }}</p>

    <!-- 顶部紧凑「接续上次观看」轻横幅 + 2 项本机统计 -->
    <section v-if="latest" class="hs-card hs-banner">
      <div class="hs-banner-thumb">
        <img v-if="latest.poster" :src="latest.poster" :alt="latest.videoName + ' 海报'" />
        <span v-else><AppIcon name="player-play" :size="16" /></span>
      </div>
      <div class="hs-banner-copy">
        <div class="hs-banner-top">
          <span class="hs-badge accent">接续上次观看</span>
          <strong>{{ latest.videoName }}<template v-if="latest.episodeName"> · {{ latest.episodeName }}</template></strong>
        </div>
        <div class="hs-banner-prog">
          <div class="hs-track"><i :style="{ width: Math.round(progress(latest) * 100) + '%' }" /></div>
          <small class="tnum">已看 {{ Math.round(progress(latest) * 100) }}%（{{ formatTime(latest.position) }} / {{ formatTime(latest.duration) }}）· {{ latest.sourceName }}</small>
        </div>
      </div>
      <div class="hs-banner-stats">
        <div><small>累计记录</small><strong class="tnum">{{ history.length }} 条</strong></div>
        <div><small>累计观看</small><strong class="tnum">{{ totalHoursLabel }}</strong></div>
        <button class="hs-btn hs-btn-primary" :disabled="busyId === latest.id" @click="resume(latest)">
          <AppIcon name="player-play" :size="14" />{{ busyId === latest.id ? '打开中…' : '继续播放' }}
        </button>
      </div>
    </section>

    <!-- 全宽 6 列带表头规范时间线表 -->
    <section v-if="history.length" class="hs-card hs-table-card">
      <table class="hs-table">
        <colgroup>
          <col style="width: 42px" />
          <col style="width: 32%" />
          <col style="width: 17%" />
          <col style="width: 21%" />
          <col style="width: 14%" />
          <col style="width: 136px" />
        </colgroup>
        <thead>
          <tr>
            <th class="center">
              <input type="checkbox" :checked="allVisibleSelected" aria-label="全选" @change="toggleAllVisible" />
            </th>
            <th>影片与集数</th>
            <th>所属来源</th>
            <th>观看进度</th>
            <th>最后观看</th>
            <th class="right">操作</th>
          </tr>
        </thead>
        <tbody>
          <template v-for="group in groupedVisible" :key="group.key">
            <tr class="hs-day-row">
              <td colspan="6">{{ group.label }} · {{ group.items.length }} 条记录</td>
            </tr>
            <tr v-for="item in group.items" :key="item.id">
              <td class="center">
                <input type="checkbox" :checked="selected.has(item.id)" :aria-label="`选择 ${item.videoName}`" @change="toggle(item.id)" />
              </td>
              <td>
                <div class="hs-media">
                  <div class="hs-thumb">
                    <img v-if="item.poster" :src="item.poster" :alt="item.videoName + ' 海报'" />
                    <span v-else><AppIcon name="player-play" :size="14" /></span>
                  </div>
                  <div class="hs-media-copy">
                    <strong :title="item.videoName">{{ item.videoName }}</strong>
                    <small :title="item.episodeName">{{ item.episodeName || '默认剧集' }}</small>
                  </div>
                </div>
              </td>
              <td><span class="hs-badge">{{ item.sourceName }}</span></td>
              <td>
                <div class="hs-prog-cell">
                  <div class="hs-prog-top">
                    <div class="hs-track small"><i :class="{ good: progress(item) >= 0.99 }" :style="{ width: Math.round(progress(item) * 100) + '%' }" /></div>
                    <span class="tnum" :class="{ good: progress(item) >= 0.99 }">{{ Math.round(progress(item) * 100) }}%</span>
                  </div>
                  <small class="tnum">{{ formatTime(item.position) }} / {{ formatTime(item.duration) }}</small>
                </div>
              </td>
              <td class="tnum hs-time">{{ new Date(item.playedAt).toLocaleString([], { month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit' }) }}</td>
              <td>
                <div class="hs-row-ops">
                  <button
                    class="hs-op-btn active"
                    :disabled="!canResume(item) || busyId === item.id"
                    :title="canResume(item) ? '从上次进度继续播放' : '旧记录缺少续播参数'"
                    @click="resume(item)"
                  >
                    {{ busyId === item.id ? '打开中…' : progress(item) >= 0.99 ? '重播' : '继续播放' }}
                  </button>
                  <div class="hs-menu-wrap" @click.stop>
                    <button class="hs-op-btn icon" aria-label="更多操作" @click="rowMenuId = rowMenuId === item.id ? '' : item.id">
                      <AppIcon name="action-more" :size="13" />
                    </button>
                    <div v-if="rowMenuId === item.id" class="hs-pop">
                      <button @click="playFromStart(item)">从头播放</button>
                      <button @click="openDetail(item)">查看详情</button>
                      <button class="danger" @click="removeOne(item.id)">删除记录</button>
                    </div>
                  </div>
                </div>
              </td>
            </tr>
          </template>
          <tr v-if="!visible.length">
            <td colspan="6" class="hs-empty-cell">没有符合当前筛选条件的观看记录。</td>
          </tr>
        </tbody>
      </table>
    </section>

    <div v-else class="hs-card hs-empty">
      <AppIcon name="nav-clock" :size="24" />
      <h3>还没有播放记录</h3>
      <p>媒体实际打开成功后才会自动记录观看进度。</p>
      <RouterLink class="hs-btn hs-btn-primary" to="/vod">前往点播片库</RouterLink>
    </div>
  </section>
</template>

<style scoped>
.history-page {
  display: flex;
  flex-direction: column;
  gap: 11px;
}
.tnum {
  font-variant-numeric: tabular-nums;
}
.hs-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  flex-wrap: wrap;
}
.hs-head h1 {
  margin: 0;
  font-size: calc(23px * var(--font-scale, 1));
  line-height: 1.2;
}
.hs-head p {
  margin: 3px 0 0;
  font-size: 12px;
  color: var(--muted);
}
.hs-head-actions {
  display: flex;
  align-items: center;
  gap: 7px;
  flex-wrap: wrap;
}
.hs-search-wrap {
  height: 31px;
  width: 210px;
  display: flex;
  align-items: center;
  gap: 7px;
  padding: 0 9px;
  border-radius: 7px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--muted);
}
.hs-search-wrap input {
  border: 0;
  background: transparent;
  outline: none;
  width: 100%;
  font-size: 12px;
  color: var(--text);
}
.hs-input {
  height: 31px;
  padding: 0 9px;
  border-radius: 7px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 12px;
}
.hs-btn {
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
.hs-btn.active {
  border-color: var(--accent);
  background: var(--accent-soft);
  color: var(--accent-strong);
}
.hs-btn-primary {
  background: var(--accent);
  border-color: var(--accent);
  color: var(--on-accent);
  font-weight: 600;
}
.hs-btn-sm {
  height: 31px;
  padding: 0 10px;
}
.hs-danger {
  color: var(--danger);
  border-color: color-mix(in srgb, var(--danger) 42%, var(--line));
}
.hs-notice {
  margin: 0;
  padding: 8px 12px;
  border-radius: 8px;
  background: var(--accent-soft);
  color: var(--accent-strong);
  font-size: 12px;
}
.hs-card {
  background: var(--surface);
  border: 1px solid var(--line);
  border-radius: var(--radius-l, 12px);
  box-shadow: var(--shadow);
}
.hs-banner {
  padding: 12px 16px;
  display: flex;
  align-items: center;
  gap: 15px;
  flex-wrap: wrap;
  background: color-mix(in srgb, var(--surface) 92%, var(--accent-soft));
}
.hs-banner-thumb {
  width: 74px;
  height: 46px;
  border-radius: 8px;
  overflow: hidden;
  border: 1px solid var(--line-soft);
  background: var(--surface-2);
  display: grid;
  place-items: center;
  flex: none;
}
.hs-banner-thumb img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}
.hs-banner-copy {
  min-width: 0;
  flex: 1;
}
.hs-banner-top {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.hs-banner-top strong {
  font-size: 14.5px;
}
.hs-banner-prog {
  display: flex;
  align-items: center;
  gap: 10px;
  margin-top: 5px;
  flex-wrap: wrap;
}
.hs-banner-prog small {
  font-size: 11.5px;
  color: var(--muted);
}
.hs-banner-stats {
  display: flex;
  align-items: center;
  gap: 14px;
  padding-left: 14px;
  border-left: 1px solid var(--line-soft);
}
.hs-banner-stats small {
  display: block;
  font-size: 10.5px;
  color: var(--muted);
}
.hs-banner-stats strong {
  font-size: 15px;
}
.hs-track {
  width: 170px;
  height: 5px;
  border-radius: 99px;
  background: color-mix(in srgb, var(--accent) 18%, var(--line-soft));
  overflow: hidden;
}
.hs-track.small {
  width: 90px;
}
.hs-track i {
  display: block;
  height: 100%;
  background: var(--accent);
  border-radius: 99px;
}
.hs-track i.good {
  background: var(--good);
}
.hs-table-card {
  overflow: visible;
}
.hs-table {
  width: 100%;
  border-collapse: collapse;
  font-size: 12px;
  table-layout: fixed;
}
.hs-table thead th {
  text-align: left;
  font-size: 11.5px;
  font-weight: 600;
  color: var(--muted);
  padding: 9px 11px;
  border-bottom: 1px solid var(--line);
  white-space: nowrap;
}
.hs-table tbody td {
  padding: 8px 11px;
  border-bottom: 1px solid var(--line-soft);
  vertical-align: middle;
}
.hs-table tbody tr:last-child td {
  border-bottom: 0;
}
.hs-day-row td {
  padding: 6px 12px !important;
  background: color-mix(in srgb, var(--surface-2) 72%, var(--surface));
  font-size: 11.5px;
  font-weight: 650;
  color: var(--muted);
}
.center {
  text-align: center;
}
.right {
  text-align: right;
}
.hs-media {
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 0;
}
.hs-thumb {
  width: 46px;
  height: 32px;
  border-radius: 6px;
  overflow: hidden;
  border: 1px solid var(--line-soft);
  background: var(--surface-2);
  display: grid;
  place-items: center;
  flex: none;
}
.hs-thumb img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}
.hs-media-copy {
  min-width: 0;
}
.hs-media-copy strong {
  display: block;
  font-size: 12.5px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.hs-media-copy small {
  display: block;
  font-size: 11px;
  color: var(--muted);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.hs-badge {
  display: inline-flex;
  align-items: center;
  padding: 2px 8px;
  border-radius: 6px;
  font-size: 11px;
  font-weight: 600;
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
  color: var(--muted);
  max-width: 100%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.hs-badge.accent {
  background: var(--accent-soft);
  color: var(--accent-strong);
  border-color: color-mix(in srgb, var(--accent) 30%, transparent);
}
.hs-prog-cell {
  display: flex;
  flex-direction: column;
  gap: 3px;
}
.hs-prog-top {
  display: flex;
  align-items: center;
  gap: 7px;
  font-size: 11.5px;
  font-weight: 600;
}
.hs-prog-top .good {
  color: var(--good);
}
.hs-prog-cell small {
  font-size: 10.5px;
  color: var(--muted);
}
.hs-time {
  font-size: 11.5px;
  color: var(--muted);
  white-space: nowrap;
}
.hs-row-ops {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 5px;
  flex-wrap: nowrap;
}
.hs-op-btn {
  height: 26px;
  padding: 0 9px;
  border-radius: 6px;
  border: 1px solid var(--line);
  background: var(--surface);
  color: var(--text);
  font-size: 11.5px;
  font-weight: 500;
  white-space: nowrap;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
}
.hs-op-btn.active {
  border-color: color-mix(in srgb, var(--accent) 44%, transparent);
  background: var(--accent-soft);
  color: var(--accent-strong);
  font-weight: 650;
}
.hs-op-btn.icon {
  width: 26px;
  padding: 0;
  color: var(--muted);
}
.hs-op-btn:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
.hs-menu-wrap {
  position: relative;
}
.hs-pop {
  position: absolute;
  right: 0;
  top: 32px;
  z-index: 25;
  min-width: 126px;
  padding: 5px;
  border-radius: 8px;
  border: 1px solid var(--line);
  background: var(--surface);
  box-shadow: var(--shadow-md);
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.hs-pop button {
  border: 0;
  background: transparent;
  text-align: left;
  padding: 6px 9px;
  border-radius: 5px;
  font-size: 12px;
  cursor: pointer;
}
.hs-pop button:hover {
  background: var(--accent-soft);
}
.hs-pop button.danger {
  color: var(--danger);
}
.hs-empty-cell {
  text-align: center;
  padding: 26px 12px !important;
  color: var(--muted);
}
.hs-empty {
  padding: 44px 20px;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 8px;
  text-align: center;
  color: var(--muted);
}
.hs-empty h3,
.hs-empty p {
  margin: 0;
}
</style>
