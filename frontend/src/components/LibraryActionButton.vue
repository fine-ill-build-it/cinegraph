<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed } from 'vue';
import { safeHttpUrl, type LibraryInfo } from '../api/client';

const props = withDefaults(
  defineProps<{
    library: LibraryInfo;
    grabbing?: boolean;
    grabbed?: boolean;
    feedback?: string;
    playLabel?: string;
    grabLabel?: string;
    hideGrabWhenHasFile?: boolean;
    size?: 'xs' | 'sm';
    onScrim?: boolean;
  }>(),
  {
    grabbing: false,
    grabbed: false,
    feedback: undefined,
    playLabel: 'Play',
    grabLabel: 'Grab',
    hideGrabWhenHasFile: false,
    size: 'xs',
    onScrim: false,
  },
);

const emit = defineEmits<{
  grab: [];
}>();

const playUrl = computed(() => safeHttpUrl(props.library.jellyfin_url));

const mediaServerName = computed(() => {
  switch (props.library.media_source) {
    case 'plex':
      return 'Plex';
    case 'emby':
      return 'Emby';
    default:
      return 'Jellyfin';
  }
});

const effectivePlayLabel = computed(() => {
  if (props.playLabel === 'Play in Jellyfin') {
    return `Play in ${mediaServerName.value}`;
  }
  return props.playLabel;
});

const showGrabButton = computed(() => {
  if (playUrl.value) return false;
  if (props.library.in_arr || props.library.is_downloading) return false;
  if (props.hideGrabWhenHasFile && props.library.has_file) return false;
  return true;
});

const sizeClass = computed(() =>
  props.size === 'sm' ? 'text-xs px-3 py-1.5 gap-1.5' : 'text-xs px-2.5 py-1 gap-1.5',
);
</script>

<template>
  <a
    v-if="playUrl"
    :href="playUrl"
    target="_blank"
    rel="noopener noreferrer"
    :title="`Play in ${mediaServerName}`"
    :class="[
      sizeClass,
      props.onScrim
        ? 'rounded-full bg-white text-black hover:opacity-90 font-medium transition inline-flex items-center shrink-0'
        : 'rounded-full bg-zinc-100 text-zinc-950 hover:opacity-90 font-medium transition inline-flex items-center shrink-0',
    ]"
  >
    <svg class="w-3 h-3 fill-current" viewBox="0 0 16 16" aria-hidden="true">
      <path d="M4 3.2v9.6a.6.6 0 0 0 .92.51l7.8-4.8a.6.6 0 0 0 0-1.02l-7.8-4.8A.6.6 0 0 0 4 3.2Z" />
    </svg>
    <span>{{ effectivePlayLabel }}</span>
  </a>
  <button
    v-else-if="showGrabButton"
    type="button"
    :disabled="grabbing || grabbed"
    title="Send to Scryer / Radarr"
    @click="emit('grab')"
    :class="[
      sizeClass,
      props.onScrim
        ? 'rounded-full cg-poster-pill border border-amber-400/50 cg-scrim-amber hover:opacity-95 font-medium transition inline-flex items-center shrink-0 cursor-pointer disabled:opacity-55 disabled:cursor-not-allowed'
        : 'rounded-full bg-amber-500/15 hover:bg-amber-500/25 border border-amber-500/35 text-amber-300 font-medium transition inline-flex items-center shrink-0 cursor-pointer disabled:opacity-55 disabled:cursor-not-allowed',
    ]"
  >
    <svg
      v-if="!grabbing && !grabbed"
      class="w-3 h-3"
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      stroke-width="2"
      stroke-linecap="round"
      aria-hidden="true"
    >
      <path d="M8 3.2v9.6M3.2 8h9.6" />
    </svg>
    <span>{{ feedback || grabLabel }}</span>
  </button>
</template>
