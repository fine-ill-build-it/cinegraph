<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed, defineAsyncComponent, inject, onMounted, onUnmounted, reactive, ref, watch } from 'vue';
import { useRouter } from 'vue-router';
import {
  browseMovies,
  createSavedView,
  deleteSavedView,
  fetchGenres,
  fetchStatus,
  fetchViews,
  formatDiscoveryDepth,
  formatLibraryStatus,
  formatRuntime,
  formatScore100,
  formatTenTo100,
  isAbortError,
  loadStorage,
  parseFiniteNumber,
  saveStorage,
  triggerImdbSync,
  triggerLibrarySync,
  type BrowseQueryParams,
  type BrowseResponse,
  type BuiltInSmartView,
  type DbStats,
  type MovieBrowseItem,
  type SavedViewRow,
} from '../api/client';
import LibraryActionButton from '../components/LibraryActionButton.vue';
import JellyfinCollectionButton from '../components/JellyfinCollectionButton.vue';
import TransferBadges from '../components/TransferBadges.vue';
import MoviePoster from '../components/MoviePoster.vue';
import { useMovieGrab } from '../composables/useMovieGrab';
import { LAST_COMPLETED_AT_KEY } from '../keys';

const BatchGrabModal = defineAsyncComponent(() => import('../components/BatchGrabModal.vue'));
const MovieAccordion = defineAsyncComponent(() => import('../components/MovieAccordion.vue'));
const MovieDetailModal = defineAsyncComponent(() => import('../components/MovieDetailModal.vue'));

const VIEW_MODE_KEY = 'cinegraph.discover.viewMode';
const DISCOVER_STATE_KEY = 'cinegraph.discover.state.v1';

const router = useRouter();
const lastCompletedAt = inject(LAST_COMPLETED_AT_KEY);
const { grab, isGrabbing, isGrabbed, grabMessage } = useMovieGrab();
const searchInputRef = ref<HTMLInputElement | null>(null);

const loading = ref(false);
const syncing = ref(false);
const savingView = ref(false);
const deletingViewId = ref<number | null>(null);
const errorMsg = ref<string | null>(null);
const showFiltersDrawer = ref(false);
const showAdvancedWeights = ref(false);
const detailImdbId = ref<string | null>(null);
const expandedImdbId = ref<string | null>(null);

function toggleExpand(imdbId: string) {
  expandedImdbId.value = expandedImdbId.value === imdbId ? null : imdbId;
}

function readInitialViewMode(): 'list' | 'grid' {
  try {
    return window.localStorage.getItem(VIEW_MODE_KEY) === 'grid' ? 'grid' : 'list';
  } catch {
    return 'list';
  }
}

const viewMode = ref<'list' | 'grid'>(readInitialViewMode());
function setViewMode(mode: 'list' | 'grid') {
  viewMode.value = mode;
  try {
    window.localStorage.setItem(VIEW_MODE_KEY, mode);
  } catch {
    // ignore storage errors
  }
}

const stats = ref<DbStats | null>(null);
const genres = ref<string[]>([]);
const builtInViews = ref<BuiltInSmartView[]>([]);
const savedViews = ref<SavedViewRow[]>([]);
const activeViewKey = ref<string | null>(null);
const showSaveForm = ref(false);
const newViewName = ref('');
const response = ref<BrowseResponse | null>(null);
const batchGrabOpen = ref(false);

const activeViewCollection = computed<{ key: string; name: string } | null>(() => {
  const k = activeViewKey.value;
  if (!k) return null;
  if (k.startsWith('builtin:')) {
    const slug = k.slice('builtin:'.length);
    const v = builtInViews.value.find((b) => b.slug === slug);
    return v ? { key: k, name: `CineGraph: ${v.name}` } : null;
  }
  if (k.startsWith('saved:')) {
    const id = Number(k.slice('saved:'.length));
    const v = savedViews.value.find((s) => s.id === id);
    return v ? { key: k, name: `CineGraph: ${v.name}` } : null;
  }
  return null;
});

const visibleMissingBatchItems = computed(() =>
  displayedMovies.value
    .filter((m) => !m.library.has_file && !m.library.in_arr)
    .map((m) => ({
      imdb_id: m.imdb_id,
      tmdb_id: m.tmdb_id,
      title: m.title,
      year: m.year,
    })),
);

const DEFAULT_CATALOG_MIN_VOTES = 5000;
const minVotesAutoCleared = ref(false);
const minVotesTouchedByUser = ref(false);

function hasLibraryScopeFilter(): boolean {
  return (
    filters.inLibrary ||
    filters.missingNotDownloading ||
    filters.downloading ||
    filters.watched ||
    filters.unwatched
  );
}

const filters = reactive({
  q: '',
  genre: '',
  yearMin: '' as string | number,
  yearMax: '' as string | number,
  minVotes: DEFAULT_CATALOG_MIN_VOTES as number | string,
  maxVotes: '' as string | number,
  runtimeMin: '' as string | number,
  runtimeMax: '' as string | number,
  minScore: '' as string | number,
  minMetacritic: '' as string | number,
  minAudienceScore: '' as string | number,
  minAudienceMinusCritic: '' as string | number,
  maxPolarization: false,
  sort: 'composite',
  notInLibrary: false,
  inLibrary: false,
  missingNotDownloading: false,
  downloading: false,
  unwatched: false,
  watched: false,
  balance: 0.4,
  serendipity: 0.0,
  useCustomWeights: false,
  wImdb: 0.35,
  wTmdb: 0.15,
  wMc: 0.25,
  wRtC: 0.15,
  wRtA: 0.1,
  limit: 50,
  offset: 0,
});

type DiscoverPageMode = '20' | '60' | '100' | 'infinite';
const DISCOVER_INFINITE_CHUNK = 60;

const VALID_PAGE_MODES: ReadonlyArray<DiscoverPageMode> = ['20', '60', '100', 'infinite'];
function migrateDiscoverPageMode(raw: unknown): DiscoverPageMode {
  if (raw === '24' || raw === '25') return '20';
  if (raw === '48' || raw === '50') return '60';
  if (raw === '96') return '100';
  return typeof raw === 'string' && VALID_PAGE_MODES.includes(raw as DiscoverPageMode)
    ? (raw as DiscoverPageMode)
    : '60';
}
const savedState = loadStorage<{
  activeViewKey?: string | null;
  pageMode?: DiscoverPageMode;
  filters?: Partial<typeof filters>;
}>(DISCOVER_STATE_KEY, {});

const pageMode = ref<DiscoverPageMode>(migrateDiscoverPageMode(savedState.pageMode));
const isInfiniteMode = computed(() => pageMode.value === 'infinite');
const accumulatedMovies = ref<MovieBrowseItem[]>([]);
const loadingMore = ref(false);
const sentinelRef = ref<HTMLElement | null>(null);
let sentinelObserver: IntersectionObserver | null = null;

if (typeof savedState.activeViewKey === 'string') {
  activeViewKey.value = savedState.activeViewKey;
}
if (savedState.filters && typeof savedState.filters === 'object' && !Array.isArray(savedState.filters)) {
  const rec = savedState.filters as Record<string, unknown>;
  const target = filters as Record<string, unknown>;
  for (const key of Object.keys(target)) {
    if (key === 'offset' || key === 'limit') continue;
    const val = rec[key];
    if (val !== undefined && typeof val === typeof target[key]) {
      target[key] = val;
    }
  }
}
filters.offset = 0;
filters.limit = pageMode.value === 'infinite' ? DISCOVER_INFINITE_CHUNK : Number(pageMode.value);

let persistTimer: ReturnType<typeof setTimeout> | null = null;

function persistDiscoverState() {
  saveStorage(DISCOVER_STATE_KEY, {
    activeViewKey: activeViewKey.value,
    pageMode: pageMode.value,
    filters: {
      q: filters.q,
      genre: filters.genre,
      yearMin: filters.yearMin,
      yearMax: filters.yearMax,
      minVotes: filters.minVotes,
      maxVotes: filters.maxVotes,
      runtimeMin: filters.runtimeMin,
      runtimeMax: filters.runtimeMax,
      minScore: filters.minScore,
      minMetacritic: filters.minMetacritic,
      minAudienceScore: filters.minAudienceScore,
      minAudienceMinusCritic: filters.minAudienceMinusCritic,
      maxPolarization: filters.maxPolarization,
      sort: filters.sort,
      notInLibrary: filters.notInLibrary,
      inLibrary: filters.inLibrary,
      missingNotDownloading: filters.missingNotDownloading,
      downloading: filters.downloading,
      unwatched: filters.unwatched,
      watched: filters.watched,
      balance: filters.balance,
      serendipity: filters.serendipity,
      useCustomWeights: filters.useCustomWeights,
      wImdb: filters.wImdb,
      wTmdb: filters.wTmdb,
      wMc: filters.wMc,
      wRtC: filters.wRtC,
      wRtA: filters.wRtA,
    },
  });
}

