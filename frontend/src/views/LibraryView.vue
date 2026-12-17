<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed, defineAsyncComponent, inject, onMounted, onUnmounted, ref, watch } from 'vue';
import { useRouter } from 'vue-router';
import {
  applyQualityProfile,
  browseLibrary,
  deleteJellyfinCollection,
  fetchIncompleteFranchises,
  fetchInteractiveReleases,
  fetchJellyfinCollections,
  fetchRemoteJellyfinCollections,
  fetchTransferAudit,
  fetchTransfers,
  formatBytesGb,
  formatDownloadedQuality,
  formatLibraryStatus,
  formatScore100,
  formatTenTo100,
  grabInteractiveRelease,
  grabMovie,
  importRemoteJellyfinCollection,
  isAbortError,
  isDowngradeBlockedByRadarrOrder,
  loadStorage,
  rescanLibraryMovies,
  safeHttpUrl,
  saveStorage,
  searchMissingMovies,
  syncAllJellyfinCollections,
  syncJellyfinCollection,
  triggerLibrarySync,
  upsertJellyfinCollection,
  type AnnotatedReleaseCandidate,
  type ApplyProfileItem,
  type ApplyProfileResponse,
  type AuditFlagKind,
  type AuditItem,
  type BatchGrabInputItem,
  type DiskHogItem,
  type IncompleteFranchise,
  type InteractiveReleasesResponse,
  type JellyfinCollectionSyncRow,
  type JellyfinSyncMode,
  type LibraryBrowseItem,
  type LibraryTransferAudit,
  type QualityProfileOption,
  type RemoteJellyfinCollectionItem,
  type TransferBrowseItem,
  type TransferBrowseParams,
} from '../api/client';
import LibraryActionButton from '../components/LibraryActionButton.vue';
import LibraryBrowseTab from '../components/LibraryBrowseTab.vue';
import ModalDialog from '../components/ModalDialog.vue';
import MoviePoster from '../components/MoviePoster.vue';
import TransferBadges from '../components/TransferBadges.vue';
import { useMovieGrab } from '../composables/useMovieGrab';
import { LAST_COMPLETED_AT_KEY } from '../keys';

const BatchGrabModal = defineAsyncComponent(() => import('../components/BatchGrabModal.vue'));
const MovieAccordion = defineAsyncComponent(() => import('../components/MovieAccordion.vue'));
const MovieDetailModal = defineAsyncComponent(() => import('../components/MovieDetailModal.vue'));

const LIBRARY_STATE_KEY = 'cinegraph.library.state.v2';

type LibraryTab = 'browse' | 'audit' | 'disk_hogs' | 'missing' | 'guide' | 'collections';
type AuditFilter = 'all' | 'botched_or_fake' | 'sync_drift' | AuditFlagKind;
type DiskHogFilter = 'all' | 'botched_no4k' | 'space_saver' | 'unwatched' | 'low_score';
type GuidePreset =
  | 'all'
  | '4k_reference'
  | '4k_botched_stay_1080p'
  | 'no_official_4k_stay_1080p'
  | '1080p_space_saver'
  | 'mandatory_cuts'
  | 'atmos_reference'
  | 'original_mix'
  | 'imax_ratio'
  | 'native_3d';

interface SavedLibraryState {
  tab?: LibraryTab;
  auditFilter?: AuditFilter;
  hogFilter?: DiskHogFilter;
  guidePreset?: GuidePreset;
  guideInLibrary?: boolean;
  guideHideCompliant?: boolean;
}

const saved = loadStorage<SavedLibraryState>(LIBRARY_STATE_KEY, {});
const router = useRouter();
const lastCompletedAt = inject(LAST_COMPLETED_AT_KEY);
const { grab, isGrabbing, isGrabbed, grabMessage } = useMovieGrab();

const activeTab = ref<LibraryTab>(saved.tab ?? 'browse');
const browseRefreshKey = ref(0);
const auditFilter = ref<AuditFilter>(saved.auditFilter ?? 'all');
const auditSearch = ref('');
const selectedAuditIds = ref<Set<string>>(new Set());

const hogFilter = ref<DiskHogFilter>(saved.hogFilter ?? 'all');

const guidePreset = ref<GuidePreset>(saved.guidePreset ?? 'all');
const guideInLibrary = ref<boolean>(saved.guideInLibrary ?? false);
const guideHideCompliant = ref<boolean>(saved.guideHideCompliant ?? true);
const guideSearch = ref('');
const selectedGuideIds = ref<Set<string>>(new Set());
const lastGuideClickedIdx = ref<number | null>(null);

const audit = ref<LibraryTransferAudit | null>(null);
const loadingAudit = ref(false);

const missingMovies = ref<LibraryBrowseItem[]>([]);
const missingTotal = ref(0);
const loadingMissing = ref(false);

const franchises = ref<IncompleteFranchise[]>([]);
const loadingFranchises = ref(false);

const guideItems = ref<TransferBrowseItem[]>([]);
const loadingGuide = ref(false);

const jellyfinConfigured = ref(false);
const collections = ref<JellyfinCollectionSyncRow[]>([]);
const loadingCollections = ref(false);
const syncingCollections = ref(false);
const remoteCollections = ref<RemoteJellyfinCollectionItem[]>([]);
const loadingRemoteCollections = ref(false);
const importingRemoteId = ref<string | null>(null);

const searchingMissingIds = ref<Set<string>>(new Set());
const searchedMissingIds = ref<Set<string>>(new Set());
const searchingAllMissing = ref(false);
const rescanningAuditIds = ref<Set<string>>(new Set());
const rescannedAuditIds = ref<Set<string>>(new Set());
const rescanningVisibleAudit = ref(false);
const searchingAuditIds = ref<Set<string>>(new Set());
const searchedAuditIds = ref<Set<string>>(new Set());
const searchingAllVisibleAudit = ref(false);

const syncingLibrary = ref(false);
const errorMsg = ref<string | null>(null);
const toastMsg = ref<string | null>(null);

const expandedImdbId = ref<string | null>(null);
const detailImdbId = ref<string | null>(null);
const recentEventsOpen = ref(false);

const batchModalOpen = ref(false);
const batchModalTitle = ref('');
const batchModalItems = ref<BatchGrabInputItem[]>([]);

interface PendingSwitchRow {
  imdb_id: string;
  arr_id: string;
  movie_title: string;
  year: number | null;
  current_profile: string;
  target_profile_id: string;
  target_profile_name: string;
  target_source: string | null;
  has_file: boolean;
  resolution: string | null;
  quality_name: string | null;
  quality_rank: number;
  size_on_disk_bytes: number | null;
  arr_url: string | null;
  savings_bytes?: number;
}

interface PendingSwitch {
  title: string;
  items: PendingSwitchRow[];
  preview: ApplyProfileResponse | null;
  triggerSearch: boolean;
  deleteExistingFiles: boolean;
  loadingPreview: boolean;
  applying: boolean;
  error: string | null;
}

const pendingSwitch = ref<PendingSwitch | null>(null);

interface ReleasePickerState {
  imdb_id: string;
  arr_id: string;
  target: string | null;
  title: string;
  year: number | null;
  recommended_edition: string | null;
  arr_url: string | null;
  loading: boolean;
  error: string | null;
  data: InteractiveReleasesResponse | null;
  matchingOnly: boolean;
  grabbingGuid: string | null;
  grabbedGuids: string[];
}
const releasePicker = ref<ReleasePickerState | null>(null);
let releasePickerController: AbortController | null = null;

async function openEditionReleasePicker(item: AuditItem) {
  if (!item.library.arr_id) return;
  releasePickerController?.abort();
  releasePickerController = new AbortController();

  releasePicker.value = {
    imdb_id: item.imdb_id,
    arr_id: item.library.arr_id,
    target: item.library.arr_source,
    title: item.title,
    year: item.year,
    recommended_edition: item.guide.recommended_edition ?? null,
    arr_url: item.library.arr_url ?? null,
    loading: true,
    error: null,
    data: null,
    matchingOnly: true,
    grabbingGuid: null,
    grabbedGuids: [],
  };

  try {
    const res = await fetchInteractiveReleases(
      item.library.arr_id,
      item.imdb_id,
      item.library.arr_source,
      releasePickerController.signal,
    );
    if (!releasePicker.value || releasePicker.value.arr_id !== item.library.arr_id) return;
    releasePicker.value.data = res;
    releasePicker.value.matchingOnly = !!item.guide.recommended_edition && res.matching_count > 0;
    releasePicker.value.loading = false;
  } catch (err) {
    if (isAbortError(err)) return;
    if (releasePicker.value && releasePicker.value.arr_id === item.library.arr_id) {
      releasePicker.value.error = err instanceof Error ? err.message : String(err);
      releasePicker.value.loading = false;
    }
  }
}

function closeEditionReleasePicker() {
  releasePickerController?.abort();
  releasePicker.value = null;
}

const displayedInteractiveReleases = computed<AnnotatedReleaseCandidate[]>(() => {
  const rp = releasePicker.value;
  if (!rp?.data) return [];
  if (rp.matchingOnly) {
    return rp.data.releases.filter((r) => r.edition_match === 'recommended');
  }
  return rp.data.releases;
});

async function handleGrabInteractiveRelease(rel: AnnotatedReleaseCandidate) {
  const rp = releasePicker.value;
  if (!rp || rp.grabbingGuid) return;
  rp.grabbingGuid = rel.guid;
  rp.error = null;
  try {
    await grabInteractiveRelease({
      guid: rel.guid,
      indexer_id: rel.indexer_id,
      target: rp.target,
    });
    if (!rp.grabbedGuids.includes(rel.guid)) {
      rp.grabbedGuids = [...rp.grabbedGuids, rel.guid];
    }
    showToast(`Sent "${rel.title}" to Radarr download queue.`);
  } catch (err) {
    rp.error = err instanceof Error ? err.message : String(err);
  } finally {
    if (releasePicker.value) releasePicker.value.grabbingGuid = null;
  }
}

interface GrabGuardState {
  entry: TransferBrowseItem;
  needsProfileMapping: boolean;
  needsSpecialCut: boolean;
  selectedProfileId: string;
  addWithoutAutoSearch: boolean;
  submitting: boolean;
  error: string | null;
}
const grabGuard = ref<GrabGuardState | null>(null);

function handleGuideGrab(entry: TransferBrowseItem) {
  const isRestrictive1080p =
    entry.video_tier === '4k_botched_stay_1080p' ||
    entry.video_tier === 'no_official_4k_stay_1080p' ||
    entry.video_tier === '1080p_space_saver';
  const needsProfileMapping = isRestrictive1080p && !entry.recommended_profile_id;
  const ed = (entry.recommended_edition || '').trim();
  const needsSpecialCut = !!ed && ed.toLowerCase() !== 'theatrical';

  if (needsProfileMapping || needsSpecialCut) {
    grabGuard.value = {
      entry,
      needsProfileMapping,
      needsSpecialCut,
      selectedProfileId: entry.recommended_profile_id || '',
      addWithoutAutoSearch: needsSpecialCut,
      submitting: false,
      error: null,
    };
    return;
  }
  void grab(entry, loadGuide);
}

async function confirmGrabGuard() {
  const g = grabGuard.value;
  if (!g || g.submitting) return;
  g.submitting = true;
  g.error = null;
  try {
    const res = await grabMovie({
      imdb_id: g.entry.imdb_id,
      tmdb_id: g.entry.tmdb_id,
      title: g.entry.title,
      year: g.entry.year,
      search_now: !g.addWithoutAutoSearch,
      quality_profile_override: g.selectedProfileId.trim() || null,
    });
    const cutLabel = g.entry.recommended_edition;
    grabGuard.value = null;
    showToast(
      g.addWithoutAutoSearch && cutLabel
        ? `Added ${res.title} (${res.source}) without auto-search — open Radarr/Scryer to pick the ${cutLabel} release.`
        : `Added ${res.title} (${res.source}) with selected profile.`,
    );
    await Promise.all([loadGuide(), loadAudit()]);
  } catch (err) {
    if (grabGuard.value) {
      grabGuard.value.error = err instanceof Error ? err.message : String(err);
      grabGuard.value.submitting = false;
    }
  }
}

let auditController: AbortController | null = null;
let missingController: AbortController | null = null;
let franchiseController: AbortController | null = null;
let guideController: AbortController | null = null;
let guideSearchTimer: ReturnType<typeof setTimeout> | null = null;

watch([activeTab, auditFilter, hogFilter, guidePreset, guideInLibrary, guideHideCompliant], () => {
  saveStorage(LIBRARY_STATE_KEY, {
    tab: activeTab.value,
    auditFilter: auditFilter.value,
    hogFilter: hogFilter.value,
    guidePreset: guidePreset.value,
    guideInLibrary: guideInLibrary.value,
    guideHideCompliant: guideHideCompliant.value,
  });
});

function showToast(msg: string) {
  toastMsg.value = msg;
  setTimeout(() => {
    if (toastMsg.value === msg) toastMsg.value = null;
  }, 5000);
}

function toggleExpand(imdbId: string) {
  expandedImdbId.value = expandedImdbId.value === imdbId ? null : imdbId;
}

function scoreTone(score: number | null): string {
  if (score === null) return 'bg-zinc-800/80 text-zinc-400';
  if (score >= 82) return 'bg-emerald-500/12 text-emerald-300 ring-1 ring-inset ring-emerald-500/25';
  if (score >= 70) return 'bg-amber-500/12 text-amber-300 ring-1 ring-inset ring-amber-500/25';
  return 'bg-zinc-800 text-zinc-300';
}

function flagMeta(flag: AuditFlagKind): { label: string; cls: string } {
  switch (flag) {
    case 'botched_4k':
      return { label: 'Botched 4K', cls: 'bg-rose-500/15 border-rose-500/35 text-rose-300' };
    case 'no_official_4k':
      return { label: 'Fake-4K Risk', cls: 'bg-amber-500/15 border-amber-500/35 text-amber-300' };
    case 'space_saver':
      return { label: '1080p Space-Saver', cls: 'bg-sky-500/15 border-sky-500/35 text-sky-300' };
    case 'wrong_profile':
      return { label: 'Wrong Profile · File OK', cls: 'bg-amber-500/12 border-amber-500/35 text-amber-200' };
    case 'edition_mismatch':
      return { label: 'Edition Mismatch', cls: 'bg-amber-500/15 border-amber-500/35 text-amber-300' };
    case 'upgrade_worthy':
      return { label: '4K Ref Upgrade', cls: 'bg-emerald-500/15 border-emerald-500/35 text-emerald-300' };
    case 'below_hd':
      return { label: 'Non-HD (<1080p)', cls: 'bg-amber-500/15 border-amber-500/35 text-amber-300' };
    case 'original_audio_missing':
      return { label: 'Missing Orig. Audio', cls: 'bg-rose-500/15 border-rose-500/35 text-rose-300' };
    case 'audio_or_hdr_note':
      return { label: 'Audio / HDR / IMAX', cls: 'bg-sky-500/15 border-sky-500/35 text-sky-300' };
  }
}

async function loadAudit() {
  auditController?.abort();
  const c = new AbortController();
  auditController = c;
  loadingAudit.value = true;
  errorMsg.value = null;
  try {
    const res = await fetchTransferAudit(c.signal);
    if (auditController !== c) return;
    audit.value = res;
    selectedAuditIds.value = new Set();
  } catch (err) {
    if (isAbortError(err)) return;
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    if (auditController === c) loadingAudit.value = false;
  }
}

async function loadMissingAndFranchises() {
  missingController?.abort();
  franchiseController?.abort();
  const mc = new AbortController();
  const fc = new AbortController();
  missingController = mc;
  franchiseController = fc;
  loadingMissing.value = true;
  loadingFranchises.value = true;
  try {
    const [mRes, fRes] = await Promise.all([
      browseLibrary({ status: 'missing', sort: 'composite', dir: 'desc', limit: 100 }, mc.signal),
      fetchIncompleteFranchises(fc.signal),
    ]);
    if (missingController === mc) {
      missingMovies.value = mRes.items;
      missingTotal.value = mRes.total;
    }
    if (franchiseController === fc) {
      franchises.value = fRes;
    }
  } catch (err) {
    if (!isAbortError(err)) {
      errorMsg.value = err instanceof Error ? err.message : String(err);
    }
  } finally {
    if (missingController === mc) loadingMissing.value = false;
    if (franchiseController === fc) loadingFranchises.value = false;
  }
}

async function loadGuide() {
  guideController?.abort();
  const c = new AbortController();
  guideController = c;
  loadingGuide.value = true;
  errorMsg.value = null;
  try {
    const params: TransferBrowseParams = {
      in_library: guideInLibrary.value || undefined,
      search: guideSearch.value.trim() || undefined,
    };
    switch (guidePreset.value) {
      case '4k_reference':
        params.video_tier = '4k_reference';
        break;
      case '4k_botched_stay_1080p':
        params.video_tier = '4k_botched_stay_1080p';
        break;
      case 'no_official_4k_stay_1080p':
        params.video_tier = 'no_official_4k_stay_1080p';
        break;
      case '1080p_space_saver':
        params.video_tier = '1080p_space_saver';
        break;
      case 'mandatory_cuts':
        params.has_edition_trap = true;
        break;
      case 'atmos_reference':
        params.audio_verdict = 'atmos_reference';
        break;
      case 'original_mix':
        params.audio_verdict = 'original_mix_preferred';
        break;
      case 'imax_ratio':
        params.aspect_ratio_verdict = 'imax_switching';
        break;
      case 'native_3d':
        params.three_d_verdict = 'native_3d_reference';
        break;
    }
    const res = await fetchTransfers(params, c.signal);
    if (guideController !== c) return;
    guideItems.value = res;
    if (selectedGuideIds.value.size > 0) {
      const visible = new Set(res.map((e) => e.imdb_id));
      const pruned = new Set<string>();
      for (const id of selectedGuideIds.value) {
        if (visible.has(id)) pruned.add(id);
      }
      selectedGuideIds.value = pruned;
    }
    lastGuideClickedIdx.value = null;
  } catch (err) {
    if (isAbortError(err)) return;
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    if (guideController === c) loadingGuide.value = false;
  }
}

async function loadCollections() {
  loadingCollections.value = true;
  try {
    const res = await fetchJellyfinCollections();
    jellyfinConfigured.value = res.jellyfin_configured;
    collections.value = res.items;
    if (res.jellyfin_configured) {
      void loadRemoteCollections();
    } else {
      remoteCollections.value = [];
    }
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    loadingCollections.value = false;
  }
}

async function loadRemoteCollections() {
  loadingRemoteCollections.value = true;
  try {
    const res = await fetchRemoteJellyfinCollections();
    remoteCollections.value = res.items;
  } catch {
    // non-fatal: keep existing list
  } finally {
    loadingRemoteCollections.value = false;
  }
}

async function handleImportRemoteCollection(
  item: RemoteJellyfinCollectionItem,
  syncMode: 'two_way' | 'pull_only',
) {
  if (importingRemoteId.value) return;
  importingRemoteId.value = item.id;
  errorMsg.value = null;
  try {
    const res = await importRemoteJellyfinCollection({
      jellyfin_collection_id: item.id,
      collection_name: item.name,
      sync_mode: syncMode,
      auto_sync: true,
    });
    showToast(res.message);
    await loadCollections();
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    importingRemoteId.value = null;
  }
}

async function handleChangeCollectionSyncMode(
  col: JellyfinCollectionSyncRow,
  nextMode: JellyfinSyncMode,
) {
  try {
    await upsertJellyfinCollection({
      source_kind: col.source_kind,
      source_key: col.source_key,
      collection_name: col.collection_name,
      jellyfin_collection_id: col.jellyfin_collection_id,
      sync_mode: nextMode,
      enabled: col.enabled,
      auto_sync: col.auto_sync,
    });
    showToast(`Set '${col.collection_name}' to ${syncModeLabel(nextMode)}.`);
    await loadCollections();
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  }
}

