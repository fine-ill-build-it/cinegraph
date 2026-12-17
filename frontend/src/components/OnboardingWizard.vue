<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed, inject, nextTick, onMounted, onUnmounted, reactive, ref, watch } from 'vue';
import { useRouter } from 'vue-router';
import {
  completeSetup,
  fetchSetupStatus,
  parseFiniteNumber,
  saveSetupConfig,
  testConnectors,
  triggerCriticsSync,
  triggerImdbSync,
  triggerLibrarySync,
  type ConnectorHealth,
  type SetupStatusResponse,
} from '../api/client';
import { JOB_EVENTS_KEY } from '../keys';

const props = defineProps<{
  open: boolean;
}>();

const emit = defineEmits<{
  close: [];
  completed: [];
}>();

const router = useRouter();
const jobEvents = inject(JOB_EVENTS_KEY);

const dialogRef = ref<HTMLElement | null>(null);
const step = ref<1 | 2 | 3 | 4>(1);
const setupStatus = ref<SetupStatusResponse | null>(null);
const hydrating = ref(false);
const hydrated = ref(false);
const saving = ref(false);
const testing = ref(false);
const syncingImdb = ref(false);
const syncingLib = ref(false);
const syncingCritics = ref(false);
const finishing = ref(false);
const step2Dirty = ref(false);
const didMutateSession = ref(false);
const errorMsg = ref<string | null>(null);
const saveNote = ref<string | null>(null);
const healthResults = ref<ConnectorHealth[]>([]);
const activeConnectorTab = ref<'radarr' | 'scryer' | 'jellyfin' | 'plex' | 'emby' | 'metadata'>('radarr');

const activeImdbJobId = ref<string | null>(null);
const activeLibraryJobId = ref<string | null>(null);
const activeCriticsJobId = ref<string | null>(null);

let previousFocus: HTMLElement | null = null;

const form = reactive({
  radarrEnabled: false,
  radarrUrl: '',
  radarrApiKey: '',
  radarrQualityProfileId: 1 as number | string,
  radarrRootFolder: '/movies',

  scryerEnabled: false,
  scryerUrl: '',
  scryerApiKey: '',
  scryerQualityProfileId: '1080p',
  scryerRootFolder: '/movies',

  jellyfinEnabled: false,
  jellyfinUrl: '',
  jellyfinApiKey: '',
  jellyfinPublicUrl: '',
  jellyfinUserId: '',

  plexEnabled: false,
  plexUrl: '',
  plexToken: '',
  plexPublicUrl: '',

  embyEnabled: false,
  embyUrl: '',
  embyApiKey: '',
  embyPublicUrl: '',
  embyUserId: '',

  tmdbApiKey: '',
  omdbApiKey: '',
  imdbMinVotes: 500 as number | string,
});

const latestImdbJob = computed(() => {
  if (!activeImdbJobId.value) return null;
  return jobEvents?.value.find((e) => e.job_id === activeImdbJobId.value) ?? null;
});

const latestLibraryJob = computed(() => {
  if (!activeLibraryJobId.value) return null;
  return jobEvents?.value.find((e) => e.job_id === activeLibraryJobId.value) ?? null;
});

const latestCriticsJob = computed(() => {
  if (!activeCriticsJobId.value) return null;
  return jobEvents?.value.find((e) => e.job_id === activeCriticsJobId.value) ?? null;
});

const imdbJobBusy = computed(
  () =>
    syncingImdb.value ||
    latestImdbJob.value?.status === 'queued' ||
    latestImdbJob.value?.status === 'running',
);

const libraryJobBusy = computed(
  () =>
    syncingLib.value ||
    latestLibraryJob.value?.status === 'queued' ||
    latestLibraryJob.value?.status === 'running',
);

const criticsJobBusy = computed(
  () =>
    syncingCritics.value ||
    latestCriticsJob.value?.status === 'queued' ||
    latestCriticsJob.value?.status === 'running',
);

function clearSecretFields() {
  form.radarrApiKey = '';
  form.scryerApiKey = '';
  form.jellyfinApiKey = '';
  form.jellyfinUserId = '';
  form.plexToken = '';
  form.embyApiKey = '';
  form.embyUserId = '';
  form.tmdbApiKey = '';
  form.omdbApiKey = '';
}

function markStep2Dirty(autoEnable?: 'radarr' | 'scryer' | 'jellyfin' | 'plex' | 'emby') {
  step2Dirty.value = true;
  if (autoEnable === 'radarr' && !form.radarrEnabled) form.radarrEnabled = true;
  if (autoEnable === 'scryer' && !form.scryerEnabled) form.scryerEnabled = true;
  if (autoEnable === 'jellyfin' && !form.jellyfinEnabled) form.jellyfinEnabled = true;
  if (autoEnable === 'plex' && !form.plexEnabled) form.plexEnabled = true;
  if (autoEnable === 'emby' && !form.embyEnabled) form.embyEnabled = true;
}

