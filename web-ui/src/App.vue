<script setup lang="ts">
import type { Ref, ComputedRef } from 'vue'
import { ref, watch } from 'vue'
import { storeToRefs } from 'pinia'
import { useStorage } from '@vueuse/core'
import { useBrowser } from './composables/browser'
import settings from '@/settings'

// TODO: how to import cross-package?
import { EDI } from '../../wasm/pkg'

// import FAAD2Decoder from '@/decoder/faad2'
import FAAD2Decoder from '@ohrstrom/faad2-wasm/faad2_decoder.js'

import type * as Types from '@/types'

import { useEDIStore } from '@/stores/edi'
import { usePlayerStore } from '@/stores/player'

import Panel from '@/components/ui/Panel.vue'
import Connection from '@/components/edi/connection/Connection.vue'
import Ensemble from '@/components/edi/ensemble/Ensemble.vue'
import ServiceTable from '@/components/edi/ensemble/ServiceTable.vue'
import Spi from '@/components/edi/spi/Spi.vue'
import PadChart from '@/components/edi/service-detail/PadChart.vue'
import ServiceDetail from '@/components/edi/service-detail/Service.vue'
import ServiceList from '@/components/edi/service-list/Services.vue'

import Settings from '@/components/settings/Settings.vue'
import EnsembleDiscovery from '@/components/directory/EnsembleDiscovery.vue'
import BrowserSupport from '@/components/browser/BrowserSupport.vue'
import Footer from '@/components/footer/Footer.vue'

const { browser } = useBrowser()

const resample = async (
  buffer: Float32Array,
  sourceRate: number,
  targetRate: number,
): Promise<Float32Array> => {
  if (sourceRate === targetRate) {
    return buffer // no resampling needed
  }

  const numFrames = buffer.length

  // Calculate target length
  const targetLength = Math.ceil((numFrames * targetRate) / sourceRate)

  // Create OfflineAudioContext
  const offlineContext = new OfflineAudioContext({
    numberOfChannels: 1,
    length: targetLength,
    sampleRate: targetRate,
  })

  // Create buffer in source rate
  const audioBuffer = offlineContext.createBuffer(1, numFrames, sourceRate)
  audioBuffer.copyToChannel(buffer, 0)

  // Buffer source
  const sourceNode = offlineContext.createBufferSource()
  sourceNode.buffer = audioBuffer
  sourceNode.connect(offlineContext.destination)
  sourceNode.start()

  // Render
  const resampledBuffer = await offlineContext.startRendering()

  return resampledBuffer.getChannelData(0)
}

interface Analyser {
  l: AnalyserNode
  r: AnalyserNode
}

// what the decoder is configured from - a new bitrate alone needs no reconfiguration
const decoderConfigKey = (f?: Types.AudioFormat) =>
  f ? `${f.codec} ${f.samplerate} kHz [${new Uint8Array(f.asc).join(',')}]` : undefined

class EDInburgh {
  edi: EDI
  ws: WebSocket | null = null
  audioContext: AudioContext | null = null
  workletNode: AudioWorkletNode | null = null
  gainNode: GainNode | null = null
  gainFadeNode: GainNode | null = null
  decoder: FAAD2Decoder | AudioDecoder | null = null
  useFAAD2Decoder: boolean = true
  analyser: Analyser | null = null
  analyserReading = false
  lastDecoderRecovery = 0

  // faad decoder
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  faad: any = undefined

  decodeAudio: boolean = false
  volume: number = 0

  // Store methods
  updateEnsemble: typeof useEDIStore.prototype.updateEnsemble
  updateDL: typeof useEDIStore.prototype.updateDL
  updateSLS: typeof useEDIStore.prototype.updateSLS
  updateLogo: typeof useEDIStore.prototype.updateLogo
  updateSlsProgress: typeof useEDIStore.prototype.updateSlsProgress
  updatePadStats: typeof useEDIStore.prototype.updatePadStats
  updateSpiStatus: typeof useEDIStore.prototype.updateSpiStatus
  updateSpiServiceInformation: typeof useEDIStore.prototype.updateSpiServiceInformation
  updateSpiProgrammeInformation: typeof useEDIStore.prototype.updateSpiProgrammeInformation
  updateSpiObject: typeof useEDIStore.prototype.updateSpiObject
  selectService: typeof useEDIStore.prototype.selectService
  setAudioFormat: typeof useEDIStore.prototype.setAudioFormat
  setPlayerState: typeof usePlayerStore.prototype.setState

