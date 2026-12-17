// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

import { createRouter, createWebHistory } from 'vue-router';
import DiscoverView from './views/DiscoverView.vue';

export const router = createRouter({
  history: createWebHistory(),
  routes: [
    { path: '/', name: 'discover', component: DiscoverView },
    { path: '/tonight', name: 'tonight', component: () => import('./views/TonightView.vue') },
    { path: '/thread/:imdbId?', name: 'thread', component: () => import('./views/ThreadView.vue') },
    { path: '/person/:tmdbId', name: 'person', component: () => import('./views/PersonView.vue') },
    { path: '/genome', name: 'genome', component: () => import('./views/GenomeView.vue') },
    { path: '/canons', name: 'canons', component: () => import('./views/CanonsView.vue') },
    { path: '/library', name: 'library', component: () => import('./views/LibraryView.vue') },
    { path: '/transfers', redirect: '/library' },
    { path: '/calibrate', name: 'calibrate', component: () => import('./views/CalibrateView.vue') },
    { path: '/following', name: 'following', component: () => import('./views/FollowingView.vue') },
    { path: '/settings', name: 'settings', component: () => import('./views/SettingsView.vue') },
    { path: '/:pathMatch(.*)*', redirect: '/' },
  ],
});
