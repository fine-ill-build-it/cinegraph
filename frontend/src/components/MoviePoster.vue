<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { resolvePosterUrl } from '../api/client';

const props = withDefaults(
  defineProps<{
    posterPath?: string | null;
    imdbId: string;
    title: string;
    year?: number | null;
    size?: 'w185' | 'w342' | 'w500';
    imgClass?: string;
    fallbackClass?: string;
    compact?: boolean;
  }>(),
  {
    posterPath: null,
    year: null,
    size: 'w342',
    imgClass: 'h-full w-full object-cover',
    fallbackClass: 'h-full w-full',
    compact: false,
  },
);

const failed = ref(false);
const src = computed(() => resolvePosterUrl(props.posterPath, props.imdbId, props.size));

watch(src, () => {
  failed.value = false;
});
</script>

<template>
  <img
    v-if="src && !failed"
    :src="src"
    :alt="title"
    loading="lazy"
    decoding="async"
    :class="imgClass"
    @error="failed = true"
  />
  <div
    v-else
    :class="[
      fallbackClass,
      'flex flex-col justify-between bg-gradient-to-b from-zinc-900 to-zinc-950 select-none overflow-hidden',
      compact ? 'p-1.5 items-center justify-center' : 'p-3.5',
    ]"
  >
    <template v-if="compact">
      <span class="text-[10px] font-semibold text-zinc-500 text-center leading-tight line-clamp-2">
        {{ title.slice(0, 2).toUpperCase() }}
      </span>
    </template>
    <template v-else>
      <span class="text-[10px] text-zinc-500 tabular-nums">{{ year ?? '' }}</span>
      <span class="text-xs font-semibold text-zinc-300 leading-snug line-clamp-3">
        {{ title }}
      </span>
    </template>
  </div>
</template>
