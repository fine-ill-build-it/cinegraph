<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed, useAttrs } from 'vue';
import type {
  AspectRatioVerdict,
  AudioVerdict,
  HdrVerdict,
  LibraryInfo,
  ThreeDVerdict,
  TransferGuideEntry,
  TransferSummary,
  VideoTier,
} from '../api/client';

const props = withDefaults(
  defineProps<{
    summary?: TransferSummary | null;
    guide?: TransferGuideEntry | null;
    library?: LibraryInfo | null;
    runtimeMin?: number | null;
    detailed?: boolean;
    maxBadges?: number;
  }>(),
  {
    summary: null,
    guide: null,
    library: null,
    runtimeMin: null,
    detailed: false,
    maxBadges: 3,
  },
);

const attrs = useAttrs();
const compactRootClass = computed(() => {
  const raw = attrs.class;
  const str = typeof raw === 'string' ? raw : Array.isArray(raw) ? raw.join(' ') : '';
  const hasHidden = /\bhidden\b/.test(str);
  return hasHidden ? 'flex-wrap items-center gap-1' : 'inline-flex flex-wrap items-center gap-1';
});

const effective = computed<TransferSummary | null>(() => props.guide ?? props.summary ?? null);

interface BadgeItem {
  label: string;
  /**
   * Standardized PP3 semantic color hierarchy across CineGraph:
   * - `rose`: Danger / flawed transfer / avoid
   * - `amber`: Actionable warning / attention needed (e.g. owned cut mismatch, Fake-4K risk)
   * - `emerald`: Verified optimal / positive showcase / owned cut matches
   * - `sky`: Technical spec / format (Atmos, IMAX, 2K DI HDR, 1080p Space-Saver)
   * - `zinc`: Calm neutral reference metadata (e.g. Cut: Extended, Original Mix)
   */
  tone: 'rose' | 'emerald' | 'amber' | 'sky' | 'zinc';
  title?: string;
}

function normalizeEditionKey(raw: string): string {
  const norm = ` ${raw
    .toLowerCase()
    .replace(/['’]/g, '')
    .replace(/[^a-z0-9]+/g, ' ')
    .trim()} `;
  if (norm.includes(' directors cut ') || norm.includes(' director cut ') || norm.includes(' dir cut ') || norm.includes(' dc ')) {
    return 'directors_cut';
  }
  if (norm.includes(' final cut ')) return 'final_cut';
  if (norm.includes(' ultimate cut ') || norm.includes(' ultimate edition ')) return 'ultimate_cut';
  if (norm.includes(' assembly cut ') || norm.includes(' assembly ')) return 'assembly_cut';
  if (norm.includes(' extended ') || norm.includes(' ext cut ') || norm.includes(' ext edition ') || norm.includes(' ext ') || norm.includes(' ee ') || norm.includes(' roadshow ')) {
    return 'extended';
  }
  if (norm.includes(' special edition ') || norm.includes(' se ')) return 'special_edition';
  if (norm.includes(' uncut ') || norm.includes(' unrated ')) return 'uncut';
  if (norm.includes(' redux ')) return 'redux';
  if (norm.includes(' theatrical ')) return 'theatrical';
  return norm.trim();
}

function ownedEditionState(
  recommendedEdition: string,
  avoidEditions: string[],
  library: LibraryInfo | null | undefined,
  catalogRuntimeMin: number | null | undefined,
): 'matched' | 'mismatch' | 'neutral' {
  if (!library?.has_file) return 'neutral';
  const recKey = normalizeEditionKey(recommendedEdition);
  const hay = [library.file_edition || '', library.relative_path || ''].join(' ').trim();
  const ownedKey = hay ? normalizeEditionKey(hay) : '';

  if (recKey && ownedKey === recKey) return 'matched';
  if (recKey && hay && hay.toLowerCase().includes(recommendedEdition.toLowerCase())) return 'matched';

  for (const av of avoidEditions) {
    const avKey = normalizeEditionKey(av);
    if (avKey === 'theatrical') {
      if (ownedKey === 'theatrical') return 'mismatch';
    } else if (avKey && ownedKey === avKey) {
      return 'mismatch';
    }
  }

  // Runtime-based verification when filename/edition is untagged
  const fileRt = library.file_runtime_min;
  if (fileRt && catalogRuntimeMin && fileRt > 0 && catalogRuntimeMin > 0) {
    const delta = fileRt - catalogRuntimeMin;
    const isLongerCut =
      recKey === 'extended' ||
      recKey === 'directors_cut' ||
      recKey === 'special_edition' ||
      recKey === 'ultimate_cut' ||
      recKey === 'assembly_cut' ||
      recKey === 'uncut' ||
      recKey === 'redux';
    if (isLongerCut && delta >= 12) return 'matched';
    if (recKey === 'theatrical' && delta >= 12) return 'mismatch';
  }

  return 'neutral';
}

