<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue';
import { useRouter } from 'vue-router';
import {
  formatScore100,
  grabBatch,
  isAbortError,
  type BatchGrabCandidate,
  type BatchGrabInputItem,
  type BatchGrabResponse,
} from '../api/client';
import ModalDialog from './ModalDialog.vue';

const props = withDefaults(
  defineProps<{
    open: boolean;
    title: string;
    items: BatchGrabInputItem[];
    defaultMinScore?: number | null;
  }>(),
  {
    defaultMinScore: null,
  },
);

const emit = defineEmits<{
  close: [];
  queued: [jobId: string, count: number];
}>();

const router = useRouter();

const minScore = ref<number | null>(props.defaultMinScore ?? null);
const loading = ref(false);
const submitting = ref(false);
const errorMsg = ref<string | null>(null);
const preview = ref<BatchGrabResponse | null>(null);
const selectedIds = ref<Set<string>>(new Set());

let previewController: AbortController | null = null;

async function loadPreview() {
  if (!props.open || props.items.length === 0) return;
  previewController?.abort();
  const c = new AbortController();
  previewController = c;
  loading.value = true;
  errorMsg.value = null;
  try {
    const res = await grabBatch(
      {
        items: props.items,
        min_score: minScore.value,
        confirm: false,
      },
      c.signal,
    );
    if (previewController !== c) return;
    preview.value = res;
    selectedIds.value = new Set(res.candidates.map((cand) => cand.imdb_id));
  } catch (err) {
    if (isAbortError(err)) return;
    errorMsg.value = err instanceof Error ? err.message : String(err);
    preview.value = null;
  } finally {
    if (previewController === c) loading.value = false;
  }
}

watch(
  () => [props.open, props.items] as const,
  ([isOpen]) => {
    if (isOpen) {
      minScore.value = props.defaultMinScore ?? null;
      void loadPreview();
    } else {
      previewController?.abort();
      preview.value = null;
      errorMsg.value = null;
    }
  },
);

onUnmounted(() => {
  previewController?.abort();
});

function setScoreFilter(val: number | null) {
  minScore.value = val;
  void loadPreview();
}

function toggleSelect(imdbId: string) {
  const next = new Set(selectedIds.value);
  if (next.has(imdbId)) next.delete(imdbId);
  else next.add(imdbId);
  selectedIds.value = next;
}

function toggleAll() {
  if (!preview.value) return;
  if (selectedIds.value.size === preview.value.candidates.length) {
    selectedIds.value = new Set();
  } else {
    selectedIds.value = new Set(preview.value.candidates.map((c) => c.imdb_id));
  }
}

const selectedCandidates = computed<BatchGrabCandidate[]>(() =>
  (preview.value?.candidates ?? []).filter((c) => selectedIds.value.has(c.imdb_id)),
);

const unmappedRestrictiveCount = computed(
  () => selectedCandidates.value.filter((c) => c.unmapped_restrictive_tier).length,
);

async function confirmGrab() {
  if (submitting.value || selectedCandidates.value.length === 0) return;
  submitting.value = true;
  errorMsg.value = null;
  try {
    const chosen: BatchGrabInputItem[] = selectedCandidates.value.map((c) => ({
      imdb_id: c.imdb_id,
      tmdb_id: c.tmdb_id,
      title: c.title,
      year: c.year,
    }));
    const res = await grabBatch({
      items: chosen,
      min_score: null,
      search_now: true,
      confirm: true,
    });
    emit('queued', res.job_id ?? '', res.candidates.length);
    emit('close');
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  } finally {
    submitting.value = false;
  }
}

