<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue';
import { useRouter } from 'vue-router';
import AppIcon from '../components/AppIcon.vue';
import { useSourceChanges } from '../source-changes';
import type { LiveSourceConfig, PlaybackHistoryEntry, ProgramReservation, SourceConfig, SourceHealth } from '@free-new-desk/contracts';
import { listVodFavorites, type VodFavorite } from '../favorites';
import { useToastStore } from '../stores/toast';

const toast = useToastStore();
useSourceChanges(refreshSourceSummary);
let sourceSummaryGeneration = 0;
let dashboardGeneration = 0;
let disposed = false;

onBeforeUnmount(() => {
  disposed = true;
  sourceSummaryGeneration++;
  dashboardGeneration++;
  updateRequest++;
});

interface ImportRecord {
  kind: string;
  name: string;
  source?: string;
  count?: number;
  importedAt: string;
}

const router = useRouter();
const sourceHealthy = ref<boolean | null>(null);
const info = ref<{ version: string; platform: string; arch: string; theme: string } | null>(null);
const recent = ref<PlaybackHistoryEntry[]>([]);
const sources = ref<SourceConfig[]>([]);
const liveSources = ref<LiveSourceConfig[]>([]);
const reservations = ref<ProgramReservation[]>([]);
const health = ref<SourceHealth[]>([]);
const diagnostics = ref<Record<string, string | number>>({});
const update = ref<{ current: string; latest: string; available: boolean; url: string; checkedAt: string; publishedAt?: string } | null>(null);
const updateError = ref('');
let updateRequest = 0;
const vodFavoriteCount = ref(0);
const liveFavoriteCount = ref(0);
const vodFavorites = ref<VodFavorite[]>([]);
const importRecords = ref<ImportRecord[]>([]);
const refreshing = ref(false);
const checkingUpdate = ref(false);
const resuming = ref(false);
const actionMessage = ref('');

async function refreshSourceSummary() {
  const generation = ++sourceSummaryGeneration;
  const [point, live, status, settings] = await Promise.allSettled([
    window.desktop.source.list(),
    window.desktop.live.listSources(),
    window.desktop.source.health(),
    window.desktop.settings.list(),
  ]);
  if (disposed || generation !== sourceSummaryGeneration) return;
  if (point.status === 'fulfilled') sources.value = point.value;
  if (live.status === 'fulfilled') liveSources.value = live.value;
  if (status.status === 'fulfilled') health.value = status.value;
  if (settings.status === 'fulfilled') importRecords.value = parseImports(settings.value);
  const fallback = liveSources.value
    .filter((item) => item.importedAt)
    .map((item) => ({
      kind: item.origin === 'local-file' ? '本地直播' : '网络直播',
      name: item.name,
      source: item.sourceLabel ?? item.endpoint,
      importedAt: item.importedAt!,
    }));
  importRecords.value = [...importRecords.value, ...fallback]
    .sort((a, b) => b.importedAt.localeCompare(a.importedAt))
    .filter((item, index, array) => array.findIndex((other) => other.name === item.name && other.importedAt === item.importedAt) === index)
    .slice(0, 5);
}

const enabledSourceIds = computed(() => new Set([...sources.value, ...liveSources.value].filter((item) => item.enabled).map((item) => item.id)));
const enabledSources = computed(() => enabledSourceIds.value.size);
const healthySources = computed(() => health.value.filter((item) => item.ok && enabledSourceIds.value.has(item.sourceId)).length);
const unhealthySources = computed(() => Math.max(0, enabledSources.value - healthySources.value));
const resumeItem = computed(() => recent.value.find((item) => item.flag !== undefined && item.episodeId));
const nextReservations = computed(() =>
  reservations.value
    .filter((item) => Date.parse(item.start) >= Date.now())
    .sort((a, b) => a.start.localeCompare(b.start))
    .slice(0, 3),
);
const sourceScore = computed(() => (health.value.length ? Math.round(health.value.reduce((sum, item) => sum + item.score, 0) / health.value.length) : 0));
const recentCards = computed(() => recent.value.filter((item) => item.id !== resumeItem.value?.id).slice(0, 4));
const favoriteCards = computed(() => vodFavorites.value.slice(0, 5));
const greeting = computed(() => {
  const hour = new Date().getHours();
  if (hour < 5) return '夜深了';
  if (hour < 11) return '早上好';
  if (hour < 14) return '午间安好';
  if (hour < 18) return '下午好';
  return '晚间安好';
});

