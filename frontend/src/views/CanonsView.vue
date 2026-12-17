<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue';
import { useRouter } from 'vue-router';
import {
  fetchCanonDetail,
  fetchCanons,
  formatLibraryStatus,
  formatScore100,
  formatTenTo100,
  isAbortError,
  loadStorage,
  saveStorage,
  type BatchGrabInputItem,
  type CanonPackDetail,
  type CanonPackSummary,
} from '../api/client';
import BatchGrabModal from '../components/BatchGrabModal.vue';
import JellyfinCollectionButton from '../components/JellyfinCollectionButton.vue';
import LibraryActionButton from '../components/LibraryActionButton.vue';
import MovieAccordion from '../components/MovieAccordion.vue';
import MovieDetailModal from '../components/MovieDetailModal.vue';
import MoviePoster from '../components/MoviePoster.vue';
import TransferBadges from '../components/TransferBadges.vue';
import { useMovieGrab } from '../composables/useMovieGrab';

const CANONS_STATE_KEY = 'cinegraph.canons.state.v1';

interface SavedCanonsState {
  category?: string;
  selectedCanonId?: string | null;
  canonFilter?: 'all' | 'missing' | 'unwatched';
}

const saved = loadStorage<SavedCanonsState>(CANONS_STATE_KEY, {});

const router = useRouter();
const { grab, isGrabbing, isGrabbed, grabMessage } = useMovieGrab();

const canons = ref<CanonPackSummary[]>([]);
const selectedCategory = ref<string>(saved.category ?? 'All');
const selectedCanon = ref<CanonPackDetail | null>(null);
const savedCanonId = ref<string | null>(saved.selectedCanonId ?? null);
const canonFilter = ref<'all' | 'missing' | 'unwatched'>(saved.canonFilter ?? 'all');
const entrySearch = ref('');

const loadingList = ref(false);
const loadingCanon = ref(false);
const errorMsg = ref<string | null>(null);
const toastMsg = ref<string | null>(null);
const expandedImdbId = ref<string | null>(null);
const detailImdbId = ref<string | null>(null);

const batchModalOpen = ref(false);
const batchModalTitle = ref('');
const batchModalItems = ref<BatchGrabInputItem[]>([]);

watch([selectedCategory, canonFilter, savedCanonId], () => {
  saveStorage(CANONS_STATE_KEY, {
    category: selectedCategory.value,
    canonFilter: canonFilter.value,
    selectedCanonId: savedCanonId.value,
  });
});

let canonController: AbortController | null = null;

const categories = computed(() => {
  const seen = new Set<string>();
  const out = ['All'];
  for (const c of canons.value) {
    if (!seen.has(c.category)) {
      seen.add(c.category);
      out.push(c.category);
    }
  }
  return out;
});

const visibleCanons = computed(() => {
  if (selectedCategory.value === 'All') return canons.value;
  return canons.value.filter((c) => c.category === selectedCategory.value);
});

const filteredCanonEntries = computed(() => {
  let entries = selectedCanon.value?.entries ?? [];
  if (canonFilter.value === 'missing') {
    entries = entries.filter((e) => !e.library.has_file && !e.library.in_arr && !e.library.jellyfin_id);
  } else if (canonFilter.value === 'unwatched') {
    entries = entries.filter((e) => !e.library.watched);
  }
  const q = entrySearch.value.trim().toLowerCase();
  if (q) {
    entries = entries.filter(
      (e) =>
        e.title.toLowerCase().includes(q) ||
        (e.note && e.note.toLowerCase().includes(q)) ||
        (e.year && String(e.year).includes(q)),
    );
  }
  return entries;
});

function toggleExpand(imdbId: string) {
  expandedImdbId.value = expandedImdbId.value === imdbId ? null : imdbId;
}

