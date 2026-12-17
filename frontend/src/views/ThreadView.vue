<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue';
import { RouterLink, useRoute, useRouter } from 'vue-router';
import {
  browseMovies,
  fetchThread,
  formatLibraryStatus,
  formatRuntime,
  formatScore100,
  formatTenTo100,
  isAbortError,
  loadStorage,
  saveStorage,
  type MovieBrowseItem,
  type ThreadResponse,
} from '../api/client';
import LibraryActionButton from '../components/LibraryActionButton.vue';
import MovieAccordion from '../components/MovieAccordion.vue';
import MovieDetailModal from '../components/MovieDetailModal.vue';
import MoviePoster from '../components/MoviePoster.vue';
import TransferBadges from '../components/TransferBadges.vue';
import { useMovieGrab } from '../composables/useMovieGrab';

const THREAD_STATE_KEY = 'cinegraph.thread.state.v1';

const route = useRoute();
const router = useRouter();
const { grab, isGrabbing, isGrabbed, grabMessage } = useMovieGrab();

const seedSearch = ref('');
const searchResults = ref<MovieBrowseItem[]>([]);
const searching = ref(false);

const loading = ref(false);
const enriching = ref(false);
const errorMsg = ref<string | null>(null);
const threadData = ref<ThreadResponse | null>(null);
const showAllSeedTags = ref(false);
const showWeightsDrawer = ref(false);
const expandedRecId = ref<string | null>(null);
const detailImdbId = ref<string | null>(null);

interface SavedThreadState {
  seedImdbId?: string | null;
  controls?: Partial<{
    wDirector: number;
    wCinematographer: number;
    wComposer: number;
    wWriterCast: number;
    wDna: number;
    wCritic: number;
    hideOwned: boolean;
    onlyUnwatched: boolean;
    bridgeMode: boolean;
  }>;
}

const savedThread = loadStorage<SavedThreadState>(THREAD_STATE_KEY, {});

const controls = reactive({
  wDirector: savedThread.controls?.wDirector ?? 1.0,
  wCinematographer: savedThread.controls?.wCinematographer ?? 0.95,
  wComposer: savedThread.controls?.wComposer ?? 0.85,
  wWriterCast: savedThread.controls?.wWriterCast ?? 0.65,
  wDna: savedThread.controls?.wDna ?? 0.75,
  wCritic: savedThread.controls?.wCritic ?? 0.9,
  hideOwned: savedThread.controls?.hideOwned ?? false,
  onlyUnwatched: savedThread.controls?.onlyUnwatched ?? false,
  bridgeMode: savedThread.controls?.bridgeMode ?? false,
  limit: 12,
});

function persistThreadState(seedId: string | null) {
  saveStorage(THREAD_STATE_KEY, {
    seedImdbId: seedId,
    controls: {
      wDirector: controls.wDirector,
      wCinematographer: controls.wCinematographer,
      wComposer: controls.wComposer,
      wWriterCast: controls.wWriterCast,
      wDna: controls.wDna,
      wCritic: controls.wCritic,
      hideOwned: controls.hideOwned,
      onlyUnwatched: controls.onlyUnwatched,
      bridgeMode: controls.bridgeMode,
    },
  });
}

function clearSelectedSeed() {
  expandedRecId.value = null;
  threadData.value = null;
  persistThreadState(null);
  void router.push({ name: 'thread' });
}

function toggleRecExpand(imdbId: string) {
  expandedRecId.value = expandedRecId.value === imdbId ? null : imdbId;
}

let searchTimer: ReturnType<typeof setTimeout> | null = null;
let reloadTimer: ReturnType<typeof setTimeout> | null = null;
let searchController: AbortController | null = null;
let threadController: AbortController | null = null;

const currentSeedId = computed(() => {
  const param = route.params.imdbId;
  return typeof param === 'string' && param.trim() ? param.trim() : null;
});

function clearTimers() {
  if (searchTimer) {
    clearTimeout(searchTimer);
    searchTimer = null;
  }
  if (reloadTimer) {
    clearTimeout(reloadTimer);
    reloadTimer = null;
  }
}

