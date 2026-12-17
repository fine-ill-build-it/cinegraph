<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue';
import { RouterLink, useRouter } from 'vue-router';
import {
  fetchMovieDetail,
  formatLibraryStatus,
  formatRuntime,
  formatScore100,
  formatTenTo100,
  formatVotes,
  imdbTitleUrl,
  isAbortError,
  submitCalibrationRating,
  tmdbBackdropUrl,
  type MovieDetail,
} from '../api/client';
import { useMovieGrab } from '../composables/useMovieGrab';
import LibraryActionButton from './LibraryActionButton.vue';
import MoviePoster from './MoviePoster.vue';
import TransferBadges from './TransferBadges.vue';

const props = defineProps<{
  imdbId: string | null;
}>();

const emit = defineEmits<{
  close: [];
  updated: [];
}>();

const router = useRouter();
const { grab, isGrabbing, isGrabbed, grabMessage } = useMovieGrab();

const detail = ref<MovieDetail | null>(null);
const loading = ref(false);
const enriching = ref(false);
const errorMsg = ref<string | null>(null);
const ratedFeedback = ref<string | null>(null);
const showAllTags = ref(false);

let controller: AbortController | null = null;
let previousOverflow: string | null = null;

async function loadDetail(imdbId: string) {
  controller?.abort();
  const c = new AbortController();
  controller = c;
  loading.value = true;
  enriching.value = false;
  errorMsg.value = null;
  ratedFeedback.value = null;
  showAllTags.value = false;

  try {
    // 1) Fast local load first so the sheet renders instantaneously
    const fast = await fetchMovieDetail(imdbId, false, c.signal);
    if (controller !== c) return;
    detail.value = fast;
    loading.value = false;

    // 2) If TMDB/OMDb metadata is missing, silently enrich in background and hydrate
    if (!fast.tmdb_enriched_at || !fast.omdb_enriched_at) {
      enriching.value = true;
      try {
        const enriched = await fetchMovieDetail(imdbId, true, c.signal);
        if (controller !== c) return;
        detail.value = enriched;
        emit('updated');
      } catch (err) {
        if (!isAbortError(err)) {
          // Keep fast cached detail cleanly if enrichment key isn't set or offline
        }
      } finally {
        if (controller === c) enriching.value = false;
      }
    }
  } catch (err) {
    if (isAbortError(err)) return;
    errorMsg.value = err instanceof Error ? err.message : String(err);
    loading.value = false;
  }
}

const backdropUrl = computed(() =>
  detail.value ? tmdbBackdropUrl(detail.value.backdrop_path, 'w1280') : null,
);

function peopleByRole(role: string) {
  if (!detail.value) return [];
  return detail.value.credits
    .filter((c) => c.role === role)
    .slice(0, role === 'cast' ? 8 : 3);
}

async function handleQuickRate(score: number, label: string) {
  if (!detail.value) return;
  try {
    await submitCalibrationRating(detail.value.imdb_id, score);
    ratedFeedback.value = `Rated "${label}"`;
    emit('updated');
  } catch (err) {
    errorMsg.value = err instanceof Error ? err.message : String(err);
  }
}

function goToThread() {
  if (!detail.value) return;
  const id = detail.value.imdb_id;
  emit('close');
  void router.push({ name: 'thread', params: { imdbId: id } });
}

function handleKeydown(e: KeyboardEvent) {
  if (e.key === 'Escape' && props.imdbId) {
    e.preventDefault();
    emit('close');
  }
}

watch(
  () => props.imdbId,
  (id) => {
    if (id) {
      if (previousOverflow === null) {
        previousOverflow = document.body.style.overflow;
        document.body.style.overflow = 'hidden';
      }
      window.addEventListener('keydown', handleKeydown);
      void loadDetail(id);
    } else {
      controller?.abort();
      detail.value = null;
      window.removeEventListener('keydown', handleKeydown);
      if (previousOverflow !== null) {
        document.body.style.overflow = previousOverflow;
        previousOverflow = null;
      }
    }
  },
  { immediate: true },
);

