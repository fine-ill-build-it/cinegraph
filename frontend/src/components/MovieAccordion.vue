<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue';
import { RouterLink } from 'vue-router';
import {
  fetchMovieDetail,
  formatScore100,
  formatTenTo100,
  formatVotes,
  isAbortError,
  type MovieDetail,
} from '../api/client';
import TransferBadges from './TransferBadges.vue';

const detailCache = new Map<string, MovieDetail>();

const props = defineProps<{
  imdbId: string;
  tmdbId?: number | null;
  overview?: string | null;
  tagline?: string | null;
  certification?: string | null;
  awards?: string | null;
  boxOffice?: string | null;
  imdbRating?: number | null;
  imdbVotes?: number | null;
  tmdbRating?: number | null;
  metacritic?: number | null;
  rtCritic?: number | null;
  rtAudience?: number | null;
  compositeScore?: number | null;
}>();

const emit = defineEmits<{
  openModal: [imdbId: string];
  pullThread: [imdbId: string];
}>();

const detail = ref<MovieDetail | null>(detailCache.get(props.imdbId) ?? null);
const loading = ref(false);
let controller: AbortController | null = null;

async function ensureDetail() {
  const cached = detailCache.get(props.imdbId);
  if (cached) {
    detail.value = cached;
    return;
  }
  controller?.abort();
  const c = new AbortController();
  controller = c;
  loading.value = true;
  try {
    // Load cached local details immediately (fast); enrich if totally unenriched
    const res = await fetchMovieDetail(props.imdbId, true, c.signal);
    if (controller !== c) return;
    detailCache.set(props.imdbId, res);
    detail.value = res;
  } catch (err) {
    if (isAbortError(err)) return;
  } finally {
    if (controller === c) loading.value = false;
  }
}

const effOverview = computed(() => detail.value?.overview ?? props.overview ?? null);
const effTagline = computed(() => detail.value?.tagline ?? props.tagline ?? null);
const effCert = computed(() => detail.value?.certification ?? props.certification ?? null);
const effAwards = computed(() => detail.value?.awards ?? props.awards ?? null);
const effBoxOffice = computed(() => detail.value?.box_office ?? props.boxOffice ?? null);
const effTmdbId = computed(() => detail.value?.tmdb_id ?? props.tmdbId ?? null);

const effImdbRating = computed(() => detail.value?.imdb_rating ?? props.imdbRating ?? null);
const effImdbVotes = computed(() => detail.value?.imdb_votes ?? props.imdbVotes ?? null);
const effTmdbRating = computed(() => detail.value?.tmdb_rating ?? props.tmdbRating ?? null);
const effMc = computed(() => detail.value?.metacritic ?? props.metacritic ?? null);
const effRtCritic = computed(() => detail.value?.rt_critic ?? props.rtCritic ?? null);
const effRtAudience = computed(() => detail.value?.rt_audience ?? props.rtAudience ?? null);
const effComposite = computed(() => detail.value?.composite_score ?? props.compositeScore ?? null);

const directors = computed(() =>
  (detail.value?.credits ?? []).filter((c) => c.role === 'director').slice(0, 3),
);
const dps = computed(() =>
  (detail.value?.credits ?? []).filter((c) => c.role === 'cinematographer').slice(0, 2),
);
const composers = computed(() =>
  (detail.value?.credits ?? []).filter((c) => c.role === 'composer').slice(0, 2),
);
const topCast = computed(() =>
  (detail.value?.credits ?? []).filter((c) => c.role === 'cast').slice(0, 5),
);

onUnmounted(() => {
  controller?.abort();
});

const countriesLabel = computed(() => {
  const list = detail.value?.countries ?? [];
  return list.slice(0, 3).join(', ');
});

