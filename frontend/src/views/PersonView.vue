<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import {
  fetchPersonDetail,
  formatLibraryStatus,
  formatRuntime,
  formatScore100,
  formatTenTo100,
  isAbortError,
  scoreTone,
  tmdbPosterUrl,
  type BatchGrabInputItem,
  type PersonDetailResponse,
} from '../api/client';
import BatchGrabModal from '../components/BatchGrabModal.vue';
import LibraryActionButton from '../components/LibraryActionButton.vue';
import MovieAccordion from '../components/MovieAccordion.vue';
import MovieDetailModal from '../components/MovieDetailModal.vue';
import MoviePoster from '../components/MoviePoster.vue';
import TransferBadges from '../components/TransferBadges.vue';
import { useMovieGrab } from '../composables/useMovieGrab';

const route = useRoute();
const router = useRouter();
const { grab, isGrabbing, isGrabbed, grabMessage } = useMovieGrab();

const person = ref<PersonDetailResponse | null>(null);
const loading = ref(false);
const errorMsg = ref<string | null>(null);
const roleFilter = ref<string>('all');
const expandedImdbId = ref<string | null>(null);
const detailImdbId = ref<string | null>(null);
const batchOpen = ref(false);
const batchToast = ref<string | null>(null);

let controller: AbortController | null = null;

async function loadPerson(idRaw: string) {
  const id = Number(idRaw);
  if (!Number.isFinite(id) || id <= 0) {
    errorMsg.value = 'Invalid person ID';
    return;
  }
  controller?.abort();
  const c = new AbortController();
  controller = c;
  loading.value = true;
  errorMsg.value = null;
  roleFilter.value = 'all';
  expandedImdbId.value = null;
  try {
    const res = await fetchPersonDetail(id, c.signal);
    if (controller !== c) return;
    person.value = res;
  } catch (err) {
    if (isAbortError(err)) return;
    errorMsg.value = err instanceof Error ? err.message : String(err);
    person.value = null;
  } finally {
    if (controller === c) loading.value = false;
  }
}

watch(
  () => String(route.params.tmdbId ?? ''),
  (id) => {
    if (id) void loadPerson(id);
  },
  { immediate: true },
);

onUnmounted(() => {
  controller?.abort();
});

const roleTabs = computed(() => {
  if (!person.value) return [];
  const order = ['director', 'cinematographer', 'composer', 'writer', 'editor', 'cast'];
  const labels: Record<string, string> = {
    director: 'Director',
    cinematographer: 'DP',
    composer: 'Composer',
    writer: 'Writer',
    editor: 'Editor',
    cast: 'Cast',
  };
  return order
    .filter((r) => (person.value?.roles_summary[r] ?? 0) > 0)
    .map((r) => ({
      id: r,
      label: labels[r] ?? r,
      count: person.value?.roles_summary[r] ?? 0,
    }));
});

const visibleFilmography = computed(() => {
  if (!person.value) return [];
  if (roleFilter.value === 'all') return person.value.filmography;
  return person.value.filmography.filter((f) => f.roles.includes(roleFilter.value));
});

const missingBatchItems = computed<BatchGrabInputItem[]>(() =>
  visibleFilmography.value
    .filter((f) => !f.library.has_file && !f.library.in_arr)
    .map((f) => ({
      imdb_id: f.imdb_id,
      tmdb_id: f.tmdb_id,
      title: f.title,
      year: f.year,
    })),
);

const portraitFailed = ref(false);

function profileImageUrl(path: string | null): string | null {
  return tmdbPosterUrl(path, 'w185');
}

function roleLabel(role: string): string {
  switch (role) {
    case 'director':
      return 'Director';
    case 'cinematographer':
      return 'DP';
    case 'composer':
      return 'Composer';
    case 'writer':
      return 'Writer';
    case 'editor':
      return 'Editor';
    case 'cast':
      return 'Cast';
    default:
      return role;
  }
}

function handleBatchQueued(_jobId: string, count: number) {
  batchToast.value = `Queued ${count} ${count === 1 ? 'film' : 'films'} for batch grab — watch live progress in the header.`;
  setTimeout(() => {
    batchToast.value = null;
  }, 5000);
}
</script>