function isOwned4k(library: LibraryInfo | null | undefined): boolean {
  if (!library?.has_file) return false;
  const r = `${library.resolution || ''} ${library.quality_name || ''}`.toLowerCase();
  return r.includes('2160') || r.includes('4k') || r.includes('uhd');
}

function videoTierBadge(tier: VideoTier, library?: LibraryInfo | null): BadgeItem | null {
  const ownedCompliant1080p = !!library?.has_file && !isOwned4k(library);
  switch (tier) {
    case '4k_botched_stay_1080p':
      if (ownedCompliant1080p) {
        return {
          label: '1080p ✓ · Botched 4K Avoided',
          tone: 'emerald',
          title: 'Owned at 1080p — avoids the flawed 4K transfer',
        };
      }
      return {
        label: 'Botched 4K · Keep 1080p',
        tone: 'rose',
        title: '4K transfer has severe DNR, AI wax, or technical flaws — stick to 1080p Blu-ray',
      };
    case 'no_official_4k_stay_1080p':
      if (ownedCompliant1080p) {
        return {
          label: '1080p ✓ · No 4K',
          tone: 'emerald',
          title: 'Owned at 1080p — matches definitive release (no official 4K UHD exists)',
        };
      }
      return {
        label: 'No Official 4K · Keep 1080p',
        tone: 'amber',
        title: 'No official 4K UHD release exists — flag any 2160p copy as a likely fake/AI upscale',
      };
    case '1080p_space_saver':
      if (ownedCompliant1080p) {
        return {
          label: '1080p ✓ · Space-Saver',
          tone: 'emerald',
          title: 'Owned at 1080p — optimal storage footprint',
        };
      }
      return {
        label: '1080p Space-Saver',
        tone: 'sky',
        title: 'Dialogue-driven film where 1080p delivers ~95% of the experience at a fraction of 4K disk space',
      };
    case '4k_reference':
      return {
        label: '4K Ref',
        tone: 'emerald',
        title: 'Reference-grade 4K UHD transfer',
      };
    case '4k_worth_it':
      return {
        label: '4K Worth It',
        tone: 'emerald',
        title: 'Solid upgrade over 1080p Blu-ray',
      };
    case 'upscale_2k_di_great_hdr':
      return {
        label: '2K DI · Great HDR',
        tone: 'sky',
        title: '2K digital intermediate upscale with standout HDR / WCG grade',
      };
    case '1080p_best_available':
      return {
        label: '1080p Best',
        tone: 'zinc',
        title: '1080p Blu-ray is currently the best available transfer',
      };
  }
}

function hdrBadge(hdr: HdrVerdict): BadgeItem | null {
  switch (hdr) {
    case 'dv_reference':
      return { label: 'DV', tone: 'emerald', title: 'Reference Dolby Vision HDR presentation' };
    case 'hdr10_reference':
      return { label: 'HDR10 Ref', tone: 'emerald', title: 'Reference HDR10 presentation' };
    case 'dim_or_fake_hdr':
      return { label: 'Dim/Fake HDR', tone: 'amber', title: 'Notably dim or SDR-in-HDR container grade' };
    case 'sdr_preferred':
      return { label: 'SDR Preferred', tone: 'zinc', title: 'SDR Blu-ray grade is generally preferred' };
    case 'color_revision_warning':
      return { label: 'Color Revision', tone: 'amber', title: 'Significant color timing revision vs original release' };
    case 'none':
      return null;
  }
}

function audioBadge(audio: AudioVerdict): BadgeItem | null {
  switch (audio) {
    case 'atmos_reference':
      return { label: 'Atmos', tone: 'sky', title: 'Reference Dolby Atmos mix' };
    case 'dtsx_reference':
      return { label: 'DTS:X', tone: 'sky', title: 'Reference DTS:X mix' };
    case 'lossless_51_reference':
      return { label: '5.1 Ref', tone: 'sky', title: 'Reference lossless 5.1 mix' };
    case 'original_mix_preferred':
      return { label: 'Original Mix', tone: 'zinc', title: 'Original theatrical audio mix is preferred over modern remix' };
    case 'filtered_bass_warning':
      return { label: 'Filtered Bass', tone: 'amber', title: 'LFE / low-frequency bass is filtered compared to older tracks' };
    case 'none':
      return null;
  }
}