async function hydrateFromServer() {
  hydrating.value = true;
  errorMsg.value = null;
  try {
    const res = await fetchSetupStatus();
    setupStatus.value = res;
    form.radarrEnabled = res.config.radarr.enabled;
    form.radarrUrl = res.config.radarr.url;
    form.radarrQualityProfileId = res.config.radarr.quality_profile_id;
    form.radarrRootFolder = res.config.radarr.root_folder_path || '/movies';

    form.scryerEnabled = res.config.scryer.enabled;
    form.scryerUrl = res.config.scryer.url;
    form.scryerQualityProfileId = res.config.scryer.quality_profile_id || '1080p';
    form.scryerRootFolder = res.config.scryer.root_folder_path || '/movies';

    form.jellyfinEnabled = res.config.jellyfin.enabled;
    form.jellyfinUrl = res.config.jellyfin.url;
    form.jellyfinPublicUrl = res.config.jellyfin.public_url;

    form.plexEnabled = res.config.plex.enabled;
    form.plexUrl = res.config.plex.url;
    form.plexPublicUrl = res.config.plex.public_url;

    form.embyEnabled = res.config.emby.enabled;
    form.embyUrl = res.config.emby.url;
    form.embyPublicUrl = res.config.emby.public_url;

    form.imdbMinVotes = res.config.imdb_min_votes;
    hydrated.value = true;
    step2Dirty.value = false;
  } catch (err) {
    hydrated.value = false;
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    hydrating.value = false;
  }
}

async function handleSaveAndTest(): Promise<boolean> {
  if (!hydrated.value || hydrating.value || saving.value || testing.value) return false;
  saving.value = true;
  errorMsg.value = null;
  saveNote.value = null;
  try {
    const minVotes = parseFiniteNumber(form.imdbMinVotes) ?? 500;
    const radarrProfile = parseFiniteNumber(form.radarrQualityProfileId) ?? 1;
    const res = await saveSetupConfig({
      imdb_min_votes: Math.max(100, Math.round(minVotes)),
      tmdb_api_key: form.tmdbApiKey.trim() || undefined,
      omdb_api_key: form.omdbApiKey.trim() || undefined,
      radarr: {
        enabled: form.radarrEnabled,
        url: form.radarrUrl.trim(),
        api_key: form.radarrApiKey.trim() || undefined,
        quality_profile_id: Math.max(1, Math.round(radarrProfile)),
        root_folder_path: form.radarrRootFolder.trim() || '/movies',
      },
      scryer: {
        enabled: form.scryerEnabled,
        url: form.scryerUrl.trim(),
        api_key: form.scryerApiKey.trim() || undefined,
        quality_profile_id: form.scryerQualityProfileId.trim() || '1080p',
        root_folder_path: form.scryerRootFolder.trim() || '/movies',
      },
      jellyfin: {
        enabled: form.jellyfinEnabled,
        url: form.jellyfinUrl.trim(),
        api_key: form.jellyfinApiKey.trim() || undefined,
        public_url: form.jellyfinPublicUrl.trim(),
        user_id: form.jellyfinUserId.trim() || undefined,
      },
      plex: {
        enabled: form.plexEnabled,
        url: form.plexUrl.trim(),
        token: form.plexToken.trim() || undefined,
        public_url: form.plexPublicUrl.trim(),
      },
      emby: {
        enabled: form.embyEnabled,
        url: form.embyUrl.trim(),
        api_key: form.embyApiKey.trim() || undefined,
        public_url: form.embyPublicUrl.trim(),
        user_id: form.embyUserId.trim() || undefined,
      },
    });

    clearSecretFields();
    didMutateSession.value = true;
    step2Dirty.value = false;

    saveNote.value = res.persisted_to_disk
      ? 'Configuration saved and written securely to config.toml.'
      : 'Applied live in memory (mount ./config read-write to persist across restarts).';

    await hydrateFromServer();

    testing.value = true;
    healthResults.value = await testConnectors();
    return true;
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
    return false;
  } finally {
    saving.value = false;
    testing.value = false;
  }
}

async function handleContinue() {
  if (step.value === 2 && step2Dirty.value && hydrated.value) {
    const ok = await handleSaveAndTest();
    if (!ok) return;
  }
  step.value = (step.value + 1) as 1 | 2 | 3 | 4;
}

async function handleBootstrapImdb() {
  if (imdbJobBusy.value) return;
  syncingImdb.value = true;
  errorMsg.value = null;
  try {
    const minVotes = parseFiniteNumber(form.imdbMinVotes) ?? 500;
    const started = await triggerImdbSync(Math.max(100, Math.round(minVotes)));
    activeImdbJobId.value = started.job_id;
    didMutateSession.value = true;
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    syncingImdb.value = false;
  }
}

async function handleBootstrapLibrary() {
  if (libraryJobBusy.value) return;
  syncingLib.value = true;
  errorMsg.value = null;
  try {
    const started = await triggerLibrarySync('all');
    activeLibraryJobId.value = started.job_id;
    didMutateSession.value = true;
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    syncingLib.value = false;
  }
}

async function handleBootstrapCritics() {
  if (criticsJobBusy.value) return;
  syncingCritics.value = true;
  errorMsg.value = null;
  try {
    const started = await triggerCriticsSync();
    activeCriticsJobId.value = started.job_id;
    didMutateSession.value = true;
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    syncingCritics.value = false;
  }
}

// Automatically kick off built-in critics sync right after IMDb finishes inside the wizard
watch(
  () => latestImdbJob.value?.status,
  (status) => {
    if (status === 'completed' && !activeCriticsJobId.value && !criticsJobBusy.value) {
      void handleBootstrapCritics();
    }
  },
);

function dismissWithoutMarkingComplete() {
  clearSecretFields();
  if (didMutateSession.value) {
    emit('completed');
  }
  emit('close');
}

