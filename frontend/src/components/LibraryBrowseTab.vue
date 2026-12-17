<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue';
import { RouterLink, useRouter } from 'vue-router';
import {
  addItemsToJellyfinCollection,
  applyQualityProfile,
  browseLibrary,
  formatBytesGb,
  formatDownloadedQuality,
  formatScore100,
  formatTenTo100,
  isAbortError,
  isDowngradeBlockedByRadarrOrder,
  loadStorage,
  safeHttpUrl,
  saveStorage,
  scoreTone,
  setMonitoredBatch,
  type AddItemsToJellyfinCollectionResponse,
  type AuditFlagKind,
  type LibraryBrowseFacets,
  type LibraryBrowseItem,
  type LibraryBrowseParams,
  type LibraryBrowseResponse,
  type QualityProfileOption,
} from '../api/client';
import LibraryActionButton from './LibraryActionButton.vue';
import ModalDialog from './ModalDialog.vue';
import MoviePoster from './MoviePoster.vue';

const props = defineProps<{
  refreshKey: number;
  existingCollections: string[];
  availableProfiles?: QualityProfileOption[];
}>();

const emit = defineEmits<{
  (e: 'open-detail', imdbId: string): void;
  (e: 'toast', message: string): void;
  (e: 'mutated'): void;
}>();

const router = useRouter();
const STORAGE_KEY = 'cinegraph.library.browse.v1';

type ViewMode = 'grid' | 'table';
type SortKey = NonNullable<LibraryBrowseParams['sort']>;
type StatusKey = NonNullable<LibraryBrowseParams['status']>;
type WatchKey = NonNullable<LibraryBrowseParams['watch']>;
type ResKey = NonNullable<LibraryBrowseParams['resolution']>;
type QualitySourceKey = NonNullable<LibraryBrowseParams['quality_source']>;
type AuditFlagFilter = NonNullable<LibraryBrowseParams['audit_flag']>;

interface SavedBrowseState {
  viewMode?: ViewMode;
  sort?: SortKey;
  dir?: 'asc' | 'desc';
  status?: StatusKey;
  watch?: WatchKey;
  resolution?: ResKey;
  qualitySource?: QualitySourceKey;
  hdrOnly?: boolean;
  atmosOnly?: boolean;
  missingSubtitles?: boolean;
  profileId?: string;
  auditFlag?: AuditFlagFilter;
  genre?: string;
  excludeGenre?: boolean;
  tag?: string;
  showMoreFilters?: boolean;
  pageMode?: PageMode;
}

type PageMode = '20' | '60' | '100' | 'infinite';
const INFINITE_CHUNK_SIZE = 60;

const saved = loadStorage<SavedBrowseState>(STORAGE_KEY, {});

const viewMode = ref<ViewMode>(saved.viewMode ?? 'grid');
const searchQuery = ref('');
const searchInputRef = ref<HTMLInputElement | null>(null);
const letter = ref<string>('');
const status = ref<StatusKey>(saved.status ?? 'all');
const watchFilter = ref<WatchKey>(saved.watch ?? 'all');
const resolution = ref<ResKey>(saved.resolution ?? '');
const qualitySource = ref<QualitySourceKey>(saved.qualitySource ?? '');
const hdrOnly = ref<boolean>(saved.hdrOnly ?? false);
const atmosOnly = ref<boolean>(saved.atmosOnly ?? false);
const missingSubtitles = ref<boolean>(saved.missingSubtitles ?? false);
const profileId = ref<string>(saved.profileId ?? '');
const minSizeGb = ref<string>('');
const auditFlag = ref<AuditFlagFilter>(saved.auditFlag ?? '');
const genre = ref<string>(saved.genre ?? '');
const excludeGenre = ref<boolean>(saved.excludeGenre ?? false);
const tag = ref<string>(saved.tag ?? '');
const yearMin = ref<string>('');
const yearMax = ref<string>('');
const minScore = ref<string>('');
const maxScore = ref<string>('');
const sort = ref<SortKey>(saved.sort ?? 'title');
const dir = ref<'asc' | 'desc'>(saved.dir ?? 'asc');
const showMoreFilters = ref<boolean>(saved.showMoreFilters ?? false);

const VALID_PAGE_MODES: ReadonlyArray<PageMode> = ['20', '60', '100', 'infinite'];
function migratePageMode(raw: unknown): PageMode {
  if (raw === '24' || raw === '25') return '20';
  if (raw === '48' || raw === '50') return '60';
  if (raw === '96') return '100';
  return typeof raw === 'string' && VALID_PAGE_MODES.includes(raw as PageMode)
    ? (raw as PageMode)
    : '60';
}
const pageMode = ref<PageMode>(migratePageMode(saved.pageMode));
const effectiveLimit = computed(() =>
  pageMode.value === 'infinite' ? INFINITE_CHUNK_SIZE : Number(pageMode.value),
);
const isInfiniteMode = computed(() => pageMode.value === 'infinite');
const offset = ref(0);

const response = ref<LibraryBrowseResponse | null>(null);
const accumulatedItems = ref<LibraryBrowseItem[]>([]);
const loading = ref(false);
const loadingMore = ref(false);
const errorMsg = ref<string | null>(null);
const sentinelRef = ref<HTMLElement | null>(null);
let sentinelObserver: IntersectionObserver | null = null;

// Bulk selection state (stores full item snapshots so actions work even cleanly on current page)
const selectMode = ref(false);
const selectedMap = ref<Map<string, LibraryBrowseItem>>(new Map());
const lastClickedIndex = ref<number | null>(null);

// Confirmation modal state for ALL bulk writes
type BulkModalKind = 'profile' | 'monitored' | 'transfer_profiles' | 'collection';
interface BulkModalState {
  kind: BulkModalKind;
  title: string;
  items: LibraryBrowseItem[];
  targetProfileId: string;
  targetMonitored: boolean;
  triggerSearch: boolean;
  deleteExistingFiles: boolean;
  collectionName: string;
  collectionPreview: AddItemsToJellyfinCollectionResponse | null;
  loadingPreview: boolean;
  applying: boolean;
  error: string | null;
}
const bulkModal = ref<BulkModalState | null>(null);

const bulkBlockedDowngradeItems = computed<LibraryBrowseItem[]>(() => {
  const m = bulkModal.value;
  if (!m || (m.kind !== 'profile' && m.kind !== 'transfer_profiles')) return [];
  const profs = props.availableProfiles ?? [];
  if (profs.length === 0) return [];
  return m.items.filter((it) => {
    const pid = m.kind === 'profile' ? m.targetProfileId : (it.recommended_profile_id ?? '');
    const targetProf = profs.find((p) => p.id === pid);
    return isDowngradeBlockedByRadarrOrder(it.library, targetProf) !== null;
  });
});

const bulkBlockedDowngradeBytes = computed<number>(() =>
  bulkBlockedDowngradeItems.value.reduce((acc, it) => acc + (it.library.size_on_disk_bytes ?? 0), 0),
);

watch(
  () => bulkBlockedDowngradeItems.value.length,
  (len) => {
    if (len === 0 && bulkModal.value?.deleteExistingFiles) {
      bulkModal.value.deleteExistingFiles = false;
    }
  },
);

const displayRows = computed(() =>
  items.value.map((item) => ({
    item,
    status: statusBadge(item),
    quality: formatDownloadedQuality(item.library),
    edition: nonTheatricalEdition(item.library.file_edition),
    warning: primaryWarningBadge(item.audit_flags),
    arrHref: safeHttpUrl(item.library.arr_url),
  })),
);

let controller: AbortController | null = null;
let searchTimer: ReturnType<typeof setTimeout> | null = null;

const ALPHABET = [
  '#',
  'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M',
  'N', 'O', 'P', 'Q', 'R', 'S', 'T', 'U', 'V', 'W', 'X', 'Y', 'Z',
];

const items = computed<LibraryBrowseItem[]>(() =>
  isInfiniteMode.value ? accumulatedItems.value : (response.value?.items ?? []),
);
const total = computed(() => response.value?.total ?? 0);
const hasMoreInfinite = computed(
  () => isInfiniteMode.value && accumulatedItems.value.length < total.value,
);
const libraryTotal = computed(() => response.value?.library_total ?? 0);
const filteredTotalBytes = computed(() => response.value?.filtered_total_bytes ?? 0);
const letterCounts = computed<Record<string, number>>(() => response.value?.letter_counts ?? {});
const facets = computed<LibraryBrowseFacets>(
  () => response.value?.facets ?? { profiles: [], genres: [], tags: [] },
);

const currentPage = computed(() => Math.floor(offset.value / effectiveLimit.value) + 1);
const totalPages = computed(() => Math.max(1, Math.ceil(total.value / effectiveLimit.value)));

const activeAdvancedFilterCount = computed(() => {
  let n = 0;
  if (resolution.value) n++;
  if (qualitySource.value) n++;
  if (hdrOnly.value) n++;
  if (atmosOnly.value) n++;
  if (missingSubtitles.value) n++;
  if (profileId.value) n++;
  if (minSizeGb.value.trim()) n++;
  if (auditFlag.value) n++;
  if (genre.value) n++;
  if (tag.value) n++;
  if (yearMin.value.trim() || yearMax.value.trim()) n++;
  if (minScore.value.trim() || maxScore.value.trim()) n++;
  return n;
});

const hasAnyFilter = computed(
  () =>
    !!searchQuery.value.trim() ||
    !!letter.value ||
    status.value !== 'all' ||
    watchFilter.value !== 'all' ||
    activeAdvancedFilterCount.value > 0,
);

const selectedItems = computed<LibraryBrowseItem[]>(() => Array.from(selectedMap.value.values()));
const selectedBytes = computed(() =>
  selectedItems.value.reduce((acc, it) => acc + (it.library.size_on_disk_bytes ?? 0), 0),
);
const selectedArrItems = computed(() =>
  selectedItems.value.filter((it) => it.library.in_arr && it.library.arr_id),
);
const selectedTransferSwitchable = computed(() =>
  selectedItems.value.filter(
    (it) =>
      it.library.in_arr &&
      it.library.arr_id &&
      it.recommended_profile_id &&
      it.library.quality_profile_id !== it.recommended_profile_id,
  ),
);

function parseOptionalNumber(raw: string): number | undefined {
  const trimmed = raw.trim();
  if (!trimmed) return undefined;
  const n = Number(trimmed);
  return Number.isFinite(n) ? n : undefined;
}