function aspectBadge(aspect: AspectRatioVerdict): BadgeItem | null {
  switch (aspect) {
    case 'imax_switching':
      return { label: 'IMAX Ratio', tone: 'sky', title: 'Switching IMAX aspect ratio scenes' };
    case 'open_matte_available':
      return { label: 'Open Matte', tone: 'sky', title: 'Open matte presentation available' };
    case 'standard':
      return null;
  }
}

function threeDBadge(td: ThreeDVerdict): BadgeItem | null {
  switch (td) {
    case 'native_3d_reference':
      return { label: 'Native 3D', tone: 'sky', title: 'Reference native stereoscopic 3D presentation' };
    case 'good_conversion':
      return { label: 'Good 3D', tone: 'zinc', title: 'Well-executed 3D conversion' };
    case 'fake_3d_skip':
      return { label: 'Fake 3D · Skip', tone: 'rose', title: 'Poor post-conversion 3D — watch in 2D' };
    case 'none':
      return null;
  }
}

const compactBadges = computed<BadgeItem[]>(() => {
  const s = effective.value;
  if (!s) return [];
  const list: BadgeItem[] = [];

  // Priority 1: Botched 4K & Fake-4K Shield warnings always lead
  if (
    s.video_tier === '4k_botched_stay_1080p' ||
    s.video_tier === 'no_official_4k_stay_1080p' ||
    s.video_tier === '1080p_space_saver'
  ) {
    const b = videoTierBadge(s.video_tier, props.library);
    if (b) list.push(b);
  } else if (s.video_tier === '4k_reference') {
    const parts = ['4K Ref'];
    if (s.hdr_verdict === 'dv_reference') parts.push('DV');
    if (s.audio_verdict === 'atmos_reference') parts.push('Atmos');
    else if (s.audio_verdict === 'dtsx_reference') parts.push('DTS:X');
    list.push({
      label: parts.join(' · '),
      tone: 'emerald',
      title: 'Reference 4K transfer verdict',
    });
  } else if (s.video_tier === 'upscale_2k_di_great_hdr') {
    list.push({
      label: s.audio_verdict === 'atmos_reference' ? '2K DI · HDR · Atmos' : '2K DI · Great HDR',
      tone: 'sky',
    });
  } else if (s.hdr_verdict === 'dim_or_fake_hdr' || s.hdr_verdict === 'color_revision_warning') {
    const b = hdrBadge(s.hdr_verdict);
    if (b) list.push(b);
  } else if (s.video_tier === '4k_worth_it' && !s.recommended_edition) {
    const b = videoTierBadge(s.video_tier, props.library);
    if (b) list.push(b);
  }

  // Priority 2: Edition reference / owned-cut status (PP3: NEVER warn amber unless owned cut actually mismatches!)
  if (s.recommended_edition) {
    const state = ownedEditionState(
      s.recommended_edition,
      s.avoid_editions,
      props.library,
      props.runtimeMin,
    );
    if (state === 'matched') {
      list.push({
        label: `✓ ${s.recommended_edition}`,
        tone: 'emerald',
        title: `Your library file matches the recommended ${s.recommended_edition} cut`,
      });
    } else if (state === 'mismatch') {
      list.push({
        label: `Need ${s.recommended_edition}`,
        tone: 'amber',
        title: `Owned file does not match recommended ${s.recommended_edition} cut (Avoid: ${s.avoid_editions.join(', ')})`,
      });
    } else {
      list.push({
        label: `Cut: ${s.recommended_edition}`,
        tone: 'zinc',
        title:
          s.avoid_editions.length > 0
            ? `Recommended cut: ${s.recommended_edition} (Avoid: ${s.avoid_editions.join(', ')})`
            : `Recommended cut: ${s.recommended_edition}`,
      });
    }
  }

  // Priority 3: Standout audio/aspect/3D notes if room remains
  if (s.aspect_ratio_verdict === 'imax_switching') {
    const b = aspectBadge(s.aspect_ratio_verdict);
    if (b) list.push(b);
  }
  if (s.audio_verdict === 'original_mix_preferred' || s.audio_verdict === 'filtered_bass_warning') {
    const b = audioBadge(s.audio_verdict);
    if (b) list.push(b);
  }
  if (s.three_d_verdict === 'native_3d_reference' || s.three_d_verdict === 'fake_3d_skip') {
    const b = threeDBadge(s.three_d_verdict);
    if (b) list.push(b);
  }

  return list.slice(0, props.maxBadges);
});

