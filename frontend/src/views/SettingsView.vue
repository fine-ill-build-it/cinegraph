<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed, inject, onMounted, reactive, ref, watch } from 'vue';
import {
  deleteJellyfinCollection,
  fetchCriticsRegistry,
  fetchJellyfinCollections,
  fetchRadarrOptions,
  fetchStatus,
  importCriticCorpus,
  parseFiniteNumber,
  saveSetupConfig,
  syncAllJellyfinCollections,
  syncJellyfinCollection,
  syncTransfers,
  testConnectors,
  toggleRegistryCritic,
  triggerCriticsSync,
  triggerEnrichSync,
  triggerImdbSync,
  triggerLibrarySync,
  type ConnectorHealth,
  type JellyfinCollectionSyncRow,
  type RadarrOptionsResponse,
  type RegistryCriticEntry,
  type StatusResponse,
} from '../api/client';
import { JOB_EVENTS_KEY, LAST_COMPLETED_AT_KEY, OPEN_WIZARD_KEY } from '../keys';

const jobEvents = inject(JOB_EVENTS_KEY);
const lastCompletedAt = inject(LAST_COMPLETED_AT_KEY);
const openWizard = inject(OPEN_WIZARD_KEY);

const statusData = ref<StatusResponse | null>(null);
const registryCritics = ref<RegistryCriticEntry[]>([]);
const radarrOptions = ref<RadarrOptionsResponse | null>(null);
const loadingRadarrOptions = ref(false);
const healthResults = ref<ConnectorHealth[]>([]);
const testing = ref(false);
const startingSync = ref(false);
const savingSection = ref<string | null>(null);
const minVotesOverride = ref<number | string>(500);
const minVotesDirty = ref(false);
const enrichLimit = ref<number | string>(150);
const actionError = ref<string | null>(null);
const actionNotice = ref<string | null>(null);

const editingConnector = ref<'radarr' | 'scryer' | 'jellyfin' | 'plex' | 'emby' | null>(null);
const showCustomCriticImport = ref(false);
const showAllRegistryCritics = ref(false);
const togglingCriticId = ref<string | null>(null);
const importingCustom = ref(false);

const rssUrl = ref('');
const rssCriticId = ref('');
const rssCriticName = ref('');
const rssPublication = ref('');
const corpusText = ref('');

const radarrForm = reactive({
  enabled: false,
  url: '',
  apiKey: '',
  qualityProfileId: 1 as number | string,
  rootFolderPath: '/movies',
});

const scryerForm = reactive({
  enabled: false,
  url: '',
  apiKey: '',
  qualityProfileId: '1080p',
  rootFolderPath: '/movies',
});

const jellyfinForm = reactive({
  enabled: false,
  url: '',
  publicUrl: '',
  apiKey: '',
  userId: '',
});

const plexForm = reactive({
  enabled: false,
  url: '',
  publicUrl: '',
  token: '',
  sectionIds: '',
});

const embyForm = reactive({
  enabled: false,
  url: '',
  publicUrl: '',
  apiKey: '',
  userId: '',
});

const tmdbKeyInput = ref('');
const omdbKeyInput = ref('');
const tmdbPaid = ref(false);
const omdbPaid = ref(false);

const transfersForm = reactive({
  remoteUrl: '',
  botched4kProfileId: '',
  noOfficial4kProfileId: '',
  spaceSaver1080pProfileId: '',
  reference4kProfileId: '',
  worthIt4kProfileId: '',
  upscaleHdrProfileId: '',
  hd1080pProfileId: '',
});
const syncingTransfers = ref(false);
const jellyfinCollections = ref<JellyfinCollectionSyncRow[]>([]);
const syncingCollections = ref(false);

function hydrateForms(st: StatusResponse) {
  const cfg = st.config;
  tmdbPaid.value = Boolean(cfg.tmdb_paid);
  omdbPaid.value = Boolean(cfg.omdb_paid);
  radarrForm.enabled = cfg.radarr.enabled;
  radarrForm.url = cfg.radarr.url;
  radarrForm.qualityProfileId = cfg.radarr.quality_profile_id ?? 1;
  radarrForm.rootFolderPath = cfg.radarr.root_folder_path || '/movies';

  scryerForm.enabled = cfg.scryer.enabled;
  scryerForm.url = cfg.scryer.url;
  scryerForm.qualityProfileId = cfg.scryer.quality_profile_id || '1080p';
  scryerForm.rootFolderPath = cfg.scryer.root_folder_path || '/movies';

  jellyfinForm.enabled = cfg.jellyfin.enabled;
  jellyfinForm.url = cfg.jellyfin.url;
  jellyfinForm.publicUrl = cfg.jellyfin.public_url || '';

  plexForm.enabled = cfg.plex.enabled;
  plexForm.url = cfg.plex.url;
  plexForm.publicUrl = cfg.plex.public_url || '';
  plexForm.sectionIds = (cfg.plex.section_ids ?? []).join(', ');

  embyForm.enabled = cfg.emby.enabled;
  embyForm.url = cfg.emby.url;
  embyForm.publicUrl = cfg.emby.public_url || '';

  if (cfg.transfers) {
    transfersForm.remoteUrl = cfg.transfers.remote_url || '';
    transfersForm.botched4kProfileId = cfg.transfers.profile_mappings?.botched_4k_profile_id || '';
    transfersForm.noOfficial4kProfileId =
      cfg.transfers.profile_mappings?.no_official_4k_profile_id || '';
    transfersForm.spaceSaver1080pProfileId =
      cfg.transfers.profile_mappings?.space_saver_1080p_profile_id || '';
    transfersForm.reference4kProfileId = cfg.transfers.profile_mappings?.reference_4k_profile_id || '';
    transfersForm.worthIt4kProfileId = cfg.transfers.profile_mappings?.worth_it_4k_profile_id || '';
    transfersForm.upscaleHdrProfileId = cfg.transfers.profile_mappings?.upscale_hdr_profile_id || '';
    transfersForm.hd1080pProfileId = cfg.transfers.profile_mappings?.hd_1080p_profile_id || '';
  }
}

async function loadRadarrDropdownOptions() {
  if (!statusData.value?.config.radarr.configured) return;
  loadingRadarrOptions.value = true;
  try {
    radarrOptions.value = await fetchRadarrOptions();
  } catch {
    // Keep manual inputs gracefully if Radarr is temporarily unreachable
  } finally {
    loadingRadarrOptions.value = false;
  }
}

async function refreshStatus() {
  try {
    const [st, reg, cols] = await Promise.all([
      fetchStatus(),
      fetchCriticsRegistry(),
      fetchJellyfinCollections().catch(() => ({ jellyfin_configured: false, items: [] })),
    ]);
    statusData.value = st;
    registryCritics.value = reg.builtin;
    jellyfinCollections.value = cols.items;
    if (!editingConnector.value) {
      hydrateForms(st);
    }
    if (!minVotesDirty.value) {
      minVotesOverride.value = st.config.imdb_min_votes;
    }
    if (st.config.radarr.configured && !radarrOptions.value) {
      void loadRadarrDropdownOptions();
    }
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  }
}

function toggleEditConnector(which: 'radarr' | 'scryer' | 'jellyfin' | 'plex' | 'emby') {
  if (editingConnector.value === which) {
    editingConnector.value = null;
    return;
  }
  if (statusData.value) hydrateForms(statusData.value);
  radarrForm.apiKey = '';
  scryerForm.apiKey = '';
  jellyfinForm.apiKey = '';
  jellyfinForm.userId = '';
  plexForm.token = '';
  embyForm.apiKey = '';
  embyForm.userId = '';
  editingConnector.value = which;
  if (which === 'radarr' && statusData.value?.config.radarr.configured) {
    void loadRadarrDropdownOptions();
  }
}

function radarrProfileName(id: number | null | undefined): string {
  if (!id) return 'Default';
  const match = radarrOptions.value?.quality_profiles.find((p) => p.id === id);
  return match ? match.name : `Profile #${id}`;
}

function profileOptionLabel(p: { name: string; summary?: string }): string {
  return p.summary ? `${p.name} — ${p.summary}` : p.name;
}

function validateTransferProfileMapping(
  profileIdStr: string,
  expected: '1080p_cap' | '4k' | '4k_standard',
): { tone: 'ok' | 'info' | 'warn'; text: string } | null {
  const trimmed = profileIdStr.trim();
  if (!trimmed || !radarrOptions.value?.quality_profiles.length) return null;
  const prof = radarrOptions.value.quality_profiles.find((p) => String(p.id) === trimmed);
  if (!prof || prof.max_resolution === undefined || prof.max_resolution === 0) return null;

  if (expected === '1080p_cap') {
    if (prof.allows_2160p) {
      return {
        tone: 'warn',
        text: `"${prof.name}" allows 2160p (4K) — pick a 1080p-capped profile so Radarr won't grab 4K.`,
      };
    }
    if (prof.can_auto_downgrade_from_4k === false) {
      if (prof.upgrade_allowed === false) {
        return {
          tone: 'info',
          text: `Capped at ${prof.max_resolution}p, but "Upgrades Allowed" is OFF in Radarr — enable it (with 1080p ranked above 2160p) so Radarr auto-replaces existing 4K files.`,
        };
      }
      return {
        tone: 'info',
        text: `Capped at ${prof.max_resolution}p for new grabs, but Radarr ranks 2160p above 1080p — drag 1080p above 2160p in Radarr (with Upgrades Allowed) for zero-deletion auto-downgrades, or opt in to remove existing files when switching.`,
      };
    }
    return {
      tone: 'ok',
      text: `Verified: capped at ${prof.max_resolution}p${prof.allows_remux ? ' (Remux)' : ''} · Auto-downgrade ready.`,
    };
  }

  if (!prof.allows_2160p) {
    return {
      tone: 'warn',
      text: `"${prof.name}" does not allow 2160p (max ${prof.max_resolution}p) — pick a 4K profile.`,
    };
  }
  if (expected === '4k_standard' && !prof.allows_remux && prof.can_auto_downgrade_from_remux === false) {
    if (prof.upgrade_allowed === false) {
      return {
        tone: 'info',
        text: `Allows 2160p (non-Remux), but "Upgrades Allowed" is OFF in Radarr — enable it so Radarr auto-replaces Remuxes.`,
      };
    }
    return {
      tone: 'info',
      text: `Allows 2160p (non-Remux), but Radarr ranks Remux-2160p above standard 4K — drag Bluray/WEB-2160p above Remux in Radarr for zero-deletion Remux downgrades.`,
    };
  }
  return {
    tone: 'ok',
    text: `Verified: allows 2160p${prof.allows_remux ? ' (Remux)' : ''}.`,
  };
}

