<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { nextTick, onUnmounted, ref, watch } from 'vue';

const props = withDefaults(
  defineProps<{
    open: boolean;
    title: string;
    subtitle?: string;
    maxWidthClass?: string;
    busy?: boolean;
  }>(),
  {
    subtitle: undefined,
    maxWidthClass: 'max-w-xl',
    busy: false,
  },
);

const emit = defineEmits<{
  close: [];
}>();

const dialogRef = ref<HTMLElement | null>(null);
const titleId = `cg-dialog-title-${Math.random().toString(36).slice(2, 9)}`;
let previouslyFocused: HTMLElement | null = null;

function getFocusable(): HTMLElement[] {
  const root = dialogRef.value;
  if (!root) return [];
  return Array.from(
    root.querySelectorAll<HTMLElement>(
      'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
    ),
  ).filter((el) => el.offsetParent !== null);
}

function handleKeydown(ev: KeyboardEvent) {
  if (!props.open) return;
  if (ev.key === 'Escape') {
    if (!props.busy) {
      ev.preventDefault();
      emit('close');
    }
    return;
  }
  if (ev.key === 'Tab') {
    const focusables = getFocusable();
    if (focusables.length === 0) return;
    const first = focusables[0];
    const last = focusables[focusables.length - 1];
    if (ev.shiftKey && document.activeElement === first) {
      ev.preventDefault();
      last.focus();
    } else if (!ev.shiftKey && document.activeElement === last) {
      ev.preventDefault();
      first.focus();
    }
  }
}

watch(
  () => props.open,
  async (isOpen) => {
    if (isOpen) {
      previouslyFocused = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      document.body.style.overflow = 'hidden';
      document.addEventListener('keydown', handleKeydown);
      await nextTick();
      const focusables = getFocusable();
      if (focusables.length > 0) focusables[0].focus();
      else dialogRef.value?.focus();
    } else {
      document.body.style.overflow = '';
      document.removeEventListener('keydown', handleKeydown);
      previouslyFocused?.focus();
      previouslyFocused = null;
    }
  },
  { immediate: true },
);

onUnmounted(() => {
  document.body.style.overflow = '';
  document.removeEventListener('keydown', handleKeydown);
});
</script>

<template>
  <Transition name="modal">
    <div
      v-if="open"
      class="fixed inset-0 z-50 flex items-center justify-center p-4 bg-black/75 backdrop-blur-md"
      role="dialog"
      aria-modal="true"
      :aria-labelledby="titleId"
      @click.self="!busy && emit('close')"
    >
      <div
        ref="dialogRef"
        tabindex="-1"
        :class="['w-full rounded-2xl border border-zinc-800 bg-zinc-950 shadow-2xl overflow-hidden flex flex-col max-h-[85vh]', maxWidthClass]"
      >
        <div class="px-5 py-4 border-b border-zinc-800/80 flex items-start justify-between gap-3">
          <div class="min-w-0">
            <h2 :id="titleId" class="text-sm font-semibold text-zinc-100">{{ title }}</h2>
            <p v-if="subtitle" class="text-xs text-zinc-400 mt-0.5">{{ subtitle }}</p>
          </div>
          <button
            type="button"
            aria-label="Close dialog"
            :disabled="busy"
            @click="emit('close')"
            class="h-7 w-7 shrink-0 inline-flex items-center justify-center rounded-full border border-zinc-800 text-zinc-400 hover:text-zinc-100 hover:bg-zinc-900 text-xs transition cursor-pointer disabled:opacity-40"
          >
            ✕
          </button>
        </div>

        <div class="p-5 overflow-y-auto flex-1">
          <slot />
        </div>

        <div
          v-if="$slots.footer"
          class="px-5 py-3.5 border-t border-zinc-800/80 bg-zinc-900/40 flex items-center justify-end gap-2"
        >
          <slot name="footer" />
        </div>
      </div>
    </div>
  </Transition>
</template>
