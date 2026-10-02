<script setup lang="ts">
import { computed, ref } from 'vue'
import { useElementSize } from '@vueuse/core'

import type * as Types from '@/types'

const props = defineProps<{ samples: Types.PadStats[] }>()

// 2 minutes, one column per PadStats sample (8 superframes = 960 ms)
const SAMPLE_MS = 960
const BUCKETS = Math.ceil(120_000 / SAMPLE_MS)
const HEIGHT = 64

const SERIES = [
  { key: 'mot', label: 'MOT' },
  { key: 'dl', label: 'DL' },
  { key: 'other', label: 'Other' },
] as const

type SeriesKey = (typeof SERIES)[number]['key']

interface Bucket {
  index: number
  ageS: number
  ms: number
  kbps: Record<SeriesKey, number>
  pad: number
  audio: number
  total: number
}

// bytes over milliseconds -> kbit/s
const kbps = (bytes: number, ms: number) => (ms ? (bytes * 8) / ms : 0)

const toBucket = (index: number, ageS: number, samples: Types.PadStats[]): Bucket => {
  const ms = samples.reduce((n, s) => n + s.duration_ms, 0)
  const sum = (f: (s: Types.PadStats) => number) => samples.reduce((n, s) => n + f(s), 0)
  const mot = kbps(
    sum((s) => s.mot),
    ms,
  )
  const dl = kbps(
    sum((s) => s.dl),
    ms,
  )
  // other applications, contents indicators / F-PAD and unused X-PAD bytes
  const other = kbps(
    sum((s) => s.other + s.pad_overhead + s.unused),
    ms,
  )
  return {
    index,
    ageS,
    ms,
    kbps: { mot, dl, other },
    pad: mot + dl + other,
    audio: kbps(
      sum((s) => s.audio),
      ms,
    ),
    total: kbps(
      sum((s) => s.total),
      ms,
    ),
  }
}

// every sample is final when it arrives - columns never change, they only shift left
const buckets = computed(() => {
  const samples = props.samples.slice(-BUCKETS)
  if (!samples.length) return []
  const now = samples[samples.length - 1]!.t
  return samples.map((s, i) =>
    toBucket(BUCKETS - samples.length + i, Math.round((now - s.t) / 1000), [s]),
  )
})

// summary over the last minute - also the visible labels for the series colors
const summary = computed(() => {
  const recent = props.samples.slice(-60)
  if (!recent.length) return null
  const b = toBucket(0, 0, recent)
  return { ...b, share: b.total ? (b.pad / b.total) * 100 : 0 }
})

// y scale: fixed to the peak PAD rate seen in the history, rounded up to
// 1, 2, 4, 8, 16 ... kbit/s. it only changes when the peak crosses a step.
const yMax = computed(() => {
  const peak = Math.max(
    0,
    ...props.samples.map((s) =>
      kbps(s.mot + s.dl + s.other + s.pad_overhead + s.unused, s.duration_ms),
    ),
  )
  return Math.max(1, 2 ** Math.ceil(Math.log2(Math.max(peak, 1))))
})

const container = ref<HTMLElement | null>(null)
const { width } = useElementSize(container)
const columnWidth = computed(() => width.value / BUCKETS)

const bars = computed(() =>
  buckets.value.map((b) => {
    let y = HEIGHT
    // stacked bottom to top: other, dl, mot - the reverse of the legend / tooltip order,
    // which list the series as they appear from top to bottom
    const segments = [...SERIES]
      .reverse()
      .map((series) => {
        const h = (b.kbps[series.key] / yMax.value) * HEIGHT
        y -= h
        return { key: series.key, y, h }
      })
      .filter((s) => s.h > 0)
    return { bucket: b, x: b.index * columnWidth.value, segments }
  }),
)

// hover: the whole column is the hit target
const hovered = ref<Bucket | null>(null)
const tooltipX = ref(0)

const onPointerMove = (e: PointerEvent) => {
  const rect = (e.currentTarget as SVGElement).getBoundingClientRect()
  const index = Math.floor((e.clientX - rect.left) / columnWidth.value)
  hovered.value = buckets.value.find((b) => b.index === index) ?? null
  tooltipX.value = Math.min(e.clientX - rect.left, rect.width - 160)
}

const formatAge = (s: number) =>
  s === 0 ? 'now' : `-${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`
const format = (v: number) => v.toFixed(1)
</script>