function schedulePersistDiscoverState() {
  if (persistTimer) clearTimeout(persistTimer);
  persistTimer = setTimeout(() => {
    persistTimer = null;
    persistDiscoverState();
  }, 250);
}

watch([() => activeViewKey.value, pageMode, filters], () => {
  schedulePersistDiscoverState();
});

watch(pageMode, (next) => {
  filters.limit = next === 'infinite' ? DISCOVER_INFINITE_CHUNK : Number(next);
  filters.offset = 0;
  accumulatedMovies.value = [];
  void loadMovies(0, false);
});

let debounceTimer: ReturnType<typeof setTimeout> | null = null;
let moviesController: AbortController | null = null;

function clearDebounce() {
  if (debounceTimer) {
    clearTimeout(debounceTimer);
    debounceTimer = null;
  }
}

async function loadMeta() {
  try {
    const [statusRes, genreList, viewsRes] = await Promise.all([
      fetchStatus(),
      fetchGenres(),
      fetchViews(),
    ]);
    stats.value = statusRes.stats;
    genres.value = genreList;
    builtInViews.value = viewsRes.built_in;
    savedViews.value = viewsRes.saved;
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  }
}

function buildQueryParams(offsetOverride?: number): BrowseQueryParams {
  const trimmedQ = filters.q.trim();
  const parsedMinVotes = parseFiniteNumber(filters.minVotes);
  const effectiveMinVotes =
    trimmedQ.length > 0 && !minVotesTouchedByUser.value && parsedMinVotes === DEFAULT_CATALOG_MIN_VOTES
      ? null
      : parsedMinVotes;
  return {
    q: trimmedQ || undefined,
    genre: filters.genre || undefined,
    year_min: parseFiniteNumber(filters.yearMin),
    year_max: parseFiniteNumber(filters.yearMax),
    min_votes: effectiveMinVotes,
    max_votes: parseFiniteNumber(filters.maxVotes),
    runtime_min: parseFiniteNumber(filters.runtimeMin),
    runtime_max: parseFiniteNumber(filters.runtimeMax),
    min_score: parseFiniteNumber(filters.minScore),
    min_metacritic: parseFiniteNumber(filters.minMetacritic),
    min_audience_score: parseFiniteNumber(filters.minAudienceScore),
    min_audience_minus_critic: parseFiniteNumber(filters.minAudienceMinusCritic),
    max_polarization: filters.maxPolarization,
    not_in_library: filters.notInLibrary,
    in_library: filters.inLibrary,
    missing_not_downloading: filters.missingNotDownloading,
    downloading: filters.downloading,
    unwatched: filters.unwatched,
    watched: filters.watched,
    balance: filters.useCustomWeights ? null : filters.balance,
    serendipity: filters.serendipity > 0 ? filters.serendipity : null,
    w_imdb: filters.useCustomWeights ? filters.wImdb : null,
    w_tmdb: filters.useCustomWeights ? filters.wTmdb : null,
    w_mc: filters.useCustomWeights ? filters.wMc : null,
    w_rt_c: filters.useCustomWeights ? filters.wRtC : null,
    w_rt_a: filters.useCustomWeights ? filters.wRtA : null,
    sort: filters.sort,
    limit: filters.limit,
    offset: offsetOverride ?? filters.offset,
  };
}

interface FilterChip {
  key: string;
  label: string;
  clear: () => void;
}

const activeFilterChips = computed<FilterChip[]>(() => {
  const chips: FilterChip[] = [];
  if (filters.genre) {
    chips.push({
      key: 'genre',
      label: filters.genre,
      clear: () => {
        filters.genre = '';
        scheduleLoad(true);
      },
    });
  }
  const yMin = parseFiniteNumber(filters.yearMin);
  const yMax = parseFiniteNumber(filters.yearMax);
  if (yMin !== null || yMax !== null) {
    const label =
      yMin !== null && yMax !== null
        ? `${yMin}–${yMax}`
        : yMin !== null
          ? `From ${yMin}`
          : `Until ${yMax}`;
    chips.push({
      key: 'year',
      label,
      clear: () => {
        filters.yearMin = '';
        filters.yearMax = '';
        scheduleLoad(true);
      },
    });
  }
  if (parseFiniteNumber(filters.minScore) !== null) {
    chips.push({
      key: 'minScore',
      label: `Score ≥ ${filters.minScore}`,
      clear: () => {
        filters.minScore = '';
        scheduleLoad(true);
      },
    });
  }
  const minV = parseFiniteNumber(filters.minVotes);
  if (minV !== null && minV !== 5000) {
    chips.push({
      key: 'minVotes',
      label: `Votes ≥ ${minV.toLocaleString()}`,
      clear: () => {
        filters.minVotes = 5000;
        scheduleLoad(true);
      },
    });
  }
  if (parseFiniteNumber(filters.maxVotes) !== null) {
    chips.push({
      key: 'maxVotes',
      label: `Votes ≤ ${Number(filters.maxVotes).toLocaleString()}`,
      clear: () => {
        filters.maxVotes = '';
        scheduleLoad(true);
      },
    });
  }
  if (parseFiniteNumber(filters.runtimeMin) !== null) {
    chips.push({
      key: 'runtimeMin',
      label: `Runtime ≥ ${filters.runtimeMin}m`,
      clear: () => {
        filters.runtimeMin = '';
        scheduleLoad(true);
      },
    });
  }
  if (parseFiniteNumber(filters.runtimeMax) !== null) {
    chips.push({
      key: 'runtimeMax',
      label: `Runtime ≤ ${filters.runtimeMax}m`,
      clear: () => {
        filters.runtimeMax = '';
        scheduleLoad(true);
      },
    });
  }
  if (parseFiniteNumber(filters.minMetacritic) !== null) {
    chips.push({
      key: 'minMetacritic',
      label: `Metacritic ≥ ${filters.minMetacritic}`,
      clear: () => {
        filters.minMetacritic = '';
        scheduleLoad(true);
      },
    });
  }
  if (parseFiniteNumber(filters.minAudienceScore) !== null) {
    chips.push({
      key: 'minAudienceScore',
      label: `Audience ≥ ${filters.minAudienceScore}`,
      clear: () => {
        filters.minAudienceScore = '';
        scheduleLoad(true);
      },
    });
  }
  if (parseFiniteNumber(filters.minAudienceMinusCritic) !== null) {
    chips.push({
      key: 'minAudienceMinusCritic',
      label: `Crowd Favorites (+${filters.minAudienceMinusCritic})`,
      clear: () => {
        filters.minAudienceMinusCritic = '';
        scheduleLoad(true);
      },
    });
  }
  if (filters.maxPolarization) {
    chips.push({
      key: 'maxPolarization',
      label: 'Most Polarizing',
      clear: () => {
        filters.maxPolarization = false;
        scheduleLoad(true);
      },
    });
  }
  if (filters.downloading) {
    chips.push({
      key: 'downloading',
      label: 'Downloading',
      clear: () => {
        filters.downloading = false;
        scheduleLoad(true);
      },
    });
  }
  if (!filters.useCustomWeights && Math.abs(filters.balance - 0.4) > 0.01) {
    chips.push({
      key: 'balance',
      label: `${Math.round((1 - filters.balance) * 100)}% Audience / ${Math.round(filters.balance * 100)}% Critic`,
      clear: () => {
        filters.balance = 0.4;
        scheduleLoad(true);
      },
    });
  }
  if (filters.useCustomWeights) {
    chips.push({
      key: 'customWeights',
      label: 'Custom Source Weights',
      clear: () => {
        filters.useCustomWeights = false;
        scheduleLoad(true);
      },
    });
  }
  if (filters.serendipity > 0.01) {
    chips.push({
      key: 'serendipity',
      label: `Hidden Gems: ${formatDiscoveryDepth(filters.serendipity)}`,
      clear: () => {
        filters.serendipity = 0;
        scheduleLoad(true);
      },
    });
  }
  return chips;
});

const drawerFilterCount = computed(() => {
  let count = 0;
  if (!filters.useCustomWeights && Math.abs(filters.balance - 0.4) > 0.01) count += 1;
  if (filters.useCustomWeights) count += 1;
  if (filters.serendipity > 0.01) count += 1;
  return count;
});

