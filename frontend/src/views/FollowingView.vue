<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue';
import { useRouter } from 'vue-router';
import {
  createAutoPullRule,
  deleteAutoPullRule,
  fetchAutoPullRules,
  fetchFollowingFeed,
  formatLibraryStatus,
  formatScore100,
  formatTenTo100,
  isAbortError,
  loadStorage,
  parseFiniteNumber,
  runAutoPull,
  saveStorage,
  type AutoPullRuleRow,
  type AutoPullRunResult,
  type FollowingResponse,
} from '../api/client';
import JellyfinCollectionButton from '../components/JellyfinCollectionButton.vue';
import LibraryActionButton from '../components/LibraryActionButton.vue';
import ModalDialog from '../components/ModalDialog.vue';
import MovieAccordion from '../components/MovieAccordion.vue';
import MovieDetailModal from '../components/MovieDetailModal.vue';
import MoviePoster from '../components/MoviePoster.vue';
import TransferBadges from '../components/TransferBadges.vue';
import { useMovieGrab } from '../composables/useMovieGrab';

const FOLLOWING_STATE_KEY = 'cinegraph.following.state.v1';

const router = useRouter();
const { grab, isGrabbing, isGrabbed, grabMessage } = useMovieGrab();
const detailImdbId = ref<string | null>(null);
const expandedImdbId = ref<string | null>(null);

const feed = ref<FollowingResponse | null>(null);
const rules = ref<AutoPullRuleRow[]>([]);
const autoPullResult = ref<AutoPullRunResult | null>(null);
const loading = ref(false);
const savingRule = ref(false);
const deletingRuleId = ref<number | null>(null);
const runningAutoPull = ref(false);
const showRulesSection = ref(false);
const errorMsg = ref<string | null>(null);

interface SavedFollowingState {
  minCriticScore?: number;
  minMatchedCritics?: number;
  minImdbScore?: number | string;
  notInLibrary?: boolean;
  inLibrary?: boolean;
  unwatched?: boolean;
  sort?: 'predicted' | 'critics' | 'year_desc' | 'year_asc';
  viewMode?: 'list' | 'grid';
}

const saved = loadStorage<SavedFollowingState>(FOLLOWING_STATE_KEY, {});

const viewMode = ref<'list' | 'grid'>(saved.viewMode === 'grid' ? 'grid' : 'list');
const searchQuery = ref('');

const filters = reactive({
  minCriticScore: (saved.minCriticScore ?? 80) as number | string,
  minMatchedCritics: (saved.minMatchedCritics ?? 1) as number,
  minImdbScore: (saved.minImdbScore ?? '') as number | string,
  notInLibrary: saved.notInLibrary ?? false,
  inLibrary: saved.inLibrary ?? false,
  unwatched: saved.unwatched ?? true,
  sort: (saved.sort ?? 'predicted') as 'predicted' | 'critics' | 'year_desc' | 'year_asc',
});

watch([filters, viewMode], () => {
  saveStorage(FOLLOWING_STATE_KEY, {
    minCriticScore: parseFiniteNumber(filters.minCriticScore) ?? 80,
    minMatchedCritics: filters.minMatchedCritics,
    minImdbScore: filters.minImdbScore,
    notInLibrary: filters.notInLibrary,
    inLibrary: filters.inLibrary,
    unwatched: filters.unwatched,
    sort: filters.sort,
    viewMode: viewMode.value,
  });
});

const newRule = reactive({
  name: 'Matched Critics 82+ Unowned',
  min_predicted_score: 82 as number | string,
  min_matched_critics: 2 as number | string,
  min_critic_score: 80 as number | string,
  min_year: '' as number | string,
  only_not_in_library: true,
  max_grabs_per_run: 5 as number | string,
});

let feedController: AbortController | null = null;

function toggleExpand(imdbId: string) {
  expandedImdbId.value = expandedImdbId.value === imdbId ? null : imdbId;
}

function toggleLibraryFilter(mode: 'notInLibrary' | 'inLibrary' | 'unwatched') {
  const prevNotInLibrary = filters.notInLibrary;
  filters[mode] = !filters[mode];
  if (mode === 'notInLibrary' && filters.notInLibrary) filters.inLibrary = false;
  if (mode === 'inLibrary' && filters.inLibrary) filters.notInLibrary = false;
  if (mode === 'notInLibrary' || mode === 'unwatched' || prevNotInLibrary !== filters.notInLibrary) {
    void loadFeed();
  }
}