function syncModeLabel(mode: JellyfinSyncMode | string): string {
  if (mode === 'two_way') return 'Two-Way Merge';
  if (mode === 'pull_only') return 'Pull Only';
  if (mode === 'push_mirror') return 'Strict Mirror';
  return mode;
}

async function handleSearchMissingOne(m: {
  imdb_id: string;
  library: { arr_id: string | null; arr_source: string | null };
}) {
  if (!m.library.arr_id || searchingMissingIds.value.has(m.imdb_id)) return;
  const next = new Set(searchingMissingIds.value);
  next.add(m.imdb_id);
  searchingMissingIds.value = next;
  errorMsg.value = null;
  try {
    const res = await searchMissingMovies([
      {
        imdb_id: m.imdb_id,
        arr_id: m.library.arr_id,
        target: m.library.arr_source,
      },
    ]);
    const done = new Set(searchedMissingIds.value);
    done.add(m.imdb_id);
    searchedMissingIds.value = done;
    showToast(res.message);
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    const fin = new Set(searchingMissingIds.value);
    fin.delete(m.imdb_id);
    searchingMissingIds.value = fin;
  }
}

async function handleSearchAllMissing() {
  const targets = missingMovies.value
    .filter((m) => !!m.library.arr_id)
    .map((m) => ({
      imdb_id: m.imdb_id,
      arr_id: m.library.arr_id!,
      target: m.library.arr_source,
    }));
  if (targets.length === 0 || searchingAllMissing.value) return;
  searchingAllMissing.value = true;
  errorMsg.value = null;
  try {
    const res = await searchMissingMovies(targets);
    const done = new Set(searchedMissingIds.value);
    for (const t of targets) done.add(t.imdb_id);
    searchedMissingIds.value = done;
    showToast(res.message);
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    searchingAllMissing.value = false;
  }
}

async function handleSyncLibrary() {
  if (syncingLibrary.value) return;
  syncingLibrary.value = true;
  errorMsg.value = null;
  try {
    await triggerLibrarySync('all');
    showToast('Library sync started — audit, disk sizes, and missing counts will refresh when done.');
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    syncingLibrary.value = false;
  }
}

function scheduleGuideSearch() {
  if (guideSearchTimer) clearTimeout(guideSearchTimer);
  guideSearchTimer = setTimeout(() => {
    void loadGuide();
  }, 180);
}

const loadedTabs = new Set<LibraryTab>();

function ensureTabLoaded(tab: LibraryTab) {
  if (loadedTabs.has(tab)) return;
  loadedTabs.add(tab);
  if (tab === 'missing') {
    void loadMissingAndFranchises();
  } else if (tab === 'guide') {
    void loadGuide();
  } else if (tab === 'collections') {
    void loadCollections();
  }
}

const existingCollectionNames = computed<string[]>(() =>
  collections.value.map((c) => c.collection_name),
);

watch(
  activeTab,
  (tab) => {
    ensureTabLoaded(tab);
  },
  { immediate: true },
);

watch([guidePreset, guideInLibrary], () => {
  selectedGuideIds.value = new Set();
  lastGuideClickedIdx.value = null;
  if (loadedTabs.has('guide')) {
    void loadGuide();
  }
});

if (lastCompletedAt) {
  watch(lastCompletedAt, () => {
    browseRefreshKey.value += 1;
    const tasks: Array<Promise<unknown>> = [loadAudit()];
    if (loadedTabs.has('missing')) tasks.push(loadMissingAndFranchises());
    if (loadedTabs.has('collections')) tasks.push(loadCollections());
    void Promise.all(tasks);
  });
}

// ==================== TAB 1 COMPUTEDS ====================
const filteredAuditItems = computed<AuditItem[]>(() => {
  if (!audit.value) return [];
  const q = auditSearch.value.trim().toLowerCase();
  return audit.value.items.filter((item) => {
    if (auditFilter.value === 'sync_drift') return false;
    if (auditFilter.value === 'botched_or_fake') {
      if (!item.flags.includes('botched_4k') && !item.flags.includes('no_official_4k')) return false;
    } else if (auditFilter.value !== 'all' && !item.flags.includes(auditFilter.value)) {
      return false;
    }
    if (q) {
      const hay = `${item.title} ${item.year ?? ''} ${item.guide.transfer_note} ${item.guide.recommended_edition ?? ''} ${item.library.quality_profile_name ?? ''}`.toLowerCase();
      if (!hay.includes(q)) return false;
    }
    return true;
  });
});

const switchableVisibleAuditItems = computed<AuditItem[]>(() =>
  filteredAuditItems.value.filter(
    (item) => item.can_switch_profile && item.library.arr_id && item.recommended_profile_id,
  ),
);

const searchableVisibleAuditItems = computed<AuditItem[]>(() =>
  filteredAuditItems.value.filter((item) => !!item.library.arr_id),
);

async function handleRescanAuditOne(item: AuditItem) {
  if (!item.library.arr_id || rescanningAuditIds.value.has(item.imdb_id)) return;
  const next = new Set(rescanningAuditIds.value);
  next.add(item.imdb_id);
  rescanningAuditIds.value = next;
  errorMsg.value = null;
  try {
    const res = await rescanLibraryMovies([
      {
        imdb_id: item.imdb_id,
        arr_id: item.library.arr_id,
        target: item.library.arr_source,
      },
    ]);
    const done = new Set(rescannedAuditIds.value);
    done.add(item.imdb_id);
    rescannedAuditIds.value = done;
    browseRefreshKey.value += 1;
    await loadAudit();
    showToast(res.message);
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    const cleared = new Set(rescanningAuditIds.value);
    cleared.delete(item.imdb_id);
    rescanningAuditIds.value = cleared;
  }
}

async function handleRescanVisibleAudit() {
  if (rescanningVisibleAudit.value) return;
  const targets = searchableVisibleAuditItems.value.slice(0, 100);
  if (targets.length === 0) return;
  rescanningVisibleAudit.value = true;
  errorMsg.value = null;
  try {
    const res = await rescanLibraryMovies(
      targets.map((it) => ({
        imdb_id: it.imdb_id,
        arr_id: it.library.arr_id!,
        target: it.library.arr_source,
      })),
    );
    const done = new Set(rescannedAuditIds.value);
    for (const t of targets) done.add(t.imdb_id);
    rescannedAuditIds.value = done;
    browseRefreshKey.value += 1;
    await loadAudit();
    showToast(res.message);
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    rescanningVisibleAudit.value = false;
  }
}

async function handleSearchVisibleAudit() {
  if (searchingAllVisibleAudit.value) return;
  const targets = searchableVisibleAuditItems.value.slice(0, 100);
  if (targets.length === 0) return;
  searchingAllVisibleAudit.value = true;
  errorMsg.value = null;
  try {
    const res = await searchMissingMovies(
      targets.map((it) => ({
        imdb_id: it.imdb_id,
        arr_id: it.library.arr_id!,
        target: it.library.arr_source,
      })),
    );
    const done = new Set(searchedAuditIds.value);
    for (const t of targets) done.add(t.imdb_id);
    searchedAuditIds.value = done;
    showToast(res.message);
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    searchingAllVisibleAudit.value = false;
  }
}

async function handleSearchAuditOne(item: { imdb_id: string; title: string; library: AuditItem['library'] }) {
  if (!item.library.arr_id || searchingAuditIds.value.has(item.imdb_id)) return;
  const next = new Set(searchingAuditIds.value);
  next.add(item.imdb_id);
  searchingAuditIds.value = next;
  errorMsg.value = null;
  try {
    await searchMissingMovies([
      {
        imdb_id: item.imdb_id,
        arr_id: item.library.arr_id,
        target: item.library.arr_source,
      },
    ]);
    const done = new Set(searchedAuditIds.value);
    done.add(item.imdb_id);
    searchedAuditIds.value = done;
    showToast(`Triggered Radarr/Scryer indexer search for ${item.title}.`);
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    const cleared = new Set(searchingAuditIds.value);
    cleared.delete(item.imdb_id);
    searchingAuditIds.value = cleared;
  }
}

const selectedAuditItems = computed<AuditItem[]>(() =>
  switchableVisibleAuditItems.value.filter((i) => selectedAuditIds.value.has(i.imdb_id)),
);

function toggleAuditSelect(imdbId: string) {
  const next = new Set(selectedAuditIds.value);
  if (next.has(imdbId)) next.delete(imdbId);
  else next.add(imdbId);
  selectedAuditIds.value = next;
}

function toggleSelectAllAudit() {
  if (selectedAuditIds.value.size === switchableVisibleAuditItems.value.length) {
    selectedAuditIds.value = new Set();
  } else {
    selectedAuditIds.value = new Set(switchableVisibleAuditItems.value.map((i) => i.imdb_id));
  }
}

const missingProfileMappingsHint = computed<boolean>(() => {
  if (!audit.value) return false;
  return audit.value.items.some(
    (item) =>
      (item.flags.includes('botched_4k') ||
        item.flags.includes('no_official_4k') ||
        item.flags.includes('space_saver') ||
        item.flags.includes('wrong_profile') ||
        item.flags.includes('upgrade_worthy')) &&
      item.library.arr_id &&
      !item.recommended_profile_id,
  );
});

// ==================== TAB 2 COMPUTEDS (DISK HOGS) ====================
const filteredDiskHogs = computed<DiskHogItem[]>(() => {
  const list = audit.value?.disk_hogs ?? [];
  switch (hogFilter.value) {
    case 'botched_no4k':
      return list.filter(
        (h) =>
          h.transfer?.video_tier === '4k_botched_stay_1080p' ||
          h.transfer?.video_tier === 'no_official_4k_stay_1080p',
      );
    case 'space_saver':
      return list.filter((h) => h.transfer?.video_tier === '1080p_space_saver');
    case 'unwatched':
      return list.filter((h) => !h.library.watched);
    case 'low_score':
      return list.filter((h) => h.composite_score !== null && h.composite_score < 70);
    case 'all':
    default:
      return list;
  }
});

const filteredHogsFootprintBytes = computed<number>(() =>
  filteredDiskHogs.value.reduce((acc, h) => acc + h.size_on_disk_bytes, 0),
);

const filteredHogsSavingsBytes = computed<number>(() =>
  filteredDiskHogs.value.reduce((acc, h) => acc + h.estimated_savings_bytes, 0),
);

const availableProfiles = computed<QualityProfileOption[]>(
  () => audit.value?.available_profiles ?? [],
);

const blockedDowngradeRows = computed<PendingSwitchRow[]>(() => {
  if (!pendingSwitch.value) return [];
  return pendingSwitch.value.items.filter((row) => {
    const targetProf = availableProfiles.value.find((p) => p.id === row.target_profile_id);
    return isDowngradeBlockedByRadarrOrder(row, targetProf) !== null;
  });
});

const blockedDowngradeBytes = computed<number>(() =>
  blockedDowngradeRows.value.reduce((acc, r) => acc + (r.size_on_disk_bytes ?? 0), 0),
);

watch(
  () => blockedDowngradeRows.value.length,
  (len) => {
    if (len === 0 && pendingSwitch.value?.deleteExistingFiles) {
      pendingSwitch.value.deleteExistingFiles = false;
    }
  },
);

const switchableFilteredHogs = computed<DiskHogItem[]>(() =>
  filteredDiskHogs.value.filter(
    (h) =>
      h.can_downgrade_profile &&
      h.recommended_action !== 'keep_4k' &&
      h.library.arr_id &&
      h.recommended_profile_id,
  ),
);

// ==================== PROFILE SWITCH CONFIRMATION ====================
async function openSwitchConfirmation(title: string, rows: PendingSwitchRow[]) {
  if (rows.length === 0) return;

  const current: PendingSwitch = {
    title,
    items: rows,
    preview: null,
    triggerSearch: false,
    deleteExistingFiles: false,
    loadingPreview: true,
    applying: false,
    error: null,
  };
  pendingSwitch.value = current;

  try {
    const payload: ApplyProfileItem[] = rows.map((v) => ({
      imdb_id: v.imdb_id,
      arr_id: v.arr_id,
      profile_id: v.target_profile_id,
      profile_name: v.target_profile_name,
      target: v.target_source,
    }));
    const preview = await applyQualityProfile(payload, false);
    if (pendingSwitch.value === current) {
      current.preview = preview;
      current.loadingPreview = false;
    }
  } catch (err) {
    if (pendingSwitch.value === current) {
      current.error = err instanceof Error ? err.message : String(err);
      current.loadingPreview = false;
    }
  }
}

function openAuditSwitch(title: string, targets: AuditItem[]) {
  const rows: PendingSwitchRow[] = targets
    .filter((t) => t.library.arr_id && t.recommended_profile_id)
    .map((t) => ({
      imdb_id: t.imdb_id,
      arr_id: t.library.arr_id!,
      movie_title: t.title,
      year: t.year,
      current_profile: t.library.quality_profile_name || t.library.quality_profile_id || 'Default',
      target_profile_id: t.recommended_profile_id!,
      target_profile_name: t.recommended_profile_name || `Profile #${t.recommended_profile_id}`,
      target_source: t.library.arr_source,
      has_file: t.library.has_file,
      resolution: t.library.resolution,
      quality_name: t.library.quality_name ?? null,
      quality_rank: t.library.quality_rank ?? 0,
      size_on_disk_bytes: t.library.size_on_disk_bytes ?? null,
      arr_url: t.library.arr_url ?? null,
      savings_bytes: t.estimated_savings_bytes,
    }));
  void openSwitchConfirmation(title, rows);
}

function openDiskHogSwitch(title: string, targets: DiskHogItem[], fallbackFirstProfile = false) {
  const defaultProf = availableProfiles.value[0] ?? null;
  const rows: PendingSwitchRow[] = targets
    .filter((h) => !!h.library.arr_id)
    .map((h) => {
      const pid =
        h.recommended_profile_id ||
        (fallbackFirstProfile
          ? availableProfiles.value.find((p) => p.id !== h.library.quality_profile_id)?.id ||
            defaultProf?.id ||
            ''
          : '');
      const pname =
        h.recommended_profile_name ||
        availableProfiles.value.find((p) => p.id === pid)?.name ||
        (pid ? `Profile #${pid}` : '');
      return {
        imdb_id: h.imdb_id,
        arr_id: h.library.arr_id!,
        movie_title: h.title,
        year: h.year,
        current_profile: h.library.quality_profile_name || h.library.quality_profile_id || 'Default',
        target_profile_id: pid,
        target_profile_name: pname,
        target_source: h.library.arr_source,
        has_file: h.library.has_file,
        resolution: h.library.resolution,
        quality_name: h.library.quality_name ?? null,
        quality_rank: h.library.quality_rank ?? 0,
        size_on_disk_bytes: h.library.size_on_disk_bytes ?? h.size_on_disk_bytes,
        arr_url: h.library.arr_url ?? null,
        savings_bytes: h.estimated_savings_bytes,
      };
    })
    .filter((r) => !!r.target_profile_id);
  void openSwitchConfirmation(title, rows);
}

function isGuideEntryCompliant(entry: TransferBrowseItem): boolean {
  if (!entry.library.has_file || entry.library.is_downloading) return false;
  if (
    entry.recommended_profile_id &&
    entry.library.quality_profile_id &&
    entry.recommended_profile_id !== entry.library.quality_profile_id
  ) {
    return false;
  }
  const resText = `${entry.library.resolution || ''} ${entry.library.quality_name || ''}`.toLowerCase();
  const is4k = resText.includes('2160') || resText.includes('4k') || resText.includes('uhd');
  switch (entry.video_tier) {
    case '4k_botched_stay_1080p':
    case 'no_official_4k_stay_1080p':
    case '1080p_space_saver':
      return !is4k;
    case '1080p_best_available':
      return true;
    case '4k_reference':
    case '4k_worth_it':
    case 'upscale_2k_di_great_hdr':
      return is4k;
    default:
      return false;
  }
}

const compliantGuideCount = computed<number>(() =>
  guideItems.value.reduce((acc, e) => acc + (isGuideEntryCompliant(e) ? 1 : 0), 0),
);

const displayedGuideItems = computed<TransferBrowseItem[]>(() =>
  guideHideCompliant.value
    ? guideItems.value.filter((e) => !isGuideEntryCompliant(e))
    : guideItems.value,
);

watch(guideHideCompliant, () => {
  if (selectedGuideIds.value.size > 0) {
    const visible = new Set(displayedGuideItems.value.map((e) => e.imdb_id));
    const pruned = new Set<string>();
    for (const id of selectedGuideIds.value) {
      if (visible.has(id)) pruned.add(id);
    }
    selectedGuideIds.value = pruned;
  }
  lastGuideClickedIdx.value = null;
});

function isGuideEntrySelectable(entry: TransferBrowseItem): boolean {
  const canSwitch = !!(entry.library.in_arr && entry.library.arr_id && availableProfiles.value.length > 0);
  const canGrab = !entry.library.in_arr && !entry.library.has_file && !entry.library.is_downloading;
  return canSwitch || canGrab;
}

const switchableVisibleGuideItems = computed<TransferBrowseItem[]>(() =>
  displayedGuideItems.value.filter(
    (e) =>
      e.library.in_arr &&
      e.library.arr_id &&
      e.recommended_profile_id &&
      e.recommended_profile_id !== e.library.quality_profile_id,
  ),
);

const ownedVisibleGuideItems = computed<TransferBrowseItem[]>(() =>
  displayedGuideItems.value.filter(
    (e) => e.library.in_arr && e.library.arr_id && availableProfiles.value.length > 0,
  ),
);

const missingVisibleGuideItems = computed<TransferBrowseItem[]>(() =>
  displayedGuideItems.value.filter(
    (e) => !e.library.in_arr && !e.library.has_file && !e.library.is_downloading,
  ),
);

const selectedGuideItems = computed<TransferBrowseItem[]>(() =>
  displayedGuideItems.value.filter((e) => selectedGuideIds.value.has(e.imdb_id)),
);

const selectedGuideOwned = computed<TransferBrowseItem[]>(() =>
  selectedGuideItems.value.filter(
    (e) => e.library.in_arr && e.library.arr_id && availableProfiles.value.length > 0,
  ),
);

const selectedGuideMissing = computed<TransferBrowseItem[]>(() =>
  selectedGuideItems.value.filter(
    (e) => !e.library.in_arr && !e.library.has_file && !e.library.is_downloading,
  ),
);

function toggleGuideSelect(entry: TransferBrowseItem, idx: number, ev?: MouseEvent) {
  if (!isGuideEntrySelectable(entry)) return;
  const next = new Set(selectedGuideIds.value);
  if (ev?.shiftKey && lastGuideClickedIdx.value !== null && lastGuideClickedIdx.value !== idx) {
    const start = Math.min(lastGuideClickedIdx.value, idx);
    const end = Math.max(lastGuideClickedIdx.value, idx);
    const shouldSelect = !next.has(entry.imdb_id);
    for (let i = start; i <= end; i += 1) {
      const item = displayedGuideItems.value[i];
      if (!item || !isGuideEntrySelectable(item)) continue;
      if (shouldSelect) next.add(item.imdb_id);
      else next.delete(item.imdb_id);
    }
  } else if (next.has(entry.imdb_id)) {
    next.delete(entry.imdb_id);
  } else {
    next.add(entry.imdb_id);
  }
  selectedGuideIds.value = next;
  lastGuideClickedIdx.value = idx;
}

function toggleSelectSwitchableGuide() {
  const targets = switchableVisibleGuideItems.value.slice(0, 100);
  const allSelected =
    targets.length > 0 && targets.every((e) => selectedGuideIds.value.has(e.imdb_id));
  if (allSelected) {
    selectedGuideIds.value = new Set();
  } else {
    selectedGuideIds.value = new Set(targets.map((e) => e.imdb_id));
  }
}

