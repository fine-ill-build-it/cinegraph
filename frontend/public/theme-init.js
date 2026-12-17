// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

(function () {
  try {
    var pref = localStorage.getItem('cinegraph:theme') || 'system';
    var isDark =
      pref === 'dark' ||
      (pref === 'system' &&
        window.matchMedia &&
        window.matchMedia('(prefers-color-scheme: dark)').matches);
    document.documentElement.classList.toggle('dark', isDark);
    document.documentElement.dataset.theme = isDark ? 'dark' : 'light';
    var meta = document.querySelector('meta[name="theme-color"]');
    if (meta) {
      meta.setAttribute('content', isDark ? '#09090b' : '#f4f4f6');
    }
  } catch (e) {}
})();