  // Reactive store state
  connected: Ref<boolean>
  selectedService: ComputedRef<Types.Service | undefined>
  playerVolume: ComputedRef<number>

  level: Ref<Types.Level>

  constructor({
    updateEnsemble,
    updateDL,
    updateSLS,
    updateLogo,
    updateSlsProgress,
    updatePadStats,
    updateSpiStatus,
    updateSpiServiceInformation,
    updateSpiProgrammeInformation,
    updateSpiObject,
    selectService,
    setAudioFormat,
    setPlayerState,
    //
    connected,
    selectedService,
    playerVolume,
  }: {
    updateEnsemble: typeof useEDIStore.prototype.updateEnsemble
    updateDL: typeof useEDIStore.prototype.updateDL
    updateSLS: typeof useEDIStore.prototype.updateSLS
    updateLogo: typeof useEDIStore.prototype.updateLogo
    updateSlsProgress: typeof useEDIStore.prototype.updateSlsProgress
    updatePadStats: typeof useEDIStore.prototype.updatePadStats
    updateSpiStatus: typeof useEDIStore.prototype.updateSpiStatus
    updateSpiServiceInformation: typeof useEDIStore.prototype.updateSpiServiceInformation
    updateSpiProgrammeInformation: typeof useEDIStore.prototype.updateSpiProgrammeInformation
    updateSpiObject: typeof useEDIStore.prototype.updateSpiObject
    selectService: typeof useEDIStore.prototype.selectService
    setAudioFormat: typeof useEDIStore.prototype.setAudioFormat
    setPlayerState: typeof usePlayerStore.prototype.setState
    //
    connected: Ref<boolean>
    selectedService: ComputedRef<Types.Service | undefined>
    playerVolume: ComputedRef<number>
  }) {
    console.log('EDInburgh:init')

    // pinia store mappings
    this.updateEnsemble = updateEnsemble
    this.updateDL = updateDL
    this.updateSLS = updateSLS
    this.updateLogo = updateLogo
    this.updateSlsProgress = updateSlsProgress
    this.updatePadStats = updatePadStats
    this.updateSpiStatus = updateSpiStatus
    this.updateSpiServiceInformation = updateSpiServiceInformation
    this.updateSpiProgrammeInformation = updateSpiProgrammeInformation
    this.updateSpiObject = updateSpiObject
    this.selectService = selectService
    this.setAudioFormat = setAudioFormat
    this.setPlayerState = setPlayerState
    //
    this.connected = connected
    this.selectedService = selectedService
    this.playerVolume = playerVolume

    this.level = ref<Types.Level>({
      l: 0,
      r: 0,
    })

    /******************************************************************
     EDI Events / Callbacks
     ******************************************************************/

    const edi = new EDI()

    edi.addEventListener('ensemble_updated', async (e: CustomEvent) => {
      await this.updateEnsemble(e.detail as Types.Ensemble)
    })

    edi.addEventListener('mot_image', async (e: CustomEvent) => {
      // console.debug('EDInburgh: mot_image', e.detail)
      await this.updateSLS(e.detail as Types.SLS)
    })

    edi.addEventListener('dl_object', async (e: CustomEvent) => {
      await this.updateDL(e.detail as Types.DL)
    })

    edi.addEventListener('pad_stats', async (e: CustomEvent) => {
      await this.updatePadStats(e.detail as Types.PadStats)
    })

    edi.addEventListener('mot_progress', async (e: CustomEvent) => {
      await this.updateSlsProgress(e.detail as Types.SlsProgress)
    })

    edi.addEventListener('spi_logo', async (e: CustomEvent) => {
      await this.updateLogo(e.detail as Types.SpiLogo)
    })

    edi.addEventListener('spi_status', async (e: CustomEvent) => {
      await this.updateSpiStatus(e.detail as Types.SpiCarouselStatus)
    })

    edi.addEventListener('spi_si', async (e: CustomEvent) => {
      await this.updateSpiServiceInformation(e.detail as Types.SpiServiceInformation)
    })

    edi.addEventListener('spi_pi', async (e: CustomEvent) => {
      await this.updateSpiProgrammeInformation(e.detail as Types.SpiProgrammeInformation)
    })

    edi.addEventListener('spi_object', async (e: CustomEvent) => {
      await this.updateSpiObject(e.detail as Types.SpiObject)
    })

    edi.addEventListener('aac_segment', async (e: CustomEvent) => {
      const aacSegment = e.detail as Types.AACSegment

      this.setAudioFormat(aacSegment.scid, aacSegment.audio_format)

      if (!this.decodeAudio) {
        return
      }

      const selected = this.selectedService.value
      if (!selected) {
        return
      }

      if (aacSegment.scid !== selected.scid) {
        return
      }

      aacSegment.frames.forEach((frame) => {
        this.processAACSegment(new Uint8Array(frame))
      })
    })

    this.edi = edi

    // Watch for selected service and audio format changes
    watch(
      [
        () => this.selectedService.value?.scid,
        () => decoderConfigKey(this.selectedService.value?.audioFormat),
      ],
      async ([newScid, newConfig], [oldScid, oldConfig] = []) => {
        if (newScid === undefined && oldScid !== undefined) {
          // the selected service left the ensemble
          await this.fadeOut(0.1)
          await this.stopService()
        } else if (newScid !== oldScid) {
          await this.resetAudioDecoder(this.selectedService.value?.audioFormat)
          await this.startAnalyser()
          await this.fadeIn(0.2)
        } else if (newConfig && newConfig !== oldConfig) {
          // encoder configuration changed (or the format was not known when selecting)
          console.info('EDInburgh: audio format changed', oldConfig, '->', newConfig)
          await this.resetAudioDecoder(this.selectedService.value!.audioFormat!)
          await this.fadeIn(0.2)
        }
        // this.decodeAudio = true
      },
      { immediate: true },
    )

    // Watch settings
    watch(
      () => this.playerVolume.value,
      async (val) => {
        this.volume = val
        if (this.gainNode) {
          this.gainNode.gain.value = val
        }
      },
      { immediate: true },
    )
  }

