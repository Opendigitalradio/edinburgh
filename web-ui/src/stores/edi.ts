import { computed, shallowRef, ref, toRaw, watch } from 'vue'
import { useStorage } from '@vueuse/core'
import { useIDBKeyval } from '@vueuse/integrations/useIDBKeyval'
import { defineStore } from 'pinia'

import type * as Types from '@/types'

import { usePlayerStore } from './player'

// SLS cache
const keyFor = (sid: number) => `edi:sls:${sid}`

export function useSLSCache(sid: number) {
  const initial = shallowRef<Types.SLS | null>(null)

  const { data, isFinished, set } = useIDBKeyval<Types.SLS | null>(keyFor(sid), initial)

  const remove = async () => {
    await set(null)
  }

  return {
    data,
    set,
    isFinished,
    delete: remove,
  }
}

// SPI logo cache: one logo per service, keyed by `${ecc}:${sid}`
const logoKey = (ecc: number | undefined, sid: number) => `${ecc ?? '-'}:${sid}`

// prefer square logos that scale well in the UI
const logoRank = (logo: Types.SpiLogo) => {
  const square = logo.width !== undefined && logo.width === logo.height
  if (logo.kind === 'logo_unrestricted' && square) return 3 + (logo.width ?? 0) / 10000
  if (logo.kind === 'logo_colour_square') return 2
  return 1
}

// identity of an audio format (bitrate included)
export const audioFormatKey = (f: Types.AudioFormat) =>
  `${f.codec} ${f.samplerate} kHz ${f.channels} ch @ ${f.bitrate} [${new Uint8Array(f.asc).join(',')}]`

