// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

import { computed, ref } from 'vue';

export type ThemePreference = 'system' | 'light' | 'dark';

const STORAGE_KEY = 'cinegraph:theme';

function readInitialPreference(): ThemePreference {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    if (saved === 'light' || saved === 'dark' || saved === 'system') {
      return saved;
    }
  } catch {
    // ignore storage errors
  }
  return 'system';
}

function getSystemPrefersDark(): boolean {
  if (typeof window === 'undefined' || !window.matchMedia) return true;
  return window.matchMedia('(prefers-color-scheme: dark)').matches;
}

function applyThemeToDocument(dark: boolean) {
  if (typeof document === 'undefined') return;
  document.documentElement.classList.toggle('dark', dark);
  document.documentElement.dataset.theme = dark ? 'dark' : 'light';
  const meta = document.querySelector('meta[name="theme-color"]');
  if (meta) {
    meta.setAttribute('content', dark ? '#09090b' : '#f4f4f6');
  }
}

// Module-scoped singletons so matchMedia listener never ties to an unmountable component EffectScope
const preference = ref<ThemePreference>(readInitialPreference());
const systemDark = ref<boolean>(getSystemPrefersDark());
const resolvedTheme = computed<'light' | 'dark'>(() => {
  if (preference.value === 'system') {
    return systemDark.value ? 'dark' : 'light';
  }
  return preference.value;
});

if (typeof window !== 'undefined' && window.matchMedia) {
  const mq = window.matchMedia('(prefers-color-scheme: dark)');
  mq.addEventListener('change', (e) => {
    systemDark.value = e.matches;
    applyThemeToDocument(resolvedTheme.value === 'dark');
  });
}
applyThemeToDocument(resolvedTheme.value === 'dark');

/**
 * Adaptive Light/Dark/System theme state synced with `localStorage` and OS `prefers-color-scheme`.
 * Uses module-scoped singletons so `matchMedia` listeners survive view transitions cleanly.
 */
export function useTheme() {
  function setTheme(next: ThemePreference) {
    preference.value = next;
    try {
      localStorage.setItem(STORAGE_KEY, next);
    } catch {
      // ignore storage errors
    }
    applyThemeToDocument(resolvedTheme.value === 'dark');
  }

  function cycleTheme() {
    const order: ThemePreference[] = ['light', 'dark', 'system'];
    const idx = order.indexOf(preference.value);
    setTheme(order[(idx + 1) % order.length]);
  }

  return {
    preference,
    resolvedTheme,
    setTheme,
    cycleTheme,
  };
}
