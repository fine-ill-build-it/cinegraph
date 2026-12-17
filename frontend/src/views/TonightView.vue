<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { onMounted, onUnmounted, reactive, ref, watch } from 'vue';
import { useRouter } from 'vue-router';
import {
  fetchTonightPicks,
  formatDiscoveryDepth,
  formatFinishTime,
  formatRuntime,
  formatScore100,
  isAbortError,
  loadStorage,
  saveStorage,
  type TonightPick,
  type TonightResponse,
} from '../api/client';
import LibraryActionButton from '../components/LibraryActionButton.vue';
import MovieDetailModal from '../components/MovieDetailModal.vue';
import MoviePoster from '../components/MoviePoster.vue';
import TransferBadges from '../components/TransferBadges.vue';
import { useMovieGrab } from '../composables/useMovieGrab';

const TONIGHT_STATE_KEY = 'cinegraph.tonight.state.v1';

const router = useRouter();
const { grab, isGrabbing, isGrabbed, grabMessage } = useMovieGrab();
const detailImdbId = ref<string | null>(null);
const nowMs = ref(Date.now());
let clockTimer: ReturnType<typeof setInterval> | null = null;

interface SavedTonightDials {
  scope?: 'library_unwatched' | 'discover';
  maxRuntimeMin?: number | null;
  tone?: 'any' | 'tense_bleak' | 'hypnotic_vibes' | 'kinetic_fun';
  serendipity?: number;
}

const savedDials = loadStorage<SavedTonightDials>(TONIGHT_STATE_KEY, {});

const dials = reactive({
  scope: (savedDials.scope ?? 'library_unwatched') as 'library_unwatched' | 'discover',
  maxRuntimeMin: (savedDials.maxRuntimeMin === undefined
    ? 120
    : savedDials.maxRuntimeMin === 125
      ? 120
      : savedDials.maxRuntimeMin) as number | null,
  tone: (savedDials.tone ?? 'any') as 'any' | 'tense_bleak' | 'hypnotic_vibes' | 'kinetic_fun',
  serendipity: savedDials.serendipity ?? 0.25,
  offset: 0,
});

watch(
  () => ({
    scope: dials.scope,
    maxRuntimeMin: dials.maxRuntimeMin,
    tone: dials.tone,
    serendipity: dials.serendipity,
  }),
  (val) => {
    saveStorage(TONIGHT_STATE_KEY, val);
  },
);

const result = ref<TonightResponse | null>(null);
const loading = ref(false);
const errorMsg = ref<string | null>(null);

let picksController: AbortController | null = null;

async function loadPicks(resetOffset = false) {
  picksController?.abort();
  const controller = new AbortController();
  picksController = controller;

  if (resetOffset) dials.offset = 0;
  loading.value = true;
  errorMsg.value = null;
  try {
    const res = await fetchTonightPicks(
      {
        scope: dials.scope,
        max_runtime_min: dials.maxRuntimeMin,
        tone: dials.tone,
        serendipity: dials.serendipity,
        offset: dials.offset,
      },
      controller.signal,
    );
    if (picksController !== controller) return;
    result.value = res;
  } catch (err) {
    if (isAbortError(err)) return;
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    if (picksController === controller) {
      loading.value = false;
    }
  }
}

function nextThree() {
  dials.offset += 1;
  void loadPicks(false);
}

function handleGrabPick(pick: TonightPick) {
  void grab(pick, () => {
    pick.library.in_arr = true;
  });
}

onMounted(() => {
  clockTimer = setInterval(() => {
    nowMs.value = Date.now();
  }, 30_000);
  void loadPicks(true);
});

onUnmounted(() => {
  if (clockTimer) clearInterval(clockTimer);
  picksController?.abort();
});
</script>