export const useEDIStore = defineStore('edi', () => {
  const playerStore = usePlayerStore()

  const connected = ref(false)

  // const ensemble = ref<Ensemble | null>(null)
  const ensemble = ref<Types.Ensemble>({
    eid: 0,
    services: [],
    subchannels: [],
  })

  const audioFormats = ref<Map<number, Types.AudioFormat>>(new Map())

  const dls = ref<Types.DL[]>([])
  const sls = ref<Types.SLS[]>([])
  // SLS images being received, by SubChId
  const slsProgress = ref<Map<number, Types.SlsProgress>>(new Map())
  // PAD / audio usage history (5 minutes) by SubChId
  // ~1 sample / 960 ms - a bit more than the 2 minute chart window
  const PAD_STATS_HISTORY = 130
  const padStats = ref<Map<number, Types.PadStats[]>>(new Map())

  const logos = ref<Map<string, Types.SpiLogo>>(new Map())

  // SPI carousel
  const spiStatus = ref<Types.SpiCarouselStatus | null>(null)
  const spiServiceInformation = ref<Map<string, Types.SpiServiceInformation>>(new Map())
  const spiProgrammeInformation = ref<Map<string, Types.SpiProgrammeInformation>>(new Map())
  const spiObjects = ref<Map<number, Types.SpiObject>>(new Map())
  const logoCache = useIDBKeyval<Record<string, Types.SpiLogo>>('edi:spi:logos', {})

  const selectedSid = ref(0)

  const services = computed(() => {
    if (!ensemble.value) return []

    return ensemble.value.services
      .filter((svc) => svc.label !== undefined)
      .flatMap((svc) =>
        svc.components
          // only audio services can be played
          .filter((comp) => (comp.transport ?? 'stream_audio') === 'stream_audio')
          .map((comp) => ({
            sid: svc.sid,
            scid: comp.scid,
            label: svc.label,
            short_label: svc.short_label,
            language: comp.language,
            user_apps: comp.user_apps ?? [],
            subchannel: ensemble.value.subchannels.find((sc) => sc.id === comp.subchannel_id),
            audioFormat: audioFormats.value.get(comp.scid),
            dl: dls.value.find((v) => v.scid === comp.scid),
            sls: sls.value.find((v) => v.scid === comp.scid),
            slsProgress: slsProgress.value.get(comp.scid),
            padStats: padStats.value.get(comp.scid),
            logo: logos.value.get(logoKey(ensemble.value.ecc, svc.sid)),
            isPlaying: svc.sid === selectedSid.value && playerStore.state === 'playing',
            // isPlaying: playerStore.state === 'playing',
          })),
      )
      .sort((a, b) => a.label!.localeCompare(b.label!))
  })

  const selectedService = computed(() => {
    return services.value.find((svc) => svc.sid === selectedSid.value)
  })

  const ediHost = useStorage('edi/host', 'edi-proxy-1.digris.net', localStorage, {
    listenToStorageChanges: false,
    serializer: {
      read: (v) => v,
      write: (v) => v,
    },
  })

  const ediPort = useStorage('edi/port', 8112, localStorage, {
    listenToStorageChanges: false,
    serializer: {
      read: (v: string) => Number(v),
      write: (v: number) => v.toString(),
    },
  })

  const reset = async () => {
    console.debug('STORE: reset')
    ensemble.value = {
      eid: 0,
      services: [],
      subchannels: [],
    }
    audioFormats.value.clear()
    dls.value = []
    sls.value = []
    slsProgress.value.clear()
    padStats.value.clear()
    selectedSid.value = 0
    spiStatus.value = null
    spiServiceInformation.value.clear()
    spiProgrammeInformation.value.clear()
    spiObjects.value.forEach((o) => o.url && URL.revokeObjectURL(o.url))
    spiObjects.value.clear()
  }

  const selectService = async (sid: number) => {
    console.debug('STORE: selectService', sid)
    selectedSid.value = sid
  }

  const updateEnsemble = async (val: Types.Ensemble) => {
    console.debug('STORE: updateEnsemble', val)

    // another ensemble on the same stream (e.g. a retuned receiver): start over
    const previousEid = ensemble.value.eid
    if (previousEid && val.eid && previousEid !== val.eid) {
      console.info('STORE: EId changed', previousEid.toString(16), '->', val.eid.toString(16))
      await reset()
    }

    ensemble.value = val

    // drop data of sub-channels that left the ensemble
    const subchannels = new Set(val.services.flatMap((svc) => svc.components.map((c) => c.scid)))
    const stale = (scid: number) => !subchannels.has(scid)

    ;[...audioFormats.value.keys()].filter(stale).forEach((scid) => audioFormats.value.delete(scid))
    ;[...slsProgress.value.keys()].filter(stale).forEach((scid) => slsProgress.value.delete(scid))
    ;[...padStats.value.keys()].filter(stale).forEach((scid) => padStats.value.delete(scid))
    if (dls.value.some((v) => stale(v.scid))) {
      dls.value = dls.value.filter((v) => !stale(v.scid))
    }
    if (sls.value.some((v) => stale(v.scid))) {
      sls.value.filter((v) => stale(v.scid) && v.url).forEach((v) => URL.revokeObjectURL(v.url!))
      sls.value = sls.value.filter((v) => !stale(v.scid))
    }

    // the selected service left the ensemble: playback stops
    if (selectedSid.value && !val.services.some((svc) => svc.sid === selectedSid.value)) {
      console.info('STORE: selected service removed', selectedSid.value)
      selectedSid.value = 0
    }

    // read SLS cache NOTE: not working... SIDs are messed up i think..
    /*
    ensemble.value.services.filter((svc) => svc.sid !== undefined).forEach((svc) => {
      const { data, isFinished } = useSLSCache(svc.sid!)
      watch(isFinished, () => {
        if (isFinished.value && data.value) {
          updateSLS(data.value)
        }
      }, { immediate: true })
    })
    */
  }

  const setAudioFormat = async (scid: number, val?: Types.AudioFormat | null) => {
    // console.debug('STORE: setAudioFormat', scid, val)
    if (!val) return
    // the encoder configuration can change: only update on a change, as this runs for every segment
    const current = audioFormats.value.get(scid)
    if (!current || audioFormatKey(current) !== audioFormatKey(val)) {
      audioFormats.value.set(scid, val)
    }
  }

  const updateDL = async (val: Types.DL) => {
    const index = dls.value.findIndex((v) => v.scid === val.scid)
    if (-1 !== index) {
      dls.value[index] = val
    } else {
      dls.value.push(val)
    }
  }

  // oxlint-disable-next-line @typescript-eslint/no-unused-vars
  const saveSLS = async (val: Types.SLS) => {
    const svc = services.value.find((s) => s.scid === val.scid)
    if (!svc) {
      console.debug('SLS: service not found', val.scid)
      return
    }
    const { set } = useSLSCache(svc.sid)
    await set(val)
  }

  const updatePadStats = async (val: Types.PadStats) => {
    const history = padStats.value.get(val.scid) ?? []
    history.push({ ...val, t: Date.now() })
    if (history.length > PAD_STATS_HISTORY) history.shift()
    padStats.value.set(val.scid, history)
  }

  const updateSlsProgress = async (val: Types.SlsProgress) => {
    slsProgress.value.set(val.scid, val)
  }

  const updateSLS = async (val: Types.SLS) => {
    // the image is complete
    slsProgress.value.delete(val.scid)

    const index = sls.value.findIndex((v) => v.scid === val.scid)

    // revoke old object URL if it exists
    if (-1 !== index && sls.value[index].url) {
      URL.revokeObjectURL(sls.value[index].url!)
    }

    // create a Blob URL
    if (val.data && val.mimetype) {
      const blob = new Blob([new Uint8Array(val.data)], { type: val.mimetype })
      const url = URL.createObjectURL(blob)

      // get image dimensions (check if this has any implications as we need to load/decode the image here)
      const getImageSize = (url: string): Promise<{ width: number; height: number }> =>
        new Promise((resolve) => {
          const img = new window.Image()
          // oxlint-disable-next-line prefer-add-event-listener
          img.onload = () => {
            resolve({ width: img.naturalWidth, height: img.naturalHeight })
          }
          img.src = url
        })

      const { width, height } = await getImageSize(url)

      // oxlint-disable-next-line @typescript-eslint/no-unused-vars
      const { data, ...rest } = val
      val = { ...rest, url, width, height }
    }

    if (-1 !== index) {
      sls.value[index] = val
    } else {
      sls.value.push(val)
    }
  }

  const setLogo = (logo: Types.SpiLogo) => {
    const key = logoKey(logo.ecc, logo.sid)
    const current = logos.value.get(key)

    if (current && (current.md5 === logo.md5 || logoRank(logo) < logoRank(current))) {
      return false
    }

    if (current?.url) {
      URL.revokeObjectURL(current.url)
    }

    const data = new Uint8Array(logo.data ?? [])
    const url = URL.createObjectURL(new Blob([data], { type: logo.mimetype }))
    logos.value.set(key, { ...logo, data, url })
    return true
  }

  const updateLogo = async (logo: Types.SpiLogo) => {
    if (!setLogo(logo)) return

    const key = logoKey(logo.ecc, logo.sid)

    // IndexedDB cannot store reactive proxies: build the cache entry from raw objects
    // oxlint-disable-next-line @typescript-eslint/no-unused-vars
    const { url, ...cached } = toRaw(logos.value).get(key)!
    logoCache.data.value = { ...toRaw(logoCache.data.value), [key]: cached }
  }

  const logoUrl = (ecc: number | undefined, sid: number) => logos.value.get(logoKey(ecc, sid))?.url

  const updateSpiStatus = async (val: Types.SpiCarouselStatus) => {
    spiStatus.value = val
  }

  const updateSpiServiceInformation = async (val: Types.SpiServiceInformation) => {
    spiServiceInformation.value.set(val.scope_id ?? '-', val)
  }

  const updateSpiProgrammeInformation = async (val: Types.SpiProgrammeInformation) => {
    const scope = val.scope?.kind === 'dab' ? `${val.scope.ecc}.${val.scope.sid}` : '-'
    spiProgrammeInformation.value.set(`${scope}:${val.info.scope_start?.utc ?? '-'}`, val)
  }

  const updateSpiObject = async (val: Types.SpiObject) => {
    const current = spiObjects.value.get(val.transport_id)
    if (current?.url) {
      URL.revokeObjectURL(current.url)
    }

    const isImage = ['png', 'jpeg', 'gif'].includes(val.detected)
    const url =
      isImage && val.body
        ? URL.createObjectURL(new Blob([val.body], { type: `image/${val.detected}` }))
        : undefined

    spiObjects.value.set(val.transport_id, { ...val, url })
  }

  // show cached logos until the carousel has been received
  watch(
    logoCache.isFinished,
    (finished) => {
      if (!finished) return
      Object.values(logoCache.data.value ?? {}).forEach((logo) => setLogo(logo))
    },
    { immediate: true },
  )

  return {
    // state
    connected,
    ensemble,
    services,
    selectedService,
    selectedSid,
    audioFormats,
    spiStatus,
    spiServiceInformation,
    spiProgrammeInformation,
    spiObjects,
    logoUrl,
    // settings
    ediHost,
    ediPort,
    // methods
    reset,
    selectService,
    // state updates
    updateEnsemble,
    setAudioFormat,
    updateDL,
    updateSLS,
    updateLogo,
    updateSlsProgress,
    updatePadStats,
    updateSpiStatus,
    updateSpiServiceInformation,
    updateSpiProgrammeInformation,
    updateSpiObject,
  }
})