<template>
  <div class="space-y-5">
    <div class="flex items-center gap-2 text-xs text-zinc-400">
      <button
        type="button"
        @click="router.back()"
        class="px-3 py-1 rounded-full border border-zinc-800 bg-zinc-900/80 hover:bg-zinc-800 text-zinc-300 hover:text-zinc-100 transition cursor-pointer"
      >
        ← Back
      </button>
    </div>

    <div
      v-if="batchToast"
      class="rounded-xl border border-emerald-500/35 bg-emerald-500/10 px-4 py-2.5 text-xs text-emerald-200"
    >
      {{ batchToast }}
    </div>

    <div
      v-if="errorMsg"
      class="rounded-xl border border-rose-500/40 bg-rose-500/10 px-4 py-3 text-xs text-rose-200"
    >
      {{ errorMsg }}
    </div>

    <div v-if="loading && !person" class="py-16 text-center text-xs text-zinc-400">
      Loading filmography…
    </div>

    <template v-else-if="person">
      <!-- Person Header Card -->
      <section class="rounded-2xl cg-surface p-5 flex flex-col md:flex-row md:items-center justify-between gap-5">
        <div class="flex items-center gap-4 min-w-0">
          <div class="w-16 h-16 sm:w-20 sm:h-20 rounded-2xl overflow-hidden border border-zinc-800 bg-zinc-900 shrink-0 flex items-center justify-center text-lg font-semibold text-zinc-400">
            <img
              v-if="profileImageUrl(person.profile_path) && !portraitFailed"
              :src="profileImageUrl(person.profile_path)!"
              :alt="person.name"
              loading="lazy"
              decoding="async"
              @error="portraitFailed = true"
              class="w-full h-full object-cover"
            />
            <span v-else>{{ person.name.slice(0, 2).toUpperCase() }}</span>
          </div>

          <div class="min-w-0 space-y-1.5">
            <h1 class="text-2xl font-semibold tracking-tight text-zinc-100 truncate">
              {{ person.name }}
            </h1>
            <div class="flex flex-wrap items-center gap-2 text-xs text-zinc-400 tabular-nums">
              <span>{{ person.total_films }} catalog {{ person.total_films === 1 ? 'film' : 'films' }}</span>
              <span v-if="person.average_composite_score !== null" class="text-zinc-600">·</span>
              <span v-if="person.average_composite_score !== null">
                Avg <strong class="text-emerald-300 font-medium">{{ formatScore100(person.average_composite_score) }}/100</strong>
              </span>
              <span class="text-zinc-600">·</span>
              <span class="text-emerald-300 font-medium">
                {{ person.owned_count }}/{{ person.total_films }} owned ({{ person.owned_pct }}%)
              </span>
              <span class="text-zinc-600">·</span>
              <span class="text-amber-300 font-medium">
                {{ person.watched_count }}/{{ person.total_films }} watched ({{ person.watched_pct }}%)
              </span>
            </div>

            <div class="grid grid-cols-2 gap-3 max-w-xs pt-0.5">
              <div class="h-1.5 rounded-full bg-zinc-800 overflow-hidden">
                <div class="h-full rounded-full bg-emerald-500" :style="{ width: `${person.owned_pct}%` }" />
              </div>
              <div class="h-1.5 rounded-full bg-zinc-800 overflow-hidden">
                <div class="h-full rounded-full bg-amber-400" :style="{ width: `${person.watched_pct}%` }" />
              </div>
            </div>
          </div>
        </div>

        <div class="flex flex-wrap items-center gap-2 shrink-0">
          <button
            v-if="missingBatchItems.length > 0"
            type="button"
            @click="batchOpen = true"
            class="h-9 px-4 inline-flex items-center gap-1.5 rounded-full text-xs font-medium bg-zinc-100 hover:opacity-90 text-zinc-950 transition cursor-pointer"
          >
            Grab Missing Gems ({{ missingBatchItems.length }})
          </button>
        </div>
      </section>

      <!-- Role Filter Strip -->
      <div class="flex items-center gap-1.5 overflow-x-auto pb-1 cg-scroll-strip">
        <button
          type="button"
          :aria-pressed="roleFilter === 'all'"
          @click="roleFilter = 'all'"
          class="h-8 px-3.5 inline-flex items-center rounded-full text-xs font-medium whitespace-nowrap transition cursor-pointer shrink-0"
          :class="
            roleFilter === 'all'
              ? 'bg-zinc-100 text-zinc-950'
              : 'text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/70'
          "
        >
          All ({{ person.total_films }})
        </button>
        <button
          v-for="tab in roleTabs"
          :key="tab.id"
          type="button"
          :aria-pressed="roleFilter === tab.id"
          @click="roleFilter = tab.id"
          class="h-8 px-3.5 inline-flex items-center rounded-full text-xs font-medium whitespace-nowrap transition cursor-pointer shrink-0"
          :class="
            roleFilter === tab.id
              ? 'bg-zinc-100 text-zinc-950'
              : 'text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/70'
          "
        >
          {{ tab.label }} ({{ tab.count }})
        </button>
      </div>

      <!-- Filmography List -->
      <section class="rounded-2xl cg-surface overflow-hidden divide-y divide-zinc-800/50">
        <div
          v-for="film in visibleFilmography"
          :key="film.imdb_id"
          class="transition"
          :class="expandedImdbId === film.imdb_id ? 'bg-zinc-800/20' : ''"
        >
          <div
            role="button"
            tabindex="0"
            :aria-expanded="expandedImdbId === film.imdb_id"
            @click="expandedImdbId = expandedImdbId === film.imdb_id ? null : film.imdb_id"
            @keydown.enter.self="expandedImdbId = expandedImdbId === film.imdb_id ? null : film.imdb_id"
            @keydown.space.self.prevent="expandedImdbId = expandedImdbId === film.imdb_id ? null : film.imdb_id"
            class="px-4 py-3 hover:bg-zinc-800/30 transition flex flex-col sm:flex-row sm:items-center justify-between gap-3 cursor-pointer"
          >
            <div class="flex items-center gap-3 min-w-0">
              <div class="w-9 h-[54px] rounded-lg overflow-hidden border border-zinc-800/80 bg-zinc-950 shrink-0">
                <MoviePoster
                  :poster-path="film.poster_path"
                  :imdb-id="film.imdb_id"
                  :title="film.title"
                  :year="film.year"
                  size="w185"
                  compact
                />
              </div>

              <div
                class="w-11 h-8 shrink-0 rounded-lg flex items-center justify-center text-[13px] font-semibold tabular-nums"
                :class="scoreTone(film.composite_score ?? (film.imdb_rating !== null ? film.imdb_rating * 10 : null))"
              >
                {{
                  film.composite_score !== null
                    ? formatScore100(film.composite_score)
                    : formatTenTo100(film.imdb_rating)
                }}
              </div>

              <div class="min-w-0 flex-1 space-y-0.5">
                <div class="flex flex-wrap items-center gap-2">
                  <span class="font-medium text-sm text-zinc-100">{{ film.title }}</span>
                  <span v-if="film.year" class="text-xs text-zinc-400 tabular-nums">{{ film.year }}</span>
                  <span v-if="film.library.watched" class="text-[11px] text-amber-400" title="Watched">✓</span>
                  <TransferBadges v-if="film.transfer" :summary="film.transfer" :library="film.library" :max-badges="2" class="hidden sm:inline-flex" />
                </div>
                <div class="flex flex-wrap items-center gap-1.5 text-[11px] text-zinc-500">
                  <span
                    v-for="r in film.roles"
                    :key="r"
                    class="px-1.5 py-0.2 rounded bg-zinc-800/80 text-zinc-300"
                  >
                    {{ roleLabel(r) }}
                  </span>
                  <span v-if="formatRuntime(film.runtime_min)" class="tabular-nums">
                    · {{ formatRuntime(film.runtime_min) }}
                  </span>
                  <span v-if="film.genres.length">· {{ film.genres.slice(0, 3).join(', ') }}</span>
                </div>
              </div>
            </div>

            <div class="flex items-center gap-2 shrink-0 pl-12 sm:pl-0" @click.stop>
              <span
                v-if="formatLibraryStatus(film.library).shortLabel"
                class="hidden sm:inline-flex items-center gap-1.5 text-xs"
                :class="formatLibraryStatus(film.library).textCls"
              >
                <span class="h-1.5 w-1.5 rounded-full" :class="formatLibraryStatus(film.library).dotCls" />
                <span>{{ formatLibraryStatus(film.library).shortLabel }}</span>
              </span>
              <button
                type="button"
                @click="router.push({ name: 'thread', params: { imdbId: film.imdb_id } })"
                class="text-xs px-2.5 py-1 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/80 transition cursor-pointer"
              >
                Threads
              </button>
              <LibraryActionButton
                :library="film.library"
                :grabbing="isGrabbing(film.imdb_id)"
                :grabbed="isGrabbed(film.imdb_id)"
                :feedback="grabMessage(film.imdb_id)"
                play-label="Play"
                hide-grab-when-has-file
                size="sm"
                @grab="grab(film, () => loadPerson(String(person!.tmdb_person_id)))"
              />
            </div>
          </div>

          <MovieAccordion
            v-if="expandedImdbId === film.imdb_id"
            :imdb-id="film.imdb_id"
            :tmdb-id="film.tmdb_id"
            :imdb-rating="film.imdb_rating"
            :composite-score="film.composite_score"
            @open-modal="detailImdbId = $event"
            @pull-thread="router.push({ name: 'thread', params: { imdbId: $event } })"
          />
        </div>
      </section>
    </template>

    <BatchGrabModal
      :open="batchOpen"
      :title="`Grab Missing Films — ${person?.name ?? ''}`"
      :items="missingBatchItems"
      :default-min-score="75"
      @close="batchOpen = false"
      @queued="handleBatchQueued"
    />

    <MovieDetailModal
      :imdb-id="detailImdbId"
      @close="detailImdbId = null"
      @updated="person && loadPerson(String(person.tmdb_person_id))"
    />
  </div>
</template>
