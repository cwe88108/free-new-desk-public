<script setup lang="ts">
import { computed, nextTick, onMounted, ref, watch } from 'vue';
import type { EpgProgram, LiveGroup } from '@free-new-desk/contracts';
import AppIcon from '../AppIcon.vue';

export interface EpisodeItem {
  flag: string;
  id: string;
  name: string;
}

const props = defineProps<{
  mode: 'vod-episodes' | 'live-channels' | 'live-epg';
  episodes: EpisodeItem[];
  currentFlag: string;
  currentEpisodeId: string;
  autoNext: boolean;
  liveGroups: LiveGroup[];
  liveChannelId: string;
  liveRouteIndex: number;
  liveRouteCount: number;
  epgPrograms: EpgProgram[];
  epgLoading: boolean;
}>();

const emit = defineEmits<{
  (e: 'select-episode', ep: EpisodeItem): void;
  (e: 'toggle-auto-next', value: boolean): void;
  (e: 'select-live-channel', channelId: string): void;
  (e: 'select-live-route', routeIndex: number): void;
  (e: 'refresh-epg'): void;
  (e: 'close'): void;
}>();

const reversed = ref(false);
const selectedLiveGroup = ref('');
const channelSearch = ref('');
const epGridRef = ref<HTMLElement | null>(null);

function scrollActiveEpisodeIntoView() {
  void nextTick(() => {
    const active = epGridRef.value?.querySelector<HTMLElement>('.pp-ep-btn.active');
    active?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
  });
}

onMounted(() => {
  if (props.mode === 'vod-episodes') scrollActiveEpisodeIntoView();
});

watch(
  () => [props.mode, props.currentEpisodeId, props.currentFlag, reversed.value] as const,
  ([mode]) => {
    if (mode === 'vod-episodes') scrollActiveEpisodeIntoView();
  },
);

const flagEpisodes = computed(() => {
  const list = props.currentFlag
    ? props.episodes.filter((item) => item.flag === props.currentFlag)
    : props.episodes;
  const base = list.length ? list : props.episodes;
  return reversed.value ? [...base].reverse() : base;
});

const liveGroupNames = computed(() => props.liveGroups.map((g) => g.name));

const filteredLiveChannels = computed(() => {
  const q = channelSearch.value.trim().toLowerCase();
  const targetGroups = selectedLiveGroup.value
    ? props.liveGroups.filter((g) => g.name === selectedLiveGroup.value)
    : props.liveGroups;
  const channels = targetGroups.flatMap((g) => g.channels);
  if (!q) return channels.slice(0, 200);
  return channels.filter((c) => c.name.toLowerCase().includes(q)).slice(0, 200);
});

const nowMs = computed(() => Date.now());
function isLiveProgramNow(prog: EpgProgram): boolean {
  const s = Date.parse(prog.start);
  const e = Date.parse(prog.stop);
  if (!Number.isFinite(s) || !Number.isFinite(e)) return false;
  return nowMs.value >= s && nowMs.value <= e;
}

function formatClock(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso.slice(11, 16) || '--:--';
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}
</script>

<template>
  <div class="pp-panel">
    <div class="pp-head">
      <div class="pp-head-title">
        <AppIcon :name="mode === 'live-epg' ? 'action-epg' : mode === 'live-channels' ? 'nav-live' : 'player-episodes'" :size="15" />
        <strong>{{ mode === 'live-epg' ? '节目单 EPG' : mode === 'live-channels' ? '直播频道与线路' : '选集列表' }}</strong>
      </div>
      <button class="pp-close" title="返回" aria-label="返回" @click="emit('close')">
        <AppIcon name="action-close" :size="14" />
      </button>
    </div>

    <!-- 点播选集网格 -->
    <template v-if="mode === 'vod-episodes'">
      <div class="pp-toolbar">
        <span class="pp-meta tnum">{{ currentFlag || '默认线路' }} · 共 {{ flagEpisodes.length }} 集</span>
        <div class="pp-toolbar-ops">
          <button class="pp-chip" :class="{ active: reversed }" @click="reversed = !reversed">
            {{ reversed ? '倒序' : '正序' }}
          </button>
          <button
            class="pp-chip"
            :class="{ active: autoNext }"
            role="switch"
            :aria-checked="autoNext"
            @click="emit('toggle-auto-next', !autoNext)"
          >
            自动下集
          </button>
        </div>
      </div>

      <div v-if="flagEpisodes.length" ref="epGridRef" class="pp-ep-grid">
        <button
          v-for="ep in flagEpisodes"
          :key="`${ep.flag}-${ep.id}`"
          class="pp-ep-btn tnum"
          :class="{ active: ep.id === currentEpisodeId && (!currentFlag || ep.flag === currentFlag) }"
          :title="ep.name"
          @click="emit('select-episode', ep)"
        >
          {{ ep.name }}
        </button>
      </div>
      <div v-else class="pp-empty">当前影片暂无分集列表。</div>
    </template>

    <!-- 直播频道与线路 -->
    <template v-else-if="mode === 'live-channels'">
      <div v-if="liveRouteCount > 1" class="pp-route-box">
        <div class="pp-sec-head">
          <span>当前频道线路</span>
          <span class="tnum">线路 {{ liveRouteIndex + 1 }} / {{ liveRouteCount }}</span>
        </div>
        <div class="pp-route-chips">
          <button
            v-for="idx in liveRouteCount"
            :key="idx"
            class="pp-chip tnum"
            :class="{ active: liveRouteIndex === idx - 1 }"
            @click="emit('select-live-route', idx - 1)"
          >
            线路 {{ idx }}
          </button>
        </div>
      </div>

      <div class="pp-live-filters">
        <input v-model="channelSearch" class="pp-input" placeholder="筛选频道名…" />
        <select v-model="selectedLiveGroup" class="pp-input" aria-label="直播分组">
          <option value="">全部分组</option>
          <option v-for="g in liveGroupNames" :key="g" :value="g">{{ g }}</option>
        </select>
      </div>

      <div v-if="filteredLiveChannels.length" class="pp-ch-list">
        <button
          v-for="ch in filteredLiveChannels"
          :key="ch.id"
          class="pp-ch-item"
          :class="{ active: ch.id === liveChannelId }"
          @click="emit('select-live-channel', ch.id)"
        >
          <strong :title="ch.name">{{ ch.name }}</strong>
          <small>{{ ch.group }}</small>
        </button>
      </div>
      <div v-else class="pp-empty">暂无匹配的直播频道。</div>
    </template>

    <!-- 直播 EPG 节目单 -->
    <template v-else>
      <div class="pp-toolbar">
        <span class="pp-meta tnum">今日节目单（{{ epgPrograms.length }}）</span>
        <button class="pp-chip" :disabled="epgLoading" @click="emit('refresh-epg')">
          {{ epgLoading ? '刷新中…' : '刷新 EPG' }}
        </button>
      </div>
      <div v-if="epgPrograms.length" class="pp-epg-list">
        <div
          v-for="(prog, idx) in epgPrograms"
          :key="`${prog.start}-${idx}`"
          class="pp-epg-row"
          :class="{ live: isLiveProgramNow(prog) }"
        >
          <span class="pp-epg-time tnum">{{ formatClock(prog.start) }} - {{ formatClock(prog.stop) }}</span>
          <strong :title="prog.title">{{ prog.title }}</strong>
          <span v-if="isLiveProgramNow(prog)" class="pp-pill">正在播出</span>
        </div>
      </div>
      <div v-else class="pp-empty">当前频道暂无节目单信息，可点击右上角刷新 EPG。</div>
    </template>
  </div>