const allDetailedBadges = computed<BadgeItem[]>(() => {
  const s = effective.value;
  if (!s) return [];
  const items: BadgeItem[] = [];
  const v = videoTierBadge(s.video_tier, props.library);
  if (v) items.push(v);
  const h = hdrBadge(s.hdr_verdict);
  if (h) items.push(h);
  const a = audioBadge(s.audio_verdict);
  if (a) items.push(a);
  const ar = aspectBadge(s.aspect_ratio_verdict);
  if (ar) items.push(ar);
  const td = threeDBadge(s.three_d_verdict);
  if (td) items.push(td);
  return items;
});

function toneClass(tone: BadgeItem['tone']): string {
  switch (tone) {
    case 'rose':
      return 'bg-rose-500/12 border-rose-500/30 text-rose-300';
    case 'emerald':
      return 'bg-emerald-500/12 border-emerald-500/30 text-emerald-300';
    case 'amber':
      return 'bg-amber-500/12 border-amber-500/30 text-amber-300';
    case 'sky':
      return 'bg-sky-500/12 border-sky-500/30 text-sky-300';
    case 'zinc':
      return 'bg-zinc-800/80 border-zinc-700/70 text-zinc-300';
  }
}
</script>

<template>
  <!-- Compact inline badges for rows & cards -->
  <span
    v-if="!detailed && compactBadges.length"
    :class="compactRootClass"
  >
    <span
      v-for="(badge, idx) in compactBadges"
      :key="`${badge.label}-${idx}`"
      :title="badge.title"
      class="inline-flex items-center px-1.5 py-0.5 rounded-md border text-[10px] font-medium leading-none whitespace-nowrap"
      :class="toneClass(badge.tone)"
    >
      {{ badge.label }}
    </span>
  </span>

  <!-- Detailed Transfer & Edition panel for MovieAccordion & MovieDetailModal -->
  <div
    v-else-if="detailed && guide"
    class="rounded-xl border border-zinc-800/80 bg-zinc-900/55 p-3 space-y-2.5 text-xs"
  >
    <div class="flex flex-wrap items-center justify-between gap-2">
      <div class="flex flex-wrap items-center gap-1.5">
        <span class="text-[10px] font-semibold uppercase tracking-wider text-zinc-500 mr-1">
          Transfer &amp; Edition
        </span>
        <span
          v-for="(badge, idx) in allDetailedBadges"
          :key="`${badge.label}-${idx}`"
          :title="badge.title"
          class="inline-flex items-center px-2 py-0.5 rounded-md border text-[10px] font-medium"
          :class="toneClass(badge.tone)"
        >
          {{ badge.label }}
        </span>
      </div>
      <div
        v-if="library && (library.quality_profile_name || library.file_edition || library.resolution)"
        class="flex flex-wrap items-center gap-1.5 text-[11px] text-zinc-400"
      >
        <span v-if="library.resolution" class="px-1.5 py-0.5 rounded bg-zinc-800/80 text-zinc-300 font-mono text-[10px]">
          {{ library.resolution }}
        </span>
        <span v-if="library.quality_profile_name" class="text-zinc-400">
          Profile: <span class="text-zinc-200">{{ library.quality_profile_name }}</span>
        </span>
        <span v-if="library.file_edition" class="text-zinc-400">
          · Cut: <span class="text-zinc-200">{{ library.file_edition }}</span>
        </span>
      </div>
    </div>

    <div
      v-if="guide.recommended_edition || guide.avoid_editions.length"
      class="flex flex-wrap items-center gap-2 text-[11px]"
    >
      <span
        v-if="guide.recommended_edition"
        class="inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-emerald-500/10 border border-emerald-500/25 text-emerald-300 font-medium"
      >
        Recommended Cut: {{ guide.recommended_edition }}
      </span>
      <span
        v-if="guide.avoid_editions.length"
        class="inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-rose-500/10 border border-rose-500/25 text-rose-300 font-medium"
      >
        Avoid: {{ guide.avoid_editions.join(', ') }}
      </span>
    </div>

    <p class="text-zinc-300 leading-relaxed">{{ guide.transfer_note }}</p>
    <p v-if="guide.edition_note" class="text-zinc-400 leading-relaxed">
      <span class="text-zinc-500 font-medium">Edition note:</span> {{ guide.edition_note }}
    </p>
    <p v-if="guide.aspect_note" class="text-zinc-400 leading-relaxed">
      <span class="text-zinc-500 font-medium">Aspect ratio:</span> {{ guide.aspect_note }}
    </p>

    <div v-if="guide.sources.length" class="flex flex-wrap items-center gap-1.5 pt-0.5">
      <span class="text-[10px] text-zinc-500">Sources:</span>
      <span
        v-for="src in guide.sources"
        :key="src"
        class="px-1.5 py-0.5 rounded bg-zinc-800/70 text-[10px] text-zinc-400"
      >
        {{ src }}
      </span>
    </div>
  </div>
</template>