const scoreTiles = computed(() => {
  const tiles: Array<{ label: string; value: string; sub?: string; tone?: string }> = [];
  if (effComposite.value !== null) {
    tiles.push({ label: 'Composite', value: `${formatScore100(effComposite.value)}/100`, tone: 'text-emerald-300' });
  }
  if (effImdbRating.value !== null) {
    tiles.push({
      label: 'IMDb',
      value: `${formatTenTo100(effImdbRating.value)}/100`,
      sub: effImdbVotes.value ? `${formatVotes(effImdbVotes.value)} votes` : undefined,
      tone: 'text-zinc-100',
    });
  }
  if (effTmdbRating.value !== null) {
    tiles.push({ label: 'TMDB', value: `${formatTenTo100(effTmdbRating.value)}/100`, tone: 'text-sky-300' });
  }
  if (effMc.value !== null) {
    tiles.push({ label: 'Metacritic', value: `${formatScore100(effMc.value)}/100`, tone: 'text-emerald-300' });
  }
  if (effRtCritic.value !== null) {
    tiles.push({ label: 'RT Critics', value: `${formatScore100(effRtCritic.value)}/100`, tone: 'text-rose-300' });
  }
  if (effRtAudience.value !== null) {
    tiles.push({ label: 'RT Audience', value: `${formatScore100(effRtAudience.value)}/100`, tone: 'text-amber-300' });
  }
  return tiles;
});

watch(
  () => props.imdbId,
  () => {
    detail.value = detailCache.get(props.imdbId) ?? null;
    void ensureDetail();
  },
);

onMounted(() => {
  void ensureDetail();
});
</script>

