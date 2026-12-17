<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed, inject, onMounted, onUnmounted, ref, watch } from 'vue';
import { useRouter } from 'vue-router';
import {
  fetchCalibrationNext,
  fetchMatchedCritics,
  formatRuntime,
  formatTenTo100,
  importJellyfinFavorites,
  importLetterboxdUser,
  isAbortError,
  loadStorage,
  saveStorage,
  skipCalibrationMovie,
  submitCalibrationRating,
  toggleCriticMuted,
  triggerCriticsSync,
  type CalibrationNextResponse,
  type CalibrationPool,
  type MatchedCritic,
  type MatchedCriticsResponse,
} from '../api/client';
import LibraryActionButton from '../components/LibraryActionButton.vue';
import MovieDetailModal from '../components/MovieDetailModal.vue';
import MoviePoster from '../components/MoviePoster.vue';
import { useMovieGrab } from '../composables/useMovieGrab';
import { JOB_EVENTS_KEY, LAST_COMPLETED_AT_KEY } from '../keys';

const router = useRouter();
const lastCompletedAt = inject(LAST_COMPLETED_AT_KEY);
const jobEvents = inject(JOB_EVENTS_KEY);
let poolController: AbortController | null = null;
const { grab, isGrabbing, isGrabbed, grabMessage } = useMovieGrab();

const CALIBRATE_POOL_KEY = 'cinegraph.calibrate.pool.v1';
const savedPool = loadStorage<CalibrationPool | null>(CALIBRATE_POOL_KEY, null);
const activePool = ref<CalibrationPool>(
  savedPool && ['watched', 'library', 'all'].includes(savedPool) ? savedPool : 'watched',
);
const userSelectedPool = ref(false);
watch(activePool, (val) => {
  if (val !== 'auto') saveStorage(CALIBRATE_POOL_KEY, val);
});
const nextState = ref<CalibrationNextResponse | null>(null);
const matchedState = ref<MatchedCriticsResponse | null>(null);
const busy = ref(false);
const syncingCritics = ref(false);
const showAntiCritics = ref(false);
const showLetterboxdImport = ref(false);
const letterboxdHandle = ref('');
const importingRatings = ref(false);
const mutingId = ref<string | null>(null);
const detailImdbId = ref<string | null>(null);
const statusBanner = ref<string | null>(null);
const errorMsg = ref<string | null>(null);

const RATING_TIERS = [
  { key: '1', label: 'Hated', score: 15 },
  { key: '2', label: 'Disliked', score: 35 },
  { key: '3', label: 'Mixed', score: 60 },
  { key: '4', label: 'Liked', score: 80 },
  { key: '5', label: 'Loved', score: 96 },
] as const;

async function loadAll(preservePool = true) {
  errorMsg.value = null;
  try {
    const [next, matched] = await Promise.all([
      fetchCalibrationNext(activePool.value),
      fetchMatchedCritics(),
    ]);
    // Auto-select the first non-empty pool (Watched -> In My Library -> All Polarizing)
    // whenever the user hasn't manually pinned an empty tab.
    const shouldAutoFallback = (!preservePool || !userSelectedPool.value) && !next.pick && next.pool_counts;
    if (shouldAutoFallback) {
      const targetPool: CalibrationPool | null =
        next.pool_counts.watched > 0
          ? 'watched'
          : next.pool_counts.library > 0
            ? 'library'
            : next.pool_counts.all > 0
              ? 'all'
              : null;
      if (targetPool && targetPool !== activePool.value) {
        activePool.value = targetPool;
        nextState.value = await fetchCalibrationNext(targetPool);
        matchedState.value = matched;
        return;
      }
    }
    nextState.value = next;
    matchedState.value = matched;
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  }
}

async function selectPool(pool: CalibrationPool) {
  userSelectedPool.value = true;
  if (activePool.value === pool) return;
  activePool.value = pool;
  poolController?.abort();
  const c = new AbortController();
  poolController = c;
  busy.value = true;
  errorMsg.value = null;
  try {
    const res = await fetchCalibrationNext(pool, c.signal);
    if (poolController !== c) return;
    nextState.value = res;
  } catch (err) {
    if (isAbortError(err)) return;
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    if (poolController === c) busy.value = false;
  }
}