function buildParams(): LibraryBrowseParams {
  return {
    q: searchQuery.value.trim() || undefined,
    letter: letter.value || undefined,
    status: status.value,
    watch: watchFilter.value,
    resolution: resolution.value || undefined,
    quality_source: qualitySource.value || undefined,
    hdr_only: hdrOnly.value || undefined,
    atmos_only: atmosOnly.value || undefined,
    missing_subtitles: missingSubtitles.value || undefined,
    profile_id: profileId.value || undefined,
    min_size_gb: parseOptionalNumber(minSizeGb.value),
    audit_flag: auditFlag.value || undefined,
    genre: genre.value || undefined,
    exclude_genre: genre.value && excludeGenre.value ? true : undefined,
    tag: tag.value || undefined,
    year_min: parseOptionalNumber(yearMin.value),
    year_max: parseOptionalNumber(yearMax.value),
    min_score: parseOptionalNumber(minScore.value),
    max_score: parseOptionalNumber(maxScore.value),
    sort: sort.value,
    dir: dir.value,
    limit: effectiveLimit.value,
    offset: offset.value,
  };
}

async function fetchPage(append = false) {
  if (append && (loading.value || loadingMore.value)) return;
  if (!append) {
    controller?.abort();
  }
  const c = new AbortController();
  controller = c;
  if (append) {
    loadingMore.value = true;
  } else {
    loading.value = true;
  }
  errorMsg.value = null;
  try {
    const res = await browseLibrary(buildParams(), c.signal);
    if (controller !== c) return;
    response.value = res;
    if (isInfiniteMode.value) {
      if (append) {
        const seen = new Set(accumulatedItems.value.map((i) => i.imdb_id));
        const merged = [...accumulatedItems.value];
        for (const it of res.items) {
          if (!seen.has(it.imdb_id)) {
            seen.add(it.imdb_id);
            merged.push(it);
          }
        }
        accumulatedItems.value = merged;
      } else {
        accumulatedItems.value = [...res.items];
      }
    }
  } catch (err) {
    if (isAbortError(err)) return;
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    if (controller === c) {
      loading.value = false;
      loadingMore.value = false;
    }
  }
}

function loadNextInfiniteChunk() {
  if (!isInfiniteMode.value || !hasMoreInfinite.value || loading.value || loadingMore.value) return;
  offset.value = accumulatedItems.value.length;
  void fetchPage(true);
}

function persistState() {
  saveStorage(STORAGE_KEY, {
    viewMode: viewMode.value,
    sort: sort.value,
    dir: dir.value,
    status: status.value,
    watch: watchFilter.value,
    resolution: resolution.value,
    qualitySource: qualitySource.value,
    hdrOnly: hdrOnly.value,
    atmosOnly: atmosOnly.value,
    missingSubtitles: missingSubtitles.value,
    profileId: profileId.value,
    auditFlag: auditFlag.value,
    genre: genre.value,
    excludeGenre: excludeGenre.value,
    tag: tag.value,
    showMoreFilters: showMoreFilters.value,
    pageMode: pageMode.value,
  });
}

function resetAndFetch() {
  offset.value = 0;
  accumulatedItems.value = [];
  lastClickedIndex.value = null;
  persistState();
  void fetchPage(false);
}

watch(
  [
    status,
    watchFilter,
    resolution,
    qualitySource,
    hdrOnly,
    atmosOnly,
    missingSubtitles,
    profileId,
    auditFlag,
    genre,
    excludeGenre,
    tag,
    letter,
    sort,
    dir,
    pageMode,
  ],
  () => {
    resetAndFetch();
  },
);

watch([viewMode, showMoreFilters], persistState);

watch([searchQuery, minSizeGb, yearMin, yearMax, minScore, maxScore], () => {
  if (searchTimer) clearTimeout(searchTimer);
  searchTimer = setTimeout(() => {
    offset.value = 0;
    accumulatedItems.value = [];
    lastClickedIndex.value = null;
    void fetchPage(false);
  }, 220);
});

watch(
  () => props.refreshKey,
  () => {
    if (isInfiniteMode.value) {
      offset.value = 0;
      accumulatedItems.value = [];
    }
    void fetchPage(false);
  },
);

function setSort(nextSort: SortKey) {
  if (sort.value === nextSort) {
    dir.value = dir.value === 'asc' ? 'desc' : 'asc';
  } else {
    sort.value = nextSort;
    dir.value = nextSort === 'title' ? 'asc' : 'desc';
  }
}

function onSortDropdownChange(nextSort: SortKey) {
  sort.value = nextSort;
  dir.value = nextSort === 'title' ? 'asc' : 'desc';
}

function toggleDirection() {
  dir.value = dir.value === 'asc' ? 'desc' : 'asc';
}

function selectLetter(ch: string) {
  if (ch && (letterCounts.value[ch] ?? 0) === 0 && letter.value !== ch) return;
  letter.value = letter.value === ch ? '' : ch;
}

function resetAllFilters() {
  searchQuery.value = '';
  letter.value = '';
  status.value = 'all';
  watchFilter.value = 'all';
  resolution.value = '';
  qualitySource.value = '';
  hdrOnly.value = false;
  atmosOnly.value = false;
  missingSubtitles.value = false;
  profileId.value = '';
  minSizeGb.value = '';
  auditFlag.value = '';
  genre.value = '';
  excludeGenre.value = false;
  tag.value = '';
  yearMin.value = '';
  yearMax.value = '';
  minScore.value = '';
  maxScore.value = '';
}

function goPage(nextPage: number) {
  const clamped = Math.max(1, Math.min(totalPages.value, nextPage));
  offset.value = (clamped - 1) * effectiveLimit.value;
  lastClickedIndex.value = null;
  void fetchPage(false);
}

// Selection helpers with Shift+Click range select
function isSelected(imdbId: string): boolean {
  return selectedMap.value.has(imdbId);
}

function toggleSelectMode() {
  selectMode.value = !selectMode.value;
  if (!selectMode.value) {
    selectedMap.value = new Map();
    lastClickedIndex.value = null;
  }
}

function toggleItemSelection(item: LibraryBrowseItem, index: number, ev?: MouseEvent) {
  const next = new Map(selectedMap.value);
  if (ev?.shiftKey && lastClickedIndex.value !== null && lastClickedIndex.value !== index) {
    const start = Math.min(lastClickedIndex.value, index);
    const end = Math.max(lastClickedIndex.value, index);
    const shouldSelect = !next.has(item.imdb_id);
    for (let i = start; i <= end; i++) {
      const row = items.value[i];
      if (!row) continue;
      if (shouldSelect) next.set(row.imdb_id, row);
      else next.delete(row.imdb_id);
    }
  } else {
    if (next.has(item.imdb_id)) next.delete(item.imdb_id);
    else next.set(item.imdb_id, item);
  }
  selectedMap.value = next;
  lastClickedIndex.value = index;
}

function selectCurrentPage() {
  const next = new Map(selectedMap.value);
  for (const it of items.value) {
    next.set(it.imdb_id, it);
  }
  selectedMap.value = next;
}

function clearSelection() {
  selectedMap.value = new Map();
  lastClickedIndex.value = null;
}

function handleCardClick(item: LibraryBrowseItem, index: number, ev: MouseEvent) {
  if (selectMode.value) {
    toggleItemSelection(item, index, ev);
    return;
  }
  emit('open-detail', item.imdb_id);
}

// Visual badge helpers
function posterScoreClass(score: number | null): string {
  if (score === null || !Number.isFinite(score)) return 'cg-scrim-muted border-zinc-600/70';
  if (score >= 82) return 'cg-scrim-emerald border-emerald-400/55';
  if (score >= 70) return 'cg-scrim-amber border-amber-400/55';
  return 'cg-scrim-ink border-zinc-500/60';
}

function statusBadge(item: LibraryBrowseItem): { label: string; cls: string; posterCls: string; dot: string } {
  const lib = item.library;
  if (lib.is_downloading) {
    return {
      label: 'Downloading',
      cls: 'bg-purple-500/20 border-purple-400/40 text-purple-200',
      posterCls: 'cg-poster-pill border-purple-400/55 cg-scrim-purple',
      dot: 'bg-purple-400',
    };
  }
  if (lib.has_file) {
    const res = (lib.resolution || '').toLowerCase();
    if (res.includes('2160') || res.includes('4k') || res.includes('uhd')) {
      return {
        label: '2160p',
        cls: 'bg-emerald-500/20 border-emerald-400/40 text-emerald-200',
        posterCls: 'cg-poster-pill border-emerald-400/55 cg-scrim-emerald',
        dot: 'bg-emerald-400',
      };
    }
    if (res.includes('1080')) {
      return {
        label: '1080p',
        cls: 'bg-sky-500/20 border-sky-400/40 text-sky-200',
        posterCls: 'cg-poster-pill border-sky-400/55 cg-scrim-sky',
        dot: 'bg-sky-400',
      };
    }
    return {
      label: lib.resolution || 'SD',
      cls: 'bg-slate-600/35 border-slate-400/35 text-slate-200',
      posterCls: 'cg-poster-pill border-slate-400/55 cg-scrim-ink',
      dot: 'bg-slate-400',
    };
  }
  if (lib.in_arr && !lib.monitored) {
    return {
      label: 'Unmonitored',
      cls: 'bg-zinc-800/90 border-zinc-600/50 text-zinc-400',
      posterCls: 'cg-poster-pill border-zinc-500/60 cg-scrim-muted',
      dot: 'bg-zinc-400',
    };
  }
  if (lib.in_arr && lib.is_available === false) {
    const label =
      lib.release_status === 'inCinemas'
        ? 'In Cinemas'
        : lib.home_release_date
          ? `Out ${lib.home_release_date}`
          : 'Upcoming';
    return {
      label,
      cls: 'bg-amber-500/20 border-amber-400/45 text-amber-200',
      posterCls: 'cg-poster-pill border-amber-400/55 cg-scrim-amber',
      dot: 'bg-amber-400',
    };
  }
  if (lib.in_arr) {
    return {
      label: 'Missing',
      cls: 'bg-rose-500/20 border-rose-400/45 text-rose-200',
      posterCls: 'cg-poster-pill border-rose-400/55 cg-scrim-rose',
      dot: 'bg-rose-400',
    };
  }
  return {
    label: 'Media Server',
    cls: 'bg-emerald-500/15 border-emerald-400/35 text-emerald-200',
    posterCls: 'cg-poster-pill border-emerald-400/50 cg-scrim-emerald',
    dot: 'bg-emerald-400',
  };
}

