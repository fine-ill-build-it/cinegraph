<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { defineAsyncComponent, onMounted, onUnmounted, provide, ref, watch } from 'vue';
import { RouterLink, RouterView, useRoute } from 'vue-router';
import { fetchSetupStatus, subscribeToJobs, type JobEvent } from './api/client';
import { useTheme, type ThemePreference } from './composables/useTheme';

const OnboardingWizard = defineAsyncComponent(() => import('./components/OnboardingWizard.vue'));
import {
  JOB_EVENTS_KEY,
  LAST_COMPLETED_AT_KEY,
  OPEN_WIZARD_KEY,
  SSE_CONNECTED_KEY,
} from './keys';

const route = useRoute();
const { preference, setTheme } = useTheme();

const latestJob = ref<JobEvent | null>(null);
const jobEvents = ref<JobEvent[]>([]);
const lastCompletedAt = ref<number>(0);
const sseConnected = ref<boolean>(true);
const wizardOpen = ref<boolean>(false);
const mobileNavOpen = ref<boolean>(false);
const settingsMenuOpen = ref<boolean>(false);
const settingsMenuRef = ref<HTMLElement | null>(null);
const settingsTriggerRef = ref<HTMLButtonElement | null>(null);

provide(JOB_EVENTS_KEY, jobEvents);
provide(LAST_COMPLETED_AT_KEY, lastCompletedAt);
provide(SSE_CONNECTED_KEY, sseConnected);
provide(OPEN_WIZARD_KEY, () => {
  settingsMenuOpen.value = false;
  wizardOpen.value = true;
});

let unsubscribe: (() => void) | null = null;

const themeChoices: Array<{ id: ThemePreference; label: string }> = [
  { id: 'light', label: 'Light' },
  { id: 'dark', label: 'Dark' },
  { id: 'system', label: 'System' },
];

function handleDocClick(ev: MouseEvent) {
  if (!settingsMenuOpen.value) return;
  const el = settingsMenuRef.value;
  if (el && !el.contains(ev.target as Node)) {
    settingsMenuOpen.value = false;
  }
}

function handleDocKeydown(ev: KeyboardEvent) {
  if (ev.key === 'Escape') {
    if (settingsMenuOpen.value) {
      settingsMenuOpen.value = false;
      settingsTriggerRef.value?.focus();
    } else if (mobileNavOpen.value) {
      mobileNavOpen.value = false;
    }
  }
}

watch(
  () => route.fullPath,
  () => {
    settingsMenuOpen.value = false;
    mobileNavOpen.value = false;
  },
);

onMounted(() => {
  document.addEventListener('click', handleDocClick);
  document.addEventListener('keydown', handleDocKeydown);
  const connectedAtMs = Date.now();
  const seenEventKeys = new Set<string>();
  const seenCompletedJobs = new Set<string>();

  unsubscribe = subscribeToJobs(
    (ev) => {
      sseConnected.value = true;
      const dedupKey =
        ev.seq !== undefined
          ? `seq:${ev.seq}`
          : `${ev.job_id}:${ev.timestamp}:${ev.phase}:${ev.status}:${ev.processed}`;
      if (seenEventKeys.has(dedupKey)) return;
      seenEventKeys.add(dedupKey);
      if (seenEventKeys.size > 400) {
        const first = seenEventKeys.values().next().value;
        if (first !== undefined) seenEventKeys.delete(first);
      }

      latestJob.value = ev;
      jobEvents.value = [ev, ...jobEvents.value].slice(0, 40);

      // Only trigger downstream view reloads for freshly completed jobs (not initial replay history).
      if (ev.status === 'completed' && !seenCompletedJobs.has(ev.job_id)) {
        seenCompletedJobs.add(ev.job_id);
        const eventMs = Date.parse(ev.timestamp);
        if (!Number.isFinite(eventMs) || eventMs >= connectedAtMs - 1000) {
          lastCompletedAt.value = Date.now();
        }
      }
    },
    {
      onOpen: () => {
        sseConnected.value = true;
      },
      onError: () => {
        sseConnected.value = false;
      },
      onResync: () => {
        lastCompletedAt.value = Date.now();
      },
    },
  );

  // Present the First-Run Onboarding Wizard automatically on brand-new instances
  void fetchSetupStatus()
    .then((s) => {
      if (!s.onboarding_completed && s.catalog_empty) {
        wizardOpen.value = true;
      }
    })
    .catch(() => {
      // ignore initial status fetch errors
    });
});

onUnmounted(() => {
  document.removeEventListener('click', handleDocClick);
  document.removeEventListener('keydown', handleDocKeydown);
  unsubscribe?.();
});

const navItems = [
  { name: 'discover', to: '/', label: 'Discover' },
  { name: 'tonight', to: '/tonight', label: 'Tonight' },
  { name: 'thread', to: '/thread', label: 'Threads' },
  { name: 'genome', to: '/genome', label: 'Taste' },
  { name: 'canons', to: '/canons', label: 'Canons' },
  { name: 'calibrate', to: '/calibrate', label: 'Calibrate' },
  { name: 'following', to: '/following', label: 'Following' },
  { name: 'library', to: '/library', label: 'Library' },
];