function scoreTone(score: number | null): string {
  if (score === null) return 'bg-zinc-800/70 text-zinc-400';
  if (score >= 82) return 'bg-emerald-500/12 text-emerald-300 ring-1 ring-inset ring-emerald-500/25';
  if (score >= 74) return 'bg-amber-500/12 text-amber-300 ring-1 ring-inset ring-amber-500/25';
  return 'bg-zinc-800/70 text-zinc-300 ring-1 ring-inset ring-zinc-700/50';
}

async function loadCanons() {
  loadingList.value = true;
  errorMsg.value = null;
  try {
    canons.value = await fetchCanons();
    if (canons.value.length > 0 && !selectedCanon.value) {
      const targetId =
        savedCanonId.value && canons.value.some((c) => c.id === savedCanonId.value)
          ? savedCanonId.value
          : canons.value[0].id;
      void openCanon(targetId);
    }
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    loadingList.value = false;
  }
}

async function openCanon(packId: string) {
  canonController?.abort();
  const controller = new AbortController();
  canonController = controller;
  loadingCanon.value = true;
  errorMsg.value = null;
  savedCanonId.value = packId;
  expandedImdbId.value = null;
  entrySearch.value = '';
  try {
    const res = await fetchCanonDetail(packId, controller.signal);
    if (canonController !== controller) return;
    selectedCanon.value = res;
  } catch (err) {
    if (isAbortError(err)) return;
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    if (canonController === controller) {
      loadingCanon.value = false;
    }
  }
}

function selectCategory(cat: string) {
  selectedCategory.value = cat;
  const list = cat === 'All' ? canons.value : canons.value.filter((c) => c.category === cat);
  if (list.length > 0 && !list.some((c) => c.id === selectedCanon.value?.summary.id)) {
    void openCanon(list[0].id);
  }
}

const missingCanonBatchItems = computed<BatchGrabInputItem[]>(() =>
  (selectedCanon.value?.entries ?? [])
    .filter((e) => !e.library.has_file && !e.library.in_arr)
    .map((e) => ({
      imdb_id: e.imdb_id,
      tmdb_id: e.tmdb_id,
      title: e.title,
      year: e.year,
    })),
);

function openCanonBatchGrab() {
  if (!selectedCanon.value || missingCanonBatchItems.value.length === 0) return;
  batchModalTitle.value = `Grab Missing — ${selectedCanon.value.summary.name}`;
  batchModalItems.value = missingCanonBatchItems.value;
  batchModalOpen.value = true;
}

function handleBatchQueued(_jobId: string, count: number) {
  toastMsg.value = `Queued ${count} missing ${count === 1 ? 'film' : 'films'} into Radarr/Scryer — watch live progress in the header.`;
  setTimeout(() => {
    toastMsg.value = null;
  }, 5000);
}

async function refreshAfterGrab() {
  await Promise.all([
    loadCanons(),
    selectedCanon.value ? openCanon(selectedCanon.value.summary.id) : Promise.resolve(),
  ]);
}

onMounted(() => {
  void loadCanons();
});

onUnmounted(() => {
  canonController?.abort();
});
</script>

