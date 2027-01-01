<script setup lang="ts">
import { ref } from 'vue';
import type { VideoCard } from '@free-new-desk/contracts';
import AppIcon from '../AppIcon.vue';

export interface CrossSourceCandidate {
  sourceId: string;
  sourceName: string;
  latencyMs: number;
  item: VideoCard;
}

const props = defineProps<{
  disabled: boolean;
  isLive: boolean;
  mediaTitle: string;
  currentSourceId: string;
  currentFlag: string;
  routeFlags: string[];
  liveRouteIndex: number;
  liveRouteCount: number;
  switchingTarget: string;
}>();

const emit = defineEmits<{
  (e: 'switch-flag', flag: string): void;
  (e: 'switch-live-route', routeIndex: number): void;
  (e: 'switch-cross-source', payload: CrossSourceCandidate): void;
  (e: 'close'): void;
}>();

const searching = ref(false);
const searchError = ref('');
const searchedOnce = ref(false);
const candidates = ref<CrossSourceCandidate[]>([]);

function normalizeTitleClient(raw: string): string {
  return raw
    .trim()
    .replace(/[【[(（][^】\])）]{1,24}[】\])）]/g, ' ')
    .replace(/(?:\s*[-·_:|/]?\s*(?:第[0-9一二三四五六七八九十百]+[季部集话期]|S\d{1,2}(?:E\d{1,3})?|(?:4K|8K|2160P|1080P|720P|HDR10\+?|HDR|DV|蓝光|原盘|原画|超清|高清|标清|未删减|国语|粤语|中字|双语)版?))+$/gi, '')
    .replace(/\s+/g, ' ')
    .trim();
}

async function searchOtherSources() {
  const kw = normalizeTitleClient(props.mediaTitle);
  if (!kw || searching.value) return;
  searching.value = true;
  searchedOnce.value = true;
  searchError.value = '';
  candidates.value = [];
  try {
    const outcomes = await window.desktop.source.aggregateSearch(kw);
    const list: CrossSourceCandidate[] = [];
    for (const out of outcomes) {
      if (out.status !== 'success' || !out.items?.length) continue;
      // Filter to title-relevant candidates before picking best per source
      const kwLow = kw.toLowerCase();
      const relevant = out.items.filter((item) => {
        const norm = normalizeTitleClient(item.name).toLowerCase();
        if (!norm) return false;
        return norm === kwLow || norm.includes(kwLow) || kwLow.includes(norm);
      });
      if (!relevant.length) continue;
      const sortedItems = [...relevant].sort((a, b) => {
        const na = normalizeTitleClient(a.name).toLowerCase();
        const nb = normalizeTitleClient(b.name).toLowerCase();
        const sa = na === kwLow ? 0 : na.startsWith(kwLow) || kwLow.startsWith(na) ? 1 : 2;
        const sb = nb === kwLow ? 0 : nb.startsWith(kwLow) || kwLow.startsWith(nb) ? 1 : 2;
        return sa - sb;
      });
      const best = sortedItems[0];
      if (!best) continue;
      list.push({
        sourceId: out.sourceId,
        sourceName: out.sourceName,
        latencyMs: out.latencyMs,
        item: best,
      });
    }
    list.sort((a, b) => {
      if (a.sourceId === props.currentSourceId && b.sourceId !== props.currentSourceId) return 1;
      if (b.sourceId === props.currentSourceId && a.sourceId !== props.currentSourceId) return -1;
      return a.latencyMs - b.latencyMs;
    });
    candidates.value = list;
    if (!list.length) {
      searchError.value = `未在其他启用来源中搜到「${kw}」`;
    }
  } catch (err) {
    searchError.value = err instanceof Error ? err.message : String(err);
  } finally {
    searching.value = false;
  }
}
</script>

