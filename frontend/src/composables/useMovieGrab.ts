// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

import { reactive } from 'vue';
import { grabMovie } from '../api/client';

export interface GrabbableMovie {
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  year: number | null;
}

/**
 * Reactive 1-click Radarr/Scryer grab helper with per-movie in-flight deduplication
 * and status messaging. Automatically honors configured Transfer & Edition profile mappings.
 */
export function useMovieGrab() {
  const grabbingIds = reactive(new Set<string>());
  const grabbedIds = reactive(new Set<string>());
  const messages = reactive<Record<string, string>>({});

  function isGrabbing(imdbId: string): boolean {
    return grabbingIds.has(imdbId);
  }

  function isGrabbed(imdbId: string): boolean {
    return grabbedIds.has(imdbId);
  }

  function grabMessage(imdbId: string): string | undefined {
    return messages[imdbId];
  }

  async function grab(
    movie: GrabbableMovie,
    onSuccess?: (source: string) => void | Promise<void>,
  ): Promise<void> {
    if (grabbingIds.has(movie.imdb_id) || grabbedIds.has(movie.imdb_id)) return;
    grabbingIds.add(movie.imdb_id);
    messages[movie.imdb_id] = 'Grabbing…';
    try {
      const res = await grabMovie({
        imdb_id: movie.imdb_id,
        tmdb_id: movie.tmdb_id,
        title: movie.title,
        year: movie.year,
      });
      grabbedIds.add(movie.imdb_id);
      const profileSuffix = res.quality_profile_name ? ` · ${res.quality_profile_name}` : '';
      const cutSuffix = res.recommended_edition ? ` (${res.recommended_edition})` : '';
      messages[movie.imdb_id] = profileSuffix
        ? `Added${profileSuffix}${cutSuffix}`
        : `Added (${res.source})${cutSuffix}`;
      if (onSuccess) {
        await onSuccess(res.source);
      }
    } catch (err) {
      messages[movie.imdb_id] = err instanceof Error ? err.message : 'Grab failed';
    } finally {
      grabbingIds.delete(movie.imdb_id);
    }
  }

  return {
    grab,
    isGrabbing,
    isGrabbed,
    grabMessage,
  };
}