function primaryWarningBadge(flags: AuditFlagKind[]): { label: string; cls: string } | null {
  if (flags.includes('botched_4k')) {
    return { label: 'Botched 4K', cls: 'bg-rose-500/15 border-rose-500/40 text-rose-300' };
  }
  if (flags.includes('no_official_4k')) {
    return { label: 'No 4K', cls: 'bg-amber-500/15 border-amber-500/40 text-amber-300' };
  }
  if (flags.includes('edition_mismatch')) {
    return { label: 'Wrong Cut', cls: 'bg-amber-500/15 border-amber-500/40 text-amber-300' };
  }
  if (flags.includes('original_audio_missing')) {
    return { label: 'Missing Orig. Audio', cls: 'bg-rose-500/15 border-rose-500/40 text-rose-300' };
  }
  if (flags.includes('below_hd')) {
    return { label: 'Non-HD', cls: 'bg-amber-500/15 border-amber-500/40 text-amber-300' };
  }
  if (flags.includes('upgrade_worthy')) {
    return { label: '4K Upgrade', cls: 'bg-emerald-500/15 border-emerald-500/40 text-emerald-300' };
  }
  if (flags.includes('space_saver')) {
    return { label: '1080p Saver', cls: 'bg-sky-500/15 border-sky-500/35 text-sky-300' };
  }
  if (flags.includes('wrong_profile')) {
    return { label: 'Wrong Profile', cls: 'bg-amber-500/12 border-amber-500/35 text-amber-300' };
  }
  return null;
}

function nonTheatricalEdition(edition: string | null | undefined): string | null {
  if (!edition) return null;
  const trimmed = edition.trim();
  if (!trimmed || trimmed.toLowerCase() === 'theatrical') return null;
  return trimmed;
}

// Bulk Modal openers (ALL writes require explicit confirmation!)
function openProfileModal() {
  const arr = selectedArrItems.value;
  if (arr.length === 0) {
    emit('toast', 'None of the selected films are linked to Radarr/Scryer.');
    return;
  }
  bulkModal.value = {
    kind: 'profile',
    title: `Change Quality Profile (${arr.length} ${arr.length === 1 ? 'film' : 'films'})`,
    items: arr,
    targetProfileId: facets.value.profiles[0]?.id ?? '',
    targetMonitored: true,
    triggerSearch: false,
    deleteExistingFiles: false,
    collectionName: '',
    collectionPreview: null,
    loadingPreview: false,
    applying: false,
    error: null,
  };
}

function openMonitoredModal(monitored: boolean) {
  const arr = selectedArrItems.value;
  if (arr.length === 0) {
    emit('toast', 'None of the selected films are linked to Radarr/Scryer.');
    return;
  }
  bulkModal.value = {
    kind: 'monitored',
    title: `${monitored ? 'Monitor' : 'Unmonitor'} ${arr.length} ${arr.length === 1 ? 'film' : 'films'}`,
    items: arr,
    targetProfileId: '',
    targetMonitored: monitored,
    triggerSearch: false,
    deleteExistingFiles: false,
    collectionName: '',
    collectionPreview: null,
    loadingPreview: false,
    applying: false,
    error: null,
  };
}

function openTransferProfilesModal() {
  const list = selectedTransferSwitchable.value;
  if (list.length === 0) {
    emit('toast', 'No selected films have a mapped Transfer profile change pending.');
    return;
  }
  bulkModal.value = {
    kind: 'transfer_profiles',
    title: `Apply Recommended Transfer Profiles (${list.length})`,
    items: list,
    targetProfileId: '',
    targetMonitored: true,
    triggerSearch: false,
    deleteExistingFiles: false,
    collectionName: '',
    collectionPreview: null,
    loadingPreview: false,
    applying: false,
    error: null,
  };
}

function openCollectionModal() {
  const list = selectedItems.value;
  if (list.length === 0) return;
  bulkModal.value = {
    kind: 'collection',
    title: `Add ${list.length} ${list.length === 1 ? 'film' : 'films'} to Jellyfin Collection`,
    items: list,
    targetProfileId: '',
    targetMonitored: true,
    triggerSearch: false,
    deleteExistingFiles: false,
    collectionName: props.existingCollections[0] ?? '',
    collectionPreview: null,
    loadingPreview: false,
    applying: false,
    error: null,
  };
}

async function previewCollectionTarget() {
  const m = bulkModal.value;
  if (!m || m.kind !== 'collection') return;
  const name = m.collectionName.trim();
  if (!name) {
    m.error = 'Enter a Jellyfin collection name first.';
    return;
  }
  m.loadingPreview = true;
  m.error = null;
  try {
    m.collectionPreview = await addItemsToJellyfinCollection({
      collection_name: name,
      imdb_ids: m.items.map((i) => i.imdb_id),
      confirm: false,
    });
  } catch (err) {
    m.error = err instanceof Error ? err.message : String(err);
  } finally {
    m.loadingPreview = false;
  }
}

async function confirmBulkModal() {
  const m = bulkModal.value;
  if (!m || m.applying) return;
  m.applying = true;
  m.error = null;

  try {
    if (m.kind === 'profile') {
      if (!m.targetProfileId) {
        m.error = 'Choose a target Quality Profile.';
        m.applying = false;
        return;
      }
      const targetName =
        facets.value.profiles.find((p) => p.id === m.targetProfileId)?.name ??
        `Profile #${m.targetProfileId}`;
      const willDelete = m.deleteExistingFiles && bulkBlockedDowngradeItems.value.length > 0;
      const blockedIds = new Set(bulkBlockedDowngradeItems.value.map((b) => b.imdb_id));
      const res = await applyQualityProfile(
        m.items.map((it) => ({
          imdb_id: it.imdb_id,
          arr_id: it.library.arr_id!,
          profile_id: m.targetProfileId,
          profile_name: targetName,
          target: it.library.arr_source ?? undefined,
          delete_existing_file: willDelete && blockedIds.has(it.imdb_id),
        })),
        true,
        m.triggerSearch || willDelete,
      );
      const itemWarnings = res.results.filter((r) => r.error).length;
      if (res.failed > 0 || res.search_error || itemWarnings > 0) {
        const firstErr =
          res.search_error ??
          res.results.find((r) => r.error)?.error ??
          `${res.failed} update(s) failed`;
        m.error = `Switched ${res.updated} (${res.failed} failed${res.files_deleted > 0 ? `, ${res.files_deleted} removed` : ''}): ${firstErr}`;
        m.applying = false;
        emit('mutated');
        await fetchPage();
        return;
      }
      bulkModal.value = null;
      clearSelection();
      const delSuffix = res.files_deleted > 0 ? ` · ${res.files_deleted} file(s) removed` : '';
      const searchSuffix = res.search_triggered ? ' · search triggered' : '';
      emit('toast', `Switched ${res.updated} film(s) to ${targetName}${delSuffix}${searchSuffix}.`);
      emit('mutated');
      await fetchPage();
    } else if (m.kind === 'transfer_profiles') {
      const willDelete = m.deleteExistingFiles && bulkBlockedDowngradeItems.value.length > 0;
      const blockedIds = new Set(bulkBlockedDowngradeItems.value.map((b) => b.imdb_id));
      const res = await applyQualityProfile(
        m.items.map((it) => ({
          imdb_id: it.imdb_id,
          arr_id: it.library.arr_id!,
          profile_id: it.recommended_profile_id!,
          profile_name: it.recommended_profile_name ?? undefined,
          target: it.library.arr_source ?? undefined,
          delete_existing_file: willDelete && blockedIds.has(it.imdb_id),
        })),
        true,
        m.triggerSearch || willDelete,
      );
      const itemWarnings = res.results.filter((r) => r.error).length;
      if (res.failed > 0 || res.search_error || itemWarnings > 0) {
        const firstErr =
          res.search_error ??
          res.results.find((r) => r.error)?.error ??
          `${res.failed} update(s) failed`;
        m.error = `Updated ${res.updated} (${res.failed} failed${res.files_deleted > 0 ? `, ${res.files_deleted} removed` : ''}): ${firstErr}`;
        m.applying = false;
        emit('mutated');
        await fetchPage();
        return;
      }
      bulkModal.value = null;
      clearSelection();
      const delSuffix = res.files_deleted > 0 ? ` · ${res.files_deleted} file(s) removed` : '';
      const searchSuffix = res.search_triggered ? ' · search triggered' : '';
      emit(
        'toast',
        `Applied recommended transfer profiles to ${res.updated} film(s)${delSuffix}${searchSuffix}.`,
      );
      emit('mutated');
      await fetchPage();
    } else if (m.kind === 'monitored') {
      const res = await setMonitoredBatch({
        items: m.items.map((it) => ({
          imdb_id: it.imdb_id,
          arr_id: it.library.arr_id!,
          target: it.library.arr_source ?? undefined,
        })),
        monitored: m.targetMonitored,
        confirm: true,
      });
      bulkModal.value = null;
      clearSelection();
      const verb = m.targetMonitored ? 'Monitored' : 'Unmonitored';
      emit(
        'toast',
        res.failed === 0
          ? `${verb} ${res.updated} film(s) in Radarr/Scryer.`
          : `${verb} ${res.updated} film(s) (${res.failed} failed).`,
      );
      emit('mutated');
      await fetchPage();
    } else if (m.kind === 'collection') {
      const name = m.collectionName.trim();
      if (!name) {
        m.error = 'Enter a Jellyfin collection name.';
        m.applying = false;
        return;
      }
      const res = await addItemsToJellyfinCollection({
        collection_name: name,
        imdb_ids: m.items.map((it) => it.imdb_id),
        confirm: true,
      });
      bulkModal.value = null;
      clearSelection();
      emit('toast', res.message);
      emit('mutated');
    }
  } catch (err) {
    m.error = err instanceof Error ? err.message : String(err);
  } finally {
    if (bulkModal.value) bulkModal.value.applying = false;
  }
}

function handleKeydown(ev: KeyboardEvent) {
  if (document.querySelector('[aria-modal="true"]')) return;
  if (
    ev.key === '/' &&
    !ev.metaKey &&
    !ev.ctrlKey &&
    !ev.altKey &&
    document.activeElement?.tagName !== 'INPUT' &&
    document.activeElement?.tagName !== 'TEXTAREA' &&
    document.activeElement?.tagName !== 'SELECT'
  ) {
    ev.preventDefault();
    searchInputRef.value?.focus();
  }
}

const statusOptions: Array<{ id: StatusKey; label: string }> = [
  { id: 'all', label: 'All' },
  { id: 'on_disk', label: 'On Disk' },
  { id: 'missing', label: 'Truly Missing' },
  { id: 'upcoming', label: 'Upcoming' },
  { id: 'downloading', label: 'Downloading' },
  { id: 'unmonitored', label: 'Unmonitored' },
  { id: 'below_4k', label: 'Below 4K' },
];