async function runSeedSearch() {
  searchController?.abort();
  const q = seedSearch.value.trim();
  if (!q) {
    searchResults.value = [];
    searching.value = false;
    return;
  }
  const controller = new AbortController();
  searchController = controller;
  searching.value = true;
  try {
    const res = await browseMovies({ q, limit: 8 }, controller.signal);
    if (searchController !== controller) return;
    searchResults.value = res.items;
  } catch (err) {
    if (isAbortError(err)) return;
    searchResults.value = [];
  } finally {
    if (searchController === controller) {
      searching.value = false;
    }
  }
}

function scheduleSearch() {
  if (searchTimer) clearTimeout(searchTimer);
  searchTimer = setTimeout(() => void runSeedSearch(), 180);
}

function selectSeed(imdbId: string) {
  if (searchTimer) {
    clearTimeout(searchTimer);
    searchTimer = null;
  }
  searchController?.abort();
  seedSearch.value = '';
  searchResults.value = [];
  expandedRecId.value = null;
  persistThreadState(imdbId);
  void router.push({ name: 'thread', params: { imdbId } });
}

async function loadThread(enrichSeed = false) {
  if (reloadTimer) {
    clearTimeout(reloadTimer);
    reloadTimer = null;
  }
  threadController?.abort();
  if (!currentSeedId.value) {
    threadData.value = null;
    loading.value = false;
    enriching.value = false;
    return;
  }

  const controller = new AbortController();
  threadController = controller;
  showAllSeedTags.value = false;
  if (enrichSeed) enriching.value = true;
  loading.value = true;
  errorMsg.value = null;
  try {
    const res = await fetchThread(
      currentSeedId.value,
      {
        w_director: controls.wDirector,
        w_cinematographer: controls.wCinematographer,
        w_composer: controls.wComposer,
        w_writer_cast: controls.wWriterCast,
        w_dna: controls.wDna,
        w_critic: controls.wCritic,
        hide_owned: controls.hideOwned,
        only_unwatched: controls.onlyUnwatched,
        bridge_mode: controls.bridgeMode,
        limit: controls.limit,
        enrich_seed: enrichSeed,
      },
      controller.signal,
    );
    if (threadController !== controller) return;
    threadData.value = res;
  } catch (err) {
    if (isAbortError(err)) return;
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    if (threadController === controller) {
      loading.value = false;
      enriching.value = false;
    }
  }
}

function scheduleThreadReload() {
  if (!currentSeedId.value) return;
  if (reloadTimer) clearTimeout(reloadTimer);
  reloadTimer = setTimeout(() => void loadThread(false), 150);
}

function edgeColor(edgeType: string): string {
  switch (edgeType) {
    case 'director':
      return 'bg-amber-500/15 text-amber-200 border-amber-500/40';
    case 'cinematographer':
      return 'bg-cyan-500/15 text-cyan-200 border-cyan-500/40';
    case 'composer':
      return 'bg-fuchsia-500/15 text-fuchsia-200 border-fuchsia-500/40';
    case 'writer_cast':
      return 'bg-indigo-500/15 text-indigo-200 border-indigo-500/40';
    case 'dna':
      return 'bg-emerald-500/15 text-emerald-200 border-emerald-500/40';
    case 'critic_coendorsement':
      return 'bg-rose-500/15 text-rose-200 border-rose-500/40';
    case 'bridge_craft':
    case 'bridge_stretch':
      return 'bg-violet-500/20 text-violet-200 border-violet-500/50';
    default:
      return 'bg-zinc-800 text-zinc-300 border-zinc-700';
  }
}

function creditsByRole(role: string) {
  if (!threadData.value) return [];
  return threadData.value.seed.credits
    .filter((c) => c.role === role)
    .slice(0, role === 'cast' ? 4 : 3);
}

watch(currentSeedId, (nextId) => {
  if (reloadTimer) {
    clearTimeout(reloadTimer);
    reloadTimer = null;
  }
  threadController?.abort();
  expandedRecId.value = null;
  if (nextId) {
    persistThreadState(nextId);
  }
  void loadThread(false);
});

watch(controls, () => {
  persistThreadState(currentSeedId.value ?? savedThread.seedImdbId ?? null);
});

onMounted(() => {
  if (!currentSeedId.value && savedThread.seedImdbId) {
    void router.replace({ name: 'thread', params: { imdbId: savedThread.seedImdbId } });
    return;
  }
  if (currentSeedId.value) {
    persistThreadState(currentSeedId.value);
  }
  void loadThread(false);
});