const hasAnyActiveFilter = computed(
  () =>
    drawerFilterCount.value > 0 ||
    filters.q.trim().length > 0 ||
    filters.notInLibrary ||
    filters.inLibrary ||
    filters.missingNotDownloading ||
    filters.unwatched ||
    filters.watched ||
    filters.sort !== 'composite',
);

function applyViewPreset(key: string, preset: Partial<BrowseQueryParams>) {
  clearDebounce();
  activeViewKey.value = key;
  filters.q = preset.q ?? '';
  filters.genre = preset.genre ?? '';
  filters.yearMin = preset.year_min ?? '';
  filters.yearMax = preset.year_max ?? '';
  filters.minVotes = preset.min_votes ?? '';
  minVotesTouchedByUser.value = false;
  minVotesAutoCleared.value = false;
  filters.maxVotes = preset.max_votes ?? '';
  filters.runtimeMin = preset.runtime_min ?? '';
  filters.runtimeMax = preset.runtime_max ?? '';
  filters.minScore = preset.min_score ?? '';
  filters.minMetacritic = preset.min_metacritic ?? '';
  filters.minAudienceScore = preset.min_audience_score ?? '';
  filters.minAudienceMinusCritic = preset.min_audience_minus_critic ?? '';
  filters.maxPolarization = Boolean(preset.max_polarization);
  filters.notInLibrary = Boolean(preset.not_in_library);
  filters.inLibrary = Boolean(preset.in_library);
  filters.missingNotDownloading = Boolean(preset.missing_not_downloading);
  filters.downloading = Boolean(preset.downloading);
  filters.unwatched = Boolean(preset.unwatched);
  filters.watched = Boolean(preset.watched);
  filters.balance = preset.balance ?? 0.4;
  filters.serendipity = preset.serendipity ?? 0.0;

  const hasCustomWeights =
    preset.w_imdb != null ||
    preset.w_tmdb != null ||
    preset.w_mc != null ||
    preset.w_rt_c != null ||
    preset.w_rt_a != null;
  filters.useCustomWeights = hasCustomWeights;
  if (hasCustomWeights) {
    filters.wImdb = preset.w_imdb ?? 0.35;
    filters.wTmdb = preset.w_tmdb ?? 0.15;
    filters.wMc = preset.w_mc ?? 0.25;
    filters.wRtC = preset.w_rt_c ?? 0.15;
    filters.wRtA = preset.w_rt_a ?? 0.1;
  }

  filters.sort = preset.sort ?? 'composite';
  void loadMovies(0);
}

async function handleSaveCurrentView() {
  const name = newViewName.value.trim();
  if (!name || savingView.value) return;
  savingView.value = true;
  errorMsg.value = null;
  try {
    const { limit: _l, offset: _o, ...filterSnapshot } = buildQueryParams();
    await createSavedView({ name, filter: filterSnapshot });
    newViewName.value = '';
    showSaveForm.value = false;
    await loadMeta();
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    savingView.value = false;
  }
}

async function handleDeleteSavedView(id: number) {
  if (deletingViewId.value !== null) return;
  deletingViewId.value = id;
  errorMsg.value = null;
  try {
    await deleteSavedView(id);
    if (activeViewKey.value === `saved:${id}`) activeViewKey.value = null;
    await loadMeta();
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    deletingViewId.value = null;
  }
}

async function loadMovies(targetOffset?: number, append = false) {
  if (append && (loading.value || loadingMore.value)) return;
  clearDebounce();
  if (!append) {
    moviesController?.abort();
  }
  const controller = new AbortController();
  moviesController = controller;

  const effectiveOffset = targetOffset ?? (isInfiniteMode.value && !append ? 0 : filters.offset);
  if (append) {
    loadingMore.value = true;
  } else {
    loading.value = true;
  }
  errorMsg.value = null;
  try {
    const res = await browseMovies(buildQueryParams(effectiveOffset), controller.signal);
    if (moviesController !== controller) return;
    response.value = res;
    filters.offset = res.offset;
    if (isInfiniteMode.value) {
      if (append) {
        const seen = new Set(accumulatedMovies.value.map((m) => m.imdb_id));
        const merged = [...accumulatedMovies.value];
        for (const m of res.items) {
          if (!seen.has(m.imdb_id)) {
            seen.add(m.imdb_id);
            merged.push(m);
          }
        }
        accumulatedMovies.value = merged;
      } else {
        accumulatedMovies.value = [...res.items];
      }
    }
  } catch (err) {
    if (isAbortError(err)) return;
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    if (moviesController === controller) {
      loading.value = false;
      loadingMore.value = false;
    }
  }
}

const displayedMovies = computed<MovieBrowseItem[]>(() =>
  isInfiniteMode.value ? accumulatedMovies.value : (response.value?.items ?? []),
);

const hasMoreInfinite = computed(
  () => isInfiniteMode.value && response.value !== null && accumulatedMovies.value.length < response.value.total,
);

function loadNextInfiniteChunk() {
  if (!hasMoreInfinite.value || loading.value || loadingMore.value) return;
  void loadMovies(accumulatedMovies.value.length, true);
}

function scheduleLoad(resetPage = true) {
  activeViewKey.value = null;
  const nextOffset = resetPage ? 0 : filters.offset;
  clearDebounce();
  debounceTimer = setTimeout(() => {
    void loadMovies(nextOffset);
  }, 160);
}

function toggleFlag(
  key:
    | 'notInLibrary'
    | 'inLibrary'
    | 'missingNotDownloading'
    | 'downloading'
    | 'unwatched'
    | 'watched',
) {
  activeViewKey.value = null;
  filters[key] = !filters[key];
  if (key === 'notInLibrary' && filters.notInLibrary) {
    filters.inLibrary = false;
    filters.missingNotDownloading = false;
    filters.downloading = false;
  }
  if ((key === 'inLibrary' || key === 'missingNotDownloading' || key === 'downloading') && filters[key]) {
    filters.notInLibrary = false;
  }
  if (key === 'unwatched' && filters.unwatched) filters.watched = false;
  if (key === 'watched' && filters.watched) filters.unwatched = false;
  // Auto-clear the untouched default 5,000-vote catalog floor when scoping to user library states
  // (so low-vote missing/owned/watched films aren't hidden behind "0 films"), and restore it if cleared.
  if (hasLibraryScopeFilter()) {
    if (!minVotesTouchedByUser.value && parseFiniteNumber(filters.minVotes) === DEFAULT_CATALOG_MIN_VOTES) {
      filters.minVotes = '';
      minVotesAutoCleared.value = true;
    }
  } else if (
    minVotesAutoCleared.value &&
    !minVotesTouchedByUser.value &&
    parseFiniteNumber(filters.minVotes) === null
  ) {
    filters.minVotes = DEFAULT_CATALOG_MIN_VOTES;
    minVotesAutoCleared.value = false;
  }
  scheduleLoad(true);
}

function handleMinVotesInput() {
  minVotesTouchedByUser.value = true;
  minVotesAutoCleared.value = false;
  scheduleLoad(true);
}

function resetFilters() {
  clearDebounce();
  activeViewKey.value = null;
  minVotesTouchedByUser.value = false;
  minVotesAutoCleared.value = false;
  filters.q = '';
  filters.genre = '';
  filters.yearMin = '';
  filters.yearMax = '';
  filters.minVotes = 5000;
  filters.maxVotes = '';
  filters.runtimeMin = '';
  filters.runtimeMax = '';
  filters.minScore = '';
  filters.minMetacritic = '';
  filters.minAudienceScore = '';
  filters.minAudienceMinusCritic = '';
  filters.maxPolarization = false;
  filters.sort = 'composite';
  filters.notInLibrary = false;
  filters.inLibrary = false;
  filters.missingNotDownloading = false;
  filters.downloading = false;
  filters.unwatched = false;
  filters.watched = false;
  filters.balance = 0.4;
  filters.serendipity = 0.0;
  filters.useCustomWeights = false;
  expandedImdbId.value = null;
  saveStorage(DISCOVER_STATE_KEY, null);
  void loadMovies(0);
}

async function handleSyncImdb() {
  syncing.value = true;
  errorMsg.value = null;
  try {
    await triggerImdbSync();
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    syncing.value = false;
  }
}

async function handleSyncLibrary() {
  syncing.value = true;
  errorMsg.value = null;
  try {
    await triggerLibrarySync('all');
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    syncing.value = false;
  }
}

function nextPage() {
  if (!response.value) return;
  const currentOffset = response.value.offset;
  if (currentOffset + filters.limit < response.value.total) {
    void loadMovies(currentOffset + filters.limit);
  }
}

