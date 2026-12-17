<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright (c) 2026 CineGraph contributors -->
<script setup lang="ts">
import { onMounted, onUnmounted, ref, watch } from 'vue';
import type { GenomeFeature } from '../api/client';

/**
 * Nature of Code–inspired interactive Taste Constellation:
 * - Ch. 1–2: Velocity, acceleration, gravitational attraction & pairwise repulsion
 * - Ch. 3: Hooke's Law spring-to-orbit anchoring & gentle harmonic breathing
 * - Ch. 5: Autonomous steering particles riding a smooth curl flow field toward strong taste attractors
 * Respects prefers-reduced-motion, devicePixelRatio retina scaling, and Light/Dark themes.
 */

const props = defineProps<{
  features: GenomeFeature[];
  libraryCount: number;
  selectedKey?: string | null;
}>();

const emit = defineEmits<{
  selectFeature: [featureKey: string];
}>();

const containerRef = ref<HTMLDivElement | null>(null);
const canvasRef = ref<HTMLCanvasElement | null>(null);
const hoveredFeature = ref<GenomeFeature | null>(null);

interface AttractorNode {
  feat: GenomeFeature;
  x: number;
  y: number;
  vx: number;
  vy: number;
  targetAngle: number;
  targetRadius: number;
  radius: number;
  phase: number;
  strengthNorm: number;
}

interface FlowParticle {
  x: number;
  y: number;
  vx: number;
  vy: number;
  life: number;
  maxLife: number;
  size: number;
  hue: 'amber' | 'emerald' | 'cyan' | 'neutral';
}

let rafId: number | null = null;
let resizeObserver: ResizeObserver | null = null;
let width = 640;
let height = 240;
let dpr = 1;
let nodes: AttractorNode[] = [];
let particles: FlowParticle[] = [];
let tick = 0;
let reducedMotion = false;

const pointer = { x: -9999, y: -9999, active: false };

function colorForType(type: string, isDark: boolean): string {
  switch (type.toLowerCase()) {
    case 'director':
      return isDark ? '#fbbf24' : '#b45309';
    case 'cinematographer':
      return isDark ? '#22d3ee' : '#0e7490';
    case 'composer':
      return isDark ? '#e879f9' : '#86198f';
    case 'genre':
      return isDark ? '#34d399' : '#047857';
    case 'keyword':
    case 'tag':
      return isDark ? '#818cf8' : '#4338ca';
    case 'country':
    case 'decade':
      return isDark ? '#38bdf8' : '#0284c7';
    default:
      return isDark ? '#d4d4dc' : '#3a3a3c';
  }
}

function isDarkTheme(): boolean {
  return document.documentElement.classList.contains('dark');
}