const transferValidations = computed(() => ({
  botched4k: validateTransferProfileMapping(transfersForm.botched4kProfileId, '1080p_cap'),
  noOfficial4k: validateTransferProfileMapping(transfersForm.noOfficial4kProfileId, '1080p_cap'),
  spaceSaver: validateTransferProfileMapping(transfersForm.spaceSaver1080pProfileId, '1080p_cap'),
  reference4k: validateTransferProfileMapping(transfersForm.reference4kProfileId, '4k'),
  worthIt4k: validateTransferProfileMapping(transfersForm.worthIt4kProfileId, '4k_standard'),
  upscaleHdr: validateTransferProfileMapping(transfersForm.upscaleHdrProfileId, '4k'),
  hd1080p: validateTransferProfileMapping(transfersForm.hd1080pProfileId, '1080p_cap'),
}));

async function saveRadarr(clearKey = false) {
  if (savingSection.value) return;
  const qp = parseFiniteNumber(radarrForm.qualityProfileId);
  if (qp === null || qp < 1) {
    actionError.value = 'Radarr Quality Profile ID must be a positive number';
    return;
  }
  savingSection.value = 'radarr';
  actionError.value = null;
  actionNotice.value = null;
  try {
    await saveSetupConfig({
      radarr: {
        enabled: radarrForm.enabled,
        url: radarrForm.url.trim(),
        api_key: !clearKey && radarrForm.apiKey.trim() ? radarrForm.apiKey.trim() : undefined,
        clear_api_key: clearKey,
        quality_profile_id: Math.round(qp),
        root_folder_path: radarrForm.rootFolderPath.trim() || '/movies',
      },
    });
    radarrForm.apiKey = '';
    editingConnector.value = null;
    actionNotice.value = clearKey ? 'Radarr API key cleared.' : 'Radarr configuration saved.';
    await refreshStatus();
    void loadRadarrDropdownOptions();
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    savingSection.value = null;
  }
}

async function saveScryer(clearKey = false) {
  if (savingSection.value) return;
  savingSection.value = 'scryer';
  actionError.value = null;
  actionNotice.value = null;
  try {
    await saveSetupConfig({
      scryer: {
        enabled: scryerForm.enabled,
        url: scryerForm.url.trim(),
        api_key: !clearKey && scryerForm.apiKey.trim() ? scryerForm.apiKey.trim() : undefined,
        clear_api_key: clearKey,
        quality_profile_id: scryerForm.qualityProfileId.trim() || '1080p',
        root_folder_path: scryerForm.rootFolderPath.trim() || '/movies',
      },
    });
    scryerForm.apiKey = '';
    editingConnector.value = null;
    actionNotice.value = clearKey ? 'Scryer API key cleared.' : 'Scryer configuration saved.';
    await refreshStatus();
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    savingSection.value = null;
  }
}

async function saveJellyfin(clearKey = false) {
  if (savingSection.value) return;
  savingSection.value = 'jellyfin';
  actionError.value = null;
  actionNotice.value = null;
  try {
    await saveSetupConfig({
      jellyfin: {
        enabled: jellyfinForm.enabled,
        url: jellyfinForm.url.trim(),
        public_url: jellyfinForm.publicUrl.trim(),
        api_key: !clearKey && jellyfinForm.apiKey.trim() ? jellyfinForm.apiKey.trim() : undefined,
        clear_api_key: clearKey,
        user_id: jellyfinForm.userId.trim() || undefined,
      },
    });
    jellyfinForm.apiKey = '';
    jellyfinForm.userId = '';
    editingConnector.value = null;
    actionNotice.value = clearKey ? 'Jellyfin API key cleared.' : 'Jellyfin configuration saved.';
    await refreshStatus();
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    savingSection.value = null;
  }
}

async function savePlex(clearToken = false) {
  if (savingSection.value) return;
  savingSection.value = 'plex';
  actionError.value = null;
  actionNotice.value = null;
  try {
    const sections = plexForm.sectionIds
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    await saveSetupConfig({
      plex: {
        enabled: plexForm.enabled,
        url: plexForm.url.trim(),
        public_url: plexForm.publicUrl.trim(),
        token: !clearToken && plexForm.token.trim() ? plexForm.token.trim() : undefined,
        clear_token: clearToken,
        section_ids: sections,
      },
    });
    plexForm.token = '';
    editingConnector.value = null;
    actionNotice.value = clearToken ? 'Plex token cleared.' : 'Plex configuration saved.';
    await refreshStatus();
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    savingSection.value = null;
  }
}

async function saveEmby(clearKey = false) {
  if (savingSection.value) return;
  savingSection.value = 'emby';
  actionError.value = null;
  actionNotice.value = null;
  try {
    await saveSetupConfig({
      emby: {
        enabled: embyForm.enabled,
        url: embyForm.url.trim(),
        public_url: embyForm.publicUrl.trim(),
        api_key: !clearKey && embyForm.apiKey.trim() ? embyForm.apiKey.trim() : undefined,
        clear_api_key: clearKey,
        user_id: embyForm.userId.trim() || undefined,
      },
    });
    embyForm.apiKey = '';
    embyForm.userId = '';
    editingConnector.value = null;
    actionNotice.value = clearKey ? 'Emby API key cleared.' : 'Emby configuration saved.';
    await refreshStatus();
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    savingSection.value = null;
  }
}

async function saveTmdbKey(clear = false) {
  if (savingSection.value) return;
  if (!clear && !tmdbKeyInput.value.trim()) return;
  savingSection.value = 'tmdb';
  actionError.value = null;
  actionNotice.value = null;
  try {
    await saveSetupConfig(
      clear
        ? { clear_tmdb_api_key: true, tmdb_paid: tmdbPaid.value }
        : { tmdb_api_key: tmdbKeyInput.value.trim(), tmdb_paid: tmdbPaid.value },
    );
    tmdbKeyInput.value = '';
    actionNotice.value = clear
      ? 'TMDB API key cleared.'
      : 'TMDB key saved — click Test All Connections to verify.';
    await refreshStatus();
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    savingSection.value = null;
  }
}

async function toggleTmdbPaid() {
  if (savingSection.value) return;
  savingSection.value = 'tmdb_paid';
  actionError.value = null;
  actionNotice.value = null;
  try {
    await saveSetupConfig({ tmdb_paid: tmdbPaid.value });
    actionNotice.value = tmdbPaid.value
      ? 'TMDB Paid mode enabled — higher concurrency & unlimited catalog enrichment.'
      : 'TMDB switched to Free-tier pacing.';
    await refreshStatus();
  } catch (err) {
    tmdbPaid.value = !tmdbPaid.value;
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    savingSection.value = null;
  }
}

async function saveOmdbKey(clear = false) {
  if (savingSection.value) return;
  if (!clear && !omdbKeyInput.value.trim()) return;
  savingSection.value = 'omdb';
  actionError.value = null;
  actionNotice.value = null;
  try {
    await saveSetupConfig(
      clear
        ? { clear_omdb_api_key: true, omdb_paid: omdbPaid.value }
        : { omdb_api_key: omdbKeyInput.value.trim(), omdb_paid: omdbPaid.value },
    );
    omdbKeyInput.value = '';
    actionNotice.value = clear
      ? 'OMDb API key cleared.'
      : 'OMDb key saved — click Test All Connections to verify.';
    await refreshStatus();
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    savingSection.value = null;
  }
}

async function toggleOmdbPaid() {
  if (savingSection.value) return;
  savingSection.value = 'omdb_paid';
  actionError.value = null;
  actionNotice.value = null;
  try {
    await saveSetupConfig({ omdb_paid: omdbPaid.value });
    actionNotice.value = omdbPaid.value
      ? 'OMDb Paid mode enabled — 900/day free cap bypassed & concurrent full-library sync unlocked.'
      : 'OMDb switched to Free-tier 900/day budget.';
    await refreshStatus();
  } catch (err) {
    omdbPaid.value = !omdbPaid.value;
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    savingSection.value = null;
  }
}

async function runConnectorTests() {
  testing.value = true;
  actionError.value = null;
  try {
    healthResults.value = await testConnectors();
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    testing.value = false;
  }
}

async function startImdbSync() {
  if (startingSync.value) return;
  const parsed = parseFiniteNumber(minVotesOverride.value);
  if (parsed === null || parsed < 100) {
    actionError.value = 'IMDb minimum votes must be a number >= 100';
    return;
  }
  startingSync.value = true;
  actionError.value = null;
  actionNotice.value = null;
  try {
    const res = await triggerImdbSync(Math.round(parsed));
    if (res.queued) {
      actionNotice.value = `IMDb sync queued (position ${res.queue_position ?? 1}) — will start automatically.`;
    }
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    startingSync.value = false;
  }
}

async function startLibrarySync(target: 'all' | 'radarr' | 'scryer' | 'jellyfin' | 'plex' | 'emby') {
  if (startingSync.value) return;
  startingSync.value = true;
  actionError.value = null;
  actionNotice.value = null;
  try {
    const res = await triggerLibrarySync(target);
    if (res.queued) {
      actionNotice.value = `Library sync (${target}) queued behind active run — will start automatically.`;
    }
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    startingSync.value = false;
  }
}

async function startEnrichSync(source: 'all' | 'tmdb' | 'omdb', scope: 'catalog' | 'library' = 'catalog') {
  if (startingSync.value) return;
  const parsed = parseFiniteNumber(enrichLimit.value);
  if (scope === 'catalog' && (parsed === null || parsed < 1)) {
    actionError.value = 'Enrich batch size must be between 1 and 500';
    return;
  }
  startingSync.value = true;
  actionError.value = null;
  actionNotice.value = null;
  try {
    const res = await triggerEnrichSync({
      source,
      scope,
      limit: scope === 'library' ? 5000 : Math.min(500, Math.round(parsed ?? 150)),
    });
    const label = source === 'omdb' ? 'OMDb' : source === 'tmdb' ? 'TMDB' : 'Metadata';
    if (res.queued) {
      actionNotice.value = `${label} ${scope === 'library' ? 'full-library' : 'batch'} enrichment queued (position ${res.queue_position ?? 1}) — will run automatically.`;
    } else if (scope === 'library') {
      actionNotice.value = `Full-library ${label} enrichment started — watch live progress below.`;
    }
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    startingSync.value = false;
  }
}

async function startCriticsSync() {
  if (startingSync.value) return;
  startingSync.value = true;
  actionError.value = null;
  actionNotice.value = null;
  try {
    const res = await triggerCriticsSync();
    if (res.queued) {
      actionNotice.value = 'Critics sync queued behind active run — will start automatically.';
    }
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    startingSync.value = false;
  }
}