async function handleRate(score: number) {
  const pick = nextState.value?.pick;
  if (!pick || busy.value) return;
  busy.value = true;
  errorMsg.value = null;
  try {
    await submitCalibrationRating(pick.imdb_id, score, activePool.value);
    await loadAll(true);
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    busy.value = false;
  }
}

async function handleSkip() {
  const pick = nextState.value?.pick;
  if (!pick || busy.value) return;
  busy.value = true;
  errorMsg.value = null;
  try {
    await skipCalibrationMovie(pick.imdb_id, activePool.value);
    await loadAll(true);
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    busy.value = false;
  }
}

async function handleSyncCritics() {
  if (syncingCritics.value) return;
  syncingCritics.value = true;
  errorMsg.value = null;
  statusBanner.value = 'Syncing built-in prominent critic feeds… this takes a few seconds.';
  try {
    await triggerCriticsSync();
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
    statusBanner.value = null;
    syncingCritics.value = false;
  }
}

async function handleImportJellyfin() {
  if (importingRatings.value) return;
  importingRatings.value = true;
  errorMsg.value = null;
  statusBanner.value = null;
  try {
    const res = await importJellyfinFavorites();
    statusBanner.value =
      res.imported > 0
        ? `Imported ${res.imported} Jellyfin favorite${res.imported === 1 ? '' : 's'} into your taste calibration.`
        : 'No new Jellyfin favorites found to import.';
    await loadAll(true);
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    importingRatings.value = false;
  }
}

async function handleImportLetterboxd() {
  const handle = letterboxdHandle.value.trim();
  if (!handle || importingRatings.value) return;
  importingRatings.value = true;
  errorMsg.value = null;
  statusBanner.value = null;
  try {
    const res = await importLetterboxdUser(handle);
    statusBanner.value =
      res.imported > 0
        ? `Imported ${res.imported} rated film${res.imported === 1 ? '' : 's'} from @${handle.replace(/^@/, '')}.`
        : `No matching rated films found on @${handle.replace(/^@/, '')}'s recent Letterboxd RSS feed.`;
    letterboxdHandle.value = '';
    showLetterboxdImport.value = false;
    await loadAll(true);
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    importingRatings.value = false;
  }
}

async function handleToggleMute(critic: MatchedCritic) {
  if (mutingId.value) return;
  mutingId.value = critic.critic_id;
  errorMsg.value = null;
  try {
    await toggleCriticMuted(critic.critic_id, !critic.muted);
    await loadAll(true);
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    mutingId.value = null;
  }
}

function libraryBadge(pick: NonNullable<CalibrationNextResponse['pick']>): { label: string; cls: string } {
  if (pick.watched) {
    return { label: 'Watched in Jellyfin', cls: 'bg-amber-500/12 text-amber-300 ring-1 ring-inset ring-amber-500/25' };
  }
  if (pick.in_library) {
    return { label: 'In Library', cls: 'bg-emerald-500/12 text-emerald-300 ring-1 ring-inset ring-emerald-500/25' };
  }
  return { label: 'Not in Library', cls: 'bg-zinc-800/80 text-zinc-400' };
}

function alignmentPercent(critic: MatchedCritic): number {
  return Math.max(0, Math.min(99, Math.round(((critic.weight + 1) / 2) * 100)));
}

const positiveCritics = computed(() =>
  (matchedState.value?.critics ?? []).filter((c) => c.weight > 0.05).slice(0, 12),
);

const antiCritics = computed(() => (matchedState.value?.anti_critics ?? []).slice(0, 8));

const ratedCount = computed(() => nextState.value?.rated_count ?? 0);

function handleKeydown(e: KeyboardEvent) {
  if (e.metaKey || e.ctrlKey || e.altKey) return;
  if (detailImdbId.value || document.querySelector('[aria-modal="true"]')) return;
  const target = e.target as HTMLElement | null;
  const tag = target?.tagName;
  if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || target?.isContentEditable) return;
  if (!nextState.value?.pick || busy.value) return;

  const tier = RATING_TIERS.find((t) => t.key === e.key);
  if (tier) {
    e.preventDefault();
    void handleRate(tier.score);
    return;
  }
  if (e.key === 's' || e.key === 'S') {
    e.preventDefault();
    void handleSkip();
  }
}

watch(
  () => lastCompletedAt?.value,
  (val) => {
    if (!val) return;
    if (syncingCritics.value) {
      syncingCritics.value = false;
      statusBanner.value = 'Critic feeds updated — polarizing films refreshed.';
    }
    void loadAll(false);
  },
);