function hashSeed(str: string): number {
  let h = 2166136261;
  for (let i = 0; i < str.length; i++) {
    h ^= str.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return (h >>> 0) / 4294967295;
}

/** Smooth continuous 2D pseudo-Perlin curl angle for organic flow-field steering. */
function flowFieldAngle(x: number, y: number, t: number): number {
  const nx = x * 0.0042;
  const ny = y * 0.0042;
  const v =
    Math.sin(nx * 1.7 + t * 0.35) * Math.cos(ny * 1.4 - t * 0.25) +
    0.5 * Math.sin((nx + ny) * 2.1 - t * 0.45) +
    0.25 * Math.cos((nx - ny) * 3.0 + t * 0.2);
  return v * Math.PI * 1.6;
}

function rebuildNodes() {
  const top = props.features.slice(0, 12);
  const cx = width * 0.5;
  const cy = height * 0.5;
  const maxW = Math.max(0.01, ...top.map((f) => (f.muted ? 0 : f.effective_weight)));
  const existingByKey = new Map(nodes.map((n) => [n.feat.feature_key, n]));

  const minDim = Math.min(width * 0.42, height * 0.41);

  nodes = top.map((feat, idx) => {
    const strengthNorm = feat.muted ? 0.12 : Math.max(0.18, Math.min(1, feat.effective_weight / maxW));
    const goldenAngle = idx * 2.399963229728653 + 0.4;
    // Stronger signals orbit closer to the center core; muted ones drift to the outer ring
    const ringFactor = feat.muted ? 1.08 : 0.42 + (1 - strengthNorm) * 0.54;
    const targetRadius = Math.max(44, minDim * ringFactor);
    const prev = existingByKey.get(feat.feature_key);
    const radius = feat.muted ? 4.5 : 5.5 + strengthNorm * 6.5;

    const initX = cx + Math.cos(goldenAngle) * targetRadius * (width / Math.max(height, 1) > 2.2 ? 1.65 : 1.25);
    const initY = cy + Math.sin(goldenAngle) * targetRadius * 0.88;

    return {
      feat,
      x: prev ? prev.x : initX,
      y: prev ? prev.y : initY,
      vx: prev ? prev.vx : 0,
      vy: prev ? prev.vy : 0,
      targetAngle: goldenAngle,
      targetRadius,
      radius,
      phase: hashSeed(feat.feature_key) * Math.PI * 2,
      strengthNorm,
    };
  });
}

function spawnParticle(randomPos = false): FlowParticle {
  const hues: FlowParticle['hue'][] = ['amber', 'emerald', 'cyan', 'neutral'];
  const hue = hues[Math.floor(Math.random() * hues.length)];
  const x = randomPos ? Math.random() * width : Math.random() < 0.5 ? Math.random() * width : width * (0.2 + Math.random() * 0.6);
  const y = randomPos ? Math.random() * height : Math.random() * height;
  return {
    x,
    y,
    vx: (Math.random() - 0.5) * 0.4,
    vy: (Math.random() - 0.5) * 0.4,
    life: randomPos ? Math.random() * 200 : 0,
    maxLife: 180 + Math.random() * 180,
    size: 1.0 + Math.random() * 1.5,
    hue,
  };
}

function initParticles() {
  const count = Math.min(72, Math.max(36, Math.round((width * height) / 2600)));
  particles = Array.from({ length: count }, () => spawnParticle(true));
}

function resizeCanvas() {
  const container = containerRef.value;
  const canvas = canvasRef.value;
  if (!container || !canvas) return;
  const rect = container.getBoundingClientRect();
  width = Math.max(280, Math.floor(rect.width));
  height = Math.max(210, Math.floor(rect.height));
  dpr = Math.min(window.devicePixelRatio || 1, 2);
  canvas.width = Math.floor(width * dpr);
  canvas.height = Math.floor(height * dpr);
  canvas.style.width = `${width}px`;
  canvas.style.height = `${height}px`;
  rebuildNodes();
  if (particles.length === 0) initParticles();
  drawFrame(false);
}

function stepPhysics() {
  tick += 0.016;
  const cx = width * 0.5;
  const cy = height * 0.5;
  const aspectStretch = Math.min(1.9, Math.max(1.05, width / (height * 1.55)));

  // 1. Update attractor nodes with Hooke's Law spring-to-orbit + gentle pairwise repulsion
  for (let i = 0; i < nodes.length; i++) {
    const n = nodes[i];
    const orbitDrift = tick * (0.045 + n.strengthNorm * 0.03) * (i % 2 === 0 ? 1 : -1);
    const angle = n.targetAngle + orbitDrift;
    const tx = cx + Math.cos(angle) * n.targetRadius * aspectStretch;
    const ty = cy + Math.sin(angle) * n.targetRadius * 0.82;

    // Spring force toward orbital home
    const k = 0.022;
    let ax = (tx - n.x) * k;
    let ay = (ty - n.y) * k;

    // Pairwise soft repulsion so orbital nodes and labels never crowd
    for (let j = 0; j < nodes.length; j++) {
      if (i === j) continue;
      const m = nodes[j];
      const dx = n.x - m.x;
      const dy = n.y - m.y;
      const d2 = dx * dx + dy * dy + 1;
      const minSep = 96;
      if (d2 < minSep * minSep) {
        const d = Math.sqrt(d2);
        const push = ((minSep - d) / minSep) * 0.44;
        ax += (dx / d) * push;
        ay += (dy / d) * push;
      }
    }

    // Subtle pointer attraction when hovering near a node
    if (pointer.active) {
      const dx = pointer.x - n.x;
      const dy = pointer.y - n.y;
      const dist = Math.hypot(dx, dy);
      if (dist > 6 && dist < 110) {
        const pull = (1 - dist / 110) * 0.14;
        ax += (dx / dist) * pull;
        ay += (dy / dist) * pull;
      }
    }

    n.vx = (n.vx + ax) * 0.86;
    n.vy = (n.vy + ay) * 0.86;
    n.x = Math.max(46, Math.min(width - 46, n.x + n.vx));
    n.y = Math.max(24, Math.min(height - 24, n.y + n.vy));
  }

  // 2. Autonomous flow-field particles steered toward strong taste attractors
  for (let i = 0; i < particles.length; i++) {
    const p = particles[i];
    p.life += 1;
    if (p.life >= p.maxLife || p.x < -10 || p.x > width + 10 || p.y < -10 || p.y > height + 10) {
      particles[i] = spawnParticle(false);
      continue;
    }

    // Flow-field steering force
    const angle = flowFieldAngle(p.x, p.y, tick);
    let fx = Math.cos(angle) * 0.045;
    let fy = Math.sin(angle) * 0.045;

    // Gentle gravitational pull toward boosted / strong attractors
    for (let j = 0; j < Math.min(nodes.length, 6); j++) {
      const n = nodes[j];
      if (n.feat.muted) continue;
      const dx = n.x - p.x;
      const dy = n.y - p.y;
      const distSq = dx * dx + dy * dy;
      if (distSq > 144 && distSq < 18000) {
        const dist = Math.sqrt(distSq);
        const g = (0.045 * n.strengthNorm * Math.max(0.5, n.feat.multiplier)) / (dist * 0.14 + 1);
        fx += (dx / dist) * g;
        fy += (dy / dist) * g;
      }
    }

    // Interactive pointer ripple
    if (pointer.active) {
      const dx = pointer.x - p.x;
      const dy = pointer.y - p.y;
      const dist = Math.hypot(dx, dy);
      if (dist > 8 && dist < 95) {
        fx += (dx / dist) * 0.07;
        fy += (dy / dist) * 0.07;
      }
    }

    p.vx = (p.vx + fx) * 0.96;
    p.vy = (p.vy + fy) * 0.96;
    const speed = Math.hypot(p.vx, p.vy);
    const maxSpeed = 1.35;
    if (speed > maxSpeed) {
      p.vx = (p.vx / speed) * maxSpeed;
      p.vy = (p.vy / speed) * maxSpeed;
    }
    p.x += p.vx;
    p.y += p.vy;
  }
}

function drawFrame(advance: boolean) {
  const canvas = canvasRef.value;
  if (!canvas) return;
  const ctx = canvas.getContext('2d');
  if (!ctx) return;

  if (advance && !reducedMotion) {
    stepPhysics();
  }

  const dark = isDarkTheme();
  const cx = width * 0.5;
  const cy = height * 0.5;

  ctx.save();
  ctx.scale(dpr, dpr);
  ctx.clearRect(0, 0, width, height);

  // Subtle concentric gravity rings around center core
  ctx.strokeStyle = dark ? 'rgba(255, 255, 255, 0.045)' : 'rgba(15, 23, 42, 0.055)';
  ctx.lineWidth = 1;
  for (const r of [0.24, 0.42]) {
    ctx.beginPath();
    ctx.ellipse(cx, cy, Math.min(width * 0.44, height * r * 2.1), height * r, 0, 0, Math.PI * 2);
    ctx.stroke();
  }

  // Draw flow-field particles with soft fade-in/fade-out lifecycle
  for (const p of particles) {
    const progress = p.life / p.maxLife;
    const alpha = Math.sin(progress * Math.PI) * (dark ? 0.42 : 0.34);
    if (alpha <= 0.01) continue;
    ctx.fillStyle =
      p.hue === 'amber'
        ? dark
          ? `rgba(251, 191, 36, ${alpha})`
          : `rgba(180, 83, 9, ${alpha})`
        : p.hue === 'emerald'
          ? dark
            ? `rgba(52, 211, 153, ${alpha})`
            : `rgba(5, 150, 105, ${alpha})`
          : p.hue === 'cyan'
            ? dark
              ? `rgba(34, 211, 238, ${alpha})`
              : `rgba(14, 116, 144, ${alpha})`
            : dark
              ? `rgba(212, 212, 220, ${alpha * 0.7})`
              : `rgba(63, 63, 70, ${alpha * 0.6})`;
    ctx.beginPath();
    ctx.arc(p.x, p.y, p.size, 0, Math.PI * 2);
    ctx.fill();
  }

  // Synaptic spring links from center core to each active taste signal
  for (const n of nodes) {
    const isHover = hoveredFeature.value?.feature_key === n.feat.feature_key;
    const isSel = props.selectedKey === n.feat.feature_key;
    const baseAlpha = n.feat.muted ? 0.05 : 0.1 + n.strengthNorm * 0.18;
    const alpha = isHover || isSel ? 0.55 : baseAlpha;

    ctx.strokeStyle = isHover || isSel
      ? colorForType(n.feat.feature_type, dark)
      : dark
        ? `rgba(255, 255, 255, ${alpha})`
        : `rgba(15, 23, 42, ${alpha})`;
    ctx.lineWidth = isHover || isSel ? 1.4 : 0.85;
    ctx.beginPath();
    ctx.moveTo(cx, cy);
    ctx.lineTo(n.x, n.y);
    ctx.stroke();
  }

  // Central "Taste Core" glowing hub
  const corePulse = reducedMotion ? 0 : Math.sin(tick * 2.1) * 1.4;
  const grad = ctx.createRadialGradient(cx, cy, 2, cx, cy, 28 + corePulse);
  grad.addColorStop(0, dark ? 'rgba(251, 191, 36, 0.32)' : 'rgba(180, 83, 9, 0.22)');
  grad.addColorStop(1, 'rgba(251, 191, 36, 0)');
  ctx.fillStyle = grad;
  ctx.beginPath();
  ctx.arc(cx, cy, 28 + corePulse, 0, Math.PI * 2);
  ctx.fill();

  ctx.fillStyle = dark ? '#f5f5f7' : '#111113';
  ctx.beginPath();
  ctx.arc(cx, cy, 5.5, 0, Math.PI * 2);
  ctx.fill();

  // Draw Attractor Nodes first, then place non-overlapping labels cleanly
  ctx.font = '500 11px -apple-system, BlinkMacSystemFont, "SF Pro Text", "Inter", sans-serif';
  ctx.textBaseline = 'middle';

  const nodeRadii = new Map<string, number>();
  for (const n of nodes) {
    const isHover = hoveredFeature.value?.feature_key === n.feat.feature_key;
    const isSel = props.selectedKey === n.feat.feature_key;
    const col = colorForType(n.feat.feature_type, dark);
    const breathe = reducedMotion || n.feat.muted ? 0 : Math.sin(tick * 2.2 + n.phase) * 0.7;
    const r = n.radius + breathe + (isHover || isSel ? 2 : 0);
    nodeRadii.set(n.feat.feature_key, r);

    // Outer halo for boosted or hovered signals
    if (!n.feat.muted && (n.feat.multiplier > 1.05 || isHover || isSel)) {
      ctx.globalAlpha = isHover || isSel ? 0.3 : 0.18;
      ctx.fillStyle = col;
      ctx.beginPath();
      ctx.arc(n.x, n.y, r + 6, 0, Math.PI * 2);
      ctx.fill();
      ctx.globalAlpha = 1;
    }

    // Solid node dot
    ctx.globalAlpha = n.feat.muted ? 0.35 : 0.95;
    ctx.fillStyle = col;
    ctx.beginPath();
    ctx.arc(n.x, n.y, r, 0, Math.PI * 2);
    ctx.fill();
    ctx.globalAlpha = 1;
  }

  // Greedy 2D bounding-box collision avoidance for node labels
  interface Rect {
    x1: number;
    y1: number;
    x2: number;
    y2: number;
  }
  const placedRects: Rect[] = [{ x1: cx - 14, y1: cy - 14, x2: cx + 14, y2: cy + 14 }];
  const overlaps = (a: Rect) =>
    placedRects.some((b) => !(a.x2 < b.x1 || a.x1 > b.x2 || a.y2 < b.y1 || a.y1 > b.y2));

  // Prioritize hovered/selected first, then strongest active signals
  const orderedNodes = [...nodes].sort((a, b) => {
    const aFocus =
      hoveredFeature.value?.feature_key === a.feat.feature_key || props.selectedKey === a.feat.feature_key
        ? 1
        : 0;
    const bFocus =
      hoveredFeature.value?.feature_key === b.feat.feature_key || props.selectedKey === b.feat.feature_key
        ? 1
        : 0;
    if (aFocus !== bFocus) return bFocus - aFocus;
    return b.strengthNorm - a.strengthNorm;
  });

  for (const n of orderedNodes) {
    const isHover = hoveredFeature.value?.feature_key === n.feat.feature_key;
    const isSel = props.selectedKey === n.feat.feature_key;
    const isFocus = isHover || isSel;
    const r = nodeRadii.get(n.feat.feature_key) ?? n.radius;
    const labelText = n.feat.label.length > 18 ? `${n.feat.label.slice(0, 17)}…` : n.feat.label;
    const textW = ctx.measureText(labelText).width;
    const padX = 5;
    const boxH = 15;
    const preferLeft = n.x < cx;

    const candidates: Array<{ tx: number; ty: number; align: CanvasTextAlign; rect: Rect }> = [];
    const buildCand = (leftSide: boolean, dy: number) => {
      const tx = n.x + (leftSide ? -(r + 6) : r + 6);
      const ty = Math.max(12, Math.min(height - 12, n.y + dy));
      const x1 = leftSide ? tx - textW - padX : tx - padX;
      const x2 = leftSide ? tx + padX : tx + textW + padX;
      const y1 = ty - boxH * 0.5;
      const y2 = ty + boxH * 0.5;
      return {
        tx,
        ty,
        align: (leftSide ? 'right' : 'left') as CanvasTextAlign,
        rect: { x1, y1, x2, y2 },
      };
    };

    for (const dy of [0, -16, 16, -30, 30]) {
      candidates.push(buildCand(preferLeft, dy));
    }
    candidates.push(buildCand(!preferLeft, 0));

    let chosen = candidates.find(
      (c) => c.rect.x1 >= 4 && c.rect.x2 <= width - 4 && !overlaps(c.rect),
    );

    // Always draw focused (hovered/selected) label even if tight, with a crisp backdrop pill
    if (!chosen && isFocus) {
      chosen = candidates[0];
    }
    if (!chosen) continue;

    placedRects.push(chosen.rect);

    if (isFocus) {
      ctx.fillStyle = dark ? 'rgba(18, 18, 22, 0.88)' : 'rgba(255, 255, 255, 0.92)';
      ctx.beginPath();
      ctx.roundRect(
        chosen.rect.x1,
        chosen.rect.y1 - 1,
        chosen.rect.x2 - chosen.rect.x1,
        boxH + 2,
        6,
      );
      ctx.fill();
    }

    ctx.textAlign = chosen.align;
    ctx.fillStyle = n.feat.muted
      ? dark
        ? 'rgba(161, 161, 173, 0.45)'
        : 'rgba(99, 99, 102, 0.45)'
      : isFocus
        ? dark
          ? '#ffffff'
          : '#000000'
        : dark
          ? 'rgba(232, 232, 238, 0.86)'
          : 'rgba(24, 24, 27, 0.86)';
    ctx.fillText(labelText, chosen.tx, chosen.ty);
  }

  ctx.restore();
}

function loop() {
  if (document.visibilityState === 'visible') {
    drawFrame(true);
  }
  rafId = window.requestAnimationFrame(loop);
}

function updatePointer(e: MouseEvent) {
  const canvas = canvasRef.value;
  if (!canvas) return;
  const rect = canvas.getBoundingClientRect();
  pointer.x = e.clientX - rect.left;
  pointer.y = e.clientY - rect.top;
  pointer.active = true;

  let closest: AttractorNode | null = null;
  let bestDist = 26;
  for (const n of nodes) {
    const d = Math.hypot(pointer.x - n.x, pointer.y - n.y);
    if (d < bestDist) {
      bestDist = d;
      closest = n;
    }
  }
  hoveredFeature.value = closest ? closest.feat : null;
}

function clearPointer() {
  pointer.active = false;
  pointer.x = -9999;
  pointer.y = -9999;
  hoveredFeature.value = null;
}

function handleClick() {
  if (hoveredFeature.value) {
    emit('selectFeature', hoveredFeature.value.feature_key);
  }
}

watch(
  () => props.features,
  () => {
    rebuildNodes();
    if (reducedMotion) drawFrame(false);
  },
  { deep: true },
);

onMounted(() => {
  reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  resizeCanvas();
  if (containerRef.value) {
    resizeObserver = new ResizeObserver(() => resizeCanvas());
    resizeObserver.observe(containerRef.value);
  }
  if (!reducedMotion) {
    rafId = window.requestAnimationFrame(loop);
  }
});

onUnmounted(() => {
  if (rafId !== null) window.cancelAnimationFrame(rafId);
  resizeObserver?.disconnect();
});
</script>

<template>
  <section class="rounded-2xl cg-surface overflow-hidden relative">
    <div
      ref="containerRef"
      class="relative h-56 sm:h-64 w-full select-none"
      :class="hoveredFeature ? 'cursor-pointer' : 'cursor-default'"
    >
      <canvas
        ref="canvasRef"
        aria-label="Interactive Taste Constellation showing your strongest cinema signals"
        @mousemove="updatePointer"
        @mouseleave="clearPointer"
        @click="handleClick"
        class="block h-full w-full"
      />

      <!-- Quiet top-left label -->
      <div class="pointer-events-none absolute top-3.5 left-4 flex items-center gap-2 text-[11px] text-zinc-400">
        <span class="font-medium text-zinc-200">Taste Field</span>
        <span class="text-zinc-600">·</span>
        <span class="tabular-nums">{{ libraryCount.toLocaleString() }} films</span>
      </div>

      <!-- Hover inspector pill -->
      <div
        v-if="hoveredFeature"
        class="pointer-events-none absolute bottom-3 left-4 right-4 sm:right-auto inline-flex items-center gap-2 rounded-full border border-zinc-700/80 bg-zinc-900/90 backdrop-blur-md px-3 py-1 text-[11px] text-zinc-200 shadow-lg"
      >
        <span class="font-medium">{{ hoveredFeature.label }}</span>
        <span class="text-zinc-500">·</span>
        <span class="text-zinc-400 tabular-nums">
          {{ hoveredFeature.user_count }} {{ hoveredFeature.user_count === 1 ? 'film' : 'films' }}
        </span>
        <span class="text-zinc-500">·</span>
        <span class="text-amber-300 tabular-nums">
          {{ hoveredFeature.muted ? 'Muted' : `${hoveredFeature.multiplier.toFixed(1)}×` }}
        </span>
        <span class="hidden sm:inline text-zinc-500 ml-1">Click to highlight</span>
      </div>

      <!-- Quiet legend top-right -->
      <div class="pointer-events-none hidden sm:flex items-center gap-3 absolute top-3.5 right-4 text-[10px] text-zinc-500">
        <span class="inline-flex items-center gap-1"><span class="w-1.5 h-1.5 rounded-full bg-amber-400" />Director</span>
        <span class="inline-flex items-center gap-1"><span class="w-1.5 h-1.5 rounded-full bg-emerald-400" />Genre</span>
        <span class="inline-flex items-center gap-1"><span class="w-1.5 h-1.5 rounded-full bg-indigo-400" />Theme</span>
        <span class="inline-flex items-center gap-1"><span class="w-1.5 h-1.5 rounded-full bg-cyan-400" />Craft</span>
      </div>
    </div>
  </section>
</template>
