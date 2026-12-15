<script lang="ts" setup>
import { ref, onMounted, computed } from 'vue'
import { useStorage } from '@vueuse/core'
import { storeToRefs } from 'pinia'
import settings from '@/settings'
import { useReceiverStore } from '@/stores/receiver'

import HexValue from '@/components/ui/HexValue.vue'
import ReceiverDiscovery from '@/components/directory/ReceiverDiscovery.vue'

// "directory": JSON list of EDI endpoints, "receiver": air-receiver control API
type Source = 'directory' | 'receiver'
const source = useStorage<Source>('discovery:source', 'directory')

const receiverStore = useReceiverStore()
const { receivers, receiver } = storeToRefs(receiverStore)
const { setReceiver, forgetReceiver } = receiverStore

const directoryUrl = useStorage<string>(
  'discovery:directory-url',
  settings.ENSEMBLE_DIRECTORY_ENDPOINT,
)

defineEmits<{
  (event: 'select', payload: { host: string; port: number } | { url: string }): void
}>()

const setDirectoryUrl = async (url: string) => {
  directoryUrl.value = url
  await fetchDirectory()
}

const fetchDirectory = async () => {
  if (directoryUrl.value === '') {
    errors.value = []
    ensembleList.value = []
    return
  }
  try {
    errors.value = []
    const response = await fetch(directoryUrl.value)
    if (!response.ok) {
      throw new Error(`HTTP error! status: ${response.status}`)
    }
    const data = await response.json()
    ensembleList.value = data
  } catch (error) {
    errors.value.push(error instanceof Error ? error.message : String(error))
    ensembleList.value = []
  }
}

onMounted(async () => {
  if (source.value === 'directory') {
    await fetchDirectory()
  }
})

const setSource = async (value: Source) => {
  source.value = value
  if (value === 'directory') {
    await fetchDirectory()
  }
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
const errors = ref<any[]>([])
// eslint-disable-next-line @typescript-eslint/no-explicit-any
const ensembleList = ref<any[]>([])

const ensembleListSorted = computed(() => {
  return [...ensembleList.value].sort((a, b) => {
    const hostC = a.host.localeCompare(b.host)
    if (hostC !== 0) {
      return hostC
    }
    return a.label.localeCompare(b.label)
  })
})

const ensembles = computed(() => {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  return ensembleListSorted.value.map((ensemble: any) => {
    const cus = ensemble.subchannels.reduce((t: number, c: { size: number }) => t + c.size, 0)
    return {
      ...ensemble,
      cus,
      services: ensemble.services || [],
    }
  })
})
</script>

<template>
  <div class="settings">
    <span class="source">
      <button
        v-for="s in ['directory', 'receiver'] as const"
        :key="s"
        class="action"
        :class="{ 'action--active': source === s }"
        @click.prevent="setSource(s)"
      >
        {{ s }}
      </button>
    </span>
    <input
      v-if="source === 'directory'"
      type="text"
      placeholder="Discovery URL"
      :value="directoryUrl"
      @change="setDirectoryUrl(($event.target as HTMLInputElement)?.value ?? '')"
    />
    <template v-else>
      <input
        type="text"
        list="discovery-receivers"
        placeholder="Receiver URL, e.g. http://pi.local:9202"
        :value="receiver"
        @change="setReceiver(($event.target as HTMLInputElement)?.value ?? '')"
      />
      <datalist id="discovery-receivers">
        <option v-for="r in receivers" :key="r" :value="r" />
      </datalist>
      <button
        class="action"
        :disabled="!receiver"
        title="Forget this receiver"
        @click.prevent="forgetReceiver(receiver)"
      >
        ×
      </button>
    </template>
  </div>
  <ReceiverDiscovery v-if="source === 'receiver'" @select="$emit('select', $event)" />
  <template v-else>
    <div v-if="errors.length" class="errors">
      <div v-for="(error, index) in errors" :key="`err-${index}`">{{ error }}</div>
    </div>
    <div class="ensemble-table">
      <div v-if="ensembles.length" class="table">
        <div
          class="ensemble"
          v-for="(ensemble, index) in ensembles"
          :key="`table-ensemble-${index}`"
          @click.prevent="$emit('select', { host: ensemble.host, port: ensemble.port })"
        >
          <HexValue class="eid" :value="ensemble.eid" />
          <span class="label">{{ ensemble?.label ?? '-' }}</span>
          <span class="host">{{ ensemble.host }}:{{ ensemble.port }}</span>
          <span class="cus">
            <span>{{ ensemble.cus }} CUs</span>
          </span>
          <span class="services">
            <span>{{ (ensemble?.services ?? []).length }} SVCs</span>
          </span>
        </div>
      </div>
      <div v-else class="table table--skeleton">
        <div class="info">
          <span>no ensembles scanned</span>
        </div>
      </div>
    </div>
  </template>
</template>

<style lang="scss" scoped>
.settings {
  border-top: 1px solid hsl(var(--c-fg));
  font-size: var(--t-fs-s);
  padding: 4px 8px;
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 4px;
  > .source {
    display: flex;
    gap: 4px;
    margin-right: auto;
  }
  > input {
    background: hsl(var(--c-fg) / 0.05);
    min-width: 324px;
    padding: 2px 4px;
    font-family: var(--t-family-mono);
    &::placeholder {
      color: hsl(var(--c-fg) / 0.5);
    }
  }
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
  &--active {
    background: hsl(var(--c-fg));
    color: hsl(var(--c-bg));
    &:hover:not(:disabled) {
      background: hsl(var(--c-fg));
    }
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

  /* scrollbar */
  &::-webkit-scrollbar {
    width: 4px;
    background: hsl(var(--c-fg) / 0.1);
  }

  &::-webkit-scrollbar-thumb {
    background: hsl(var(--c-fg));
    border-radius: 0;
  }

  > .ensemble {
    display: grid;
    grid-template-columns: 80px 2fr 1fr 80px 80px;
    gap: 8px;
    padding: 2px 8px;

    &:hover {
      background: hsl(var(--c-fg) / 0.05);
    }

    > .eid {
      text-align: end;
    }

    > .cus {
      text-align: end;
    }

    > .services {
      text-align: end;
    }
  }
  &--skeleton {
    padding: 8px;
    > .info {
      .message {
        display: inline-flex;
        color: hsl(var(--c-fg));
        padding: 2px 4px;
        font-size: var(--t-fs-s);
      }
    }
  }
}
</style>