async function saveTransfersConfig() {
  if (savingSection.value) return;
  savingSection.value = 'transfers';
  actionError.value = null;
  actionNotice.value = null;
  try {
    await saveSetupConfig({
      transfers: {
        remote_url: transfersForm.remoteUrl.trim(),
        profile_mappings: {
          botched_4k_profile_id: transfersForm.botched4kProfileId.trim() || null,
          no_official_4k_profile_id: transfersForm.noOfficial4kProfileId.trim() || null,
          space_saver_1080p_profile_id: transfersForm.spaceSaver1080pProfileId.trim() || null,
          reference_4k_profile_id: transfersForm.reference4kProfileId.trim() || null,
          worth_it_4k_profile_id: transfersForm.worthIt4kProfileId.trim() || null,
          upscale_hdr_profile_id: transfersForm.upscaleHdrProfileId.trim() || null,
          hd_1080p_profile_id: transfersForm.hd1080pProfileId.trim() || null,
        },
      },
    });
    actionNotice.value = 'Transfer quality profile mappings saved.';
    await refreshStatus();
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    savingSection.value = null;
  }
}

async function handleSyncTransfers() {
  if (syncingTransfers.value) return;
  syncingTransfers.value = true;
  actionError.value = null;
  actionNotice.value = null;
  try {
    const res = await syncTransfers(transfersForm.remoteUrl.trim() || undefined);
    actionNotice.value = `Transfer Guide synced: ${res.total_in_db} entries (${res.bundled_loaded} bundled, ${res.local_override_loaded} local override, ${res.remote_loaded} remote).`;
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    syncingTransfers.value = false;
  }
}

async function handleSyncAllCollections() {
  if (syncingCollections.value) return;
  syncingCollections.value = true;
  actionError.value = null;
  actionNotice.value = null;
  try {
    const results = await syncAllJellyfinCollections();
    const ok = results.filter((r) => r.synced).length;
    actionNotice.value =
      results.length === 0
        ? 'No enabled Jellyfin collection sync rules yet.'
        : `Synced ${ok}/${results.length} Jellyfin collection(s).`;
    await refreshStatus();
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    syncingCollections.value = false;
  }
}

async function handleSyncOneCollection(id: number) {
  if (syncingCollections.value) return;
  syncingCollections.value = true;
  actionError.value = null;
  actionNotice.value = null;
  try {
    const res = await syncJellyfinCollection(id);
    actionNotice.value = res.message;
    await refreshStatus();
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    syncingCollections.value = false;
  }
}

async function handleDeleteCollection(id: number) {
  try {
    await deleteJellyfinCollection(id);
    await refreshStatus();
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  }
}

async function handleToggleRegistryCritic(entry: RegistryCriticEntry) {
  if (togglingCriticId.value) return;
  togglingCriticId.value = entry.critic_id;
  actionError.value = null;
  try {
    const res = await toggleRegistryCritic(entry.critic_id, !entry.enabled);
    entry.enabled = res.enabled;
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    togglingCriticId.value = null;
  }
}

async function handleCustomCriticImport() {
  if (importingCustom.value) return;
  importingCustom.value = true;
  actionError.value = null;
  actionNotice.value = null;
  try {
    const summary = rssUrl.value.trim()
      ? await importCriticCorpus({
          rss_url: rssUrl.value.trim(),
          critic_id: rssCriticId.value.trim() || undefined,
          critic_name: rssCriticName.value.trim() || undefined,
          publication: rssPublication.value.trim() || undefined,
        })
      : await importCriticCorpus({ content: corpusText.value });
    actionNotice.value = `Imported ${summary.critics_upserted} critic(s) and ${summary.reviews_upserted} review(s) across ${summary.movies_stats_updated} film(s).`;
    rssUrl.value = '';
    rssCriticId.value = '';
    rssCriticName.value = '';
    rssPublication.value = '';
    corpusText.value = '';
    await refreshStatus();
  } catch (err) {
    actionError.value = err instanceof Error ? err.message : String(err);
  } finally {
    importingCustom.value = false;
  }
}

watch(
  () => lastCompletedAt?.value,
  (val) => {
    if (!val) return;
    void refreshStatus();
  },
);

onMounted(() => {
  void refreshStatus();
});
</script>