const watchOptions: Array<{ id: WatchKey; label: string }> = [
  { id: 'all', label: 'All Watch' },
  { id: 'unwatched', label: 'Unwatched' },
  { id: 'watched', label: 'Watched' },
  { id: 'favorites', label: 'Favorites' },
];

const qualitySourceOptions: Array<{ id: QualitySourceKey; label: string }> = [
  { id: 'remux', label: 'Remux' },
  { id: 'bluray', label: 'Bluray' },
  { id: 'webdl', label: 'WEB-DL' },
  { id: 'webrip', label: 'WEBRip' },
  { id: 'hdtv_sd', label: 'HDTV / SD' },
];

const sortDirectionLabel = computed(() => {
  if (sort.value === 'quality') return dir.value === 'desc' ? 'Best First' : 'Lowest First';
  if (sort.value === 'title') return dir.value === 'asc' ? 'A → Z' : 'Z → A';
  return dir.value === 'desc' ? 'High → Low' : 'Low → High';
});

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
  window.addEventListener('keydown', handleKeydown);
  setupSentinelObserver();
  void fetchPage(false);
});

onUnmounted(() => {
  window.removeEventListener('keydown', handleKeydown);
  sentinelObserver?.disconnect();
  controller?.abort();
  if (searchTimer) clearTimeout(searchTimer);
});
</script>