function isNavActive(name: string): boolean {
  return route.name === name;
}
</script>

<template>
  <div class="min-h-screen flex flex-col cg-canvas text-zinc-100">
    <!-- Frosted glass top navigation -->
    <header class="sticky top-0 z-30 cg-header backdrop-blur-2xl">
      <div class="max-w-7xl mx-auto px-4 sm:px-6 h-13 flex items-center justify-between gap-4">
        <div class="flex items-center gap-4 lg:gap-6 min-w-0">
          <RouterLink to="/" class="flex items-center gap-2 group shrink-0">
            <span
              class="inline-flex h-7 w-7 items-center justify-center rounded-lg bg-zinc-100 text-zinc-950 transition group-hover:scale-105"
            >
              <svg class="w-3.5 h-3.5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4">
                <circle cx="12" cy="12" r="9" />
                <circle cx="12" cy="12" r="3" />
              </svg>
            </span>
            <span class="text-[15px] font-semibold tracking-tight text-zinc-100">
              CineGraph
            </span>
          </RouterLink>

          <nav aria-label="Primary" class="hidden md:flex items-center gap-0.5 lg:gap-1 text-[13px] shrink-0">
            <RouterLink
              v-for="item in navItems"
              :key="item.name"
              :to="item.to"
              class="px-2.5 lg:px-3 py-1 rounded-full transition whitespace-nowrap"
              :class="
                isNavActive(item.name)
                  ? 'bg-zinc-800/90 text-zinc-100 font-medium'
                  : 'text-zinc-400 hover:text-zinc-100'
              "
            >
              {{ item.label }}
            </RouterLink>
          </nav>
        </div>

        <!-- Right cluster: Live SSE pill, Theme switcher, Mobile menu -->
        <div class="flex items-center gap-2 shrink-0">
          <div
            v-if="!sseConnected"
            role="status"
            class="hidden sm:flex items-center gap-1.5 px-2.5 py-1 rounded-full text-[11px] border border-rose-500/40 bg-rose-500/10 text-rose-300"
          >
            <span class="h-1.5 w-1.5 rounded-full bg-rose-400 animate-pulse" />
            <span>Reconnecting…</span>
          </div>

          <div
            v-if="latestJob"
            role="status"
            aria-live="polite"
            class="hidden lg:flex items-center gap-2 px-3 py-1 rounded-full text-xs border max-w-xs truncate shrink-0"
            :class="{
              'border-amber-500/40 bg-amber-500/10 text-amber-200':
                latestJob.status === 'running' || latestJob.status === 'queued',
              'border-emerald-500/30 bg-emerald-500/10 text-emerald-300':
                latestJob.status === 'completed',
              'border-rose-500/40 bg-rose-500/10 text-rose-300': latestJob.status === 'failed',
            }"
          >
            <span
              class="h-2 w-2 rounded-full shrink-0"
              :class="{
                'bg-amber-400 animate-pulse':
                  latestJob.status === 'running' || latestJob.status === 'queued',
                'bg-emerald-400': latestJob.status === 'completed',
                'bg-rose-400': latestJob.status === 'failed',
              }"
            />
            <span class="truncate">{{ latestJob.message }}</span>
            <span v-if="latestJob.percent !== null" class="font-mono text-[11px] opacity-80 shrink-0">
              {{ latestJob.percent }}%
            </span>
          </div>

          <!-- Settings Dropdown (Theme + Configuration) -->
          <div ref="settingsMenuRef" class="relative">
            <button
              ref="settingsTriggerRef"
              type="button"
              aria-haspopup="menu"
              :aria-expanded="settingsMenuOpen"
              aria-label="Settings and theme menu"
              @click="settingsMenuOpen = !settingsMenuOpen"
              class="min-h-[44px] min-w-[44px] md:min-h-0 md:min-w-0 inline-flex items-center justify-center gap-1.5 px-2.5 py-1.5 rounded-lg border text-xs transition cursor-pointer"
              :class="
                settingsMenuOpen || isNavActive('settings')
                  ? 'border-zinc-600 bg-zinc-800 text-zinc-100'
                  : 'border-zinc-800 bg-zinc-900/80 hover:border-zinc-700 text-zinc-300 hover:text-zinc-100'
              "
            >
              <svg
                class="w-3.5 h-3.5"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                stroke-width="2"
                stroke-linecap="round"
                stroke-linejoin="round"
              >
                <circle cx="12" cy="12" r="3" />
                <path
                  d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.85 1 1.51 1H21a2 2 0 0 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"
                />
              </svg>
              <span class="hidden sm:inline text-[11px] font-medium">Settings</span>
              <svg class="w-3 h-3 opacity-60 hidden sm:inline" viewBox="0 0 20 20" fill="currentColor">
                <path
                  fill-rule="evenodd"
                  d="M5.23 7.21a.75.75 0 011.06.02L10 11.168l3.71-3.938a.75.75 0 111.08 1.04l-4.25 4.5a.75.75 0 01-1.08 0l-4.25-4.5a.75.75 0 01.02-1.06z"
                  clip-rule="evenodd"
                />
              </svg>
            </button>

            <div
              v-if="settingsMenuOpen"
              role="menu"
              class="absolute right-0 mt-2 w-60 rounded-2xl border border-zinc-800 bg-zinc-950/95 backdrop-blur-xl shadow-2xl p-2 z-40 space-y-2"
            >
              <!-- Theme Switcher -->
              <div class="px-2 pt-1 space-y-1.5">
                <div class="text-[10px] font-medium uppercase tracking-wider text-zinc-500">
                  Appearance
                </div>
                <div class="grid grid-cols-3 gap-1 rounded-xl p-0.5 bg-zinc-900 border border-zinc-800/80">
                  <button
                    v-for="choice in themeChoices"
                    :key="choice.id"
                    type="button"
                    role="menuitemradio"
                    :aria-checked="preference === choice.id"
                    @click="setTheme(choice.id)"
                    class="py-1.5 rounded-lg text-[11px] font-medium transition cursor-pointer"
                    :class="
                      preference === choice.id
                        ? 'bg-zinc-100 text-zinc-950 shadow-xs'
                        : 'text-zinc-400 hover:text-zinc-100'
                    "
                  >
                    {{ choice.label }}
                  </button>
                </div>
              </div>

              <div class="border-t border-zinc-800/80" />

              <!-- Configuration Link -->
              <div class="space-y-0.5">
                <RouterLink
                  to="/settings"
                  role="menuitem"
                  @click="settingsMenuOpen = false"
                  class="flex items-center justify-between gap-2 px-2.5 py-2 rounded-xl text-xs transition"
                  :class="
                    isNavActive('settings')
                      ? 'bg-zinc-800 text-zinc-100 font-medium'
                      : 'text-zinc-200 hover:bg-zinc-900'
                  "
                >
                  <div>
                    <div class="font-medium leading-tight">Configuration</div>
                    <div class="text-[10px] text-zinc-500 mt-0.5">
                      Connections, API keys &amp; profiles
                    </div>
                  </div>
                  <span class="text-zinc-500 text-xs">→</span>
                </RouterLink>

                <button
                  type="button"
                  role="menuitem"
                  @click="settingsMenuOpen = false; wizardOpen = true"
                  class="w-full text-left flex items-center justify-between gap-2 px-2.5 py-2 rounded-xl text-xs text-zinc-300 hover:bg-zinc-900 hover:text-zinc-100 transition cursor-pointer"
                >
                  <span>Setup Wizard</span>
                  <span class="text-zinc-500 text-[10px]">Re-run</span>
                </button>
              </div>
            </div>
          </div>

          <!-- Mobile menu toggle -->
          <button
            type="button"
            aria-label="Toggle navigation menu"
            :aria-expanded="mobileNavOpen"
            @click="mobileNavOpen = !mobileNavOpen"
            class="md:hidden min-h-[44px] min-w-[44px] inline-flex items-center justify-center p-2 rounded-lg border border-zinc-800 bg-zinc-900 text-zinc-300 hover:text-zinc-100 cursor-pointer"
          >
            <svg class="w-4 h-4" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
              <path v-if="!mobileNavOpen" d="M4 7h16M4 12h16M4 17h16" stroke-linecap="round" />
              <path v-else d="M6 6l12 12M18 6l-12 12" stroke-linecap="round" />
            </svg>
          </button>
        </div>
      </div>

      <!-- Mobile nav drawer -->
      <nav
        v-if="mobileNavOpen"
        aria-label="Mobile navigation"
        class="md:hidden border-t border-zinc-800 px-4 py-2.5 flex flex-wrap gap-1.5 bg-zinc-900/95"
      >
        <RouterLink
          v-for="item in navItems"
          :key="item.name"
          :to="item.to"
          @click="mobileNavOpen = false"
          class="px-3 py-1.5 rounded-lg text-xs transition"
          :class="
            isNavActive(item.name)
              ? 'bg-zinc-800 text-zinc-100 font-medium'
              : 'text-zinc-400 hover:text-zinc-100'
          "
        >
          {{ item.label }}
        </RouterLink>
        <RouterLink
          to="/settings"
          @click="mobileNavOpen = false"
          class="px-3 py-1.5 rounded-lg text-xs transition"
          :class="
            isNavActive('settings')
              ? 'bg-zinc-800 text-zinc-100 font-medium'
              : 'text-zinc-400 hover:text-zinc-100'
          "
        >
          Configuration
        </RouterLink>
      </nav>
    </header>

    <!-- Main view -->
    <main class="flex-1 max-w-7xl w-full mx-auto px-4 sm:px-6 py-6 sm:py-8">
      <RouterView />
    </main>

    <!-- First-Run Onboarding Wizard (lazy-loaded & only mounted when open) -->
    <OnboardingWizard
      v-if="wizardOpen"
      :open="wizardOpen"
      @close="wizardOpen = false"
      @completed="lastCompletedAt = Date.now()"
    />
  </div>
</template>