<template>
  <div class="space-y-5">
    <div class="flex flex-wrap items-end justify-between gap-4">
      <div>
        <h1 class="text-2xl font-semibold tracking-tight text-zinc-100">Tonight</h1>
        <p class="text-sm text-zinc-400 mt-0.5">
          Three tailored picks for right now, matched to your runtime and mood.
        </p>
      </div>
      <button
        type="button"
        :disabled="loading"
        @click="nextThree"
        class="px-4 py-2 rounded-full text-xs font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 transition cursor-pointer disabled:opacity-50"
      >
        Deal 3 More
      </button>
    </div>

    <!-- Dials -->
    <section class="rounded-2xl cg-surface p-4 sm:p-5 grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-4 text-xs">
      <div class="space-y-1.5">
        <div class="font-medium text-zinc-400">Source</div>
        <div class="h-9 grid grid-cols-2 gap-1 p-0.5 rounded-xl cg-segment">
          <button
            type="button"
            :aria-pressed="dials.scope === 'library_unwatched'"
            @click="dials.scope = 'library_unwatched'; loadPicks(true)"
            class="h-full px-2.5 inline-flex items-center justify-center rounded-[10px] font-medium transition cursor-pointer"
            :class="
              dials.scope === 'library_unwatched'
                ? 'bg-zinc-900 text-zinc-100 shadow-xs'
                : 'text-zinc-400 hover:text-zinc-200'
            "
          >
            Unwatched
          </button>
          <button
            type="button"
            :aria-pressed="dials.scope === 'discover'"
            @click="dials.scope = 'discover'; loadPicks(true)"
            class="h-full px-2.5 inline-flex items-center justify-center rounded-[10px] font-medium transition cursor-pointer"
            :class="
              dials.scope === 'discover'
                ? 'bg-zinc-900 text-zinc-100 shadow-xs'
                : 'text-zinc-400 hover:text-zinc-200'
            "
          >
            All Films
          </button>
        </div>
      </div>

      <div class="space-y-1.5">
        <div class="font-medium text-zinc-400">Runtime</div>
        <div class="h-9 grid grid-cols-4 gap-1 p-0.5 rounded-xl cg-segment">
          <button
            v-for="opt in [
              { label: '≤100m', val: 100 },
              { label: '≤2h', val: 120 },
              { label: '≤2.5h', val: 150 },
              { label: 'Any', val: null },
            ]"
            :key="opt.label"
            type="button"
            :aria-pressed="dials.maxRuntimeMin === opt.val"
            @click="dials.maxRuntimeMin = opt.val; loadPicks(true)"
            class="h-full inline-flex items-center justify-center rounded-[10px] font-medium transition cursor-pointer"
            :class="
              dials.maxRuntimeMin === opt.val
                ? 'bg-zinc-900 text-zinc-100 shadow-xs'
                : 'text-zinc-400 hover:text-zinc-200'
            "
          >
            {{ opt.label }}
          </button>
        </div>
      </div>

      <div class="space-y-1.5">
        <label for="tonight-tone" class="block font-medium text-zinc-400">Mood</label>
        <select
          id="tonight-tone"
          v-model="dials.tone"
          @change="loadPicks(true)"
          class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 pl-3 text-xs font-medium text-zinc-100 cursor-pointer"
        >
          <option value="any">Any Mood</option>
          <option value="tense_bleak">Tense &amp; Dark</option>
          <option value="hypnotic_vibes">Atmospheric</option>
          <option value="kinetic_fun">Fast &amp; Fun</option>
        </select>
      </div>

      <div class="space-y-1.5">
        <div class="flex justify-between">
          <label for="tonight-serendipity" class="font-medium text-zinc-400">Hidden Gems</label>
          <span class="text-zinc-300">{{ formatDiscoveryDepth(dials.serendipity) }}</span>
        </div>
        <input
          id="tonight-serendipity"
          v-model.number="dials.serendipity"
          type="range"
          min="0"
          max="1.0"
          step="0.05"
          @change="loadPicks(true)"
          class="w-full mt-1.5 cursor-pointer"
        />
      </div>
    </section>

    <div
      v-if="errorMsg"
      class="rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-3 text-xs text-rose-200"
    >
      {{ errorMsg }}
    </div>

    <!-- 3 Explained Picks -->
    <div v-if="loading" class="text-center py-12 text-xs text-zinc-400">
      Finding tonight&apos;s picks…
    </div>

    <div
      v-else-if="!result || result.picks.length === 0"
      class="rounded-2xl cg-surface p-12 text-center space-y-2 text-sm text-zinc-400"
    >
      <p class="text-zinc-200 font-medium">No films match these preferences</p>
      <p class="text-xs text-zinc-500">
        Try switching Source to <strong>All Films</strong>, Mood to <strong>Any</strong>, or raising the runtime cap.
      </p>
    </div>

    <div v-else class="grid grid-cols-1 md:grid-cols-3 gap-5">
      <article
        v-for="(pick, idx) in result.picks"
        :key="pick.imdb_id"
        class="rounded-2xl cg-surface overflow-hidden flex flex-col justify-between"
      >
        <div class="p-5 space-y-4">
          <div class="flex items-start gap-3.5">
            <button
              type="button"
              @click="detailImdbId = pick.imdb_id"
              :aria-label="`Open details for ${pick.title}`"
              class="w-20 h-[120px] rounded-xl overflow-hidden border border-zinc-800/80 bg-zinc-950 shrink-0 cursor-pointer"
            >
              <MoviePoster
                :poster-path="pick.poster_path"
                :imdb-id="pick.imdb_id"
                :title="pick.title"
                :year="pick.year"
                size="w185"
              />
            </button>
            <div class="min-w-0 flex-1 space-y-1">
              <div class="flex items-center justify-between gap-2">
                <span class="text-[11px] font-medium text-amber-400">Pick {{ idx + 1 }}</span>
                <span
                  v-if="pick.composite_score !== null"
                  class="px-2 py-0.5 rounded-md bg-emerald-500/12 text-emerald-300 ring-1 ring-inset ring-emerald-500/25 text-[11px] font-semibold tabular-nums"
                  title="Composite score (0–100)"
                >
                  {{ formatScore100(pick.composite_score) }}/100
                </span>
              </div>
              <button
                type="button"
                @click="detailImdbId = pick.imdb_id"
                class="text-left text-lg font-semibold text-zinc-100 hover:text-amber-300 leading-snug transition cursor-pointer"
              >
                {{ pick.title }}
              </button>
              <div class="text-xs text-zinc-400 tabular-nums">
                {{ [pick.year, formatRuntime(pick.runtime_min)].filter(Boolean).join(' · ') }}
              </div>
              <div
                v-if="formatFinishTime(pick.runtime_min, nowMs)"
                class="inline-flex items-center gap-1 text-[11px] font-medium text-emerald-300/90 tabular-nums"
              >
                <svg class="w-3 h-3 shrink-0" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true">
                  <circle cx="8" cy="8" r="6" />
                  <path d="M8 4.8V8l2.2 1.4" stroke-linecap="round" stroke-linejoin="round" />
                </svg>
                <span>{{ formatFinishTime(pick.runtime_min, nowMs) }}</span>
              </div>
              <div class="text-xs text-zinc-500">{{ pick.genres.slice(0, 3).join(', ') }}</div>
              <TransferBadges v-if="pick.transfer" :summary="pick.transfer" :library="pick.library" :max-badges="2" class="pt-0.5" />
            </div>
          </div>

          <p v-if="pick.overview" class="text-xs text-zinc-400 leading-relaxed line-clamp-3">
            {{ pick.overview }}
          </p>

          <div class="rounded-xl bg-zinc-950/70 border border-zinc-800/80 px-3.5 py-2.5 text-xs text-zinc-300 leading-relaxed">
            {{ pick.receipt }}
          </div>
        </div>

        <div class="px-5 py-3.5 border-t border-zinc-800/60 flex items-center justify-between gap-2">
          <button
            type="button"
            @click="router.push({ name: 'thread', params: { imdbId: pick.imdb_id } })"
            class="text-xs px-3 py-1.5 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/80 transition cursor-pointer"
          >
            Threads
          </button>

          <LibraryActionButton
            :library="pick.library"
            :grabbing="isGrabbing(pick.imdb_id)"
            :grabbed="isGrabbed(pick.imdb_id)"
            :feedback="grabMessage(pick.imdb_id)"
            size="sm"
            @grab="handleGrabPick(pick)"
          />
        </div>
      </article>
    </div>

    <MovieDetailModal
      :imdb-id="detailImdbId"
      @close="detailImdbId = null"
      @updated="loadPicks(false)"
    />
  </div>
</template>