function prevPage() {
  const currentOffset = response.value?.offset ?? filters.offset;
  if (currentOffset > 0) {
    void loadMovies(Math.max(0, currentOffset - filters.limit));
  }
}

const activeOffset = computed(() => response.value?.offset ?? 0);
const currentPage = computed(() => Math.floor(activeOffset.value / filters.limit) + 1);
const totalPages = computed(() =>
  response.value ? Math.max(1, Math.ceil(response.value.total / filters.limit)) : 1,
);

function formatVotes(votes: number | null): string {
  if (!votes) return '';
  if (votes >= 1_000_000) return `${(votes / 1_000_000).toFixed(1)}M`;
  if (votes >= 1_000) return `${Math.round(votes / 1_000)}k`;
  return String(votes);
}

function scoreTone(score: number | null): string {
  if (score === null) return 'bg-zinc-800/70 text-zinc-400';
  if (score >= 82) return 'bg-emerald-500/12 text-emerald-300 ring-1 ring-inset ring-emerald-500/25';
  if (score >= 74) return 'bg-amber-500/12 text-amber-300 ring-1 ring-inset ring-amber-500/25';
  return 'bg-zinc-800/70 text-zinc-300 ring-1 ring-inset ring-zinc-700/50';
}

watch(
  () => lastCompletedAt?.value,
  (val) => {
    if (!val) return;
    void loadMeta();
    void loadMovies();
  },
);

function handleGlobalKeydown(e: KeyboardEvent) {
  if (e.key !== '/' || e.metaKey || e.ctrlKey || e.altKey) return;
  if (document.querySelector('[aria-modal="true"]')) return;
  const target = e.target as HTMLElement | null;
  const tag = target?.tagName;
  if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || target?.isContentEditable) return;
  e.preventDefault();
  searchInputRef.value?.focus();
}

function setupSentinelObserver() {
  sentinelObserver?.disconnect();
  sentinelObserver = null;
  if (!sentinelRef.value || typeof IntersectionObserver === 'undefined') return;
  sentinelObserver = new IntersectionObserver(
    (entries) => {
      if (entries.some((e) => e.isIntersecting)) {
        loadNextInfiniteChunk();
      }
    },
    { rootMargin: '420px 0px' },
  );
  sentinelObserver.observe(sentinelRef.value);
}

watch(sentinelRef, () => {
  setupSentinelObserver();
});

onMounted(() => {
  window.addEventListener('keydown', handleGlobalKeydown);
  setupSentinelObserver();
  void loadMeta();
  void loadMovies(0);
});

onUnmounted(() => {
  window.removeEventListener('keydown', handleGlobalKeydown);
  sentinelObserver?.disconnect();
  clearDebounce();
  if (persistTimer) {
    clearTimeout(persistTimer);
    persistTimer = null;
  }
  moviesController?.abort();
});
</script>