function toggleSelectOwnedGuide() {
  const targets = ownedVisibleGuideItems.value.slice(0, 100);
  const allSelected =
    targets.length > 0 && targets.every((e) => selectedGuideIds.value.has(e.imdb_id));
  if (allSelected) {
    selectedGuideIds.value = new Set();
  } else {
    selectedGuideIds.value = new Set(targets.map((e) => e.imdb_id));
  }
}

function openGuideBatchSwitch(entries: TransferBrowseItem[]) {
  const capped = entries.filter((e) => !!e.library.arr_id).slice(0, 100);
  if (capped.length === 0) return;
  const rows: PendingSwitchRow[] = [];
  for (const entry of capped) {
    const fallbackProf =
      availableProfiles.value.find((p) => p.id !== entry.library.quality_profile_id) ??
      availableProfiles.value[0] ??
      null;
    const targetId = entry.recommended_profile_id || fallbackProf?.id;
    if (!targetId) continue;
    const targetName =
      entry.recommended_profile_name ||
      availableProfiles.value.find((p) => p.id === targetId)?.name ||
      `Profile #${targetId}`;
    rows.push({
      imdb_id: entry.imdb_id,
      arr_id: entry.library.arr_id!,
      movie_title: entry.title,
      year: entry.year,
      current_profile:
        entry.library.quality_profile_name || entry.library.quality_profile_id || 'Default',
      target_profile_id: targetId,
      target_profile_name: targetName,
      target_source: entry.library.arr_source,
      has_file: entry.library.has_file,
      resolution: entry.library.resolution,
      quality_name: entry.library.quality_name ?? null,
      quality_rank: entry.library.quality_rank ?? 0,
      size_on_disk_bytes: entry.library.size_on_disk_bytes ?? null,
      arr_url: entry.library.arr_url ?? null,
    });
  }
  if (rows.length === 0) {
    showToast('No Radarr/Scryer Quality Profiles found — configure Radarr in Settings first.');
    return;
  }
  const title =
    rows.length === 1
      ? `Switch Quality Profile — ${rows[0].movie_title}`
      : `Switch Quality Profiles — ${rows.length} Transfer Guide Films`;
  void openSwitchConfirmation(title, rows);
}

function openGuideBatchGrab(entries: TransferBrowseItem[], label?: string) {
  const missing = entries
    .filter((e) => !e.library.in_arr && !e.library.has_file && !e.library.is_downloading)
    .slice(0, 100)
    .map((e) => ({
      imdb_id: e.imdb_id,
      tmdb_id: e.tmdb_id,
      title: e.title,
      year: e.year,
    }));
  if (missing.length === 0) return;
  const presetLabel =
    label ||
    guidePresets.find((p) => p.id === guidePreset.value)?.label ||
    'Transfer Guide';
  batchModalTitle.value = `Grab Missing — ${presetLabel}`;
  batchModalItems.value = missing;
  batchModalOpen.value = true;
}

function openGuideProfileSwitch(entry: TransferBrowseItem) {
  openGuideBatchSwitch([entry]);
}

function onPendingSwitchAllProfileChange(nextId: string) {
  if (!pendingSwitch.value || !nextId) return;
  const nextName =
    availableProfiles.value.find((p) => p.id === nextId)?.name || `Profile #${nextId}`;
  for (const row of pendingSwitch.value.items) {
    row.target_profile_id = nextId;
    row.target_profile_name = nextName;
  }
  pendingSwitch.value.deleteExistingFiles = false;
}

function onPendingSwitchProfileChange(row: PendingSwitchRow, nextId: string) {
  row.target_profile_id = nextId;
  row.target_profile_name =
    availableProfiles.value.find((p) => p.id === nextId)?.name || `Profile #${nextId}`;
  if (pendingSwitch.value) {
    pendingSwitch.value.deleteExistingFiles = false;
  }
}

async function confirmProfileSwitch() {
  if (!pendingSwitch.value || pendingSwitch.value.applying) return;
  pendingSwitch.value.applying = true;
  pendingSwitch.value.error = null;
  try {
    const willDelete = pendingSwitch.value.deleteExistingFiles && blockedDowngradeRows.value.length > 0;
    const blockedIds = new Set(blockedDowngradeRows.value.map((r) => r.imdb_id));
    const payload: ApplyProfileItem[] = pendingSwitch.value.items.map((v) => ({
      imdb_id: v.imdb_id,
      arr_id: v.arr_id,
      profile_id: v.target_profile_id,
      profile_name: v.target_profile_name,
      target: v.target_source,
      delete_existing_file: willDelete && blockedIds.has(v.imdb_id),
    }));
    const res = await applyQualityProfile(
      payload,
      true,
      pendingSwitch.value.triggerSearch || willDelete,
    );
    const itemWarnings = res.results.filter((r) => r.error).length;
    if (res.failed > 0 || res.search_error || itemWarnings > 0) {
      const firstErr =
        res.search_error ??
        res.results.find((r) => r.error)?.error ??
        'Some updates failed';
      pendingSwitch.value.error = `Updated ${res.updated}, failed ${res.failed}${res.files_deleted > 0 ? `, removed ${res.files_deleted}` : ''}: ${firstErr}`;
      pendingSwitch.value.applying = false;
      await loadAudit();
      return;
    }
    const updatedCount = res.updated;
    const deletedCount = res.files_deleted;
    const searched = res.search_triggered;
    pendingSwitch.value = null;
    const parts = [
      `Switched profile for ${updatedCount} ${updatedCount === 1 ? 'film' : 'films'}`,
    ];
    if (deletedCount > 0) {
      parts.push(`removed ${deletedCount} existing ${deletedCount === 1 ? 'file' : 'files'}`);
    }
    if (searched) {
      parts.push('triggered Radarr/Scryer search');
    } else if (deletedCount === 0) {
      parts.push('files untouched');
    }
    showToast(`${parts.join(' · ')}.`);
    selectedAuditIds.value = new Set();
    selectedGuideIds.value = new Set();
    lastGuideClickedIdx.value = null;
    browseRefreshKey.value += 1;
    const refreshTasks: Array<Promise<unknown>> = [loadAudit()];
    if (loadedTabs.has('guide')) refreshTasks.push(loadGuide());
    await Promise.all(refreshTasks);
  } catch (err) {
    if (pendingSwitch.value) {
      pendingSwitch.value.error = err instanceof Error ? err.message : String(err);
      pendingSwitch.value.applying = false;
    }
  }
}

// ==================== FRANCHISES & COLLECTIONS ACTIONS ====================
function openFranchiseBatchGrab(f: IncompleteFranchise) {
  const missing = f.movies
    .filter((m) => !m.owned)
    .map((m) => ({
      imdb_id: m.imdb_id,
      tmdb_id: m.tmdb_id,
      title: m.title,
      year: m.year,
    }));
  if (missing.length === 0) return;
  batchModalTitle.value = `Complete ${f.name}`;
  batchModalItems.value = missing;
  batchModalOpen.value = true;
}

function handleBatchQueued(_jobId: string, count: number) {
  showToast(`Queued ${count} missing ${count === 1 ? 'film' : 'films'} into Radarr/Scryer.`);
  selectedGuideIds.value = new Set();
  lastGuideClickedIdx.value = null;
  if (loadedTabs.has('guide')) {
    void loadGuide();
  }
}

async function handleToggleCollectionField(
  col: JellyfinCollectionSyncRow,
  field: 'enabled' | 'auto_sync',
) {
  try {
    await upsertJellyfinCollection({
      source_kind: col.source_kind,
      source_key: col.source_key,
      collection_name: col.collection_name,
      jellyfin_collection_id: col.jellyfin_collection_id,
      sync_mode: col.sync_mode,
      enabled: field === 'enabled' ? !col.enabled : col.enabled,
      auto_sync: field === 'auto_sync' ? !col.auto_sync : col.auto_sync,
    });
    await loadCollections();
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  }
}

async function handleSyncOneCollection(id: number) {
  if (syncingCollections.value) return;
  syncingCollections.value = true;
  errorMsg.value = null;
  try {
    const res = await syncJellyfinCollection(id);
    showToast(res.message);
    await loadCollections();
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    syncingCollections.value = false;
  }
}

async function handleSyncAllCollections() {
  if (syncingCollections.value) return;
  syncingCollections.value = true;
  errorMsg.value = null;
  try {
    const results = await syncAllJellyfinCollections();
    const ok = results.filter((r) => r.synced).length;
    showToast(
      results.length === 0
        ? 'No enabled Jellyfin collection sync rules yet.'
        : `Synced ${ok}/${results.length} Jellyfin collection(s).`,
    );
    await loadCollections();
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    syncingCollections.value = false;
  }
}

async function handleDeleteCollection(id: number) {
  try {
    await deleteJellyfinCollection(id);
    await loadCollections();
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  }
}

function formatShortDate(iso: string | null): string {
  if (!iso) return 'Never';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(undefined, {
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  });
}

const syncDriftTotal = computed(
  () =>
    (audit.value?.sync_drift_arr_missing_jf_count ?? 0) +
    (audit.value?.sync_drift_jf_untracked_arr_count ?? 0),
);

const filteredSyncDriftArrMissing = computed(() => {
  const q = auditSearch.value.trim().toLowerCase();
  return (audit.value?.sync_drift_items ?? []).filter(
    (d) =>
      d.drift_kind === 'arr_missing_in_jellyfin' &&
      (!q || `${d.title} ${d.year ?? ''} ${d.library.relative_path ?? ''}`.toLowerCase().includes(q)),
  );
});

const filteredSyncDriftJfUntracked = computed(() => {
  const q = auditSearch.value.trim().toLowerCase();
  return (audit.value?.sync_drift_items ?? []).filter(
    (d) =>
      d.drift_kind === 'jellyfin_untracked_in_arr' &&
      (!q || `${d.title} ${d.year ?? ''}`.toLowerCase().includes(q)),
  );
});

function eventTypeLabel(evType: string): string {
  switch (evType) {
    case 'quality_changed':
      return 'Quality';
    case 'resolution_changed':
      return 'Resolution';
    case 'edition_changed':
      return 'Edition';
    default:
      return evType;
  }
}

const auditFilterPills = computed<Array<{ id: AuditFilter; label: string }>>(() => [
  { id: 'all', label: 'All Issues' },
  { id: 'botched_4k', label: 'Botched 4K' },
  { id: 'no_official_4k', label: 'No Official 4K (Fake-4K Risk)' },
  {
    id: 'wrong_profile',
    label:
      audit.value && audit.value.wrong_profile_count > 0
        ? `Wrong Profile · File OK (${audit.value.wrong_profile_count})`
        : 'Wrong Profile (File OK)',
  },
  { id: 'edition_mismatch', label: 'Edition Mismatches' },
  {
    id: 'original_audio_missing',
    label: `Missing Orig. Audio${audit.value?.original_audio_missing_count ? ` (${audit.value.original_audio_missing_count})` : ''}`,
  },
  { id: 'upgrade_worthy', label: '4K Reference Upgrades' },
  {
    id: 'below_hd',
    label: `Non-HD${audit.value?.below_hd_count ? ` (${audit.value.below_hd_count})` : ''}`,
  },
  {
    id: 'sync_drift',
    label: `Sync Drift${syncDriftTotal.value > 0 ? ` (${syncDriftTotal.value})` : ''}`,
  },
  { id: 'audio_or_hdr_note', label: 'Audio / HDR / IMAX Notes' },
]);

const hogFilterPills: Array<{ id: DiskHogFilter; label: string }> = [
  { id: 'all', label: 'All Large Files' },
  { id: 'botched_no4k', label: 'Botched / No-4K' },
  { id: 'space_saver', label: '1080p Space-Savers' },
  { id: 'unwatched', label: 'Unwatched' },
  { id: 'low_score', label: 'Score < 70' },
];

const guidePresets: Array<{ id: GuidePreset; label: string }> = [
  { id: 'all', label: 'All Entries' },
  { id: '4k_reference', label: '4K Reference' },
  { id: '4k_botched_stay_1080p', label: 'Botched 4K' },
  { id: 'no_official_4k_stay_1080p', label: 'No Official 4K' },
  { id: '1080p_space_saver', label: '1080p Space-Saver' },
  { id: 'mandatory_cuts', label: 'Mandatory Cuts' },
  { id: 'atmos_reference', label: 'Atmos Reference' },
  { id: 'original_mix', label: 'Original Mix' },
  { id: 'imax_ratio', label: 'IMAX Ratio' },
  { id: 'native_3d', label: 'Native 3D' },
];

onMounted(() => {
  void loadAudit();
  ensureTabLoaded(activeTab.value);
});

onUnmounted(() => {
  auditController?.abort();
  missingController?.abort();
  franchiseController?.abort();
  guideController?.abort();
  releasePickerController?.abort();
  if (guideSearchTimer) clearTimeout(guideSearchTimer);
});
</script>