async function finishWizard(navigateTo?: string) {
  if (finishing.value) return;
  finishing.value = true;
  try {
    if (!setupStatus.value?.onboarding_completed) {
      await completeSetup(true);
    }
  } catch {
    // Always allow closing even if backend is temporarily unreachable
  } finally {
    clearSecretFields();
    finishing.value = false;
    if (didMutateSession.value || navigateTo !== undefined) {
      emit('completed');
    }
    emit('close');
    if (navigateTo) {
      void router.push(navigateTo);
    }
  }
}

function getFocusableElements(): HTMLElement[] {
  if (!dialogRef.value) return [];
  return Array.from(
    dialogRef.value.querySelectorAll<HTMLElement>(
      'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
    ),
  );
}

function onKeydown(e: KeyboardEvent) {
  if (!props.open) return;
  if (e.key === 'Escape') {
    e.preventDefault();
    dismissWithoutMarkingComplete();
    return;
  }
  if (e.key === 'Tab') {
    const focusables = getFocusableElements();
    if (focusables.length === 0) return;
    const first = focusables[0];
    const last = focusables[focusables.length - 1];
    if (e.shiftKey) {
      if (document.activeElement === first || !dialogRef.value?.contains(document.activeElement)) {
        e.preventDefault();
        last.focus();
      }
    } else if (document.activeElement === last || !dialogRef.value?.contains(document.activeElement)) {
      e.preventDefault();
      first.focus();
    }
  }
}

watch(
  () => props.open,
  async (isOpen) => {
    if (isOpen) {
      previousFocus = document.activeElement as HTMLElement | null;
      document.body.style.overflow = 'hidden';
      step.value = 1;
      saveNote.value = null;
      errorMsg.value = null;
      healthResults.value = [];
      activeImdbJobId.value = null;
      activeLibraryJobId.value = null;
      activeCriticsJobId.value = null;
      didMutateSession.value = false;
      hydrated.value = false;
      clearSecretFields();
      void hydrateFromServer();
      await nextTick();
      const first = getFocusableElements()[0];
      first?.focus();
    } else {
      clearSecretFields();
      document.body.style.overflow = '';
      previousFocus?.focus();
      previousFocus = null;
    }
  },
);

onMounted(() => {
  window.addEventListener('keydown', onKeydown);
  if (props.open) {
    document.body.style.overflow = 'hidden';
    void hydrateFromServer();
  }
});

onUnmounted(() => {
  window.removeEventListener('keydown', onKeydown);
  document.body.style.overflow = '';
  clearSecretFields();
});
</script>

