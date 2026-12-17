<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue';
import {
  deleteJellyfinCollection,
  fetchJellyfinCollections,
  syncJellyfinCollection,
  upsertJellyfinCollection,
  type JellyfinCollectionSyncRow,
} from '../api/client';

const props = defineProps<{
  sourceKind: 'saved_view' | 'canon' | 'following';
  sourceKey: string;
  collectionName: string;
}>();

const jellyfinConfigured = ref(false);
const rows = ref<JellyfinCollectionSyncRow[]>([]);
const busy = ref(false);
const statusText = ref<string | null>(null);

const currentRule = computed<JellyfinCollectionSyncRow | null>(
  () =>
    rows.value.find(
      (r) => r.source_kind === props.sourceKind && r.source_key === props.sourceKey,
    ) ?? null,
);

async function refresh() {
  try {
    const res = await fetchJellyfinCollections();
    jellyfinConfigured.value = res.jellyfin_configured;
    rows.value = res.items;
  } catch {
    // ignore transient load failures
  }
}

async function enableAndSync() {
  if (busy.value) return;
  busy.value = true;
  statusText.value = null;
  try {
    const saved = await upsertJellyfinCollection({
      source_kind: props.sourceKind,
      source_key: props.sourceKey,
      collection_name: props.collectionName,
      enabled: true,
      auto_sync: true,
    });
    const res = await syncJellyfinCollection(saved.id);
    statusText.value = res.synced
      ? `Synced ${res.item_count} in Jellyfin`
      : res.message;
    await refresh();
  } catch (err) {
    statusText.value = err instanceof Error ? err.message : String(err);
  } finally {
    busy.value = false;
    setTimeout(() => {
      statusText.value = null;
    }, 5000);
  }
}

async function disableSync() {
  if (!currentRule.value || busy.value) return;
  busy.value = true;
  try {
    await deleteJellyfinCollection(currentRule.value.id);
    statusText.value = 'Collection sync disabled';
    await refresh();
  } finally {
    busy.value = false;
    setTimeout(() => {
      statusText.value = null;
    }, 3500);
  }
}

watch(() => [props.sourceKind, props.sourceKey], () => {
  statusText.value = null;
});

onMounted(() => {
  void refresh();
});
</script>

<template>
  <div class="inline-flex flex-wrap items-center gap-1.5">
    <button
      type="button"
      :disabled="busy"
      :title="
        !jellyfinConfigured
          ? 'Configure Jellyfin in Settings to sync smart collections'
          : currentRule
            ? `Synced to Jellyfin collection '${currentRule.collection_name}' (${currentRule.last_item_count} items) — click to sync now`
            : `Create & auto-sync '${collectionName}' as a Jellyfin Collection`
      "
      @click="enableAndSync"
      class="h-8 px-3 inline-flex items-center gap-1.5 rounded-full text-xs font-medium border transition cursor-pointer disabled:opacity-45"
      :class="
        currentRule
          ? 'border-emerald-500/35 bg-emerald-500/12 text-emerald-300 hover:bg-emerald-500/20'
          : 'border-zinc-800 bg-zinc-900/90 text-zinc-300 hover:text-zinc-100 hover:bg-zinc-800'
      "
    >
      <span
        class="h-1.5 w-1.5 rounded-full"
        :class="currentRule ? 'bg-emerald-400' : 'bg-zinc-500'"
      />
      <span>
        {{
          busy
            ? 'Syncing…'
            : currentRule
              ? `Jellyfin Collection (${currentRule.last_item_count})`
              : 'Sync to Jellyfin'
        }}
      </span>
    </button>

    <button
      v-if="currentRule"
      type="button"
      :disabled="busy"
      title="Stop syncing this Jellyfin collection"
      @click="disableSync"
      class="h-8 px-2 rounded-full text-[11px] text-zinc-500 hover:text-rose-300 transition cursor-pointer"
    >
      ×
    </button>

    <span v-if="statusText" class="text-[11px] text-amber-300/90 max-w-xs truncate" :title="statusText">
      {{ statusText }}
    </span>
  </div>
</template>