onUnmounted(() => {
  clearTimers();
  searchController?.abort();
  threadController?.abort();
});
</script>

<template>
  <div class="space-y-6">
    <!-- Header & seed search -->
    <div class="flex flex-col lg:flex-row lg:items-end justify-between gap-4">
      <div>
        <h1 class="text-2xl font-semibold tracking-tight text-zinc-100">Threads</h1>
        <p class="text-sm text-zinc-400 mt-0.5">
          Trace connected films across directors, cinematographers, composers, themes, and shared critics.
        </p>
      </div>

      <div class="relative w-full lg:w-96">
        <input
          v-model="seedSearch"
          type="search"
          aria-label="Search any film to explore connections"
          placeholder="Search any film…"
          @input="scheduleSearch"
          class="w-full rounded-xl border border-zinc-800 bg-zinc-900/90 px-3.5 py-2 text-sm text-zinc-100 placeholder-zinc-500 focus:border-zinc-600"
        />
        <div
          v-if="searchResults.length > 0"
          class="absolute z-20 mt-1.5 w-full rounded-xl border border-zinc-700 bg-zinc-900 shadow-2xl overflow-hidden"
        >
          <button
            v-for="m in searchResults"
            :key="m.imdb_id"
            type="button"
            @click="selectSeed(m.imdb_id)"
            class="w-full px-3.5 py-2.5 text-left hover:bg-zinc-800 flex items-center justify-between gap-2 text-sm cursor-pointer border-b border-zinc-800/60 last:border-b-0"
          >
            <span class="truncate text-zinc-100">
              {{ m.title }} <span v-if="m.year" class="text-zinc-500 font-mono">({{ m.year }})</span>
            </span>
            <span v-if="m.composite_score !== null" class="text-xs tabular-nums font-medium text-amber-300 shrink-0">
              {{ formatScore100(m.composite_score) }}/100
            </span>
          </button>
        </div>
        <div v-else-if="searching" class="absolute right-3 top-2.5 text-xs text-zinc-500">
          …
        </div>
      </div>
    </div>

    <div
      v-if="errorMsg"
      class="rounded-xl border border-rose-500/40 bg-rose-500/10 px-4 py-3 text-sm text-rose-200"
    >
      {{ errorMsg }}
    </div>

    <!-- Empty prompt when no seed chosen -->
    <div
      v-if="!currentSeedId"
      class="rounded-2xl border border-dashed border-zinc-800 bg-zinc-900/30 p-12 text-center space-y-2"
    >
      <p class="text-zinc-200 font-medium">Pick any seed movie to explore its 6-edge graph</p>
      <p class="text-xs text-zinc-500 max-w-lg mx-auto">
        Search above or click <strong>Pull Thread</strong> on any film in Discover. Enrich with TMDB in Settings for full Director, Cinematographer (DP), Composer, and Keyword edges.
      </p>
    </div>

    <template v-else-if="threadData">
      <!-- Seed Detail Card -->
      <section class="rounded-2xl cg-surface p-5 flex flex-col md:flex-row gap-5">
        <div class="w-32 sm:w-36 h-48 sm:h-[216px] rounded-xl overflow-hidden border border-zinc-800/80 bg-zinc-950 shrink-0">
          <MoviePoster
            :poster-path="threadData.seed.poster_path"
            :imdb-id="threadData.seed.imdb_id"
            :title="threadData.seed.title"
            :year="threadData.seed.year"
            size="w342"
          />
        </div>

        <div class="flex-1 min-w-0 space-y-3">
          <div class="flex flex-wrap items-start justify-between gap-3">
            <div>
              <div class="flex flex-wrap items-baseline gap-2">
                <h2 class="text-xl font-semibold tracking-tight text-zinc-100">{{ threadData.seed.title }}</h2>
                <span class="text-xs text-zinc-400 tabular-nums">
                  {{ [threadData.seed.year, formatRuntime(threadData.seed.runtime_min)].filter(Boolean).join(' · ') }}
                </span>
                <TransferBadges v-if="threadData.seed.transfer" :summary="threadData.seed.transfer" :library="threadData.seed.library" :max-badges="3" />
              </div>
              <div class="flex flex-wrap items-center gap-1.5 mt-1.5 text-xs text-zinc-400">
                <span>{{ threadData.seed.genres.join(', ') }}</span>
                <template v-if="threadData.seed.library.jellyfin_tags.length > 0">
                  <span class="text-zinc-600" aria-hidden="true">·</span>
                  <span
                    v-for="tag in showAllSeedTags ? threadData.seed.library.jellyfin_tags : threadData.seed.library.jellyfin_tags.slice(0, 5)"
                    :key="tag"
                    class="text-[11px] text-zinc-500"
                  >
                    #{{ tag }}
                  </span>
                  <button
                    v-if="threadData.seed.library.jellyfin_tags.length > 5"
                    type="button"
                    @click="showAllSeedTags = !showAllSeedTags"
                    class="text-[11px] text-zinc-400 hover:text-zinc-200 underline underline-offset-2 cursor-pointer"
                  >
                    {{ showAllSeedTags ? 'Less' : `+${threadData.seed.library.jellyfin_tags.length - 5} more` }}
                  </button>
                </template>
              </div>
            </div>

            <div class="flex flex-wrap items-center gap-2">
              <button
                type="button"
                @click="clearSelectedSeed"
                class="px-3 py-1.5 rounded-full text-xs font-medium text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/70 transition cursor-pointer"
              >
                Clear
              </button>
              <button
                type="button"
                :disabled="enriching"
                @click="loadThread(true)"
                class="px-3 py-1.5 rounded-full text-xs font-medium bg-zinc-900 hover:bg-zinc-800 border border-zinc-800 text-zinc-200 cursor-pointer disabled:opacity-50"
              >
                {{ enriching ? 'Refreshing…' : 'Refresh Metadata' }}
              </button>
              <LibraryActionButton
                :library="threadData.seed.library"
                :grabbing="isGrabbing(threadData.seed.imdb_id)"
                :grabbed="isGrabbed(threadData.seed.imdb_id)"
                :feedback="grabMessage(threadData.seed.imdb_id)"
                size="sm"
                @grab="grab(threadData.seed, () => loadThread(false))"
              />
            </div>
          </div>

          <p v-if="threadData.seed.tagline" class="text-xs italic text-amber-300/90">
            “{{ threadData.seed.tagline }}”
          </p>

          <p v-if="threadData.seed.overview" class="text-sm text-zinc-300 leading-relaxed">
            {{ threadData.seed.overview }}
          </p>

          <div
            v-if="threadData.seed.awards"
            class="inline-flex items-center gap-2 rounded-lg border border-amber-500/25 bg-amber-500/8 px-3 py-1 text-xs text-amber-200"
          >
            <span aria-hidden="true">🏆</span>
            <span>{{ threadData.seed.awards }}</span>
          </div>

          <!-- Unified 0–100 score strip -->
          <div class="flex flex-wrap items-center gap-4 text-xs tabular-nums text-zinc-400">
            <span
              v-if="threadData.seed.composite_score !== null"
              :title="`Composite score across ${threadData.seed.source_count} source(s)`"
              class="px-2.5 py-1 rounded-lg bg-emerald-500/12 text-emerald-300 ring-1 ring-inset ring-emerald-500/25 font-semibold"
            >
              {{ formatScore100(threadData.seed.composite_score) }}/100
            </span>
            <span v-if="threadData.seed.imdb_rating !== null">
              IMDb <strong class="text-zinc-200 font-medium">{{ formatTenTo100(threadData.seed.imdb_rating) }}</strong>
            </span>
            <span v-if="threadData.seed.tmdb_rating !== null">
              TMDB <strong class="text-sky-300 font-medium">{{ formatTenTo100(threadData.seed.tmdb_rating) }}</strong>
            </span>
            <span v-if="threadData.seed.metacritic !== null">
              MC <strong class="text-emerald-300 font-medium">{{ formatScore100(threadData.seed.metacritic) }}</strong>
            </span>
            <span v-if="threadData.seed.rt_critic !== null">
              RT <strong class="text-rose-300 font-medium">{{ formatScore100(threadData.seed.rt_critic) }}</strong>
            </span>
            <span v-if="threadData.seed.rt_audience !== null">
              Audience <strong class="text-amber-300 font-medium">{{ formatScore100(threadData.seed.rt_audience) }}</strong>
            </span>
          </div>

          <!-- Typed credits summary (clickable Person links) -->
          <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-2 text-xs pt-1">
            <div v-if="creditsByRole('director').length">
              <span class="text-zinc-500">Director:</span>
              <span class="text-zinc-200 ml-1 inline-flex flex-wrap gap-x-1">
                <RouterLink
                  v-for="(p, idx) in creditsByRole('director')"
                  :key="p.tmdb_person_id"
                  :to="{ name: 'person', params: { tmdbId: p.tmdb_person_id } }"
                  class="hover:text-amber-300 hover:underline underline-offset-2 transition"
                >{{ p.name }}<span v-if="idx + 1 < creditsByRole('director').length" class="text-zinc-500">,</span></RouterLink>
              </span>
            </div>
            <div v-if="creditsByRole('cinematographer').length">
              <span class="text-cyan-400/80">DP:</span>
              <span class="text-zinc-200 ml-1 inline-flex flex-wrap gap-x-1">
                <RouterLink
                  v-for="(p, idx) in creditsByRole('cinematographer')"
                  :key="p.tmdb_person_id"
                  :to="{ name: 'person', params: { tmdbId: p.tmdb_person_id } }"
                  class="hover:text-amber-300 hover:underline underline-offset-2 transition"
                >{{ p.name }}<span v-if="idx + 1 < creditsByRole('cinematographer').length" class="text-zinc-500">,</span></RouterLink>
              </span>
            </div>
            <div v-if="creditsByRole('composer').length">
              <span class="text-fuchsia-400/80">Composer:</span>
              <span class="text-zinc-200 ml-1 inline-flex flex-wrap gap-x-1">
                <RouterLink
                  v-for="(p, idx) in creditsByRole('composer')"
                  :key="p.tmdb_person_id"
                  :to="{ name: 'person', params: { tmdbId: p.tmdb_person_id } }"
                  class="hover:text-amber-300 hover:underline underline-offset-2 transition"
                >{{ p.name }}<span v-if="idx + 1 < creditsByRole('composer').length" class="text-zinc-500">,</span></RouterLink>
              </span>
            </div>
            <div v-if="creditsByRole('cast').length">
              <span class="text-zinc-500">Cast:</span>
              <span class="text-zinc-200 ml-1 inline-flex flex-wrap gap-x-1">
                <RouterLink
                  v-for="(p, idx) in creditsByRole('cast')"
                  :key="p.tmdb_person_id"
                  :to="{ name: 'person', params: { tmdbId: p.tmdb_person_id } }"
                  class="hover:text-amber-300 hover:underline underline-offset-2 transition"
                >{{ p.name }}<span v-if="idx + 1 < creditsByRole('cast').length" class="text-zinc-500">,</span></RouterLink>
              </span>
            </div>
          </div>
        </div>
      </section>

      <!-- Compact Controls + Collapsible Connection Weights -->
      <section class="rounded-2xl cg-surface p-4 space-y-4">
        <div class="flex flex-wrap items-center justify-between gap-3 text-xs">
          <div class="flex flex-wrap items-center gap-2">
            <button
              type="button"
              :aria-pressed="controls.hideOwned"
              @click="controls.hideOwned = !controls.hideOwned; scheduleThreadReload()"
              class="px-3 py-1.5 rounded-full border transition cursor-pointer"
              :class="
                controls.hideOwned
                  ? 'border-zinc-100 bg-zinc-100 text-zinc-950 font-medium'
                  : 'border-zinc-800 bg-zinc-950 text-zinc-400 hover:text-zinc-200'
              "
            >
              Hide Owned
            </button>
            <button
              type="button"
              :aria-pressed="controls.onlyUnwatched"
              @click="controls.onlyUnwatched = !controls.onlyUnwatched; scheduleThreadReload()"
              class="px-3 py-1.5 rounded-full border transition cursor-pointer"
              :class="
                controls.onlyUnwatched
                  ? 'border-zinc-100 bg-zinc-100 text-zinc-950 font-medium'
                  : 'border-zinc-800 bg-zinc-950 text-zinc-400 hover:text-zinc-200'
              "
            >
              Unwatched Only
            </button>
            <button
              type="button"
              title="Requires one strong craft link while rewarding genre, decade, or country novelty"
              :aria-pressed="controls.bridgeMode"
              @click="controls.bridgeMode = !controls.bridgeMode; scheduleThreadReload()"
              class="px-3 py-1.5 rounded-full border transition cursor-pointer"
              :class="
                controls.bridgeMode
                  ? 'border-amber-500/40 bg-amber-500/15 text-amber-300 font-medium'
                  : 'border-zinc-800 bg-zinc-950 text-zinc-400 hover:text-zinc-200'
              "
            >
              Stretch Connections
            </button>
          </div>

          <button
            type="button"
            :aria-expanded="showWeightsDrawer"
            @click="showWeightsDrawer = !showWeightsDrawer"
            class="text-zinc-400 hover:text-zinc-100 transition cursor-pointer"
          >
            {{ showWeightsDrawer ? 'Hide weights' : 'Tune connection weights…' }}
          </button>
        </div>

        <div v-if="showWeightsDrawer" class="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-6 gap-4 text-xs pt-2 border-t border-zinc-800/60">
          <label class="space-y-1">
            <div class="flex justify-between text-zinc-300">
              <span>Director</span><span class="tabular-nums text-zinc-400">{{ controls.wDirector.toFixed(1) }}</span>
            </div>
            <input v-model.number="controls.wDirector" type="range" min="0" max="1.5" step="0.05" @input="scheduleThreadReload" class="w-full" />
          </label>
          <label class="space-y-1">
            <div class="flex justify-between text-zinc-300">
              <span>Cinematography</span><span class="tabular-nums text-zinc-400">{{ controls.wCinematographer.toFixed(1) }}</span>
            </div>
            <input v-model.number="controls.wCinematographer" type="range" min="0" max="1.5" step="0.05" @input="scheduleThreadReload" class="w-full" />
          </label>
          <label class="space-y-1">
            <div class="flex justify-between text-zinc-300">
              <span>Composer</span><span class="tabular-nums text-zinc-400">{{ controls.wComposer.toFixed(1) }}</span>
            </div>
            <input v-model.number="controls.wComposer" type="range" min="0" max="1.5" step="0.05" @input="scheduleThreadReload" class="w-full" />
          </label>
          <label class="space-y-1">
            <div class="flex justify-between text-zinc-300">
              <span>Writer &amp; Cast</span><span class="tabular-nums text-zinc-400">{{ controls.wWriterCast.toFixed(1) }}</span>
            </div>
            <input v-model.number="controls.wWriterCast" type="range" min="0" max="1.5" step="0.05" @input="scheduleThreadReload" class="w-full" />
          </label>
          <label class="space-y-1">
            <div class="flex justify-between text-zinc-300">
              <span>Themes</span><span class="tabular-nums text-zinc-400">{{ controls.wDna.toFixed(1) }}</span>
            </div>
            <input v-model.number="controls.wDna" type="range" min="0" max="1.5" step="0.05" @input="scheduleThreadReload" class="w-full" />
          </label>
          <label class="space-y-1">
            <div class="flex justify-between text-zinc-300">
              <span>Critics</span><span class="tabular-nums text-zinc-400">{{ controls.wCritic.toFixed(1) }}</span>
            </div>
            <input v-model.number="controls.wCritic" type="range" min="0" max="1.5" step="0.05" @input="scheduleThreadReload" class="w-full" />
          </label>
        </div>
      </section>

      <!-- Recommendations Grid -->
      <section class="space-y-3">
        <div class="flex items-center justify-between text-xs text-zinc-400">
          <span>{{ threadData.recommendations.length }} connected film(s)</span>
          <span v-if="loading" class="text-amber-400">Recomputing graph…</span>
        </div>

        <div
          v-if="threadData.recommendations.length === 0"
          class="rounded-2xl border border-zinc-800 bg-zinc-900/30 p-8 text-center text-sm text-zinc-400"
        >
          No connected films found under the current filters. Try running TMDB enrichment or loosening Hide Owned / Only Unwatched.
        </div>

        <div v-else class="grid grid-cols-1 md:grid-cols-2 gap-4 items-start">
          <article
            v-for="rec in threadData.recommendations"
            :key="rec.imdb_id"
            class="rounded-2xl cg-surface overflow-hidden hover:border-zinc-700 transition"
          >
            <div
              role="button"
              tabindex="0"
              :aria-expanded="expandedRecId === rec.imdb_id"
              @click="toggleRecExpand(rec.imdb_id)"
              @keydown.enter.self="toggleRecExpand(rec.imdb_id)"
              @keydown.space.self.prevent="toggleRecExpand(rec.imdb_id)"
              class="p-4 flex gap-3.5 cursor-pointer"
            >
              <div class="w-20 h-[120px] rounded-xl overflow-hidden border border-zinc-800/80 bg-zinc-950 shrink-0">
                <MoviePoster
                  :poster-path="rec.poster_path"
                  :imdb-id="rec.imdb_id"
                  :title="rec.title"
                  :year="rec.year"
                  size="w185"
                />
              </div>
              <div class="flex-1 min-w-0 flex flex-col justify-between gap-2.5">
                <div class="space-y-2">
                  <div class="flex items-start justify-between gap-2">
                    <div class="min-w-0">
                      <div class="font-semibold text-zinc-100 leading-snug">
                        {{ rec.title }}
                        <span v-if="rec.year" class="text-xs text-zinc-400 font-normal tabular-nums">
                          ({{ rec.year }})
                        </span>
                      </div>
                      <div class="text-[11px] text-zinc-500">
                        {{ rec.genres.join(' · ') }}
                      </div>
                      <TransferBadges v-if="rec.transfer" :summary="rec.transfer" :library="rec.library" :max-badges="2" class="mt-1" />
                    </div>
                    <div class="flex items-center gap-1.5 shrink-0">
                      <div class="text-right tabular-nums">
                        <div class="text-xs font-semibold text-emerald-300" title="Composite score (0–100)">
                          {{ formatScore100(rec.composite_score) }}/100
                        </div>
                        <div class="text-[10px] text-zinc-500">
                          link {{ rec.thread_score.toFixed(2) }}
                        </div>
                      </div>
                      <svg
                        class="w-3.5 h-3.5 text-zinc-500 transition-transform duration-200"
                        :class="expandedRecId === rec.imdb_id ? 'rotate-180 text-zinc-200' : ''"
                        viewBox="0 0 16 16"
                        fill="none"
                        stroke="currentColor"
                        stroke-width="1.8"
                        stroke-linecap="round"
                        stroke-linejoin="round"
                      >
                        <path d="m4 6 4 4 4-4" />
                      </svg>
                    </div>
                  </div>

                  <!-- Explicit Typed Edge Badges -->
                  <div class="flex flex-wrap gap-1.5">
                    <span
                      v-for="(edge, idx) in rec.edges"
                      :key="`${edge.edge_type}-${idx}`"
                      class="text-[11px] px-2 py-0.5 rounded-full border"
                      :class="edgeColor(edge.edge_type)"
                    >
                      {{ edge.label }}
                    </span>
                  </div>
                </div>

                <!-- Library Overlay + Actions -->
                <div class="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-zinc-800/70" @click.stop>
                  <span class="text-[11px] text-zinc-400">
                    {{ formatLibraryStatus(rec.library).label }}
                    <span v-if="rec.library.watched" class="text-amber-300 ml-1">· Watched</span>
                  </span>

                  <div class="flex items-center gap-2">
                    <button
                      type="button"
                      @click="selectSeed(rec.imdb_id)"
                      class="text-[11px] px-2.5 py-1 rounded-full bg-zinc-800 hover:bg-zinc-700 text-zinc-200 font-medium cursor-pointer"
                    >
                      Pull Thread →
                    </button>
                    <LibraryActionButton
                      :library="rec.library"
                      :grabbing="isGrabbing(rec.imdb_id)"
                      :grabbed="isGrabbed(rec.imdb_id)"
                      :feedback="grabMessage(rec.imdb_id)"
                      play-label="Play"
                      @grab="grab(rec, () => loadThread(false))"
                    />
                  </div>
                </div>
              </div>
            </div>

            <Transition name="drawer">
              <MovieAccordion
                v-if="expandedRecId === rec.imdb_id"
                :imdb-id="rec.imdb_id"
                :tmdb-id="rec.tmdb_id"
                :imdb-rating="rec.imdb_rating"
                :imdb-votes="rec.imdb_votes"
                :tmdb-rating="rec.tmdb_rating"
                :metacritic="rec.metacritic"
                :rt-critic="rec.rt_critic"
                :composite-score="rec.composite_score"
                @open-modal="(id) => (detailImdbId = id)"
                @pull-thread="(id) => selectSeed(id)"
              />
            </Transition>
          </article>
        </div>
      </section>
    </template>

    <MovieDetailModal
      :imdb-id="detailImdbId"
      @close="detailImdbId = null"
      @updated="loadThread(false)"
    />
  </div>
</template>