<template>
  <div class="space-y-4">
    <!-- Compact Page Header + Quiet Inline Stats -->
    <div class="flex flex-col sm:flex-row sm:items-end justify-between gap-3">
      <div class="min-w-0">
        <h1 class="text-2xl font-semibold tracking-tight text-zinc-100">Discover</h1>
        <div
          v-if="stats"
          class="flex flex-wrap items-center gap-x-2.5 gap-y-1 text-xs text-zinc-400 mt-1 tabular-nums"
        >
          <span>{{ stats.total_movies.toLocaleString() }} films</span>
          <span class="text-zinc-600" aria-hidden="true">·</span>
          <span>
            <strong class="font-medium text-zinc-200">{{ stats.has_file.toLocaleString() }}</strong> on disk
          </span>
          <span class="text-zinc-600" aria-hidden="true">·</span>
          <span>
            <strong class="font-medium text-zinc-200">{{ stats.watched.toLocaleString() }}</strong> watched
          </span>
          <template v-if="stats.missing_not_downloading > 0">
            <span class="text-zinc-600" aria-hidden="true">·</span>
            <button
              type="button"
              @click="toggleFlag('missingNotDownloading')"
              class="text-rose-300 hover:underline cursor-pointer"
            >
              {{ stats.missing_not_downloading.toLocaleString() }} missing
            </button>
          </template>
        </div>
      </div>

      <div class="flex items-center gap-2 shrink-0">
        <button
          type="button"
          :disabled="syncing"
          @click="handleSyncLibrary"
          class="px-3 py-1.5 rounded-full text-xs font-medium bg-zinc-900 hover:bg-zinc-800 text-zinc-200 border border-zinc-800 transition disabled:opacity-50 cursor-pointer"
        >
          Sync Library
        </button>
        <button
          type="button"
          :disabled="syncing"
          @click="handleSyncImdb"
          class="px-3 py-1.5 rounded-full text-xs font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 transition disabled:opacity-50 cursor-pointer"
        >
          Sync IMDb
        </button>
      </div>
    </div>

    <!-- Borderless Wrapping Smart View Strip (uniform h-7 font-medium pills, zero layout jitter) -->
    <div class="flex flex-wrap items-center gap-1.5 py-0.5">
      <button
        type="button"
        :aria-pressed="activeViewKey === null && !hasAnyActiveFilter"
        @click="resetFilters"
        class="h-7 px-3 inline-flex items-center rounded-full text-xs font-medium transition whitespace-nowrap cursor-pointer"
        :class="
          activeViewKey === null && !hasAnyActiveFilter
            ? 'bg-zinc-100 text-zinc-950'
            : 'text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/70'
        "
      >
        All Films
      </button>

      <button
        v-for="v in builtInViews"
        :key="v.slug"
        type="button"
        :title="v.description"
        :aria-pressed="activeViewKey === `builtin:${v.slug}`"
        @click="applyViewPreset(`builtin:${v.slug}`, v.filter)"
        class="h-7 px-3 inline-flex items-center rounded-full text-xs font-medium transition whitespace-nowrap cursor-pointer"
        :class="
          activeViewKey === `builtin:${v.slug}`
            ? 'bg-zinc-100 text-zinc-950'
            : 'text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/70'
        "
      >
        {{ v.name }}
      </button>

      <span
        v-for="sv in savedViews"
        :key="sv.id"
        class="h-7 inline-flex items-center rounded-full text-xs font-medium border shrink-0 overflow-hidden transition"
        :class="
          activeViewKey === `saved:${sv.id}`
            ? 'bg-zinc-100 border-transparent text-zinc-950'
            : 'bg-zinc-900 border-zinc-800 text-zinc-300'
        "
      >
        <button
          type="button"
          :aria-pressed="activeViewKey === `saved:${sv.id}`"
          @click="applyViewPreset(`saved:${sv.id}`, sv.filter)"
          class="h-full pl-3 pr-1.5 inline-flex items-center cursor-pointer whitespace-nowrap"
        >
          ★ {{ sv.name }}
        </button>
        <button
          type="button"
          :disabled="deletingViewId === sv.id"
          :aria-label="`Delete saved view ${sv.name}`"
          title="Delete saved view"
          @click="handleDeleteSavedView(sv.id)"
          class="h-full pr-2.5 pl-1 inline-flex items-center opacity-60 hover:opacity-100 cursor-pointer disabled:opacity-30"
        >
          ×
        </button>
      </span>

      <form
        v-if="showSaveForm"
        @submit.prevent="handleSaveCurrentView"
        class="inline-flex items-center gap-1.5 shrink-0"
      >
        <input
          v-model="newViewName"
          type="text"
          aria-label="Saved view preset name"
          placeholder="View name…"
          class="h-7 w-32 rounded-full border border-zinc-700 bg-zinc-950 px-3 text-xs text-zinc-100 placeholder-zinc-500"
        />
        <button
          type="submit"
          :disabled="savingView || !newViewName.trim()"
          class="h-7 px-3 rounded-full text-xs font-medium bg-zinc-100 text-zinc-950 cursor-pointer disabled:opacity-40"
        >
          {{ savingView ? '…' : 'Save' }}
        </button>
        <button
          type="button"
          @click="showSaveForm = false"
          class="h-7 px-2 text-xs text-zinc-400 hover:text-zinc-200 cursor-pointer"
        >
          ×
        </button>
      </form>
      <button
        v-else
        type="button"
        @click="showSaveForm = true"
        title="Save current filters as a preset"
        class="h-7 px-3 inline-flex items-center rounded-full text-xs font-medium text-zinc-500 hover:text-zinc-200 hover:bg-zinc-800/50 transition whitespace-nowrap shrink-0 cursor-pointer"
      >
        + Save view
      </button>
    </div>

    <!-- Unified Compact Control Toolbar (uniform h-9 controls) -->
    <div class="flex flex-col lg:flex-row lg:items-center gap-2">
      <!-- Search input with icon and keyboard hint -->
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
          id="discover-search"
          ref="searchInputRef"
          v-model="filters.q"
          type="search"
          aria-label="Search films"
          placeholder="Search films…"
          @input="scheduleLoad(true)"
          class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-900/90 pl-9 pr-9 text-xs text-zinc-100 placeholder-zinc-500 focus:border-zinc-600 transition"
        />
        <kbd
          v-if="!filters.q"
          class="pointer-events-none hidden sm:inline-flex items-center justify-center absolute right-2.5 top-1/2 -translate-y-1/2 h-5 min-w-5 px-1 rounded border border-zinc-800 bg-zinc-950 text-[10px] font-medium text-zinc-500"
        >
          /
        </kbd>
      </div>

      <!-- Library Quick Filters + Sort + Tune + View Mode (all exact h-9) -->
      <div class="flex flex-wrap items-center gap-2 min-w-0">
        <div
          class="h-9 flex sm:inline-flex items-center rounded-xl p-0.5 cg-segment text-xs max-w-full overflow-x-auto cg-scroll-strip"
        >
          <button
            type="button"
            :aria-pressed="filters.notInLibrary"
            @click="toggleFlag('notInLibrary')"
            class="h-full px-2.5 inline-flex items-center rounded-[10px] font-medium transition cursor-pointer whitespace-nowrap shrink-0"
            :class="
              filters.notInLibrary
                ? 'bg-zinc-900 text-zinc-100 shadow-xs'
                : 'text-zinc-400 hover:text-zinc-200'
            "
          >
            Not in Library
          </button>
          <button
            type="button"
            :aria-pressed="filters.inLibrary"
            @click="toggleFlag('inLibrary')"
            class="h-full px-2.5 inline-flex items-center rounded-[10px] font-medium transition cursor-pointer whitespace-nowrap shrink-0"
            :class="
              filters.inLibrary
                ? 'bg-zinc-900 text-zinc-100 shadow-xs'
                : 'text-zinc-400 hover:text-zinc-200'
            "
          >
            In Library
          </button>
          <button
            type="button"
            title="In library without a file on disk and not currently downloading"
            :aria-pressed="filters.missingNotDownloading"
            @click="toggleFlag('missingNotDownloading')"
            class="h-full px-2.5 inline-flex items-center rounded-[10px] font-medium transition cursor-pointer whitespace-nowrap shrink-0"
            :class="
              filters.missingNotDownloading
                ? 'bg-zinc-900 text-rose-300 shadow-xs'
                : 'text-zinc-400 hover:text-zinc-200'
            "
          >
            Missing
          </button>
          <button
            type="button"
            :aria-pressed="filters.unwatched"
            @click="toggleFlag('unwatched')"
            class="h-full px-2.5 inline-flex items-center rounded-[10px] font-medium transition cursor-pointer whitespace-nowrap shrink-0"
            :class="
              filters.unwatched
                ? 'bg-zinc-900 text-zinc-100 shadow-xs'
                : 'text-zinc-400 hover:text-zinc-200'
            "
          >
            Unwatched
          </button>
          <button
            type="button"
            :aria-pressed="filters.watched"
            @click="toggleFlag('watched')"
            class="h-full px-2.5 inline-flex items-center rounded-[10px] font-medium transition cursor-pointer whitespace-nowrap shrink-0"
            :class="
              filters.watched
                ? 'bg-zinc-900 text-zinc-100 shadow-xs'
                : 'text-zinc-400 hover:text-zinc-200'
            "
          >
            Watched
          </button>
        </div>

        <!-- Sort Select -->
        <select
          id="discover-sort"
          v-model="filters.sort"
          aria-label="Sort films"
          @change="scheduleLoad(true)"
          class="h-9 rounded-xl border border-zinc-800 bg-zinc-900/90 pl-3 text-xs font-medium text-zinc-200 focus:border-zinc-600 cursor-pointer"
        >
          <option value="composite">Top Rated</option>
          <option value="imdb_rating">IMDb Rating</option>
          <option value="imdb_votes">Most Voted</option>
          <option value="year_desc">Newest</option>
          <option value="year_asc">Oldest</option>
          <option value="title">Title A–Z</option>
        </select>

        <!-- Ranking & Sliders Drawer Toggle -->
        <button
          type="button"
          :aria-expanded="showFiltersDrawer"
          @click="showFiltersDrawer = !showFiltersDrawer"
          class="h-9 inline-flex items-center gap-1.5 px-3 rounded-xl border text-xs font-medium transition cursor-pointer"
          :class="
            showFiltersDrawer || drawerFilterCount > 0
              ? 'border-amber-500/40 bg-amber-500/10 text-amber-300'
              : 'border-zinc-800 bg-zinc-900/90 text-zinc-300 hover:text-zinc-100'
          "
        >
          <svg
            class="w-3.5 h-3.5"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            stroke-linecap="round"
            aria-hidden="true"
          >
            <path d="M4 6h16M7 12h10M10 18h4" />
          </svg>
          <span>Tune</span>
          <span
            v-if="drawerFilterCount > 0"
            class="inline-flex items-center justify-center min-w-4 h-4 px-1 rounded-full bg-amber-500 text-zinc-950 text-[10px] font-semibold tabular-nums"
          >
            {{ drawerFilterCount }}
          </span>
        </button>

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
            @click="setViewMode('list')"
            class="h-full px-2 inline-flex items-center justify-center rounded-[10px] transition cursor-pointer"
            :class="
              viewMode === 'list' ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-500 hover:text-zinc-300'
            "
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
            @click="setViewMode('grid')"
            class="h-full px-2 inline-flex items-center justify-center rounded-[10px] transition cursor-pointer"
            :class="
              viewMode === 'grid' ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-500 hover:text-zinc-300'
            "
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

    <!-- Slim Inline Static Filters Bar (every control exact h-8 rounded-lg) -->
    <div class="flex flex-wrap items-center gap-2 text-xs">
      <select
        id="discover-genre"
        v-model="filters.genre"
        aria-label="Filter by genre"
        @change="scheduleLoad(true)"
        class="h-8 rounded-lg border border-zinc-800 bg-zinc-900/80 pl-3 text-xs font-medium text-zinc-200 focus:border-zinc-600 cursor-pointer"
      >
        <option value="">All Genres</option>
        <option v-for="g in genres" :key="g" :value="g">{{ g }}</option>
      </select>

      <div class="h-8 inline-flex items-center rounded-lg border border-zinc-800 bg-zinc-900/80 px-2.5 gap-1.5 focus-within:outline-2 focus-within:outline-offset-2 focus-within:outline-[var(--cg-focus)] focus-within:border-zinc-600">
        <span class="text-zinc-500">Year</span>
        <input
          id="discover-year-min"
          v-model="filters.yearMin"
          type="number"
          aria-label="From year"
          placeholder="1970"
          @input="scheduleLoad(true)"
          class="w-11 bg-transparent text-xs text-zinc-100 placeholder-zinc-600 tabular-nums focus:outline-none"
        />
        <span class="text-zinc-600">–</span>
        <input
          id="discover-year-max"
          v-model="filters.yearMax"
          type="number"
          aria-label="To year"
          placeholder="2026"
          @input="scheduleLoad(true)"
          class="w-11 bg-transparent text-xs text-zinc-100 placeholder-zinc-600 tabular-nums focus:outline-none"
        />
      </div>

      <div class="h-8 inline-flex items-center rounded-lg border border-zinc-800 bg-zinc-900/80 px-2.5 gap-1.5 focus-within:outline-2 focus-within:outline-offset-2 focus-within:outline-[var(--cg-focus)] focus-within:border-zinc-600">
        <label for="discover-min-score" class="text-zinc-500">Score ≥</label>
        <input
          id="discover-min-score"
          v-model="filters.minScore"
          type="number"
          min="0"
          max="100"
          placeholder="75"
          @input="scheduleLoad(true)"
          class="w-9 bg-transparent text-xs text-zinc-100 placeholder-zinc-600 tabular-nums focus:outline-none"
        />
      </div>

      <div class="h-8 inline-flex items-center rounded-lg border border-zinc-800 bg-zinc-900/80 px-2.5 gap-1.5 focus-within:outline-2 focus-within:outline-offset-2 focus-within:outline-[var(--cg-focus)] focus-within:border-zinc-600">
        <label for="discover-min-votes" class="text-zinc-500">Votes ≥</label>
        <input
          id="discover-min-votes"
          v-model="filters.minVotes"
          type="number"
          min="0"
          step="500"
          placeholder="0"
          @input="handleMinVotesInput"
          class="w-14 bg-transparent text-xs text-zinc-100 placeholder-zinc-600 tabular-nums focus:outline-none"
        />
      </div>

      <button
        type="button"
        :aria-pressed="filters.downloading"
        @click="toggleFlag('downloading')"
        class="h-8 px-3 inline-flex items-center rounded-lg border text-xs font-medium transition cursor-pointer"
        :class="
          filters.downloading
            ? 'border-sky-500/40 bg-sky-500/15 text-sky-300'
            : 'border-zinc-800 bg-zinc-900/80 text-zinc-400 hover:text-zinc-200'
        "
      >
        Downloading
      </button>

      <button
        v-if="hasAnyActiveFilter"
        type="button"
        @click="resetFilters"
        class="ml-auto h-8 px-2.5 inline-flex items-center text-xs font-medium text-zinc-500 hover:text-zinc-200 transition cursor-pointer"
      >
        Reset
      </button>
    </div>

    <!-- Collapsible Ranking & Weight Tuning Drawer -->
    <Transition name="drawer">
      <section v-if="showFiltersDrawer" class="rounded-2xl cg-surface p-4 sm:p-5 space-y-4">
        <!-- Ranking Sliders -->
        <div class="grid grid-cols-1 md:grid-cols-2 gap-6 items-center">
          <div>
            <div class="flex items-center justify-between text-xs mb-1.5">
              <label for="discover-balance" class="font-medium text-zinc-200">Audience vs. Critics</label>
              <span class="text-zinc-400 tabular-nums">
                {{ Math.round((1 - filters.balance) * 100) }}% Audience · {{ Math.round(filters.balance * 100) }}% Critics
              </span>
            </div>
            <input
              id="discover-balance"
              v-model.number="filters.balance"
              type="range"
              min="0"
              max="1"
              step="0.05"
              :disabled="filters.useCustomWeights"
              @input="scheduleLoad(true)"
              class="w-full cursor-pointer disabled:opacity-40"
            />
          </div>

          <div>
            <div class="flex items-center justify-between text-xs mb-1.5">
              <label for="discover-serendipity" class="font-medium text-zinc-200">Hidden Gems Boost</label>
              <span class="text-zinc-400">{{ formatDiscoveryDepth(filters.serendipity) }}</span>
            </div>
            <input
              id="discover-serendipity"
              v-model.number="filters.serendipity"
              type="range"
              min="0"
              max="1.0"
              step="0.05"
              @input="scheduleLoad(true)"
              class="w-full cursor-pointer"
            />
          </div>
        </div>

        <!-- Footer row: Individual Source Weights disclosure + Reset -->
        <div class="flex items-center justify-between pt-2 border-t border-zinc-800/60 text-xs">
          <button
            type="button"
            @click="showAdvancedWeights = !showAdvancedWeights"
            class="text-zinc-400 hover:text-zinc-100 transition cursor-pointer"
          >
            {{ showAdvancedWeights ? 'Hide source weights' : 'Fine-tune source weights…' }}
          </button>

          <button
            v-if="hasAnyActiveFilter"
            type="button"
            @click="resetFilters"
            class="text-zinc-400 hover:text-zinc-100 transition cursor-pointer"
          >
            Reset all
          </button>
        </div>

        <div
          v-if="showAdvancedWeights"
          class="rounded-xl bg-zinc-950/70 border border-zinc-800/80 p-3.5 space-y-3"
        >
          <label class="inline-flex items-center gap-2 text-xs text-zinc-300 cursor-pointer">
            <input
              v-model="filters.useCustomWeights"
              type="checkbox"
              @change="scheduleLoad(true)"
              class="accent-amber-500"
            />
            Use custom per-source weights
          </label>

          <div class="grid grid-cols-2 sm:grid-cols-5 gap-4 text-xs">
            <label class="space-y-1">
              <div class="flex justify-between text-zinc-400">
                <span>IMDb</span><span class="tabular-nums">{{ Math.round(filters.wImdb * 100) }}%</span>
              </div>
              <input
                v-model.number="filters.wImdb"
                type="range"
                min="0"
                max="1"
                step="0.05"
                :disabled="!filters.useCustomWeights"
                @input="scheduleLoad(true)"
                class="w-full"
              />
            </label>
            <label class="space-y-1">
              <div class="flex justify-between text-zinc-400">
                <span>TMDB</span><span class="tabular-nums">{{ Math.round(filters.wTmdb * 100) }}%</span>
              </div>
              <input
                v-model.number="filters.wTmdb"
                type="range"
                min="0"
                max="1"
                step="0.05"
                :disabled="!filters.useCustomWeights"
                @input="scheduleLoad(true)"
                class="w-full"
              />
            </label>
            <label class="space-y-1">
              <div class="flex justify-between text-zinc-400">
                <span>Metacritic</span><span class="tabular-nums">{{ Math.round(filters.wMc * 100) }}%</span>
              </div>
              <input
                v-model.number="filters.wMc"
                type="range"
                min="0"
                max="1"
                step="0.05"
                :disabled="!filters.useCustomWeights"
                @input="scheduleLoad(true)"
                class="w-full"
              />
            </label>
            <label class="space-y-1">
              <div class="flex justify-between text-zinc-400">
                <span>RT Critic</span><span class="tabular-nums">{{ Math.round(filters.wRtC * 100) }}%</span>
              </div>
              <input
                v-model.number="filters.wRtC"
                type="range"
                min="0"
                max="1"
                step="0.05"
                :disabled="!filters.useCustomWeights"
                @input="scheduleLoad(true)"
                class="w-full"
              />
            </label>
            <label class="space-y-1">
              <div class="flex justify-between text-zinc-400">
                <span>RT Audience</span><span class="tabular-nums">{{ Math.round(filters.wRtA * 100) }}%</span>
              </div>
              <input
                v-model.number="filters.wRtA"
                type="range"
                min="0"
                max="1"
                step="0.05"
                :disabled="!filters.useCustomWeights"
                @input="scheduleLoad(true)"
                class="w-full"
              />
            </label>
          </div>
        </div>
      </section>
    </Transition>

    <!-- Quiet Active Filter Chips (only shown when drawer filters/tuning are active) -->
    <div v-if="activeFilterChips.length > 0" class="flex flex-wrap items-center gap-1.5">
      <button
        v-for="chip in activeFilterChips"
        :key="chip.key"
        type="button"
        :aria-label="`Remove filter ${chip.label}`"
        @click="chip.clear()"
        class="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-xs bg-zinc-900 border border-zinc-800 text-zinc-300 hover:border-zinc-700 cursor-pointer"
      >
        <span>{{ chip.label }}</span>
        <span class="text-zinc-500" aria-hidden="true">×</span>
      </button>
      <button
        type="button"
        @click="resetFilters"
        class="text-xs text-zinc-500 hover:text-zinc-200 px-1.5 cursor-pointer"
      >
        Clear all
      </button>
    </div>

    <!-- Error alert -->
    <div
      v-if="errorMsg"
      class="rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-3 text-xs text-rose-200"
    >
      {{ errorMsg }}
    </div>

    <!-- Results Header Bar (Quiet, Lightweight) -->
    <div class="flex flex-wrap items-center justify-between gap-2 text-xs text-zinc-400 pt-1">
      <div class="flex flex-wrap items-center gap-3 tabular-nums">
        <div>
          <span v-if="response" class="text-zinc-200 font-medium">
            {{ response.total.toLocaleString() }}
          </span>
          <span v-else>0</span>
          films
          <span v-if="loading" class="ml-2 text-amber-400">Updating…</span>
        </div>

        <JellyfinCollectionButton
          v-if="activeViewCollection"
          source-kind="saved_view"
          :source-key="activeViewCollection.key"
          :collection-name="activeViewCollection.name"
        />

        <button
          v-if="visibleMissingBatchItems.length > 0"
          type="button"
          @click="batchGrabOpen = true"
          class="h-7 px-3 inline-flex items-center rounded-full border border-zinc-800 bg-zinc-900/90 hover:bg-zinc-800 text-zinc-200 font-medium transition cursor-pointer"
        >
          Grab Missing ({{ visibleMissingBatchItems.length }})
        </button>
      </div>

      <div class="flex items-center gap-2 tabular-nums">
        <select
          v-model="pageMode"
          aria-label="Pagination mode and items per page"
          class="h-7 pl-2.5 pr-6 rounded-full border border-zinc-800 bg-zinc-900/90 text-[11px] text-zinc-300 cursor-pointer"
        >
          <option value="20">20 / page</option>
          <option value="60">60 / page</option>
          <option value="100">100 / page</option>
          <option value="infinite">Infinite scroll</option>
        </select>

        <template v-if="!isInfiniteMode && response && response.total > filters.limit">
          <button
            type="button"
            :disabled="activeOffset === 0 || loading"
            @click="prevPage"
            class="px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-900/80 hover:bg-zinc-800 text-zinc-200 disabled:opacity-35 transition cursor-pointer"
          >
            Prev
          </button>
          <span class="text-zinc-400">{{ currentPage }} / {{ totalPages }}</span>
          <button
            type="button"
            :disabled="activeOffset + filters.limit >= response.total || loading"
            @click="nextPage"
            class="px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-900/80 hover:bg-zinc-800 text-zinc-200 disabled:opacity-35 transition cursor-pointer"
          >
            Next
          </button>
        </template>
        <span v-else-if="isInfiniteMode && response && response.total > 0" class="text-[11px] text-zinc-500">
          Showing {{ displayedMovies.length.toLocaleString() }} / {{ response.total.toLocaleString() }}
        </span>
      </div>
    </div>

    <!-- Empty state -->
    <section
      v-if="!loading && response && response.items.length === 0"
      class="rounded-2xl cg-surface p-12 text-center space-y-3"
    >
      <p class="text-base font-medium text-zinc-200">
        {{
          stats && stats.total_movies === 0
            ? 'Your catalog is empty'
            : 'No films match these filters'
        }}
      </p>
      <p class="text-xs text-zinc-500 max-w-sm mx-auto leading-relaxed">
        {{
          stats && stats.total_movies === 0
            ? 'Sync the IMDb catalog to populate feature films in seconds.'
            : 'Try widening the year range, lowering minimum votes, or clearing filters.'
        }}
      </p>
      <div class="pt-1">
        <button
          v-if="stats && stats.total_movies === 0"
          type="button"
          :disabled="syncing"
          @click="handleSyncImdb"
          class="px-4 py-2 rounded-full text-xs font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 cursor-pointer disabled:opacity-50"
        >
          Sync IMDb Catalog
        </button>
        <button
          v-else
          type="button"
          @click="resetFilters"
          class="px-4 py-2 rounded-full text-xs font-medium bg-zinc-800 hover:bg-zinc-700 text-zinc-100 cursor-pointer"
        >
          Reset Filters
        </button>
      </div>
    </section>

    <!-- POSTER GRID VIEW -->
    <section
      v-else-if="viewMode === 'grid'"
      class="grid grid-cols-2 md:grid-cols-4 lg:grid-cols-5 gap-4"
    >
      <article
        v-for="movie in displayedMovies"
        :key="movie.imdb_id"
        class="group flex flex-col cg-cv-card"
      >
        <div
          class="relative aspect-[2/3] w-full rounded-2xl overflow-hidden bg-zinc-900 border border-zinc-800/80 shadow-sm transition duration-200 group-hover:border-zinc-700 group-hover:shadow-lg"
        >
          <button
            type="button"
            @click="detailImdbId = movie.imdb_id"
            :aria-label="`Open details for ${movie.title}`"
            class="block h-full w-full cursor-pointer text-left"
          >
            <MoviePoster
              :poster-path="movie.poster_path"
              :imdb-id="movie.imdb_id"
              :title="movie.title"
              :year="movie.year"
              size="w342"
              img-class="h-full w-full object-cover transition duration-300 group-hover:scale-[1.03]"
            />
          </button>

          <!-- Top overlay: Score pill + status dot -->
          <div class="pointer-events-none absolute inset-x-0 top-0 h-14 bg-gradient-to-b from-black/50 via-black/15 to-transparent" />
          <div class="pointer-events-none absolute inset-x-2.5 top-2.5 flex items-center justify-between gap-2">
            <span
              class="px-2 py-0.5 rounded-full text-[11px] font-semibold tabular-nums cg-poster-pill cg-scrim-ink"
              :title="`Composite score (0–100) across ${movie.source_count} source(s)`"
            >
              {{ formatScore100(movie.composite_score) }}
            </span>

            <span
              v-if="formatLibraryStatus(movie.library).shortLabel"
              class="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-xs font-medium cg-poster-pill cg-scrim-ink"
            >
              <span class="h-1.5 w-1.5 rounded-full" :class="formatLibraryStatus(movie.library).dotCls" />
              {{ formatLibraryStatus(movie.library).shortLabel }}
            </span>
          </div>

          <!-- Hover / Focus Action Bar -->
          <div
            class="absolute inset-x-0 bottom-0 p-2.5 pt-8 bg-gradient-to-t from-black/90 via-black/60 to-transparent flex items-center justify-between gap-1.5 opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 transition"
          >
            <button
              type="button"
              @click="router.push({ name: 'thread', params: { imdbId: movie.imdb_id } })"
              class="px-2.5 py-1 rounded-full text-[11px] font-medium bg-white/15 hover:bg-white/25 text-white backdrop-blur-md transition cursor-pointer"
            >
              Threads
            </button>
            <LibraryActionButton
              :library="movie.library"
              :grabbing="isGrabbing(movie.imdb_id)"
              :grabbed="isGrabbed(movie.imdb_id)"
              :feedback="grabMessage(movie.imdb_id)"
              on-scrim
              @grab="grab(movie, () => loadMovies())"
            />
          </div>
        </div>

        <div class="pt-2 px-0.5 space-y-0.5">
          <button
            type="button"
            @click="detailImdbId = movie.imdb_id"
            class="block w-full text-left text-[13px] font-medium text-zinc-100 hover:text-amber-300 truncate transition cursor-pointer"
          >
            {{ movie.title }}
          </button>
          <div class="flex items-center justify-between text-[11px] text-zinc-500 tabular-nums">
            <span class="truncate">
              {{ [movie.year, formatRuntime(movie.runtime_min)].filter(Boolean).join(' · ') }}
            </span>
            <span v-if="movie.imdb_rating !== null" class="shrink-0 ml-2 text-zinc-400">
              IMDb {{ formatTenTo100(movie.imdb_rating) }}
            </span>
          </div>
        </div>
      </article>
    </section>

    <!-- REFINED LIST VIEW (with inline Accordion Expansion) -->
    <section v-else class="rounded-2xl cg-surface overflow-hidden divide-y divide-zinc-800/50">
      <div
        v-for="(movie, idx) in displayedMovies"
        :key="movie.imdb_id"
        class="transition cg-cv-row"
        :class="expandedImdbId === movie.imdb_id ? 'bg-zinc-800/20' : ''"
      >
        <div
          role="button"
          tabindex="0"
          :aria-expanded="expandedImdbId === movie.imdb_id"
          @click="toggleExpand(movie.imdb_id)"
          @keydown.enter.self="toggleExpand(movie.imdb_id)"
          @keydown.space.self.prevent="toggleExpand(movie.imdb_id)"
          class="px-4 py-3 hover:bg-zinc-800/30 transition flex flex-col md:flex-row md:items-center justify-between gap-3 cursor-pointer"
        >
          <!-- Left: Rank, Poster, Score (0–100), Title & Clean Single-Line Metadata -->
          <div class="flex items-center gap-2.5 sm:gap-3.5 min-w-0">
            <span class="w-5 sm:w-7 text-right text-xs text-zinc-500 tabular-nums shrink-0">
              {{ (isInfiniteMode ? 0 : activeOffset) + idx + 1 }}
            </span>

            <div class="w-9 h-[54px] rounded-lg overflow-hidden border border-zinc-800/80 bg-zinc-950 shrink-0">
              <MoviePoster
                :poster-path="movie.poster_path"
                :imdb-id="movie.imdb_id"
                :title="movie.title"
                :year="movie.year"
                size="w185"
                compact
              />
            </div>

            <div
              class="w-11 h-8 shrink-0 rounded-lg flex items-center justify-center text-[13px] font-semibold tabular-nums"
              :class="scoreTone(movie.composite_score)"
              :title="`Composite score ${formatScore100(movie.composite_score)}/100 across ${movie.source_count} source(s)`"
            >
              {{ formatScore100(movie.composite_score) }}
            </div>

            <div class="min-w-0 flex-1">
              <div class="flex flex-wrap items-center gap-x-2 gap-y-1 min-w-0">
                <span class="text-left text-[15px] font-medium text-zinc-100 group-hover:text-amber-300 leading-snug sm:truncate min-w-0">
                  {{ movie.title }}
                </span>

                <span
                  v-if="movie.certification"
                  class="hidden sm:inline-block shrink-0 px-1.5 py-0.2 rounded border border-zinc-800 text-[10px] font-medium text-zinc-400"
                >
                  {{ movie.certification }}
                </span>

                <span
                  v-if="movie.library.watched"
                  class="shrink-0 inline-flex items-center gap-0.5 text-[11px] text-amber-400"
                  :title="`Watched (${movie.library.play_count} play${movie.library.play_count === 1 ? '' : 's'})`"
                >
                  <svg class="w-3.5 h-3.5" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
                    <path d="M3.5 8.5 6.5 11.5 12.5 4.5" stroke-linecap="round" stroke-linejoin="round" />
                  </svg>
                  <span v-if="movie.library.jellyfin_favorite" aria-label="Favorite">★</span>
                </span>

                <TransferBadges v-if="movie.transfer" :summary="movie.transfer" :library="movie.library" :runtime-min="movie.runtime_min" :max-badges="2" class="hidden sm:inline-flex shrink-0" />
              </div>

              <div v-if="movie.transfer" class="mt-1 sm:hidden">
                <TransferBadges :summary="movie.transfer" :library="movie.library" :runtime-min="movie.runtime_min" :max-badges="2" />
              </div>

              <!-- Quiet single-line metadata: Year · Runtime · Genres · max 2 muted tags -->
              <div class="flex flex-wrap items-center gap-x-2 gap-y-0.5 mt-0.5 text-xs text-zinc-400">
                <span v-if="movie.year" class="tabular-nums">{{ movie.year }}</span>
                <template v-if="formatRuntime(movie.runtime_min)">
                  <span class="text-zinc-600" aria-hidden="true">·</span>
                  <span class="tabular-nums">{{ formatRuntime(movie.runtime_min) }}</span>
                </template>
                <template v-if="movie.genres.length > 0">
                  <span class="text-zinc-600" aria-hidden="true">·</span>
                  <span>{{ movie.genres.slice(0, 3).join(', ') }}</span>
                </template>
                <template v-if="movie.library.jellyfin_tags.length > 0">
                  <span class="text-zinc-600" aria-hidden="true">·</span>
                  <span
                    v-for="tag in movie.library.jellyfin_tags.slice(0, 2)"
                    :key="tag"
                    class="text-[11px] text-zinc-500"
                  >
                    #{{ tag }}
                  </span>
                  <span
                    v-if="movie.library.jellyfin_tags.length > 2"
                    :title="movie.library.jellyfin_tags.join(', ')"
                    class="text-[11px] text-zinc-500"
                  >
                    +{{ movie.library.jellyfin_tags.length - 2 }}
                  </span>
                </template>
              </div>
            </div>
          </div>

          <!-- Right: Unified 0–100 Ratings, Status Dot, Thread, CTA, Accordion Chevron -->
          <div class="flex items-center gap-3.5 md:justify-end shrink-0 pl-10 md:pl-0" @click.stop>
            <div class="hidden sm:flex items-center gap-3 text-xs tabular-nums text-zinc-400">
              <span
                v-if="movie.imdb_rating !== null"
                :title="`IMDb ${formatTenTo100(movie.imdb_rating)}/100 (${movie.imdb_votes?.toLocaleString() ?? 0} votes)`"
              >
                <span class="text-zinc-500">IMDb</span>
                <strong class="text-zinc-200 font-medium ml-1">{{ formatTenTo100(movie.imdb_rating) }}</strong>
                <span v-if="movie.imdb_votes" class="text-zinc-500 text-[11px] ml-1">{{ formatVotes(movie.imdb_votes) }}</span>
              </span>
              <span v-if="movie.metacritic !== null" :title="`Metacritic ${movie.metacritic}/100`">
                <span class="text-zinc-500">MC</span>
                <strong class="text-emerald-300 font-medium ml-1">{{ formatScore100(movie.metacritic) }}</strong>
              </span>
              <span v-if="movie.rt_critic !== null" :title="`Rotten Tomatoes Critics ${movie.rt_critic}/100`">
                <span class="text-zinc-500">RT</span>
                <strong class="text-rose-300 font-medium ml-1">{{ formatScore100(movie.rt_critic) }}</strong>
              </span>
            </div>

            <span
              v-if="formatLibraryStatus(movie.library).shortLabel"
              class="inline-flex items-center gap-1.5 text-xs shrink-0"
              :class="formatLibraryStatus(movie.library).textCls"
            >
              <span class="h-1.5 w-1.5 rounded-full" :class="formatLibraryStatus(movie.library).dotCls" />
              <span>{{ formatLibraryStatus(movie.library).shortLabel }}</span>
            </span>

            <div class="flex items-center gap-1.5">
              <button
                type="button"
                @click="router.push({ name: 'thread', params: { imdbId: movie.imdb_id } })"
                class="text-xs px-2.5 py-1 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/80 transition cursor-pointer"
              >
                Threads
              </button>

              <LibraryActionButton
                :library="movie.library"
                :grabbing="isGrabbing(movie.imdb_id)"
                :grabbed="isGrabbed(movie.imdb_id)"
                :feedback="grabMessage(movie.imdb_id)"
                @grab="grab(movie, () => loadMovies())"
              />

              <button
                type="button"
                @click="toggleExpand(movie.imdb_id)"
                :aria-label="expandedImdbId === movie.imdb_id ? 'Collapse details' : 'Expand details'"
                class="p-1.5 rounded-full text-zinc-500 hover:text-zinc-200 hover:bg-zinc-800/60 transition cursor-pointer"
              >
                <svg
                  class="w-3.5 h-3.5 transition-transform duration-200"
                  :class="expandedImdbId === movie.imdb_id ? 'rotate-180 text-zinc-200' : ''"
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
            v-if="expandedImdbId === movie.imdb_id"
            :imdb-id="movie.imdb_id"
            :tmdb-id="movie.tmdb_id"
            :overview="movie.overview"
            :tagline="movie.tagline"
            :certification="movie.certification"
            :awards="movie.awards"
            :box-office="movie.box_office"
            :imdb-rating="movie.imdb_rating"
            :imdb-votes="movie.imdb_votes"
            :tmdb-rating="movie.tmdb_rating"
            :metacritic="movie.metacritic"
            :rt-critic="movie.rt_critic"
            :rt-audience="movie.rt_audience"
            :composite-score="movie.composite_score"
            @open-modal="(id) => (detailImdbId = id)"
            @pull-thread="(id) => router.push({ name: 'thread', params: { imdbId: id } })"
          />
        </Transition>
      </div>
    </section>

    <!-- Bottom Pagination / Infinite Scroll Sentinel -->
    <div
      v-if="isInfiniteMode && displayedMovies.length > 0"
      ref="sentinelRef"
      class="flex flex-col items-center justify-center gap-2 pt-3 pb-2 text-xs text-zinc-400 tabular-nums"
    >
      <span v-if="loadingMore" class="text-zinc-300">Loading more films…</span>
      <button
        v-else-if="hasMoreInfinite"
        type="button"
        @click="loadNextInfiniteChunk"
        class="h-8 px-4 rounded-full border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 text-zinc-200 font-medium transition cursor-pointer"
      >
        Load more ({{ ((response?.total ?? 0) - displayedMovies.length).toLocaleString() }} remaining)
      </button>
      <span v-else-if="response" class="text-[11px] text-zinc-500">
        All {{ response.total.toLocaleString() }} films loaded
      </span>
    </div>

    <div
      v-else-if="!isInfiniteMode && response && response.total > filters.limit"
      class="flex items-center justify-center gap-2 pt-2 text-xs tabular-nums"
    >
      <button
        type="button"
        :disabled="activeOffset === 0 || loading"
        @click="prevPage"
        class="h-8 px-3.5 rounded-full border border-zinc-800 bg-zinc-900 text-zinc-300 hover:bg-zinc-800 disabled:opacity-35 cursor-pointer"
      >
        Previous
      </button>
      <span class="text-zinc-400">Page {{ currentPage }} of {{ totalPages }}</span>
      <button
        type="button"
        :disabled="activeOffset + filters.limit >= response.total || loading"
        @click="nextPage"
        class="h-8 px-3.5 rounded-full border border-zinc-800 bg-zinc-900 text-zinc-300 hover:bg-zinc-800 disabled:opacity-35 cursor-pointer"
      >
        Next
      </button>
    </div>

    <BatchGrabModal
      :open="batchGrabOpen"
      :title="activeViewCollection ? `Grab Missing — ${activeViewCollection.name}` : 'Grab Missing Films from Current View'"
      :items="visibleMissingBatchItems"
      @close="batchGrabOpen = false"
      @queued="() => { loadMovies(); }"
    />

    <MovieDetailModal
      :imdb-id="detailImdbId"
      @close="detailImdbId = null"
      @updated="loadMovies()"
    />
  </div>
</template>