onMounted(() => {
  window.addEventListener('keydown', handleKeydown);
  void loadAll(false);
});

watch(
  () => jobEvents?.value?.[0],
  (ev) => {
    if (!ev || ev.kind !== 'critics_sync' || !syncingCritics.value) return;
    if (ev.status === 'failed') {
      syncingCritics.value = false;
      statusBanner.value = null;
      errorMsg.value = ev.message || 'Critic feed sync failed.';
    }
  },
);

onUnmounted(() => {
  poolController?.abort();
  window.removeEventListener('keydown', handleKeydown);
});
</script>

<template>
  <div class="space-y-6">
    <!-- Clean Header + Quiet Auto-Calibrate Actions -->
    <div class="flex flex-col lg:flex-row lg:items-end justify-between gap-4">
      <div>
        <h1 class="text-2xl font-semibold tracking-tight text-zinc-100">Calibrate</h1>
        <p class="text-sm text-zinc-400 mt-0.5">
          Rate polarizing films you&apos;ve seen to find the critics whose taste matches yours.
        </p>
      </div>

      <div class="flex flex-wrap items-center gap-2">
        <button
          type="button"
          :disabled="importingRatings"
          @click="handleImportJellyfin"
          class="px-3 py-1.5 rounded-full text-xs font-medium bg-zinc-900 hover:bg-zinc-800 border border-zinc-800 text-zinc-200 transition disabled:opacity-50 cursor-pointer"
        >
          Import Jellyfin Favorites
        </button>

        <button
          type="button"
          @click="showLetterboxdImport = !showLetterboxdImport"
          class="px-3 py-1.5 rounded-full text-xs font-medium bg-zinc-900 hover:bg-zinc-800 border border-zinc-800 text-zinc-200 transition cursor-pointer"
        >
          Import Letterboxd
        </button>

        <button
          type="button"
          :disabled="syncingCritics"
          @click="handleSyncCritics"
          class="px-3.5 py-1.5 rounded-full text-xs font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 transition disabled:opacity-50 cursor-pointer"
        >
          {{ syncingCritics ? 'Syncing Critics…' : 'Sync Critics' }}
        </button>
      </div>
    </div>

    <!-- Optional Quick Letterboxd User Handle Popover -->
    <Transition name="drawer">
      <form
        v-if="showLetterboxdImport"
        @submit.prevent="handleImportLetterboxd"
        class="rounded-2xl cg-surface p-4 flex flex-col sm:flex-row sm:items-center justify-between gap-3"
      >
        <div class="text-xs text-zinc-400">
          Enter your public Letterboxd username to import your recent star ratings automatically.
        </div>
        <div class="flex items-center gap-2 shrink-0">
          <input
            v-model="letterboxdHandle"
            type="text"
            aria-label="Letterboxd username"
            placeholder="username"
            class="w-44 rounded-xl border border-zinc-800 bg-zinc-950 px-3 py-1.5 text-xs text-zinc-100 placeholder-zinc-500"
          />
          <button
            type="submit"
            :disabled="importingRatings || !letterboxdHandle.trim()"
            class="px-3.5 py-1.5 rounded-full text-xs font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 disabled:opacity-40 cursor-pointer"
          >
            {{ importingRatings ? 'Importing…' : 'Import' }}
          </button>
          <button
            type="button"
            @click="showLetterboxdImport = false"
            class="text-xs text-zinc-500 hover:text-zinc-200 px-1.5 cursor-pointer"
          >
            Cancel
          </button>
        </div>
      </form>
    </Transition>

    <!-- Pool Tabs + Progress Summary -->
    <div class="flex flex-wrap items-center justify-between gap-3">
      <div
        role="tablist"
        aria-label="Calibration movie pool"
        class="h-9 inline-flex items-center rounded-xl p-0.5 cg-segment text-xs"
      >
        <button
          type="button"
          role="tab"
          :aria-selected="activePool === 'watched'"
          @click="selectPool('watched')"
          class="h-full px-3 inline-flex items-center rounded-[10px] font-medium transition cursor-pointer tabular-nums"
          :class="
            activePool === 'watched'
              ? 'bg-zinc-900 text-zinc-100 shadow-xs'
              : 'text-zinc-400 hover:text-zinc-200'
          "
        >
          Watched
          <span v-if="nextState?.pool_counts" class="ml-1 text-zinc-500">
            {{ nextState.pool_counts.watched }}
          </span>
        </button>
        <button
          type="button"
          role="tab"
          :aria-selected="activePool === 'library'"
          @click="selectPool('library')"
          class="h-full px-3 inline-flex items-center rounded-[10px] font-medium transition cursor-pointer tabular-nums"
          :class="
            activePool === 'library'
              ? 'bg-zinc-900 text-zinc-100 shadow-xs'
              : 'text-zinc-400 hover:text-zinc-200'
          "
        >
          In My Library
          <span v-if="nextState?.pool_counts" class="ml-1 text-zinc-500">
            {{ nextState.pool_counts.library }}
          </span>
        </button>
        <button
          type="button"
          role="tab"
          :aria-selected="activePool === 'all'"
          @click="selectPool('all')"
          class="h-full px-3 inline-flex items-center rounded-[10px] font-medium transition cursor-pointer tabular-nums"
          :class="
            activePool === 'all'
              ? 'bg-zinc-900 text-zinc-100 shadow-xs'
              : 'text-zinc-400 hover:text-zinc-200'
          "
        >
          All Polarizing
          <span v-if="nextState?.pool_counts" class="ml-1 text-zinc-500">
            {{ nextState.pool_counts.all }}
          </span>
        </button>
      </div>

      <div class="flex items-center gap-3 text-xs text-zinc-400 tabular-nums">
        <span>
          <strong class="text-zinc-200 font-medium">{{ ratedCount }}</strong> rated
        </span>
        <span class="text-zinc-600">·</span>
        <span>
          <strong class="text-zinc-200 font-medium">{{ nextState?.critic_count ?? 0 }}</strong>
          {{ (nextState?.critic_count ?? 0) === 1 ? 'critic' : 'critics' }}
        </span>
        <button
          v-if="ratedCount >= 5"
          type="button"
          @click="router.push('/following')"
          class="ml-1 px-3 py-1 rounded-full text-xs font-medium bg-emerald-500/15 text-emerald-300 ring-1 ring-inset ring-emerald-500/30 hover:bg-emerald-500/25 transition cursor-pointer"
        >
          View Your Critics&apos; Picks →
        </button>
      </div>
    </div>

    <div
      v-if="errorMsg"
      class="rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-3 text-xs text-rose-200"
    >
      {{ errorMsg }}
    </div>
    <div
      v-if="statusBanner"
      class="rounded-xl border border-emerald-500/30 bg-emerald-500/10 px-4 py-3 text-xs text-emerald-200"
    >
      {{ statusBanner }}
    </div>

    <!-- Main 2-Column Workspace: Single-Focus Rating Card + Live Matched Critics -->
    <div class="grid grid-cols-1 lg:grid-cols-12 gap-6 items-start">
      <!-- Single-Focus Rating Card -->
      <section class="lg:col-span-7 rounded-3xl cg-surface p-6 space-y-6">
        <template v-if="nextState?.pick">
          <div class="flex flex-col sm:flex-row gap-6 items-start">
            <!-- Large Poster -->
            <button
              type="button"
              @click="detailImdbId = nextState.pick.imdb_id"
              class="w-36 sm:w-44 aspect-[2/3] rounded-2xl overflow-hidden border border-zinc-800 shadow-lg shrink-0 bg-zinc-950 cursor-pointer group"
              title="Open full film details"
            >
              <MoviePoster
                :poster-path="nextState.pick.poster_path"
                :imdb-id="nextState.pick.imdb_id"
                :title="nextState.pick.title"
                :year="nextState.pick.year"
                size="w342"
                img-class="h-full w-full object-cover transition duration-300 group-hover:scale-[1.03]"
              />
            </button>

            <!-- Film Info -->
            <div class="flex-1 min-w-0 space-y-3">
              <div class="flex flex-wrap items-center gap-2">
                <span
                  class="px-2.5 py-0.5 rounded-full text-[11px] font-medium"
                  :class="libraryBadge(nextState.pick).cls"
                >
                  {{ libraryBadge(nextState.pick).label }}
                </span>
                <span
                  v-if="nextState.pick.polarization >= 14"
                  class="px-2.5 py-0.5 rounded-full text-[11px] font-medium bg-fuchsia-500/12 text-fuchsia-300 ring-1 ring-inset ring-fuchsia-500/25"
                  :title="`Scored by ${nextState.pick.critic_count} critics with wide disagreement`"
                >
                  High Critic Split
                </span>
              </div>

              <div>
                <button
                  type="button"
                  @click="detailImdbId = nextState.pick.imdb_id"
                  class="text-left text-2xl font-semibold tracking-tight text-zinc-100 hover:text-amber-300 transition leading-snug cursor-pointer"
                >
                  {{ nextState.pick.title }}
                </button>
                <div class="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-zinc-400 mt-1 tabular-nums">
                  <span v-if="nextState.pick.year">{{ nextState.pick.year }}</span>
                  <template v-if="formatRuntime(nextState.pick.runtime_min)">
                    <span class="text-zinc-600">·</span>
                    <span>{{ formatRuntime(nextState.pick.runtime_min) }}</span>
                  </template>
                  <template v-if="nextState.pick.director">
                    <span class="text-zinc-600">·</span>
                    <span class="text-zinc-300">{{ nextState.pick.director }}</span>
                  </template>
                </div>
                <div v-if="nextState.pick.genres.length" class="text-xs text-zinc-500 mt-1">
                  {{ nextState.pick.genres.slice(0, 3).join(', ') }}
                </div>
              </div>

              <p
                v-if="nextState.pick.overview"
                class="text-xs text-zinc-400 leading-relaxed line-clamp-4"
              >
                {{ nextState.pick.overview }}
              </p>

              <div class="text-xs text-zinc-500 tabular-nums pt-1">
                <template v-if="nextState.pick.critic_count > 0">
                  Rated by <strong class="text-zinc-300 font-medium">{{ nextState.pick.critic_count }}</strong> {{ nextState.pick.critic_count === 1 ? 'critic' : 'critics' }}
                </template>
                <template v-else>
                  <strong class="text-zinc-300 font-medium">Critic vs. Audience Split</strong>
                </template>
                <span v-if="nextState.pick.imdb_rating !== null">
                  · IMDb <strong class="text-zinc-300 font-medium">{{ formatTenTo100(nextState.pick.imdb_rating) }}/100</strong>
                </span>
              </div>
            </div>
          </div>

          <!-- 1-Click 5-Tier Rating Bar -->
          <div class="space-y-3 pt-2 border-t border-zinc-800/60">
            <div class="grid grid-cols-5 gap-1.5 sm:gap-2">
              <button
                v-for="tier in RATING_TIERS"
                :key="tier.key"
                type="button"
                :disabled="busy"
                @click="handleRate(tier.score)"
                class="group min-w-0 flex flex-col items-center justify-center gap-1 py-2.5 sm:py-3 px-1 sm:px-2 rounded-xl sm:rounded-2xl border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800/80 hover:border-zinc-700 transition cursor-pointer disabled:opacity-45"
              >
                <span class="text-xs font-medium text-zinc-200 group-hover:text-zinc-100 truncate max-w-full">
                  {{ tier.label }}
                </span>
                <kbd class="text-xs text-zinc-500 group-hover:text-amber-300 tabular-nums">
                  {{ tier.key }}
                </kbd>
              </button>
            </div>

            <div class="flex items-center justify-between pt-1">
              <span class="text-[11px] text-zinc-500 hidden sm:inline">
                Keys <kbd class="px-1 py-0.5 rounded bg-zinc-900 border border-zinc-800 text-zinc-400">1</kbd>–<kbd class="px-1 py-0.5 rounded bg-zinc-900 border border-zinc-800 text-zinc-400">5</kbd> to rate · <kbd class="px-1 py-0.5 rounded bg-zinc-900 border border-zinc-800 text-zinc-400">S</kbd> to skip
              </span>

              <button
                type="button"
                :disabled="busy"
                @click="handleSkip"
                class="ml-auto px-4 py-1.5 rounded-full text-xs font-medium text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/70 transition cursor-pointer disabled:opacity-45"
              >
                Haven&apos;t Seen
              </button>
            </div>
          </div>
        </template>

        <!-- Empty State (Zero Dead Ends!) -->
        <div v-else class="py-10 text-center space-y-4">
          <template v-if="(nextState?.critic_count ?? 0) === 0">
            <p class="text-base font-medium text-zinc-200">
              Sync prominent critics to start calibrating
            </p>
            <p class="text-xs text-zinc-500 max-w-md mx-auto leading-relaxed">
              CineGraph includes 38 verified active film critics out of the box. One click fetches their latest scored reviews and surfaces polarizing films from your library.
            </p>
            <button
              type="button"
              :disabled="syncingCritics"
              @click="handleSyncCritics"
              class="px-5 py-2.5 rounded-full text-xs font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 transition cursor-pointer disabled:opacity-50"
            >
              {{ syncingCritics ? 'Syncing Critics…' : 'Sync Built-In Critics Now' }}
            </button>
          </template>
          <template v-else>
            <p class="text-base font-medium text-zinc-200">
              No more unrated films in this tab
            </p>
            <p class="text-xs text-zinc-500 max-w-sm mx-auto leading-relaxed">
              Switch to <strong>In My Library</strong> or <strong>All Polarizing</strong> above, or jump straight to your personalized critic picks.
            </p>
            <div class="flex flex-wrap items-center justify-center gap-2 pt-1">
              <button
                v-if="activePool !== 'all'"
                type="button"
                @click="selectPool('all')"
                class="px-4 py-2 rounded-full text-xs font-medium bg-zinc-800 hover:bg-zinc-700 text-zinc-100 cursor-pointer"
              >
                Browse All Polarizing
              </button>
              <button
                v-if="ratedCount >= 3"
                type="button"
                @click="router.push('/following')"
                class="px-4 py-2 rounded-full text-xs font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 cursor-pointer"
              >
                View Your Critics&apos; Picks →
              </button>
            </div>
          </template>
        </div>
      </section>

      <!-- Live Matched Critics Sidebar -->
      <aside class="lg:col-span-5 rounded-3xl cg-surface p-5 space-y-4">
        <div class="flex items-center justify-between">
          <div>
            <h2 class="text-sm font-semibold text-zinc-100">Your Matched Critics</h2>
            <p class="text-xs text-zinc-500 mt-0.5">
              Updates live with every film you rate.
            </p>
          </div>
          <span v-if="positiveCritics.length > 0" class="text-xs text-zinc-400 tabular-nums">
            {{ positiveCritics.length }} matched
          </span>
        </div>

        <div
          v-if="positiveCritics.length === 0"
          class="rounded-2xl bg-zinc-950/60 border border-zinc-800/70 p-5 text-center space-y-1.5"
        >
          <p class="text-xs font-medium text-zinc-300">
            Rate at least 3–5 films to reveal your critic matches
          </p>
          <p class="text-[11px] text-zinc-500">
            You&apos;ve rated {{ ratedCount }} film{{ ratedCount === 1 ? '' : 's' }} so far.
          </p>
        </div>

        <div v-else class="space-y-2 max-h-[26rem] overflow-y-auto pr-0.5">
          <div
            v-for="critic in positiveCritics"
            :key="critic.critic_id"
            class="flex items-center justify-between gap-3 rounded-2xl px-3.5 py-2.5 bg-zinc-950/60 border border-zinc-800/70 transition"
            :class="critic.muted ? 'opacity-50' : ''"
          >
            <div class="min-w-0">
              <div class="text-xs font-medium text-zinc-100 truncate">{{ critic.name }}</div>
              <div class="text-[11px] text-zinc-500 truncate">
                {{ critic.publication || 'Independent' }} · {{ critic.overlap }} shared
              </div>
            </div>

            <div class="flex items-center gap-2 shrink-0">
              <span class="text-xs font-semibold text-emerald-300 tabular-nums">
                {{ alignmentPercent(critic) }}%
              </span>
              <button
                type="button"
                :disabled="mutingId === critic.critic_id"
                @click="handleToggleMute(critic)"
                class="px-2.5 py-1 rounded-full text-[11px] border transition cursor-pointer disabled:opacity-40"
                :class="
                  critic.muted
                    ? 'border-zinc-700 bg-zinc-900 text-zinc-400 hover:text-zinc-200'
                    : 'border-zinc-800 bg-zinc-900 text-zinc-300 hover:border-zinc-600'
                "
              >
                {{ critic.muted ? 'Muted' : 'Following' }}
              </button>
            </div>
          </div>
        </div>

        <!-- Collapsible Anti-Critics Section -->
        <div v-if="antiCritics.length > 0" class="pt-2 border-t border-zinc-800/60">
          <button
            type="button"
            :aria-expanded="showAntiCritics"
            @click="showAntiCritics = !showAntiCritics"
            class="w-full flex items-center justify-between text-xs text-zinc-400 hover:text-zinc-200 py-1 cursor-pointer"
          >
            <span>Opposite Taste Critics ({{ antiCritics.length }})</span>
            <span>{{ showAntiCritics ? 'Hide' : 'Show' }}</span>
          </button>

          <div v-if="showAntiCritics" class="space-y-1.5 mt-2">
            <div
              v-for="ac in antiCritics"
              :key="ac.critic_id"
              class="flex items-center justify-between gap-2 rounded-xl px-3 py-2 bg-rose-500/5 border border-rose-500/20 text-xs"
            >
              <div class="min-w-0">
                <div class="font-medium text-zinc-200 truncate">{{ ac.name }}</div>
                <div class="text-[11px] text-zinc-500">{{ ac.overlap }} shared</div>
              </div>
              <span class="text-rose-300 font-medium tabular-nums">Opposite</span>
            </div>
          </div>
        </div>

        <button
          v-if="ratedCount >= 5"
          type="button"
          @click="router.push('/following')"
          class="w-full py-2.5 rounded-full text-xs font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 transition cursor-pointer"
        >
          View Your Critics&apos; Picks →
        </button>
      </aside>
    </div>

    <!-- Polarizing Outliers You Haven't Seen Yet Shelf -->
    <section
      v-if="nextState?.unseen_outliers && nextState.unseen_outliers.length > 0"
      class="space-y-3 pt-2"
    >
      <div class="flex items-baseline justify-between">
        <div>
          <h2 class="text-base font-semibold text-zinc-100">Polarizing Films You Haven&apos;t Seen Yet</h2>
          <p class="text-xs text-zinc-500 mt-0.5">
            High-split films that strongly separate critics — watch or grab one to sharpen your taste profile.
          </p>
        </div>
      </div>

      <div class="grid grid-cols-2 sm:grid-cols-3 md:grid-cols-4 gap-4">
        <article
          v-for="item in nextState.unseen_outliers"
          :key="item.imdb_id"
          class="group flex flex-col"
        >
          <div
            class="relative aspect-[2/3] w-full rounded-2xl overflow-hidden bg-zinc-900 border border-zinc-800/80 shadow-sm transition group-hover:border-zinc-700"
          >
            <button
              type="button"
              @click="detailImdbId = item.imdb_id"
              class="block h-full w-full cursor-pointer text-left"
              :aria-label="`Open details for ${item.title}`"
            >
              <MoviePoster
                :poster-path="item.poster_path"
                :imdb-id="item.imdb_id"
                :title="item.title"
                :year="item.year"
                size="w342"
                img-class="h-full w-full object-cover transition duration-300 group-hover:scale-[1.03]"
              />
            </button>

            <div class="absolute top-2.5 left-2.5">
              <span class="px-2 py-0.5 rounded-full text-xs font-medium backdrop-blur-md bg-black/75 cg-scrim-fuchsia">
                High Split
              </span>
            </div>

            <div
              class="absolute inset-x-0 bottom-0 p-2.5 pt-10 bg-gradient-to-t from-black/95 via-black/75 to-transparent flex items-end justify-between gap-2"
            >
              <button
                type="button"
                @click="detailImdbId = item.imdb_id"
                class="min-w-0 text-left cursor-pointer group/title"
              >
                <div class="text-[12px] font-semibold text-white group-hover/title:text-amber-300 leading-tight truncate transition">
                  {{ item.title }}
                </div>
                <div class="text-[10px] text-zinc-300/90 tabular-nums mt-0.5">
                  {{ [item.year, formatRuntime(item.runtime_min)].filter(Boolean).join(' · ') }}
                </div>
              </button>
              <div class="shrink-0" @click.stop>
                <LibraryActionButton
                  :library="item.library"
                  :grabbing="isGrabbing(item.imdb_id)"
                  :grabbed="isGrabbed(item.imdb_id)"
                  :feedback="grabMessage(item.imdb_id)"
                  size="sm"
                  @grab="grab(item, () => loadAll(true))"
                />
              </div>
            </div>
          </div>
        </article>
      </div>
    </section>

    <MovieDetailModal
      :imdb-id="detailImdbId"
      @close="detailImdbId = null"
      @updated="loadAll(true)"
    />
  </div>
</template>