</template>

<style scoped>
.pp-panel { display: flex; flex-direction: column; gap: 10px; }
.pp-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding-bottom: 8px; border-bottom: 1px solid var(--line-soft); }
.pp-head-title { display: inline-flex; align-items: center; gap: 6px; font-size: 13px; color: var(--text); }
.pp-close { width: 26px; height: 26px; border: 1px solid var(--line-soft); border-radius: 7px; background: var(--surface-2); color: var(--muted); display: grid; place-items: center; cursor: pointer; }
.pp-close:hover { color: var(--text); border-color: var(--line); }
.pp-toolbar { display: flex; align-items: center; justify-content: space-between; gap: 6px; }
.pp-toolbar-ops { display: flex; gap: 5px; }
.pp-meta { font-size: 11px; color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.pp-chip { height: 25px; padding: 0 8px; border-radius: 7px; border: 1px solid var(--line-soft); background: var(--surface-2); color: var(--text); font-size: 11px; font-weight: 500; cursor: pointer; }
.pp-chip.active { background: var(--accent-soft); border-color: var(--accent); color: var(--accent-strong); font-weight: 650; }
.pp-ep-grid { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 5px; max-height: 410px; overflow: auto; }
.pp-ep-btn { height: 32px; padding: 0 6px; border-radius: 8px; border: 1px solid var(--line-soft); background: var(--surface-2); color: var(--text); font-size: 11.5px; font-weight: 500; cursor: pointer; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.pp-ep-btn:hover { border-color: var(--accent); color: var(--accent-strong); }
.pp-ep-btn.active { background: var(--accent); border-color: var(--accent); color: var(--on-accent); font-weight: 650; }
.pp-route-box { padding: 8px; border-radius: 9px; background: var(--surface-2); border: 1px solid var(--line-soft); display: flex; flex-direction: column; gap: 6px; }
.pp-sec-head { display: flex; justify-content: space-between; font-size: 11px; color: var(--muted); }
.pp-route-chips { display: flex; flex-wrap: wrap; gap: 5px; }
.pp-live-filters { display: grid; grid-template-columns: 1fr 112px; gap: 6px; }
.pp-input { height: 29px; padding: 0 8px; border-radius: 7px; border: 1px solid var(--line); background: var(--surface); color: var(--text); font-size: 12px; min-width: 0; }
.pp-ch-list { display: flex; flex-direction: column; gap: 5px; max-height: 360px; overflow: auto; }
.pp-ch-item { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 8px 10px; border-radius: 8px; border: 1px solid var(--line-soft); background: var(--surface-2); text-align: left; color: inherit; cursor: pointer; }
.pp-ch-item.active { background: var(--accent-soft); border-color: var(--accent); color: var(--accent-strong); }
.pp-ch-item strong { font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.pp-ch-item small { flex: none; font-size: 10.5px; color: var(--muted); }
.pp-epg-list { display: flex; flex-direction: column; gap: 5px; max-height: 410px; overflow: auto; }
.pp-epg-row { display: flex; align-items: center; gap: 7px; padding: 7px 9px; border-radius: 8px; border: 1px solid var(--line-soft); background: var(--surface-2); font-size: 11.5px; }
.pp-epg-row.live { background: var(--accent-soft); border-color: var(--accent); }
.pp-epg-time { flex: none; font-size: 10.5px; color: var(--muted); }
.pp-epg-row strong { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 600; }
.pp-pill { flex: none; padding: 1px 6px; border-radius: 99px; font-size: 10px; font-weight: 700; background: var(--accent); color: var(--on-accent); }
.pp-empty { padding: 26px 10px; text-align: center; font-size: 12px; color: var(--muted); }
.tnum { font-variant-numeric: tabular-nums; }
</style>