const visibleItems = computed(() => {
  const items = feed.value?.items ?? [];
  const q = searchQuery.value.trim().toLowerCase();
  const minImdb = parseFiniteNumber(filters.minImdbScore);
  const filtered = items.filter((item) => {
    if (filters.inLibrary && !item.library.in_arr && !item.library.jellyfin_id) {
      return false;
    }
    if (item.matched_critic_count < filters.minMatchedCritics) {
      return false;
    }
    if (minImdb !== null && minImdb > 0) {
      if (item.imdb_rating === null || item.imdb_rating * 10 < minImdb) {
        return false;
      }
    }
    if (q) {
      const hay = [
        item.title,
        ...item.genres,
        ...item.endorsements.map((e) => e.critic_name),
      ]
        .join(' ')
        .toLowerCase();
      if (!hay.includes(q)) return false;
    }
    return true;
  });

  const sorted = [...filtered];
  if (filters.sort === 'critics') {
    sorted.sort(
      (a, b) => b.matched_critic_count - a.matched_critic_count || b.predicted_score - a.predicted_score,
    );
  } else if (filters.sort === 'year_desc') {
    sorted.sort((a, b) => (b.year ?? 0) - (a.year ?? 0) || b.predicted_score - a.predicted_score);
  } else if (filters.sort === 'year_asc') {
    sorted.sort((a, b) => (a.year ?? 9999) - (b.year ?? 9999) || b.predicted_score - a.predicted_score);
  } else {
    sorted.sort((a, b) => b.predicted_score - a.predicted_score);
  }
  return sorted;
});

function scoreTone(score: number): string {
  if (score >= 82) return 'bg-emerald-500/12 text-emerald-300 ring-1 ring-inset ring-emerald-500/25';
  if (score >= 74) return 'bg-amber-500/12 text-amber-300 ring-1 ring-inset ring-amber-500/25';
  return 'bg-zinc-800/70 text-zinc-300 ring-1 ring-inset ring-zinc-700/50';
}

async function loadFeed() {
  feedController?.abort();
  const controller = new AbortController();
  feedController = controller;
  loading.value = true;
  errorMsg.value = null;
  try {
    const minScore = parseFiniteNumber(filters.minCriticScore) ?? 80;
    const [f, r] = await Promise.all([
      fetchFollowingFeed(
        {
          min_critic_score: minScore,
          not_in_library: filters.notInLibrary,
          unwatched: filters.unwatched,
        },
        controller.signal,
      ),
      fetchAutoPullRules(),
    ]);
    if (feedController !== controller) return;
    feed.value = f;
    rules.value = r;
  } catch (err) {
    if (isAbortError(err)) return;
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    if (feedController === controller) {
      loading.value = false;
    }
  }
}

async function addRule() {
  if (savingRule.value) return;
  const name = newRule.name.trim();
  if (!name) {
    errorMsg.value = 'Rule name is required';
    return;
  }
  const minPred = parseFiniteNumber(newRule.min_predicted_score);
  const minCritics = parseFiniteNumber(newRule.min_matched_critics);
  const minCritScore = parseFiniteNumber(newRule.min_critic_score);
  const maxGrabs = parseFiniteNumber(newRule.max_grabs_per_run);
  const minYear = parseFiniteNumber(newRule.min_year);
  if (minPred === null || minCritics === null || minCritScore === null || maxGrabs === null) {
    errorMsg.value = 'Please enter valid numbers for rule thresholds';
    return;
  }

  savingRule.value = true;
  errorMsg.value = null;
  try {
    await createAutoPullRule({
      name,
      enabled: true,
      rule: {
        min_predicted_score: minPred,
        min_matched_critics: Math.max(1, Math.round(minCritics)),
        min_critic_score: minCritScore,
        min_year: minYear !== null ? Math.round(minYear) : null,
        genres: [],
        only_not_in_library: newRule.only_not_in_library,
        max_grabs_per_run: Math.max(1, Math.min(50, Math.round(maxGrabs))),
      },
    });
    await loadFeed();
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    savingRule.value = false;
  }
}

async function removeRule(id: number) {
  if (deletingRuleId.value !== null) return;
  deletingRuleId.value = id;
  errorMsg.value = null;
  try {
    await deleteAutoPullRule(id);
    await loadFeed();
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    deletingRuleId.value = null;
  }
}