  private wsOnMessage = (event: MessageEvent) => {
    this.edi.feed(new Uint8Array(event.data))
  }

  private wsOnMClose = () => {
    console.info('WebSocket closed')
    this.connected.value = false
    this.ws = null
    this.wsReset()
  }

  private wsOnError = (e: Event) => {
    console.error('WebSocket error:', e)
  }

  private wsReset(): void {
    if (!this.ws) return
    this.ws.removeEventListener('message', this.wsOnMessage)
    this.ws.removeEventListener('close', this.wsOnMClose)
    this.ws.removeEventListener('error', this.wsOnError)
  }

  private getWsUri(host: string, port: number): string {
    const path = settings.FRAME_FORWARDER_ENDPOINT
    // in case of an absolute URL
    if (path.startsWith('ws://') || path.startsWith('wss://')) {
      return `${path}/${host}/${port}/`
    }

    // build ws url depending on protocol
    const isHttps = document.location.protocol === 'https:'
    return `${isHttps ? 'wss://' : 'ws://'}${document.location.host}${path}/${host}/${port}/`
  }

  // host/port go through the frame-forwarder, url connects directly (e.g. air-receiver /edi)
  async connect(conn: { host: string; port: number } | { url: string }): Promise<void> {
    const uri = 'url' in conn ? conn.url : this.getWsUri(conn.host, conn.port)

    console.log('EDInburgh:connect', uri)

    const ws = new WebSocket(uri)

    ws.binaryType = 'arraybuffer'

    ws.addEventListener('message', this.wsOnMessage)
    ws.addEventListener('close', this.wsOnMClose)
    ws.addEventListener('error', this.wsOnError)

    this.ws = ws
    this.connected.value = true

    if (!this.decoder) {
      await this.initializeAudioDecoder()
    }
  }

