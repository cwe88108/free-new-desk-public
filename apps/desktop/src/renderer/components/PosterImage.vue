<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import AppIcon from './AppIcon.vue';

const props = defineProps<{ src?: string | undefined; alt: string }>();
const failed = ref(false);

const normalizedSrc = computed(() => {
  const raw = props.src?.trim() ?? '';
  if (!raw) return '';
  if (raw.startsWith('http://127.0.0.1:')) return raw;
  const clean = raw.split(/@(?:Headers|Referer|User-Agent|Cookie)=/i)[0]?.trim() ?? '';
  return clean.startsWith('//') ? `https:${clean}` : clean;
});

watch(normalizedSrc, () => {
  failed.value = false;
});
</script>
<template>
  <img
    v-if="normalizedSrc && !failed"
    :key="normalizedSrc"
    class="poster-img"
    :src="normalizedSrc"
    :alt="alt"
    loading="lazy"
    decoding="async"
    referrerpolicy="no-referrer"
    @error="failed = true"
  />
  <div v-else class="poster-placeholder" role="img" :aria-label="alt + '（暂无海报）'">
    <AppIcon name="player-play" :size="22" /><span>暂无海报</span>
  </div>
</template>

<style scoped>
.poster-img {
  width: 100%;
  height: 100%;
  display: block;
  object-fit: cover;
  object-position: center 20%;
}
.poster-placeholder {
  width: 100%;
  height: 100%;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 6px;
  color: var(--muted);
  font-size: 11.5px;
  background: var(--surface-2);
}
</style>
