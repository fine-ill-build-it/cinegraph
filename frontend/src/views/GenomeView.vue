<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue';
import { RouterLink, useRouter } from 'vue-router';
import {
  fetchTasteGenome,
  formatDiscoveryDepth,
  formatRuntime,
  formatScore100,
  isAbortError,
  loadStorage,
  resetGenomeOverride,
  saveGenomeOverride,
  saveStorage,
  type GenomeFeature,
  type TasteGenomeReport,
} from '../api/client';
import LibraryActionButton from '../components/LibraryActionButton.vue';
import MovieAccordion from '../components/MovieAccordion.vue';
import MovieDetailModal from '../components/MovieDetailModal.vue';
import MoviePoster from '../components/MoviePoster.vue';
import TasteConstellation from '../components/TasteConstellation.vue';
import { useMovieGrab } from '../composables/useMovieGrab';

const TASTE_STATE_KEY = 'cinegraph.taste.state.v1';

interface SavedTasteState {
  activeTab?: 'genome' | 'radar';
  serendipity?: number;
}

const saved = loadStorage<SavedTasteState>(TASTE_STATE_KEY, {});

const router = useRouter();
const { grab, isGrabbing, isGrabbed, grabMessage } = useMovieGrab();

const serendipity = ref(saved.serendipity ?? 0.35);
const activeTab = ref<'genome' | 'radar'>(saved.activeTab === 'radar' ? 'radar' : 'genome');

const report = ref<TasteGenomeReport | null>(null);
const loading = ref(false);
const errorMsg = ref<string | null>(null);
const updatingFeatures = reactive(new Set<string>());
const expandedImdbId = ref<string | null>(null);
const detailImdbId = ref<string | null>(null);
const highlightedFeatureKey = ref<string | null>(null);

function handleSelectConstellationFeature(key: string) {
  highlightedFeatureKey.value = highlightedFeatureKey.value === key ? null : key;
  const el = document.getElementById(`taste-signal-${key}`);
  el?.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
}

watch([activeTab, serendipity], () => {
  saveStorage(TASTE_STATE_KEY, {
    activeTab: activeTab.value,
    serendipity: serendipity.value,
  });
});

let genomeController: AbortController | null = null;

function toggleExpand(imdbId: string) {
  expandedImdbId.value = expandedImdbId.value === imdbId ? null : imdbId;
}

function formatFeatureType(raw: string): string {
  switch (raw.toLowerCase()) {
    case 'director':
      return 'Director';
    case 'cinematographer':
      return 'DP';
    case 'composer':
      return 'Composer';
    case 'genre':
      return 'Genre';
    case 'keyword':
      return 'Theme';
    case 'country':
      return 'Country';
    case 'decade':
      return 'Era';
    case 'tag':
      return 'Tag';
    default:
      return raw.charAt(0).toUpperCase() + raw.slice(1);
  }
}

const maxSignalWeight = computed(() => {
  const feats = report.value?.top_features ?? [];
  let max = 0.01;
  for (const f of feats) {
    if (!f.muted && f.effective_weight > max) max = f.effective_weight;
  }
  return max;
});

function signalBarPct(feat: GenomeFeature): number {
  if (feat.muted) return 0;
  return Math.max(6, Math.min(100, Math.round((feat.effective_weight / maxSignalWeight.value) * 100)));
}

function scoreTone(score: number | null): string {
  if (score === null) return 'bg-zinc-800/70 text-zinc-400';
  if (score >= 82) return 'bg-emerald-500/12 text-emerald-300 ring-1 ring-inset ring-emerald-500/25';
  if (score >= 74) return 'bg-amber-500/12 text-amber-300 ring-1 ring-inset ring-amber-500/25';
  return 'bg-zinc-800/70 text-zinc-300 ring-1 ring-inset ring-zinc-700/50';
}

async function loadGenome() {
  genomeController?.abort();
  const controller = new AbortController();
  genomeController = controller;
  loading.value = true;
  errorMsg.value = null;
  try {
    const res = await fetchTasteGenome(serendipity.value, 24, controller.signal);
    if (genomeController !== controller) return;
    report.value = res;
  } catch (err) {
    if (isAbortError(err)) return;
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    if (genomeController === controller) {
      loading.value = false;
    }
  }
}