  async reset(): Promise<void> {
    console.log('EDInburgh:reset')

    if (this.ws) {
      this.wsReset()

      try {
        this.ws.close(1000, 'Client disconnecting')

        await new Promise<void>((resolve) => {
          this.ws!.addEventListener('close', () => resolve(), { once: true })
        })
      } catch (err) {
        console.warn('WebSocket close error:', err)
      }

      this.ws = null
    }

    await this.edi.reset()

    this.connected.value = false
  }

  async initializeAudioDecoder(): Promise<void> {
    console.log('EDInburgh: initializeAudioDecoder')

    if (this.decoder) {
      console.info('EDInburgh: decoder already initialized')
      return
    }

    const sampleRate = this.useFAAD2Decoder ? 48_000 : 24_000

    const audioContext = new AudioContext({
      latencyHint: 'balanced',
      sampleRate,
      // sampleRate: 48_000, // when using faad2 decoder
      // sampleRate: 24_000, // when using browser nadive decoder
    })

    await audioContext.audioWorklet.addModule('pcm-processor.js')

    const workletNode = new AudioWorkletNode(audioContext, 'pcm-processor', {
      outputChannelCount: [2],
    })

    // channel splitter
    const splitter = audioContext.createChannelSplitter(2)

    // L/R analysers
    const analyserL = audioContext.createAnalyser()
    const analyserR = audioContext.createAnalyser()

    analyserL.fftSize = 8192
    analyserR.fftSize = 8192

    // connect chain:
    // worklet → splitter
    // splitter → analyserL (channel 0), analyserR (channel 1)
    workletNode.connect(splitter)

    splitter.connect(analyserL, 0)
    splitter.connect(analyserR, 1)

    // user-controlled volume control
    const gainNode = audioContext.createGain()
    gainNode.gain.value = this.volume

    // Fade in/out control
    const gainFadeNode = audioContext.createGain()
    gainFadeNode.gain.setValueAtTime(0.0, audioContext.currentTime)

    workletNode.connect(gainNode)
    gainNode.connect(gainFadeNode)

    gainFadeNode.connect(audioContext.destination)

    const decoder = this.createDecoder()

    this.audioContext = audioContext
    this.workletNode = workletNode
    this.gainNode = gainNode
    this.gainFadeNode = gainFadeNode
    this.decoder = decoder
    this.analyser = {
      l: analyserL,
      r: analyserR,
    }
  }
  createDecoder(): FAAD2Decoder | AudioDecoder {
    const init = {
      output: (audioData: AudioData) => {
        this.playDecodedAudio(audioData)
      },
      error: (e: DOMException) => this.recoverDecoder(e),
    }
    return this.useFAAD2Decoder ? new FAAD2Decoder(init) : new AudioDecoder(init)
  }

  // decoder errors: reconfigure from the current audio format, at most every 2 seconds
  async recoverDecoder(err: unknown): Promise<void> {
    console.error('Decoder error:', err)

    const audioFormat = this.selectedService.value?.audioFormat
    if (!this.decodeAudio || !audioFormat || Date.now() - this.lastDecoderRecovery < 2000) {
      return
    }

    this.lastDecoderRecovery = Date.now()
    await this.resetAudioDecoder(audioFormat)
  }

  async resetAudioDecoder(audioFormat?: Types.AudioFormat): Promise<void> {
    console.log('EDInburgh: resetAudioDecoder', audioFormat)

    if (!this.decoder) {
      console.info('EDInburgh: decoder not initialized')
      return
    }

    if (!this.workletNode) {
      console.info('EDInburgh: worklet node not initialized')
      return
    }

    this.setPlayerState('stopped')

    // a WebCodecs decoder is closed after an error and cannot be reused
    if ('state' in this.decoder && this.decoder.state === 'closed') {
      this.decoder = this.createDecoder()
    }

    this.decoder.reset()

    const codec = 'mp4a.40.5'
    const asc = new Uint8Array(audioFormat?.asc ?? [])

    await this.decoder.configure({
      codec,
      sampleRate: 48_000,
      numberOfChannels: 2,
      description: asc.buffer,
    })

    /* oxlint-disable unicorn/require-post-message-target-origin */
    this.workletNode.port.postMessage({
      type: 'reset',
    })
    /* oxlint-enable unicorn/require-post-message-target-origin */

    // NOTE: is this a good idea?
    await new Promise<void>((resolve) => {
      // eslint-disable-next-line @typescript-eslint/no-unused-vars
      const timeout = setTimeout(() => {
        resolve()
      }, 10)
    })
  }