function tierChipLabel(tier: BatchGrabCandidate['video_tier']): { text: string; cls: string } | null {
  switch (tier) {
    case '4k_botched_stay_1080p':
      return { text: 'Botched 4K → 1080p', cls: 'bg-rose-500/15 border-rose-500/30 text-rose-300' };
    case 'no_official_4k_stay_1080p':
      return { text: 'No Official 4K → 1080p', cls: 'bg-amber-500/15 border-amber-500/30 text-amber-300' };
    case '1080p_space_saver':
      return { text: 'Space-Saver → 1080p', cls: 'bg-sky-500/15 border-sky-500/30 text-sky-300' };
    case '4k_reference':
      return { text: '4K Ref', cls: 'bg-emerald-500/15 border-emerald-500/30 text-emerald-300' };
    default:
      return null;
  }
}
</script>

<template>
  <ModalDialog
    :open="open"
    :title="title"
    :subtitle="`Review missing films and effective Quality Profiles before queuing into ${preview?.target || 'Radarr / Scryer'}.`"
    max-width-class="max-w-2xl"
    :busy="submitting"
    @close="emit('close')"
  >
    <div class="space-y-4 text-xs">
          <!-- Min Score Filter Bar -->
          <div class="flex flex-wrap items-center justify-between gap-2">
            <div class="flex items-center gap-1.5">
              <span class="text-[11px] text-zinc-400 mr-1">Min Score:</span>
              <button
                v-for="opt in [
                  { label: 'Any', val: null },
                  { label: '≥ 70', val: 70 },
                  { label: '≥ 75', val: 75 },
                  { label: '≥ 80', val: 80 },
                ]"
                :key="opt.label"
                type="button"
                @click="setScoreFilter(opt.val)"
                class="h-7 px-2.5 rounded-full text-[11px] font-medium transition cursor-pointer"
                :class="
                  minScore === opt.val
                    ? 'bg-zinc-100 text-zinc-950'
                    : 'bg-zinc-900 text-zinc-400 hover:text-zinc-100 border border-zinc-800'
                "
              >
                {{ opt.label }}
              </button>
            </div>

            <button
              v-if="preview && preview.candidates.length > 0"
              type="button"
              @click="toggleAll"
              class="text-[11px] text-zinc-400 hover:text-zinc-100 underline underline-offset-2 cursor-pointer"
            >
              {{ selectedIds.size === preview.candidates.length ? 'Deselect All' : 'Select All' }}
            </button>
          </div>

          <div
            v-if="unmappedRestrictiveCount > 0"
            class="rounded-xl border border-amber-500/35 bg-amber-500/10 px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2 text-amber-200"
          >
            <span>
              <strong>{{ unmappedRestrictiveCount }}</strong> selected
              {{ unmappedRestrictiveCount === 1 ? 'film has' : 'films have' }} a Keep-1080p Transfer Guide verdict without a mapped 1080p profile — grabbing now would use your default profile.
            </span>
            <button
              type="button"
              @click="emit('close'); router.push({ name: 'settings' })"
              class="px-2.5 py-1 rounded-full bg-amber-400/20 hover:bg-amber-400/30 border border-amber-400/30 text-amber-100 font-medium cursor-pointer shrink-0"
            >
              Configure Profiles →
            </button>
          </div>

          <div
            v-if="errorMsg"
            class="rounded-xl border border-rose-500/40 bg-rose-500/10 px-3.5 py-2.5 text-rose-200"
          >
            {{ errorMsg }}
          </div>

          <div v-if="loading" class="py-10 text-center text-zinc-400">
            Resolving missing titles and mapped Quality Profiles…
          </div>

          <div
            v-else-if="preview && preview.candidates.length === 0"
            class="py-10 text-center text-zinc-400 space-y-1"
          >
            <p class="text-zinc-200 font-medium">No missing films to grab</p>
            <p class="text-[11px] text-zinc-500">
              {{ preview.skipped_already_in_library }} already in library
              <template v-if="preview.skipped_below_score > 0">
                · {{ preview.skipped_below_score }} below min score
              </template>
            </p>
          </div>

          <div
            v-else-if="preview"
            class="divide-y divide-zinc-800/60 rounded-xl border border-zinc-800/80 bg-zinc-900/45 max-h-80 overflow-y-auto"
          >
            <label
              v-for="cand in preview.candidates"
              :key="cand.imdb_id"
              class="px-3.5 py-2.5 flex items-center justify-between gap-3 hover:bg-zinc-800/40 transition cursor-pointer"
            >
              <div class="flex items-center gap-3 min-w-0">
                <input
                  type="checkbox"
                  :checked="selectedIds.has(cand.imdb_id)"
                  @change="toggleSelect(cand.imdb_id)"
                  class="accent-amber-500 shrink-0"
                />
                <div class="min-w-0">
                  <div class="flex flex-wrap items-center gap-1.5">
                    <span class="font-medium text-zinc-100 truncate">{{ cand.title }}</span>
                    <span v-if="cand.year" class="text-zinc-500 tabular-nums">({{ cand.year }})</span>
                    <span
                      v-if="cand.composite_score !== null"
                      class="px-1.5 py-0.2 rounded bg-zinc-800 text-emerald-300 font-semibold tabular-nums text-[10px]"
                    >
                      {{ formatScore100(cand.composite_score) }}/100
                    </span>
                  </div>
                  <div
                    v-if="tierChipLabel(cand.video_tier) || cand.recommended_edition || cand.unmapped_restrictive_tier"
                    class="mt-1 flex flex-wrap items-center gap-1"
                  >
                    <span
                      v-if="tierChipLabel(cand.video_tier)"
                      class="inline-flex px-1.5 py-0.5 rounded border text-[10px] font-medium"
                      :class="tierChipLabel(cand.video_tier)!.cls"
                    >
                      {{ tierChipLabel(cand.video_tier)!.text }}
                    </span>
                    <span
                      v-if="cand.recommended_edition"
                      class="inline-flex px-1.5 py-0.5 rounded border border-sky-500/35 bg-sky-500/10 text-sky-300 text-[10px] font-medium"
                      title="Radarr v3 does not filter cuts automatically on add — verify edition in Radarr"
                    >
                      Cut: {{ cand.recommended_edition }}
                    </span>
                    <span
                      v-if="cand.unmapped_restrictive_tier"
                      class="inline-flex px-1.5 py-0.5 rounded border border-amber-500/40 bg-amber-500/12 text-amber-300 text-[10px] font-medium"
                    >
                      ⚠ Unmapped tier (using default)
                    </span>
                  </div>
                </div>
              </div>

              <span
                class="shrink-0 px-2 py-0.5 rounded-md text-[11px] font-medium border"
                :class="
                  cand.profile_from_transfer_guide
                    ? 'bg-emerald-500/12 border-emerald-500/30 text-emerald-300'
                    : 'bg-zinc-900 border-zinc-800 text-zinc-400'
                "
                :title="
                  cand.profile_from_transfer_guide
                    ? 'Automatically selected from your Transfer & Edition Quality Profile mappings'
                    : 'Default connector quality profile'
                "
              >
                {{ cand.effective_profile_name }}
              </span>
            </label>
          </div>
    </div>

    <template #footer>
      <div class="w-full flex flex-wrap items-center justify-between gap-2 text-xs">
        <div class="text-xs text-zinc-500 tabular-nums">
          <template v-if="preview">
            {{ selectedCandidates.length }} selected · queued politely with live progress
          </template>
        </div>
        <div class="flex items-center gap-2">
          <button
            type="button"
            :disabled="submitting"
            @click="emit('close')"
            class="px-3.5 py-1.5 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 transition cursor-pointer disabled:opacity-40"
          >
            Cancel
          </button>
          <button
            type="button"
            :disabled="loading || submitting || selectedCandidates.length === 0"
            @click="confirmGrab"
            class="px-4 py-1.5 rounded-full font-medium bg-zinc-100 hover:opacity-90 text-zinc-950 transition cursor-pointer disabled:opacity-40"
          >
            {{
              submitting
                ? 'Queuing…'
                : `Grab ${selectedCandidates.length} ${selectedCandidates.length === 1 ? 'Film' : 'Films'}`
            }}
          </button>
        </div>
      </div>
    </template>
  </ModalDialog>
</template>