<template>
  <Transition name="modal">
    <div
      v-if="open"
      role="dialog"
      aria-modal="true"
      aria-labelledby="wizard-title"
      class="fixed inset-0 z-50 flex items-center justify-center p-4 sm:p-6 bg-black/60 backdrop-blur-md"
    >
      <div
        ref="dialogRef"
        class="cg-modal w-full max-w-2xl rounded-3xl border border-zinc-800 bg-zinc-900 overflow-hidden flex flex-col max-h-[90vh]"
      >
        <!-- Wizard top header + step indicators -->
        <div class="px-6 pt-5 pb-4 border-b border-zinc-800 flex items-center justify-between gap-4">
          <div class="flex items-center gap-3">
            <span
              class="inline-flex h-9 w-9 items-center justify-center rounded-xl bg-amber-500/15 border border-amber-500/40 text-amber-400"
            >
              <svg class="w-5 h-5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
                <circle cx="12" cy="12" r="9" />
                <circle cx="12" cy="12" r="3" />
                <path d="M12 3v3M12 18v3M3 12h3M18 12h3" />
              </svg>
            </span>
            <div>
              <h2 id="wizard-title" class="text-base font-semibold tracking-tight text-zinc-100">
                CineGraph Setup
              </h2>
              <p class="text-xs text-zinc-500">Step {{ step }} of 4</p>
            </div>
          </div>

          <div class="flex items-center gap-2">
            <div class="hidden sm:flex items-center gap-1.5 mr-2" aria-hidden="true">
              <span
                v-for="n in [1, 2, 3, 4]"
                :key="n"
                class="h-1.5 rounded-full transition-all"
                :class="n === step ? 'w-6 bg-amber-500' : n < step ? 'w-2.5 bg-emerald-500' : 'w-2 bg-zinc-700'"
              />
            </div>
            <button
              type="button"
              :disabled="finishing"
              @click="finishWizard()"
              class="text-xs px-2.5 py-1 rounded-lg text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 transition cursor-pointer"
            >
              Skip
            </button>
          </div>
        </div>

        <!-- Body -->
        <div class="p-6 overflow-y-auto space-y-5 flex-1">
          <div
            v-if="errorMsg"
            class="rounded-xl border border-rose-500/40 bg-rose-500/10 px-3.5 py-2.5 text-xs text-rose-200 flex items-center justify-between gap-3"
          >
            <span>{{ errorMsg }}</span>
            <button
              v-if="!hydrated && !hydrating"
              type="button"
              @click="hydrateFromServer"
              class="px-2.5 py-1 rounded-lg bg-rose-500/20 hover:bg-rose-500/30 text-rose-200 font-medium shrink-0 cursor-pointer"
            >
              Retry
            </button>
          </div>
          <div
            v-if="saveNote"
            class="rounded-xl border border-emerald-500/40 bg-emerald-500/10 px-3.5 py-2.5 text-xs text-emerald-200"
          >
            {{ saveNote }}
          </div>

          <!-- STEP 1: Welcome -->
          <div v-if="step === 1" class="space-y-5">
            <div class="space-y-2">
              <h3 class="text-xl font-semibold tracking-tight text-zinc-100">
                Welcome to your cinema intelligence engine.
              </h3>
              <p class="text-sm text-zinc-400 leading-relaxed">
                CineGraph pairs official multi-source movie rankings, a deterministic 6-edge film graph,
                and an inspectable Taste Genome directly with your self-hosted media stack — running 100% locally.
              </p>
            </div>

            <div class="grid grid-cols-1 sm:grid-cols-3 gap-3 text-xs">
              <div class="rounded-2xl border border-zinc-800 bg-zinc-950 p-4 space-y-1.5">
                <div class="font-semibold text-amber-300">Multi-Source Rankings</div>
                <p class="text-zinc-400 leading-relaxed">
                  Bayesian IMDb, TMDB, Metacritic &amp; Rotten Tomatoes scores with real boolean library filters.
                </p>
              </div>
              <div class="rounded-2xl border border-zinc-800 bg-zinc-950 p-4 space-y-1.5">
                <div class="font-semibold text-cyan-300">Pull the Thread</div>
                <p class="text-zinc-400 leading-relaxed">
                  Explore Director, DP, Composer, Writer/Cast, DNA keywords, and Critic links with 1-Click Grab.
                </p>
              </div>
              <div class="rounded-2xl border border-zinc-800 bg-zinc-950 p-4 space-y-1.5">
                <div class="font-semibold text-emerald-300">Glass-Box Taste</div>
                <p class="text-zinc-400 leading-relaxed">
                  Inspectable TF-IDF Taste Genome, Critic Calibration, Canon Packs, and zero-fatigue Tonight Picks.
                </p>
              </div>
            </div>
          </div>

          <!-- STEP 2: Connect Stack & APIs -->
          <div v-else-if="step === 2" class="space-y-4">
            <div class="space-y-1">
              <h3 class="text-lg font-semibold text-zinc-100">Connect your media stack &amp; APIs</h3>
              <p class="text-xs text-zinc-400">
                Everything here is optional — you can start with just IMDb datasets and add connectors anytime in Settings.
                API keys are stored securely on the server and never sent back to your browser.
              </p>
            </div>

            <!-- Sub-tabs -->
            <div
              role="tablist"
              aria-label="Connector configuration tabs"
              class="flex flex-wrap gap-1.5 rounded-xl border border-zinc-800 bg-zinc-950 p-1 text-xs"
            >
              <button
                v-for="tab in [
                  { id: 'radarr', label: 'Radarr', ok: setupStatus?.config.radarr.configured },
                  { id: 'scryer', label: 'Scryer', ok: setupStatus?.config.scryer.configured },
                  { id: 'jellyfin', label: 'Jellyfin', ok: setupStatus?.config.jellyfin.configured },
                  { id: 'plex', label: 'Plex', ok: setupStatus?.config.plex.configured },
                  { id: 'emby', label: 'Emby', ok: setupStatus?.config.emby.configured },
                  { id: 'metadata', label: 'TMDB & OMDb', ok: setupStatus?.has_enrichment_key },
                ]"
                :key="tab.id"
                type="button"
                role="tab"
                :aria-selected="activeConnectorTab === tab.id"
                @click="activeConnectorTab = tab.id as typeof activeConnectorTab"
                class="flex-1 px-3 py-1.5 rounded-lg font-medium transition flex items-center justify-center gap-1.5 cursor-pointer"
                :class="
                  activeConnectorTab === tab.id
                    ? 'bg-zinc-800 text-zinc-100'
                    : 'text-zinc-400 hover:text-zinc-200'
                "
              >
                <span>{{ tab.label }}</span>
                <span v-if="tab.ok" class="h-1.5 w-1.5 rounded-full bg-emerald-400" />
              </button>
            </div>

            <!-- Radarr -->
            <div v-if="activeConnectorTab === 'radarr'" class="space-y-3 text-xs">
              <label class="inline-flex items-center gap-2 text-zinc-200 font-medium cursor-pointer">
                <input v-model="form.radarrEnabled" type="checkbox" @change="markStep2Dirty()" class="accent-amber-500" />
                Enable Radarr v3 connector
              </label>
              <div class="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div>
                  <label for="wiz-radarr-url" class="block text-zinc-400 mb-1">Radarr URL</label>
                  <input
                    id="wiz-radarr-url"
                    v-model="form.radarrUrl"
                    type="url"
                    placeholder="http://radarr:7878"
                    @input="markStep2Dirty('radarr')"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
                <div>
                  <label for="wiz-radarr-key" class="block text-zinc-400 mb-1">
                    API Key
                    <span v-if="setupStatus?.config.radarr.configured" class="text-emerald-400">(configured)</span>
                  </label>
                  <input
                    id="wiz-radarr-key"
                    v-model="form.radarrApiKey"
                    type="password"
                    autocomplete="new-password"
                    spellcheck="false"
                    data-1p-ignore
                    data-lpignore="true"
                    :placeholder="setupStatus?.config.radarr.configured ? 'Leave blank to keep existing key' : 'Radarr Settings → General'"
                    @input="markStep2Dirty('radarr')"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
                <div>
                  <label for="wiz-radarr-profile" class="block text-zinc-400 mb-1">Quality Profile ID</label>
                  <input
                    id="wiz-radarr-profile"
                    v-model.number="form.radarrQualityProfileId"
                    type="number"
                    min="1"
                    @input="markStep2Dirty()"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100"
                  />
                </div>
                <div>
                  <label for="wiz-radarr-root" class="block text-zinc-400 mb-1">Root Folder Path</label>
                  <input
                    id="wiz-radarr-root"
                    v-model="form.radarrRootFolder"
                    type="text"
                    placeholder="/movies"
                    @input="markStep2Dirty()"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
              </div>
            </div>

            <!-- Scryer -->
            <div v-else-if="activeConnectorTab === 'scryer'" class="space-y-3 text-xs">
              <label class="inline-flex items-center gap-2 text-zinc-200 font-medium cursor-pointer">
                <input v-model="form.scryerEnabled" type="checkbox" @change="markStep2Dirty()" class="accent-amber-500" />
                Enable Scryer GraphQL connector
              </label>
              <div class="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div>
                  <label for="wiz-scryer-url" class="block text-zinc-400 mb-1">GraphQL Endpoint</label>
                  <input
                    id="wiz-scryer-url"
                    v-model="form.scryerUrl"
                    type="url"
                    placeholder="http://scryer:8080/graphql"
                    @input="markStep2Dirty('scryer')"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
                <div>
                  <label for="wiz-scryer-key" class="block text-zinc-400 mb-1">API Token (optional)</label>
                  <input
                    id="wiz-scryer-key"
                    v-model="form.scryerApiKey"
                    type="password"
                    autocomplete="new-password"
                    spellcheck="false"
                    data-1p-ignore
                    data-lpignore="true"
                    placeholder="Leave blank if unauthenticated"
                    @input="markStep2Dirty('scryer')"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
                <div>
                  <label for="wiz-scryer-profile" class="block text-zinc-400 mb-1">Quality Profile</label>
                  <input
                    id="wiz-scryer-profile"
                    v-model="form.scryerQualityProfileId"
                    type="text"
                    @input="markStep2Dirty()"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100"
                  />
                </div>
                <div>
                  <label for="wiz-scryer-root" class="block text-zinc-400 mb-1">Root Folder Path</label>
                  <input
                    id="wiz-scryer-root"
                    v-model="form.scryerRootFolder"
                    type="text"
                    @input="markStep2Dirty()"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100"
                  />
                </div>
              </div>
            </div>

            <!-- Jellyfin -->
            <div v-else-if="activeConnectorTab === 'jellyfin'" class="space-y-3 text-xs">
              <label class="inline-flex items-center gap-2 text-zinc-200 font-medium cursor-pointer">
                <input v-model="form.jellyfinEnabled" type="checkbox" @change="markStep2Dirty()" class="accent-amber-500" />
                Enable Jellyfin connector (watched history, favorites, custom tags &amp; Play links)
              </label>
              <div class="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div>
                  <label for="wiz-jf-url" class="block text-zinc-400 mb-1">Internal Jellyfin URL</label>
                  <input
                    id="wiz-jf-url"
                    v-model="form.jellyfinUrl"
                    type="url"
                    placeholder="http://jellyfin:8096"
                    @input="markStep2Dirty('jellyfin')"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
                <div>
                  <label for="wiz-jf-key" class="block text-zinc-400 mb-1">
                    API Key
                    <span v-if="setupStatus?.config.jellyfin.configured" class="text-emerald-400">(configured)</span>
                  </label>
                  <input
                    id="wiz-jf-key"
                    v-model="form.jellyfinApiKey"
                    type="password"
                    autocomplete="new-password"
                    spellcheck="false"
                    data-1p-ignore
                    data-lpignore="true"
                    :placeholder="setupStatus?.config.jellyfin.configured ? 'Leave blank to keep existing key' : 'Dashboard → API Keys'"
                    @input="markStep2Dirty('jellyfin')"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
                <div>
                  <label for="wiz-jf-public" class="block text-zinc-400 mb-1">Public Browser URL (optional)</label>
                  <input
                    id="wiz-jf-public"
                    v-model="form.jellyfinPublicUrl"
                    type="url"
                    placeholder="https://watch.yourdomain.com"
                    @input="markStep2Dirty()"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
                <div>
                  <label for="wiz-jf-user" class="block text-zinc-400 mb-1">
                    User ID (blank = auto-detect)
                    <span v-if="setupStatus?.config.jellyfin.user_id_configured" class="text-emerald-400">(configured)</span>
                  </label>
                  <input
                    id="wiz-jf-user"
                    v-model="form.jellyfinUserId"
                    type="text"
                    autocomplete="off"
                    :placeholder="setupStatus?.config.jellyfin.user_id_configured ? 'Leave blank to keep existing ID' : 'Optional UUID'"
                    @input="markStep2Dirty()"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
              </div>
            </div>

            <!-- Plex -->
            <div v-else-if="activeConnectorTab === 'plex'" class="space-y-3 text-xs">
              <label class="inline-flex items-center gap-2 text-zinc-200 font-medium cursor-pointer">
                <input v-model="form.plexEnabled" type="checkbox" @change="markStep2Dirty()" class="accent-amber-500" />
                Enable Plex connector (watched history, labels/collections &amp; Play in Plex links)
              </label>
              <div class="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div>
                  <label for="wiz-plex-url" class="block text-zinc-400 mb-1">Plex Server URL</label>
                  <input
                    id="wiz-plex-url"
                    v-model="form.plexUrl"
                    type="url"
                    placeholder="http://plex:32400"
                    @input="markStep2Dirty('plex')"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
                <div>
                  <label for="wiz-plex-token" class="block text-zinc-400 mb-1">
                    X-Plex-Token
                    <span v-if="setupStatus?.config.plex.configured" class="text-emerald-400">(configured)</span>
                  </label>
                  <input
                    id="wiz-plex-token"
                    v-model="form.plexToken"
                    type="password"
                    autocomplete="new-password"
                    spellcheck="false"
                    data-1p-ignore
                    data-lpignore="true"
                    :placeholder="setupStatus?.config.plex.configured ? 'Leave blank to keep existing token' : 'Paste X-Plex-Token'"
                    @input="markStep2Dirty('plex')"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
                <div class="sm:col-span-2">
                  <label for="wiz-plex-public" class="block text-zinc-400 mb-1">Custom Web URL (optional — blank opens app.plex.tv)</label>
                  <input
                    id="wiz-plex-public"
                    v-model="form.plexPublicUrl"
                    type="url"
                    placeholder="https://plex.yourdomain.com"
                    @input="markStep2Dirty()"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
              </div>
            </div>

            <!-- Emby -->
            <div v-else-if="activeConnectorTab === 'emby'" class="space-y-3 text-xs">
              <label class="inline-flex items-center gap-2 text-zinc-200 font-medium cursor-pointer">
                <input v-model="form.embyEnabled" type="checkbox" @change="markStep2Dirty()" class="accent-amber-500" />
                Enable Emby connector (watched history, favorites, tags &amp; Play in Emby links)
              </label>
              <div class="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div>
                  <label for="wiz-emby-url" class="block text-zinc-400 mb-1">Emby Server URL</label>
                  <input
                    id="wiz-emby-url"
                    v-model="form.embyUrl"
                    type="url"
                    placeholder="http://emby:8096"
                    @input="markStep2Dirty('emby')"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
                <div>
                  <label for="wiz-emby-key" class="block text-zinc-400 mb-1">
                    API Key
                    <span v-if="setupStatus?.config.emby.configured" class="text-emerald-400">(configured)</span>
                  </label>
                  <input
                    id="wiz-emby-key"
                    v-model="form.embyApiKey"
                    type="password"
                    autocomplete="new-password"
                    spellcheck="false"
                    data-1p-ignore
                    data-lpignore="true"
                    :placeholder="setupStatus?.config.emby.configured ? 'Leave blank to keep existing key' : 'Emby Dashboard → API Keys'"
                    @input="markStep2Dirty('emby')"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
                <div>
                  <label for="wiz-emby-public" class="block text-zinc-400 mb-1">Public Browser URL (optional)</label>
                  <input
                    id="wiz-emby-public"
                    v-model="form.embyPublicUrl"
                    type="url"
                    placeholder="https://emby.yourdomain.com"
                    @input="markStep2Dirty()"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
                <div>
                  <label for="wiz-emby-user" class="block text-zinc-400 mb-1">
                    User ID (blank = auto-detect)
                    <span v-if="setupStatus?.config.emby.user_id_configured" class="text-emerald-400">(configured)</span>
                  </label>
                  <input
                    id="wiz-emby-user"
                    v-model="form.embyUserId"
                    type="text"
                    autocomplete="off"
                    :placeholder="setupStatus?.config.emby.user_id_configured ? 'Leave blank to keep existing ID' : 'Optional User ID'"
                    @input="markStep2Dirty()"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
              </div>
            </div>

            <!-- TMDB & OMDb -->
            <div v-else class="space-y-3 text-xs">
              <p class="text-zinc-400">
                Free API keys unlock posters, Director/DP/Composer credits for Pull the Thread, and Rotten Tomatoes + Metacritic scores.
              </p>
              <div class="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div>
                  <div class="flex items-center justify-between gap-2 mb-1">
                    <label for="wiz-tmdb-key" class="text-zinc-400">
                      TMDB v3 API Key
                      <span v-if="setupStatus?.config.tmdb_configured" class="text-emerald-400">(configured)</span>
                    </label>
                    <a
                      href="https://www.themoviedb.org/settings/api"
                      target="_blank"
                      rel="noopener noreferrer"
                      class="text-[11px] text-amber-400 hover:text-amber-300 hover:underline underline-offset-2 shrink-0"
                    >
                      Get TMDB Key ↗
                    </a>
                  </div>
                  <input
                    id="wiz-tmdb-key"
                    v-model="form.tmdbApiKey"
                    type="password"
                    autocomplete="new-password"
                    spellcheck="false"
                    data-1p-ignore
                    data-lpignore="true"
                    :placeholder="setupStatus?.config.tmdb_configured ? 'Leave blank to keep existing key' : 'Paste TMDB API key or Read Access Token'"
                    @input="markStep2Dirty()"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
                <div>
                  <div class="flex items-center justify-between gap-2 mb-1">
                    <label for="wiz-omdb-key" class="text-zinc-400">
                      OMDb API Key (RT + Metacritic)
                      <span v-if="setupStatus?.config.omdb_configured" class="text-emerald-400">(configured)</span>
                    </label>
                    <a
                      href="https://www.omdbapi.com/apikey.aspx"
                      target="_blank"
                      rel="noopener noreferrer"
                      class="text-[11px] text-amber-400 hover:text-amber-300 hover:underline underline-offset-2 shrink-0"
                    >
                      Get OMDb Key ↗
                    </a>
                  </div>
                  <input
                    id="wiz-omdb-key"
                    v-model="form.omdbApiKey"
                    type="password"
                    autocomplete="new-password"
                    spellcheck="false"
                    data-1p-ignore
                    data-lpignore="true"
                    :placeholder="setupStatus?.config.omdb_configured ? 'Leave blank to keep existing key' : 'Paste OMDb API key'"
                    @input="markStep2Dirty()"
                    class="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100 placeholder-zinc-500"
                  />
                </div>
              </div>
            </div>

            <div class="flex flex-wrap items-center justify-between gap-2 pt-2">
              <button
                type="button"
                :disabled="!hydrated || hydrating || saving || testing"
                @click="handleSaveAndTest"
                class="px-4 py-2 rounded-xl text-xs font-semibold bg-amber-500 hover:bg-amber-400 text-zinc-950 transition cursor-pointer disabled:opacity-50"
              >
                {{
                  hydrating
                    ? 'Loading config…'
                    : saving
                      ? 'Saving…'
                      : testing
                        ? 'Testing Connections…'
                        : 'Save & Test Connections'
                }}
              </button>
              <span v-if="setupStatus && !setupStatus.config_writable" class="text-[11px] text-zinc-500">
                Tip: Mount <code>./config:/app/config</code> writable to persist edits to disk.
              </span>
            </div>

            <div v-if="healthResults.length > 0" class="space-y-1.5">
              <div
                v-for="h in healthResults"
                :key="h.source"
                class="flex items-center justify-between rounded-xl border px-3 py-2 text-xs"
                :class="
                  h.ok
                    ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-200'
                    : 'border-zinc-800 bg-zinc-950 text-zinc-400'
                "
              >
                <span class="font-mono uppercase">{{ h.source }}</span>
                <span class="truncate ml-3">{{ h.message }}</span>
              </div>
            </div>
          </div>

          <!-- STEP 3: Bootstrap Catalog -->
          <div v-else-if="step === 3" class="space-y-4">
            <div class="space-y-1">
              <h3 class="text-lg font-semibold text-zinc-100">Bootstrap your local catalog</h3>
              <p class="text-xs text-zinc-400">
                Stream official IMDb feature films (~65k titles in seconds, zero API key required) and pull your library state.
              </p>
            </div>

            <div class="rounded-2xl border border-zinc-800 bg-zinc-950 p-4 space-y-3">
              <div class="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <div class="text-sm font-medium text-zinc-100">1. Official IMDb Feature Film Dataset</div>
                  <div class="text-xs text-zinc-500">Streams directly from datasets.imdbws.com into local SQLite FTS5.</div>
                </div>
                <div class="flex items-center gap-2">
                  <label for="wiz-min-votes" class="text-xs text-zinc-400">Min votes</label>
                  <input
                    id="wiz-min-votes"
                    v-model.number="form.imdbMinVotes"
                    type="number"
                    min="100"
                    step="100"
                    class="w-20 rounded-lg border border-zinc-700 bg-zinc-900 px-2 py-1 text-xs text-zinc-100 font-mono"
                  />
                  <button
                    type="button"
                    :disabled="imdbJobBusy"
                    @click="handleBootstrapImdb"
                    class="px-3.5 py-1.5 rounded-xl text-xs font-semibold bg-amber-500 hover:bg-amber-400 text-zinc-950 cursor-pointer disabled:opacity-50"
                  >
                    {{ imdbJobBusy ? 'Streaming…' : 'Start IMDb Sync' }}
                  </button>
                </div>
              </div>

              <div v-if="latestImdbJob" class="space-y-1.5 pt-1">
                <div class="flex items-center justify-between text-[11px] font-mono">
                  <span
                    class="truncate"
                    :class="latestImdbJob.status === 'failed' ? 'text-rose-300' : 'text-zinc-300'"
                  >
                    {{ latestImdbJob.message }}
                  </span>
                  <span class="text-amber-300 shrink-0 ml-2">
                    {{ latestImdbJob.percent !== null ? `${latestImdbJob.percent}%` : latestImdbJob.status }}
                  </span>
                </div>
                <div class="h-1.5 rounded-full bg-zinc-800 overflow-hidden">
                  <div
                    class="h-full transition-all duration-300"
                    :class="
                      latestImdbJob.status === 'failed'
                        ? 'bg-rose-500'
                        : latestImdbJob.status === 'completed'
                          ? 'bg-emerald-500'
                          : 'bg-amber-500'
                    "
                    :style="{
                      width: `${
                        latestImdbJob.status === 'failed'
                          ? 0
                          : latestImdbJob.percent ?? (latestImdbJob.status === 'completed' ? 100 : 15)
                      }%`,
                    }"
                  />
                </div>
              </div>
            </div>

            <div class="rounded-2xl border border-zinc-800 bg-zinc-950 p-4 space-y-3">
              <div class="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <div class="text-sm font-medium text-zinc-100">2. Sync Configured Media Stack</div>
                  <div class="text-xs text-zinc-500">Pulls owned files, active downloads, watched history &amp; Jellyfin tags concurrently.</div>
                </div>
                <button
                  type="button"
                  :disabled="libraryJobBusy || !setupStatus?.has_any_connector"
                  @click="handleBootstrapLibrary"
                  class="px-3.5 py-1.5 rounded-xl text-xs font-medium bg-zinc-800 hover:bg-zinc-700 border border-zinc-700 text-zinc-100 cursor-pointer disabled:opacity-40"
                >
                  {{
                    !setupStatus?.has_any_connector
                      ? 'No Connectors Enabled'
                      : libraryJobBusy
                        ? 'Syncing…'
                        : 'Sync Libraries'
                  }}
                </button>
              </div>

              <div
                v-if="latestLibraryJob"
                class="text-[11px] font-mono"
                :class="{
                  'text-rose-300': latestLibraryJob.status === 'failed',
                  'text-amber-300': latestLibraryJob.status === 'running' || latestLibraryJob.status === 'queued',
                  'text-emerald-300': latestLibraryJob.status === 'completed',
                }"
              >
                {{ latestLibraryJob.message }}
              </div>
            </div>

            <div class="rounded-2xl border border-zinc-800 bg-zinc-950 p-4 space-y-3">
              <div class="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <div class="text-sm font-medium text-zinc-100">3. Sync Prominent Film Critics</div>
                  <div class="text-xs text-zinc-500">
                    Fetches 33 verified active critics via public RSS so Calibrate works right out of the box.
                  </div>
                </div>
                <button
                  type="button"
                  :disabled="criticsJobBusy"
                  @click="handleBootstrapCritics"
                  class="px-3.5 py-1.5 rounded-xl text-xs font-medium bg-zinc-800 hover:bg-zinc-700 border border-zinc-700 text-zinc-100 cursor-pointer disabled:opacity-40"
                >
                  {{ criticsJobBusy ? 'Syncing…' : 'Sync Critics' }}
                </button>
              </div>

              <div
                v-if="latestCriticsJob"
                class="text-[11px] font-mono"
                :class="{
                  'text-rose-300': latestCriticsJob.status === 'failed',
                  'text-amber-300': latestCriticsJob.status === 'running' || latestCriticsJob.status === 'queued',
                  'text-emerald-300': latestCriticsJob.status === 'completed',
                }"
              >
                {{ latestCriticsJob.message }}
              </div>
            </div>
          </div>

          <!-- STEP 4: Launch -->
          <div v-else class="space-y-4">
            <div class="space-y-1">
              <h3 class="text-xl font-semibold text-zinc-100">You&apos;re all set.</h3>
              <p class="text-sm text-zinc-400">
                Background syncs and metadata enrichment will keep running cleanly after you close this wizard. Pick where to start:
              </p>
            </div>

            <div class="grid grid-cols-1 sm:grid-cols-2 gap-3 text-left">
              <button
                type="button"
                @click="finishWizard('/')"
                class="rounded-2xl border border-zinc-800 bg-zinc-950 hover:border-amber-500/60 p-4 text-left transition cursor-pointer space-y-1"
              >
                <div class="text-sm font-semibold text-zinc-100">Discover →</div>
                <div class="text-xs text-zinc-400">Browse your full catalog with Smart Views, Hidden Gems, and library filters.</div>
              </button>
              <button
                type="button"
                @click="finishWizard('/calibrate')"
                class="rounded-2xl border border-zinc-800 bg-zinc-950 hover:border-amber-500/60 p-4 text-left transition cursor-pointer space-y-1"
              >
                <div class="text-sm font-semibold text-zinc-100">Calibrate Critics →</div>
                <div class="text-xs text-zinc-400">Rate polarizing films you&apos;ve seen to match critics who share your taste.</div>
              </button>
              <button
                type="button"
                @click="finishWizard('/tonight')"
                class="rounded-2xl border border-zinc-800 bg-zinc-950 hover:border-amber-500/60 p-4 text-left transition cursor-pointer space-y-1"
              >
                <div class="text-sm font-semibold text-zinc-100">Tonight →</div>
                <div class="text-xs text-zinc-400">Get 3 tailored picks matched to your runtime and mood.</div>
              </button>
              <button
                type="button"
                @click="finishWizard('/genome')"
                class="rounded-2xl border border-zinc-800 bg-zinc-950 hover:border-amber-500/60 p-4 text-left transition cursor-pointer space-y-1"
              >
                <div class="text-sm font-semibold text-zinc-100">Taste &amp; Canons →</div>
                <div class="text-xs text-zinc-400">Explore your personal taste profile, director blindspots, and curated canons.</div>
              </button>
            </div>
          </div>
        </div>

        <!-- Footer navigation -->
        <div class="px-6 py-4 border-t border-zinc-800 bg-zinc-950/60 flex items-center justify-between gap-3">
          <button
            v-if="step > 1"
            type="button"
            @click="step = (step - 1) as 1 | 2 | 3 | 4"
            class="px-4 py-2 rounded-xl text-xs font-medium bg-zinc-800 hover:bg-zinc-700 text-zinc-200 transition cursor-pointer"
          >
            Back
          </button>
          <span v-else class="text-[11px] text-zinc-500">Re-open anytime in Settings</span>

          <button
            v-if="step < 4"
            type="button"
            :disabled="saving || testing"
            @click="handleContinue"
            class="px-5 py-2 rounded-xl text-xs font-semibold bg-amber-500 hover:bg-amber-400 text-zinc-950 transition cursor-pointer disabled:opacity-50"
          >
            {{
              step === 1
                ? 'Get Started'
                : step === 2 && step2Dirty
                  ? saving || testing
                    ? 'Saving…'
                    : 'Save & Continue'
                  : 'Continue'
            }}
          </button>
          <button
            v-else
            type="button"
            :disabled="finishing"
            @click="finishWizard('/')"
            class="px-5 py-2 rounded-xl text-xs font-semibold bg-amber-500 hover:bg-amber-400 text-zinc-950 transition cursor-pointer disabled:opacity-50"
          >
            Launch CineGraph
          </button>
        </div>
      </div>
    </div>
  </Transition>
</template>
