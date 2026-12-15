<script lang="ts" setup>
import { ref, computed, watch, onMounted, onUnmounted } from 'vue'
import { storeToRefs } from 'pinia'
import { useReceiverStore, BAND_III_CHANNELS } from '@/stores/receiver'

import HexValue from '@/components/ui/HexValue.vue'

const emit = defineEmits<{
  (event: 'select', payload: { url: string }): void
}>()

const receiverStore = useReceiverStore()
const { receiver, status, error, busy, scanning, wsUrl } = storeToRefs(receiverStore)
const { startPolling, stopPolling, scan, tune } = receiverStore

onMounted(startPolling)
onUnmounted(stopPolling)

const manualChannel = ref(status.value?.selected_channel ?? '12C')
watch(
  () => status.value?.selected_channel,
  (channel) => {
    if (channel) manualChannel.value = channel
  },
)

const select = async (channel: string) => {
  try {
    await tune(channel)
  } catch {
    // error is shown by the store
    return
  }
  emit('select', { url: wsUrl.value })
}

const startScan = async () => {
  try {
    await scan()
  } catch {
    // error is shown by the store
  }
}

const mhz = (hz: number) => (hz / 1e6).toFixed(3)

const ensembles = computed(() =>
  [...(status.value?.scan.ensembles ?? [])].sort((a, b) => a.frequency_hz - b.frequency_hz),
)

const scanProgress = computed(() => {
  const scan = status.value?.scan
  if (!scan?.total_blocks) return 0
  return (100 * scan.completed_blocks) / scan.total_blocks
})

const errors = computed(() =>
  [error.value, status.value?.last_error].filter((e): e is string => !!e),
)
</script>

<template>
  <div v-if="receiver && status" class="status">
    <span class="state" :class="`state--${status.state}`">{{ status.state }}</span>
    <span class="channel">
      {{ status.channel }} · {{ mhz(status.frequency_hz) }} MHz
      <template v-if="status.channel !== status.selected_channel">
        (back to {{ status.selected_channel }})
      </template>
    </span>
    <span class="controls">
      <select v-model="manualChannel" :disabled="busy">
        <option v-for="c in BAND_III_CHANNELS" :key="c" :value="c">{{ c }}</option>
      </select>
      <button class="action" :disabled="busy" @click.prevent="select(manualChannel)">Tune</button>
      <button class="action" :disabled="busy" @click.prevent="startScan">Scan</button>
    </span>
  </div>
  <div v-if="scanning && status" class="progress">
    <div class="bar" :style="{ width: `${scanProgress}%` }" />
    <span class="label">
      scanning {{ status.scan.current_channel ?? '…' }} ({{ status.scan.completed_blocks }}/{{
        status.scan.total_blocks
      }})
    </span>
  </div>
  <div v-if="errors.length" class="errors">
    <div v-for="(e, index) in errors" :key="`err-${index}`">{{ e }}</div>
  </div>
  <div class="ensemble-table">
    <div v-if="ensembles.length" class="table" :class="{ 'table--busy': busy }">
      <div
        class="ensemble"
        v-for="ensemble in ensembles"
        :key="`receiver-ensemble-${ensemble.channel}`"
        :class="{ 'ensemble--current': ensemble.channel === status?.selected_channel }"
        @click.prevent="!busy && select(ensemble.channel)"
      >
        <HexValue class="eid" :value="ensemble.ensemble_id" />
        <span class="label">{{ ensemble.label ?? '-' }}</span>
        <span class="channel">{{ ensemble.channel }}</span>
        <span class="frequency">{{ mhz(ensemble.frequency_hz) }} MHz</span>
        <span class="crc">{{ ensemble.fic_crc_percent.toFixed(0) }}% CRC</span>
      </div>
    </div>
    <div v-else class="table table--skeleton">
      <div class="info">
        <span v-if="!receiver">no receiver selected</span>
        <span v-else-if="scanning">scanning…</span>
        <span v-else>no ensembles scanned</span>
      </div>
    </div>
  </div>
</template>

<style lang="scss" scoped>
.status {
  border-top: 1px solid hsl(var(--c-fg));
  font-size: var(--t-fs-s);
  padding: 4px 8px;
  display: flex;
  align-items: center;
  gap: 8px;
}
.action {
  font-family: var(--t-family-mono);
  font-size: var(--t-fs-s);
  padding: 2px 8px;
  background: hsl(var(--c-fg) / 0.05);
  cursor: pointer;
  &:hover:not(:disabled) {
    background: hsl(var(--c-fg) / 0.15);
  }
  &:disabled {
    opacity: 0.4;
    cursor: default;
  }
}
.status {
  font-family: var(--t-family-mono);
  > .state {
    padding: 0 4px;
    background: hsl(var(--c-fg) / 0.1);
    &--receiving {
      background: hsl(var(--c-cta));
      color: hsl(var(--c-cta-fg));
    }
    &--switching,
    &--scanning,
    &--starting {
      background: hsl(var(--c-mark));
      color: hsl(var(--c-mark-fg));
    }
    &--error {
      background: hsl(var(--c-error));
      color: hsl(var(--c-error-fg));
    }
  }
  > .channel {
    flex-grow: 1;
  }
  > .controls {
    display: flex;
    gap: 4px;
    > select {
      font-family: var(--t-family-mono);
      font-size: var(--t-fs-s);
      background: hsl(var(--c-fg) / 0.05);
      padding: 2px 4px;
    }
  }
}
.progress {
  position: relative;
  height: 20px;
  font-family: var(--t-family-mono);
  font-size: var(--t-fs-s);
  background: hsl(var(--c-fg) / 0.05);
  > .bar {
    position: absolute;
    inset: 0 auto 0 0;
    background: hsl(var(--c-mark));
    transition: width 0.5s;
  }
  > .label {
    position: relative;
    padding: 0 8px;
    line-height: 20px;
  }
}
.errors {
  font-size: var(--t-fs-s);
  background: hsl(var(--c-error));
  color: hsl(var(--c-error-fg));
  padding: 8px;
}
.ensemble-table {
  border-top: 1px solid hsl(var(--c-fg));
  font-family: var(--t-family-mono);
}
.table {
  font-size: var(--t-fs-s);
  padding: 8px;
  overflow-y: auto;
  max-height: 25vh;
  cursor: pointer;

  &::-webkit-scrollbar {
    width: 4px;
    background: hsl(var(--c-fg) / 0.1);
  }

  &::-webkit-scrollbar-thumb {
    background: hsl(var(--c-fg));
    border-radius: 0;
  }

  &--busy {
    cursor: default;
    opacity: 0.6;
  }

  > .ensemble {
    display: grid;
    grid-template-columns: 80px 2fr 48px 1fr 80px;
    gap: 8px;
    padding: 2px 8px;

    &:hover {
      background: hsl(var(--c-fg) / 0.05);
    }

    &--current {
      background: hsl(var(--c-fg) / 0.1);
    }

    > .eid,
    > .frequency,
    > .crc {
      text-align: end;
    }
  }
  &--skeleton {
    padding: 8px;
    cursor: default;
  }
}
</style>