async function updateFeature(feat: GenomeFeature, multiplier: number, muted: boolean) {
  if (updatingFeatures.has(feat.feature_key)) return;
  updatingFeatures.add(feat.feature_key);
  errorMsg.value = null;
  try {
    await saveGenomeOverride({
      feature_key: feat.feature_key,
      feature_type: feat.feature_type,
      label: feat.label,
      multiplier,
      muted,
    });
    await loadGenome();
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
    await loadGenome();
  } finally {
    updatingFeatures.delete(feat.feature_key);
  }
}

async function clearOverride(featureKey: string) {
  if (updatingFeatures.has(featureKey)) return;
  updatingFeatures.add(featureKey);
  errorMsg.value = null;
  try {
    await resetGenomeOverride(featureKey);
    await loadGenome();
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
    await loadGenome();
  } finally {
    updatingFeatures.delete(featureKey);
  }
}

async function refreshAfterGrab() {
  await loadGenome();
}

onMounted(() => {
  void loadGenome();
});

onUnmounted(() => {
  genomeController?.abort();
});
</script>

<template>
  <div class="space-y-5">
    <!-- Clean Header + Uniform h-9 Tab Control -->
    <div class="flex flex-col sm:flex-row sm:items-end justify-between gap-4">
      <div>
        <h1 class="text-2xl font-semibold tracking-tight text-zinc-100">Taste</h1>
        <p class="text-sm text-zinc-400 mt-0.5">
          Your personal taste DNA, unfinished filmographies, and cinema blindspots.
        </p>
      </div>

      <div
        role="tablist"
        aria-label="Taste sections"
        class="h-9 inline-flex items-center gap-0.5 rounded-xl p-0.5 cg-segment text-xs self-start sm:self-auto"
      >
        <button
          type="button"
          role="tab"
          :aria-selected="activeTab === 'genome'"
          @click="activeTab = 'genome'; expandedImdbId = null"
          class="h-full px-3 inline-flex items-center rounded-[10px] font-medium transition cursor-pointer whitespace-nowrap"
          :class="activeTab === 'genome' ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-400 hover:text-zinc-100'"
        >
          Taste Profile
        </button>
        <button
          type="button"
          role="tab"
          :aria-selected="activeTab === 'radar'"
          @click="activeTab = 'radar'; expandedImdbId = null"
          class="h-full px-3 inline-flex items-center rounded-[10px] font-medium transition cursor-pointer whitespace-nowrap"
          :class="activeTab === 'radar' ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-400 hover:text-zinc-100'"
        >
          Filmography &amp; Blindspots
        </button>
      </div>
    </div>

    <div
      v-if="errorMsg"
      class="rounded-xl border border-rose-500/40 bg-rose-500/10 px-4 py-3 text-xs text-rose-200"
    >
      {{ errorMsg }}
    </div>

    <!-- TAB 1: Taste Profile -->
    <template v-if="activeTab === 'genome' && report">
      <!-- Interactive Nature of Code Taste Gravity Constellation -->
      <TasteConstellation
        v-if="report.top_features.length > 0"
        :features="report.top_features"
        :library-count="report.positive_library_count"
        :selected-key="highlightedFeatureKey"
        @select-feature="handleSelectConstellationFeature"
      />

      <!-- Summary Strip + Discovery Depth Dial -->
      <section class="rounded-2xl cg-surface px-4 py-3.5 flex flex-col sm:flex-row sm:items-center justify-between gap-4">
        <div class="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-zinc-400 tabular-nums">
          <span>
            Profiled from
            <strong class="text-zinc-100 font-medium">{{ report.positive_library_count.toLocaleString() }}</strong>
            library &amp; rated films
          </span>
          <span class="text-zinc-600">·</span>
          <span>
            <strong class="text-zinc-200 font-medium">{{ report.top_features.length }}</strong>
            distinctive signals
          </span>
          <span class="text-zinc-600">·</span>
          <span>
            <strong class="text-zinc-200 font-medium">{{ report.corpus_count.toLocaleString() }}</strong>
            catalog films scanned
          </span>
        </div>

        <div class="flex items-center gap-3 w-full sm:w-80 text-xs">
          <label for="genome-serendipity" class="text-zinc-400 font-medium shrink-0">Discovery Depth</label>
          <input
            id="genome-serendipity"
            v-model.number="serendipity"
            type="range"
            min="0"
            max="1.0"
            step="0.05"
            @change="loadGenome"
            class="flex-1 cursor-pointer"
          />
          <span class="text-zinc-200 font-medium w-16 text-right shrink-0">
            {{ formatDiscoveryDepth(serendipity) }}
          </span>
        </div>
      </section>

      <div class="grid grid-cols-1 lg:grid-cols-12 gap-5 items-start">
        <!-- Taste Signals (5 cols) -->
        <section class="lg:col-span-5 rounded-2xl cg-surface p-4 sm:p-5 space-y-3">
          <div class="flex items-center justify-between">
            <div>
              <h2 class="text-sm font-semibold text-zinc-100">Your Taste Signals</h2>
              <p class="text-[11px] text-zinc-500 mt-0.5">
                Boost or mute any trait to steer recommendations in real time.
              </p>
            </div>
            <span v-if="loading" class="text-xs text-amber-400">Updating…</span>
          </div>

          <div v-if="report.top_features.length === 0" class="text-xs text-zinc-500 py-8 text-center">
            Sync your library or rate a few films in Calibrate to build your Taste Profile.
          </div>

          <div v-else class="space-y-2 max-h-[38rem] overflow-y-auto pr-1">
            <div
              v-for="f in report.top_features.slice(0, 25)"
              :id="`taste-signal-${f.feature_key}`"
              :key="f.feature_key"
              class="rounded-xl border bg-zinc-950/60 px-3 py-2.5 space-y-2 transition"
              :class="[
                f.muted ? 'opacity-45' : 'hover:border-zinc-700/80',
                highlightedFeatureKey === f.feature_key
                  ? 'border-amber-400/70 ring-1 ring-amber-400/30'
                  : 'border-zinc-800/80',
              ]"
            >
              <div class="flex items-center justify-between gap-2 text-xs">
                <div class="min-w-0 flex items-center gap-2">
                  <span class="text-[10px] font-medium px-1.5 py-0.5 rounded-md bg-zinc-800/90 text-zinc-400 shrink-0">
                    {{ formatFeatureType(f.feature_type) }}
                  </span>
                  <span class="font-medium text-zinc-100 truncate">{{ f.label }}</span>
                </div>
                <span class="text-[11px] text-zinc-500 tabular-nums shrink-0">
                  {{ f.user_count }} {{ f.user_count === 1 ? 'film' : 'films' }}
                </span>
              </div>

              <!-- Visual signal strength bar -->
              <div class="h-1 rounded-full bg-zinc-800/80 overflow-hidden">
                <div
                  class="h-full rounded-full transition-all duration-300"
                  :class="f.multiplier > 1.05 ? 'bg-emerald-400' : 'bg-amber-400/85'"
                  :style="{ width: `${signalBarPct(f)}%` }"
                />
              </div>

              <div class="flex items-center gap-2 text-[11px]">
                <input
                  :value="f.multiplier"
                  :aria-label="`Strength for ${f.label}`"
                  type="range"
                  min="0"
                  max="3"
                  step="0.25"
                  :disabled="f.muted || updatingFeatures.has(f.feature_key)"
                  @change="updateFeature(f, Number(($event.target as HTMLInputElement).value), f.muted)"
                  class="flex-1 cursor-pointer"
                />
                <span class="text-zinc-400 w-9 text-right tabular-nums">{{ f.multiplier.toFixed(1) }}×</span>
                <button
                  type="button"
                  :disabled="updatingFeatures.has(f.feature_key)"
                  @click="updateFeature(f, f.multiplier, !f.muted)"
                  class="px-2 py-0.5 rounded-full border font-medium transition cursor-pointer disabled:opacity-40"
                  :class="
                    f.muted
                      ? 'border-rose-500/40 bg-rose-500/15 text-rose-300'
                      : 'border-zinc-800 bg-zinc-900 text-zinc-400 hover:text-zinc-100'
                  "
                >
                  {{ f.muted ? 'Unmute' : 'Mute' }}
                </button>
                <button
                  v-if="f.muted || Math.abs(f.multiplier - 1.0) > 0.01"
                  type="button"
                  :disabled="updatingFeatures.has(f.feature_key)"
                  :aria-label="`Reset override for ${f.label}`"
                  title="Reset to default"
                  @click="clearOverride(f.feature_key)"
                  class="text-zinc-500 hover:text-zinc-200 px-1 cursor-pointer disabled:opacity-40"
                >
                  ↺
                </button>
              </div>
            </div>
          </div>
        </section>

        <!-- Genome-Matched Unseen Gems (7 cols, with Posters + Accordion) -->
        <section class="lg:col-span-7 rounded-2xl cg-surface overflow-hidden">
          <div class="px-4 sm:px-5 py-3.5 border-b border-zinc-800/60 flex items-center justify-between">
            <div>
              <h2 class="text-sm font-semibold text-zinc-100">Tailored Unseen Discoveries</h2>
              <p class="text-[11px] text-zinc-500 mt-0.5">
                Films matching your strongest taste signals that aren&apos;t in your watched history yet.
              </p>
            </div>
            <span class="text-xs text-zinc-500 tabular-nums shrink-0">
              {{ report.recommendations.length }} picks
            </span>
          </div>

          <div v-if="report.recommendations.length === 0" class="text-xs text-zinc-500 py-12 text-center px-6">
            No unseen matches yet. Sync IMDb + Jellyfin/Radarr and let TMDB metadata finish enriching.
          </div>

          <div v-else class="divide-y divide-zinc-800/50">
            <div
              v-for="item in report.recommendations"
              :key="item.imdb_id"
              class="transition"
              :class="expandedImdbId === item.imdb_id ? 'bg-zinc-800/20' : ''"
            >
              <div
                role="button"
                tabindex="0"
                :aria-expanded="expandedImdbId === item.imdb_id"
                @click="toggleExpand(item.imdb_id)"
                @keydown.enter.self="toggleExpand(item.imdb_id)"
                @keydown.space.self.prevent="toggleExpand(item.imdb_id)"
                class="px-4 py-3 hover:bg-zinc-800/30 transition flex flex-col sm:flex-row sm:items-center justify-between gap-3 cursor-pointer"
              >
                <div class="flex items-center gap-3 min-w-0">
                  <div class="w-9 h-[54px] rounded-lg overflow-hidden border border-zinc-800/80 bg-zinc-950 shrink-0">
                    <MoviePoster
                      :poster-path="item.poster_path"
                      :imdb-id="item.imdb_id"
                      :title="item.title"
                      :year="item.year"
                      size="w185"
                      compact
                    />
                  </div>
                  <div
                    class="w-11 h-8 shrink-0 rounded-lg flex items-center justify-center text-[13px] font-semibold tabular-nums"
                    :class="scoreTone(item.composite_score)"
                    :title="`Composite score ${formatScore100(item.composite_score)}/100`"
                  >
                    {{ formatScore100(item.composite_score) }}
                  </div>
                  <div class="min-w-0 flex-1 space-y-1">
                    <div class="flex items-baseline gap-2 min-w-0">
                      <span class="font-medium text-sm text-zinc-100 truncate">{{ item.title }}</span>
                      <span v-if="item.year" class="text-xs text-zinc-400 tabular-nums shrink-0">
                        {{ item.year }}
                      </span>
                      <span v-if="formatRuntime(item.runtime_min)" class="text-xs text-zinc-500 tabular-nums shrink-0">
                        · {{ formatRuntime(item.runtime_min) }}
                      </span>
                    </div>
                    <div class="flex flex-wrap gap-1">
                      <span
                        v-for="feat in item.matched_features.slice(0, 3)"
                        :key="feat"
                        class="text-[11px] px-2 py-0.5 rounded-full bg-zinc-800/80 text-zinc-300"
                      >
                        {{ feat }}
                      </span>
                    </div>
                  </div>
                </div>

                <div class="flex items-center gap-1.5 shrink-0 pl-12 sm:pl-0" @click.stop>
                  <button
                    type="button"
                    @click="router.push({ name: 'thread', params: { imdbId: item.imdb_id } })"
                    class="text-xs px-2.5 py-1 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/80 transition cursor-pointer"
                  >
                    Threads
                  </button>
                  <LibraryActionButton
                    :library="item.library"
                    :grabbing="isGrabbing(item.imdb_id)"
                    :grabbed="isGrabbed(item.imdb_id)"
                    :feedback="grabMessage(item.imdb_id)"
                    play-label="Play"
                    size="sm"
                    @grab="grab(item, refreshAfterGrab)"
                  />
                  <button
                    type="button"
                    @click="toggleExpand(item.imdb_id)"
                    :aria-label="expandedImdbId === item.imdb_id ? 'Collapse details' : 'Expand details'"
                    class="p-1.5 rounded-full text-zinc-500 hover:text-zinc-200 hover:bg-zinc-800/60 transition cursor-pointer"
                  >
                    <svg
                      class="w-3.5 h-3.5 transition-transform duration-200"
                      :class="expandedImdbId === item.imdb_id ? 'rotate-180 text-zinc-200' : ''"
                      viewBox="0 0 16 16"
                      fill="none"
                      stroke="currentColor"
                      stroke-width="1.8"
                      stroke-linecap="round"
                      stroke-linejoin="round"
                    >
                      <path d="m4 6 4 4 4-4" />
                    </svg>
                  </button>
                </div>
              </div>

              <Transition name="drawer">
                <MovieAccordion
                  v-if="expandedImdbId === item.imdb_id"
                  :imdb-id="item.imdb_id"
                  :tmdb-id="item.tmdb_id"
                  :imdb-rating="item.imdb_rating"
                  :imdb-votes="item.imdb_votes"
                  :composite-score="item.composite_score"
                  @open-modal="(id) => (detailImdbId = id)"
                  @pull-thread="(id) => router.push({ name: 'thread', params: { imdbId: id } })"
                />
              </Transition>
            </div>
          </div>
        </section>
      </div>
    </template>

    <!-- TAB 2: Unfinished Filmography & Blindspot Radar -->
    <template v-else-if="activeTab === 'radar' && report">
      <div class="grid grid-cols-1 lg:grid-cols-2 gap-5 items-start">
        <section class="rounded-2xl cg-surface overflow-hidden">
          <div class="px-5 py-4 border-b border-zinc-800/60">
            <h2 class="text-sm font-semibold text-zinc-100">Unfinished Filmographies</h2>
            <p class="text-xs text-zinc-400 mt-0.5">
              Directors, cinematographers, and composers you return to — with the top-rated film you&apos;re still missing.
            </p>
          </div>

          <div v-if="report.filmography_gaps.length === 0" class="text-xs text-zinc-500 py-10 text-center px-5">
            Watch and enrich films with TMDB credits to uncover unfinished filmographies.
          </div>

          <div v-else class="divide-y divide-zinc-800/50">
            <div
              v-for="g in report.filmography_gaps"
              :key="`${g.person_id}-${g.role}`"
              class="transition"
              :class="expandedImdbId === g.missing_imdb_id ? 'bg-zinc-800/20' : ''"
            >
              <div
                role="button"
                tabindex="0"
                @click="toggleExpand(g.missing_imdb_id)"
                class="px-5 py-3.5 hover:bg-zinc-800/25 transition space-y-2.5 cursor-pointer"
              >
                <div class="flex items-start justify-between gap-3">
                  <div class="min-w-0">
                    <div class="flex items-center gap-2">
                      <RouterLink
                        :to="{ name: 'person', params: { tmdbId: g.person_id } }"
                        @click.stop
                        class="font-medium text-sm text-zinc-100 hover:text-amber-300 hover:underline underline-offset-2 transition"
                      >
                        {{ g.person_name }}
                      </RouterLink>
                      <span class="text-[10px] font-medium px-1.5 py-0.5 rounded-md bg-zinc-800 text-zinc-400">
                        {{ formatFeatureType(g.role) }}
                      </span>
                    </div>
                    <div class="text-xs text-zinc-400 mt-1">
                      Next up:
                      <span class="text-zinc-100 font-medium">{{ g.missing_title }}</span>
                      <span v-if="g.missing_year" class="text-zinc-500 tabular-nums"> ({{ g.missing_year }})</span>
                      <span v-if="g.missing_score !== null" class="text-emerald-300 tabular-nums ml-1.5">
                        {{ formatScore100(g.missing_score) }}/100
                      </span>
                    </div>
                  </div>

                  <div class="flex items-center gap-1.5 shrink-0" @click.stop>
                    <button
                      type="button"
                      @click="router.push({ name: 'thread', params: { imdbId: g.missing_imdb_id } })"
                      class="text-xs px-2.5 py-1 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/80 transition cursor-pointer"
                    >
                      Threads
                    </button>
                    <button
                      v-if="!g.missing_in_library"
                      type="button"
                      :disabled="isGrabbing(g.missing_imdb_id) || isGrabbed(g.missing_imdb_id)"
                      @click="
                        grab(
                          {
                            imdb_id: g.missing_imdb_id,
                            tmdb_id: g.missing_tmdb_id,
                            title: g.missing_title,
                            year: g.missing_year,
                          },
                          refreshAfterGrab,
                        )
                      "
                      class="text-xs px-3 py-1 rounded-full bg-zinc-100 hover:opacity-90 text-zinc-950 font-medium cursor-pointer disabled:opacity-50"
                    >
                      {{ grabMessage(g.missing_imdb_id) || 'Grab' }}
                    </button>
                    <span
                      v-else
                      class="text-[11px] px-2.5 py-1 rounded-full bg-emerald-500/12 text-emerald-300 font-medium"
                    >
                      In Library
                    </span>
                  </div>
                </div>

                <!-- Clean progress track -->
                <div class="space-y-1">
                  <div class="flex items-center justify-between text-[11px] tabular-nums">
                    <span class="text-zinc-400">
                      {{ g.watched_count }} of {{ g.total_catalog_count }} watched
                    </span>
                    <span class="text-amber-300 font-medium">{{ g.completion_pct }}%</span>
                  </div>
                  <div class="h-1.5 rounded-full bg-zinc-800 overflow-hidden">
                    <div
                      class="h-full rounded-full bg-amber-400"
                      :style="{ width: `${Math.min(100, g.completion_pct)}%` }"
                    />
                  </div>
                </div>
              </div>

              <Transition name="drawer">
                <MovieAccordion
                  v-if="expandedImdbId === g.missing_imdb_id"
                  :imdb-id="g.missing_imdb_id"
                  :tmdb-id="g.missing_tmdb_id"
                  :composite-score="g.missing_score"
                  @open-modal="(id) => (detailImdbId = id)"
                  @pull-thread="(id) => router.push({ name: 'thread', params: { imdbId: id } })"
                />
              </Transition>
            </div>
          </div>
        </section>

        <section class="rounded-2xl cg-surface overflow-hidden">
          <div class="px-5 py-4 border-b border-zinc-800/60">
            <h2 class="text-sm font-semibold text-zinc-100">Era &amp; World Cinema Blindspots</h2>
            <p class="text-xs text-zinc-400 mt-0.5">
              Decades and national cinemas you&apos;ve barely explored yet, matched to your Taste Profile.
            </p>
          </div>

          <div v-if="report.blindspots.length === 0" class="text-xs text-zinc-500 py-10 text-center px-5">
            Sync IMDb catalog to surface era &amp; world cinema blindspots.
          </div>

          <div v-else class="divide-y divide-zinc-800/50">
            <div
              v-for="b in report.blindspots"
              :key="`${b.category}-${b.bucket}`"
              class="transition"
              :class="expandedImdbId === b.imdb_id ? 'bg-zinc-800/20' : ''"
            >
              <div
                role="button"
                tabindex="0"
                @click="toggleExpand(b.imdb_id)"
                class="px-5 py-3.5 hover:bg-zinc-800/25 transition flex items-center justify-between gap-3 cursor-pointer"
              >
                <div class="min-w-0 space-y-1">
                  <div class="flex flex-wrap items-center gap-1.5">
                    <span class="text-[10px] font-medium px-2 py-0.5 rounded-full bg-cyan-500/12 text-cyan-300 border border-cyan-500/25">
                      {{ b.bucket }}
                    </span>
                    <span class="text-[11px] text-zinc-500">{{ b.reason }}</span>
                  </div>
                  <div class="font-medium text-sm text-zinc-100">
                    {{ b.title }}
                    <span v-if="b.year" class="text-xs text-zinc-400 font-normal tabular-nums ml-1">
                      {{ b.year }}
                    </span>
                  </div>
                </div>

                <div class="flex items-center gap-2 shrink-0" @click.stop>
                  <span
                    v-if="b.composite_score !== null"
                    class="px-2 py-0.5 rounded-lg text-xs font-semibold tabular-nums"
                    :class="scoreTone(b.composite_score)"
                  >
                    {{ formatScore100(b.composite_score) }}
                  </span>
                  <button
                    type="button"
                    @click="router.push({ name: 'thread', params: { imdbId: b.imdb_id } })"
                    class="text-xs px-2.5 py-1 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/80 transition cursor-pointer"
                  >
                    Threads
                  </button>
                </div>
              </div>

              <Transition name="drawer">
                <MovieAccordion
                  v-if="expandedImdbId === b.imdb_id"
                  :imdb-id="b.imdb_id"
                  :tmdb-id="b.tmdb_id"
                  :composite-score="b.composite_score"
                  @open-modal="(id) => (detailImdbId = id)"
                  @pull-thread="(id) => router.push({ name: 'thread', params: { imdbId: id } })"
                />
              </Transition>
            </div>
          </div>
        </section>
      </div>
    </template>

    <MovieDetailModal
      :imdb-id="detailImdbId"
      @close="detailImdbId = null"
      @updated="refreshAfterGrab"
    />
  </div>
</template>