<template>
  <div class="pp-panel">
    <div class="pp-head">
      <div class="pp-head-title">
        <AppIcon name="player-switch" :size="15" />
        <strong>{{ isLive ? '直播线路切换' : '换源与线路（保留进度续播）' }}</strong>
      </div>
      <button class="pp-close" title="返回" aria-label="返回" @click="emit('close')">
        <AppIcon name="action-close" :size="14" />
      </button>
    </div>

    <!-- 直播模式：线路切换 -->
    <template v-if="isLive">
      <div class="pp-section">
        <div class="pp-sec-head">
          <span>可用直播线路</span>
          <span class="tnum">{{ liveRouteIndex + 1 }} / {{ liveRouteCount }}</span>
        </div>
        <div v-if="liveRouteCount > 0" class="pp-flag-list">
          <button
            v-for="idx in liveRouteCount"
            :key="idx"
            class="pp-flag-item"
            :class="{ active: liveRouteIndex === idx - 1 }"
            @click="emit('switch-live-route', idx - 1)"
          >
            <strong>线路 {{ idx }}</strong>
            <span class="pp-pill">{{ liveRouteIndex === idx - 1 ? '当前' : '秒切' }}</span>
          </button>
        </div>
        <div v-else class="pp-empty">当前频道仅有单一线路。</div>
      </div>
    </template>

    <!-- 点播模式：本源线路 + 聚合跨源快切 -->
    <template v-else>
      <div class="pp-section">
        <div class="pp-sec-head">
          <span>本源备用线路（保留进度秒切）</span>
          <span class="tnum">{{ routeFlags.length }} 条</span>
        </div>
        <div v-if="routeFlags.length" class="pp-flag-list">
          <button
            v-for="flag in routeFlags"
            :key="flag"
            class="pp-flag-item"
            :class="{ active: flag === currentFlag }"
            :disabled="disabled || Boolean(switchingTarget)"
            @click="emit('switch-flag', flag)"
          >
            <strong :title="flag">{{ flag }}</strong>
            <span class="pp-pill">
              {{ switchingTarget === `flag:${flag}` ? '切换中…' : flag === currentFlag ? '当前线路' : '秒切' }}
            </span>
          </button>
        </div>
        <div v-else class="pp-note">当前影片暂无其他本源线路。</div>
      </div>

      <div class="pp-divider" />

      <div class="pp-section">
        <div class="pp-sec-head">
          <span>跨源快速换源</span>
          <span class="pp-sub">自动匹配集数并续播</span>
        </div>
        <button
          class="pp-btn pp-btn-accent"
          :disabled="disabled || searching || !mediaTitle.trim()"
          @click="searchOtherSources"
        >
          <AppIcon name="nav-search" :size="13" />
          <span>{{ searching ? '正在全源聚合检索…' : searchedOnce ? '重新搜索同片其他源' : '搜索同片其他源' }}</span>
        </button>

        <p v-if="searchError" class="pp-warn">{{ searchError }}</p>

        <div v-if="candidates.length" class="pp-cand-list">
          <button
            v-for="cand in candidates"
            :key="`${cand.sourceId}-${cand.item.id}`"
            class="pp-cand-item"
            :class="{ current: cand.sourceId === currentSourceId }"
            :disabled="Boolean(switchingTarget)"
            @click="emit('switch-cross-source', cand)"
          >
            <div class="pp-cand-copy">
              <div class="pp-cand-top">
                <strong :title="cand.sourceName">{{ cand.sourceName }}</strong>
                <span class="pp-latency tnum">{{ cand.latencyMs }}ms</span>
              </div>
              <small :title="cand.item.name">
                {{ cand.item.name }}<template v-if="cand.item.remark"> · {{ cand.item.remark }}</template>
              </small>
            </div>
            <span class="pp-pill">
              {{ switchingTarget === `src:${cand.sourceId}` ? '切换中…' : cand.sourceId === currentSourceId ? '当前源' : '续播' }}
            </span>
          </button>
        </div>
      </div>
    </template>
  </div>
</template>

<style scoped>
.pp-panel { display: flex; flex-direction: column; gap: 11px; }
.pp-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding-bottom: 8px; border-bottom: 1px solid var(--line-soft); }
.pp-head-title { display: inline-flex; align-items: center; gap: 6px; font-size: 13px; color: var(--text); }
.pp-close { width: 26px; height: 26px; border: 1px solid var(--line-soft); border-radius: 7px; background: var(--surface-2); color: var(--muted); display: grid; place-items: center; cursor: pointer; }
.pp-close:hover { color: var(--text); border-color: var(--line); }
.pp-section { display: flex; flex-direction: column; gap: 7px; }
.pp-sec-head { display: flex; align-items: center; justify-content: space-between; font-size: 11.5px; color: var(--muted); }
.pp-sub { font-size: 10.5px; }
.pp-divider { height: 1px; background: var(--line-soft); }
.pp-flag-list { display: flex; flex-direction: column; gap: 5px; max-height: 165px; overflow: auto; }
.pp-flag-item { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 8px 10px; border-radius: 8px; border: 1px solid var(--line-soft); background: var(--surface-2); color: inherit; text-align: left; cursor: pointer; }
.pp-flag-item.active { background: var(--accent-soft); border-color: var(--accent); color: var(--accent-strong); }
.pp-flag-item strong { font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.pp-btn { height: 31px; padding: 0 11px; border-radius: 8px; border: 1px solid var(--line); background: var(--surface-2); color: var(--text); font-size: 12px; font-weight: 600; display: inline-flex; align-items: center; justify-content: center; gap: 6px; cursor: pointer; }
.pp-btn-accent { background: var(--accent); border-color: var(--accent); color: var(--on-accent); }
.pp-btn-accent:hover:not(:disabled) { background: var(--accent-strong); border-color: var(--accent-strong); }
.pp-btn:disabled { opacity: 0.45; cursor: not-allowed; }
.pp-cand-list { display: flex; flex-direction: column; gap: 6px; max-height: 235px; overflow: auto; }
.pp-cand-item { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 8px 10px; border-radius: 8px; border: 1px solid var(--line-soft); background: var(--surface-2); text-align: left; color: inherit; cursor: pointer; }
.pp-cand-item:hover:not(:disabled) { border-color: var(--accent); }
.pp-cand-item.current { border-color: color-mix(in srgb, var(--accent) 45%, transparent); }
.pp-cand-copy { min-width: 0; flex: 1; }
.pp-cand-top { display: flex; align-items: center; justify-content: space-between; gap: 6px; }
.pp-cand-copy strong { font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.pp-latency { flex: none; font-size: 10.5px; color: var(--good); font-weight: 600; }
.pp-cand-copy small { display: block; font-size: 10.5px; color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; margin-top: 2px; }
.pp-pill { flex: none; padding: 2px 7px; border-radius: 99px; font-size: 10.5px; font-weight: 600; background: var(--accent-soft); color: var(--accent-strong); }
.pp-note { font-size: 11.5px; color: var(--muted); }
.pp-warn { margin: 0; font-size: 11.5px; color: var(--danger); }
.pp-empty { padding: 22px 10px; text-align: center; font-size: 12px; color: var(--muted); }
.tnum { font-variant-numeric: tabular-nums; }
</style>