  async processAACSegment(aacSegment: Types.AACSegment): Promise<void> {
    if (!this.decoder) {
      console.info('decoder not initialized')
      return
    }

    if (!this.audioContext) {
      console.info('context not initialized')
      return
    }

    if (!this.decodeAudio) {
      console.info('decodeAudio disabled')
      return
    }

    const chunk = new EncodedAudioChunk({
      type: 'key',
      timestamp: this.audioContext.currentTime * 1e6,
      data: aacSegment.buffer,
    })

    try {
      await this.decoder.decode(chunk)
    } catch (err) {
      await this.recoverDecoder(err)
    }
  }

  async playDecodedAudio(audioData): Promise<void> {
    if (!this.workletNode) {
      console.info('worklet not initialized')
      return
    }

    // console.debug('EDInburgh: AD', audioData)

    const numChannels = audioData.numberOfChannels
    const numFrames = audioData.numberOfFrames

    const pcmData = [new Float32Array(numFrames), new Float32Array(numFrames)]

    for (let channel = 0; channel < numChannels; channel++) {
      audioData.copyTo(pcmData[channel], { planeIndex: channel })
      if (numChannels === 1) {
        // If mono, duplicate the channel to both L and R
        pcmData[1] = pcmData[0]
      }
    }

    const sampleRate = audioData.sampleRate
    // const sampleRate = 32_000

    if (sampleRate !== this.audioContext.sampleRate) {
      // console.warn('EDInburgh: sample rate mismatch', audioData.sampleRate, this.audioContext.sampleRate)

      pcmData[0] = await resample(pcmData[0], sampleRate, this.audioContext.sampleRate)

      pcmData[1] = await resample(pcmData[1], sampleRate, this.audioContext.sampleRate)
    }

    // console.debug("pcmData", pcmData)

    this.setPlayerState('playing')

    /* oxlint-disable unicorn/require-post-message-target-origin */
    this.workletNode.port.postMessage({
      type: 'audio',
      samples: pcmData,
    })
    /* oxlint-enable unicorn/require-post-message-target-origin */
  }

  async fadeTo(value: number = 1.0, time: number = 1.0): Promise<void> {
    if (!this.decoder || !this.gainFadeNode || !this.audioContext) {
      return
    }

    console.debug('EDInburgh: fade in', time)

    const startTime = this.audioContext.currentTime
    const endTime = startTime + time

    this.gainFadeNode.gain.cancelScheduledValues(startTime)
    this.gainFadeNode.gain.setValueAtTime(this.gainFadeNode.gain.value, startTime)
    this.gainFadeNode.gain.linearRampToValueAtTime(value, endTime)

    // Wait until the fade completes using wall clock
    const now = this.audioContext.currentTime
    const remaining = Math.max(0, endTime - now)
    await new Promise<void>((resolve) => {
      setTimeout(resolve, remaining * 1000)
    })
  }

  async fadeIn(time: number = 0.5): Promise<void> {
    return await this.fadeTo(1.0, time)
  }

  async fadeOut(time: number = 0.5): Promise<void> {
    return await this.fadeTo(0.0, time)
  }

  async playService(sid: number): Promise<void> {
    console.debug('EDInburgh: play service', sid)

    if (this.decodeAudio && sid === this.selectedService.value?.sid) {
      console.info('EDInburgh: already playing service', sid)
      return
    }

    if (this.decodeAudio) {
      await this.fadeOut(0.1)
    }
    this.selectService(sid)
    this.decodeAudio = true
  }

  async stopService(): Promise<void> {
    console.debug('EDInburgh: stop service')
    this.decodeAudio = false
    this.setPlayerState('stopped')
  }

  async startAnalyser(): Promise<void> {
    if (!this.analyser) {
      console.info('analyser not initialized')
      return
    }

    if (this.analyserReading) {
      console.info('analyser already reading')
      return
    }

    this.analyserReading = true
    this.analyserLoop()
  }