<template>
  <div
    class="px-4 sm:px-5 pb-4 pt-3 border-t border-zinc-800/50 bg-zinc-950/45 space-y-3 text-xs"
    @click.stop
  >
    <!-- Tagline + Overview -->
    <div class="space-y-1.5">
      <div class="flex flex-wrap items-center gap-2">
        <span
          v-if="effCert"
          class="px-1.5 py-0.5 rounded border border-zinc-700 bg-zinc-900 text-[10px] font-semibold tracking-wide text-zinc-200"
        >
          {{ effCert }}
        </span>
        <span v-if="countriesLabel" class="text-[11px] text-zinc-400">
          {{ countriesLabel }}
        </span>
        <span v-if="detail?.original_lang" class="text-[11px] uppercase text-zinc-500">
          · {{ detail.original_lang }}
        </span>
        <span v-if="effBoxOffice" class="text-[11px] text-zinc-400 tabular-nums">
          · Box Office {{ effBoxOffice }}
        </span>
        <span v-if="loading && !effOverview" class="text-[11px] text-zinc-500">
          Loading details…
        </span>
      </div>

      <p v-if="effTagline" class="text-xs italic text-amber-300/90">
        “{{ effTagline }}”
      </p>

      <p v-if="effOverview" class="text-xs text-zinc-300 leading-relaxed max-w-4xl">
        {{ effOverview }}
      </p>
      <p v-else-if="!loading" class="text-xs text-zinc-500 italic">
        No synopsis cached yet — full details will enrich automatically.
      </p>
    </div>

    <!-- Awards / Trivia Accolade Strip -->
    <div
      v-if="effAwards"
      class="inline-flex items-center gap-2 rounded-lg border border-amber-500/25 bg-amber-500/8 px-3 py-1.5 text-[11px] text-amber-200"
    >
      <span aria-hidden="true">🏆</span>
      <span>{{ effAwards }}</span>
    </div>

    <!-- Transfer & Edition Guide Panel -->
    <TransferBadges
      v-if="detail?.transfer"
      :guide="detail.transfer"
      :library="detail.library"
      detailed
    />

    <!-- Credits Grid (clickable Person filmography links) -->
    <div
      v-if="directors.length > 0 || dps.length > 0 || composers.length > 0 || topCast.length > 0"
      class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-2.5 pt-0.5"
    >
      <div v-if="directors.length > 0">
        <div class="text-[10px] uppercase tracking-wider text-zinc-500">Director</div>
        <div class="text-zinc-200 font-medium mt-0.5 flex flex-wrap gap-x-1.5 gap-y-0.5">
          <RouterLink
            v-for="(p, idx) in directors"
            :key="p.tmdb_person_id"
            :to="{ name: 'person', params: { tmdbId: p.tmdb_person_id } }"
            class="hover:text-amber-300 hover:underline underline-offset-2 transition"
          >{{ p.name }}<span v-if="idx + 1 < directors.length" class="text-zinc-500">,</span></RouterLink>
        </div>
      </div>
      <div v-if="dps.length > 0">
        <div class="text-[10px] uppercase tracking-wider text-zinc-500">Cinematography</div>
        <div class="text-zinc-300 mt-0.5 flex flex-wrap gap-x-1.5 gap-y-0.5">
          <RouterLink
            v-for="(p, idx) in dps"
            :key="p.tmdb_person_id"
            :to="{ name: 'person', params: { tmdbId: p.tmdb_person_id } }"
            class="hover:text-amber-300 hover:underline underline-offset-2 transition"
          >{{ p.name }}<span v-if="idx + 1 < dps.length" class="text-zinc-500">,</span></RouterLink>
        </div>
      </div>
      <div v-if="composers.length > 0">
        <div class="text-[10px] uppercase tracking-wider text-zinc-500">Composer</div>
        <div class="text-zinc-300 mt-0.5 flex flex-wrap gap-x-1.5 gap-y-0.5">
          <RouterLink
            v-for="(p, idx) in composers"
            :key="p.tmdb_person_id"
            :to="{ name: 'person', params: { tmdbId: p.tmdb_person_id } }"
            class="hover:text-amber-300 hover:underline underline-offset-2 transition"
          >{{ p.name }}<span v-if="idx + 1 < composers.length" class="text-zinc-500">,</span></RouterLink>
        </div>
      </div>
      <div v-if="topCast.length > 0">
        <div class="text-[10px] uppercase tracking-wider text-zinc-500">Cast</div>
        <div class="text-zinc-300 mt-0.5 flex flex-wrap gap-x-1.5 gap-y-0.5">
          <RouterLink
            v-for="(p, idx) in topCast"
            :key="p.tmdb_person_id"
            :to="{ name: 'person', params: { tmdbId: p.tmdb_person_id } }"
            class="hover:text-amber-300 hover:underline underline-offset-2 transition"
          >{{ p.name }}<span v-if="idx + 1 < topCast.length" class="text-zinc-500">,</span></RouterLink>
        </div>
      </div>
    </div>

    <!-- Unified 0–100 Score Breakdown + Quick Links -->
    <div class="flex flex-wrap items-center justify-between gap-3 pt-1">
      <div v-if="scoreTiles.length > 0" class="flex flex-wrap items-center gap-1.5">
        <div
          v-for="tile in scoreTiles"
          :key="tile.label"
          class="inline-flex items-baseline gap-1.5 rounded-lg border border-zinc-800/80 bg-zinc-900/70 px-2.5 py-1 tabular-nums"
        >
          <span class="text-[10px] text-zinc-500">{{ tile.label }}</span>
          <span class="font-semibold text-[11px]" :class="tile.tone || 'text-zinc-200'">
            {{ tile.value }}
          </span>
          <span v-if="tile.sub" class="text-[10px] text-zinc-500">{{ tile.sub }}</span>
        </div>
      </div>

      <div class="flex items-center gap-2 ml-auto">
        <a
          :href="`https://www.imdb.com/title/${imdbId}/`"
          target="_blank"
          rel="noopener noreferrer"
          class="text-[11px] text-zinc-400 hover:text-zinc-100 px-2 py-1 rounded-lg border border-zinc-800 bg-zinc-900/60 transition"
        >
          IMDb ↗
        </a>
        <a
          v-if="effTmdbId"
          :href="`https://www.themoviedb.org/movie/${effTmdbId}`"
          target="_blank"
          rel="noopener noreferrer"
          class="text-[11px] text-zinc-400 hover:text-zinc-100 px-2 py-1 rounded-lg border border-zinc-800 bg-zinc-900/60 transition"
        >
          TMDB ↗
        </a>
        <button
          type="button"
          @click="emit('pullThread', imdbId)"
          class="text-[11px] font-medium text-zinc-200 hover:text-amber-300 px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-900 transition cursor-pointer"
        >
          Explore Threads
        </button>
        <button
          type="button"
          @click="emit('openModal', imdbId)"
          class="text-[11px] font-medium text-zinc-300 hover:text-zinc-100 px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-900 transition cursor-pointer"
        >
          Full Sheet
        </button>
      </div>
    </div>
  </div>
</template>