<template>
  <div class="space-y-6">
    <!-- Header -->
    <div class="flex flex-wrap items-end justify-between gap-4">
      <div>
        <h1 class="text-2xl font-semibold tracking-tight text-zinc-100">Settings</h1>
        <p class="text-sm text-zinc-400 mt-0.5">
          Configure your media servers, metadata API keys, critic sources, and background syncs.
        </p>
      </div>
      <div class="flex items-center gap-2">
        <button
          type="button"
          :disabled="testing"
          @click="runConnectorTests"
          class="px-3.5 py-2 rounded-full text-xs font-medium bg-zinc-900 hover:bg-zinc-800 border border-zinc-800 text-zinc-100 transition disabled:opacity-50 cursor-pointer"
        >
          {{ testing ? 'Testing All…' : 'Test All Connections' }}
        </button>
        <button
          v-if="openWizard"
          type="button"
          @click="openWizard()"
          class="px-4 py-2 rounded-full text-xs font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 transition cursor-pointer"
        >
          Setup Wizard
        </button>
      </div>
    </div>

    <div
      v-if="actionError"
      class="rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-3 text-xs text-rose-200"
    >
      {{ actionError }}
    </div>
    <div
      v-if="actionNotice"
      class="rounded-xl border border-emerald-500/30 bg-emerald-500/10 px-4 py-3 text-xs text-emerald-200"
    >
      {{ actionNotice }}
    </div>

    <!-- Live Health Check Banner (All 5 Services) -->
    <section v-if="healthResults.length > 0" class="rounded-2xl cg-surface p-4 space-y-2">
      <div class="text-xs font-medium text-zinc-400">Connection Test Results</div>
      <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-2">
        <div
          v-for="h in healthResults"
          :key="h.source"
          class="rounded-xl border px-3 py-2 text-xs space-y-0.5"
          :class="
            h.ok
              ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-200'
              : 'border-zinc-800 bg-zinc-950 text-zinc-400'
          "
        >
          <div class="flex items-center justify-between font-medium uppercase text-[11px]">
            <span>{{ h.source }}</span>
            <span>{{ h.ok ? 'OK' : 'Issue' }}</span>
          </div>
          <div class="text-[11px] opacity-85 truncate" :title="h.message">{{ h.message }}</div>
        </div>
      </div>
    </section>

    <!-- SECTION 1: Media Stack Connections (Acquirers + Media Servers) -->
    <section class="rounded-2xl cg-surface p-5 space-y-4">
      <div>
        <h2 class="text-base font-semibold text-zinc-100">Media Stack</h2>
        <p class="text-xs text-zinc-400">
          Connect Radarr or Scryer for library &amp; 1-click grabs, plus Jellyfin, Plex, or Emby for watched history, tags, and direct Play links.
        </p>
      </div>

      <div v-if="statusData" class="space-y-4">
        <div
          class="grid grid-cols-1 md:grid-cols-2 gap-4"
          :class="editingConnector === 'radarr' || editingConnector === 'scryer' ? 'items-start' : 'items-stretch'"
        >
        <!-- RADARR CARD -->
        <div class="rounded-2xl border border-zinc-800/80 bg-zinc-950/60 p-4 flex flex-col justify-between gap-3">
          <div class="space-y-3">
            <div class="flex items-center justify-between gap-2">
              <span class="font-medium text-sm text-zinc-100">Radarr</span>
              <span
                class="text-[11px] px-2 py-0.5 rounded-full"
                :class="
                  statusData.config.radarr.configured
                    ? 'bg-emerald-500/12 text-emerald-300'
                    : 'bg-zinc-800 text-zinc-400'
                "
              >
                {{ statusData.config.radarr.configured ? 'Configured' : 'Disabled' }}
              </span>
            </div>

            <div class="space-y-1 text-xs text-zinc-400">
              <div class="font-mono text-[11px] text-zinc-500 truncate">
                {{ statusData.config.radarr.url || 'Not configured' }}
              </div>
              <div v-if="statusData.config.radarr.configured" class="text-[11px] text-zinc-400">
                Quality: <strong class="text-zinc-200 font-medium">{{ radarrProfileName(statusData.config.radarr.quality_profile_id) }}</strong>
                · Root: <code class="text-zinc-300">{{ statusData.config.radarr.root_folder_path || '/movies' }}</code>
              </div>
            </div>
          </div>

          <div class="flex items-center gap-2 pt-1">
            <button
              type="button"
              @click="toggleEditConnector('radarr')"
              class="text-xs px-3 py-1.5 rounded-full bg-zinc-800 hover:bg-zinc-700 text-zinc-100 cursor-pointer"
            >
              {{ editingConnector === 'radarr' ? 'Cancel' : 'Configure' }}
            </button>
            <button
              type="button"
              :disabled="!statusData.config.radarr.configured || startingSync"
              @click="startLibrarySync('radarr')"
              class="text-xs px-3 py-1.5 rounded-full border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 text-zinc-300 disabled:opacity-40 cursor-pointer"
            >
              Sync
            </button>
          </div>

          <!-- Inline Radarr Editor -->
          <form
            v-if="editingConnector === 'radarr'"
            @submit.prevent="saveRadarr(false)"
            class="pt-3 border-t border-zinc-800/70 space-y-2.5 text-xs"
          >
            <label class="inline-flex items-center gap-2 text-zinc-300 cursor-pointer">
              <input v-model="radarrForm.enabled" type="checkbox" class="accent-amber-500" />
              Enabled
            </label>
            <div>
              <label class="block text-[11px] text-zinc-400 mb-1">Base URL</label>
              <input
                v-model="radarrForm.url"
                type="url"
                placeholder="http://radarr:7878"
                class="w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 py-1.5 text-zinc-100"
              />
            </div>
            <div>
              <label class="block text-[11px] text-zinc-400 mb-1">API Key</label>
              <input
                v-model="radarrForm.apiKey"
                type="password"
                autocomplete="new-password"
                data-1p-ignore
                data-lpignore="true"
                :placeholder="statusData.config.radarr.configured ? 'Leave blank to keep existing' : 'Paste Radarr API key'"
                class="w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 py-1.5 text-zinc-100 placeholder-zinc-500"
              />
            </div>
            <div>
              <div class="flex items-center justify-between mb-1">
                <label class="text-[11px] text-zinc-400">Quality Profile</label>
                <span v-if="loadingRadarrOptions" class="text-[10px] text-zinc-500">Loading profiles…</span>
              </div>
              <select
                v-if="radarrOptions && radarrOptions.quality_profiles.length > 0"
                v-model.number="radarrForm.qualityProfileId"
                class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-900 pl-3 text-zinc-100 cursor-pointer"
              >
                <option v-for="p in radarrOptions.quality_profiles" :key="p.id" :value="p.id">
                  {{ p.name }} (ID {{ p.id }})
                </option>
              </select>
              <input
                v-else
                v-model.number="radarrForm.qualityProfileId"
                type="number"
                min="1"
                placeholder="1"
                class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 text-zinc-100 tabular-nums"
              />
            </div>
            <div>
              <label class="block text-[11px] text-zinc-400 mb-1">Root Folder</label>
              <select
                v-if="radarrOptions && radarrOptions.root_folders.length > 0"
                v-model="radarrForm.rootFolderPath"
                class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-900 pl-3 text-zinc-100 cursor-pointer"
              >
                <option v-for="f in radarrOptions.root_folders" :key="f.id" :value="f.path">
                  {{ f.path }}
                </option>
              </select>
              <input
                v-else
                v-model="radarrForm.rootFolderPath"
                type="text"
                placeholder="/movies"
                class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 text-zinc-100"
              />
            </div>
            <div class="flex items-center justify-between pt-1">
              <button
                type="submit"
                :disabled="savingSection === 'radarr'"
                class="px-3.5 py-1.5 rounded-full font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 cursor-pointer disabled:opacity-40"
              >
                {{ savingSection === 'radarr' ? 'Saving…' : 'Save Radarr' }}
              </button>
              <button
                v-if="statusData.config.radarr.configured"
                type="button"
                @click="saveRadarr(true)"
                class="text-[11px] text-rose-300 hover:underline cursor-pointer"
              >
                Clear Key
              </button>
            </div>
          </form>
        </div>

        <!-- SCRYER CARD -->
        <div class="rounded-2xl border border-zinc-800/80 bg-zinc-950/60 p-4 flex flex-col justify-between gap-3">
          <div class="space-y-3">
            <div class="flex items-center justify-between gap-2">
              <span class="font-medium text-sm text-zinc-100">Scryer</span>
              <span
                class="text-[11px] px-2 py-0.5 rounded-full"
                :class="
                  statusData.config.scryer.configured
                    ? 'bg-emerald-500/12 text-emerald-300'
                    : 'bg-zinc-800 text-zinc-400'
                "
              >
                {{ statusData.config.scryer.configured ? 'Configured' : 'Disabled' }}
              </span>
            </div>

            <div class="space-y-1 text-xs text-zinc-400">
              <div class="font-mono text-[11px] text-zinc-500 truncate">
                {{ statusData.config.scryer.url || 'Not configured' }}
              </div>
              <div v-if="statusData.config.scryer.configured" class="text-[11px] text-zinc-400">
                Profile: <strong class="text-zinc-200 font-medium">{{ statusData.config.scryer.quality_profile_id || '1080p' }}</strong>
                · Root: <code class="text-zinc-300">{{ statusData.config.scryer.root_folder_path || '/movies' }}</code>
              </div>
            </div>
          </div>

          <div class="flex items-center gap-2 pt-1">
            <button
              type="button"
              @click="toggleEditConnector('scryer')"
              class="text-xs px-3 py-1.5 rounded-full bg-zinc-800 hover:bg-zinc-700 text-zinc-100 cursor-pointer"
            >
              {{ editingConnector === 'scryer' ? 'Cancel' : 'Configure' }}
            </button>
            <button
              type="button"
              :disabled="!statusData.config.scryer.configured || startingSync"
              @click="startLibrarySync('scryer')"
              class="text-xs px-3 py-1.5 rounded-full border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 text-zinc-300 disabled:opacity-40 cursor-pointer"
            >
              Sync
            </button>
          </div>

          <form
            v-if="editingConnector === 'scryer'"
            @submit.prevent="saveScryer(false)"
            class="pt-3 border-t border-zinc-800/70 space-y-2.5 text-xs"
          >
            <label class="inline-flex items-center gap-2 text-zinc-300 cursor-pointer">
              <input v-model="scryerForm.enabled" type="checkbox" class="accent-amber-500" />
              Enabled
            </label>
            <div>
              <label class="block text-[11px] text-zinc-400 mb-1">Base URL</label>
              <input
                v-model="scryerForm.url"
                type="url"
                placeholder="http://scryer:8080"
                class="w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 py-1.5 text-zinc-100"
              />
            </div>
            <div>
              <label class="block text-[11px] text-zinc-400 mb-1">API Key</label>
              <input
                v-model="scryerForm.apiKey"
                type="password"
                autocomplete="new-password"
                data-1p-ignore
                data-lpignore="true"
                :placeholder="statusData.config.scryer.configured ? 'Leave blank to keep existing' : 'Paste Scryer API key'"
                class="w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 py-1.5 text-zinc-100 placeholder-zinc-500"
              />
            </div>
            <div class="grid grid-cols-2 gap-2">
              <div>
                <label class="block text-[11px] text-zinc-400 mb-1">Quality Profile</label>
                <input
                  v-model="scryerForm.qualityProfileId"
                  type="text"
                  placeholder="1080p"
                  class="w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 py-1.5 text-zinc-100"
                />
              </div>
              <div>
                <label class="block text-[11px] text-zinc-400 mb-1">Root Folder</label>
                <input
                  v-model="scryerForm.rootFolderPath"
                  type="text"
                  placeholder="/movies"
                  class="w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 py-1.5 text-zinc-100"
                />
              </div>
            </div>
            <div class="flex items-center justify-between pt-1">
              <button
                type="submit"
                :disabled="savingSection === 'scryer'"
                class="px-3.5 py-1.5 rounded-full font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 cursor-pointer disabled:opacity-40"
              >
                {{ savingSection === 'scryer' ? 'Saving…' : 'Save Scryer' }}
              </button>
              <button
                v-if="statusData.config.scryer.configured"
                type="button"
                @click="saveScryer(true)"
                class="text-[11px] text-rose-300 hover:underline cursor-pointer"
              >
                Clear Key
              </button>
            </div>
          </form>
        </div>
        </div>

        <div
          class="grid grid-cols-1 lg:grid-cols-3 gap-4"
          :class="editingConnector === 'jellyfin' || editingConnector === 'plex' || editingConnector === 'emby' ? 'items-start' : 'items-stretch'"
        >
        <!-- JELLYFIN CARD -->
        <div class="rounded-2xl border border-zinc-800/80 bg-zinc-950/60 p-4 flex flex-col justify-between gap-3">
          <div class="space-y-3">
            <div class="flex items-center justify-between gap-2">
              <span class="font-medium text-sm text-zinc-100">Jellyfin</span>
              <span
                class="text-[11px] px-2 py-0.5 rounded-full"
                :class="
                  statusData.config.jellyfin.configured
                    ? 'bg-emerald-500/12 text-emerald-300'
                    : 'bg-zinc-800 text-zinc-400'
                "
              >
                {{ statusData.config.jellyfin.configured ? 'Configured' : 'Disabled' }}
              </span>
            </div>

            <div class="space-y-1 text-xs text-zinc-400">
              <div class="font-mono text-[11px] text-zinc-500 truncate">
                {{ statusData.config.jellyfin.url || 'Not configured' }}
              </div>
              <div v-if="statusData.config.jellyfin.configured" class="text-[11px] text-zinc-400">
                User ID: <strong class="text-zinc-200 font-medium">{{ statusData.config.jellyfin.user_id_configured ? 'Set' : 'Missing' }}</strong>
              </div>
            </div>
          </div>

          <div class="flex items-center gap-2 pt-1">
            <button
              type="button"
              @click="toggleEditConnector('jellyfin')"
              class="text-xs px-3 py-1.5 rounded-full bg-zinc-800 hover:bg-zinc-700 text-zinc-100 cursor-pointer"
            >
              {{ editingConnector === 'jellyfin' ? 'Cancel' : 'Configure' }}
            </button>
            <button
              type="button"
              :disabled="!statusData.config.jellyfin.configured || startingSync"
              @click="startLibrarySync('jellyfin')"
              class="text-xs px-3 py-1.5 rounded-full border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 text-zinc-300 disabled:opacity-40 cursor-pointer"
            >
              Sync
            </button>
          </div>

          <form
            v-if="editingConnector === 'jellyfin'"
            @submit.prevent="saveJellyfin(false)"
            class="pt-3 border-t border-zinc-800/70 space-y-2.5 text-xs"
          >
            <label class="inline-flex items-center gap-2 text-zinc-300 cursor-pointer">
              <input v-model="jellyfinForm.enabled" type="checkbox" class="accent-amber-500" />
              Enabled
            </label>
            <div>
              <label class="block text-[11px] text-zinc-400 mb-1">Server URL</label>
              <input
                v-model="jellyfinForm.url"
                type="url"
                placeholder="http://jellyfin:8096"
                class="w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 py-1.5 text-zinc-100"
              />
            </div>
            <div>
              <label class="block text-[11px] text-zinc-400 mb-1">Public Browser URL (optional)</label>
              <input
                v-model="jellyfinForm.publicUrl"
                type="url"
                placeholder="https://jellyfin.example.com"
                class="w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 py-1.5 text-zinc-100 placeholder-zinc-500"
              />
            </div>
            <div>
              <label class="block text-[11px] text-zinc-400 mb-1">API Key</label>
              <input
                v-model="jellyfinForm.apiKey"
                type="password"
                autocomplete="new-password"
                data-1p-ignore
                data-lpignore="true"
                :placeholder="statusData.config.jellyfin.configured ? 'Leave blank to keep existing' : 'Paste Jellyfin API key'"
                class="w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 py-1.5 text-zinc-100 placeholder-zinc-500"
              />
            </div>
            <div>
              <label class="block text-[11px] text-zinc-400 mb-1">User ID</label>
              <input
                v-model="jellyfinForm.userId"
                type="text"
                :placeholder="statusData.config.jellyfin.user_id_configured ? 'Leave blank to keep existing' : 'Jellyfin User UUID'"
                class="w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 py-1.5 text-zinc-100 placeholder-zinc-500"
              />
            </div>
            <div class="flex items-center justify-between pt-1">
              <button
                type="submit"
                :disabled="savingSection === 'jellyfin'"
                class="px-3.5 py-1.5 rounded-full font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 cursor-pointer disabled:opacity-40"
              >
                {{ savingSection === 'jellyfin' ? 'Saving…' : 'Save Jellyfin' }}
              </button>
              <button
                v-if="statusData.config.jellyfin.configured"
                type="button"
                @click="saveJellyfin(true)"
                class="text-[11px] text-rose-300 hover:underline cursor-pointer"
              >
                Clear Key
              </button>
            </div>
          </form>
        </div>

        <!-- PLEX CARD -->
        <div class="rounded-2xl border border-zinc-800/80 bg-zinc-950/60 p-4 flex flex-col justify-between gap-3">
          <div class="space-y-3">
            <div class="flex items-center justify-between gap-2">
              <span class="font-medium text-sm text-zinc-100">Plex</span>
              <span
                class="text-[11px] px-2 py-0.5 rounded-full"
                :class="
                  statusData.config.plex.configured
                    ? 'bg-emerald-500/12 text-emerald-300'
                    : 'bg-zinc-800 text-zinc-400'
                "
              >
                {{ statusData.config.plex.configured ? 'Configured' : 'Disabled' }}
              </span>
            </div>

            <div class="space-y-1 text-xs text-zinc-400">
              <div class="font-mono text-[11px] text-zinc-500 truncate">
                {{ statusData.config.plex.url || 'Not configured' }}
              </div>
              <div v-if="statusData.config.plex.configured" class="text-[11px] text-zinc-400">
                Sections:
                <strong class="text-zinc-200 font-medium">
                  {{ statusData.config.plex.section_ids.length > 0 ? statusData.config.plex.section_ids.join(', ') : 'All movie libraries' }}
                </strong>
              </div>
            </div>
          </div>

          <div class="flex items-center gap-2 pt-1">
            <button
              type="button"
              @click="toggleEditConnector('plex')"
              class="text-xs px-3 py-1.5 rounded-full bg-zinc-800 hover:bg-zinc-700 text-zinc-100 cursor-pointer"
            >
              {{ editingConnector === 'plex' ? 'Cancel' : 'Configure' }}
            </button>
            <button
              type="button"
              :disabled="!statusData.config.plex.configured || startingSync"
              @click="startLibrarySync('plex')"
              class="text-xs px-3 py-1.5 rounded-full border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 text-zinc-300 disabled:opacity-40 cursor-pointer"
            >
              Sync
            </button>
          </div>

          <form
            v-if="editingConnector === 'plex'"
            @submit.prevent="savePlex(false)"
            class="pt-3 border-t border-zinc-800/70 space-y-2.5 text-xs"
          >
            <label class="inline-flex items-center gap-2 text-zinc-300 cursor-pointer">
              <input v-model="plexForm.enabled" type="checkbox" class="accent-amber-500" />
              Enabled
            </label>
            <div>
              <label class="block text-[11px] text-zinc-400 mb-1">Server URL</label>
              <input
                v-model="plexForm.url"
                type="url"
                placeholder="http://plex:32400"
                class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 text-zinc-100"
              />
            </div>
            <div>
              <label class="block text-[11px] text-zinc-400 mb-1">X-Plex-Token</label>
              <input
                v-model="plexForm.token"
                type="password"
                autocomplete="new-password"
                data-1p-ignore
                data-lpignore="true"
                :placeholder="statusData.config.plex.configured ? 'Leave blank to keep existing' : 'Paste X-Plex-Token'"
                class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 text-zinc-100 placeholder-zinc-500"
              />
            </div>
            <div>
              <label class="block text-[11px] text-zinc-400 mb-1">Custom Web URL (optional)</label>
              <input
                v-model="plexForm.publicUrl"
                type="url"
                placeholder="Blank opens app.plex.tv"
                class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 text-zinc-100 placeholder-zinc-500"
              />
            </div>
            <div>
              <label class="block text-[11px] text-zinc-400 mb-1">Section IDs (optional, comma-separated)</label>
              <input
                v-model="plexForm.sectionIds"
                type="text"
                placeholder="Blank syncs all movie sections"
                class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 text-zinc-100 placeholder-zinc-500"
              />
            </div>
            <div class="flex items-center justify-between pt-1">
              <button
                type="submit"
                :disabled="savingSection === 'plex'"
                class="px-3.5 py-1.5 rounded-full font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 cursor-pointer disabled:opacity-40"
              >
                {{ savingSection === 'plex' ? 'Saving…' : 'Save Plex' }}
              </button>
              <button
                v-if="statusData.config.plex.configured"
                type="button"
                @click="savePlex(true)"
                class="text-[11px] text-rose-300 hover:underline cursor-pointer"
              >
                Clear Token
              </button>
            </div>
          </form>
        </div>

        <!-- EMBY CARD -->
        <div class="rounded-2xl border border-zinc-800/80 bg-zinc-950/60 p-4 flex flex-col justify-between gap-3">
          <div class="space-y-3">
            <div class="flex items-center justify-between gap-2">
              <span class="font-medium text-sm text-zinc-100">Emby</span>
              <span
                class="text-[11px] px-2 py-0.5 rounded-full"
                :class="
                  statusData.config.emby.configured
                    ? 'bg-emerald-500/12 text-emerald-300'
                    : 'bg-zinc-800 text-zinc-400'
                "
              >
                {{ statusData.config.emby.configured ? 'Configured' : 'Disabled' }}
              </span>
            </div>

            <div class="space-y-1 text-xs text-zinc-400">
              <div class="font-mono text-[11px] text-zinc-500 truncate">
                {{ statusData.config.emby.url || 'Not configured' }}
              </div>
              <div v-if="statusData.config.emby.configured" class="text-[11px] text-zinc-400">
                User ID: <strong class="text-zinc-200 font-medium">{{ statusData.config.emby.user_id_configured ? 'Set' : 'Auto' }}</strong>
              </div>
            </div>
          </div>

          <div class="flex items-center gap-2 pt-1">
            <button
              type="button"
              @click="toggleEditConnector('emby')"
              class="text-xs px-3 py-1.5 rounded-full bg-zinc-800 hover:bg-zinc-700 text-zinc-100 cursor-pointer"
            >
              {{ editingConnector === 'emby' ? 'Cancel' : 'Configure' }}
            </button>
            <button
              type="button"
              :disabled="!statusData.config.emby.configured || startingSync"
              @click="startLibrarySync('emby')"
              class="text-xs px-3 py-1.5 rounded-full border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 text-zinc-300 disabled:opacity-40 cursor-pointer"
            >
              Sync
            </button>
          </div>

          <form
            v-if="editingConnector === 'emby'"
            @submit.prevent="saveEmby(false)"
            class="pt-3 border-t border-zinc-800/70 space-y-2.5 text-xs"
          >
            <label class="inline-flex items-center gap-2 text-zinc-300 cursor-pointer">
              <input v-model="embyForm.enabled" type="checkbox" class="accent-amber-500" />
              Enabled
            </label>
            <div>
              <label class="block text-[11px] text-zinc-400 mb-1">Server URL</label>
              <input
                v-model="embyForm.url"
                type="url"
                placeholder="http://emby:8096"
                class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 text-zinc-100"
              />
            </div>
            <div>
              <label class="block text-[11px] text-zinc-400 mb-1">Public Browser URL (optional)</label>
              <input
                v-model="embyForm.publicUrl"
                type="url"
                placeholder="https://emby.example.com"
                class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 text-zinc-100 placeholder-zinc-500"
              />
            </div>
            <div>
              <label class="block text-[11px] text-zinc-400 mb-1">API Key</label>
              <input
                v-model="embyForm.apiKey"
                type="password"
                autocomplete="new-password"
                data-1p-ignore
                data-lpignore="true"
                :placeholder="statusData.config.emby.configured ? 'Leave blank to keep existing' : 'Paste Emby API key'"
                class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 text-zinc-100 placeholder-zinc-500"
              />
            </div>
            <div>
              <label class="block text-[11px] text-zinc-400 mb-1">User ID</label>
              <input
                v-model="embyForm.userId"
                type="text"
                :placeholder="statusData.config.emby.user_id_configured ? 'Leave blank to keep existing' : 'Blank = auto-detect'"
                class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 text-zinc-100 placeholder-zinc-500"
              />
            </div>
            <div class="flex items-center justify-between pt-1">
              <button
                type="submit"
                :disabled="savingSection === 'emby'"
                class="px-3.5 py-1.5 rounded-full font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 cursor-pointer disabled:opacity-40"
              >
                {{ savingSection === 'emby' ? 'Saving…' : 'Save Emby' }}
              </button>
              <button
                v-if="statusData.config.emby.configured"
                type="button"
                @click="saveEmby(true)"
                class="text-[11px] text-rose-300 hover:underline cursor-pointer"
              >
                Clear Key
              </button>
            </div>
          </form>
        </div>
        </div>
      </div>
    </section>

    <!-- SECTION 2: Metadata & Ratings APIs (TMDB & OMDb Inline Config) -->
    <section class="rounded-2xl cg-surface p-5 space-y-4">
      <div>
        <h2 class="text-base font-semibold text-zinc-100">Metadata &amp; Ratings APIs</h2>
        <p class="text-xs text-zinc-400">
          When configured, CineGraph automatically enriches posters, backdrops, cast/crew, Rotten Tomatoes, and Metacritic scores in free-tier-safe background phases.
        </p>
      </div>

      <div v-if="statusData" class="grid grid-cols-1 md:grid-cols-2 gap-4 items-stretch">
        <!-- TMDB -->
        <form
          @submit.prevent="saveTmdbKey(false)"
          class="rounded-2xl border border-zinc-800/80 bg-zinc-950/60 p-4 flex flex-col justify-between gap-3 text-xs"
        >
          <div class="space-y-3">
            <div class="flex items-center justify-between gap-2">
              <div>
                <span class="font-medium text-sm text-zinc-100">TMDB</span>
                <span class="text-[11px] text-zinc-500 ml-2">Posters, backdrops, cast &amp; crew</span>
                <a
                  href="https://www.themoviedb.org/settings/api"
                  target="_blank"
                  rel="noopener noreferrer"
                  class="text-[11px] text-amber-400 hover:text-amber-300 hover:underline underline-offset-2 ml-2"
                >
                  Get key ↗
                </a>
              </div>
              <div class="flex items-center gap-1.5 shrink-0">
                <span
                  v-if="statusData.config.tmdb_paid"
                  class="text-[10px] font-medium px-2 py-0.5 rounded-full bg-amber-500/15 text-amber-300 border border-amber-500/30"
                >
                  Paid
                </span>
                <span
                  class="text-[11px] px-2 py-0.5 rounded-full"
                  :class="
                    statusData.config.tmdb_configured
                      ? 'bg-emerald-500/12 text-emerald-300'
                      : 'bg-zinc-800 text-zinc-400'
                  "
                >
                  {{ statusData.config.tmdb_configured ? 'Configured' : 'Not set' }}
                </span>
              </div>
            </div>

            <input
              v-model="tmdbKeyInput"
              type="password"
              aria-label="TMDB API key or Read Access Token"
              autocomplete="new-password"
              data-1p-ignore
              data-lpignore="true"
              :placeholder="statusData.config.tmdb_configured ? 'Paste new key to replace existing' : 'Paste TMDB v3 API Key or v4 Read Access Token'"
              class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 text-zinc-100 placeholder-zinc-500"
            />

            <div class="space-y-2">
              <label class="inline-flex items-center gap-2 text-zinc-300 cursor-pointer select-none">
                <input
                  v-model="tmdbPaid"
                  type="checkbox"
                  :disabled="savingSection === 'tmdb_paid'"
                  @change="toggleTmdbPaid"
                  class="accent-amber-500"
                />
                <span>Paid / Commercial plan</span>
                <span class="text-[11px] text-zinc-500">(ignores free-tier caps &amp; boosts concurrency)</span>
              </label>

              <p class="text-[11px] text-zinc-500">
                Supports TMDB v3 API Keys and v4 Read Access Tokens.
                <span
                  v-if="statusData.enrichment && statusData.enrichment.library_total > 0"
                  class="text-zinc-300 ml-1 tabular-nums"
                >
                  Library: {{ statusData.enrichment.library_tmdb_enriched.toLocaleString() }} / {{ statusData.enrichment.library_total.toLocaleString() }} enriched.
                </span>
              </p>
            </div>
          </div>

          <div class="flex flex-wrap items-center justify-between gap-2 pt-1">
            <div class="flex flex-wrap items-center gap-2">
              <button
                type="submit"
                :disabled="savingSection === 'tmdb' || !tmdbKeyInput.trim()"
                class="px-3.5 py-1.5 rounded-full font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 cursor-pointer disabled:opacity-40"
              >
                {{ savingSection === 'tmdb' ? 'Saving…' : 'Save Key' }}
              </button>
              <button
                type="button"
                :disabled="!statusData.config.tmdb_configured || startingSync"
                @click="startEnrichSync('tmdb', 'library')"
                class="px-3 py-1.5 rounded-full bg-amber-500/15 hover:bg-amber-500/25 border border-amber-500/35 text-amber-300 font-medium disabled:opacity-40 cursor-pointer"
              >
                Enrich Full Library
              </button>
              <button
                type="button"
                :disabled="!statusData.config.tmdb_configured || startingSync"
                @click="startEnrichSync('tmdb', 'catalog')"
                class="px-3 py-1.5 rounded-full border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 text-zinc-300 disabled:opacity-40 cursor-pointer"
              >
                Enrich Batch
              </button>
            </div>
            <button
              v-if="statusData.config.tmdb_configured"
              type="button"
              @click="saveTmdbKey(true)"
              class="text-[11px] text-rose-300 hover:underline cursor-pointer"
            >
              Clear Key
            </button>
          </div>
        </form>

        <!-- OMDb -->
        <form
          @submit.prevent="saveOmdbKey(false)"
          class="rounded-2xl border border-zinc-800/80 bg-zinc-950/60 p-4 flex flex-col justify-between gap-3 text-xs"
        >
          <div class="space-y-3">
            <div class="flex items-center justify-between gap-2">
              <div>
                <span class="font-medium text-sm text-zinc-100">OMDb</span>
                <span class="text-[11px] text-zinc-500 ml-2">Rotten Tomatoes, Metacritic &amp; Awards</span>
                <a
                  href="https://www.omdbapi.com/apikey.aspx"
                  target="_blank"
                  rel="noopener noreferrer"
                  class="text-[11px] text-amber-400 hover:text-amber-300 hover:underline underline-offset-2 ml-2"
                >
                  Get key ↗
                </a>
              </div>
              <div class="flex items-center gap-1.5 shrink-0">
                <span
                  v-if="statusData.config.omdb_paid"
                  class="text-[10px] font-medium px-2 py-0.5 rounded-full bg-amber-500/15 text-amber-300 border border-amber-500/30"
                >
                  Paid
                </span>
                <span
                  class="text-[11px] px-2 py-0.5 rounded-full tabular-nums"
                  :class="
                    statusData.config.omdb_configured
                      ? 'bg-emerald-500/12 text-emerald-300'
                      : 'bg-zinc-800 text-zinc-400'
                  "
                >
                  {{
                    statusData.config.omdb_configured
                      ? statusData.config.omdb_paid
                        ? `${statusData.enrichment?.omdb_daily_used ?? 0} today · Unlimited`
                        : `${statusData.enrichment?.omdb_daily_used ?? 0} / ${statusData.enrichment?.omdb_daily_limit ?? 900} today`
                      : 'Not set'
                  }}
                </span>
              </div>
            </div>

            <input
              v-model="omdbKeyInput"
              type="password"
              aria-label="OMDb API key"
              autocomplete="new-password"
              data-1p-ignore
              data-lpignore="true"
              :placeholder="statusData.config.omdb_configured ? 'Paste new key to replace existing' : 'Paste OMDb API key'"
              class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-900 px-3 text-zinc-100 placeholder-zinc-500"
            />

            <div class="space-y-2">
              <label class="inline-flex items-center gap-2 text-zinc-300 cursor-pointer select-none">
                <input
                  v-model="omdbPaid"
                  type="checkbox"
                  :disabled="savingSection === 'omdb_paid'"
                  @change="toggleOmdbPaid"
                  class="accent-amber-500"
                />
                <span>Paid / Patreon plan</span>
                <span class="text-[11px] text-zinc-500">(bypasses 900/day limit &amp; unlocks full-library concurrency)</span>
              </label>

              <p class="text-[11px] text-zinc-500">
                Free keys include 1,000 req/day (activate via email).
                <span
                  v-if="statusData.enrichment && statusData.enrichment.library_total > 0"
                  class="text-zinc-300 ml-1 tabular-nums"
                >
                  Library: {{ (statusData.enrichment.library_omdb_enriched ?? 0).toLocaleString() }} / {{ statusData.enrichment.library_total.toLocaleString() }} enriched.
                </span>
              </p>
            </div>
          </div>

          <div class="flex flex-wrap items-center justify-between gap-2 pt-1">
            <div class="flex flex-wrap items-center gap-2">
              <button
                type="submit"
                :disabled="savingSection === 'omdb' || !omdbKeyInput.trim()"
                class="px-3.5 py-1.5 rounded-full font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 cursor-pointer disabled:opacity-40"
              >
                {{ savingSection === 'omdb' ? 'Saving…' : 'Save Key' }}
              </button>
              <button
                type="button"
                :disabled="!statusData.config.omdb_configured || startingSync"
                @click="startEnrichSync('omdb', 'library')"
                class="px-3 py-1.5 rounded-full bg-amber-500/15 hover:bg-amber-500/25 border border-amber-500/35 text-amber-300 font-medium disabled:opacity-40 cursor-pointer"
              >
                Enrich Full Library
              </button>
              <button
                type="button"
                :disabled="!statusData.config.omdb_configured || startingSync"
                @click="startEnrichSync('omdb', 'catalog')"
                class="px-3 py-1.5 rounded-full border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 text-zinc-300 disabled:opacity-40 cursor-pointer"
              >
                Enrich Batch
              </button>
            </div>
            <button
              v-if="statusData.config.omdb_configured"
              type="button"
              @click="saveOmdbKey(true)"
              class="text-[11px] text-rose-300 hover:underline cursor-pointer"
            >
              Clear Key
            </button>
          </div>
        </form>
      </div>
    </section>

    <!-- SECTION 2.5: Transfer & Edition Quality Profiles -->
    <section v-if="statusData" class="rounded-2xl cg-surface p-5 space-y-4">
      <div class="flex flex-wrap items-start justify-between gap-2">
        <div>
          <h2 class="text-base font-semibold text-zinc-100">Transfer &amp; Edition Quality Profiles</h2>
          <p class="text-xs text-zinc-400 mt-0.5">
            Optionally map Transfer Guide verdicts to your Radarr / Scryer Quality Profiles. Used by 1-Click Grab, Auto-Pull, and the Library Audit switcher.
          </p>
        </div>
        <button
          type="button"
          :disabled="syncingTransfers"
          @click="handleSyncTransfers"
          class="px-3.5 py-1.5 rounded-full text-xs font-medium bg-zinc-800 hover:bg-zinc-700 text-zinc-100 cursor-pointer disabled:opacity-40"
        >
          {{ syncingTransfers ? 'Reloading…' : 'Reload Transfer Guide' }}
        </button>
      </div>

      <form @submit.prevent="saveTransfersConfig" class="space-y-4 text-xs">
        <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-3">
          <div>
            <label for="tp-botched" class="block text-[11px] font-medium text-rose-300 mb-1">
              Botched 4K (Keep 1080p)
            </label>
            <select
              v-if="radarrOptions && radarrOptions.quality_profiles.length > 0"
              id="tp-botched"
              v-model="transfersForm.botched4kProfileId"
              class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 cursor-pointer"
            >
              <option value="">Default profile (no override)</option>
              <option v-for="p in radarrOptions.quality_profiles" :key="p.id" :value="String(p.id)">
                {{ profileOptionLabel(p) }}
              </option>
            </select>
            <input
              v-else
              id="tp-botched"
              v-model="transfersForm.botched4kProfileId"
              type="text"
              placeholder="Profile ID (e.g. 4 or 1080p)"
              class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 placeholder-zinc-600"
            />
            <p
              v-if="transferValidations.botched4k"
              class="mt-1 text-[11px] leading-snug"
              :class="
                transferValidations.botched4k.tone === 'ok'
                  ? 'text-emerald-400'
                  : transferValidations.botched4k.tone === 'info'
                    ? 'text-amber-300/90'
                    : 'text-rose-300'
              "
            >
              {{ transferValidations.botched4k.tone === 'ok' ? '✓' : transferValidations.botched4k.tone === 'info' ? 'ℹ' : '⚠' }}
              {{ transferValidations.botched4k.text }}
            </p>
          </div>

          <div>
            <label for="tp-no4k" class="block text-[11px] font-medium text-amber-300 mb-1">
              No Official 4K (Fake-4K Shield)
            </label>
            <select
              v-if="radarrOptions && radarrOptions.quality_profiles.length > 0"
              id="tp-no4k"
              v-model="transfersForm.noOfficial4kProfileId"
              class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 cursor-pointer"
            >
              <option value="">Fallback to 1080p / Botched profile</option>
              <option v-for="p in radarrOptions.quality_profiles" :key="p.id" :value="String(p.id)">
                {{ profileOptionLabel(p) }}
              </option>
            </select>
            <input
              v-else
              id="tp-no4k"
              v-model="transfersForm.noOfficial4kProfileId"
              type="text"
              placeholder="1080p REMUX Profile ID (optional)"
              class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 placeholder-zinc-600"
            />
            <p
              v-if="transferValidations.noOfficial4k"
              class="mt-1 text-[11px] leading-snug"
              :class="
                transferValidations.noOfficial4k.tone === 'ok'
                  ? 'text-emerald-400'
                  : transferValidations.noOfficial4k.tone === 'info'
                    ? 'text-amber-300/90'
                    : 'text-rose-300'
              "
            >
              {{ transferValidations.noOfficial4k.tone === 'ok' ? '✓' : transferValidations.noOfficial4k.tone === 'info' ? 'ℹ' : '⚠' }}
              {{ transferValidations.noOfficial4k.text }}
            </p>
          </div>

          <div>
            <label for="tp-saver" class="block text-[11px] font-medium text-sky-300 mb-1">
              1080p Space-Saver (Storage Optimizer)
            </label>
            <select
              v-if="radarrOptions && radarrOptions.quality_profiles.length > 0"
              id="tp-saver"
              v-model="transfersForm.spaceSaver1080pProfileId"
              class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 cursor-pointer"
            >
              <option value="">Fallback to 1080p Best profile</option>
              <option v-for="p in radarrOptions.quality_profiles" :key="p.id" :value="String(p.id)">
                {{ profileOptionLabel(p) }}
              </option>
            </select>
            <input
              v-else
              id="tp-saver"
              v-model="transfersForm.spaceSaver1080pProfileId"
              type="text"
              placeholder="1080p Profile ID (optional)"
              class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 placeholder-zinc-600"
            />
            <p
              v-if="transferValidations.spaceSaver"
              class="mt-1 text-[11px] leading-snug"
              :class="
                transferValidations.spaceSaver.tone === 'ok'
                  ? 'text-emerald-400'
                  : transferValidations.spaceSaver.tone === 'info'
                    ? 'text-amber-300/90'
                    : 'text-rose-300'
              "
            >
              {{ transferValidations.spaceSaver.tone === 'ok' ? '✓' : transferValidations.spaceSaver.tone === 'info' ? 'ℹ' : '⚠' }}
              {{ transferValidations.spaceSaver.text }}
            </p>
          </div>

          <div>
            <label for="tp-ref" class="block text-[11px] font-medium text-emerald-300 mb-1">
              4K Reference
            </label>
            <select
              v-if="radarrOptions && radarrOptions.quality_profiles.length > 0"
              id="tp-ref"
              v-model="transfersForm.reference4kProfileId"
              class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 cursor-pointer"
            >
              <option value="">Default profile (no override)</option>
              <option v-for="p in radarrOptions.quality_profiles" :key="p.id" :value="String(p.id)">
                {{ profileOptionLabel(p) }}
              </option>
            </select>
            <input
              v-else
              id="tp-ref"
              v-model="transfersForm.reference4kProfileId"
              type="text"
              placeholder="Profile ID (e.g. 5 or 2160p)"
              class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 placeholder-zinc-600"
            />
            <p
              v-if="transferValidations.reference4k"
              class="mt-1 text-[11px] leading-snug"
              :class="transferValidations.reference4k.tone === 'ok' ? 'text-emerald-400' : 'text-amber-300'"
            >
              {{ transferValidations.reference4k.tone === 'ok' ? '✓' : '⚠' }}
              {{ transferValidations.reference4k.text }}
            </p>
          </div>

          <div>
            <label for="tp-worth" class="block text-[11px] font-medium text-zinc-300 mb-1">
              4K Worth It
            </label>
            <select
              v-if="radarrOptions && radarrOptions.quality_profiles.length > 0"
              id="tp-worth"
              v-model="transfersForm.worthIt4kProfileId"
              class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 cursor-pointer"
            >
              <option value="">Default profile (no override)</option>
              <option v-for="p in radarrOptions.quality_profiles" :key="p.id" :value="String(p.id)">
                {{ profileOptionLabel(p) }}
              </option>
            </select>
            <input
              v-else
              id="tp-worth"
              v-model="transfersForm.worthIt4kProfileId"
              type="text"
              placeholder="Profile ID (optional)"
              class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 placeholder-zinc-600"
            />
            <p
              v-if="transferValidations.worthIt4k"
              class="mt-1 text-[11px] leading-snug"
              :class="transferValidations.worthIt4k.tone === 'ok' ? 'text-emerald-400' : 'text-amber-300'"
            >
              {{ transferValidations.worthIt4k.tone === 'ok' ? '✓' : transferValidations.worthIt4k.tone === 'info' ? 'ℹ' : '⚠' }}
              {{ transferValidations.worthIt4k.text }}
            </p>
          </div>

          <div>
            <label for="tp-upscale" class="block text-[11px] font-medium text-sky-300 mb-1">
              2K DI · Great HDR
            </label>
            <select
              v-if="radarrOptions && radarrOptions.quality_profiles.length > 0"
              id="tp-upscale"
              v-model="transfersForm.upscaleHdrProfileId"
              class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 cursor-pointer"
            >
              <option value="">Default profile (no override)</option>
              <option v-for="p in radarrOptions.quality_profiles" :key="p.id" :value="String(p.id)">
                {{ profileOptionLabel(p) }}
              </option>
            </select>
            <input
              v-else
              id="tp-upscale"
              v-model="transfersForm.upscaleHdrProfileId"
              type="text"
              placeholder="Profile ID (optional)"
              class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 placeholder-zinc-600"
            />
            <p
              v-if="transferValidations.upscaleHdr"
              class="mt-1 text-[11px] leading-snug"
              :class="transferValidations.upscaleHdr.tone === 'ok' ? 'text-emerald-400' : 'text-amber-300'"
            >
              {{ transferValidations.upscaleHdr.tone === 'ok' ? '✓' : '⚠' }}
              {{ transferValidations.upscaleHdr.text }}
            </p>
          </div>

          <div>
            <label for="tp-1080p" class="block text-[11px] font-medium text-zinc-300 mb-1">
              1080p Best Available
            </label>
            <select
              v-if="radarrOptions && radarrOptions.quality_profiles.length > 0"
              id="tp-1080p"
              v-model="transfersForm.hd1080pProfileId"
              class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 cursor-pointer"
            >
              <option value="">Default profile (no override)</option>
              <option v-for="p in radarrOptions.quality_profiles" :key="p.id" :value="String(p.id)">
                {{ profileOptionLabel(p) }}
              </option>
            </select>
            <input
              v-else
              id="tp-1080p"
              v-model="transfersForm.hd1080pProfileId"
              type="text"
              placeholder="Profile ID (optional)"
              class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 placeholder-zinc-600"
            />
            <p
              v-if="transferValidations.hd1080p"
              class="mt-1 text-[11px] leading-snug"
              :class="
                transferValidations.hd1080p.tone === 'ok'
                  ? 'text-emerald-400'
                  : transferValidations.hd1080p.tone === 'info'
                    ? 'text-amber-300/90'
                    : 'text-rose-300'
              "
            >
              {{ transferValidations.hd1080p.tone === 'ok' ? '✓' : transferValidations.hd1080p.tone === 'info' ? 'ℹ' : '⚠' }}
              {{ transferValidations.hd1080p.text }}
            </p>
          </div>

          <div>
            <label for="tp-remote-url" class="block text-[11px] font-medium text-zinc-400 mb-1">
              Remote Transfer Guide JSON URL (optional)
            </label>
            <input
              id="tp-remote-url"
              v-model="transfersForm.remoteUrl"
              type="url"
              placeholder="https://raw.githubusercontent.com/…/transfers.json"
              class="h-9 w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 text-zinc-100 placeholder-zinc-600"
            />
          </div>
        </div>

        <div class="flex flex-wrap items-center justify-between gap-2 pt-1">
          <p class="text-[11px] text-zinc-500">
            Local overrides can also be placed at <code class="text-zinc-300">/config/transfers.local.json</code>.
          </p>
          <button
            type="submit"
            :disabled="savingSection === 'transfers'"
            class="px-4 py-1.5 rounded-full font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 cursor-pointer disabled:opacity-40"
          >
            {{ savingSection === 'transfers' ? 'Saving…' : 'Save Transfer Mappings' }}
          </button>
        </div>
      </form>
    </section>

    <!-- SECTION 3: Catalog & Sync -->
    <section class="rounded-2xl cg-surface p-5 space-y-4">
      <h2 class="text-base font-semibold text-zinc-100">Catalog &amp; Sync</h2>
      <div class="flex flex-wrap items-end gap-3">
        <div>
          <label for="settings-min-votes" class="block text-[11px] text-zinc-400 mb-1">
            IMDb Min Votes
          </label>
          <input
            id="settings-min-votes"
            v-model.number="minVotesOverride"
            type="number"
            min="100"
            step="100"
            @input="minVotesDirty = true"
            class="w-28 rounded-xl border border-zinc-800 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 tabular-nums"
          />
        </div>
        <button
          type="button"
          :disabled="startingSync"
          @click="startImdbSync"
          class="px-4 py-2 rounded-full text-xs font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 cursor-pointer disabled:opacity-50"
        >
          Sync IMDb Dataset
        </button>
        <button
          type="button"
          :disabled="startingSync"
          @click="startLibrarySync('all')"
          class="px-4 py-2 rounded-full text-xs font-medium bg-zinc-800 hover:bg-zinc-700 text-zinc-100 cursor-pointer disabled:opacity-50"
        >
          Sync All Libraries
        </button>

        <div class="flex items-end gap-2 pl-2 border-l border-zinc-800">
          <div>
            <label for="settings-enrich-limit" class="block text-[11px] text-zinc-400 mb-1">
              Batch Size
            </label>
            <input
              id="settings-enrich-limit"
              v-model.number="enrichLimit"
              type="number"
              min="1"
              max="500"
              class="w-20 rounded-xl border border-zinc-800 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 tabular-nums"
            />
          </div>
          <button
            type="button"
            :disabled="startingSync"
            @click="startEnrichSync('all')"
            class="px-3.5 py-2 rounded-full text-xs font-medium bg-zinc-800 hover:bg-zinc-700 text-zinc-100 cursor-pointer disabled:opacity-50"
          >
            Enrich Now
          </button>
          <button
            type="button"
            :disabled="startingSync"
            @click="startCriticsSync"
            class="px-3.5 py-2 rounded-full text-xs font-medium bg-zinc-800 hover:bg-zinc-700 text-zinc-100 cursor-pointer disabled:opacity-50"
          >
            Sync Critics
          </button>
        </div>
      </div>

      <!-- Live activity log -->
      <div class="rounded-xl border border-zinc-800 bg-zinc-950/90 p-3 max-h-56 overflow-y-auto space-y-1.5 font-mono text-xs">
        <div v-if="!jobEvents || jobEvents.length === 0" class="text-zinc-500">
          No background activity yet.
        </div>
        <div
          v-for="(ev, idx) in jobEvents ?? []"
          :key="ev.seq ?? `${ev.job_id}-${ev.timestamp}-${idx}`"
          class="flex items-start gap-2.5"
        >
          <span
            class="uppercase text-[10px] px-1.5 py-0.5 rounded shrink-0"
            :class="{
              'bg-amber-500/20 text-amber-300': ev.status === 'running' || ev.status === 'queued',
              'bg-emerald-500/20 text-emerald-300': ev.status === 'completed',
              'bg-rose-500/20 text-rose-300': ev.status === 'failed',
            }"
          >
            {{ ev.status }}
          </span>
          <span class="text-zinc-500 shrink-0">[{{ ev.kind }}]</span>
          <span class="text-zinc-200">{{ ev.message }}</span>
        </div>
      </div>
    </section>

    <!-- SECTION 4: Critic Sources & Advanced Import -->
    <section class="rounded-2xl cg-surface p-5 space-y-4">
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 class="text-base font-semibold text-zinc-100">Critic Sources</h2>
          <p class="text-xs text-zinc-400">
            {{ registryCritics.length }} verified built-in film critics synced automatically via public RSS.
          </p>
        </div>
        <div class="flex items-center gap-2">
          <button
            type="button"
            @click="showCustomCriticImport = !showCustomCriticImport"
            class="px-3 py-1.5 rounded-full text-xs font-medium bg-zinc-900 hover:bg-zinc-800 border border-zinc-800 text-zinc-200 cursor-pointer"
          >
            {{ showCustomCriticImport ? 'Hide Custom Import' : 'Add Custom Critic / Import' }}
          </button>
          <button
            type="button"
            :disabled="startingSync"
            @click="startCriticsSync"
            class="px-3.5 py-1.5 rounded-full text-xs font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 cursor-pointer disabled:opacity-50"
          >
            Sync All Critics
          </button>
        </div>
      </div>

      <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-2">
        <div
          v-for="c in showAllRegistryCritics ? registryCritics : registryCritics.slice(0, 9)"
          :key="c.critic_id"
          class="flex items-center justify-between gap-2 rounded-xl border border-zinc-800/80 bg-zinc-950/60 px-3 py-2 text-xs"
        >
          <div class="min-w-0">
            <div class="font-medium text-zinc-200 truncate">{{ c.name }}</div>
            <div class="text-[11px] text-zinc-500 truncate">
              {{ c.publication || 'Independent' }}
              <span v-if="c.scored_count > 0" class="tabular-nums">· {{ c.scored_count }} reviews</span>
            </div>
          </div>
          <button
            type="button"
            :disabled="togglingCriticId === c.critic_id"
            @click="handleToggleRegistryCritic(c)"
            class="px-2.5 py-1 rounded-full text-[11px] border transition shrink-0 cursor-pointer disabled:opacity-40"
            :class="
              c.enabled
                ? 'border-emerald-500/30 bg-emerald-500/12 text-emerald-300'
                : 'border-zinc-800 bg-zinc-900 text-zinc-500'
            "
          >
            {{ c.enabled ? 'Enabled' : 'Paused' }}
          </button>
        </div>
      </div>

      <button
        v-if="registryCritics.length > 9"
        type="button"
        @click="showAllRegistryCritics = !showAllRegistryCritics"
        class="text-xs text-zinc-400 hover:text-zinc-100 cursor-pointer"
      >
        {{ showAllRegistryCritics ? 'Show fewer critics' : `Show all ${registryCritics.length} built-in critics` }}
      </button>

      <!-- Power-user Custom RSS / Corpus Import -->
      <div
        v-if="showCustomCriticImport"
        class="pt-4 border-t border-zinc-800/60 grid grid-cols-1 lg:grid-cols-2 gap-4 text-xs"
      >
        <div class="space-y-2.5">
          <div class="font-medium text-zinc-200">Add a Custom Public Critic RSS Feed</div>
          <input
            v-model="rssUrl"
            type="url"
            aria-label="Custom critic RSS feed URL"
            placeholder="https://letterboxd.com/critic/rss/"
            class="w-full rounded-xl border border-zinc-800 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
          />
          <div class="grid grid-cols-3 gap-2">
            <input
              v-model="rssCriticId"
              type="text"
              aria-label="Critic handle"
              placeholder="handle"
              class="rounded-xl border border-zinc-800 bg-zinc-950 px-2.5 py-2 text-zinc-100 placeholder-zinc-500"
            />
            <input
              v-model="rssCriticName"
              type="text"
              aria-label="Critic display name"
              placeholder="Full Name"
              class="rounded-xl border border-zinc-800 bg-zinc-950 px-2.5 py-2 text-zinc-100 placeholder-zinc-500"
            />
            <input
              v-model="rssPublication"
              type="text"
              aria-label="Publication"
              placeholder="Publication"
              class="rounded-xl border border-zinc-800 bg-zinc-950 px-2.5 py-2 text-zinc-100 placeholder-zinc-500"
            />
          </div>
          <button
            type="button"
            :disabled="importingCustom || (!rssUrl.trim() && !corpusText.trim())"
            @click="handleCustomCriticImport"
            class="px-4 py-2 rounded-full font-medium bg-zinc-100 text-zinc-950 hover:opacity-90 cursor-pointer disabled:opacity-40"
          >
            {{ importingCustom ? 'Importing…' : 'Import Critic Data' }}
          </button>
        </div>

        <div class="space-y-2">
          <label for="settings-corpus" class="block font-medium text-zinc-200">
            Advanced Bulk Import (JSON or YAML)
          </label>
          <textarea
            id="settings-corpus"
            v-model="corpusText"
            rows="5"
            placeholder="Paste a JSON or YAML critics corpus…"
            class="w-full rounded-xl border border-zinc-800 bg-zinc-950 p-3 font-mono text-xs text-zinc-200 placeholder-zinc-500"
          />
        </div>
      </div>
    </section>

    <!-- SECTION 4.5: Jellyfin Smart Collections & Portable Backup -->
    <section class="rounded-2xl cg-surface p-5 space-y-4">
      <div class="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h2 class="text-base font-semibold text-zinc-100">Jellyfin Smart Collections &amp; Portable Backup</h2>
          <p class="text-xs text-zinc-400 mt-0.5">
            Auto-sync Saved Views, Canons, and Following lists into native Jellyfin Collections, or export a secret-free backup anytime.
          </p>
        </div>
        <div class="flex flex-wrap items-center gap-2 text-xs">
          <button
            v-if="jellyfinCollections.length > 0"
            type="button"
            :disabled="syncingCollections"
            @click="handleSyncAllCollections"
            class="px-3.5 py-1.5 rounded-full font-medium bg-zinc-800 hover:bg-zinc-700 text-zinc-100 cursor-pointer disabled:opacity-40"
          >
            {{ syncingCollections ? 'Syncing…' : 'Sync All Collections' }}
          </button>
          <a
            href="/api/v1/export/backup.json"
            download="cinegraph-backup.json"
            class="px-3.5 py-1.5 rounded-full font-medium bg-zinc-100 hover:opacity-90 text-zinc-950 transition"
          >
            Download Backup (.json)
          </a>
          <a
            href="/api/v1/export/letterboxd.csv"
            download="cinegraph-letterboxd.csv"
            class="px-3.5 py-1.5 rounded-full font-medium border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 text-zinc-200 transition"
          >
            Export Letterboxd (.csv)
          </a>
        </div>
      </div>

      <div v-if="jellyfinCollections.length > 0" class="divide-y divide-zinc-800/60 rounded-xl border border-zinc-800/80 bg-zinc-950/60 text-xs">
        <div
          v-for="col in jellyfinCollections"
          :key="col.id"
          class="px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2"
        >
          <div class="min-w-0">
            <div class="flex items-center gap-2">
              <span class="font-medium text-zinc-100">{{ col.collection_name }}</span>
              <span class="px-1.5 py-0.2 rounded bg-zinc-800 text-xs text-zinc-400 capitalize">
                {{ col.source_kind.replace('_', ' ') }}
              </span>
              <span class="text-xs text-emerald-300 tabular-nums">
                {{ col.last_item_count }} {{ col.last_item_count === 1 ? 'film' : 'films' }}
              </span>
            </div>
            <div v-if="col.last_error" class="text-[11px] text-rose-300 mt-0.5">{{ col.last_error }}</div>
          </div>
          <div class="flex items-center gap-2 shrink-0">
            <button
              type="button"
              :disabled="syncingCollections"
              @click="handleSyncOneCollection(col.id)"
              class="px-2.5 py-1 rounded-full bg-zinc-800 hover:bg-zinc-700 text-zinc-200 cursor-pointer disabled:opacity-40"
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
      </div>
      <p v-else class="text-xs text-zinc-500">
        No Jellyfin Collection syncs enabled yet — click <strong>Sync to Jellyfin</strong> on any Smart View in Discover, any Canon pack, or the Following feed.
      </p>
      <p class="text-[11px] text-zinc-500">
        Exports are strictly secret-free (zero API keys or connector credentials) and include ratings, critic preferences, Taste overrides, Saved Views, Jellyfin collection sync rules, and custom transfer overrides.
      </p>
    </section>

    <!-- SECTION 5: About & MCP -->
    <section class="rounded-2xl cg-surface p-5 space-y-2">
      <div class="flex flex-wrap items-center justify-between gap-2">
        <h2 class="text-base font-semibold text-zinc-100">About CineGraph</h2>
        <span class="text-xs text-zinc-500">
          MCP: <code class="text-zinc-300">POST /mcp</code> · <code class="text-zinc-300">cinegraph mcp</code>
        </span>
      </div>
      <p class="text-sm text-zinc-400 leading-relaxed">
        Self-hosted movie discovery, multi-source ratings, critic calibration, taste profile, and
        film-graph companion for Scryer, Radarr, and Jellyfin. All rankings and recommendations
        run locally with no external tracking.
      </p>
    </section>
  </div>
</template>