  analyserLoop = () => {
    if (!this.analyser || !this.analyserReading) {
      return
    }

    const { l, r } = this.analyser

    const bufferL = new Float32Array(l.fftSize)
    const bufferR = new Float32Array(r.fftSize)

    l.getFloatTimeDomainData(bufferL)
    r.getFloatTimeDomainData(bufferR)

    const rmsLength = 2048 // You can adjust this value

    const sliceL = bufferL.slice(bufferL.length - rmsLength)
    const sliceR = bufferR.slice(bufferR.length - rmsLength)

    const rmsL = Math.hypot(...sliceL) / Math.sqrt(rmsLength)
    const rmsR = Math.hypot(...sliceR) / Math.sqrt(rmsLength)

    this.level.value = {
      l: rmsL,
      r: rmsR,
    }

    requestAnimationFrame(this.analyserLoop)
  }
}

const ediStore = useEDIStore()

const playerStore = usePlayerStore()

const {
  updateEnsemble,
  updateDL,
  updateSLS,
  updateLogo,
  updateSlsProgress,
  updatePadStats,
  updateSpiStatus,
  updateSpiServiceInformation,
  updateSpiProgrammeInformation,
  updateSpiObject,
  selectService,
  setAudioFormat,
  reset: resetStore,
} = ediStore

const { setState: setPlayerState } = playerStore

const { connected, selectedService } = storeToRefs(ediStore)

const { volume: playerVolume } = storeToRefs(playerStore)

const edinburgh = new EDInburgh({
  updateEnsemble,
  updateDL,
  updateSLS,
  updateLogo,
  updateSlsProgress,
  updatePadStats,
  updateSpiStatus,
  updateSpiServiceInformation,
  updateSpiProgrammeInformation,
  updateSpiObject,
  selectService,
  setAudioFormat,
  setPlayerState,
  //
  connected,
  selectedService,
  playerVolume,
})

/*
const connect = async (conn: { host: string, port: number }) => {
  await edinburgh.connect(conn)
}
*/

const connect = edinburgh.connect.bind(edinburgh)

// const reset = edinburgh.reset.bind(edinburgh)

const reset = async () => {
  await edinburgh.reset()
  await resetStore()
}

const { ediHost, ediPort } = storeToRefs(useEDIStore())

const selectEnsemble = async (conn: { host: string; port: number } | { url: string }) => {
  await edinburgh.reset()
  await resetStore()
  if ('host' in conn) {
    ediHost.value = conn.host
    ediPort.value = conn.port
  }
  await connect(conn)
}

// ui states - maybe place somewhere else ;)

// const { system, store } = useColorMode()

// const colorMode = computed(() => store.value === 'auto' ? system.value : store.value)

const serviceTableExpanded = useStorage('edi/ensemble/service-table/expanded', false)
const spiExpanded = useStorage('edi/ensemble/spi/expanded', false)
const padExpanded = useStorage('edi/service/pad/expanded', false)
const ensembleDiscoveryExpanded = useStorage('edi/ensemble/ensemble-discovery/expanded', false)

const toggleServiceTable = () => {
  spiExpanded.value = false
  ensembleDiscoveryExpanded.value = false
  serviceTableExpanded.value = !serviceTableExpanded.value
}
const toggleSpi = () => {
  serviceTableExpanded.value = false
  ensembleDiscoveryExpanded.value = false
  spiExpanded.value = !spiExpanded.value
}
const toggleEnsembleDiscovery = () => {
  serviceTableExpanded.value = false
  spiExpanded.value = false
  ensembleDiscoveryExpanded.value = !ensembleDiscoveryExpanded.value
}
</script>