const autoPullConfirmOpen = ref(false);
const autoPullConfirmPreview = ref<AutoPullRunResult | null>(null);

async function openAutoPullConfirm() {
  if (runningAutoPull.value) return;
  runningAutoPull.value = true;
  errorMsg.value = null;
  try {
    autoPullConfirmPreview.value = await runAutoPull(true);
    autoPullConfirmOpen.value = true;
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    runningAutoPull.value = false;
  }
}

async function confirmLiveAutoPull() {
  autoPullConfirmOpen.value = false;
  await triggerAutoPull(false);
}

async function triggerAutoPull(dryRun: boolean) {
  if (runningAutoPull.value) return;
  runningAutoPull.value = true;
  errorMsg.value = null;
  try {
    autoPullResult.value = await runAutoPull(dryRun);
    if (!dryRun) await loadFeed();
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    runningAutoPull.value = false;
  }
}

onMounted(() => {
  void loadFeed();
});

onUnmounted(() => {
  feedController?.abort();
});
</script>

<template>
  <div class="space-y-5">
    <!-- Clean Header -->
    <div class="flex flex-col sm:flex-row sm:items-end justify-between gap-4">
      <div>
        <h1 class="text-2xl font-semibold tracking-tight text-zinc-100">Following</h1>
        <div class="mt-1 flex flex-wrap items-center gap-x-2.5 gap-y-0.5 text-xs text-zinc-400 tabular-nums">
          <span>
            <strong class="text-emerald-300 font-medium">{{ feed?.matched_critics_count ?? 0 }}</strong>
            active {{ (feed?.matched_critics_count ?? 0) === 1 ? 'critic' : 'critics' }}
          </span>
          <span class="text-zinc-600">·</span>
          <span>
            <strong class="text-zinc-200 font-medium">{{ visibleItems.length }}</strong>
            {{ visibleItems.length === 1 ? 'pick' : 'picks' }}
          </span>
          <span v-if="rules.length > 0" class="text-zinc-600">·</span>
          <span v-if="rules.length > 0">
            <strong class="text-amber-300 font-medium">{{ rules.length }}</strong> auto-pull {{ rules.length === 1 ? 'rule' : 'rules' }}
          </span>
        </div>
      </div>

      <div class="flex flex-wrap items-center gap-2 self-start sm:self-auto">
        <JellyfinCollectionButton
          source-kind="following"
          source-key="following"
          collection-name="CineGraph Following"
        />
        <button
          type="button"
          @click="showRulesSection = !showRulesSection"
          class="h-8 px-3.5 inline-flex items-center gap-1.5 rounded-full text-xs font-medium border transition cursor-pointer"
          :class="
            showRulesSection
              ? 'border-amber-500/40 bg-amber-500/10 text-amber-300'
              : 'border-zinc-800 bg-zinc-900/90 text-zinc-200 hover:bg-zinc-800'
          "
        >
          <span>Auto-Pull Rules</span>
          <span v-if="rules.length > 0" class="text-[10px] text-zinc-400 tabular-nums">({{ rules.length }})</span>
        </button>
      </div>
    </div>

    <!-- Homepage-Grade Compact Toolbar (exact h-9 controls) -->
    <div class="flex flex-col lg:flex-row lg:items-center gap-2">
      <div class="relative flex-1 min-w-0">
        <svg
          class="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 w-4 h-4 text-zinc-500"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          stroke-width="2"
          aria-hidden="true"
        >
          <circle cx="11" cy="11" r="7" />
          <path d="m20 20-3.5-3.5" stroke-linecap="round" />
        </svg>
        <input
          v-model="searchQuery"
          type="search"
          aria-label="Filter following picks"
          placeholder="Filter picks by title, genre, or critic…"
          class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-900/90 pl-9 pr-3 text-xs text-zinc-100 placeholder-zinc-500 focus:border-zinc-600 transition"
        />
      </div>

      <div class="flex flex-wrap items-center gap-2 min-w-0">
        <div class="h-9 flex sm:inline-flex items-center rounded-xl p-0.5 cg-segment text-xs max-w-full overflow-x-auto cg-scroll-strip">
          <button
            type="button"
            :aria-pressed="filters.notInLibrary"
            @click="toggleLibraryFilter('notInLibrary')"
            class="h-full px-2.5 inline-flex items-center rounded-[10px] font-medium transition cursor-pointer whitespace-nowrap"
            :class="filters.notInLibrary ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-400 hover:text-zinc-200'"
          >
            Not in Library
          </button>
          <button
            type="button"
            :aria-pressed="filters.inLibrary"
            @click="toggleLibraryFilter('inLibrary')"
            class="h-full px-2.5 inline-flex items-center rounded-[10px] font-medium transition cursor-pointer whitespace-nowrap"
            :class="filters.inLibrary ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-400 hover:text-zinc-200'"
          >
            In Library
          </button>
          <button
            type="button"
            :aria-pressed="filters.unwatched"
            @click="toggleLibraryFilter('unwatched')"
            class="h-full px-2.5 inline-flex items-center rounded-[10px] font-medium transition cursor-pointer whitespace-nowrap"
            :class="filters.unwatched ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-400 hover:text-zinc-200'"
          >
            Unwatched
          </button>
        </div>

        <div
          role="group"
          aria-label="Minimum matched critics"
          class="h-9 inline-flex items-center rounded-xl p-0.5 cg-segment text-xs"
        >
          <button
            v-for="n in [1, 2, 3]"
            :key="n"
            type="button"
            :aria-pressed="filters.minMatchedCritics === n"
            @click="filters.minMatchedCritics = n"
            class="h-full px-2.5 inline-flex items-center rounded-[10px] font-medium transition cursor-pointer whitespace-nowrap tabular-nums"
            :class="filters.minMatchedCritics === n ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-400 hover:text-zinc-200'"
            :title="`Require at least ${n} matched critic(s)`"
          >
            {{ n }}+ {{ n === 1 ? 'critic' : 'critics' }}
          </button>
        </div>

        <label class="h-9 inline-flex items-center gap-1.5 rounded-xl border border-zinc-800 bg-zinc-900/90 px-3 text-xs text-zinc-400">
          <span>Critic ≥</span>
          <input
            id="following-min-critic"
            v-model.number="filters.minCriticScore"
            type="number"
            min="50"
            max="100"
            @change="loadFeed"
            class="w-9 bg-transparent text-xs font-medium text-zinc-100 tabular-nums focus:outline-none"
          />
        </label>

        <label class="h-9 inline-flex items-center gap-1.5 rounded-xl border border-zinc-800 bg-zinc-900/90 px-3 text-xs text-zinc-400">
          <span>IMDb ≥</span>
          <input
            id="following-min-imdb"
            v-model="filters.minImdbScore"
            type="number"
            min="0"
            max="100"
            placeholder="Any"
            class="w-10 bg-transparent text-xs font-medium text-zinc-100 placeholder-zinc-600 tabular-nums focus:outline-none"
          />
        </label>

        <select
          v-model="filters.sort"
          aria-label="Sort picks"
          class="h-9 rounded-xl border border-zinc-800 bg-zinc-900/90 pl-3 text-xs font-medium text-zinc-200 focus:border-zinc-600 cursor-pointer"
        >
          <option value="predicted">Best Match</option>
          <option value="critics">Most Critics</option>
          <option value="year_desc">Newest</option>
          <option value="year_asc">Oldest</option>
        </select>

        <!-- List / Grid Toggle -->
        <div
          role="group"
          aria-label="Display layout"
          class="h-9 inline-flex items-center rounded-xl p-0.5 cg-segment"
        >
          <button
            type="button"
            title="List view"
            aria-label="List view"
            :aria-pressed="viewMode === 'list'"
            @click="viewMode = 'list'"
            class="h-full px-2 inline-flex items-center justify-center rounded-[10px] transition cursor-pointer"
            :class="viewMode === 'list' ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-500 hover:text-zinc-300'"
          >
            <svg class="w-3.5 h-3.5" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6">
              <path d="M2.5 4h11M2.5 8h11M2.5 12h11" stroke-linecap="round" />
            </svg>
          </button>
          <button
            type="button"
            title="Poster grid view"
            aria-label="Poster grid view"
            :aria-pressed="viewMode === 'grid'"
            @click="viewMode = 'grid'"
            class="h-full px-2 inline-flex items-center justify-center rounded-[10px] transition cursor-pointer"
            :class="viewMode === 'grid' ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-500 hover:text-zinc-300'"
          >
            <svg class="w-3.5 h-3.5" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5">
              <rect x="2.2" y="2.2" width="4.6" height="4.6" rx="1" />
              <rect x="9.2" y="2.2" width="4.6" height="4.6" rx="1" />
              <rect x="2.2" y="9.2" width="4.6" height="4.6" rx="1" />
              <rect x="9.2" y="9.2" width="4.6" height="4.6" rx="1" />
            </svg>
          </button>
        </div>
      </div>
    </div>

    <!-- Collapsible Auto-Pull Rules Drawer -->
    <Transition name="drawer">
      <section v-if="showRulesSection" class="rounded-2xl cg-surface p-5 space-y-4">
        <div class="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h2 class="text-sm font-semibold text-zinc-100">Auto-Pull Rules</h2>
            <p class="text-xs text-zinc-400 mt-0.5">
              Automatically queue high-confidence picks from your matched critics into Radarr or Scryer.
            </p>
          </div>
          <div class="flex items-center gap-2">
            <button
              type="button"
              :disabled="runningAutoPull"
              @click="triggerAutoPull(true)"
              class="h-8 px-3 rounded-full text-xs font-medium bg-zinc-900 hover:bg-zinc-800 border border-zinc-800 text-zinc-200 cursor-pointer disabled:opacity-50"
            >
              {{ runningAutoPull ? 'Running…' : 'Dry Run Preview' }}
            </button>
            <button
              type="button"
              :disabled="runningAutoPull"
              @click="openAutoPullConfirm"
              class="h-8 px-3.5 rounded-full text-xs font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 cursor-pointer disabled:opacity-50"
            >
              {{ runningAutoPull ? 'Running…' : 'Run Auto-Pull…' }}
            </button>
          </div>
        </div>

        <div class="grid grid-cols-1 sm:grid-cols-7 gap-2.5 text-xs items-end">
          <div class="sm:col-span-2">
            <label for="rule-name" class="block text-[11px] text-zinc-400 mb-1">Rule Name</label>
            <input id="rule-name" v-model="newRule.name" type="text" class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100" />
          </div>
          <div>
            <label for="rule-min-pred" class="block text-[11px] text-zinc-400 mb-1">Min Match</label>
            <input id="rule-min-pred" v-model.number="newRule.min_predicted_score" type="number" min="0" max="100" class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 tabular-nums" />
          </div>
          <div>
            <label for="rule-min-critics" class="block text-[11px] text-zinc-400 mb-1">Min Critics</label>
            <input id="rule-min-critics" v-model.number="newRule.min_matched_critics" type="number" min="1" class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 tabular-nums" />
          </div>
          <div>
            <label for="rule-min-year" class="block text-[11px] text-zinc-400 mb-1">Min Year</label>
            <input id="rule-min-year" v-model="newRule.min_year" type="number" placeholder="Any" class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 placeholder-zinc-600 tabular-nums" />
          </div>
          <div>
            <label for="rule-max-grabs" class="block text-[11px] text-zinc-400 mb-1">Max Grabs</label>
            <input id="rule-max-grabs" v-model.number="newRule.max_grabs_per_run" type="number" min="1" max="50" class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 tabular-nums" />
          </div>
          <button
            type="button"
            :disabled="savingRule"
            @click="addRule"
            class="h-9 px-3 rounded-xl bg-zinc-800 hover:bg-zinc-700 border border-zinc-700 text-zinc-100 font-medium cursor-pointer disabled:opacity-50"
          >
            {{ savingRule ? 'Adding…' : '+ Add Rule' }}
          </button>
        </div>

        <div v-if="rules.length > 0" class="space-y-2">
          <div
            v-for="r in rules"
            :key="r.id"
            class="rounded-xl border border-zinc-800/80 bg-zinc-950/60 px-3.5 py-2.5 flex items-center justify-between gap-3 text-xs"
          >
            <div class="tabular-nums">
              <span class="font-medium text-zinc-100">{{ r.name }}</span>
              <span class="text-zinc-500 ml-2">
                Match ≥ {{ r.rule.min_predicted_score }}/100 · ≥{{ r.rule.min_matched_critics }} critics (≥{{ r.rule.min_critic_score }})<template v-if="r.rule.min_year"> · {{ r.rule.min_year }}+</template> · max {{ r.rule.max_grabs_per_run }}
              </span>
            </div>
            <button
              type="button"
              :disabled="deletingRuleId === r.id"
              @click="removeRule(r.id)"
              class="text-rose-400 hover:text-rose-300 cursor-pointer disabled:opacity-40"
            >
              {{ deletingRuleId === r.id ? 'Removing…' : 'Remove' }}
            </button>
          </div>
        </div>

        <div
          v-if="autoPullResult"
          class="rounded-xl border border-zinc-800 bg-zinc-950 p-3.5 text-xs space-y-2 tabular-nums"
        >
          <div class="font-medium text-zinc-200">
            {{ autoPullResult.dry_run ? 'Dry Run Preview' : 'Auto-Pull Execution' }} —
            {{ autoPullResult.matched_candidates.length }} candidate(s), {{ autoPullResult.grabbed }} grabbed
          </div>
          <div
            v-if="autoPullResult.errors.length > 0"
            class="rounded-lg border border-rose-500/40 bg-rose-500/10 p-2.5 space-y-1 text-rose-200"
          >
            <div class="font-semibold">Errors ({{ autoPullResult.errors.length }}):</div>
            <div v-for="(err, idx) in autoPullResult.errors" :key="idx" class="text-[11px]">
              {{ err }}
            </div>
          </div>
          <div
            v-for="c in autoPullResult.matched_candidates"
            :key="`${c.rule_name}-${c.imdb_id}`"
            class="text-zinc-400"
          >
            [{{ c.rule_name }}] {{ c.title }} ({{ c.year || '?' }}) — Match {{ formatScore100(c.predicted_score) }}/100
            <span v-if="c.grabbed" class="text-emerald-400 ml-1">Grabbed</span>
          </div>
        </div>
      </section>
    </Transition>

    <div
      v-if="errorMsg"
      class="rounded-xl border border-rose-500/40 bg-rose-500/10 px-4 py-3 text-xs text-rose-200"
    >
      {{ errorMsg }}
    </div>

    <!-- Empty State -->
    <section
      v-if="!loading && visibleItems.length === 0"
      class="rounded-2xl cg-surface p-12 text-center space-y-2 text-sm text-zinc-400"
    >
      <p class="text-zinc-200 font-medium">
        {{ (feed?.items.length ?? 0) === 0 ? 'No Following picks yet' : 'No picks match your filter' }}
      </p>
      <p class="text-xs text-zinc-500 max-w-md mx-auto">
        {{
          (feed?.items.length ?? 0) === 0
            ? 'Rate a few films in Calibrate so CineGraph can match your closest critics and predict scores for you.'
            : 'Try clearing the search query or relaxing the library and score filters.'
        }}
      </p>
    </section>

    <!-- POSTER GRID VIEW -->
    <section
      v-else-if="viewMode === 'grid'"
      class="grid grid-cols-2 sm:grid-cols-3 md:grid-cols-4 lg:grid-cols-5 gap-4"
    >
      <article v-for="item in visibleItems" :key="item.imdb_id" class="group flex flex-col">
        <div class="relative aspect-[2/3] w-full rounded-2xl overflow-hidden bg-zinc-900 border border-zinc-800/80 shadow-sm transition duration-200 group-hover:border-zinc-700 group-hover:shadow-lg">
          <button
            type="button"
            @click="detailImdbId = item.imdb_id"
            :aria-label="`Open details for ${item.title}`"
            class="block h-full w-full cursor-pointer text-left"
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

          <div class="pointer-events-none absolute inset-x-0 top-0 h-14 bg-gradient-to-b from-black/50 via-black/15 to-transparent" />
          <div class="pointer-events-none absolute inset-x-2.5 top-2.5 flex items-center justify-between gap-2">
            <span
              class="px-2 py-0.5 rounded-full text-xs font-semibold tabular-nums cg-poster-pill cg-scrim-emerald"
              :title="`Predicted match ${formatScore100(item.predicted_score)}/100 from ${item.matched_critic_count} matched ${item.matched_critic_count === 1 ? 'critic' : 'critics'}`"
            >
              {{ formatScore100(item.predicted_score) }} · {{ item.matched_critic_count }}c
            </span>
            <span
              v-if="item.cult_classic_alert"
              class="px-2 py-0.5 rounded-full text-xs font-medium backdrop-blur-md bg-fuchsia-600/90 text-white shadow-sm"
            >
              Cult Pick
            </span>
            <span
              v-else-if="formatLibraryStatus(item.library).shortLabel"
              class="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-xs font-medium cg-poster-pill cg-scrim-ink"
            >
              <span class="h-1.5 w-1.5 rounded-full" :class="formatLibraryStatus(item.library).dotCls" />
              {{ formatLibraryStatus(item.library).shortLabel }}
            </span>
          </div>

          <div class="absolute inset-x-0 bottom-0 p-2.5 pt-8 bg-gradient-to-t from-black/90 via-black/60 to-transparent flex items-center justify-between gap-1.5 opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 transition">
            <button
              type="button"
              @click="router.push({ name: 'thread', params: { imdbId: item.imdb_id } })"
              class="px-2.5 py-1 rounded-full text-[11px] font-medium bg-white/15 hover:bg-white/25 text-white backdrop-blur-md transition cursor-pointer"
            >
              Threads
            </button>
            <LibraryActionButton
              :library="item.library"
              :grabbing="isGrabbing(item.imdb_id)"
              :grabbed="isGrabbed(item.imdb_id)"
              :feedback="grabMessage(item.imdb_id)"
              play-label="Play"
              @grab="grab(item, () => loadFeed())"
            />
          </div>
        </div>

        <div class="pt-2 px-0.5 space-y-0.5">
          <button
            type="button"
            @click="detailImdbId = item.imdb_id"
            class="block w-full text-left text-[13px] font-medium text-zinc-100 hover:text-amber-300 truncate transition cursor-pointer"
          >
            {{ item.title }}
          </button>
          <div class="flex items-center justify-between text-[11px] text-zinc-500 tabular-nums">
            <span class="truncate">{{ item.year || '—' }} · {{ item.matched_critic_count }} {{ item.matched_critic_count === 1 ? 'critic' : 'critics' }}</span>
            <span v-if="item.imdb_rating !== null" class="shrink-0 ml-2 text-zinc-400">
              IMDb {{ formatTenTo100(item.imdb_rating) }}
            </span>
          </div>
        </div>
      </article>
    </section>

    <!-- LIST VIEW (with inline Accordion Expansion) -->
    <section v-else class="rounded-2xl cg-surface overflow-hidden divide-y divide-zinc-800/50">
      <div
        v-for="item in visibleItems"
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
          class="px-4 py-3 hover:bg-zinc-800/30 transition flex flex-col md:flex-row md:items-center justify-between gap-3 cursor-pointer"
        >
          <div class="flex items-center gap-3.5 min-w-0">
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

            <div class="shrink-0 flex flex-col items-center gap-0.5">
              <div
                class="w-11 h-8 rounded-lg flex items-center justify-center text-[13px] font-semibold tabular-nums"
                :class="scoreTone(item.predicted_score)"
                :title="`Predicted match ${formatScore100(item.predicted_score)}/100 from ${item.matched_critic_count} matched critic(s)`"
              >
                {{ formatScore100(item.predicted_score) }}
              </div>
              <span class="text-[10px] text-zinc-500 tabular-nums leading-none">
                {{ item.matched_critic_count }} {{ item.matched_critic_count === 1 ? 'critic' : 'critics' }}
              </span>
            </div>

            <div class="min-w-0 flex-1 space-y-1">
              <div class="flex flex-wrap items-center gap-2">
                <span class="text-[15px] font-medium text-zinc-100 truncate">
                  {{ item.title }}
                </span>
                <span v-if="item.year" class="text-xs text-zinc-400 tabular-nums">{{ item.year }}</span>
                <span
                  v-if="item.cult_classic_alert"
                  class="text-[10px] px-2 py-0.5 rounded-full bg-fuchsia-500/15 text-fuchsia-300 border border-fuchsia-500/30 font-medium"
                  title="Loved by your top matched critic and panned by an opposite-taste critic"
                >
                  Cult Pick
                </span>
                <TransferBadges v-if="item.transfer" :summary="item.transfer" :library="item.library" :max-badges="2" class="hidden sm:inline-flex" />
              </div>
              <div class="flex flex-wrap items-center gap-1.5">
                <span
                  v-for="e in item.endorsements.slice(0, 3)"
                  :key="e.critic_id"
                  class="text-[11px] px-2 py-0.5 rounded-full bg-zinc-800/80 text-zinc-300 tabular-nums"
                >
                  {{ e.critic_name }} <strong class="text-amber-300 font-medium ml-0.5">{{ formatScore100(e.score_0_100) }}</strong>
                </span>
                <span
                  v-for="pan in item.anti_critic_pans.slice(0, 1)"
                  :key="pan.critic_id"
                  class="text-[11px] px-2 py-0.5 rounded-full bg-rose-500/12 text-rose-300 border border-rose-500/25 tabular-nums"
                >
                  Opposite: {{ pan.critic_name }} {{ formatScore100(pan.score_0_100) }}
                </span>
              </div>
            </div>
          </div>

          <div class="flex items-center gap-3.5 shrink-0 pl-12 md:pl-0" @click.stop>
            <div class="hidden sm:flex items-center gap-2.5 text-xs tabular-nums text-zinc-400">
              <span v-if="item.imdb_rating !== null">
                <span class="text-zinc-500">IMDb</span>
                <strong class="text-zinc-200 font-medium ml-1">{{ formatTenTo100(item.imdb_rating) }}</strong>
              </span>
              <span
                v-if="formatLibraryStatus(item.library).shortLabel"
                class="inline-flex items-center gap-1.5"
                :class="formatLibraryStatus(item.library).textCls"
              >
                <span class="h-1.5 w-1.5 rounded-full" :class="formatLibraryStatus(item.library).dotCls" />
                <span>{{ formatLibraryStatus(item.library).shortLabel }}</span>
              </span>
            </div>

            <div class="flex items-center gap-1.5">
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
                @grab="grab(item, () => loadFeed())"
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
        </div>

        <Transition name="drawer">
          <MovieAccordion
            v-if="expandedImdbId === item.imdb_id"
            :imdb-id="item.imdb_id"
            :tmdb-id="item.tmdb_id"
            :imdb-rating="item.imdb_rating"
            @open-modal="(id) => (detailImdbId = id)"
            @pull-thread="(id) => router.push({ name: 'thread', params: { imdbId: id } })"
          />
        </Transition>
      </div>
    </section>

    <ModalDialog
      :open="autoPullConfirmOpen"
      title="Confirm Auto-Pull Grabs"
      subtitle="Review every film matched by your enabled Auto-Pull rules before adding to Radarr/Scryer."
      :busy="runningAutoPull"
      @close="autoPullConfirmOpen = false"
    >
      <div v-if="autoPullConfirmPreview" class="space-y-3 text-xs">
        <p class="text-zinc-300">
          Matched
          <strong>{{ autoPullConfirmPreview.matched_candidates.length }}</strong>
          {{ autoPullConfirmPreview.matched_candidates.length === 1 ? 'film' : 'films' }} across your enabled rules.
        </p>
        <div
          v-if="autoPullConfirmPreview.matched_candidates.length > 0"
          class="max-h-60 overflow-y-auto divide-y divide-zinc-800/70 rounded-xl border border-zinc-800 bg-zinc-900/50"
        >
          <div
            v-for="act in autoPullConfirmPreview.matched_candidates"
            :key="`${act.rule_name}-${act.imdb_id}`"
            class="px-3.5 py-2 flex items-center justify-between gap-2"
          >
            <div class="min-w-0">
              <div class="font-medium text-zinc-100 truncate">
                {{ act.title }} <span v-if="act.year" class="text-zinc-500 font-normal">({{ act.year }})</span>
              </div>
              <div class="text-xs text-zinc-400">Rule: {{ act.rule_name }}</div>
            </div>
            <span class="text-xs text-emerald-300 tabular-nums shrink-0">
              {{ formatScore100(act.predicted_score) }}/100
            </span>
          </div>
        </div>
        <p v-else class="text-zinc-400">
          No new films matched your active rules right now.
        </p>
      </div>
      <template #footer>
        <button
          type="button"
          @click="autoPullConfirmOpen = false"
          class="h-8 px-3.5 rounded-full border border-zinc-700 text-xs text-zinc-300 hover:bg-zinc-800 cursor-pointer"
        >
          Cancel
        </button>
        <button
          type="button"
          :disabled="runningAutoPull || !autoPullConfirmPreview || autoPullConfirmPreview.matched_candidates.length === 0"
          @click="confirmLiveAutoPull"
          class="h-8 px-4 rounded-full bg-zinc-100 hover:opacity-90 text-zinc-950 text-xs font-semibold cursor-pointer disabled:opacity-45"
        >
          Grab {{ autoPullConfirmPreview?.matched_candidates.length ?? 0 }}
          {{ (autoPullConfirmPreview?.matched_candidates.length ?? 0) === 1 ? 'Film' : 'Films' }}
        </button>
      </template>
    </ModalDialog>

    <MovieDetailModal
      :imdb-id="detailImdbId"
      @close="detailImdbId = null"
      @updated="loadFeed()"
    />
  </div>
</template>