<template>
  <div class="pad-chart">
    <div class="header">
      <span class="title">PAD</span>
      <span v-if="summary" class="summary">
        {{ format(summary.pad) }} kbit/s • {{ summary.share.toFixed(1) }} % of
        {{ Math.round(summary.total) }} kbit/s
      </span>
      <span class="legend">
        <span v-for="s in SERIES" :key="s.key" class="item">
          <span :class="['swatch', s.key]" />
          {{ s.label }}
          <strong v-if="summary">{{ format(summary.kbps[s.key]) }}</strong>
        </span>
      </span>
    </div>
    <div ref="container" class="plot">
      <span class="y-max">{{ yMax }} kbit/s</span>
      <svg
        :width="width"
        :height="HEIGHT"
        @pointermove="onPointerMove"
        @pointerleave="hovered = null"
      >
        <line class="baseline" x1="0" :x2="width" :y1="HEIGHT - 0.5" :y2="HEIGHT - 0.5" />
        <g v-for="bar in bars" :key="bar.bucket.index">
          <rect
            v-for="s in bar.segments"
            :key="s.key"
            :class="['segment', s.key, { hovered: hovered?.index === bar.bucket.index }]"
            :x="bar.x"
            :y="s.y"
            :width="columnWidth"
            :height="s.h"
          />
        </g>
      </svg>
      <div v-if="hovered" class="tooltip" :style="{ left: `${tooltipX}px` }">
        <div class="time">{{ formatAge(hovered.ageS) }} ({{ hovered.ms / 1000 }} s)</div>
        <div v-for="s in SERIES" :key="s.key" class="row">
          <strong>{{ format(hovered.kbps[s.key]) }}</strong>
          <span><span :class="['swatch', s.key]" /> {{ s.label }}</span>
        </div>
        <div class="row total">
          <strong>{{ format(hovered.pad) }}</strong>
          <span>PAD</span>
        </div>
        <div class="row">
          <strong>{{ format(hovered.audio) }}</strong>
          <span>Audio</span>
        </div>
      </div>
      <div class="x-axis">
        <span>-2:00</span>
        <span>now</span>
      </div>
    </div>
  </div>
</template>

<style lang="scss" scoped>
.pad-chart {
  // validated against the light / dark panel surface. other is a deliberately muted gray,
  // dl / mot (blue / green) are also told apart by the legend and the segment gaps
  --series-mot: rgba(0, 227, 114, 0.75);
  --series-dl: rgba(185, 42, 214, 0.75);
  --series-other: rgba(125, 130, 138, 0.75);

  font-family: var(--t-family-mono);
  font-size: var(--t-fs-s);

  > .header {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 4px 12px;
    margin-bottom: 4px;

    > .title {
      font-weight: 600;
    }

    > .legend {
      display: flex;
      gap: 12px;
      margin-left: auto;

      > .item {
        display: inline-flex;
        align-items: center;
        gap: 4px;
      }
    }
  }

  .swatch {
    display: inline-block;
    width: 8px;
    height: 8px;
    border-radius: 2px;

    &.mot {
      background: var(--series-mot);
    }
    &.dl {
      background: var(--series-dl);
    }
    &.other {
      background: var(--series-other);
    }
  }

  > .plot {
    position: relative;

    > .y-max {
      position: absolute;
      top: -2px;
      left: 0;
      font-size: var(--t-fs-xs);
      opacity: 0.6;
      pointer-events: none;
    }

    > svg {
      display: block;
      overflow: visible;

      .baseline {
        stroke: hsl(var(--c-fg) / 0.3);
      }

      .segment {
        // surface gap between bars and stacked segments
        stroke: hsl(var(--c-bg));
        stroke-width: 1px;

        &.mot {
          fill: var(--series-mot);
        }
        &.dl {
          fill: var(--series-dl);
        }
        &.other {
          fill: var(--series-other);
        }
        &.hovered {
          opacity: 0.75;
        }
      }
    }

    > .tooltip {
      position: absolute;
      top: 0;
      z-index: 10;
      min-width: 140px;
      padding: 4px 6px;
      pointer-events: none;
      color: hsl(var(--c-fg));
      background: hsl(var(--c-bg));
      border: 1px solid hsl(var(--c-fg) / 0.3);
      font-size: var(--t-fs-xs);

      > .time {
        opacity: 0.6;
        margin-bottom: 2px;
      }

      > .row {
        display: flex;
        gap: 8px;

        > strong {
          min-width: 32px;
          text-align: end;
        }

        &.total {
          border-top: 1px solid hsl(var(--c-fg) / 0.2);
          margin-top: 2px;
          padding-top: 2px;
        }
      }
    }

    > .x-axis {
      display: flex;
      justify-content: space-between;
      font-size: var(--t-fs-xs);
      opacity: 0.6;
    }
  }
}

:global([data-theme='dark']) .pad-chart {
  --series-mot: #199e70;
  --series-dl: #3987e5;
  --series-other: #6b7078;
}
</style>