<template>
  <div class="space-y-5">
    <!-- Top Header + Quick Actions -->
    <div class="flex flex-col sm:flex-row sm:items-end justify-between gap-4">
      <div>
        <h1 class="text-2xl font-semibold tracking-tight text-zinc-100">Library</h1>
        <p class="text-sm text-zinc-400 mt-0.5">
          Browse your entire library at scale, sort by downloaded quality, audit transfers, reclaim 4K space, and manage Jellyfin collections.
        </p>
      </div>

      <div class="flex flex-wrap items-center gap-2 shrink-0 text-xs">
        <button
          type="button"
          :disabled="syncingLibrary"
          @click="handleSyncLibrary"
          class="h-8 px-3.5 inline-flex items-center rounded-full bg-zinc-100 hover:opacity-90 text-zinc-950 font-medium transition cursor-pointer disabled:opacity-45"
        >
          {{ syncingLibrary ? 'Syncing…' : 'Sync Library' }}
        </button>
        <button
          type="button"
          @click="router.push({ name: 'settings' })"
          class="h-8 px-3.5 inline-flex items-center rounded-full border border-zinc-800 bg-zinc-900/90 hover:bg-zinc-800 text-zinc-200 font-medium transition cursor-pointer"
        >
          Profile Mappings
        </button>
      </div>
    </div>

    <!-- Library Health Summary Strip (6 Live KPI Cards) -->
    <section v-if="audit" class="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-6 gap-3">
      <button
        type="button"
        @click="activeTab = 'browse'"
        class="text-left rounded-2xl border p-3.5 transition cursor-pointer"
        :class="
          activeTab === 'browse'
            ? 'border-zinc-500/80 bg-zinc-800/45'
            : 'border-zinc-800/80 bg-zinc-900/45 hover:border-zinc-700'
        "
      >
        <div class="text-[11px] text-zinc-400">Total Owned</div>
        <div class="text-lg font-semibold text-zinc-100 tabular-nums mt-0.5">
          {{ audit.total_owned_movies.toLocaleString() }}
        </div>
        <div class="text-[10px] text-zinc-500 mt-0.5 tabular-nums">
          {{ audit.total_disk_bytes > 0 ? `${formatBytesGb(audit.total_disk_bytes)} on disk` : 'Sync Radarr for sizes' }}
        </div>
      </button>

      <button
        type="button"
        @click="activeTab = 'audit'; auditFilter = 'botched_or_fake'"
        class="text-left rounded-2xl border p-3.5 transition cursor-pointer"
        :class="
          activeTab === 'audit' && (auditFilter === 'botched_or_fake' || auditFilter === 'botched_4k' || auditFilter === 'no_official_4k')
            ? 'border-rose-500/60 bg-rose-500/10'
            : 'border-zinc-800/80 bg-zinc-900/45 hover:border-rose-500/40'
        "
      >
        <div class="text-[11px] text-rose-300/90">Botched / Fake 4K</div>
        <div class="text-lg font-semibold text-rose-300 tabular-nums mt-0.5">
          {{ audit.botched_4k_count + audit.no_official_4k_count }}
        </div>
        <div class="text-[10px] text-zinc-500 mt-0.5 tabular-nums">
          {{ audit.botched_4k_count }} botched · {{ audit.no_official_4k_count }} no 4K
        </div>
      </button>

      <button
        type="button"
        @click="activeTab = 'audit'; auditFilter = 'edition_mismatch'"
        class="text-left rounded-2xl border p-3.5 transition cursor-pointer"
        :class="
          activeTab === 'audit' && auditFilter === 'edition_mismatch'
            ? 'border-amber-500/60 bg-amber-500/10'
            : 'border-zinc-800/80 bg-zinc-900/45 hover:border-amber-500/40'
        "
      >
        <div class="text-[11px] text-amber-300/90">Edition Mismatches</div>
        <div class="text-lg font-semibold text-amber-300 tabular-nums mt-0.5">
          {{ audit.edition_mismatch_count }}
        </div>
        <div class="text-[10px] text-zinc-500 mt-0.5">Wrong or untagged cut</div>
      </button>

      <button
        type="button"
        @click="activeTab = 'audit'; auditFilter = 'upgrade_worthy'"
        class="text-left rounded-2xl border p-3.5 transition cursor-pointer"
        :class="
          activeTab === 'audit' && auditFilter === 'upgrade_worthy'
            ? 'border-emerald-500/60 bg-emerald-500/10'
            : 'border-zinc-800/80 bg-zinc-900/45 hover:border-emerald-500/40'
        "
      >
        <div class="text-[11px] text-emerald-300/90">4K Ref Upgrades</div>
        <div class="text-lg font-semibold text-emerald-300 tabular-nums mt-0.5">
          {{ audit.upgrade_worthy_count }}
        </div>
        <div class="text-[10px] text-zinc-500 mt-0.5">1080p on 4K showcase</div>
      </button>

      <button
        type="button"
        @click="activeTab = 'missing'"
        class="text-left rounded-2xl border p-3.5 transition cursor-pointer"
        :class="
          activeTab === 'missing'
            ? 'border-sky-500/60 bg-sky-500/10'
            : 'border-zinc-800/80 bg-zinc-900/45 hover:border-sky-500/40'
        "
      >
        <div class="text-[11px] text-sky-300/90">Truly Missing</div>
        <div class="text-lg font-semibold text-sky-300 tabular-nums mt-0.5">
          {{ audit.truly_missing_count }}
        </div>
        <div class="text-[10px] text-zinc-500 mt-0.5 tabular-nums">
          <template v-if="audit.unreleased_monitored_count > 0">
            {{ audit.truly_missing_count }} released · {{ audit.unreleased_monitored_count }} upcoming
          </template>
          <template v-else>
            {{ franchises.length }} incomplete {{ franchises.length === 1 ? 'franchise' : 'franchises' }}
          </template>
        </div>
      </button>

      <button
        type="button"
        @click="activeTab = 'disk_hogs'; hogFilter = 'botched_no4k'"
        class="text-left rounded-2xl border border-zinc-800/80 bg-zinc-900/45 hover:border-emerald-500/40 p-3.5 transition cursor-pointer"
      >
        <div class="text-[11px] text-zinc-400">Est. Reclaimable</div>
        <div class="text-lg font-semibold text-emerald-300 tabular-nums mt-0.5">
          {{ audit.estimated_savings_bytes > 0 ? `~${formatBytesGb(audit.estimated_savings_bytes)}` : '0 GB' }}
        </div>
        <div class="text-[10px] text-zinc-500 mt-0.5">Switching to 1080p</div>
      </button>
    </section>

    <!-- Collapsible Silent-Upgrade Watchdog: Recent Changes Strip (last 20 replacements) -->
    <section
      v-if="audit && audit.recent_events.length > 0"
      class="rounded-2xl border border-amber-500/25 bg-amber-500/6 overflow-hidden"
    >
      <button
        type="button"
        @click="recentEventsOpen = !recentEventsOpen"
        class="w-full px-4 py-2.5 flex items-center justify-between gap-2 text-xs hover:bg-amber-500/8 transition cursor-pointer"
      >
        <div class="flex items-center gap-2 min-w-0">
          <span class="h-2 w-2 rounded-full bg-amber-400 shrink-0" />
          <span class="font-medium text-amber-200">Recent File Changes</span>
          <span class="px-1.5 py-0.2 rounded-full bg-amber-500/20 text-amber-200 text-[10px] font-semibold tabular-nums">
            {{ audit.recent_events.length }}
          </span>
          <span class="text-zinc-400 truncate hidden sm:inline">
            Latest: {{ audit.recent_events[0].title }} ({{ audit.recent_events[0].old_value || '—' }} → {{ audit.recent_events[0].new_value || '—' }})
          </span>
        </div>
        <span class="text-[11px] text-amber-300/90 shrink-0">
          {{ recentEventsOpen ? 'Hide ▲' : 'Inspect ▼' }}
        </span>
      </button>

      <div
        v-if="recentEventsOpen"
        class="border-t border-amber-500/20 divide-y divide-zinc-800/60 max-h-64 overflow-y-auto bg-zinc-950/55"
      >
        <div
          v-for="ev in audit.recent_events"
          :key="ev.id"
          tabindex="0"
          role="button"
          @click="detailImdbId = ev.imdb_id"
          @keydown.enter="detailImdbId = ev.imdb_id"
          @keydown.space.prevent="detailImdbId = ev.imdb_id"
          class="px-4 py-2 flex flex-wrap items-center justify-between gap-2 text-xs hover:bg-zinc-900/70 transition cursor-pointer"
        >
          <div class="flex items-center gap-2 min-w-0">
            <span class="px-1.5 py-0.5 rounded bg-zinc-800 text-[10px] text-zinc-300 font-medium shrink-0">
              {{ eventTypeLabel(ev.event_type) }}
            </span>
            <span class="font-medium text-zinc-100 truncate">
              {{ ev.title }} <span v-if="ev.year" class="text-zinc-500 font-normal">({{ ev.year }})</span>
            </span>
          </div>
          <div class="flex items-center gap-2 text-[11px] shrink-0">
            <span class="px-1.5 py-0.5 rounded bg-zinc-900 border border-zinc-800 text-zinc-400 font-mono text-[10px]">
              {{ ev.old_value || 'None' }}
            </span>
            <span class="text-amber-400">→</span>
            <span class="px-1.5 py-0.5 rounded bg-amber-500/15 border border-amber-500/35 text-amber-200 font-mono text-[10px]">
              {{ ev.new_value || 'None' }}
            </span>
            <span class="text-[10px] text-zinc-500 tabular-nums hidden sm:inline">
              {{ formatShortDate(ev.detected_at) }}
            </span>
          </div>
        </div>
      </div>
    </section>

    <!-- 6 Sub-Tabs Navigation -->
    <div class="flex items-center gap-1 overflow-x-auto pb-1 cg-scroll-strip">
      <div class="h-9 inline-flex items-center rounded-xl p-0.5 cg-segment text-xs shrink-0">
        <button
          type="button"
          :aria-pressed="activeTab === 'browse'"
          @click="activeTab = 'browse'"
          class="h-full px-3.5 inline-flex items-center gap-1.5 rounded-[10px] font-medium whitespace-nowrap transition cursor-pointer"
          :class="activeTab === 'browse' ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-400 hover:text-zinc-200'"
        >
          <span>Browse</span>
          <span v-if="audit && audit.total_owned_movies > 0" class="text-[10px] text-zinc-500 tabular-nums">
            ({{ audit.total_owned_movies.toLocaleString() }})
          </span>
        </button>

        <button
          type="button"
          :aria-pressed="activeTab === 'audit'"
          @click="activeTab = 'audit'"
          class="h-full px-3.5 inline-flex items-center gap-1.5 rounded-[10px] font-medium whitespace-nowrap transition cursor-pointer"
          :class="activeTab === 'audit' ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-400 hover:text-zinc-200'"
        >
          <span>Quality &amp; Editions</span>
          <span
            v-if="audit && audit.items.length > 0"
            class="px-1.5 py-0.2 rounded-full text-[10px] tabular-nums"
            :class="audit.botched_4k_count + audit.no_official_4k_count > 0 ? 'bg-rose-500/20 text-rose-300' : 'bg-zinc-800 text-zinc-300'"
          >
            {{ audit.items.length }}
          </span>
        </button>

        <button
          type="button"
          :aria-pressed="activeTab === 'disk_hogs'"
          @click="activeTab = 'disk_hogs'"
          class="h-full px-3.5 inline-flex items-center gap-1.5 rounded-[10px] font-medium whitespace-nowrap transition cursor-pointer"
          :class="activeTab === 'disk_hogs' ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-400 hover:text-zinc-200'"
        >
          <span>Disk Hogs</span>
          <span v-if="audit && audit.disk_hogs.length > 0" class="text-[10px] text-zinc-500 tabular-nums">
            ({{ audit.disk_hogs.length }})
          </span>
        </button>

        <button
          type="button"
          :aria-pressed="activeTab === 'missing'"
          @click="activeTab = 'missing'"
          class="h-full px-3.5 inline-flex items-center gap-1.5 rounded-[10px] font-medium whitespace-nowrap transition cursor-pointer"
          :class="activeTab === 'missing' ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-400 hover:text-zinc-200'"
        >
          <span>Missing &amp; Franchises</span>
          <span
            v-if="(audit ? audit.truly_missing_count : missingTotal) + franchises.length > 0"
            class="text-[10px] text-zinc-500 tabular-nums"
          >
            ({{ (audit ? audit.truly_missing_count : missingTotal) + franchises.length }})
          </span>
        </button>

        <button
          type="button"
          :aria-pressed="activeTab === 'guide'"
          @click="activeTab = 'guide'"
          class="h-full px-3.5 inline-flex items-center gap-1.5 rounded-[10px] font-medium whitespace-nowrap transition cursor-pointer"
          :class="activeTab === 'guide' ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-400 hover:text-zinc-200'"
        >
          <span>Transfer Guide</span>
          <span v-if="guideItems.length > 0" class="text-[10px] text-zinc-500 tabular-nums">
            ({{ guideItems.length }})
          </span>
        </button>

        <button
          type="button"
          :aria-pressed="activeTab === 'collections'"
          @click="activeTab = 'collections'"
          class="h-full px-3.5 inline-flex items-center gap-1.5 rounded-[10px] font-medium whitespace-nowrap transition cursor-pointer"
          :class="activeTab === 'collections' ? 'bg-zinc-900 text-zinc-100 shadow-xs' : 'text-zinc-400 hover:text-zinc-200'"
        >
          <span>Jellyfin Collections</span>
          <span v-if="collections.length > 0" class="text-[10px] text-zinc-500 tabular-nums">
            ({{ collections.length }})
          </span>
        </button>
      </div>
    </div>

    <div
      v-if="toastMsg"
      class="rounded-xl border border-emerald-500/35 bg-emerald-500/10 px-4 py-2.5 text-xs text-emerald-200"
    >
      {{ toastMsg }}
    </div>

    <div
      v-if="errorMsg"
      class="rounded-xl border border-rose-500/40 bg-rose-500/10 px-4 py-3 text-xs text-rose-200"
    >
      {{ errorMsg }}
    </div>

    <!-- ==================== TAB 0: BROWSE LIBRARY (DEFAULT) ==================== -->
    <KeepAlive>
      <LibraryBrowseTab
        v-if="activeTab === 'browse'"
        :refresh-key="browseRefreshKey"
        :existing-collections="existingCollectionNames"
        :available-profiles="availableProfiles"
        @open-detail="detailImdbId = $event"
        @toast="showToast($event)"
        @mutated="loadAudit(); if (loadedTabs.has('collections')) loadCollections()"
      />
    </KeepAlive>

    <!-- ==================== TAB 1: QUALITY & EDITION AUDIT ==================== -->
    <template v-if="activeTab === 'audit'">
      <div
        v-if="missingProfileMappingsHint"
        class="rounded-2xl border border-amber-500/25 bg-amber-500/8 px-4 py-3 flex flex-col sm:flex-row sm:items-center justify-between gap-2 text-xs text-amber-200"
      >
        <span>
          Map your Radarr/Scryer Quality Profiles in <strong>Settings → Transfer Quality Profiles</strong> to enable 1-click profile switching and Fake-4K Shield protection on grabs.
        </span>
        <button
          type="button"
          @click="router.push({ name: 'settings' })"
          class="px-3 py-1.5 rounded-full bg-amber-400/20 hover:bg-amber-400/30 border border-amber-400/30 text-amber-200 font-medium whitespace-nowrap transition cursor-pointer self-start sm:self-auto"
        >
          Configure Profiles →
        </button>
      </div>

      <!-- Audit Filter Pills -->
      <div class="flex items-center gap-1.5 overflow-x-auto md:overflow-visible md:flex-wrap pb-1 md:pb-0 cg-scroll-strip">
        <button
          v-for="pill in auditFilterPills"
          :key="pill.id"
          type="button"
          :aria-pressed="auditFilter === pill.id"
          @click="auditFilter = pill.id"
          class="h-8 px-3.5 inline-flex items-center rounded-full text-xs font-medium whitespace-nowrap transition cursor-pointer shrink-0"
          :class="
            auditFilter === pill.id
              ? 'bg-zinc-100 text-zinc-950'
              : 'text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/70'
          "
        >
          {{ pill.label }}
        </button>
      </div>

      <!-- Search + Batch Apply Selected Profiles -->
      <div class="flex flex-col sm:flex-row sm:items-center justify-between gap-2.5">
        <div class="flex flex-wrap items-center gap-2 flex-1">
          <input
            v-model="auditSearch"
            type="search"
            aria-label="Filter quality audit findings"
            placeholder="Filter audit findings by title, cut, or profile…"
            class="h-9 w-full sm:max-w-sm rounded-xl border border-zinc-800 bg-zinc-900/90 px-3.5 text-xs text-zinc-100 placeholder-zinc-500 focus:border-zinc-600"
          />
          <button
            v-if="switchableVisibleAuditItems.length > 0"
            type="button"
            @click="toggleSelectAllAudit"
            class="h-8 px-3 rounded-full border border-zinc-800 bg-zinc-900/80 hover:bg-zinc-800 text-xs text-zinc-300 transition cursor-pointer"
          >
            {{
              selectedAuditIds.size === switchableVisibleAuditItems.length
                ? 'Deselect All'
                : `Select Switchable (${switchableVisibleAuditItems.length})`
            }}
          </button>
          <button
            v-if="selectedAuditItems.length > 0"
            type="button"
            @click="openAuditSwitch(`Apply ${selectedAuditItems.length} Selected Quality Profiles`, selectedAuditItems)"
            class="h-8 px-3.5 rounded-full bg-emerald-500/15 hover:bg-emerald-500/25 border border-emerald-500/35 text-xs font-medium text-emerald-200 transition cursor-pointer"
          >
            Apply Selected Profiles ({{ selectedAuditItems.length }})
          </button>
          <button
            v-if="auditFilter === 'below_hd' && searchableVisibleAuditItems.length > 0"
            type="button"
            :disabled="searchingAllVisibleAudit"
            @click="handleSearchVisibleAudit"
            class="h-8 px-3.5 rounded-full bg-zinc-100 hover:opacity-90 text-zinc-950 text-xs font-medium transition cursor-pointer disabled:opacity-45"
            title="Trigger Radarr/Scryer upgrade search for all visible Non-HD (<1080p) films (up to 100)"
          >
            {{
              searchingAllVisibleAudit
                ? 'Searching…'
                : `Upgrade All Non-HD (${Math.min(searchableVisibleAuditItems.length, 100)})`
            }}
          </button>
          <button
            v-if="searchableVisibleAuditItems.length > 0 && auditFilter !== 'sync_drift'"
            type="button"
            :disabled="rescanningVisibleAudit"
            @click="handleRescanVisibleAudit"
            class="h-8 px-3 rounded-full border border-zinc-800 bg-zinc-900/80 hover:bg-zinc-800 text-xs text-zinc-200 font-medium transition cursor-pointer disabled:opacity-45"
            title="Refresh file & profile status from Radarr/Scryer into CineGraph for ONLY these visible titles"
          >
            {{
              rescanningVisibleAudit
                ? 'Rescanning…'
                : `Rescan Visible (${Math.min(searchableVisibleAuditItems.length, 100)})`
            }}
          </button>
        </div>

        <div class="text-xs text-zinc-400 tabular-nums">
          {{ filteredAuditItems.length }} {{ filteredAuditItems.length === 1 ? 'finding' : 'findings' }}
        </div>
      </div>

      <!-- Dedicated Sync Drift Panel (*arr <-> Jellyfin Discrepancies) -->
      <div v-if="auditFilter === 'sync_drift'" class="space-y-5">
        <div class="grid grid-cols-1 sm:grid-cols-2 gap-3">
          <div class="rounded-2xl border border-amber-500/30 bg-amber-500/8 p-4">
            <div class="text-xs text-amber-200 font-medium">On Disk in *arr, Missing in Jellyfin</div>
            <div class="text-2xl font-semibold text-amber-300 tabular-nums mt-1">
              {{ audit?.sync_drift_arr_missing_jf_count ?? 0 }}
            </div>
            <p class="text-[11px] text-zinc-400 mt-1">
              Radarr/Scryer reports a file on disk, but Jellyfin hasn't matched or scanned it yet.
            </p>
          </div>
          <div class="rounded-2xl border border-sky-500/30 bg-sky-500/8 p-4">
            <div class="text-xs text-sky-200 font-medium">In Jellyfin, Untracked in *arr</div>
            <div class="text-2xl font-semibold text-sky-300 tabular-nums mt-1">
              {{ audit?.sync_drift_jf_untracked_arr_count ?? 0 }}
            </div>
            <p class="text-[11px] text-zinc-400 mt-1">
              Playable in Jellyfin, but not tracked/managed by Radarr or Scryer.
            </p>
          </div>
        </div>

        <div
          v-if="filteredSyncDriftArrMissing.length === 0 && filteredSyncDriftJfUntracked.length === 0"
          class="rounded-2xl border border-zinc-800/80 bg-zinc-900/35 p-10 text-center space-y-1.5"
        >
          <p class="text-sm font-medium text-emerald-300">Zero *arr ↔ Jellyfin sync drift</p>
          <p class="text-xs text-zinc-400">
            Every owned Radarr/Scryer file is matched in Jellyfin, and every Jellyfin movie is tracked in *arr.
          </p>
        </div>

        <section v-if="filteredSyncDriftArrMissing.length > 0" class="space-y-2">
          <h3 class="text-xs font-semibold uppercase tracking-wider text-amber-300/90">
            On Disk in *arr, Missing in Jellyfin ({{ filteredSyncDriftArrMissing.length }})
          </h3>
          <div class="rounded-2xl border border-zinc-800/80 bg-zinc-900/35 divide-y divide-zinc-800/60 overflow-hidden">
            <div
              v-for="item in filteredSyncDriftArrMissing"
              :key="`arr-jf-${item.imdb_id}`"
              tabindex="0"
              role="button"
              @click="detailImdbId = item.imdb_id"
              @keydown.enter.self="detailImdbId = item.imdb_id"
              @keydown.space.self.prevent="detailImdbId = item.imdb_id"
              class="px-4 py-2.5 flex items-center justify-between gap-3 hover:bg-zinc-900/70 transition cursor-pointer"
            >
              <div class="flex items-center gap-3 min-w-0">
                <div class="w-8 aspect-[2/3] rounded overflow-hidden shrink-0">
                  <MoviePoster :imdb-id="item.imdb_id" :poster-path="item.poster_path" :title="item.title" :year="item.year" size="w185" compact />
                </div>
                <div class="min-w-0">
                  <div class="text-xs font-medium text-zinc-100 truncate">
                    {{ item.title }} <span v-if="item.year" class="text-zinc-500 font-normal">({{ item.year }})</span>
                  </div>
                  <div class="text-[11px] text-zinc-400 truncate">
                    {{ formatDownloadedQuality(item.library) || item.library.resolution || 'On disk' }}
                    <span v-if="item.library.relative_path"> · {{ item.library.relative_path }}</span>
                  </div>
                </div>
              </div>
              <div class="flex items-center gap-1.5 shrink-0" @click.stop>
                <a
                  v-if="safeHttpUrl(item.library.arr_url)"
                  :href="safeHttpUrl(item.library.arr_url)!"
                  target="_blank"
                  rel="noopener noreferrer"
                  class="h-7 px-2.5 inline-flex items-center gap-1 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-[11px] text-zinc-200 transition"
                >
                  Open in {{ item.library.arr_source === 'scryer' ? 'Scryer' : 'Radarr' }} ↗
                </a>
              </div>
            </div>
          </div>
        </section>

        <section v-if="filteredSyncDriftJfUntracked.length > 0" class="space-y-2">
          <h3 class="text-xs font-semibold uppercase tracking-wider text-sky-300/90">
            In Jellyfin, Untracked in *arr ({{ filteredSyncDriftJfUntracked.length }})
          </h3>
          <div class="rounded-2xl border border-zinc-800/80 bg-zinc-900/35 divide-y divide-zinc-800/60 overflow-hidden">
            <div
              v-for="item in filteredSyncDriftJfUntracked"
              :key="`jf-arr-${item.imdb_id}`"
              tabindex="0"
              role="button"
              @click="detailImdbId = item.imdb_id"
              @keydown.enter.self="detailImdbId = item.imdb_id"
              @keydown.space.self.prevent="detailImdbId = item.imdb_id"
              class="px-4 py-2.5 flex items-center justify-between gap-3 hover:bg-zinc-900/70 transition cursor-pointer"
            >
              <div class="flex items-center gap-3 min-w-0">
                <div class="w-8 aspect-[2/3] rounded overflow-hidden shrink-0">
                  <MoviePoster :imdb-id="item.imdb_id" :poster-path="item.poster_path" :title="item.title" :year="item.year" size="w185" compact />
                </div>
                <div class="min-w-0">
                  <div class="text-xs font-medium text-zinc-100 truncate">
                    {{ item.title }} <span v-if="item.year" class="text-zinc-500 font-normal">({{ item.year }})</span>
                  </div>
                  <div class="text-[11px] text-zinc-400">
                    {{ item.library.watched ? 'Watched in Jellyfin' : 'Unwatched in Jellyfin' }} · Not tracked in Radarr/Scryer
                  </div>
                </div>
              </div>
              <div class="flex items-center gap-1.5 shrink-0" @click.stop>
                <LibraryActionButton :library="item.library" size="xs" />
                <button
                  type="button"
                  @click="router.push({ name: 'thread', params: { imdbId: item.imdb_id } })"
                  class="h-7 px-2.5 rounded-full border border-zinc-800 bg-zinc-950 hover:bg-zinc-800 text-[11px] text-zinc-300 cursor-pointer"
                >
                  Threads
                </button>
              </div>
            </div>
          </div>
        </section>
      </div>

      <div v-else-if="loadingAudit && !audit" class="py-16 text-center text-xs text-zinc-400">
        Auditing your library against the Transfer &amp; Edition Guide…
      </div>

      <section
        v-else-if="filteredAuditItems.length === 0"
        class="rounded-2xl cg-surface p-12 text-center space-y-2 text-sm text-zinc-400"
      >
        <p class="text-zinc-200 font-medium">
          {{ audit && audit.library_movies_audited === 0 ? 'No library movies matched yet' : 'All clear for this filter' }}
        </p>
        <p class="text-xs text-zinc-500 max-w-md mx-auto">
          {{
            audit && audit.library_movies_audited === 0
              ? 'Click Sync Library above so CineGraph can inspect your resolutions, file sizes, profiles, and editions.'
              : 'No transfer or edition issues detected for this category.'
          }}
        </p>
      </section>

      <section v-else class="rounded-2xl cg-surface overflow-hidden divide-y divide-zinc-800/50">
        <div
          v-for="item in filteredAuditItems"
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
            class="px-4 py-3.5 hover:bg-zinc-800/30 transition flex flex-col lg:flex-row lg:items-center justify-between gap-3.5 cursor-pointer"
          >
            <div class="flex items-start gap-3 min-w-0 flex-1">
              <div class="pt-4 shrink-0" @click.stop>
                <input
                  v-if="item.can_switch_profile && item.recommended_profile_id"
                  type="checkbox"
                  :checked="selectedAuditIds.has(item.imdb_id)"
                  :aria-label="`Select ${item.title} for batch profile update`"
                  @change="toggleAuditSelect(item.imdb_id)"
                  class="accent-amber-500 cursor-pointer"
                />
                <span v-else class="inline-block w-3.5" />
              </div>

              <div class="w-10 h-[60px] rounded-lg overflow-hidden border border-zinc-800/80 bg-zinc-950 shrink-0">
                <MoviePoster
                  :poster-path="item.poster_path"
                  :imdb-id="item.imdb_id"
                  :title="item.title"
                  :year="item.year"
                  size="w185"
                  compact
                />
              </div>

              <div class="min-w-0 flex-1 space-y-1.5">
                <div class="flex flex-wrap items-center gap-2">
                  <span class="text-[15px] font-medium text-zinc-100">{{ item.title }}</span>
                  <span v-if="item.year" class="text-xs text-zinc-400 tabular-nums">{{ item.year }}</span>
                  <span
                    v-for="flag in item.flags"
                    :key="flag"
                    class="inline-flex items-center px-2 py-0.5 rounded-md border text-[10px] font-medium"
                    :class="flagMeta(flag).cls"
                  >
                    {{ flagMeta(flag).label }}
                  </span>
                  <span
                    v-if="item.library.is_downloading"
                    class="inline-flex items-center gap-1 px-2 py-0.5 rounded-md border border-purple-500/40 bg-purple-500/15 text-[10px] font-medium text-purple-200"
                    title="Radarr/Scryer is currently downloading a replacement — this row clears once imported"
                  >
                    <span class="h-1.5 w-1.5 rounded-full bg-purple-400 animate-pulse" />
                    Downloading
                  </span>
                </div>

                <div class="flex flex-wrap items-center gap-2 text-[11px] text-zinc-400 tabular-nums">
                  <span
                    v-if="formatDownloadedQuality(item.library) || item.library.resolution"
                    class="px-1.5 py-0.5 rounded bg-zinc-800/80 text-zinc-200 font-mono text-[10px]"
                  >
                    {{ formatDownloadedQuality(item.library) || item.library.resolution }}
                  </span>
                  <span v-if="item.size_on_disk_bytes" class="text-zinc-300 font-medium">
                    {{ formatBytesGb(item.size_on_disk_bytes) }}
                  </span>
                  <span v-if="item.estimated_savings_bytes > 0" class="text-emerald-300 font-medium">
                    (save ~{{ formatBytesGb(item.estimated_savings_bytes) }})
                  </span>
                  <span v-if="item.library.quality_profile_name || item.library.quality_profile_id">
                    · Profile:
                    <strong class="text-zinc-200 font-medium">
                      {{ item.library.quality_profile_name || `#${item.library.quality_profile_id}` }}
                    </strong>
                  </span>
                  <span v-if="item.library.file_edition">
                    · Cut: <strong class="text-zinc-200 font-medium">{{ item.library.file_edition }}</strong>
                  </span>
                  <span v-else-if="item.detected_editions.length">
                    · Detected: <strong class="text-zinc-200 font-medium">{{ item.detected_editions.join(', ') }}</strong>
                  </span>
                </div>

                <ul class="space-y-0.5 text-xs text-zinc-300">
                  <li v-for="(reason, idx) in item.reasons" :key="idx" class="leading-snug">
                    • {{ reason }}
                  </li>
                </ul>

                <p class="text-[11px] text-zinc-500 leading-relaxed line-clamp-2">
                  {{ item.guide.transfer_note }}
                </p>

                <div v-if="item.guide.sources.length" class="flex flex-wrap items-center gap-1 pt-0.5">
                  <span
                    v-for="src in item.guide.sources"
                    :key="src"
                    class="px-1.5 py-0.2 rounded bg-zinc-800/60 text-[10px] text-zinc-500"
                  >
                    {{ src }}
                  </span>
                </div>
              </div>
            </div>

            <div class="flex flex-wrap items-center gap-2 shrink-0 pl-16 lg:pl-0" @click.stop>
              <button
                v-if="item.can_switch_profile && item.recommended_profile_id"
                type="button"
                @click="openAuditSwitch(`Switch ${item.title} Quality Profile`, [item])"
                class="h-8 px-3 inline-flex items-center gap-1.5 rounded-full text-xs font-medium transition cursor-pointer"
                :class="
                  item.flags.includes('botched_4k') || item.flags.includes('no_official_4k')
                    ? 'bg-rose-500/15 hover:bg-rose-500/25 border border-rose-500/35 text-rose-200'
                    : 'bg-emerald-500/15 hover:bg-emerald-500/25 border border-emerald-500/35 text-emerald-200'
                "
              >
                Switch → {{ item.recommended_profile_name || `Profile #${item.recommended_profile_id}` }}
              </button>

              <button
                v-if="item.library.arr_id && item.flags.includes('edition_mismatch')"
                type="button"
                @click="openEditionReleasePicker(item)"
                class="h-8 px-3 inline-flex items-center gap-1.5 rounded-full text-xs font-medium bg-amber-500/15 hover:bg-amber-500/25 border border-amber-500/35 text-amber-200 transition cursor-pointer"
              >
                Find {{ item.guide.recommended_edition || 'Edition' }}
              </button>

              <button
                v-else-if="item.library.arr_id"
                type="button"
                @click="openEditionReleasePicker(item)"
                class="h-8 px-3 inline-flex items-center gap-1.5 rounded-full text-xs font-medium bg-sky-500/15 hover:bg-sky-500/25 border border-sky-500/35 text-sky-200 transition cursor-pointer"
                title="Browse live Radarr releases and grab a specific release"
              >
                Releases
              </button>

              <button
                v-if="item.library.arr_id"
                type="button"
                :disabled="searchingAuditIds.has(item.imdb_id)"
                @click="handleSearchAuditOne(item)"
                class="h-8 px-3 inline-flex items-center gap-1 rounded-full text-xs font-medium transition cursor-pointer disabled:opacity-45"
                :class="
                  searchedAuditIds.has(item.imdb_id)
                    ? 'bg-emerald-500/15 border border-emerald-500/35 text-emerald-300'
                    : 'border border-zinc-800 bg-zinc-900/80 hover:bg-zinc-800 text-zinc-200'
                "
                title="Trigger an immediate Radarr/Scryer indexer search for this movie"
              >
                {{
                  searchingAuditIds.has(item.imdb_id)
                    ? 'Searching…'
                    : searchedAuditIds.has(item.imdb_id)
                      ? '✓ Searched'
                      : 'Search'
                }}
              </button>

              <button
                v-if="item.library.arr_id"
                type="button"
                :disabled="rescanningAuditIds.has(item.imdb_id)"
                @click="handleRescanAuditOne(item)"
                class="h-8 px-2.5 inline-flex items-center gap-1 rounded-full text-xs font-medium border border-zinc-800 bg-zinc-950/80 hover:bg-zinc-800 text-zinc-300 transition cursor-pointer disabled:opacity-45"
                title="Rescan this film's current file & profile from Radarr into CineGraph"
              >
                {{ rescanningAuditIds.has(item.imdb_id) ? '…' : '↻ Rescan' }}
              </button>

              <a
                v-if="safeHttpUrl(item.library.arr_url)"
                :href="safeHttpUrl(item.library.arr_url)!"
                target="_blank"
                rel="noopener noreferrer"
                :aria-label="`Open ${item.title} in ${item.library.arr_source === 'scryer' ? 'Scryer' : 'Radarr'}`"
                :title="`Open in ${item.library.arr_source === 'scryer' ? 'Scryer' : 'Radarr'}`"
                class="h-7 w-7 inline-flex items-center justify-center rounded-full border border-zinc-800 bg-zinc-950/80 hover:bg-zinc-800 text-xs text-zinc-400 hover:text-zinc-100 transition"
              >
                ↗
              </a>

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
                hide-grab-when-has-file
                size="sm"
                @grab="grab(item, loadAudit)"
              />
            </div>
          </div>

          <MovieAccordion
            v-if="expandedImdbId === item.imdb_id"
            :imdb-id="item.imdb_id"
            :tmdb-id="item.tmdb_id"
            :composite-score="item.composite_score"
            @open-modal="detailImdbId = $event"
            @pull-thread="router.push({ name: 'thread', params: { imdbId: $event } })"
          />
        </div>
      </section>
    </template>

    <!-- ==================== TAB 2: DISK HOGS (STORAGE OPTIMIZER) ==================== -->
    <template v-else-if="activeTab === 'disk_hogs'">
      <div class="flex items-center gap-1.5 overflow-x-auto pb-1 cg-scroll-strip">
        <button
          v-for="pill in hogFilterPills"
          :key="pill.id"
          type="button"
          :aria-pressed="hogFilter === pill.id"
          @click="hogFilter = pill.id"
          class="h-8 px-3.5 inline-flex items-center rounded-full text-xs font-medium whitespace-nowrap transition cursor-pointer shrink-0"
          :class="
            hogFilter === pill.id
              ? 'bg-zinc-100 text-zinc-950'
              : 'text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/70'
          "
        >
          {{ pill.label }}
        </button>
      </div>

      <div class="flex flex-wrap items-center justify-between gap-2.5 text-xs">
        <div class="text-zinc-400 tabular-nums">
          <strong class="text-zinc-100 font-medium">{{ filteredDiskHogs.length }}</strong> films ·
          <strong class="text-zinc-100 font-medium">{{ formatBytesGb(filteredHogsFootprintBytes) }}</strong> total
          <span v-if="filteredHogsSavingsBytes > 0" class="text-emerald-300 font-medium ml-1.5">
            (est. ~{{ formatBytesGb(filteredHogsSavingsBytes) }} reclaimable)
          </span>
        </div>

        <button
          v-if="switchableFilteredHogs.length > 0"
          type="button"
          @click="openDiskHogSwitch(`Apply Recommended Profiles (${switchableFilteredHogs.length} Disk Hogs)`, switchableFilteredHogs)"
          class="h-8 px-3.5 inline-flex items-center gap-1.5 rounded-full bg-amber-500/15 hover:bg-amber-500/25 border border-amber-500/35 text-amber-200 font-medium transition cursor-pointer"
        >
          Apply Recommended Profiles ({{ switchableFilteredHogs.length }})
        </button>
      </div>

      <section
        v-if="!audit || filteredDiskHogs.length === 0"
        class="rounded-2xl cg-surface p-12 text-center space-y-2 text-sm text-zinc-400"
      >
        <p class="text-zinc-200 font-medium">No matching large files found</p>
        <p class="text-xs text-zinc-500 max-w-md mx-auto">
          {{
            audit && audit.disk_hogs.length === 0
              ? 'Click Sync Library above to pull exact file sizes (sizeOnDisk) from Radarr.'
              : 'Try switching to All Large Files to view your top disk consumers.'
          }}
        </p>
      </section>

      <section v-else class="rounded-2xl cg-surface overflow-hidden divide-y divide-zinc-800/50">
        <div
          v-for="hog in filteredDiskHogs"
          :key="hog.imdb_id"
          class="transition"
          :class="expandedImdbId === hog.imdb_id ? 'bg-zinc-800/20' : ''"
        >
          <div
            role="button"
            tabindex="0"
            :aria-expanded="expandedImdbId === hog.imdb_id"
            @click="toggleExpand(hog.imdb_id)"
            @keydown.enter.self="toggleExpand(hog.imdb_id)"
            @keydown.space.self.prevent="toggleExpand(hog.imdb_id)"
            class="px-4 py-3.5 hover:bg-zinc-800/30 transition flex flex-col lg:flex-row lg:items-center justify-between gap-3 cursor-pointer"
          >
            <div class="flex items-center gap-3.5 min-w-0 flex-1">
              <div class="w-9 h-[54px] rounded-lg overflow-hidden border border-zinc-800/80 bg-zinc-950 shrink-0">
                <MoviePoster
                  :poster-path="hog.poster_path"
                  :imdb-id="hog.imdb_id"
                  :title="hog.title"
                  :year="hog.year"
                  size="w185"
                  compact
                />
              </div>

              <div class="w-16 shrink-0 text-right tabular-nums">
                <div class="text-sm font-semibold text-zinc-100">{{ formatBytesGb(hog.size_on_disk_bytes) }}</div>
                <div
                  v-if="hog.estimated_savings_bytes > 0"
                  class="text-[10px] text-emerald-300 font-medium"
                  title="Estimated space reclaimable"
                >
                  -{{ formatBytesGb(hog.estimated_savings_bytes) }}
                </div>
              </div>

              <div class="min-w-0 flex-1 space-y-1">
                <div class="flex flex-wrap items-center gap-2">
                  <span class="font-medium text-sm text-zinc-100">{{ hog.title }}</span>
                  <span v-if="hog.year" class="text-xs text-zinc-400 tabular-nums">{{ hog.year }}</span>
                  <span
                    v-if="hog.composite_score !== null"
                    class="px-1.5 py-0.2 rounded text-[10px] font-semibold tabular-nums"
                    :class="scoreTone(hog.composite_score)"
                  >
                    {{ formatScore100(hog.composite_score) }}
                  </span>
                  <span v-if="hog.library.watched" class="text-[11px] text-amber-400">✓ Watched</span>
                  <span
                    v-if="hog.library.is_downloading"
                    class="inline-flex items-center gap-1 px-2 py-0.5 rounded-md border border-purple-500/40 bg-purple-500/15 text-[10px] font-medium text-purple-200"
                    title="Radarr/Scryer is currently downloading a replacement"
                  >
                    <span class="h-1.5 w-1.5 rounded-full bg-purple-400 animate-pulse" />
                    Downloading
                  </span>
                  <TransferBadges v-if="hog.transfer" :summary="hog.transfer" :library="hog.library" :max-badges="2" />
                </div>

                <div class="flex flex-wrap items-center gap-2 text-[11px] text-zinc-400">
                  <span v-if="formatDownloadedQuality(hog.library) || hog.library.resolution" class="px-1.5 py-0.5 rounded bg-zinc-800/80 font-mono text-[10px] text-zinc-200">
                    {{ formatDownloadedQuality(hog.library) || hog.library.resolution }}
                  </span>
                  <span v-if="hog.library.quality_profile_name">
                    Profile: <strong class="text-zinc-200 font-medium">{{ hog.library.quality_profile_name }}</strong>
                  </span>
                  <span v-if="hog.downgrade_reason" class="text-amber-300/90">
                    · {{ hog.downgrade_reason }}
                  </span>
                </div>
              </div>
            </div>

            <div class="flex flex-wrap items-center gap-2 shrink-0 pl-12 lg:pl-0" @click.stop>
              <button
                v-if="hog.can_downgrade_profile && hog.recommended_profile_id && hog.recommended_action === 'keep_4k_encode'"
                type="button"
                @click="openDiskHogSwitch(`Switch ${hog.title} to Standard 4K Profile`, [hog])"
                class="h-8 px-3 inline-flex items-center rounded-full text-xs font-medium bg-sky-500/15 hover:bg-sky-500/25 border border-sky-500/35 text-sky-200 transition cursor-pointer"
              >
                Keep 4K → {{ hog.recommended_profile_name || '4K Standard' }}
              </button>
              <button
                v-else-if="hog.can_downgrade_profile && hog.recommended_profile_id"
                type="button"
                @click="openDiskHogSwitch(`Switch ${hog.title} Quality Profile`, [hog])"
                class="h-8 px-3 inline-flex items-center rounded-full text-xs font-medium bg-amber-500/15 hover:bg-amber-500/25 border border-amber-500/35 text-amber-200 transition cursor-pointer"
              >
                Switch → {{ hog.recommended_profile_name || '1080p' }}
              </button>
              <template v-else>
                <button
                  v-if="
                    hog.is_4k_file &&
                    hog.library.in_arr &&
                    hog.library.arr_id &&
                    hog.recommended_action === 'downgrade_1080p' &&
                    (hog.transfer?.video_tier === '4k_botched_stay_1080p' ||
                      hog.transfer?.video_tier === 'no_official_4k_stay_1080p' ||
                      hog.transfer?.video_tier === '1080p_space_saver')
                  "
                  type="button"
                  :disabled="searchingAuditIds.has(hog.imdb_id)"
                  @click="handleSearchAuditOne(hog)"
                  class="h-8 px-3 inline-flex items-center gap-1 rounded-full text-xs font-medium transition cursor-pointer disabled:opacity-45"
                  :class="
                    searchedAuditIds.has(hog.imdb_id)
                      ? 'bg-emerald-500/15 border border-emerald-500/35 text-emerald-300'
                      : 'bg-sky-500/12 hover:bg-sky-500/22 border border-sky-500/35 text-sky-200'
                  "
                  title="Quality Profile is already set to 1080p — trigger Radarr MoviesSearch to replace the 2160p file"
                >
                  {{
                    searchingAuditIds.has(hog.imdb_id)
                      ? 'Searching…'
                      : searchedAuditIds.has(hog.imdb_id)
                        ? '✓ Search Triggered'
                        : 'Profile set · Search 1080p'
                  }}
                </button>
                <button
                  v-if="hog.library.in_arr && hog.library.arr_id && availableProfiles.length > 0"
                  type="button"
                  @click="openDiskHogSwitch(`Switch ${hog.title} Quality Profile`, [hog], true)"
                  class="h-8 px-3 inline-flex items-center rounded-full text-xs font-medium bg-zinc-800/80 hover:bg-zinc-700 border border-zinc-700/80 text-zinc-200 transition cursor-pointer"
                >
                  Switch Profile…
                </button>
              </template>
              <a
                v-if="safeHttpUrl(hog.library.arr_url)"
                :href="safeHttpUrl(hog.library.arr_url)!"
                target="_blank"
                rel="noopener noreferrer"
                :aria-label="`Open ${hog.title} in ${hog.library.arr_source === 'scryer' ? 'Scryer' : 'Radarr'}`"
                :title="`Open in ${hog.library.arr_source === 'scryer' ? 'Scryer' : 'Radarr'}`"
                class="h-8 w-8 inline-flex items-center justify-center rounded-full border border-zinc-800 bg-zinc-950/80 hover:bg-zinc-800 text-xs text-zinc-400 hover:text-zinc-100 transition"
              >
                ↗
              </a>
              <LibraryActionButton
                :library="hog.library"
                :grabbing="isGrabbing(hog.imdb_id)"
                :grabbed="isGrabbed(hog.imdb_id)"
                :feedback="grabMessage(hog.imdb_id)"
                play-label="Play"
                hide-grab-when-has-file
                size="sm"
                @grab="grab(hog, loadAudit)"
              />
            </div>
          </div>

          <MovieAccordion
            v-if="expandedImdbId === hog.imdb_id"
            :imdb-id="hog.imdb_id"
            :tmdb-id="hog.tmdb_id"
            :composite-score="hog.composite_score"
            @open-modal="detailImdbId = $event"
            @pull-thread="router.push({ name: 'thread', params: { imdbId: $event } })"
          />
        </div>
      </section>
    </template>

    <!-- ==================== TAB 3: MISSING & FRANCHISES ==================== -->
    <template v-else-if="activeTab === 'missing'">
      <div class="space-y-6">
        <!-- Section 3A: Truly Missing (Not Downloading) -->
        <section class="space-y-3">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h2 class="text-base font-semibold text-zinc-100">Truly Missing (Not Downloading)</h2>
              <p class="text-xs text-zinc-400">
                Monitored in Radarr/Scryer and already released on digital/streaming or Blu-ray, with no file on disk and not currently downloading.
              </p>
            </div>
            <div class="flex items-center gap-2 text-xs tabular-nums">
              <span
                v-if="audit && audit.unreleased_monitored_count > 0"
                class="px-2.5 py-1 rounded-full border border-amber-500/30 bg-amber-500/10 text-amber-200 text-[11px]"
                title="Monitored titles still TBA, announced, or theatrical-only (awaiting digital/streaming or Blu-ray release)"
              >
                {{ audit.unreleased_monitored_count }} upcoming hidden
              </span>
              <span class="text-zinc-400">{{ missingTotal }} {{ missingTotal === 1 ? 'film' : 'films' }}</span>
              <button
                v-if="missingMovies.some((m) => !!m.library.arr_id)"
                type="button"
                :disabled="searchingAllMissing"
                @click="handleSearchAllMissing"
                class="h-8 px-3.5 inline-flex items-center rounded-full text-xs font-medium bg-zinc-100 hover:opacity-90 text-zinc-950 transition cursor-pointer disabled:opacity-45"
              >
                {{ searchingAllMissing ? 'Searching…' : `Search All (${missingMovies.filter((m) => !!m.library.arr_id).length})` }}
              </button>
            </div>
          </div>

          <div v-if="loadingMissing && missingMovies.length === 0" class="py-8 text-center text-xs text-zinc-400">
            Checking missing monitored movies…
          </div>

          <div
            v-else-if="missingMovies.length === 0"
            class="rounded-2xl cg-surface p-8 text-center text-xs text-zinc-400"
          >
            Zero truly missing released movies — every available monitored title is either on disk or actively downloading.
            <template v-if="audit && audit.unreleased_monitored_count > 0">
              ({{ audit.unreleased_monitored_count }} monitored {{ audit.unreleased_monitored_count === 1 ? 'title is' : 'titles are' }} still awaiting digital/streaming or Blu-ray release.)
            </template>
          </div>

          <div v-else class="rounded-2xl cg-surface overflow-hidden divide-y divide-zinc-800/50">
            <div
              v-for="m in missingMovies"
              :key="m.imdb_id"
              class="transition"
              :class="expandedImdbId === m.imdb_id ? 'bg-zinc-800/20' : ''"
            >
              <div
                role="button"
                tabindex="0"
                :aria-expanded="expandedImdbId === m.imdb_id"
                @click="toggleExpand(m.imdb_id)"
                @keydown.enter.self="toggleExpand(m.imdb_id)"
                @keydown.space.self.prevent="toggleExpand(m.imdb_id)"
                class="px-4 py-3 hover:bg-zinc-800/30 transition flex flex-col sm:flex-row sm:items-center justify-between gap-3 cursor-pointer"
              >
                <div class="flex items-center gap-3 min-w-0">
                  <div class="w-9 h-[54px] rounded-lg overflow-hidden border border-zinc-800/80 bg-zinc-950 shrink-0">
                    <MoviePoster
                      :poster-path="m.poster_path"
                      :imdb-id="m.imdb_id"
                      :title="m.title"
                      :year="m.year"
                      size="w185"
                      compact
                    />
                  </div>
                  <div
                    class="w-11 h-8 shrink-0 rounded-lg flex items-center justify-center text-[13px] font-semibold tabular-nums"
                    :class="
                      m.composite_score !== null
                        ? scoreTone(m.composite_score)
                        : 'bg-zinc-900 border border-zinc-800 text-zinc-500 text-[11px]'
                    "
                  >
                    {{ m.composite_score !== null ? formatScore100(m.composite_score) : 'N/A' }}
                  </div>
                  <div class="min-w-0">
                    <div class="flex flex-wrap items-center gap-2">
                      <span class="font-medium text-sm text-zinc-100">{{ m.title }}</span>
                      <span v-if="m.year" class="text-xs text-zinc-400 tabular-nums">{{ m.year }}</span>
                      <TransferBadges v-if="m.transfer" :summary="m.transfer" :library="m.library" :max-badges="2" class="hidden sm:inline-flex" />
                    </div>
                    <div class="text-xs text-zinc-500">
                      {{ m.genres.slice(0, 3).join(', ') }}
                      <span v-if="m.library.quality_profile_name"> · Profile: {{ m.library.quality_profile_name }}</span>
                    </div>
                  </div>
                </div>

                <div class="flex items-center gap-2 shrink-0 pl-12 sm:pl-0" @click.stop>
                  <button
                    v-if="m.library.arr_id"
                    type="button"
                    :disabled="searchingMissingIds.has(m.imdb_id)"
                    @click="handleSearchMissingOne(m)"
                    class="h-8 px-3 inline-flex items-center rounded-full text-xs font-medium transition cursor-pointer disabled:opacity-45"
                    :class="
                      searchedMissingIds.has(m.imdb_id)
                        ? 'bg-emerald-500/15 border border-emerald-500/35 text-emerald-300'
                        : 'bg-zinc-100 hover:opacity-90 text-zinc-950'
                    "
                  >
                    {{
                      searchingMissingIds.has(m.imdb_id)
                        ? 'Searching…'
                        : searchedMissingIds.has(m.imdb_id)
                          ? '✓ Search Sent'
                          : 'Search Now'
                    }}
                  </button>
                  <a
                    v-if="safeHttpUrl(m.library.arr_url)"
                    :href="safeHttpUrl(m.library.arr_url)!"
                    target="_blank"
                    rel="noopener noreferrer"
                    :aria-label="`Open ${m.title} in ${m.library.arr_source === 'scryer' ? 'Scryer' : 'Radarr'}`"
                    :title="`Open in ${m.library.arr_source === 'scryer' ? 'Scryer' : 'Radarr'}`"
                    class="h-8 w-8 inline-flex items-center justify-center rounded-full border border-zinc-800 bg-zinc-950/80 hover:bg-zinc-800 text-xs text-zinc-400 hover:text-zinc-100 transition"
                  >
                    ↗
                  </a>
                  <button
                    type="button"
                    @click="router.push({ name: 'thread', params: { imdbId: m.imdb_id } })"
                    class="text-xs px-2.5 py-1 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/80 transition cursor-pointer"
                  >
                    Threads
                  </button>
                </div>
              </div>

              <MovieAccordion
                v-if="expandedImdbId === m.imdb_id"
                :imdb-id="m.imdb_id"
                :tmdb-id="m.tmdb_id"
                :composite-score="m.composite_score"
                @open-modal="detailImdbId = $event"
                @pull-thread="router.push({ name: 'thread', params: { imdbId: $event } })"
              />
            </div>
          </div>
        </section>

        <!-- Section 3B: Incomplete Franchises / Trilogy Radar -->
        <section class="space-y-3">
          <div class="flex items-center justify-between gap-2">
            <div>
              <h2 class="text-base font-semibold text-zinc-100">Incomplete Franchises &amp; Trilogies</h2>
              <p class="text-xs text-zinc-400">
                TMDB collections where you own at least 1 film and 1 or more released installments are missing.
              </p>
            </div>
            <span class="text-xs text-zinc-400 tabular-nums">{{ franchises.length }} incomplete</span>
          </div>

          <div v-if="loadingFranchises && franchises.length === 0" class="py-10 text-center text-xs text-zinc-400">
            Scanning TMDB collections for incomplete trilogies &amp; franchises…
          </div>

          <div
            v-else-if="franchises.length === 0"
            class="rounded-2xl cg-surface p-10 text-center space-y-1.5 text-xs text-zinc-400"
          >
            <p class="text-zinc-200 font-medium text-sm">No incomplete franchises detected yet</p>
            <p class="text-zinc-500 max-w-md mx-auto">
              TMDB enrichment captures collection metadata automatically at zero extra API cost. Run <strong>Enrich Full Library</strong> in Settings to populate your franchise radar.
            </p>
          </div>

          <div v-else class="grid grid-cols-1 lg:grid-cols-2 gap-4">
            <article
              v-for="f in franchises"
              :key="f.collection_id"
              class="rounded-2xl cg-surface overflow-hidden flex flex-col justify-between"
            >
              <div class="p-4 border-b border-zinc-800/60 flex items-start justify-between gap-3">
                <div class="min-w-0 space-y-1">
                  <h3 class="text-sm font-semibold text-zinc-100 truncate">{{ f.name }}</h3>
                  <div class="text-xs text-zinc-400 tabular-nums">
                    <span class="text-emerald-300 font-medium">{{ f.owned_count }}/{{ f.total_released }} owned</span>
                    <span class="text-zinc-600 mx-1.5">·</span>
                    <span class="text-amber-300 font-medium">{{ f.missing_count }} missing</span>
                    <span v-if="f.watched_count > 0" class="text-zinc-500 ml-1.5">({{ f.watched_count }} watched)</span>
                  </div>
                  <div class="h-1.5 w-44 rounded-full bg-zinc-800 overflow-hidden">
                    <div class="h-full rounded-full bg-emerald-500" :style="{ width: `${f.completion_pct}%` }" />
                  </div>
                </div>

                <button
                  type="button"
                  @click="openFranchiseBatchGrab(f)"
                  class="h-8 px-3 rounded-full text-xs font-medium bg-zinc-100 hover:opacity-90 text-zinc-950 transition cursor-pointer shrink-0"
                >
                  Grab Missing ({{ f.missing_count }})
                </button>
              </div>

              <div class="divide-y divide-zinc-800/50">
                <div
                  v-for="m in f.movies"
                  :key="m.imdb_id"
                  class="px-4 py-2.5 flex items-center justify-between gap-3 hover:bg-zinc-800/25 transition"
                >
                  <div class="flex items-center gap-3 min-w-0">
                    <div class="w-8 h-12 rounded-md overflow-hidden border border-zinc-800/80 bg-zinc-950 shrink-0">
                      <MoviePoster
                        :poster-path="m.poster_path"
                        :imdb-id="m.imdb_id"
                        :title="m.title"
                        :year="m.year"
                        size="w185"
                        compact
                      />
                    </div>
                    <div class="min-w-0">
                      <div class="flex flex-wrap items-center gap-1.5">
                        <button
                          type="button"
                          @click="detailImdbId = m.imdb_id"
                          class="text-left text-xs font-medium hover:text-amber-300 truncate transition cursor-pointer text-zinc-100"
                        >
                          {{ m.title }}
                        </button>
                        <span v-if="m.year" class="text-[11px] text-zinc-500 tabular-nums">{{ m.year }}</span>
                        <span
                          v-if="!m.owned"
                          class="px-1.5 py-0.2 rounded bg-amber-500/15 border border-amber-500/30 text-[10px] font-medium text-amber-300"
                        >
                          Missing
                        </span>
                        <TransferBadges v-if="m.transfer" :summary="m.transfer" :library="m.library" :max-badges="1" class="hidden sm:inline-flex" />
                      </div>
                      <div v-if="m.composite_score !== null" class="text-[10px] text-zinc-500 tabular-nums">
                        Score {{ formatScore100(m.composite_score) }}/100
                      </div>
                    </div>
                  </div>

                  <div class="shrink-0">
                    <button
                      v-if="!m.owned && m.library.in_arr && !m.library.is_downloading && m.library.arr_id"
                      type="button"
                      :disabled="searchingMissingIds.has(m.imdb_id)"
                      @click="handleSearchMissingOne(m)"
                      class="h-7 px-3 inline-flex items-center rounded-full text-xs font-medium transition cursor-pointer disabled:opacity-45"
                      :class="
                        searchedMissingIds.has(m.imdb_id)
                          ? 'bg-emerald-500/15 border border-emerald-500/35 text-emerald-300'
                          : 'bg-zinc-100 hover:opacity-90 text-zinc-950'
                      "
                    >
                      {{
                        searchingMissingIds.has(m.imdb_id)
                          ? 'Searching…'
                          : searchedMissingIds.has(m.imdb_id)
                            ? '✓ Search Sent'
                            : 'Search Now'
                      }}
                    </button>
                    <LibraryActionButton
                      v-else
                      :library="m.library"
                      :grabbing="isGrabbing(m.imdb_id)"
                      :grabbed="isGrabbed(m.imdb_id)"
                      :feedback="grabMessage(m.imdb_id)"
                      play-label="Play"
                      hide-grab-when-has-file
                      size="sm"
                      @grab="grab(m, loadMissingAndFranchises)"
                    />
                  </div>
                </div>
              </div>
            </article>
          </div>
        </section>
      </div>
    </template>

    <!-- ==================== TAB 4: TRANSFER & EDITION GUIDE ==================== -->
    <template v-else-if="activeTab === 'guide'">
      <div class="flex items-center gap-1.5 overflow-x-auto md:overflow-visible md:flex-wrap pb-1 md:pb-0 cg-scroll-strip">
        <button
          v-for="p in guidePresets"
          :key="p.id"
          type="button"
          :aria-pressed="guidePreset === p.id"
          @click="guidePreset = p.id"
          class="h-8 px-3.5 inline-flex items-center rounded-full text-xs font-medium whitespace-nowrap transition cursor-pointer shrink-0"
          :class="
            guidePreset === p.id
              ? 'bg-zinc-100 text-zinc-950'
              : 'text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/70'
          "
        >
          {{ p.label }}
        </button>
      </div>

      <div class="flex flex-col sm:flex-row sm:items-center justify-between gap-2.5">
        <div class="flex flex-wrap items-center gap-2 flex-1">
          <input
            v-model="guideSearch"
            type="search"
            aria-label="Search transfer guide"
            placeholder="Search film, cut, audio mix, or technical note…"
            @input="scheduleGuideSearch"
            class="h-9 w-full sm:max-w-sm rounded-xl border border-zinc-800 bg-zinc-900/90 px-3.5 text-xs text-zinc-100 placeholder-zinc-500 focus:border-zinc-600"
          />
          <button
            type="button"
            :aria-pressed="guideInLibrary"
            @click="guideInLibrary = !guideInLibrary"
            class="h-9 px-3 inline-flex items-center rounded-xl border text-xs font-medium whitespace-nowrap transition cursor-pointer"
            :class="
              guideInLibrary
                ? 'border-emerald-500/40 bg-emerald-500/12 text-emerald-300'
                : 'border-zinc-800 bg-zinc-900/90 text-zinc-400 hover:text-zinc-200'
            "
          >
            Owned Only
          </button>
          <button
            v-if="compliantGuideCount > 0 || !guideHideCompliant"
            type="button"
            :aria-pressed="guideHideCompliant"
            @click="guideHideCompliant = !guideHideCompliant"
            class="h-9 px-3 inline-flex items-center rounded-xl border text-xs font-medium whitespace-nowrap transition cursor-pointer"
            :class="
              guideHideCompliant
                ? 'border-sky-500/40 bg-sky-500/12 text-sky-300'
                : 'border-zinc-800 bg-zinc-900/90 text-zinc-400 hover:text-zinc-200'
            "
            title="Hide owned films whose resolution & profile already match the transfer verdict"
          >
            {{
              guideHideCompliant
                ? `Hiding Optimal (${compliantGuideCount})`
                : `Hide Optimal (${compliantGuideCount})`
            }}
          </button>
          <button
            v-if="switchableVisibleGuideItems.length > 0"
            type="button"
            @click="toggleSelectSwitchableGuide"
            class="h-8 px-3 rounded-full border border-zinc-800 bg-zinc-900/80 hover:bg-zinc-800 text-xs text-zinc-300 transition cursor-pointer"
            title="Select owned films whose Radarr/Scryer profile differs from the recommended transfer tier (up to 100)"
          >
            {{
              switchableVisibleGuideItems.slice(0, 100).every((e) => selectedGuideIds.has(e.imdb_id))
                ? 'Deselect Switchable'
                : `Select Switchable (${Math.min(switchableVisibleGuideItems.length, 100)})`
            }}
          </button>
          <button
            v-if="ownedVisibleGuideItems.length > 0 && ownedVisibleGuideItems.length !== switchableVisibleGuideItems.length"
            type="button"
            @click="toggleSelectOwnedGuide"
            class="h-8 px-3 rounded-full border border-zinc-800 bg-zinc-900/80 hover:bg-zinc-800 text-xs text-zinc-300 transition cursor-pointer"
            title="Select visible owned films in Radarr/Scryer for batch profile switching (up to 100)"
          >
            {{
              ownedVisibleGuideItems.slice(0, 100).every((e) => selectedGuideIds.has(e.imdb_id))
                ? 'Deselect Owned'
                : `Select Owned (${Math.min(ownedVisibleGuideItems.length, 100)})`
            }}
          </button>
          <button
            v-if="missingVisibleGuideItems.length > 0 && selectedGuideIds.size === 0"
            type="button"
            @click="openGuideBatchGrab(missingVisibleGuideItems)"
            class="h-8 px-3.5 rounded-full bg-zinc-100 hover:opacity-90 text-zinc-950 text-xs font-medium transition cursor-pointer"
            title="Preview and batch-grab unowned films from this Transfer Guide view using mapped Quality Profiles (up to 100)"
          >
            Grab Missing ({{ Math.min(missingVisibleGuideItems.length, 100) }})
          </button>
          <button
            v-if="selectedGuideOwned.length > 0"
            type="button"
            @click="openGuideBatchSwitch(selectedGuideOwned)"
            class="h-8 px-3.5 rounded-full bg-emerald-500/15 hover:bg-emerald-500/25 border border-emerald-500/35 text-xs font-medium text-emerald-200 transition cursor-pointer"
          >
            Switch Profiles ({{ Math.min(selectedGuideOwned.length, 100) }})
          </button>
          <button
            v-if="selectedGuideMissing.length > 0"
            type="button"
            @click="openGuideBatchGrab(selectedGuideMissing, `${selectedGuideMissing.length} Selected`)"
            class="h-8 px-3.5 rounded-full bg-zinc-100 hover:opacity-90 text-zinc-950 text-xs font-medium transition cursor-pointer"
          >
            Grab Selected ({{ Math.min(selectedGuideMissing.length, 100) }})
          </button>
          <button
            v-if="selectedGuideIds.size > 0"
            type="button"
            @click="selectedGuideIds = new Set(); lastGuideClickedIdx = null"
            class="h-8 px-2.5 rounded-full text-xs text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/70 transition cursor-pointer"
          >
            Clear ({{ selectedGuideIds.size }})
          </button>
        </div>

        <div class="text-xs text-zinc-400 tabular-nums shrink-0">
          {{ displayedGuideItems.length }} {{ displayedGuideItems.length === 1 ? 'entry' : 'entries' }}
        </div>
      </div>

      <div v-if="loadingGuide && guideItems.length === 0" class="py-16 text-center text-xs text-zinc-400">
        Loading Transfer &amp; Edition Guide…
      </div>

      <section
        v-else-if="displayedGuideItems.length === 0"
        class="rounded-2xl cg-surface p-12 text-center space-y-2 text-sm text-zinc-400"
      >
        <p class="text-zinc-200 font-medium">
          {{
            guideHideCompliant && compliantGuideCount > 0
              ? `All ${compliantGuideCount} matching owned ${compliantGuideCount === 1 ? 'film is' : 'films are'} already optimal`
              : 'No transfer entries match this filter'
          }}
        </p>
        <p class="text-xs text-zinc-500">
          {{
            guideHideCompliant && compliantGuideCount > 0
              ? 'Toggle "Hiding Optimal" above if you want to browse already-compliant titles.'
              : 'Try clearing the search query or switching category pills.'
          }}
        </p>
      </section>

      <section v-else class="rounded-2xl cg-surface overflow-hidden divide-y divide-zinc-800/50">
        <div
          v-for="(entry, idx) in displayedGuideItems"
          :key="entry.imdb_id"
          class="transition"
          :class="
            selectedGuideIds.has(entry.imdb_id)
              ? 'bg-emerald-500/6'
              : expandedImdbId === entry.imdb_id
                ? 'bg-zinc-800/20'
                : ''
          "
        >
          <div
            role="button"
            tabindex="0"
            :aria-expanded="expandedImdbId === entry.imdb_id"
            @click="toggleExpand(entry.imdb_id)"
            @keydown.enter.self="toggleExpand(entry.imdb_id)"
            @keydown.space.self.prevent="toggleExpand(entry.imdb_id)"
            class="px-4 py-3.5 hover:bg-zinc-800/30 transition flex flex-col md:flex-row md:items-center justify-between gap-3 cursor-pointer"
          >
            <div class="flex items-start gap-3 min-w-0 flex-1">
              <div class="pt-4 shrink-0" @click.stop>
                <input
                  v-if="isGuideEntrySelectable(entry)"
                  type="checkbox"
                  :checked="selectedGuideIds.has(entry.imdb_id)"
                  @click.stop="toggleGuideSelect(entry, idx, $event)"
                  :aria-label="`Select ${entry.title} for batch action`"
                  title="Select for batch profile switch or grab (Shift+Click for range)"
                  class="rounded border-zinc-700 bg-zinc-950 accent-emerald-400 cursor-pointer"
                />
                <span v-else class="inline-block w-3.5" aria-hidden="true" />
              </div>

              <div class="w-9 h-[54px] rounded-lg overflow-hidden border border-zinc-800/80 bg-zinc-950 shrink-0">
                <MoviePoster
                  :poster-path="entry.poster_path"
                  :imdb-id="entry.imdb_id"
                  :title="entry.title"
                  :year="entry.year"
                  size="w185"
                  compact
                />
              </div>

              <div
                class="w-11 h-8 shrink-0 rounded-lg flex items-center justify-center text-[13px] font-semibold tabular-nums mt-0.5"
                :class="
                  entry.composite_score !== null || entry.imdb_rating !== null
                    ? scoreTone(entry.composite_score ?? (entry.imdb_rating !== null ? entry.imdb_rating * 10 : null))
                    : 'bg-zinc-900 border border-zinc-800 text-zinc-500 text-[11px]'
                "
                :title="
                  entry.composite_score === null && entry.imdb_rating === null
                    ? 'Not in local IMDb feature-film catalog (e.g. short film or TV movie)'
                    : undefined
                "
              >
                {{
                  entry.composite_score !== null
                    ? formatScore100(entry.composite_score)
                    : entry.imdb_rating !== null
                      ? formatTenTo100(entry.imdb_rating)
                      : 'N/A'
                }}
              </div>

              <div class="min-w-0 flex-1 space-y-1">
                <div class="flex flex-wrap items-center gap-2">
                  <span class="font-medium text-sm text-zinc-100">{{ entry.title }}</span>
                  <span v-if="entry.year" class="text-xs text-zinc-400 tabular-nums">{{ entry.year }}</span>
                  <TransferBadges :summary="entry" :library="entry.library" :max-badges="4" />
                </div>
                <p class="text-xs text-zinc-400 leading-relaxed line-clamp-2">{{ entry.transfer_note }}</p>
                <div
                  v-if="entry.recommended_edition || entry.avoid_editions.length"
                  class="text-[11px] text-zinc-500"
                >
                  <span v-if="entry.recommended_edition" class="text-emerald-300/90">
                    Cut: {{ entry.recommended_edition }}
                  </span>
                  <span v-if="entry.avoid_editions.length" class="text-rose-300/90 ml-2">
                    Avoid: {{ entry.avoid_editions.join(', ') }}
                  </span>
                </div>
              </div>
            </div>

            <div class="flex flex-wrap items-center gap-2 shrink-0 pl-12 md:pl-0" @click.stop>
              <span
                v-if="formatLibraryStatus(entry.library).shortLabel"
                class="hidden sm:inline-flex items-center gap-1.5 text-xs"
                :class="formatLibraryStatus(entry.library).textCls"
              >
                <span class="h-1.5 w-1.5 rounded-full" :class="formatLibraryStatus(entry.library).dotCls" />
                <span>{{ formatLibraryStatus(entry.library).shortLabel }}</span>
              </span>
              <button
                v-if="entry.library.in_arr && entry.library.arr_id && entry.recommended_profile_id && entry.recommended_profile_id !== entry.library.quality_profile_id"
                type="button"
                @click="openGuideProfileSwitch(entry)"
                class="h-8 px-3 inline-flex items-center rounded-full text-xs font-medium bg-amber-500/15 hover:bg-amber-500/25 border border-amber-500/35 text-amber-200 transition cursor-pointer"
              >
                Switch → {{ entry.recommended_profile_name || 'Recommended' }}
              </button>
              <button
                v-else-if="entry.library.in_arr && entry.library.arr_id && availableProfiles.length > 0"
                type="button"
                @click="openGuideProfileSwitch(entry)"
                class="h-8 px-3 inline-flex items-center rounded-full text-xs font-medium bg-zinc-800/80 hover:bg-zinc-700 border border-zinc-700/80 text-zinc-200 transition cursor-pointer"
              >
                Profile…
              </button>
              <a
                v-if="safeHttpUrl(entry.library.arr_url)"
                :href="safeHttpUrl(entry.library.arr_url)!"
                target="_blank"
                rel="noopener noreferrer"
                :aria-label="`Open ${entry.title} in ${entry.library.arr_source === 'scryer' ? 'Scryer' : 'Radarr'}`"
                :title="`Open in ${entry.library.arr_source === 'scryer' ? 'Scryer' : 'Radarr'}`"
                class="h-8 w-8 inline-flex items-center justify-center rounded-full border border-zinc-800 bg-zinc-950/80 hover:bg-zinc-800 text-xs text-zinc-400 hover:text-zinc-100 transition"
              >
                ↗
              </a>
              <button
                type="button"
                @click="router.push({ name: 'thread', params: { imdbId: entry.imdb_id } })"
                class="text-xs px-2.5 py-1 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/80 transition cursor-pointer"
              >
                Threads
              </button>
              <LibraryActionButton
                :library="entry.library"
                :grabbing="isGrabbing(entry.imdb_id)"
                :grabbed="isGrabbed(entry.imdb_id)"
                :feedback="grabMessage(entry.imdb_id)"
                play-label="Play"
                hide-grab-when-has-file
                size="sm"
                @grab="handleGuideGrab(entry)"
              />
            </div>
          </div>

          <MovieAccordion
            v-if="expandedImdbId === entry.imdb_id"
            :imdb-id="entry.imdb_id"
            :tmdb-id="entry.tmdb_id"
            :imdb-rating="entry.imdb_rating"
            :composite-score="entry.composite_score"
            @open-modal="detailImdbId = $event"
            @pull-thread="router.push({ name: 'thread', params: { imdbId: $event } })"
          />
        </div>
      </section>

      <!-- Sticky Floating Batch Action Bar for Transfer Guide -->
      <div
        v-if="selectedGuideIds.size > 0"
        class="sticky bottom-4 z-30 mx-auto max-w-3xl rounded-2xl border border-zinc-700/80 bg-zinc-950/95 backdrop-blur-md shadow-2xl px-4 py-3 flex flex-wrap items-center justify-between gap-3"
      >
        <div class="text-xs text-zinc-200 tabular-nums">
          <strong class="font-semibold text-zinc-100">{{ selectedGuideIds.size }}</strong> selected
          <span v-if="selectedGuideOwned.length > 0" class="text-zinc-400">
            · {{ selectedGuideOwned.length }} in *arr
          </span>
          <span v-if="selectedGuideMissing.length > 0" class="text-zinc-400">
            · {{ selectedGuideMissing.length }} missing
          </span>
          <span v-if="selectedGuideIds.size > 100" class="text-amber-300 ml-1">
            (batches capped at 100)
          </span>
        </div>
        <div class="flex flex-wrap items-center gap-2">
          <button
            v-if="selectedGuideOwned.length > 0"
            type="button"
            @click="openGuideBatchSwitch(selectedGuideOwned)"
            class="h-8 px-3.5 rounded-full bg-emerald-500/15 hover:bg-emerald-500/25 border border-emerald-500/35 text-xs font-medium text-emerald-200 transition cursor-pointer"
          >
            Switch Profiles ({{ Math.min(selectedGuideOwned.length, 100) }})
          </button>
          <button
            v-if="selectedGuideMissing.length > 0"
            type="button"
            @click="openGuideBatchGrab(selectedGuideMissing, `${selectedGuideMissing.length} Selected`)"
            class="h-8 px-3.5 rounded-full bg-zinc-100 hover:opacity-90 text-zinc-950 text-xs font-medium transition cursor-pointer"
          >
            Grab Selected ({{ Math.min(selectedGuideMissing.length, 100) }})
          </button>
          <button
            type="button"
            @click="selectedGuideIds = new Set(); lastGuideClickedIdx = null"
            class="h-8 px-3 rounded-full text-xs text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 transition cursor-pointer"
          >
            Clear
          </button>
        </div>
      </div>
    </template>

    <!-- ==================== TAB 5: JELLYFIN COLLECTIONS ==================== -->
    <template v-else>
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 class="text-base font-semibold text-zinc-100">Two-Way Jellyfin Collections</h2>
          <p class="text-xs text-zinc-400 mt-0.5">
            Safe 3-way reconciliation by default: preserves items added manually in Jellyfin and respects manual Jellyfin removals.
          </p>
        </div>

        <div class="flex items-center gap-2">
          <button
            v-if="jellyfinConfigured"
            type="button"
            :disabled="loadingRemoteCollections"
            @click="loadRemoteCollections"
            class="h-8 px-3 inline-flex items-center rounded-full text-xs font-medium bg-zinc-900 border border-zinc-800 hover:bg-zinc-800 text-zinc-300 transition cursor-pointer disabled:opacity-40"
          >
            {{ loadingRemoteCollections ? 'Scanning…' : 'Scan Jellyfin' }}
          </button>
          <button
            type="button"
            :disabled="syncingCollections || collections.length === 0 || !jellyfinConfigured"
            @click="handleSyncAllCollections"
            class="h-8 px-3.5 inline-flex items-center rounded-full text-xs font-medium bg-zinc-100 hover:opacity-90 text-zinc-950 transition cursor-pointer disabled:opacity-40"
          >
            {{ syncingCollections ? 'Syncing…' : 'Sync All Collections' }}
          </button>
        </div>
      </div>

      <div
        v-if="!jellyfinConfigured"
        class="rounded-2xl border border-amber-500/25 bg-amber-500/8 px-4 py-3 flex flex-col sm:flex-row sm:items-center justify-between gap-2 text-xs text-amber-200"
      >
        <span>Jellyfin is not currently configured — connect Jellyfin in Settings to sync smart collections.</span>
        <button
          type="button"
          @click="router.push({ name: 'settings' })"
          class="px-3 py-1.5 rounded-full bg-amber-400/20 hover:bg-amber-400/30 border border-amber-400/30 text-amber-200 font-medium transition cursor-pointer self-start sm:self-auto"
        >
          Open Settings →
        </button>
      </div>

      <div v-if="loadingCollections && collections.length === 0" class="py-12 text-center text-xs text-zinc-400">
        Loading Jellyfin collection sync rules…
      </div>

      <section
        v-else-if="collections.length === 0"
        class="rounded-2xl cg-surface p-12 text-center space-y-2 text-sm text-zinc-400"
      >
        <p class="text-zinc-200 font-medium">No Jellyfin collections synced yet</p>
        <p class="text-xs text-zinc-500 max-w-md mx-auto">
          Click <strong>Sync to Jellyfin</strong> on any Smart/Saved View in Discover, any Canon pack in Canons, or on the Following feed to create a live synced collection.
        </p>
      </section>

      <section v-else class="rounded-2xl cg-surface overflow-hidden divide-y divide-zinc-800/50 text-xs">
        <div
          v-for="col in collections"
          :key="col.id"
          class="px-4 py-3.5 flex flex-col sm:flex-row sm:items-center justify-between gap-3"
        >
          <div class="min-w-0 space-y-1">
            <div class="flex flex-wrap items-center gap-2">
              <span class="font-medium text-sm text-zinc-100">{{ col.collection_name }}</span>
              <span class="px-1.5 py-0.5 rounded bg-zinc-800 text-[10px] uppercase tracking-wider text-zinc-400">
                {{ col.source_kind.replace('_', ' ') }}
              </span>
              <span class="text-emerald-300 font-medium tabular-nums">{{ col.last_item_count }} owned films</span>
              <span
                v-if="col.pinned_jellyfin_ids && col.pinned_jellyfin_ids.length > 0"
                class="px-1.5 py-0.5 rounded bg-sky-500/12 border border-sky-500/25 text-[10px] text-sky-300 tabular-nums"
                title="Items added manually in Jellyfin are preserved across syncs"
              >
                +{{ col.pinned_jellyfin_ids.length }} kept from JF
              </span>
              <span
                v-if="col.excluded_jellyfin_ids && col.excluded_jellyfin_ids.length > 0"
                class="px-1.5 py-0.5 rounded bg-amber-500/12 border border-amber-500/25 text-[10px] text-amber-300 tabular-nums"
                title="Items removed manually in Jellyfin will not be re-added"
              >
                {{ col.excluded_jellyfin_ids.length }} JF removals respected
              </span>
            </div>
            <div class="text-[11px] text-zinc-500">
              Last synced: <span class="text-zinc-300">{{ formatShortDate(col.last_synced_at) }}</span>
              <span v-if="col.last_error" class="text-rose-300 ml-2">· {{ col.last_error }}</span>
            </div>
          </div>

          <div class="flex flex-wrap items-center gap-3 shrink-0">
            <select
              v-if="col.source_kind !== 'jellyfin_native'"
              :value="col.sync_mode || 'two_way'"
              @change="handleChangeCollectionSyncMode(col, ($event.target as HTMLSelectElement).value as JellyfinSyncMode)"
              aria-label="Collection sync mode"
              class="h-7 px-2 rounded-lg border border-zinc-800 bg-zinc-950/90 text-[11px] text-zinc-200 cursor-pointer"
            >
              <option value="two_way">Two-Way Merge</option>
              <option value="pull_only">Pull Only</option>
              <option value="push_mirror">Strict Mirror</option>
            </select>
            <span
              v-else
              class="px-2 py-0.5 rounded-lg border border-zinc-800 bg-zinc-900 text-[11px] text-zinc-300"
            >
              Jellyfin Pull
            </span>
            <label class="inline-flex items-center gap-1.5 text-zinc-300 cursor-pointer select-none">
              <input
                type="checkbox"
                :checked="col.enabled"
                @change="handleToggleCollectionField(col, 'enabled')"
                class="accent-amber-500"
              />
              <span>Enabled</span>
            </label>
            <label class="inline-flex items-center gap-1.5 text-zinc-300 cursor-pointer select-none">
              <input
                type="checkbox"
                :checked="col.auto_sync"
                @change="handleToggleCollectionField(col, 'auto_sync')"
                class="accent-amber-500"
              />
              <span>Auto-sync</span>
            </label>
            <button
              type="button"
              :disabled="syncingCollections || !jellyfinConfigured"
              @click="handleSyncOneCollection(col.id)"
              class="h-7 px-3 rounded-full bg-zinc-800 hover:bg-zinc-700 text-zinc-200 font-medium transition cursor-pointer disabled:opacity-40"
            >
              Sync Now
            </button>
            <button
              type="button"
              @click="handleDeleteCollection(col.id)"
              class="text-rose-400 hover:text-rose-300 cursor-pointer"
            >
              Remove
            </button>
          </div>
        </div>
      </section>

      <!-- Existing Collections on Jellyfin Server (Pull / Import for Two-Way Visibility) -->
      <section v-if="jellyfinConfigured" class="space-y-3 pt-2">
        <div class="flex items-center justify-between gap-2">
          <div>
            <h3 class="text-sm font-semibold text-zinc-100">Existing Collections on Jellyfin</h3>
            <p class="text-xs text-zinc-400">
              Collections already present on your Jellyfin server. Import them to track changes two-way without overwriting manual curations.
            </p>
          </div>
          <span class="text-xs text-zinc-400 tabular-nums">{{ remoteCollections.length }} found</span>
        </div>

        <div v-if="loadingRemoteCollections && remoteCollections.length === 0" class="py-8 text-center text-xs text-zinc-400">
          Scanning Jellyfin BoxSets…
        </div>

        <div
          v-else-if="remoteCollections.length === 0"
          class="rounded-2xl cg-surface p-8 text-center text-xs text-zinc-500"
        >
          No existing collections found on Jellyfin.
        </div>

        <div v-else class="rounded-2xl cg-surface overflow-hidden divide-y divide-zinc-800/50 text-xs">
          <div
            v-for="rc in remoteCollections"
            :key="rc.id"
            class="px-4 py-3 flex flex-col sm:flex-row sm:items-center justify-between gap-2.5"
          >
            <div class="min-w-0 flex items-center gap-2">
              <span class="font-medium text-zinc-100 truncate">{{ rc.name }}</span>
              <span class="text-zinc-500 tabular-nums">{{ rc.child_count }} {{ rc.child_count === 1 ? 'item' : 'items' }}</span>
              <span
                v-if="rc.already_linked"
                class="px-2 py-0.5 rounded-full bg-emerald-500/12 border border-emerald-500/25 text-[10px] text-emerald-300"
              >
                Linked
              </span>
            </div>

            <div class="flex items-center gap-2 shrink-0">
              <button
                v-if="!rc.already_linked"
                type="button"
                :disabled="importingRemoteId === rc.id"
                @click="handleImportRemoteCollection(rc, 'pull_only')"
                class="h-7 px-3 rounded-full bg-zinc-800 hover:bg-zinc-700 text-zinc-200 font-medium transition cursor-pointer disabled:opacity-40"
              >
                {{ importingRemoteId === rc.id ? 'Importing…' : 'Import from Jellyfin' }}
              </button>
            </div>
          </div>
        </div>
      </section>
    </template>

    <!-- Explicit Confirmation Modal for Quality Profile Switching -->
    <ModalDialog
      :open="!!pendingSwitch"
      :title="pendingSwitch?.title ?? ''"
      max-width-class="max-w-lg"
      :busy="pendingSwitch?.applying ?? false"
      @close="pendingSwitch = null"
    >
      <div v-if="pendingSwitch" class="space-y-4 text-xs">
        <p class="text-zinc-400 leading-relaxed">
          This updates <strong class="text-zinc-200">only the Quality Profile</strong> on the selected
          {{ pendingSwitch.items.length === 1 ? 'film' : `${pendingSwitch.items.length} films` }} in Radarr/Scryer.
          <template v-if="pendingSwitch.deleteExistingFiles && blockedDowngradeRows.length > 0">
            <strong class="text-rose-300">
              Existing files for the {{ blockedDowngradeRows.length }} blocked downgrade {{ blockedDowngradeRows.length === 1 ? 'film' : 'films' }} will be removed in Radarr after switching
            </strong>
            (other films stay untouched).
          </template>
          <template v-else>
            Existing files, paths, tags, and monitored status are never deleted or clobbered.
          </template>
        </p>

        <div
          v-if="pendingSwitch.items.length > 1 && availableProfiles.length > 0"
          class="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-zinc-800/80 bg-zinc-900/55 px-3.5 py-2"
        >
          <span class="text-xs text-zinc-400">Apply one profile to all {{ pendingSwitch.items.length }} films:</span>
          <select
            aria-label="Set target quality profile for all films in batch"
            @change="
              onPendingSwitchAllProfileChange(($event.target as HTMLSelectElement).value);
              ($event.target as HTMLSelectElement).value = '';
            "
            class="h-7 max-w-full px-2.5 rounded-lg bg-zinc-950 border border-zinc-700 text-zinc-200 text-xs font-medium cursor-pointer"
          >
            <option value="" disabled selected class="bg-zinc-900 text-zinc-400">
              Keep per-film target…
            </option>
            <option
              v-for="prof in availableProfiles"
              :key="prof.id"
              :value="prof.id"
              class="bg-zinc-900 text-zinc-100"
            >
              Set all → {{ prof.name }}
            </option>
          </select>
        </div>

        <div class="max-h-60 overflow-y-auto divide-y divide-zinc-800/60 rounded-xl border border-zinc-800/80 bg-zinc-900/50">
          <div
            v-for="row in pendingSwitch.items"
            :key="row.imdb_id"
            class="px-3.5 py-2.5 flex flex-col sm:flex-row sm:items-center justify-between gap-2 sm:gap-3"
          >
            <div class="min-w-0">
              <div class="font-medium text-zinc-100 truncate">
                {{ row.movie_title }}
                <span v-if="row.year" class="text-zinc-500 font-normal">({{ row.year }})</span>
              </div>
              <div v-if="row.savings_bytes && row.savings_bytes > 0" class="text-xs text-emerald-300 tabular-nums">
                Est. reclaimable: ~{{ formatBytesGb(row.savings_bytes) }}
              </div>
            </div>
            <div class="flex flex-wrap items-center gap-1.5 shrink-0 text-xs">
              <span class="px-2 py-0.5 rounded bg-zinc-800 text-zinc-400">{{ row.current_profile }}</span>
              <span class="text-zinc-600">→</span>
              <select
                v-if="availableProfiles.length > 0"
                :value="row.target_profile_id"
                @change="onPendingSwitchProfileChange(row, ($event.target as HTMLSelectElement).value)"
                :aria-label="`Target quality profile for ${row.movie_title}`"
                class="h-7 px-2 rounded-lg bg-emerald-500/12 border border-emerald-500/35 text-emerald-200 font-medium cursor-pointer"
              >
                <option
                  v-for="prof in availableProfiles"
                  :key="prof.id"
                  :value="prof.id"
                  class="bg-zinc-900 text-zinc-100"
                >
                  {{ prof.name }}
                </option>
              </select>
              <span
                v-else
                class="px-2 py-0.5 rounded bg-emerald-500/15 border border-emerald-500/30 text-emerald-300 font-medium"
              >
                {{ row.target_profile_name }}
              </span>
              <a
                v-if="safeHttpUrl(row.arr_url)"
                :href="safeHttpUrl(row.arr_url)!"
                target="_blank"
                rel="noopener noreferrer"
                :aria-label="`Open ${row.movie_title} in Radarr/Scryer`"
                title="Open in Radarr/Scryer (for manual Interactive Search)"
                class="h-7 w-7 inline-flex items-center justify-center rounded-lg border border-zinc-800 bg-zinc-950/80 hover:bg-zinc-800 text-zinc-400 hover:text-zinc-100 transition"
              >
                ↗
              </a>
            </div>
          </div>
        </div>

        <label class="flex items-start gap-2.5 rounded-xl border border-zinc-800/80 bg-zinc-900/55 px-3.5 py-2.5 text-xs text-zinc-300 cursor-pointer select-none">
          <input
            v-model="pendingSwitch.triggerSearch"
            :disabled="pendingSwitch.deleteExistingFiles && blockedDowngradeRows.length > 0"
            type="checkbox"
            class="mt-0.5 rounded border-zinc-700 bg-zinc-950 accent-emerald-400"
          />
          <span>
            <strong class="text-zinc-100 font-medium">Trigger search in Radarr/Scryer after switch</strong>
            <span class="block text-xs text-zinc-400 mt-0.5">
              Off by default. Fires an immediate movie search for updated titles.
            </span>
          </span>
        </label>

        <!-- Radarr No-Downgrade Warning + Explicit Opt-In File Removal -->
        <div
          v-if="blockedDowngradeRows.length > 0"
          class="rounded-xl border border-amber-500/35 bg-amber-500/10 p-3.5 space-y-2.5 text-xs"
        >
          <div class="text-amber-200 leading-relaxed">
            <strong class="font-semibold">Radarr won't auto-downgrade {{ blockedDowngradeRows.length === 1 ? 'this existing file' : `${blockedDowngradeRows.length} existing files` }} on search alone</strong>
            — your target profile ranks 2160p/Remux above the lower quality, so <code class="font-mono text-[11px]">MoviesSearch</code> treats the file on disk as already superior.
          </div>
          <p class="text-[11px] text-amber-200/80 leading-relaxed">
            <strong>Zero-deletion fix in Radarr:</strong> Settings → Profiles → drag allowed 1080p (or standard 4K) qualities <em>above</em> unchecked 2160p/Remux with <em>Upgrades Allowed</em> enabled — Radarr will then swap files only after the new release downloads. Or use the opt-in below:
          </p>
          <label class="flex items-start gap-2.5 rounded-lg border border-rose-500/35 bg-rose-500/10 px-3 py-2 text-xs text-rose-100 cursor-pointer select-none">
            <input
              v-model="pendingSwitch.deleteExistingFiles"
              @change="pendingSwitch.deleteExistingFiles && (pendingSwitch.triggerSearch = true)"
              type="checkbox"
              class="mt-0.5 rounded border-rose-400/50 bg-zinc-950 accent-rose-400"
            />
            <span>
              <strong class="font-semibold text-rose-200">
                Remove existing {{ blockedDowngradeRows.length === 1 ? 'file' : `${blockedDowngradeRows.length} files` }} in Radarr before searching
                <template v-if="blockedDowngradeBytes > 0">({{ formatBytesGb(blockedDowngradeBytes) }})</template>
              </strong>
              <span class="block text-[11px] text-rose-200/80 mt-0.5">
                Off by default. Deletes the current movie file via Radarr (uses Recycle Bin if configured) strictly after switching profile, then immediately triggers search.
              </span>
            </span>
          </label>
        </div>

        <div v-if="pendingSwitch.loadingPreview" class="text-zinc-400">
          Validating targets with Radarr/Scryer…
        </div>

        <div
          v-if="pendingSwitch.error"
          class="rounded-xl border border-rose-500/40 bg-rose-500/10 px-3.5 py-2.5 text-rose-200"
        >
          {{ pendingSwitch.error }}
        </div>
      </div>

      <template #footer>
        <button
          type="button"
          :disabled="pendingSwitch?.applying"
          @click="pendingSwitch = null"
          class="px-3.5 py-2 rounded-full text-xs font-medium text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 transition cursor-pointer disabled:opacity-40"
        >
          Cancel
        </button>
        <button
          type="button"
          :disabled="pendingSwitch?.loadingPreview || pendingSwitch?.applying"
          @click="confirmProfileSwitch"
          class="px-4 py-2 rounded-full text-xs font-medium transition cursor-pointer disabled:opacity-45"
          :class="
            pendingSwitch?.deleteExistingFiles && blockedDowngradeRows.length > 0
              ? 'bg-rose-500 hover:bg-rose-400 text-zinc-950 font-semibold'
              : 'bg-zinc-100 hover:opacity-90 text-zinc-950'
          "
        >
          {{
            pendingSwitch?.applying
              ? 'Applying…'
              : pendingSwitch?.deleteExistingFiles && blockedDowngradeRows.length > 0
                ? `Switch, Remove ${blockedDowngradeRows.length} & Search`
                : 'Confirm Switch'
          }}
        </button>
      </template>
    </ModalDialog>

    <!-- Interactive Release Picker Modal (Radarr /api/v3/release) -->
    <ModalDialog
      :open="!!releasePicker"
      :title="
        releasePicker
          ? `${releasePicker.recommended_edition ? `Find ${releasePicker.recommended_edition}` : 'Releases'} — ${releasePicker.title}${releasePicker.year ? ` (${releasePicker.year})` : ''}`
          : ''
      "
      max-width-class="max-w-3xl"
      @close="closeEditionReleasePicker"
    >
      <div v-if="releasePicker" class="space-y-3.5 text-xs">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div class="flex flex-wrap items-center gap-2 text-zinc-400">
            <span v-if="releasePicker.recommended_edition">
              Target Cut: <strong class="text-emerald-300 font-medium">{{ releasePicker.recommended_edition }}</strong>
            </span>
            <span v-if="releasePicker.data" class="tabular-nums text-zinc-500">
              <template v-if="releasePicker.recommended_edition">
                · {{ releasePicker.data.matching_count }} matching of {{ releasePicker.data.total }} releases
              </template>
              <template v-else>
                {{ releasePicker.data.total }} {{ releasePicker.data.total === 1 ? 'release' : 'releases' }} found (sorted by transfer tier &amp; quality)
              </template>
            </span>
          </div>
          <div class="flex items-center gap-2">
            <div
              v-if="releasePicker.recommended_edition && releasePicker.data && releasePicker.data.total > 0"
              class="h-8 inline-flex items-center rounded-full p-0.5 cg-segment text-[11px]"
            >
              <button
                type="button"
                @click="releasePicker.matchingOnly = true"
                class="h-full px-2.5 rounded-full font-medium transition cursor-pointer"
                :class="releasePicker.matchingOnly ? 'bg-zinc-900 text-zinc-100' : 'text-zinc-400 hover:text-zinc-200'"
              >
                Matching Cut ({{ releasePicker.data.matching_count }})
              </button>
              <button
                type="button"
                @click="releasePicker.matchingOnly = false"
                class="h-full px-2.5 rounded-full font-medium transition cursor-pointer"
                :class="!releasePicker.matchingOnly ? 'bg-zinc-900 text-zinc-100' : 'text-zinc-400 hover:text-zinc-200'"
              >
                All ({{ releasePicker.data.total }})
              </button>
            </div>
            <a
              v-if="safeHttpUrl(releasePicker.arr_url)"
              :href="safeHttpUrl(releasePicker.arr_url)!"
              target="_blank"
              rel="noopener noreferrer"
              class="h-8 px-3 inline-flex items-center rounded-full border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 text-[11px] text-zinc-300 transition"
            >
              Open in Radarr ↗
            </a>
          </div>
        </div>

        <div
          v-if="releasePicker.error"
          class="rounded-xl border border-rose-500/40 bg-rose-500/10 px-3.5 py-2.5 text-rose-200"
        >
          {{ releasePicker.error }}
        </div>

        <div v-if="releasePicker.loading" class="py-12 text-center text-zinc-400 space-y-1.5">
          <div class="text-zinc-200 font-medium">Searching your Radarr indexers…</div>
          <div class="text-[11px] text-zinc-500">Live indexer queries usually take 5–15 seconds.</div>
        </div>

        <div
          v-else-if="releasePicker.data && displayedInteractiveReleases.length === 0"
          class="rounded-xl border border-zinc-800/80 bg-zinc-900/50 p-8 text-center text-zinc-400 space-y-2"
        >
          <p v-if="releasePicker.matchingOnly && releasePicker.data.total > 0">
            No releases explicitly tagged <strong class="text-zinc-200">{{ releasePicker.recommended_edition }}</strong> were returned by your indexers.
          </p>
          <p v-else>
            No releases were returned by Radarr indexers for this film.
          </p>
          <button
            v-if="releasePicker.matchingOnly && releasePicker.data.total > 0"
            type="button"
            @click="releasePicker.matchingOnly = false"
            class="px-3.5 py-1.5 rounded-full bg-zinc-800 hover:bg-zinc-700 text-zinc-100 text-xs font-medium cursor-pointer"
          >
            Show All {{ releasePicker.data.total }} Releases
          </button>
        </div>

        <div
          v-else-if="displayedInteractiveReleases.length > 0"
          class="max-h-[440px] overflow-y-auto divide-y divide-zinc-800/60 rounded-xl border border-zinc-800/80 bg-zinc-900/45"
        >
          <div
            v-for="rel in displayedInteractiveReleases"
            :key="`${rel.indexer_id}-${rel.guid}`"
            class="px-3.5 py-2.5 flex flex-col sm:flex-row sm:items-center justify-between gap-2.5 hover:bg-zinc-800/35 transition"
          >
            <div class="min-w-0 space-y-1">
              <div class="font-mono text-[11px] text-zinc-100 break-all leading-snug">
                {{ rel.title }}
              </div>
              <div class="flex flex-wrap items-center gap-1.5 text-[10px] tabular-nums">
                <span
                  v-if="rel.edition_match === 'recommended'"
                  class="px-1.5 py-0.5 rounded border border-emerald-500/35 bg-emerald-500/15 text-emerald-300 font-medium"
                >
                  ✓ Matches {{ releasePicker.recommended_edition || 'Cut' }}
                </span>
                <span
                  v-else-if="rel.edition_match === 'avoided'"
                  class="px-1.5 py-0.5 rounded border border-rose-500/35 bg-rose-500/15 text-rose-300 font-medium"
                >
                  Avoided Cut
                </span>
                <span
                  v-if="rel.quality_name"
                  class="px-1.5 py-0.5 rounded border text-zinc-200"
                  :class="rel.tier_match ? 'border-sky-500/35 bg-sky-500/15 text-sky-200' : 'border-zinc-700/80 bg-zinc-800/80 text-zinc-300'"
                >
                  {{ rel.quality_name }}
                </span>
                <span v-if="rel.size_bytes > 0" class="text-zinc-300 font-medium">
                  {{ formatBytesGb(rel.size_bytes) }}
                </span>
                <span class="text-zinc-400">· {{ rel.indexer }}</span>
                <span v-if="rel.seeders !== null" class="text-zinc-400">
                  · {{ rel.seeders }} seed{{ rel.seeders === 1 ? '' : 's' }}
                </span>
                <span v-else-if="rel.age_days !== null" class="text-zinc-400">
                  · {{ rel.age_days }}d
                </span>
                <span
                  v-if="rel.custom_format_score !== 0"
                  class="px-1.5 py-0.5 rounded bg-zinc-800/90 text-zinc-300"
                >
                  CF {{ rel.custom_format_score > 0 ? `+${rel.custom_format_score}` : rel.custom_format_score }}
                </span>
                <span
                  v-if="rel.rejected && rel.rejections.length > 0"
                  :title="rel.rejections.join(' · ')"
                  class="px-1.5 py-0.5 rounded border border-amber-500/35 bg-amber-500/12 text-amber-300 cursor-help"
                >
                  ⚠ {{ rel.rejections[0] }}
                </span>
              </div>
            </div>

            <div class="flex items-center gap-1.5 shrink-0">
              <button
                type="button"
                :disabled="releasePicker.grabbingGuid === rel.guid || releasePicker.grabbedGuids.includes(rel.guid)"
                @click="handleGrabInteractiveRelease(rel)"
                class="h-7 px-3 rounded-full text-[11px] font-medium transition cursor-pointer disabled:opacity-50 whitespace-nowrap"
                :class="
                  releasePicker.grabbedGuids.includes(rel.guid)
                    ? 'bg-emerald-500/20 border border-emerald-500/40 text-emerald-300'
                    : rel.edition_match === 'recommended'
                      ? 'bg-zinc-100 hover:opacity-90 text-zinc-950 font-semibold'
                      : 'bg-zinc-800 hover:bg-zinc-700 text-zinc-200'
                "
              >
                {{
                  releasePicker.grabbedGuids.includes(rel.guid)
                    ? '✓ Sent'
                    : releasePicker.grabbingGuid === rel.guid
                      ? 'Grabbing…'
                      : 'Grab'
                }}
              </button>
            </div>
          </div>
        </div>
      </div>

      <template #footer>
        <button
          type="button"
          @click="closeEditionReleasePicker"
          class="px-3.5 py-2 rounded-full text-xs font-medium text-zinc-300 hover:text-zinc-100 hover:bg-zinc-800 transition cursor-pointer"
        >
          Close
        </button>
      </template>
    </ModalDialog>

    <!-- Smart Grab Guard Modal (Edition / Unmapped Transfer Profile Protection) -->
    <ModalDialog
      :open="!!grabGuard"
      :title="grabGuard ? `Transfer & Edition Check — ${grabGuard.entry.title}` : ''"
      max-width-class="max-w-lg"
      :busy="grabGuard?.submitting ?? false"
      @close="grabGuard = null"
    >
      <div v-if="grabGuard" class="space-y-4 text-xs">
        <div class="flex flex-wrap items-center gap-2">
          <TransferBadges :summary="grabGuard.entry" :max-badges="4" />
        </div>

        <div
          v-if="grabGuard.needsProfileMapping"
          class="rounded-xl border border-amber-500/35 bg-amber-500/10 px-3.5 py-3 space-y-2 text-amber-200"
        >
          <p class="leading-relaxed">
            This film is flagged to <strong>keep 1080p</strong>, but you have not mapped a 1080p Quality Profile for this tier yet — grabbing with your default profile may download a botched/fake 4K release.
          </p>
          <button
            type="button"
            @click="grabGuard = null; router.push({ name: 'settings' })"
            class="px-3 py-1 rounded-full bg-amber-400/20 hover:bg-amber-400/30 border border-amber-400/35 text-amber-100 font-medium cursor-pointer"
          >
            Configure Transfer Profiles in Settings →
          </button>
        </div>

        <div v-if="availableProfiles.length > 0" class="space-y-1.5">
          <label for="grab-guard-profile" class="block text-[11px] font-medium text-zinc-300">
            Target Quality Profile for this Grab
          </label>
          <select
            id="grab-guard-profile"
            v-model="grabGuard.selectedProfileId"
            class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 cursor-pointer"
          >
            <option value="">Connector default profile</option>
            <option v-for="prof in availableProfiles" :key="prof.id" :value="prof.id">
              {{ prof.name }}
            </option>
          </select>
        </div>

        <div
          v-if="grabGuard.needsSpecialCut"
          class="rounded-xl border border-sky-500/35 bg-sky-500/10 px-3.5 py-3 space-y-2 text-sky-200"
        >
          <p class="leading-relaxed">
            Recommended edition: <strong>{{ grabGuard.entry.recommended_edition }}</strong>.
            <span v-if="grabGuard.entry.edition_note"> {{ grabGuard.entry.edition_note }}</span>
          </p>
          <label class="flex items-start gap-2 cursor-pointer select-none text-zinc-200">
            <input
              v-model="grabGuard.addWithoutAutoSearch"
              type="checkbox"
              class="mt-0.5 accent-sky-400"
            />
            <span>
              <strong>Add monitored without auto-search</strong>
              <span class="block text-[11px] text-zinc-400">
                Recommended so Radarr doesn't automatically grab the wrong cut — pick the {{ grabGuard.entry.recommended_edition }} release interactively in Radarr.
              </span>
            </span>
          </label>
        </div>

        <div
          v-if="grabGuard.error"
          class="rounded-xl border border-rose-500/40 bg-rose-500/10 px-3.5 py-2.5 text-rose-200"
        >
          {{ grabGuard.error }}
        </div>
      </div>

      <template #footer>
        <button
          type="button"
          :disabled="grabGuard?.submitting"
          @click="grabGuard = null"
          class="px-3.5 py-2 rounded-full text-xs font-medium text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 transition cursor-pointer disabled:opacity-40"
        >
          Cancel
        </button>
        <button
          type="button"
          :disabled="grabGuard?.submitting"
          @click="confirmGrabGuard"
          class="px-4 py-2 rounded-full text-xs font-medium bg-zinc-100 hover:opacity-90 text-zinc-950 transition cursor-pointer disabled:opacity-45"
        >
          {{
            grabGuard?.submitting
              ? 'Adding…'
              : grabGuard?.addWithoutAutoSearch
                ? 'Add Monitored (No Auto-Search)'
                : 'Grab with Selected Profile'
          }}
        </button>
      </template>
    </ModalDialog>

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
      @updated="activeTab === 'guide' ? loadGuide() : loadAudit()"
    />
  </div>
</template>