function parseImports(settings: Record<string, string>): ImportRecord[] {
  try {
    const value = JSON.parse(settings['imports.recent'] ?? '[]') as unknown;
    return Array.isArray(value)
      ? value
          .filter(
            (item): item is ImportRecord =>
              Boolean(item && typeof item === 'object' && typeof (item as ImportRecord).name === 'string' && typeof (item as ImportRecord).importedAt === 'string'),
          )
          .slice(0, 6)
      : [];
  } catch {
    return [];
  }
}

function progress(item: PlaybackHistoryEntry | undefined) {
  return item?.duration ? Math.min(1, Math.max(0, (item.position ?? 0) / item.duration)) : 0;
}

function formatDuration(value: number | undefined) {
  const minutes = Math.max(0, Math.round((value ?? 0) / 60));
  return minutes >= 60 ? `${Math.floor(minutes / 60)} 小时 ${minutes % 60} 分钟` : `${minutes} 分钟`;
}

function formatClock(value: number | undefined) {
  const total = Math.max(0, Math.floor(value ?? 0));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  return (h ? `${String(h).padStart(2, '0')}:` : '') + `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

function reservationState(start: string): { label: string; cls: string } {
  const diff = Date.parse(start) - Date.now();
  if (diff <= 30 * 60 * 1000) return { label: '即将开始', cls: 'warn' };
  const today = new Date().toDateString() === new Date(start).toDateString();
  return { label: today ? '今日预约' : '近期预约', cls: 'accent' };
}

async function loadDashboard() {
  const generation = ++dashboardGeneration;
  const updateId = ++updateRequest;
  const current = () => !disposed && generation === dashboardGeneration;
  checkingUpdate.value = true;
  refreshing.value = true;
  actionMessage.value = '';
  void window.desktop.source.ping().then(
    (ok) => {
      if (current()) sourceHealthy.value = ok;
    },
    () => {
      if (current()) sourceHealthy.value = false;
    },
  );
  void window.desktop.diagnostics.dashboard().then(
    (value) => {
      if (current()) diagnostics.value = value;
    },
    () => {},
  );
  void window.desktop.settings
    .list()
    .catch(() => ({}) as Record<string, string>)
    .then((settingValues) => {
      if (!current() || updateId !== updateRequest) return;
      const autoEnabled = settingValues['update.autoCheck'] !== 'false' && settingValues['update.schedule'] !== 'off';
      const channel = settingValues['update.channel'] === 'daily' ? 'daily' : 'stable';
      const scheduleMs = settingValues['update.schedule'] === 'weekly' ? 7 * 24 * 60 * 60 * 1000 : 24 * 60 * 60 * 1000;
      const lastCheckMs = Date.parse(settingValues['update.lastCheck'] ?? '');
      const cachedRaw = settingValues['update.lastResult'];
      if (cachedRaw && !settingValues['update.lastError']) {
        try {
          const parsed = JSON.parse(cachedRaw) as typeof update.value;
          if (parsed && typeof parsed.current === 'string' && typeof parsed.latest === 'string') {
            update.value = parsed;
            updateError.value = '';
          }
        } catch {
          /* ignore invalid cached update json */
        }
      }
      if (!autoEnabled || (Number.isFinite(lastCheckMs) && Date.now() - lastCheckMs < scheduleMs && update.value)) {
        checkingUpdate.value = false;
        return;
      }
      void window.desktop.update
        .check(channel)
        .then(
          (value) => {
            if (current() && updateId === updateRequest) {
              update.value = value;
              updateError.value = '';
            }
          },
          (error) => {
            if (current() && updateId === updateRequest) {
              update.value = null;
              updateError.value = String(error?.message ?? '更新检查失败');
            }
          },
        )
        .finally(() => {
          if (current() && updateId === updateRequest) checkingUpdate.value = false;
        });
    });
  const summary = refreshSourceSummary();
  const results = await Promise.allSettled([
    window.desktop.app.getInfo(),
    window.desktop.history.list(8),
    window.desktop.reservation.list(),
    listVodFavorites(),
    window.desktop.live.favorites(),
  ]);
  if (!current()) return;
  if (results[0]?.status === 'fulfilled') info.value = results[0].value;
  if (results[1]?.status === 'fulfilled') recent.value = results[1].value;
  if (results[2]?.status === 'fulfilled') reservations.value = results[2].value;
  if (results[3]?.status === 'fulfilled') {
    vodFavorites.value = results[3].value;
    vodFavoriteCount.value = results[3].value.length;
  }
  if (results[4]?.status === 'fulfilled') liveFavoriteCount.value = results[4].value.length;
  await summary;
  if (!current()) return;
  refreshing.value = false;
}

function canResume(item: PlaybackHistoryEntry | undefined): item is PlaybackHistoryEntry {
  return Boolean(item?.sourceId && item.videoId && item.flag !== undefined && item.episodeId);
}

async function resume(item?: PlaybackHistoryEntry) {
  const target = item ?? resumableFirst.value;
  if (!target) return;
  resuming.value = true;
  actionMessage.value = '';
  try {
    const played = await window.desktop.playback.play({
      sourceId: target.sourceId,
      videoId: target.videoId,
      videoName: target.videoName,
      flag: target.flag ?? '',
      episodeId: target.episodeId!,
      episodeName: target.episodeName,
      ...(target.poster ? { poster: target.poster } : {}),
      ...(target.episodes?.length ? { episodeListJson: JSON.stringify(target.episodes) } : {}),
    });
    if ((target.position ?? 0) > 5) {
      if (!played.session) throw new Error('播放回执缺少会话身份，已取消定位');
      await window.desktop.playback.control({
        command: 'seek',
        value: target.position ?? 0,
        absolute: true,
        requestId: played.session.requestId,
        loadId: played.session.loadId,
      });
    }
    await router.push('/player');
  } catch (value) {
    actionMessage.value = `无法继续播放：${value instanceof Error ? value.message : String(value)}`;
    toast.error('无法继续播放', actionMessage.value);
  } finally {
    resuming.value = false;
  }
}

const resumableFirst = computed(() => recent.value.find((item) => item.flag !== undefined && item.episodeId) ?? recent.value[0]);

const hardwareDecodeLabel = computed(() => {
  const raw = diagnostics.value.hardwareDecode;
  if (!raw) return '待播放检测';
  if (typeof raw === 'object') {
    const obj = raw as Record<string, unknown>;
    const active = obj.active ?? obj.current ?? obj.mode ?? obj.hwdec;
    if (typeof active === 'string' && active.trim()) return active.trim().slice(0, 24);
    if (obj.available === true) return 'GPU 硬解就绪';
    return '待播放检测';
  }
  const text = String(raw).trim();
  if (!text) return '待播放检测';
  if (text.startsWith('{') || text.startsWith('[')) {
    try {
      const parsed = JSON.parse(text) as Record<string, unknown>;
      const active = parsed.active ?? parsed.current ?? parsed.mode ?? parsed.hwdec;
      if (typeof active === 'string' && active.trim()) return active.trim().slice(0, 24);
      if (parsed.available === true) return 'GPU 硬解就绪';
    } catch {
      /* fall through */
    }
    return 'GPU 硬解就绪';
  }
  return text.length > 22 ? text.slice(0, 22) + '…' : text;
});

async function checkUpdate() {
  const request = ++updateRequest;
  checkingUpdate.value = true;
  update.value = null;
  updateError.value = '';
  try {
    const result = await window.desktop.update.check();
    if (!disposed && request === updateRequest) {
      update.value = result;
      toast.success(result.available ? `发现新版本 ${result.latest}` : '已是最新版本');
    }
  } catch (value) {
    if (!disposed && request === updateRequest) {
      updateError.value = value instanceof Error ? value.message : String(value);
      toast.error('更新检查失败', updateError.value);
    }
  } finally {
    if (!disposed && request === updateRequest) checkingUpdate.value = false;
  }
}

onMounted(loadDashboard);
</script>

<template>
  <section class="page home-page">
    <!-- 融合四季意境横幅页头 -->
    <header class="hm-head with-masthead">
      <div class="hm-head-copy">
        <h1>{{ greeting }}，看点什么？</h1>
        <p>
          <template v-if="resumeItem">
            <b :title="resumeItem.videoName">{{ resumeItem.videoName }}</b>
            {{ resumeItem.episodeName }} 看到第 {{ Math.round(progress(resumeItem) * 100) }}%，随时继续。
          </template>
          <template v-else>实时汇总续播进度、个人片库收藏、节目预约与来源引擎健康度。</template>
        </p>
      </div>
      <div class="hm-head-actions">
        <span class="hm-badge" :class="sourceHealthy === false ? 'danger' : sourceHealthy ? 'good' : ''">
          <i class="hm-dot" />{{ sourceHealthy === null ? '检测中' : sourceHealthy ? '来源引擎正常' : '来源引擎异常' }}
        </span>
        <button class="hm-btn hm-btn-icon" :disabled="refreshing" title="刷新首页" aria-label="刷新首页" @click="loadDashboard">
          <AppIcon name="action-refresh" :size="15" />
        </button>
        <RouterLink class="hm-btn" to="/search"><AppIcon name="nav-search" :size="14" />全局搜索</RouterLink>
        <RouterLink class="hm-btn hm-btn-primary" to="/sources"><AppIcon name="action-add" :size="14" />导入来源</RouterLink>
      </div>
    </header>

    <p v-if="actionMessage" class="error-banner">{{ actionMessage }}</p>

    <div class="hm-grid">
      <!-- 左侧主栏 -->
      <div class="hm-main">
        <!-- 继续观看主焦点 -->
        <section class="hm-card hm-section">
          <div class="hm-sec-head">
            <div class="hm-sec-title">
              <h2>继续观看</h2>
              <span v-if="recent.length" class="hm-badge accent tnum">{{ recent.length }} 项未完</span>
            </div>
            <RouterLink class="hm-ghost-link" to="/history">全部历史 →</RouterLink>
          </div>

          <div v-if="resumeItem" class="hm-resume-layout" :class="{ single: !recentCards.length }">
            <!-- 首条影院大横幅 -->
            <article class="hm-hero">
              <img v-if="resumeItem.poster" :src="resumeItem.poster" alt="" decoding="async" />
              <div class="hm-hero-overlay">
                <span class="hm-hero-kicker">上次观看 · {{ resumeItem.episodeName || '最近剧集' }}</span>
                <strong class="hm-hero-title" :title="resumeItem.videoName">{{ resumeItem.videoName }}</strong>
                <small class="hm-hero-meta tnum">
                  {{ resumeItem.sourceName || '点播来源' }} · 已观看 {{ formatClock(resumeItem.position) }}
                  <template v-if="resumeItem.duration"> / {{ formatClock(resumeItem.duration) }}</template>
                  （{{ Math.round(progress(resumeItem) * 100) }}%）
                </small>
                <div class="hm-hero-actions">
                  <button class="hm-btn hm-btn-primary hm-btn-sm" :disabled="resuming || !canResume(resumeItem)" @click="resume(resumeItem)">
                    <AppIcon name="player-play" :size="13" />继续播放
                  </button>
                  <RouterLink
                    class="hm-btn hm-btn-sm hm-btn-glass"
                    :to="{ path: '/vod', query: { ...(resumeItem.sourceId ? { source: resumeItem.sourceId } : {}), ...(resumeItem.videoId ? { video: resumeItem.videoId } : {}) } }"
                  >
                    查看详情
                  </RouterLink>
                </div>
              </div>
              <div class="hm-hero-prog"><i :style="{ width: Math.round(progress(resumeItem) * 100) + '%' }" /></div>
            </article>

            <!-- 2×2 紧凑续播子卡 -->
            <div v-if="recentCards.length" class="hm-sub-grid">
              <article v-for="item in recentCards" :key="item.id" class="hm-sub-card">
                <RouterLink
                  class="hm-sub-thumb"
                  :to="{ path: '/vod', query: { ...(item.sourceId ? { source: item.sourceId } : {}), ...(item.videoId ? { video: item.videoId } : {}) } }"
                  :aria-label="`查看 ${item.videoName} 详情`"
                >
                  <img v-if="item.poster" :src="item.poster" :alt="item.videoName + ' 海报'" loading="lazy" />
                  <span v-else class="hm-sub-fallback"><AppIcon name="player-play" :size="16" /></span>
                  <span class="hm-poster-ep">{{ item.episodeName || '续播' }}</span>
                  <div class="hm-poster-prog"><i :style="{ width: Math.round(progress(item) * 100) + '%' }" /></div>
                </RouterLink>
                <div class="hm-sub-body">
                  <div class="hm-sub-copy">
                    <strong :title="item.videoName">{{ item.videoName }}</strong>
                    <small class="tnum">{{ item.sourceName || '点播' }} · 已看 {{ Math.round(progress(item) * 100) }}%</small>
                  </div>
                  <button
                    class="hm-play-fab"
                    :disabled="resuming || !canResume(item)"
                    :title="canResume(item) ? '从上次进度继续播放' : '旧记录缺少续播参数'"
                    @click="resume(item)"
                  >
                    <AppIcon name="player-play" :size="13" />
                  </button>
                </div>
              </article>
            </div>
          </div>

          <div v-else class="hm-empty">
            <AppIcon name="player-play" :size="20" />
            <span>尚无播放记录</span>
            <RouterLink class="hm-ghost-link" to="/vod">前往点播片库 →</RouterLink>
          </div>
        </section>

        <!-- 我的收藏（5列直达点播选集） -->
        <section class="hm-card hm-section hm-fav-section">
          <div class="hm-sec-head">
            <div class="hm-sec-title">
              <h2>我的收藏</h2>
              <small>点击海报直接进入点播选集</small>
            </div>
            <RouterLink class="hm-ghost-link" to="/favorites">收藏管理 →</RouterLink>
          </div>

          <div v-if="favoriteCards.length" class="hm-fav-grid">
            <RouterLink
              v-for="item in favoriteCards"
              :key="item.sourceId + '\u0000' + item.videoId"
              class="hm-poster-card"
              :to="{ path: '/vod', query: { source: item.sourceId, video: item.videoId } }"
            >
              <div class="hm-poster-box">
                <img v-if="item.poster" :src="item.poster" :alt="(item.label ?? item.name) + ' 海报'" loading="lazy" />
                <b v-else class="hm-poster-fallback">{{ (item.label ?? item.name).slice(0, 1) }}</b>
                <span v-if="item.remark" class="hm-poster-ep">{{ item.remark }}</span>
              </div>
              <strong class="hm-poster-title" :title="item.label ?? item.name">{{ item.label ?? item.name }}</strong>
              <small class="hm-poster-sub">{{ item.sourceName }}</small>
            </RouterLink>
          </div>
          <div v-else class="hm-empty">
            <AppIcon name="nav-star" :size="20" />
            <span>还没有点播收藏；在点播或搜索页可以把常看的内容收藏到这里。</span>
          </div>
        </section>

        <!-- 底部迷你播放器插槽 -->
        <slot name="mini-player" :history="recent" />
      </div>

      <!-- 右侧信息栏（3 张严密对齐卡） -->
      <aside class="hm-rail">
        <section class="hm-card hm-rail-card">
          <div class="hm-sec-head">
            <h2>系统与来源健康</h2>
            <span class="hm-badge tnum" :class="unhealthySources ? 'warn' : 'good'">{{ healthySources }} / {{ enabledSources }} 正常</span>
          </div>
          <div class="hm-health-row">
            <div
              class="hm-ring"
              :style="{
                '--score': sourceScore,
                '--ring-color': sourceScore >= 80 ? 'var(--good)' : sourceScore >= 50 ? 'var(--warn)' : 'var(--danger)',
              }"
            >
              <div class="hm-ring-inner">
                <strong class="tnum">{{ sourceScore }}</strong>
                <small>综合分</small>
              </div>
            </div>
            <div class="hm-metric-grid">
              <div class="hm-metric">
                <small>异常待处理</small>
                <strong class="tnum" :class="{ warn: unhealthySources }">{{ unhealthySources }} 项</strong>
              </div>
              <div class="hm-metric">
                <small>硬件解码</small>
                <strong :title="String(diagnostics.hardwareDecode ?? '待播放检测')">{{ hardwareDecodeLabel }}</strong>
              </div>
              <div class="hm-metric">
                <small>缓存文件</small>
                <strong class="tnum">{{ diagnostics.cacheFiles ?? 0 }} 项</strong>
              </div>
              <div class="hm-metric">
                <small>系统内存</small>
                <strong class="tnum">{{ diagnostics.memoryGB ?? '—' }} GB</strong>
              </div>
            </div>
          </div>
          <RouterLink class="hm-btn hm-btn-subtle hm-btn-sm hm-wide" :to="unhealthySources ? '/sources?filter=unhealthy' : '/sources'">
            查看来源健康明细 →
          </RouterLink>
        </section>

        <section class="hm-card hm-rail-card hm-res-card">
          <div class="hm-sec-head">
            <h2>近期节目预约</h2>
            <RouterLink class="hm-ghost-link" to="/settings?section=diagnostics">管理</RouterLink>
          </div>
          <div v-if="nextReservations.length" class="hm-res-list">
            <RouterLink v-for="item in nextReservations" :key="item.id" class="hm-res-item" to="/settings?section=diagnostics">
              <div class="hm-res-top">
                <span class="tnum">{{ new Date(item.start).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) }}</span>
                <span class="hm-badge" :class="reservationState(item.start).cls">{{ reservationState(item.start).label }}</span>
              </div>
              <strong>{{ item.programTitle }}</strong>
              <small>{{ item.channelName }} · {{ new Date(item.start).toLocaleDateString() }}</small>
            </RouterLink>
          </div>
          <div v-else class="hm-empty compact">可在直播节目单中创建预约。</div>
        </section>

        <section class="hm-card hm-rail-card">
          <div class="hm-sec-head">
            <h2>版本与更新</h2>
            <span class="hm-badge" :class="update?.available ? 'warn' : 'good'">{{ update?.available ? '有新版' : '稳定版' }}</span>
          </div>
          <div class="hm-ver-row">
            <strong class="tnum">V{{ info?.version ?? '—' }}</strong>
            <small>{{ checkingUpdate ? '正在检查…' : update?.checkedAt ? `检查于 ${new Date(update.checkedAt).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}` : '就绪' }}</small>
          </div>
          <p class="hm-ver-desc">
            {{
              checkingUpdate
                ? '正在检查新版本…'
                : updateError
                  ? '检查失败：' + updateError
                  : update
                    ? update.available
                      ? `发现新版本 ${update.latest}`
                      : '当前已是最新稳定版本。'
                    : '点击下方按钮检查更新。'
            }}
          </p>
          <div class="hm-ver-actions">
            <button class="hm-btn hm-btn-sm" style="flex: 1" :disabled="checkingUpdate" @click="checkUpdate">
              {{ checkingUpdate ? '检查中…' : '检查更新' }}
            </button>
            <RouterLink class="hm-ghost-link" to="/settings?section=update">更新设置 →</RouterLink>
          </div>
          <small v-if="importRecords.length" class="hm-import-line">
            最近导入：{{ importRecords[0]!.name }} · <RouterLink to="/sources">全部记录</RouterLink>
          </small>
        </section>
      </aside>
    </div>
  </section>
</template>

<style scoped>
.home-page {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.tnum {
  font-variant-numeric: tabular-nums;
}
.hm-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  padding: 14px 18px;
  border-radius: var(--radius-l, 12px);
  border: 1px solid var(--line);
  background: var(--masthead-wash), var(--masthead-art) right center / cover no-repeat var(--surface);
  box-shadow: var(--shadow);
}
.hm-head-copy {
  min-width: 0;
}
.hm-head h1 {
  margin: 0;
  font-size: calc(23px * var(--font-scale, 1));
  line-height: 1.22;
}
.hm-head p {
  margin: 4px 0 0;
  font-size: 12.5px;
  color: var(--muted);
  line-height: 1.5;
}
.hm-head p b {
  color: var(--accent-strong);
  font-weight: 600;
}
.hm-head-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.hm-btn {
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
.hm-btn:hover:not(:disabled) {
  border-color: var(--accent);
}
.hm-btn-primary {
  background: var(--accent);
  border-color: var(--accent);
  color: var(--on-accent);
  font-weight: 600;
}
.hm-btn-primary:hover:not(:disabled) {
  background: var(--accent-strong);
  border-color: var(--accent-strong);
}
.hm-btn-subtle {
  background: var(--surface-2);
  border-color: transparent;
}
.hm-btn-glass {
  background: rgba(255, 255, 255, 0.14);
  border-color: rgba(255, 255, 255, 0.28);
  color: #fff;
}
.hm-btn-glass:hover {
  background: rgba(255, 255, 255, 0.24);
  border-color: rgba(255, 255, 255, 0.4);
}
.hm-btn-sm {
  height: 29px;
  padding: 0 11px;
  font-size: 12px;
  border-radius: 7px;
}
.hm-btn-icon {
  width: 33px;
  padding: 0;
}
.hm-wide {
  width: 100%;
}
.hm-ghost-link {
  font-size: 12px;
  font-weight: 550;
  color: var(--accent-strong);
  text-decoration: none;
  white-space: nowrap;
}
.hm-ghost-link:hover {
  text-decoration: underline;
}
.hm-badge {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 2px 8px;
  border-radius: var(--radius-xs, 6px);
  font-size: 11px;
  font-weight: 600;
  white-space: nowrap;
  border: 1px solid var(--line-soft);
  background: var(--surface-2);
  color: var(--muted);
}
.hm-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: currentColor;
}
.hm-badge.good {
  color: var(--good);
  background: color-mix(in srgb, var(--good) 12%, var(--surface));
  border-color: color-mix(in srgb, var(--good) 34%, var(--line-soft));
}
.hm-badge.warn {
  color: var(--warn);
  background: color-mix(in srgb, var(--warn) 13%, var(--surface));
  border-color: color-mix(in srgb, var(--warn) 36%, var(--line-soft));
}
.hm-badge.danger {
  color: var(--danger);
  background: color-mix(in srgb, var(--danger) 12%, var(--surface));
  border-color: color-mix(in srgb, var(--danger) 34%, var(--line-soft));
}
.hm-badge.accent {
  color: var(--accent-strong);
  background: var(--accent-soft);
  border-color: color-mix(in srgb, var(--accent) 30%, transparent);
}
.hm-card {
  background: var(--surface);
  border: 1px solid var(--line);
  border-radius: var(--radius-l, 12px);
  box-shadow: var(--shadow);
}
.hm-grid {
  display: grid;
  grid-template-columns: minmax(0, 1fr) 296px;
  gap: 12px;
  align-items: start;
}
.hm-main {
  display: flex;
  flex-direction: column;
  gap: 12px;
  min-width: 0;
}
.hm-section {
  padding: 13px 15px;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.hm-sec-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}
.hm-sec-title {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}
.hm-sec-head h2 {
  margin: 0;
  font-size: 14.5px;
  font-weight: 650;
}
.hm-sec-title small {
  font-size: 11.5px;
  color: var(--muted);
}
.hm-resume-layout {
  display: grid;
  grid-template-columns: 1.42fr 1fr;
  gap: 10px;
  align-items: stretch;
}
.hm-resume-layout.single {
  grid-template-columns: 1fr;
}
.hm-hero {
  position: relative;
  border-radius: 10px;
  overflow: hidden;
  border: 1px solid var(--line-soft);
  min-height: 196px;
  background: linear-gradient(135deg, #162624 0%, #243830 100%);
}
.hm-hero > img {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  object-fit: cover;
  object-position: center 30%;
}
.hm-hero-overlay {
  position: relative;
  z-index: 1;
  min-height: 196px;
  background: linear-gradient(90deg, rgba(12, 22, 19, 0.92) 0%, rgba(12, 22, 19, 0.62) 56%, rgba(12, 22, 19, 0.16) 100%);
  padding: 16px 18px;
  display: flex;
  flex-direction: column;
  justify-content: flex-end;
  gap: 6px;
  color: #f3faf5;
}
.hm-hero-kicker {
  font-size: 11px;
  font-weight: 650;
  letter-spacing: 0.06em;
  color: #b7e4c2;
}
.hm-hero-title {
  font-size: 20px;
  line-height: 1.2;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
}
.hm-hero-meta {
  font-size: 11.5px;
  color: rgba(235, 246, 238, 0.82);
}
.hm-hero-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-top: 4px;
}
.hm-hero-prog {
  position: absolute;
  left: 0;
  right: 0;
  bottom: 0;
  height: 3.5px;
  background: rgba(255, 255, 255, 0.2);
  z-index: 2;
}
.hm-hero-prog i {
  display: block;
  height: 100%;
  background: var(--progress-fill, var(--accent));
}
.hm-sub-grid {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 8px;
}
.hm-sub-card {
  border: 1px solid var(--line-soft);
  border-radius: 9px;
  background: var(--surface-2);
  overflow: hidden;
  display: flex;
  flex-direction: column;
  min-width: 0;
}
.hm-sub-thumb {
  position: relative;
  height: 76px;
  background: #28302b;
  overflow: hidden;
  display: block;
}
.hm-sub-thumb img {
  width: 100%;
  height: 100%;
  object-fit: cover;
  display: block;
}
.hm-sub-fallback {
  position: absolute;
  inset: 0;
  display: grid;
  place-items: center;
  color: rgba(255, 255, 255, 0.72);
}
.hm-poster-ep {
  position: absolute;
  right: 6px;
  top: 6px;
  max-width: calc(100% - 12px);
  padding: 2px 6px;
  border-radius: 5px;
  font-size: 10px;
  font-weight: 600;
  background: rgba(16, 24, 19, 0.76);
  color: #edf5ef;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.hm-poster-prog {
  position: absolute;
  left: 0;
  right: 0;
  bottom: 0;
  height: 3px;
  background: rgba(0, 0, 0, 0.4);
}
.hm-poster-prog i {
  display: block;
  height: 100%;
  background: var(--progress-fill, var(--accent));
}
.hm-sub-body {
  padding: 7px 9px;
  display: flex;
  align-items: center;
  gap: 6px;
  flex: 1;
}
.hm-sub-copy {
  min-width: 0;
  flex: 1;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.hm-sub-copy strong {
  font-size: 12px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.hm-sub-copy small {
  font-size: 10.5px;
  color: var(--muted);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.hm-play-fab {
  width: 26px;
  height: 26px;
  border: 0;
  border-radius: 50%;
  background: var(--accent);
  color: var(--on-accent);
  display: grid;
  place-items: center;
  flex: none;
  cursor: pointer;
}
.hm-play-fab:hover:not(:disabled) {
  background: var(--accent-strong);
}
.hm-fav-grid {
  display: grid;
  grid-template-columns: repeat(5, minmax(0, 1fr));
  gap: 11px;
}
.hm-poster-card {
  display: flex;
  flex-direction: column;
  gap: 5px;
  min-width: 0;
  text-decoration: none;
  color: inherit;
}
.hm-poster-box {
  position: relative;
  aspect-ratio: 2 / 2.75;
  border-radius: 10px;
  overflow: hidden;
  border: 1px solid var(--line-soft);
  background: var(--surface-2);
  display: grid;
  place-items: center;
  transition: transform 0.16s ease, box-shadow 0.16s ease;
}
.hm-poster-card:hover .hm-poster-box {
  transform: translateY(-2px);
  box-shadow: var(--shadow-md);
}
.hm-poster-box img {
  width: 100%;
  height: 100%;
  object-fit: cover;
  display: block;
}
.hm-poster-fallback {
  font: 26px 'Iowan Old Style', 'STSong', serif;
  color: var(--accent-strong);
}
.hm-poster-title {
  font-size: 12.5px;
  font-weight: 600;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.hm-poster-sub {
  font-size: 11px;
  color: var(--muted);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  margin-top: -2px;
}
.hm-rail {
  display: flex;
  flex-direction: column;
  gap: 12px;
  min-width: 0;
}
.hm-rail-card {
  padding: 13px 14px;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.hm-health-row {
  display: flex;
  align-items: center;
  gap: 13px;
}
.hm-ring {
  width: 72px;
  height: 72px;
  border-radius: 50%;
  background: conic-gradient(var(--ring-color) calc(var(--score) * 1%), var(--line-soft) 0);
  display: grid;
  place-items: center;
  flex: none;
}
.hm-ring-inner {
  width: 54px;
  height: 54px;
  border-radius: 50%;
  background: var(--surface);
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
}
.hm-ring-inner strong {
  font-size: 18px;
  line-height: 1;
}
.hm-ring-inner small {
  font-size: 9.5px;
  color: var(--muted);
  margin-top: 2px;
}
.hm-metric-grid {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 6px;
  flex: 1;
  min-width: 0;
}
.hm-metric {
  padding: 6px 8px;
  border-radius: 7px;
  background: var(--surface-2);
  min-width: 0;
}
.hm-metric small {
  font-size: 10px;
  color: var(--muted);
  display: block;
}
.hm-metric strong {
  font-size: 12px;
  display: block;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.hm-metric strong.warn {
  color: var(--warn);
}
.hm-res-list {
  display: flex;
  flex-direction: column;
  gap: 7px;
}
.hm-res-item {
  padding: 8px 10px;
  border-radius: 8px;
  background: var(--surface-2);
  border: 1px solid var(--line-soft);
  display: flex;
  flex-direction: column;
  gap: 3px;
  text-decoration: none;
  color: inherit;
}
.hm-res-item:hover {
  border-color: var(--accent);
}
.hm-res-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  font-size: 11.5px;
  font-weight: 650;
}
.hm-res-item strong {
  font-size: 12.5px;
}
.hm-res-item small {
  font-size: 11px;
  color: var(--muted);
}
.hm-ver-row {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
}
.hm-ver-row strong {
  font-size: 20px;
}
.hm-ver-row small {
  font-size: 11px;
  color: var(--muted);
}
.hm-ver-desc {
  margin: -4px 0 0;
  font-size: 12px;
  color: var(--muted);
  line-height: 1.5;
}
.hm-ver-actions {
  display: flex;
  align-items: center;
  gap: 10px;
}
.hm-import-line {
  font-size: 11px;
  color: var(--muted);
  padding-top: 6px;
  border-top: 1px solid var(--line-soft);
}
.hm-empty {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 8px;
  padding: 18px 12px;
  border-radius: 9px;
  background: var(--surface-2);
  color: var(--muted);
  font-size: 12.5px;
  text-align: center;
}
.hm-empty.compact {
  padding: 12px;
  font-size: 12px;
}
@container desktop-content (max-width: 960px) {
  .hm-grid {
    grid-template-columns: minmax(0, 1fr);
  }
  .hm-rail {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(240px, 1fr));
  }
  .hm-resume-layout {
    grid-template-columns: 1fr;
  }
  .hm-fav-grid {
    grid-template-columns: repeat(auto-fill, minmax(130px, 1fr));
  }
}
@container desktop-content (max-width: 640px) {
  .hm-head {
    flex-direction: column;
    align-items: flex-start;
  }
}
</style>