<template>
  <main>
    <Panel v-if="!browser.isSupported" class="browser-support" variant="warning">
      <BrowserSupport :browser="browser" />
    </Panel>
    <Panel class="header">
      <template #header>
        <Settings />
      </template>
      <Ensemble />
      <div>
        <Connection @connect="connect" @reset="reset" />
      </div>
      <template #sub-navigation>
        <div class="sub-navigation">
          <div @click.prevent="toggleServiceTable()" class="toggle">
            <span class="label">Service Table</span>
            <span v-if="serviceTableExpanded" class="icon icon--close">⌃</span>
            <span v-else class="icon icon--open">⌄</span>
          </div>
          <div @click.prevent="toggleSpi()" class="toggle">
            <span class="label">SPI</span>
            <span v-if="spiExpanded" class="icon icon--close">⌃</span>
            <span v-else class="icon icon--open">⌄</span>
          </div>
          <div @click.prevent="toggleEnsembleDiscovery()" class="toggle toggle--right">
            <span class="label">Ensemble Discovery</span>
            <span v-if="ensembleDiscoveryExpanded" class="icon icon--close">⌃</span>
            <span v-else class="icon icon--open">⌄</span>
          </div>
        </div>
      </template>
      <template #sub-content>
        <ServiceTable v-if="serviceTableExpanded" @select="(sid) => edinburgh.playService(sid)" />
        <Spi v-if="spiExpanded" />
        <EnsembleDiscovery v-if="ensembleDiscoveryExpanded" @select="selectEnsemble" />
      </template>
    </Panel>

    <Panel class="service-detail">
      <ServiceDetail :level="edinburgh.level.value" />
      <template #sub-navigation>
        <div class="sub-navigation">
          <div @click.prevent="padExpanded = !padExpanded" class="toggle">
            <span class="label">PAD</span>
            <span v-if="padExpanded" class="icon icon--close">⌃</span>
            <span v-else class="icon icon--open">⌄</span>
          </div>
        </div>
      </template>
      <template #sub-content>
        <div v-if="padExpanded" class="pad-panel">
          <PadChart v-if="selectedService?.padStats?.length" :samples="selectedService.padStats" />
          <span v-else class="message">no PAD statistics received</span>
        </div>
      </template>
    </Panel>

    <Panel class="service-list">
      <ServiceList
        @play="(sid) => edinburgh.playService(sid)"
        @select="(sid) => edinburgh.playService(sid)"
        @stop="() => edinburgh.stopService()"
      />
    </Panel>

    <Panel class="footer" variant="transparent">
      <Footer />
    </Panel>
  </main>
</template>

<style lang="scss" scoped>
main {
  width: 100%;
  height: 100vh;
  max-width: calc(1024px + 2rem);
  padding-left: 1rem;
  padding-right: 1rem;
  margin-inline: auto;
  display: flex;
  flex-direction: column;

  > .browser-support {
    margin-top: 20px;
  }

  > .header {
    display: grid;
    grid-template-columns: 1fr 324px;
    gap: 12px;

    margin-top: 20px;
    margin-bottom: 20px;
    padding: 8px;
    padding-bottom: 0;

    .settings {
      margin-top: -8px;
      border-bottom: 1px solid hsl(var(--c-fg));
    }
  }

  .sub-navigation {
    display: flex;
    gap: 48px;
    padding: 0 8px;
    border-top: 1px solid hsl(var(--c-fg));
    .toggle {
      display: flex;
      align-items: center;
      gap: 4px;
      height: 24px;
      cursor: pointer;

      &--right {
        margin-left: auto;
      }

      > .label {
        font-family: var(--t-family-mono);
        font-size: var(--t-fs-s);
      }

      > .icon {
        font-family: var(--t-family-mono);
        &--open {
          margin-top: -9px;
        }
        &--close {
          margin-top: 5px;
        }
      }
    }
  }

  .service-detail {
    margin-bottom: 20px;
    padding: 8px;
    padding-bottom: 0;

    .sub-navigation {
      margin-top: 8px;
    }

    .pad-panel {
      border-top: 1px solid hsl(var(--c-fg));
      padding: 8px;

      > .message {
        font-family: var(--t-family-mono);
        font-size: var(--t-fs-s);
      }
    }
  }

  .service-list {
    flex-grow: 1;
    overflow-y: auto;
    margin-bottom: 16px;

    /* scrollbar */
    &::-webkit-scrollbar {
      width: 4px;
      background: hsl(var(--c-fg) / 0.5);
    }

    &::-webkit-scrollbar-thumb {
      background: hsl(var(--c-fg));
      border-radius: 0;
    }
  }

  > .footer {
    margin-bottom: 0.5rem;
  }
}

button {
  margin: 5px;
  padding: 8px 12px;
  cursor: pointer;
}
</style>