onUnmounted(() => {
  controller?.abort();
  window.removeEventListener('keydown', handleKeydown);
  if (previousOverflow !== null) {
    document.body.style.overflow = previousOverflow;
    previousOverflow = null;
  }
});
</script>

<template>
  <Transition name="modal">
    <div
      v-if="imdbId"
      class="fixed inset-0 z-50 flex items-center justify-center p-3 sm:p-6 bg-black/75 backdrop-blur-md"
      role="dialog"
      aria-modal="true"
      :aria-label="detail?.title || 'Film details'"
      @click.self="emit('close')"
    >
      <div
        class="relative w-full max-w-3xl max-h-[90vh] overflow-y-auto rounded-3xl cg-surface cg-modal border border-zinc-800/90"
      >
        <!-- Close button -->
        <button
          type="button"
          aria-label="Close details"
          @click="emit('close')"
          class="absolute right-4 top-4 z-20 h-8 w-8 rounded-full bg-black/60 hover:bg-black/80 text-white backdrop-blur-md flex items-center justify-center transition cursor-pointer"
        >
          <svg class="w-4 h-4" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2">
            <path d="M4 4l8 8M12 4l-8 8" stroke-linecap="round" />
          </svg>
        </button>

        <!-- Loading state -->
        <div v-if="loading && !detail" class="p-14 text-center text-sm text-zinc-400">
          Loading film details…
        </div>

        <!-- Error state -->
        <div v-else-if="errorMsg && !detail" class="p-10 text-center space-y-3">
          <p class="text-sm text-rose-300">{{ errorMsg }}</p>
          <button
            type="button"
            @click="emit('close')"
            class="px-4 py-1.5 rounded-full text-xs bg-zinc-800 text-zinc-200 cursor-pointer"
          >
            Close
          </button>
        </div>

        <template v-else-if="detail">
          <!-- Cinematic Backdrop Banner -->
          <div class="relative h-44 sm:h-56 w-full overflow-hidden bg-zinc-950">
            <img
              v-if="backdropUrl"
              :src="backdropUrl"
              :alt="detail.title"
              class="h-full w-full object-cover opacity-75"
            />
            <div
              v-else
              class="h-full w-full bg-gradient-to-br from-zinc-900 via-zinc-950 to-zinc-900"
            />
            <div class="absolute inset-0 bg-gradient-to-t from-zinc-900 via-zinc-900/40 to-transparent" />
          </div>

          <!-- Content body overlapping backdrop -->
          <div class="relative px-5 sm:px-7 pb-6 -mt-20 space-y-5">
            <div class="flex flex-col sm:flex-row gap-5 items-start">
              <!-- Poster -->
              <div class="w-28 sm:w-36 aspect-[2/3] rounded-2xl overflow-hidden border border-zinc-700/80 shadow-2xl shrink-0 bg-zinc-950">
                <MoviePoster
                  :poster-path="detail.poster_path"
                  :imdb-id="detail.imdb_id"
                  :title="detail.title"
                  :year="detail.year"
                  size="w342"
                />
              </div>

              <!-- Header info + Actions -->
              <div class="flex-1 min-w-0 pt-2 sm:pt-10 space-y-3">
                <div>
                  <h2 class="text-2xl font-semibold tracking-tight text-zinc-100 leading-tight">
                    {{ detail.title }}
                  </h2>
                  <p
                    v-if="detail.original_title && detail.original_title !== detail.title"
                    class="text-xs text-zinc-400 mt-0.5"
                  >
                    {{ detail.original_title }}
                  </p>
                  <div class="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-zinc-400 mt-1.5 tabular-nums">
                    <span
                      v-if="detail.certification"
                      class="px-1.5 py-0.5 rounded border border-zinc-700 bg-zinc-900 text-[10px] font-semibold text-zinc-200"
                    >
                      {{ detail.certification }}
                    </span>
                    <span v-if="detail.year">{{ detail.year }}</span>
                    <template v-if="formatRuntime(detail.runtime_min)">
                      <span class="text-zinc-600">·</span>
                      <span>{{ formatRuntime(detail.runtime_min) }}</span>
                    </template>
                    <template v-if="detail.genres.length">
                      <span class="text-zinc-600">·</span>
                      <span>{{ detail.genres.join(', ') }}</span>
                    </template>
                    <template v-if="detail.countries.length">
                      <span class="text-zinc-600">·</span>
                      <span>{{ detail.countries.slice(0, 2).join(', ') }}</span>
                    </template>
                    <template v-if="detail.box_office">
                      <span class="text-zinc-600">·</span>
                      <span>{{ detail.box_office }}</span>
                    </template>
                  </div>
                </div>

                <!-- Primary Action Row -->
                <div class="flex flex-wrap items-center gap-2 pt-1">
                  <LibraryActionButton
                    :library="detail.library"
                    :grabbing="isGrabbing(detail.imdb_id)"
                    :grabbed="isGrabbed(detail.imdb_id)"
                    :feedback="grabMessage(detail.imdb_id)"
                    play-label="Play in Jellyfin"
                    grab-label="Add to Library"
                    size="sm"
                    @grab="
                      (() => {
                        const targetId = detail.imdb_id;
                        void grab(detail, () => {
                          if (props.imdbId === targetId) void loadDetail(targetId);
                        });
                      })()
                    "
                  />
                  <button
                    type="button"
                    @click="goToThread"
                    class="px-3.5 py-1.5 rounded-full text-xs font-medium bg-zinc-800/90 hover:bg-zinc-700 text-zinc-100 transition cursor-pointer"
                  >
                    Explore Threads
                  </button>
                  <a
                    v-if="imdbTitleUrl(detail.imdb_id)"
                    :href="imdbTitleUrl(detail.imdb_id) ?? undefined"
                    target="_blank"
                    rel="noopener noreferrer"
                    class="px-3 py-1.5 rounded-full text-xs text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/60 transition"
                  >
                    IMDb ↗
                  </a>
                  <span v-if="enriching" class="text-[11px] text-amber-400 ml-1">
                    Fetching full metadata…
                  </span>
                </div>
              </div>
            </div>

            <!-- Multi-Source Ratings Strip (Unified 0–100 Scale) -->
            <div class="grid grid-cols-2 sm:grid-cols-5 gap-2.5">
              <div class="rounded-xl bg-zinc-950/70 border border-zinc-800/80 px-3 py-2.5">
                <div class="text-[11px] text-zinc-500">Composite</div>
                <div class="text-lg font-semibold text-emerald-300 tabular-nums mt-0.5">
                  {{ formatScore100(detail.composite_score) }}<span v-if="detail.composite_score !== null" class="text-xs font-normal text-zinc-500">/100</span>
                </div>
              </div>
              <div class="rounded-xl bg-zinc-950/70 border border-zinc-800/80 px-3 py-2.5">
                <div class="text-[11px] text-zinc-500">IMDb</div>
                <div class="text-lg font-semibold text-zinc-100 tabular-nums mt-0.5">
                  {{ formatTenTo100(detail.imdb_rating) }}<span v-if="detail.imdb_rating !== null" class="text-xs font-normal text-zinc-500">/100</span>
                  <span v-if="detail.imdb_votes" class="block text-[10px] font-normal text-zinc-500">
                    {{ formatVotes(detail.imdb_votes) }} votes
                  </span>
                </div>
              </div>
              <div class="rounded-xl bg-zinc-950/70 border border-zinc-800/80 px-3 py-2.5">
                <div class="text-[11px] text-zinc-500">Metacritic</div>
                <div class="text-lg font-semibold text-emerald-300 tabular-nums mt-0.5">
                  {{ formatScore100(detail.metacritic) }}<span v-if="detail.metacritic !== null" class="text-xs font-normal text-zinc-500">/100</span>
                </div>
              </div>
              <div class="rounded-xl bg-zinc-950/70 border border-zinc-800/80 px-3 py-2.5">
                <div class="text-[11px] text-zinc-500">RT Critics</div>
                <div class="text-lg font-semibold text-rose-300 tabular-nums mt-0.5">
                  {{ formatScore100(detail.rt_critic) }}<span v-if="detail.rt_critic !== null" class="text-xs font-normal text-zinc-500">/100</span>
                </div>
              </div>
              <div class="rounded-xl bg-zinc-950/70 border border-zinc-800/80 px-3 py-2.5">
                <div class="text-[11px] text-zinc-500">TMDB</div>
                <div class="text-lg font-semibold text-sky-300 tabular-nums mt-0.5">
                  {{ formatTenTo100(detail.tmdb_rating) }}<span v-if="detail.tmdb_rating !== null" class="text-xs font-normal text-zinc-500">/100</span>
                </div>
              </div>
            </div>

            <!-- Tagline, Overview & Awards -->
            <div v-if="detail.tagline || detail.overview || detail.awards" class="space-y-2.5">
              <p v-if="detail.tagline" class="text-sm italic text-amber-300/90">
                “{{ detail.tagline }}”
              </p>
              <p v-if="detail.overview" class="text-sm text-zinc-300 leading-relaxed">
                {{ detail.overview }}
              </p>
              <div
                v-if="detail.awards"
                class="inline-flex items-center gap-2 rounded-xl border border-amber-500/25 bg-amber-500/8 px-3 py-1.5 text-xs text-amber-200"
              >
                <span aria-hidden="true">🏆</span>
                <span>{{ detail.awards }}</span>
              </div>
            </div>

            <!-- Transfer & Edition Guide Panel -->
            <TransferBadges
              v-if="detail.transfer"
              :guide="detail.transfer"
              :library="detail.library"
              detailed
            />

            <!-- Cast & Craft Credits (clickable Person filmography links) -->
            <div
              v-if="detail.credits.length > 0"
              class="grid grid-cols-1 sm:grid-cols-2 gap-3 text-xs pt-2 border-t border-zinc-800/60"
            >
              <div v-if="peopleByRole('director').length">
                <span class="text-zinc-500">Director</span>
                <div class="text-zinc-200 font-medium mt-0.5 flex flex-wrap gap-x-1.5 gap-y-0.5">
                  <RouterLink
                    v-for="(p, idx) in peopleByRole('director')"
                    :key="p.tmdb_person_id"
                    :to="{ name: 'person', params: { tmdbId: p.tmdb_person_id } }"
                    @click="emit('close')"
                    class="hover:text-amber-300 hover:underline underline-offset-2 transition"
                  >{{ p.name }}<span v-if="idx + 1 < peopleByRole('director').length" class="text-zinc-500">,</span></RouterLink>
                </div>
              </div>
              <div v-if="peopleByRole('cinematographer').length">
                <span class="text-zinc-500">Cinematography</span>
                <div class="text-zinc-200 font-medium mt-0.5 flex flex-wrap gap-x-1.5 gap-y-0.5">
                  <RouterLink
                    v-for="(p, idx) in peopleByRole('cinematographer')"
                    :key="p.tmdb_person_id"
                    :to="{ name: 'person', params: { tmdbId: p.tmdb_person_id } }"
                    @click="emit('close')"
                    class="hover:text-amber-300 hover:underline underline-offset-2 transition"
                  >{{ p.name }}<span v-if="idx + 1 < peopleByRole('cinematographer').length" class="text-zinc-500">,</span></RouterLink>
                </div>
              </div>
              <div v-if="peopleByRole('composer').length">
                <span class="text-zinc-500">Music</span>
                <div class="text-zinc-200 font-medium mt-0.5 flex flex-wrap gap-x-1.5 gap-y-0.5">
                  <RouterLink
                    v-for="(p, idx) in peopleByRole('composer')"
                    :key="p.tmdb_person_id"
                    :to="{ name: 'person', params: { tmdbId: p.tmdb_person_id } }"
                    @click="emit('close')"
                    class="hover:text-amber-300 hover:underline underline-offset-2 transition"
                  >{{ p.name }}<span v-if="idx + 1 < peopleByRole('composer').length" class="text-zinc-500">,</span></RouterLink>
                </div>
              </div>
              <div v-if="peopleByRole('writer').length">
                <span class="text-zinc-500">Screenplay</span>
                <div class="text-zinc-200 font-medium mt-0.5 flex flex-wrap gap-x-1.5 gap-y-0.5">
                  <RouterLink
                    v-for="(p, idx) in peopleByRole('writer')"
                    :key="p.tmdb_person_id"
                    :to="{ name: 'person', params: { tmdbId: p.tmdb_person_id } }"
                    @click="emit('close')"
                    class="hover:text-amber-300 hover:underline underline-offset-2 transition"
                  >{{ p.name }}<span v-if="idx + 1 < peopleByRole('writer').length" class="text-zinc-500">,</span></RouterLink>
                </div>
              </div>
              <div v-if="peopleByRole('cast').length" class="sm:col-span-2">
                <span class="text-zinc-500">Starring</span>
                <div class="text-zinc-200 mt-0.5 flex flex-wrap gap-x-1.5 gap-y-0.5">
                  <RouterLink
                    v-for="(p, idx) in peopleByRole('cast')"
                    :key="p.tmdb_person_id"
                    :to="{ name: 'person', params: { tmdbId: p.tmdb_person_id } }"
                    @click="emit('close')"
                    class="hover:text-amber-300 hover:underline underline-offset-2 transition"
                  >{{ p.name }}<span v-if="idx + 1 < peopleByRole('cast').length" class="text-zinc-500">,</span></RouterLink>
                </div>
              </div>
            </div>

            <!-- Library State + Quick Calibration Rating -->
            <div class="flex flex-col sm:flex-row sm:items-center justify-between gap-3 pt-3 border-t border-zinc-800/60 text-xs">
              <div class="flex flex-wrap items-center gap-2 text-zinc-400">
                <span class="inline-flex items-center gap-1.5" :class="formatLibraryStatus(detail.library).textCls">
                  <span class="h-1.5 w-1.5 rounded-full" :class="formatLibraryStatus(detail.library).dotCls" />
                  <span>{{ formatLibraryStatus(detail.library).label }}</span>
                </span>
                <span v-if="detail.library.watched" class="text-amber-400">
                  · Watched ({{ detail.library.play_count }}×)
                </span>
              </div>

              <div class="flex items-center gap-1.5">
                <span v-if="ratedFeedback" class="text-emerald-300 font-medium">{{ ratedFeedback }}</span>
                <template v-else>
                  <span class="text-zinc-500 mr-1">Rate:</span>
                  <button
                    v-for="tier in [
                      { label: '1', score: 15, title: 'Hated' },
                      { label: '2', score: 35, title: 'Disliked' },
                      { label: '3', score: 60, title: 'Mixed' },
                      { label: '4', score: 80, title: 'Liked' },
                      { label: '5', score: 96, title: 'Loved' },
                    ]"
                    :key="tier.label"
                    type="button"
                    :title="tier.title"
                    @click="handleQuickRate(tier.score, tier.title)"
                    class="h-7 w-7 rounded-full border border-zinc-800 bg-zinc-950 hover:bg-zinc-800 hover:text-amber-300 text-zinc-300 font-medium tabular-nums transition cursor-pointer"
                  >
                    {{ tier.label }}
                  </button>
                </template>
              </div>
            </div>

            <!-- Collapsed Tags / Themes -->
            <div
              v-if="detail.keywords.length > 0 || detail.library.jellyfin_tags.length > 0"
              class="flex flex-wrap items-center gap-1.5 pt-1 text-xs text-zinc-500"
            >
              <span
                v-for="tag in detail.library.jellyfin_tags"
                :key="`jf-${tag}`"
                class="px-2 py-0.5 rounded-full bg-amber-500/12 border border-amber-500/30 text-amber-300"
              >
                #{{ tag.replace(/^#/, '') }}
              </span>
              <span
                v-for="kw in (showAllTags ? detail.keywords : detail.keywords.slice(0, 6))"
                :key="kw.keyword_id"
                class="px-2 py-0.5 rounded-full bg-zinc-950 border border-zinc-800/80 text-zinc-400"
              >
                {{ kw.keyword_name }}
              </span>
              <button
                v-if="detail.keywords.length > 6"
                type="button"
                @click="showAllTags = !showAllTags"
                class="text-zinc-400 hover:text-zinc-200 underline underline-offset-2 ml-1 cursor-pointer"
              >
                {{ showAllTags ? 'Show fewer' : `+${detail.keywords.length - 6} more` }}
              </button>
            </div>
          </div>
        </template>
      </div>
    </div>
  </Transition>
</template>