<template>
  <div class="space-y-5">
    <div class="flex flex-col sm:flex-row sm:items-end justify-between gap-4">
      <div>
        <h1 class="text-2xl font-semibold tracking-tight text-zinc-100">Canons</h1>
        <p class="text-sm text-zinc-400 mt-0.5">
          Major festivals, Academy Awards, BAFTA, Golden Globes, Sight &amp; Sound, AFI 100, Criterion, and cinema movements.
        </p>
      </div>
      <div class="flex flex-wrap items-center gap-3 shrink-0 text-xs">
        <span v-if="canons.length > 0" class="text-zinc-400 tabular-nums">
          {{ canons.length }} curated lists
        </span>
        <button
          type="button"
          @click="router.push({ name: 'library' })"
          class="h-8 px-3 inline-flex items-center rounded-full border border-zinc-800 bg-zinc-900/80 hover:bg-zinc-800 text-zinc-300 hover:text-zinc-100 transition cursor-pointer"
        >
          Library Audit &amp; Franchises →
        </button>
      </div>
    </div>

    <div
      v-if="toastMsg"
      class="rounded-xl border border-emerald-500/35 bg-emerald-500/10 px-4 py-2.5 text-xs text-emerald-200"
    >
      {{ toastMsg }}
    </div>

    <!-- Category Filter Strip -->
    <div class="flex items-center gap-1.5 overflow-x-auto pb-1 cg-scroll-strip">
      <button
        v-for="cat in categories"
        :key="cat"
        type="button"
        :aria-pressed="selectedCategory === cat"
        @click="selectCategory(cat)"
        class="h-8 px-3.5 inline-flex items-center rounded-full text-xs font-medium whitespace-nowrap transition cursor-pointer shrink-0"
        :class="
          selectedCategory === cat
            ? 'bg-zinc-100 text-zinc-950'
            : 'text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/70'
        "
      >
        {{ cat }}
      </button>
    </div>

    <div
      v-if="errorMsg"
      class="rounded-xl border border-rose-500/40 bg-rose-500/10 px-4 py-3 text-xs text-rose-200"
    >
      {{ errorMsg }}
    </div>

    <div v-if="loadingList && canons.length === 0" class="py-16 text-center text-xs text-zinc-400">
      Loading cinema canons…
    </div>

    <div v-else class="grid grid-cols-1 lg:grid-cols-12 gap-5 items-start">
      <!-- Pack Sidebar (4 cols) -->
      <section class="lg:col-span-4 space-y-2 max-h-[48rem] overflow-y-auto pr-1">
        <button
          v-for="pack in visibleCanons"
          :key="pack.id"
          type="button"
          :aria-pressed="selectedCanon?.summary.id === pack.id"
          @click="openCanon(pack.id)"
          class="w-full text-left rounded-2xl border p-3.5 transition cursor-pointer space-y-2.5"
          :class="
            selectedCanon?.summary.id === pack.id
              ? 'border-zinc-500 bg-zinc-900 shadow-sm'
              : 'border-zinc-800/80 bg-zinc-900/40 hover:border-zinc-700 hover:bg-zinc-900/70'
          "
        >
          <div class="flex items-center justify-between gap-2">
            <span class="text-[10px] font-medium uppercase tracking-wider text-amber-400">
              {{ pack.category }}
            </span>
            <span class="text-[11px] text-zinc-500 tabular-nums">{{ pack.total_entries }} films</span>
          </div>
          <div class="font-medium text-sm text-zinc-100 leading-snug">{{ pack.name }}</div>
          <div class="grid grid-cols-2 gap-3 text-[11px] tabular-nums">
            <div>
              <div class="flex justify-between text-zinc-400">
                <span>Owned</span>
                <span class="text-emerald-300 font-medium">{{ pack.owned_pct }}%</span>
              </div>
              <div class="h-1.5 rounded-full bg-zinc-800 mt-1 overflow-hidden">
                <div class="h-full rounded-full bg-emerald-500" :style="{ width: `${pack.owned_pct}%` }" />
              </div>
            </div>
            <div>
              <div class="flex justify-between text-zinc-400">
                <span>Watched</span>
                <span class="text-amber-300 font-medium">{{ pack.watched_pct }}%</span>
              </div>
              <div class="h-1.5 rounded-full bg-zinc-800 mt-1 overflow-hidden">
                <div class="h-full rounded-full bg-amber-400" :style="{ width: `${pack.watched_pct}%` }" />
              </div>
            </div>
          </div>
        </button>
      </section>

      <!-- Selected Canon Entries (8 cols) -->
      <section class="lg:col-span-8 rounded-2xl cg-surface overflow-hidden">
        <div v-if="loadingCanon && !selectedCanon" class="py-16 text-center text-xs text-zinc-400">
          Loading canon pack…
        </div>

        <div v-else-if="!selectedCanon" class="py-16 text-center text-sm text-zinc-400 px-6">
          Select a canon pack on the left to inspect your Owned &amp; Watched progress.
        </div>

        <template v-else>
          <div class="px-5 py-4 border-b border-zinc-800/60 space-y-3">
            <div class="flex flex-wrap items-start justify-between gap-3">
              <div>
                <span class="text-[10px] font-medium uppercase tracking-wider text-amber-400">
                  {{ selectedCanon.summary.category }}
                </span>
                <h2 class="text-lg font-semibold text-zinc-100 mt-0.5">
                  {{ selectedCanon.summary.name }}
                </h2>
                <p class="text-xs text-zinc-400 mt-0.5 max-w-xl">
                  {{ selectedCanon.summary.description }}
                </p>
              </div>

              <div class="flex flex-wrap items-center gap-2 text-xs tabular-nums">
                <JellyfinCollectionButton
                  source-kind="canon"
                  :source-key="selectedCanon.summary.id"
                  :collection-name="selectedCanon.summary.name"
                />
                <button
                  v-if="missingCanonBatchItems.length > 0"
                  type="button"
                  @click="openCanonBatchGrab"
                  class="h-8 px-3 inline-flex items-center rounded-full bg-zinc-100 hover:opacity-90 text-zinc-950 font-medium transition cursor-pointer"
                >
                  Grab Missing ({{ missingCanonBatchItems.length }})
                </button>
                <div class="text-right ml-1">
                  <div class="text-emerald-300 font-medium">
                    {{ selectedCanon.summary.owned_count }}/{{ selectedCanon.summary.total_entries }} owned
                  </div>
                  <div class="text-amber-300 font-medium">
                    {{ selectedCanon.summary.watched_count }}/{{ selectedCanon.summary.total_entries }} watched
                  </div>
                </div>
              </div>
            </div>

            <!-- Filter + Search Bar -->
            <div class="flex flex-wrap items-center justify-between gap-2.5 pt-1">
              <div class="h-8 inline-flex items-center rounded-xl p-0.5 cg-segment text-xs max-w-full overflow-x-auto cg-scroll-strip">
                <button
                  type="button"
                  @click="canonFilter = 'all'"
                  class="h-full px-2.5 inline-flex items-center rounded-[10px] font-medium transition cursor-pointer whitespace-nowrap"
                  :class="canonFilter === 'all' ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-400 hover:text-zinc-200'"
                >
                  All ({{ selectedCanon.entries.length }})
                </button>
                <button
                  type="button"
                  @click="canonFilter = 'missing'"
                  class="h-full px-2.5 inline-flex items-center rounded-[10px] font-medium transition cursor-pointer whitespace-nowrap"
                  :class="canonFilter === 'missing' ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-400 hover:text-zinc-200'"
                >
                  Not in Library
                </button>
                <button
                  type="button"
                  @click="canonFilter = 'unwatched'"
                  class="h-full px-2.5 inline-flex items-center rounded-[10px] font-medium transition cursor-pointer whitespace-nowrap"
                  :class="canonFilter === 'unwatched' ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-400 hover:text-zinc-200'"
                >
                  Unwatched
                </button>
              </div>

              <div class="flex items-center gap-2.5">
                <input
                  v-model="entrySearch"
                  type="search"
                  placeholder="Filter list…"
                  class="h-8 w-40 sm:w-48 rounded-xl border border-zinc-800 bg-zinc-950/80 px-3 text-xs text-zinc-100 placeholder-zinc-500 focus:border-zinc-600 focus:outline-none"
                />
                <span class="text-xs text-zinc-500 tabular-nums whitespace-nowrap">
                  {{ filteredCanonEntries.length }} shown
                </span>
              </div>
            </div>
          </div>

          <div v-if="filteredCanonEntries.length === 0" class="py-12 text-center text-xs text-zinc-500">
            No films in this canon match the active filter.
          </div>

          <div v-else class="divide-y divide-zinc-800/50">
            <div
              v-for="e in filteredCanonEntries"
              :key="e.imdb_id"
              class="transition"
              :class="expandedImdbId === e.imdb_id ? 'bg-zinc-800/20' : ''"
            >
              <div
                role="button"
                tabindex="0"
                @click="toggleExpand(e.imdb_id)"
                class="px-4 py-3 hover:bg-zinc-800/30 transition flex flex-col sm:flex-row sm:items-center justify-between gap-3 cursor-pointer"
              >
                <div class="flex items-center gap-3 min-w-0">
                  <div class="w-9 h-[54px] rounded-lg overflow-hidden border border-zinc-800/80 bg-zinc-950 shrink-0">
                    <MoviePoster
                      :poster-path="e.poster_path"
                      :imdb-id="e.imdb_id"
                      :title="e.title"
                      :year="e.year"
                      size="w185"
                      compact
                    />
                  </div>

                  <div
                    v-if="e.composite_score !== null || e.imdb_rating !== null"
                    class="w-11 h-8 shrink-0 rounded-lg flex items-center justify-center text-[13px] font-semibold tabular-nums"
                    :class="scoreTone(e.composite_score ?? (e.imdb_rating !== null ? e.imdb_rating * 10 : null))"
                  >
                    {{
                      e.composite_score !== null
                        ? formatScore100(e.composite_score)
                        : formatTenTo100(e.imdb_rating)
                    }}
                  </div>

                  <div class="min-w-0 flex-1">
                    <div class="flex flex-wrap items-center gap-2 min-w-0">
                      <span class="font-medium text-sm text-zinc-100 truncate">{{ e.title }}</span>
                      <span v-if="e.year" class="text-xs text-zinc-400 tabular-nums shrink-0">{{ e.year }}</span>
                      <span v-if="e.library.watched" class="text-[11px] text-amber-400 shrink-0" title="Watched">✓</span>
                      <TransferBadges v-if="e.transfer" :summary="e.transfer" :library="e.library" :max-badges="2" class="hidden sm:inline-flex shrink-0" />
                    </div>
                    <p v-if="e.note" class="text-xs text-zinc-500 mt-0.5 truncate">{{ e.note }}</p>
                  </div>
                </div>

                <div class="flex items-center gap-2 shrink-0 pl-12 sm:pl-0" @click.stop>
                  <span
                    v-if="formatLibraryStatus(e.library).shortLabel"
                    class="hidden sm:inline-flex items-center gap-1.5 text-xs"
                    :class="formatLibraryStatus(e.library).textCls"
                  >
                    <span class="h-1.5 w-1.5 rounded-full" :class="formatLibraryStatus(e.library).dotCls" />
                    <span>{{ formatLibraryStatus(e.library).shortLabel }}</span>
                  </span>
                  <button
                    type="button"
                    @click="router.push({ name: 'thread', params: { imdbId: e.imdb_id } })"
                    class="text-xs px-2.5 py-1 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/80 transition cursor-pointer"
                  >
                    Threads
                  </button>
                  <LibraryActionButton
                    :library="e.library"
                    :grabbing="isGrabbing(e.imdb_id)"
                    :grabbed="isGrabbed(e.imdb_id)"
                    :feedback="grabMessage(e.imdb_id)"
                    play-label="Play"
                    hide-grab-when-has-file
                    size="sm"
                    @grab="grab(e, refreshAfterGrab)"
                  />
                </div>
              </div>

              <Transition name="drawer">
                <MovieAccordion
                  v-if="expandedImdbId === e.imdb_id"
                  :imdb-id="e.imdb_id"
                  :tmdb-id="e.tmdb_id"
                  :imdb-rating="e.imdb_rating"
                  :composite-score="e.composite_score"
                  @open-modal="(id) => (detailImdbId = id)"
                  @pull-thread="(id) => router.push({ name: 'thread', params: { imdbId: id } })"
                />
              </Transition>
            </div>
          </div>
        </template>
      </section>
    </div>

    <BatchGrabModal
      :open="batchModalOpen"
      :title="batchModalTitle"
      :items="batchModalItems"
      @close="batchModalOpen = false"
      @queued="handleBatchQueued"
    />

    <MovieDetailModal
      :imdb-id="detailImdbId"
      @close="detailImdbId = null"
      @updated="refreshAfterGrab"
    />
  </div>
</template>
