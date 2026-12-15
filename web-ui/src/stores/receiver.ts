import { ref, computed } from 'vue'
import { defineStore } from 'pinia'
import { useStorage, useIntervalFn } from '@vueuse/core'

// see air-receiver `--http-listen`: GET /status, PUT /channel, POST /scan, WS /edi

export type ReceiverPhase = 'starting' | 'receiving' | 'switching' | 'scanning' | 'error'
export type ScanState = 'not_started' | 'running' | 'complete' | 'failed'

export interface ReceiverEnsemble {
  channel: string
  frequency_hz: number
  ensemble_id: number
  label: string | null
  fic_crc_percent: number
}

export interface ReceiverStatus {
  state: ReceiverPhase
  channel: string
  selected_channel: string
  frequency_hz: number
  last_error: string | null
  scan: {
    state: ScanState
    current_channel: string | null
    completed_blocks: number
    total_blocks: number
    ensembles: ReceiverEnsemble[]
    error: string | null
  }
}

const POLL_INTERVAL_MS = 1000

// DAB Band III blocks: 5A … 12D, 13A … 13F
export const BAND_III_CHANNELS = [
  ...Array.from({ length: 8 }, (_, i) => ['A', 'B', 'C', 'D'].map((b) => `${i + 5}${b}`)).flat(),
  ...['A', 'B', 'C', 'D', 'E', 'F'].map((b) => `13${b}`),
]

// "pi.local:9202" -> "http://pi.local:9202"
export const normalizeReceiverUrl = (value: string): string => {
  const url = value.trim().replace(/\/+$/, '')
  if (url === '') return ''
  return /^https?:\/\//.test(url) ? url : `http://${url}`
}

export const receiverWsUrl = (base: string): string => `${base.replace(/^http/, 'ws')}/edi`

export const useReceiverStore = defineStore('receiver', () => {
  const receivers = useStorage<string[]>('discovery:receivers', [])
  const receiver = useStorage<string>('discovery:receiver', '')

  const status = ref<ReceiverStatus | null>(null)
  const error = ref<string | null>(null)

  const busy = computed(() => !!status.value && status.value.state !== 'receiving')
  const scanning = computed(() => status.value?.scan.state === 'running')

  const describeError = (e: unknown): string => {
    const message = e instanceof Error ? e.message : String(e)
    if (document.location.protocol === 'https:' && receiver.value.startsWith('http:')) {
      return `${message} (an https page cannot reach an http receiver)`
    }
    return message
  }

  const request = async (path: string, init?: RequestInit): Promise<Response> => {
    const response = await fetch(`${receiver.value}${path}`, init)
    if (!response.ok) {
      const body = await response.json().catch(() => null)
      throw new Error(body?.message ?? `HTTP error! status: ${response.status}`)
    }
    return response
  }

  let inFlight = false
  const fetchStatus = async () => {
    if (!receiver.value || inFlight) return
    inFlight = true
    const base = receiver.value
    try {
      const response = await request('/status')
      const data = (await response.json()) as ReceiverStatus
      // ignore answers for a receiver that was switched away from meanwhile
      if (base !== receiver.value) return
      status.value = data
      error.value = null
    } catch (e) {
      if (base !== receiver.value) return
      status.value = null
      error.value = describeError(e)
    } finally {
      inFlight = false
    }
  }

  const { pause, resume } = useIntervalFn(fetchStatus, POLL_INTERVAL_MS, { immediate: false })

  // reference counted, so several components can watch the receiver
  let watchers = 0
  const startPolling = () => {
    if (watchers++ === 0) {
      fetchStatus()
      resume()
    }
  }
  const stopPolling = () => {
    if (--watchers === 0) pause()
  }

  const setReceiver = async (value: string) => {
    const url = normalizeReceiverUrl(value)
    receiver.value = url
    status.value = null
    error.value = null
    if (url && !receivers.value.includes(url)) {
      receivers.value = [...receivers.value, url]
    }
    await fetchStatus()
  }

  const forgetReceiver = async (value: string) => {
    receivers.value = receivers.value.filter((r) => r !== value)
    if (receiver.value === value) {
      await setReceiver(receivers.value[0] ?? '')
    }
  }

  const command = async (path: string, init: RequestInit) => {
    try {
      error.value = null
      await request(path, init)
    } catch (e) {
      error.value = describeError(e)
      throw e
    } finally {
      await fetchStatus()
    }
  }

  const scan = () => command('/scan', { method: 'POST' })

  // resolves once the receiver accepted the switch (it may still be retuning)
  const tune = async (channel: string) => {
    if (status.value?.state === 'receiving' && status.value.selected_channel === channel) return
    await command('/channel', {
      method: 'PUT',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ channel }),
    })
  }

  const wsUrl = computed(() => (receiver.value ? receiverWsUrl(receiver.value) : ''))

  return {
    receivers,
    receiver,
    status,
    error,
    busy,
    scanning,
    wsUrl,
    setReceiver,
    forgetReceiver,
    startPolling,
    stopPolling,
    fetchStatus,
    scan,
    tune,
  }
})