<template>
  <div class="space-y-3.5 pb-16">
    <!-- Top Search + Sort + View + Select Controls -->
    <div class="flex flex-col lg:flex-row lg:items-center gap-2.5">
      <div class="relative flex-1 min-w-0">
        <input
          ref="searchInputRef"
          v-model="searchQuery"
          type="search"
          aria-label="Search library"
          placeholder="Search library by title, director, quality (Remux), edition, or tag…"
          class="w-full h-9 pl-3.5 pr-9 rounded-full bg-zinc-900/90 border border-zinc-800 text-xs text-zinc-100 placeholder-zinc-500 focus:border-zinc-600"
        />
        <span
          class="pointer-events-none absolute right-3 top-1/2 -translate-y-1/2 text-[10px] font-mono text-zinc-500 border border-zinc-700/80 rounded px-1"
        >
          /
        </span>
      </div>

      <div class="flex flex-wrap items-center gap-2 shrink-0">
        <!-- Multi-Sort -->
        <div class="inline-flex items-center h-9 rounded-full border border-zinc-800 bg-zinc-900/90 overflow-hidden">
          <select
            :value="sort"
            @change="onSortDropdownChange(($event.target as HTMLSelectElement).value as SortKey)"
            aria-label="Sort library"
            class="h-full pl-3 pr-2 bg-transparent text-xs text-zinc-200 cursor-pointer"
          >
            <option value="title">Title (A–Z)</option>
            <option value="quality">Downloaded Quality</option>
            <option value="composite">Composite Score</option>
            <option value="imdb">IMDb Rating</option>
            <option value="size">File Size</option>
            <option value="year">Release Year</option>
            <option value="runtime">Runtime</option>
            <option value="added">Recently Added</option>
          </select>
          <button
            type="button"
            @click="toggleDirection"
            :title="`Toggle sort direction (${sortDirectionLabel})`"
            class="h-full px-2.5 border-l border-zinc-800 text-[11px] text-zinc-300 hover:bg-zinc-800 hover:text-zinc-100 transition cursor-pointer whitespace-nowrap"
          >
            {{ dir === 'asc' ? '↑' : '↓' }} {{ sortDirectionLabel }}
          </button>
        </div>

        <!-- Advanced Facets Toggle -->
        <button
          type="button"
          @click="showMoreFilters = !showMoreFilters"
          class="h-9 px-3.5 inline-flex items-center gap-1.5 rounded-full border text-xs font-medium transition cursor-pointer"
          :class="
            showMoreFilters || activeAdvancedFilterCount > 0
              ? 'border-zinc-500 bg-zinc-800 text-zinc-100'
              : 'border-zinc-800 bg-zinc-900/90 text-zinc-300 hover:border-zinc-700'
          "
        >
          <span>Quality &amp; Facets</span>
          <span
            v-if="activeAdvancedFilterCount > 0"
            class="px-1.5 py-0.5 rounded-full bg-zinc-100 text-zinc-950 text-[10px] font-semibold tabular-nums leading-none"
          >
            {{ activeAdvancedFilterCount }}
          </span>
        </button>

        <!-- Safe Bulk Select Toggle -->
        <button
          type="button"
          @click="toggleSelectMode"
          class="h-9 px-3.5 inline-flex items-center gap-1.5 rounded-full border text-xs font-medium transition cursor-pointer"
          :class="
            selectMode
              ? 'border-emerald-500/60 bg-emerald-500/15 text-emerald-200'
              : 'border-zinc-800 bg-zinc-900/90 text-zinc-300 hover:border-zinc-700'
          "
        >
          <span>{{ selectMode ? `Selecting (${selectedItems.length})` : 'Select' }}</span>
        </button>

        <!-- Grid / Table View Mode Toggle -->
        <div class="inline-flex items-center h-9 p-0.5 rounded-full border border-zinc-800 bg-zinc-900/90">
          <button
            type="button"
            @click="viewMode = 'grid'"
            class="h-8 px-3 rounded-full text-xs font-medium transition cursor-pointer"
            :class="viewMode === 'grid' ? 'bg-zinc-100 text-zinc-950' : 'text-zinc-400 hover:text-zinc-200'"
          >
            Grid
          </button>
          <button
            type="button"
            @click="viewMode = 'table'"
            class="h-8 px-3 rounded-full text-xs font-medium transition cursor-pointer"
            :class="viewMode === 'table' ? 'bg-zinc-100 text-zinc-950' : 'text-zinc-400 hover:text-zinc-200'"
          >
            Table
          </button>
        </div>
      </div>
    </div>

    <!-- Primary Composable Filter Bar (Status + Watch + Quick Quality Chips) -->
    <div class="flex flex-wrap items-center gap-2">
      <!-- Status segmented pills -->
      <div class="flex items-center gap-1 overflow-x-auto max-w-full pb-0.5">
        <button
          v-for="opt in statusOptions"
          :key="opt.id"
          type="button"
          @click="status = opt.id"
          class="h-7 px-3 rounded-full border text-[11px] font-medium whitespace-nowrap transition cursor-pointer"
          :class="
            status === opt.id
              ? 'bg-zinc-100 border-zinc-100 text-zinc-950'
              : 'bg-zinc-900/80 border-zinc-800 text-zinc-300 hover:border-zinc-700'
          "
        >
          {{ opt.label }}
        </button>
      </div>

      <span class="hidden sm:inline h-4 w-px bg-zinc-800" />

      <!-- Watch state pills -->
      <div class="flex items-center gap-1 overflow-x-auto max-w-full pb-0.5">
        <button
          v-for="opt in watchOptions"
          :key="opt.id"
          type="button"
          @click="watchFilter = opt.id"
          class="h-7 px-2.5 rounded-full border text-[11px] font-medium whitespace-nowrap transition cursor-pointer"
          :class="
            watchFilter === opt.id
              ? 'bg-zinc-100 border-zinc-100 text-zinc-950'
              : 'bg-zinc-900/80 border-zinc-800 text-zinc-300 hover:border-zinc-700'
          "
        >
          {{ opt.label }}
        </button>
      </div>

      <span class="hidden sm:inline h-4 w-px bg-zinc-800" />

      <!-- Quick HDR / Atmos toggle chips -->
      <button
        type="button"
        @click="hdrOnly = !hdrOnly"
        class="h-7 px-2.5 rounded-full border text-[11px] font-medium whitespace-nowrap transition cursor-pointer"
        :class="
          hdrOnly
            ? 'bg-amber-500/20 border-amber-400/50 text-amber-200'
            : 'bg-zinc-900/80 border-zinc-800 text-zinc-300 hover:border-zinc-700'
        "
      >
        DV / HDR
      </button>
      <button
        type="button"
        @click="atmosOnly = !atmosOnly"
        class="h-7 px-2.5 rounded-full border text-[11px] font-medium whitespace-nowrap transition cursor-pointer"
        :class="
          atmosOnly
            ? 'bg-sky-500/20 border-sky-400/50 text-sky-200'
            : 'bg-zinc-900/80 border-zinc-800 text-zinc-300 hover:border-zinc-700'
        "
      >
        Atmos / DTS:X
      </button>
      <button
        type="button"
        @click="missingSubtitles = !missingSubtitles"
        class="h-7 px-2.5 rounded-full border text-[11px] font-medium whitespace-nowrap transition cursor-pointer"
        :class="
          missingSubtitles
            ? 'bg-rose-500/20 border-rose-400/50 text-rose-200'
            : 'bg-zinc-900/80 border-zinc-800 text-zinc-300 hover:border-zinc-700'
        "
      >
        Missing Subtitles
      </button>

      <button
        v-if="hasAnyFilter"
        type="button"
        @click="resetAllFilters"
        class="h-7 px-2.5 rounded-full text-[11px] text-zinc-400 hover:text-zinc-100 underline underline-offset-2 cursor-pointer ml-auto"
      >
        Reset filters
      </button>
    </div>

    <!-- Expandable Faceted Quality / Storage / Audit / Metadata Drawer -->
    <section
      v-if="showMoreFilters"
      class="rounded-2xl border border-zinc-800/80 bg-zinc-900/45 p-3.5 space-y-3"
    >
      <!-- Row 1: Downloaded Quality Source chips + Resolution -->
      <div class="flex flex-wrap items-center gap-2">
        <span class="text-[11px] font-medium text-zinc-400 mr-1">Downloaded Source:</span>
        <button
          v-for="src in qualitySourceOptions"
          :key="src.id"
          type="button"
          @click="qualitySource = qualitySource === src.id ? '' : src.id"
          class="h-7 px-2.5 rounded-full border text-[11px] font-medium transition cursor-pointer"
          :class="
            qualitySource === src.id
              ? 'bg-emerald-500/20 border-emerald-400/50 text-emerald-200'
              : 'bg-zinc-950/70 border-zinc-800 text-zinc-300 hover:border-zinc-700'
          "
        >
          {{ src.label }}
        </button>

        <span class="hidden sm:inline h-4 w-px bg-zinc-800 mx-1" />

        <span class="text-[11px] font-medium text-zinc-400">Resolution:</span>
        <select
          v-model="resolution"
          aria-label="Filter by resolution"
          class="h-7 px-2.5 rounded-full bg-zinc-950 border border-zinc-800 text-xs text-zinc-200"
        >
          <option value="">Any Resolution</option>
          <option value="2160p">2160p (4K)</option>
          <option value="1080p">1080p</option>
          <option value="sd_720p">≤720p / SD</option>
        </select>
      </div>

      <!-- Row 2: Profile, Audit Flags, Genre (+ Exclude), Jellyfin Tag, Numeric Ranges -->
      <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-2.5 text-xs">
        <label class="flex flex-col gap-1">
          <span class="text-[10px] uppercase tracking-wider text-zinc-500">Quality Profile</span>
          <select
            v-model="profileId"
            class="h-8 px-2.5 rounded-lg bg-zinc-950 border border-zinc-800 text-xs text-zinc-200"
          >
            <option value="">All Profiles</option>
            <option v-for="p in facets.profiles" :key="p.id" :value="p.id">
              {{ p.name }} ({{ p.count }})
            </option>
          </select>
        </label>

        <label class="flex flex-col gap-1">
          <span class="text-[10px] uppercase tracking-wider text-zinc-500">Transfer / Audit Flag</span>
          <select
            v-model="auditFlag"
            class="h-8 px-2.5 rounded-lg bg-zinc-950 border border-zinc-800 text-xs text-zinc-200"
          >
            <option value="">All Films</option>
            <option value="any">Any Actionable Issue</option>
            <option value="botched_4k">Botched 4K (Stay 1080p)</option>
            <option value="no_official_4k">No Official 4K (Fake-4K Risk)</option>
            <option value="edition_mismatch">Edition Mismatch</option>
            <option value="original_audio_missing">Original Audio Missing</option>
            <option value="below_hd">Non-HD (&lt;1080p)</option>
            <option value="upgrade_worthy">4K Reference Upgrade</option>
            <option value="space_saver">1080p Space-Saver</option>
            <option value="wrong_profile">Wrong Profile (File OK)</option>
            <option value="audio_or_hdr_note">Audio / HDR / IMAX Note</option>
          </select>
        </label>

        <div class="flex flex-col gap-1">
          <div class="flex items-center justify-between">
            <span class="text-[10px] uppercase tracking-wider text-zinc-500">Genre</span>
            <label class="inline-flex items-center gap-1 text-[10px] text-zinc-400 cursor-pointer">
              <input v-model="excludeGenre" type="checkbox" class="rounded border-zinc-700 bg-zinc-900" />
              <span>Exclude</span>
            </label>
          </div>
          <select
            v-model="genre"
            aria-label="Filter by genre"
            class="h-8 px-2.5 rounded-lg bg-zinc-950 border border-zinc-800 text-xs text-zinc-200"
          >
            <option value="">All Genres</option>
            <option v-for="g in facets.genres" :key="g" :value="g">{{ g }}</option>
          </select>
        </div>

        <label class="flex flex-col gap-1">
          <span class="text-[10px] uppercase tracking-wider text-zinc-500">Jellyfin Tag</span>
          <select
            v-model="tag"
            class="h-8 px-2.5 rounded-lg bg-zinc-950 border border-zinc-800 text-xs text-zinc-200"
          >
            <option value="">All Tags</option>
            <option v-for="t in facets.tags" :key="t" :value="t">#{{ t }}</option>
          </select>
        </label>
      </div>

      <!-- Row 3: Min Size (GB), Year Range, Score Range -->
      <div class="grid grid-cols-1 sm:grid-cols-3 gap-2.5 text-xs">
        <label class="flex flex-col gap-1">
          <span class="text-[10px] uppercase tracking-wider text-zinc-500">Min File Size (GB)</span>
          <input
            v-model="minSizeGb"
            type="number"
            min="0"
            step="1"
            placeholder="e.g. 20"
            class="h-8 px-2.5 rounded-lg bg-zinc-950 border border-zinc-800 text-xs text-zinc-200 placeholder-zinc-600"
          />
        </label>

        <div class="flex flex-col gap-1">
          <span class="text-[10px] uppercase tracking-wider text-zinc-500">Release Year</span>
          <div class="flex items-center gap-1.5">
            <input
              v-model="yearMin"
              type="number"
              aria-label="Release year from"
              placeholder="From"
              class="w-full h-8 px-2.5 rounded-lg bg-zinc-950 border border-zinc-800 text-xs text-zinc-200 placeholder-zinc-600"
            />
            <span class="text-zinc-600">–</span>
            <input
              v-model="yearMax"
              type="number"
              aria-label="Release year to"
              placeholder="To"
              class="w-full h-8 px-2.5 rounded-lg bg-zinc-950 border border-zinc-800 text-xs text-zinc-200 placeholder-zinc-600"
            />
          </div>
        </div>

        <div class="flex flex-col gap-1">
          <span class="text-[10px] uppercase tracking-wider text-zinc-500">Composite Score (0–100)</span>
          <div class="flex items-center gap-1.5">
            <input
              v-model="minScore"
              type="number"
              min="0"
              max="100"
              aria-label="Minimum composite score"
              placeholder="Min"
              class="w-full h-8 px-2.5 rounded-lg bg-zinc-950 border border-zinc-800 text-xs text-zinc-200 placeholder-zinc-600"
            />
            <span class="text-zinc-600">–</span>
            <input
              v-model="maxScore"
              type="number"
              min="0"
              max="100"
              aria-label="Maximum composite score"
              placeholder="Max"
              class="w-full h-8 px-2.5 rounded-lg bg-zinc-950 border border-zinc-800 text-xs text-zinc-200 placeholder-zinc-600"
            />
          </div>
        </div>
      </div>
    </section>

    <!-- Sticky # A–Z Jump Bar (when sorted by Title A–Z, ignores leading articles "The / A / An") -->
    <div
      v-if="sort === 'title'"
      class="sticky top-14 z-20 rounded-xl border border-zinc-800/90 bg-zinc-950/95 backdrop-blur-md shadow-md px-2 py-1.5 flex items-center gap-1 overflow-x-auto"
    >
      <button
        type="button"
        @click="letter = ''"
        class="h-6 px-2 rounded-md text-[11px] font-medium shrink-0 transition cursor-pointer"
        :class="
          !letter
            ? 'bg-zinc-100 text-zinc-950'
            : 'text-zinc-400 hover:bg-zinc-800 hover:text-zinc-100'
        "
      >
        All
      </button>
      <button
        v-for="ch in ALPHABET"
        :key="ch"
        type="button"
        :disabled="(letterCounts[ch] ?? 0) === 0 && letter !== ch"
        :title="`${ch}: ${letterCounts[ch] ?? 0} film(s)`"
        @click="selectLetter(ch)"
        class="h-6 min-w-[24px] px-1 rounded-md text-[11px] font-medium tabular-nums shrink-0 transition"
        :class="
          letter === ch
            ? 'bg-zinc-100 text-zinc-950 cursor-pointer'
            : (letterCounts[ch] ?? 0) > 0
              ? 'text-zinc-300 hover:bg-zinc-800 hover:text-zinc-100 cursor-pointer'
              : 'text-zinc-700 opacity-45 cursor-not-allowed'
        "
      >
        {{ ch }}
      </button>
    </div>

    <!-- Results Meta + Pagination Top Bar -->
    <div class="flex flex-wrap items-center justify-between gap-2 text-xs text-zinc-400">
      <div class="flex flex-wrap items-center gap-2 tabular-nums">
        <span>
          <strong class="text-zinc-100 font-medium">{{ total.toLocaleString() }}</strong>
          <span v-if="total !== libraryTotal"> of {{ libraryTotal.toLocaleString() }}</span>
          {{ total === 1 ? 'film' : 'films' }}
        </span>
        <span v-if="filteredTotalBytes > 0" class="text-zinc-600">·</span>
        <span v-if="filteredTotalBytes > 0">{{ formatBytesGb(filteredTotalBytes) }}</span>
        <span v-if="letter" class="text-zinc-600">·</span>
        <span v-if="letter" class="text-zinc-200">
          Letter <strong class="font-semibold">{{ letter }}</strong> (ignoring The / A / An)
        </span>
        <span v-if="selectMode" class="text-emerald-300/90 text-[11px]">
          · Tip: Shift+Click selects a range
        </span>
      </div>

      <div class="flex items-center gap-2 tabular-nums">
        <select
          v-model="pageMode"
          aria-label="Pagination mode and items per page"
          class="h-7 pl-2.5 pr-6 rounded-full border border-zinc-800 bg-zinc-900 text-[11px] text-zinc-300 cursor-pointer"
        >
          <option value="20">20 / page</option>
          <option value="60">60 / page</option>
          <option value="100">100 / page</option>
          <option value="infinite">Infinite scroll</option>
        </select>

        <template v-if="!isInfiniteMode && totalPages > 1">
          <button
            type="button"
            :disabled="currentPage <= 1"
            @click="goPage(currentPage - 1)"
            class="h-7 px-2.5 rounded-full border border-zinc-800 bg-zinc-900 text-zinc-300 hover:bg-zinc-800 disabled:opacity-35 cursor-pointer"
          >
            Prev
          </button>
          <span class="px-1.5 text-[11px] text-zinc-400">{{ currentPage }} / {{ totalPages }}</span>
          <button
            type="button"
            :disabled="currentPage >= totalPages"
            @click="goPage(currentPage + 1)"
            class="h-7 px-2.5 rounded-full border border-zinc-800 bg-zinc-900 text-zinc-300 hover:bg-zinc-800 disabled:opacity-35 cursor-pointer"
          >
            Next
          </button>
        </template>
        <span v-else-if="isInfiniteMode && total > 0" class="text-[11px] text-zinc-500">
          Showing {{ items.length.toLocaleString() }} / {{ total.toLocaleString() }}
        </span>
      </div>
    </div>

    <div
      v-if="errorMsg"
      class="rounded-xl border border-rose-500/30 bg-rose-500/10 px-4 py-3 text-xs text-rose-200"
    >
      {{ errorMsg }}
    </div>

    <!-- Loading Skeleton -->
    <div
      v-if="loading && items.length === 0"
      class="grid grid-cols-2 md:grid-cols-4 lg:grid-cols-5 gap-3.5"
    >
      <div
        v-for="n in 10"
        :key="n"
        class="rounded-2xl border border-zinc-800/70 bg-zinc-900/40 overflow-hidden animate-pulse"
      >
        <div class="aspect-[2/3] bg-zinc-800/50" />
        <div class="p-3 space-y-2">
          <div class="h-3.5 w-3/4 rounded bg-zinc-800/70" />
          <div class="h-3 w-1/2 rounded bg-zinc-800/50" />
        </div>
      </div>
    </div>

    <!-- Empty State -->
    <div
      v-else-if="items.length === 0"
      class="rounded-2xl border border-zinc-800/80 bg-zinc-900/35 p-10 text-center space-y-2"
    >
      <p class="text-sm font-medium text-zinc-200">No library films match these filters</p>
      <p class="text-xs text-zinc-400">
        {{
          libraryTotal === 0
            ? 'Connect Radarr, Scryer, or Jellyfin in Settings and click Sync Library to populate your library.'
            : 'Try clearing a filter, switching letter, or resetting your facets.'
        }}
      </p>
      <button
        v-if="hasAnyFilter"
        type="button"
        @click="resetAllFilters"
        class="mt-2 h-8 px-4 rounded-full bg-zinc-100 text-zinc-950 text-xs font-medium cursor-pointer"
      >
        Reset All Filters
      </button>
    </div>

    <!-- VIEW MODE 1: POSTER GRID (DEFAULT) -->
    <div
      v-else-if="viewMode === 'grid'"
      class="grid grid-cols-2 md:grid-cols-4 lg:grid-cols-5 gap-3.5"
      :class="loading ? 'opacity-70 transition-opacity' : ''"
    >
      <article
        v-for="(row, idx) in displayRows"
        :key="row.item.imdb_id"
        v-memo="[row, idx, selectMode, isSelected(row.item.imdb_id)]"
        tabindex="0"
        @click="handleCardClick(row.item, idx, $event)"
        @keydown.enter.self="handleCardClick(row.item, idx, $event as unknown as MouseEvent)"
        @keydown.space.self.prevent="handleCardClick(row.item, idx, $event as unknown as MouseEvent)"
        class="group relative flex flex-col rounded-2xl border overflow-hidden transition cursor-pointer cg-cv-card"
        :class="
          isSelected(row.item.imdb_id)
            ? 'border-emerald-400/80 bg-emerald-500/8 ring-1 ring-emerald-400/50'
            : 'border-zinc-800/80 bg-zinc-900/45 hover:border-zinc-700 hover:bg-zinc-900/75'
        "
      >
        <!-- Poster Frame with Unmistakable Overlay Badges -->
        <div class="relative aspect-[2/3] w-full bg-zinc-900 overflow-hidden">
          <MoviePoster
            :imdb-id="row.item.imdb_id"
            :poster-path="row.item.poster_path"
            :title="row.item.title"
            :year="row.item.year"
            size="w342"
          />

          <!-- Subtle top gradient scrim so badges stay crisp over pure-white posters -->
          <div class="pointer-events-none absolute inset-x-0 top-0 h-14 bg-gradient-to-b from-black/55 via-black/15 to-transparent" />

          <!-- Top-left Composite Score -->
          <span
            class="absolute top-2 left-2 px-1.5 py-0.5 rounded-md border text-[11px] font-semibold tabular-nums cg-poster-pill"
            :class="posterScoreClass(row.item.composite_score)"
          >
            {{ formatScore100(row.item.composite_score) }}
          </span>

          <!-- Top-right Color-Coded Status Indicator -->
          <span
            class="absolute top-2 right-2 inline-flex items-center gap-1 px-2 py-0.5 rounded-full border text-[10px] font-semibold"
            :class="row.status.posterCls"
          >
            <span class="h-1.5 w-1.5 rounded-full" :class="row.status.dot" />
            <span>{{ row.status.label }}</span>
          </span>

          <!-- Bottom-left Watched / Favorite indicator -->
          <div class="absolute bottom-2 left-2 flex items-center gap-1">
            <span
              v-if="row.item.library.watched"
              title="Watched"
              class="px-1.5 py-0.5 rounded-md border border-emerald-400/50 text-[10px] font-medium cg-poster-pill cg-scrim-emerald"
            >
              ✓ Watched
            </span>
            <span
              v-if="row.item.library.jellyfin_favorite"
              title="Favorite"
              class="px-1.5 py-0.5 rounded-md border border-amber-400/50 text-[10px] cg-poster-pill cg-scrim-amber"
            >
              ★
            </span>
          </div>

          <!-- Bottom-right Selection Checkbox (visible in Select Mode) -->
          <button
            v-if="selectMode"
            type="button"
            @click.stop="toggleItemSelection(row.item, idx, $event)"
            :aria-label="`Select ${row.item.title}`"
            class="absolute bottom-2 right-2 h-6 w-6 rounded-md border flex items-center justify-center text-xs font-bold transition cursor-pointer"
            :class="
              isSelected(row.item.imdb_id)
                ? 'bg-emerald-400 border-emerald-300 text-zinc-950'
                : 'bg-zinc-950/85 border-zinc-500 text-transparent hover:border-zinc-200'
            "
          >
            ✓
          </button>
        </div>

        <!-- Card Body -->
        <div class="p-2.5 flex-1 flex flex-col gap-1.5 min-w-0">
          <div>
            <h3 class="text-xs font-semibold text-zinc-100 truncate leading-snug" :title="row.item.title">
              {{ row.item.title }}
            </h3>
            <div class="flex items-center gap-1 text-[11px] text-zinc-400 truncate mt-0.5">
              <span class="tabular-nums shrink-0">{{ row.item.year ?? '—' }}</span>
              <template v-if="row.item.director">
                <span class="text-zinc-600">·</span>
                <RouterLink
                  :to="{ name: 'person', params: { tmdbId: row.item.director.tmdb_person_id } }"
                  @click.stop
                  class="truncate hover:text-zinc-100 hover:underline"
                >
                  {{ row.item.director.name }}
                </RouterLink>
              </template>
            </div>
          </div>

          <!-- Compact IMDb / MC / RT Strip (normalized 0–100) -->
          <div class="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[10px] text-zinc-400 tabular-nums">
            <span v-if="row.item.imdb_rating !== null">
              IMDb <strong class="text-zinc-200">{{ formatTenTo100(row.item.imdb_rating) }}</strong>
            </span>
            <span v-if="row.item.metacritic !== null">
              MC <strong class="text-zinc-200">{{ row.item.metacritic }}</strong>
            </span>
            <span v-if="row.item.rt_critic !== null">
              RT <strong class="text-zinc-200">{{ row.item.rt_critic }}</strong>
            </span>
            <span
              v-if="row.item.library.size_on_disk_bytes"
              class="ml-auto text-zinc-300 font-medium"
            >
              {{ formatBytesGb(row.item.library.size_on_disk_bytes) }}
            </span>
          </div>

          <!-- Downloaded Quality + Profile + Edition + Warning Pills -->
          <div class="flex flex-wrap items-center gap-1 mt-auto pt-0.5">
            <span
              v-if="row.quality"
              class="px-1.5 py-0.5 rounded bg-zinc-950/90 border border-zinc-800 text-[10px] text-zinc-200 truncate max-w-full"
              :title="row.quality"
            >
              {{ row.quality }}
            </span>
            <span
              v-if="row.item.library.quality_profile_name"
              class="px-1.5 py-0.5 rounded bg-zinc-900 border border-zinc-800 text-[10px] text-zinc-400 truncate max-w-[115px]"
              :title="`Profile: ${row.item.library.quality_profile_name}`"
            >
              {{ row.item.library.quality_profile_name }}
            </span>
            <span
              v-if="row.edition"
              class="px-1.5 py-0.5 rounded bg-zinc-800/80 border border-zinc-700/80 text-[10px] text-zinc-200 truncate max-w-[115px]"
              :title="row.item.library.file_edition ?? ''"
            >
              {{ row.edition }}
            </span>
            <span
              v-if="row.warning"
              class="px-1.5 py-0.5 rounded border text-[10px] font-medium"
              :class="row.warning.cls"
            >
              {{ row.warning.label }}
            </span>
          </div>

          <!-- Quick Footer Actions -->
          <div class="flex flex-wrap items-center justify-between gap-1.5 pt-1.5 border-t border-zinc-800/70" @click.stop>
            <LibraryActionButton
              :library="row.item.library"
              size="xs"
            />
            <div class="flex items-center gap-1">
              <a
                v-if="row.arrHref"
                :href="row.arrHref"
                target="_blank"
                rel="noopener noreferrer"
                :aria-label="`Open ${row.item.title} in ${row.item.library.arr_source === 'scryer' ? 'Scryer' : 'Radarr'}`"
                :title="`Open in ${row.item.library.arr_source === 'scryer' ? 'Scryer' : 'Radarr'}`"
                class="h-7 w-7 inline-flex items-center justify-center rounded-full border border-zinc-800 bg-zinc-950/80 hover:bg-zinc-800 text-xs text-zinc-400 hover:text-zinc-100 transition"
              >
                ↗
              </a>
              <button
                type="button"
                @click="router.push({ name: 'thread', params: { imdbId: row.item.imdb_id } })"
                class="h-7 px-2.5 rounded-full border border-zinc-800 bg-zinc-950/80 hover:bg-zinc-800 text-[11px] text-zinc-300 hover:text-zinc-100 transition cursor-pointer"
              >
                Threads
              </button>
            </div>
          </div>
        </div>
      </article>
    </div>

    <!-- VIEW MODE 2: COMPACT SPREADSHEET TABLE -->
    <div
      v-else
      class="rounded-2xl border border-zinc-800/80 bg-zinc-900/35 overflow-x-auto"
      :class="loading ? 'opacity-70 transition-opacity' : ''"
    >
      <table class="w-full text-left border-collapse text-xs">
        <thead>
          <tr class="border-b border-zinc-800 text-[10px] uppercase tracking-wider text-zinc-400 bg-zinc-950/60">
            <th v-if="selectMode" class="py-2.5 pl-2.5 pr-1 w-7">
              <input
                type="checkbox"
                :checked="items.length > 0 && items.every((i) => isSelected(i.imdb_id))"
                @change="
                  items.every((i) => isSelected(i.imdb_id)) ? clearSelection() : selectCurrentPage()
                "
                aria-label="Select page"
                class="rounded border-zinc-700 bg-zinc-900 cursor-pointer"
              />
            </th>
            <th class="py-2.5 pl-3 pr-2">
              <button type="button" @click="setSort('title')" class="hover:text-zinc-100 cursor-pointer">
                Title {{ sort === 'title' ? (dir === 'asc' ? '↑' : '↓') : '' }}
              </button>
            </th>
            <th class="py-2.5 px-2 whitespace-nowrap">
              <button type="button" @click="setSort('composite')" class="hover:text-zinc-100 cursor-pointer">
                Score {{ sort === 'composite' ? (dir === 'asc' ? '↑' : '↓') : '' }}
              </button>
            </th>
            <th class="py-2.5 px-2 whitespace-nowrap">
              <button type="button" @click="setSort('quality')" class="hover:text-zinc-100 cursor-pointer">
                Quality / Status {{ sort === 'quality' ? (dir === 'asc' ? '↑' : '↓') : '' }}
              </button>
            </th>
            <th class="py-2.5 px-2 whitespace-nowrap text-right">
              <button type="button" @click="setSort('size')" class="hover:text-zinc-100 cursor-pointer">
                Size {{ sort === 'size' ? (dir === 'asc' ? '↑' : '↓') : '' }}
              </button>
            </th>
            <th class="py-2.5 px-2 whitespace-nowrap">Profile</th>
            <th class="py-2.5 px-2 whitespace-nowrap">Cut</th>
            <th class="py-2.5 px-1.5 whitespace-nowrap text-center">Seen</th>
            <th class="py-2.5 px-2 whitespace-nowrap">Audit</th>
            <th class="py-2.5 pl-1.5 pr-3 text-right whitespace-nowrap">Actions</th>
          </tr>
        </thead>
        <tbody class="divide-y divide-zinc-800/60">
          <tr
            v-for="(row, idx) in displayRows"
            :key="row.item.imdb_id"
            v-memo="[row, idx, selectMode, isSelected(row.item.imdb_id)]"
            tabindex="0"
            @click="handleCardClick(row.item, idx, $event)"
            @keydown.enter.self="handleCardClick(row.item, idx, $event as unknown as MouseEvent)"
            @keydown.space.self.prevent="handleCardClick(row.item, idx, $event as unknown as MouseEvent)"
            class="transition cursor-pointer cg-cv-row"
            :class="
              isSelected(row.item.imdb_id)
                ? 'bg-emerald-500/10'
                : 'hover:bg-zinc-900/75'
            "
          >
            <td v-if="selectMode" class="py-2 pl-2.5 pr-1" @click.stop>
              <input
                type="checkbox"
                :aria-label="`Select ${row.item.title}`"
                :checked="isSelected(row.item.imdb_id)"
                @click="toggleItemSelection(row.item, idx, $event)"
                class="rounded border-zinc-700 bg-zinc-900 cursor-pointer"
              />
            </td>

            <!-- Thumb + Title / Year / Director -->
            <td class="py-2 pl-3 pr-2 min-w-[180px] max-w-[240px]">
              <div class="flex items-center gap-2">
                <div class="w-7 aspect-[2/3] rounded overflow-hidden shrink-0">
                  <MoviePoster
                    :imdb-id="row.item.imdb_id"
                    :poster-path="row.item.poster_path"
                    :title="row.item.title"
                    :year="row.item.year"
                    size="w185"
                    compact
                  />
                </div>
                <div class="min-w-0">
                  <div class="font-medium text-zinc-100 truncate max-w-[195px]" :title="row.item.title">
                    {{ row.item.title }}
                    <span class="text-zinc-500 font-normal tabular-nums">{{ row.item.year ? `(${row.item.year})` : '' }}</span>
                  </div>
                  <div class="text-[11px] text-zinc-400 truncate max-w-[195px]">
                    <RouterLink
                      v-if="row.item.director"
                      :to="{ name: 'person', params: { tmdbId: row.item.director.tmdb_person_id } }"
                      @click.stop
                      class="hover:text-zinc-100 hover:underline"
                    >
                      {{ row.item.director.name }}
                    </RouterLink>
                    <span v-else>{{ row.item.genres.slice(0, 2).join(', ') || '—' }}</span>
                  </div>
                </div>
              </div>
            </td>

            <!-- Score + compact stacked IMDb / MC / RT -->
            <td class="py-2 px-2 whitespace-nowrap tabular-nums">
              <div class="flex flex-col items-start gap-0.5">
                <span
                  class="px-1.5 py-0.5 rounded border text-[11px] font-semibold leading-tight"
                  :class="scoreTone(row.item.composite_score)"
                >
                  {{ formatScore100(row.item.composite_score) }}
                </span>
                <span
                  v-if="row.item.imdb_rating !== null || row.item.metacritic !== null || row.item.rt_critic !== null"
                  class="text-[10px] text-zinc-500 leading-tight"
                >
                  <template v-if="row.item.imdb_rating !== null">I {{ formatTenTo100(row.item.imdb_rating) }}</template>
                  <template v-if="row.item.metacritic !== null"> · M {{ row.item.metacritic }}</template>
                  <template v-if="row.item.rt_critic !== null"> · R {{ row.item.rt_critic }}</template>
                </span>
              </div>
            </td>

            <!-- Merged Downloaded Quality + Status -->
            <td class="py-2 px-2 whitespace-nowrap max-w-[185px]">
              <span
                v-if="row.item.library.has_file"
                class="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full border text-[11px] font-medium max-w-full"
                :class="row.status.cls"
                :title="row.quality ?? row.status.label"
              >
                <span class="h-1.5 w-1.5 rounded-full shrink-0" :class="row.status.dot" />
                <span class="truncate">{{ row.quality || row.status.label }}</span>
              </span>
              <span
                v-else
                class="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full border text-[10px] font-medium"
                :class="row.status.cls"
              >
                <span class="h-1.5 w-1.5 rounded-full shrink-0" :class="row.status.dot" />
                <span>{{ row.status.label }}</span>
              </span>
            </td>

            <!-- Size GB -->
            <td class="py-2 px-2 whitespace-nowrap text-right tabular-nums text-zinc-300">
              {{ formatBytesGb(row.item.library.size_on_disk_bytes) }}
            </td>

            <!-- Profile -->
            <td
              class="py-2 px-2 whitespace-nowrap text-zinc-300 max-w-[100px] truncate"
              :title="row.item.library.quality_profile_name || ''"
            >
              {{ row.item.library.quality_profile_name || '—' }}
            </td>

            <!-- Cut / Edition -->
            <td class="py-2 px-2 whitespace-nowrap max-w-[96px]">
              <span
                v-if="row.edition"
                class="inline-block px-1.5 py-0.5 rounded bg-zinc-800/80 border border-zinc-700/80 text-[10px] text-zinc-200 truncate max-w-full"
                :title="row.item.library.file_edition ?? ''"
              >
                {{ row.edition }}
              </span>
              <span v-else class="text-zinc-600">—</span>
            </td>

            <!-- Watched -->
            <td class="py-2 px-1.5 text-center whitespace-nowrap">
              <span v-if="row.item.library.watched" class="text-emerald-400 font-semibold" title="Watched">✓</span>
              <span v-else class="text-zinc-700">·</span>
            </td>

            <!-- Transfer Audit Flag -->
            <td class="py-2 px-2 whitespace-nowrap">
              <span
                v-if="row.warning"
                class="px-1.5 py-0.5 rounded border text-[10px] font-medium"
                :class="row.warning.cls"
              >
                {{ row.warning.label }}
              </span>
              <span v-else class="text-zinc-600">—</span>
            </td>

            <!-- Actions -->
            <td class="py-2 pl-1.5 pr-3 text-right whitespace-nowrap" @click.stop>
              <div class="inline-flex items-center gap-1">
                <LibraryActionButton :library="row.item.library" size="xs" />
                <a
                  v-if="row.arrHref"
                  :href="row.arrHref"
                  target="_blank"
                  rel="noopener noreferrer"
                  :aria-label="`Open ${row.item.title} in ${row.item.library.arr_source === 'scryer' ? 'Scryer' : 'Radarr'}`"
                  :title="`Open in ${row.item.library.arr_source === 'scryer' ? 'Scryer' : 'Radarr'}`"
                  class="h-7 w-7 inline-flex items-center justify-center rounded-full border border-zinc-800 bg-zinc-950 hover:bg-zinc-800 text-xs text-zinc-400 hover:text-zinc-100 transition"
                >
                  ↗
                </a>
                <button
                  type="button"
                  @click="router.push({ name: 'thread', params: { imdbId: row.item.imdb_id } })"
                  class="h-7 px-2 rounded-full border border-zinc-800 bg-zinc-950 hover:bg-zinc-800 text-[11px] text-zinc-300 cursor-pointer"
                >
                  Threads
                </button>
              </div>
            </td>
          </tr>
        </tbody>
      </table>
    </div>

    <!-- Bottom Pagination / Infinite Scroll Sentinel -->
    <div
      v-if="isInfiniteMode && items.length > 0"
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
        Load more ({{ (total - items.length).toLocaleString() }} remaining)
      </button>
      <span v-else class="text-[11px] text-zinc-500">
        All {{ total.toLocaleString() }} {{ total === 1 ? 'film' : 'films' }} loaded
      </span>
    </div>

    <div v-else-if="!isInfiniteMode && totalPages > 1" class="flex items-center justify-center gap-2 pt-2 text-xs tabular-nums">
      <button
        type="button"
        :disabled="currentPage <= 1"
        @click="goPage(currentPage - 1)"
        class="h-8 px-3.5 rounded-full border border-zinc-800 bg-zinc-900 text-zinc-300 hover:bg-zinc-800 disabled:opacity-35 cursor-pointer"
      >
        Previous
      </button>
      <span class="text-zinc-400">Page {{ currentPage }} of {{ totalPages }}</span>
      <button
        type="button"
        :disabled="currentPage >= totalPages"
        @click="goPage(currentPage + 1)"
        class="h-8 px-3.5 rounded-full border border-zinc-800 bg-zinc-900 text-zinc-300 hover:bg-zinc-800 disabled:opacity-35 cursor-pointer"
      >
        Next
      </button>
    </div>

    <!-- Floating Bottom Bulk-Action Bar (Safe, Explicit Confirmation Required) -->
    <div
      v-if="selectMode"
      class="fixed bottom-4 left-1/2 -translate-x-1/2 z-30 w-[calc(100%-2rem)] max-w-4xl rounded-2xl border border-zinc-700 bg-zinc-950/95 backdrop-blur-md shadow-2xl px-4 py-3 flex flex-wrap items-center justify-between gap-2.5"
    >
      <div class="flex items-center gap-2.5 text-xs">
        <span class="font-semibold text-zinc-100 tabular-nums">
          {{ selectedItems.length }} selected
        </span>
        <span v-if="selectedBytes > 0" class="text-zinc-400 tabular-nums">
          · {{ formatBytesGb(selectedBytes) }}
        </span>
        <button
          type="button"
          @click="selectCurrentPage"
          class="text-xs text-zinc-300 hover:text-zinc-100 underline underline-offset-2 cursor-pointer"
        >
          Select Page
        </button>
        <button
          v-if="selectedItems.length > 0"
          type="button"
          @click="clearSelection"
          class="text-xs text-zinc-400 hover:text-zinc-100 underline underline-offset-2 cursor-pointer"
        >
          Clear
        </button>
      </div>

      <div class="flex flex-wrap items-center gap-1.5 text-xs">
        <button
          type="button"
          :disabled="selectedArrItems.length === 0"
          @click="openProfileModal"
          class="h-8 px-3 rounded-full bg-zinc-100 hover:opacity-90 text-zinc-950 font-medium transition cursor-pointer disabled:opacity-35"
        >
          Change Profile
        </button>
        <button
          type="button"
          :disabled="selectedArrItems.length === 0"
          @click="openMonitoredModal(true)"
          class="h-8 px-3 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-zinc-200 font-medium transition cursor-pointer disabled:opacity-35"
        >
          Monitor
        </button>
        <button
          type="button"
          :disabled="selectedArrItems.length === 0"
          @click="openMonitoredModal(false)"
          class="h-8 px-3 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-zinc-200 font-medium transition cursor-pointer disabled:opacity-35"
        >
          Unmonitor
        </button>
        <button
          type="button"
          :disabled="selectedTransferSwitchable.length === 0"
          @click="openTransferProfilesModal"
          class="h-8 px-3 rounded-full border border-amber-500/45 bg-amber-500/12 hover:bg-amber-500/20 text-amber-200 font-medium transition cursor-pointer disabled:opacity-35"
        >
          Apply Transfer Profiles ({{ selectedTransferSwitchable.length }})
        </button>
        <button
          type="button"
          :disabled="selectedItems.length === 0"
          @click="openCollectionModal"
          class="h-8 px-3 rounded-full border border-emerald-500/45 bg-emerald-500/12 hover:bg-emerald-500/20 text-emerald-200 font-medium transition cursor-pointer disabled:opacity-35"
        >
          Add to Jellyfin Collection
        </button>
      </div>
    </div>

    <!-- Mandatory Confirmation Preview Modal for ALL Bulk Writes -->
    <ModalDialog
      :open="!!bulkModal"
      :title="bulkModal?.title ?? ''"
      subtitle="Review exact before → after changes before writing to your media stack."
      :busy="bulkModal?.applying ?? false"
      @close="bulkModal = null"
    >
      <div v-if="bulkModal" class="space-y-4">
        <!-- Profile Picker (kind === 'profile') -->
        <div v-if="bulkModal.kind === 'profile'" class="space-y-1.5">
          <label for="bulk-target-profile" class="text-xs font-medium text-zinc-300">Target Radarr / Scryer Quality Profile</label>
          <select
            id="bulk-target-profile"
            v-model="bulkModal.targetProfileId"
            @change="bulkModal.deleteExistingFiles = false"
            class="w-full h-9 px-3 rounded-xl bg-zinc-900 border border-zinc-700 text-xs text-zinc-100"
          >
            <option v-for="p in facets.profiles" :key="p.id" :value="p.id">
              {{ p.name }} (ID {{ p.id }})
            </option>
          </select>
        </div>

        <!-- Jellyfin Collection Picker (kind === 'collection') -->
        <div v-if="bulkModal.kind === 'collection'" class="space-y-2">
          <label for="bulk-jf-collection" class="text-xs font-medium text-zinc-300">Jellyfin Collection Name</label>
          <div class="flex gap-2">
            <input
              id="bulk-jf-collection"
              v-model="bulkModal.collectionName"
              list="existing-jf-collections"
              type="text"
              placeholder="Collection name (existing or new)…"
              class="flex-1 h-9 px-3 rounded-xl bg-zinc-900 border border-zinc-700 text-xs text-zinc-100 placeholder-zinc-500"
            />
            <datalist id="existing-jf-collections">
              <option v-for="name in existingCollections" :key="name" :value="name" />
            </datalist>
            <button
              type="button"
              :disabled="bulkModal.loadingPreview"
              @click="previewCollectionTarget"
              class="h-9 px-3.5 rounded-xl border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-xs text-zinc-200 font-medium cursor-pointer"
            >
              {{ bulkModal.loadingPreview ? 'Checking…' : 'Preview Match' }}
            </button>
          </div>
          <div
            v-if="bulkModal.collectionPreview"
            class="rounded-xl border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 text-xs text-emerald-200"
          >
            {{ bulkModal.collectionPreview.message }}
          </div>
        </div>

        <div
          v-if="bulkModal.error"
          class="rounded-xl border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-xs text-rose-200"
        >
          {{ bulkModal.error }}
        </div>

        <!-- Opt-in Search Trigger for Profile Switches (OFF by default) -->
        <label
          v-if="bulkModal.kind === 'profile' || bulkModal.kind === 'transfer_profiles'"
          class="flex items-start gap-2.5 rounded-xl border border-zinc-800 bg-zinc-900/55 px-3.5 py-2.5 text-xs text-zinc-300 cursor-pointer select-none"
        >
          <input
            v-model="bulkModal.triggerSearch"
            :disabled="bulkModal.deleteExistingFiles && bulkBlockedDowngradeItems.length > 0"
            type="checkbox"
            class="mt-0.5 rounded border-zinc-700 bg-zinc-950 accent-emerald-400"
          />
          <span>
            <strong class="text-zinc-100 font-medium">Trigger search in Radarr/Scryer after switch</strong>
            <span class="block text-xs text-zinc-400 mt-0.5">
              Off by default. When enabled, fires an immediate movie search for updated titles.
            </span>
          </span>
        </label>

        <!-- Radarr No-Downgrade Notice + Explicit Opt-In File Removal -->
        <div
          v-if="(bulkModal.kind === 'profile' || bulkModal.kind === 'transfer_profiles') && bulkBlockedDowngradeItems.length > 0"
          class="rounded-xl border border-amber-500/35 bg-amber-500/10 p-3.5 space-y-2 text-xs"
        >
          <div class="text-amber-200 leading-relaxed">
            <strong class="font-semibold">Radarr won't auto-downgrade {{ bulkBlockedDowngradeItems.length }} existing {{ bulkBlockedDowngradeItems.length === 1 ? 'file' : 'files' }} on search alone</strong>
            — target profile ranks 2160p/Remux above lower qualities. Drag allowed 1080p (or standard 4K) qualities <em>above</em> unchecked 2160p/Remux in Radarr for zero-deletion auto-swaps, or opt in below:
          </div>
          <label class="flex items-start gap-2.5 rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-xs text-rose-100 cursor-pointer select-none">
            <input
              v-model="bulkModal.deleteExistingFiles"
              @change="bulkModal.deleteExistingFiles && (bulkModal.triggerSearch = true)"
              type="checkbox"
              class="mt-0.5 rounded border-rose-400/50 bg-zinc-950 accent-rose-400"
            />
            <span>
              <strong class="font-semibold text-rose-200">
                Remove existing {{ bulkBlockedDowngradeItems.length }} {{ bulkBlockedDowngradeItems.length === 1 ? 'file' : 'files' }} in Radarr before searching
                <template v-if="bulkBlockedDowngradeBytes > 0">({{ formatBytesGb(bulkBlockedDowngradeBytes) }})</template>
              </strong>
              <span class="block text-[11px] text-rose-200/80 mt-0.5">
                Off by default. Uses Radarr's Recycle Bin if enabled; deletes strictly after switching profile, then searches immediately.
              </span>
            </span>
          </label>
        </div>

        <!-- Affected Movies Preview Table -->
        <div class="rounded-xl border border-zinc-800 overflow-hidden">
          <div class="max-h-64 overflow-y-auto divide-y divide-zinc-800/70">
            <div
              v-for="it in bulkModal.items"
              :key="it.imdb_id"
              class="px-3 py-2 flex items-center justify-between gap-2 text-xs"
            >
              <div class="min-w-0">
                <span class="font-medium text-zinc-100 truncate block">
                  {{ it.title }} <span class="text-zinc-500 font-normal">({{ it.year ?? '—' }})</span>
                </span>
              </div>
              <div class="shrink-0 text-xs text-zinc-400">
                <template v-if="bulkModal.kind === 'profile'">
                  {{ it.library.quality_profile_name || 'Unset' }}
                  <span class="text-zinc-500">→</span>
                  <strong class="text-emerald-300">
                    {{
                      facets.profiles.find((p) => p.id === bulkModal?.targetProfileId)?.name ||
                      `#${bulkModal.targetProfileId}`
                    }}
                  </strong>
                </template>
                <template v-else-if="bulkModal.kind === 'transfer_profiles'">
                  {{ it.library.quality_profile_name || 'Unset' }}
                  <span class="text-zinc-500">→</span>
                  <strong class="text-amber-300">
                    {{ it.recommended_profile_name || `#${it.recommended_profile_id}` }}
                  </strong>
                </template>
                <template v-else-if="bulkModal.kind === 'monitored'">
                  {{ it.library.monitored ? 'Monitored' : 'Unmonitored' }}
                  <span class="text-zinc-500">→</span>
                  <strong :class="bulkModal.targetMonitored ? 'text-emerald-300' : 'text-amber-300'">
                    {{ bulkModal.targetMonitored ? 'Monitored' : 'Unmonitored' }}
                  </strong>
                </template>
                <template v-else>
                  <span :class="it.library.jellyfin_id ? 'text-emerald-300' : 'text-zinc-500'">
                    {{ it.library.jellyfin_id ? 'Matched in Jellyfin' : 'Not in Jellyfin' }}
                  </span>
                </template>
              </div>
            </div>
          </div>
        </div>
      </div>

      <template #footer>
        <button
          type="button"
          :disabled="bulkModal?.applying"
          @click="bulkModal = null"
          class="h-8 px-3.5 rounded-full border border-zinc-700 text-xs text-zinc-300 hover:bg-zinc-800 cursor-pointer disabled:opacity-40"
        >
          Cancel
        </button>
        <button
          type="button"
          :disabled="bulkModal?.applying"
          @click="confirmBulkModal"
          class="h-8 px-4 rounded-full text-xs font-semibold transition cursor-pointer disabled:opacity-45"
          :class="
            bulkModal?.deleteExistingFiles && bulkBlockedDowngradeItems.length > 0
              ? 'bg-rose-500 hover:bg-rose-400 text-zinc-950'
              : 'bg-zinc-100 hover:opacity-90 text-zinc-950'
          "
        >
          {{
            bulkModal?.applying
              ? 'Applying…'
              : bulkModal?.deleteExistingFiles && bulkBlockedDowngradeItems.length > 0
                ? `Switch, Remove ${bulkBlockedDowngradeItems.length} & Search`
                : 'Confirm & Apply'
          }}
        </button>
      </template>
    </ModalDialog>
  </div>
</template>
