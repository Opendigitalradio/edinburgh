<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { storeToRefs } from 'pinia'
import { useEDIStore } from '@/stores/edi'

import { decodeSpiObject } from '../../../../../wasm/pkg'

import type * as Types from '@/types'

import Modal from '@/components/ui/Modal.vue'

const ediStore = useEDIStore()
const { ensemble, spiStatus, spiServiceInformation, spiProgrammeInformation, spiObjects } =
  storeToRefs(ediStore)

// bearer in the currently received ensemble
const isCurrentEnsemble = (b: Types.SpiBearer) =>
  b.kind === 'dab' &&
  b.eid === ensemble.value.eid &&
  (ensemble.value.ecc === undefined || b.ecc === ensemble.value.ecc)

const hex = (v: number, len: number) => v.toString(16).padStart(len, '0')

const formatBearer = (b: Types.SpiBearer) => {
  switch (b.kind) {
    case 'dab': {
      // bearerURI (TS 103 270): dab:<gcc>.<eid>.<sid>.<scids> - GCC: country id of the SId + ECC
      const long = b.sid > 0xffff
      const country = long ? (b.sid >>> 20) & 0x0f : b.sid >>> 12
      return `dab:${hex(country, 1)}${hex(b.ecc, 2)}.${hex(b.eid, 4)}.${hex(b.sid, long ? 8 : 4)}.${b.scids}`
    }
    case 'drm':
      return `drm:${hex(b.sid, 6)}`
    default:
      return b.url
  }
}

const formatTime = (t?: Types.SpiTime) =>
  t ? new Date(t.utc * 1000).toISOString().replace('T', ' ').slice(0, 16) + ' UTC' : '-'

const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? '' : 's'}`

const formatSize = (bytes: number) => `${(bytes / 1000).toFixed(1)} kB`

const progress = computed(() => {
  const s = spiStatus.value
  if (!s || !s.objects) return 0
  return Math.round((s.received / s.objects) * 100)
})

// carousel objects by ContentName - SI multimedia elements reference them by name
const objectsByName = computed(
  () => new Map([...spiObjects.value.values()].map((o) => [o.content_name ?? '', o])),
)

const serviceInformation = computed(() => [...spiServiceInformation.value.values()])

const services = computed(() =>
  serviceInformation.value
    .flatMap((si) => si.info.services)
    .map((svc, index) => {
      const dab = svc.bearers.find((b) => b.kind === 'dab')
      const name = svc.names.medium_name ?? svc.names.short_name ?? '-'
      return {
        key: `${index}-${name}`,
        name,
        bearers: svc.bearers.map((b) => ({ uri: formatBearer(b), current: isCurrentEnsemble(b) })),
        logo: dab?.kind === 'dab' ? ediStore.logoUrl(dab.ecc, dab.sid) : undefined,
        multimedia: svc.multimedia.map((mm) => ({
          ...mm,
          object: mm.url ? objectsByName.value.get(mm.url) : undefined,
        })),
        programmes: programmesFor(svc.bearers),
      }
    })
    .sort((a, b) => a.name.localeCompare(b.name)),
)

// declared logo size - fixed for the colour types (TS 102 818 clause 5.8)
const declaredSize = (mm: Types.SpiMultimedia) => {
  if (mm.width && mm.height) return `${mm.width}x${mm.height}`
  if (mm.kind === 'logo_colour_square') return '32x32'
  if (mm.kind === 'logo_colour_rectangle') return '112x32'
  return ''
}

const expanded = ref(new Set<string>())

// decoded image dimensions by TransportId
const dimensions = ref(new Map<number, string>())

const onImageLoad = (o: Types.SpiObject, e: Event) => {
  const img = e.target as HTMLImageElement
  dimensions.value.set(o.transport_id, `${img.naturalWidth}x${img.naturalHeight}`)
}

const toggleService = (key: string) => {
  if (!expanded.value.delete(key)) {
    expanded.value.add(key)
  }
}

const programmeInformation = computed(() => [...spiProgrammeInformation.value.values()])

// current time for highlighting the programme on air
const now = ref(Date.now() / 1000)
let clock: ReturnType<typeof setInterval> | undefined
onMounted(() => (clock = setInterval(() => (now.value = Date.now() / 1000), 30000)))
onUnmounted(() => clearInterval(clock))

const WEEKDAYS = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat']

// programmes of the schedules (PI) for a service - matched by ECC / SId of its DAB bearers
// against the ScopeID and the serviceScope elements of the schedule
const programmesFor = (bearers: Types.SpiBearer[]) => {
  const ids = new Set(bearers.flatMap((b) => (b.kind === 'dab' ? [`${b.ecc}:${b.sid}`] : [])))
  const matches = (b?: Types.SpiBearer) => b?.kind === 'dab' && ids.has(`${b.ecc}:${b.sid}`)

  const programmes = new Map<
    string,
    Types.SpiProgramme & { start: number; lto: number; duration: number }
  >()
  programmeInformation.value
    .filter((pi) => matches(pi.scope) || pi.info.scope_services.some(matches))
    .flatMap((pi) => pi.info.programmes)
    .forEach((p) =>
      p.locations.forEach((l) => {
        if (!l.time) return
        programmes.set(`${p.short_id}:${l.time.utc}`, {
          ...p,
          start: l.time.utc,
          lto: l.time.lto_minutes ?? 0,
          duration: l.duration ?? 0,
        })
      }),
    )

  return [...programmes.values()].sort((a, b) => a.start - b.start)
}

interface ScheduleItem {
  key: string
  time: string
  duration: string
  name: string
  description?: string
  current: boolean
}

const formatDuration = (seconds: number) => {
  const h = Math.floor(seconds / 3600)
  const m = Math.round((seconds % 3600) / 60)
  return h ? `${h}h${m ? ` ${m}m` : ''}` : `${m}m`
}

// programmes grouped by day, in the local time of the service (UTC + LTO)
const scheduleDays = (programmes: ReturnType<typeof programmesFor>) => {
  const days = new Map<string, { label: string; items: ScheduleItem[] }>()
  for (const p of programmes) {
    const local = new Date((p.start + p.lto * 60) * 1000)
    const date = local.toISOString().slice(0, 10)
    if (!days.has(date)) {
      days.set(date, { label: `${WEEKDAYS[local.getUTCDay()]} ${date}`, items: [] })
    }
    days.get(date)!.items.push({
      key: `${p.short_id}:${p.start}`,
      time: local.toISOString().slice(11, 16),
      duration: formatDuration(p.duration),
      name: p.names.long_name ?? p.names.medium_name ?? p.names.short_name ?? '-',
      description: p.short_description,
      current: p.start <= now.value && now.value < p.start + p.duration,
    })
  }
  return [...days.values()]
}

const formatLto = (minutes: number) => `UTC${minutes >= 0 ? '+' : '-'}${Math.abs(minutes) / 60}`

// declared MOT content type vs. detected content
const isValid = (o: Types.SpiObject) => {
  if (o.content_type.startsWith('2/')) return ['png', 'jpeg', 'gif'].includes(o.detected)
  if (o.content_type === '7/0') return o.detected === 'spi-service-information'
  if (o.content_type.startsWith('7/')) return o.detected === 'spi-epg'
  return true
}

const objects = computed(() =>
  [...spiObjects.value.values()]
    .map((o) => ({ ...o, valid: isValid(o) }))
    .sort((a, b) => (a.content_name ?? '').localeCompare(b.content_name ?? '')),
)

// object modal
const selected = ref<Types.SpiObject | null>(null)
const downloadUrl = ref<string | undefined>()

const openObject = (o: Types.SpiObject) => {
  selected.value = o
  if (o.body) {
    downloadUrl.value = URL.createObjectURL(new Blob([o.body]))
  }
}

const closeObject = () => {
  if (downloadUrl.value) URL.revokeObjectURL(downloadUrl.value)
  downloadUrl.value = undefined
  selected.value = null
}

const hexDump = (data: Uint8Array, max = 1024) => {
  const lines = []
  for (let i = 0; i < Math.min(data.length, max); i += 16) {
    const row = [...data.subarray(i, i + 16)]
    const bytes = row.map((b) => hex(b, 2)).join(' ')
    const ascii = row.map((b) => (b >= 0x20 && b < 0x7f ? String.fromCharCode(b) : '.')).join('')
    lines.push(`${hex(i, 6)}  ${bytes.padEnd(47)}  ${ascii}`)
  }
  if (data.length > max) lines.push(`… ${data.length - max} more bytes`)
  return lines.join('\n')
}

// textual representation of the selected object
const selectedText = computed(() => {
  const o = selected.value
  if (!o?.body || o.url) return null

  if (o.detected.startsWith('spi-')) {
    try {
      return JSON.stringify(decodeSpiObject(o.content_type, o.body), null, 2)
    } catch (e) {
      return `could not decode: ${e}\n\n${hexDump(o.body)}`
    }
  }
  if (o.detected === 'html/xml') {
    return new TextDecoder().decode(o.body)
  }
  return hexDump(o.body)
})
</script>

<template>
  <div class="spi">
    <div v-if="spiStatus" class="content">
      <section class="status">
        <span>SubCh {{ spiStatus.scid }} • address {{ spiStatus.address }}</span>
        <span class="progress">
          <span class="bar" :style="{ width: `${progress}%` }" />
        </span>
        <span>{{ spiStatus.received }}/{{ spiStatus.objects }} objects</span>
        <span :class="{ invalid: spiStatus.invalid > 0 }">{{ spiStatus.invalid }} invalid</span>
      </section>

      <section v-for="si in serviceInformation" :key="si.scope_id" class="section">
        <h3>
          Service Information {{ si.scope_id ?? '' }}
          <span class="meta">
            {{ si.info.ensemble?.names.medium_name ?? '' }} • v{{ si.info.version ?? '-' }} •
            {{ formatTime(si.info.creation_time) }}
          </span>
        </h3>
      </section>
      <section v-if="services.length" class="section">
        <div
          v-for="svc in services"
          :key="svc.key"
          class="service"
          :class="{ expanded: expanded.has(svc.key) }"
        >
          <div class="row" @click.prevent="toggleService(svc.key)">
            <span class="logo">
              <img v-if="svc.logo" :src="svc.logo" alt="" />
            </span>
            <span class="name">{{ svc.name }}</span>
            <span class="logos">{{ plural(svc.multimedia.length, 'logo') }}</span>
            <span v-if="expanded.has(svc.key)" class="icon icon--close">⌃</span>
            <span v-else class="icon icon--open">⌄</span>
            <span class="bearers">
              {{ plural(svc.bearers.length, 'bearer') }}
              <template v-if="svc.programmes.length">
                • {{ plural(svc.programmes.length, 'programme') }}
              </template>
            </span>
          </div>
          <div v-if="expanded.has(svc.key)" class="details">
            <div class="multimedia">
              <figure
                v-for="(mm, index) in svc.multimedia"
                :key="`${svc.key}-mm-${index}`"
                :class="{ clickable: mm.object }"
                @click="mm.object && openObject(mm.object)"
              >
                <div class="image">
                  <template v-if="mm.object?.url">
                    <img
                      :src="mm.object.url"
                      :alt="mm.url"
                      @load="(e: Event) => onImageLoad(mm.object!, e)"
                    />
                    <div class="info">
                      <span class="mimetype">image/{{ mm.object.detected }}</span>
                      <span>{{ dimensions.get(mm.object.transport_id) ?? '' }}</span>
                      <span>{{ formatSize(mm.object.size) }}</span>
                    </div>
                  </template>
                  <span v-else-if="mm.object" class="invalid">{{ mm.object.detected }}</span>
                  <span v-else>not received</span>
                </div>
                <figcaption>
                  <span class="kind">{{ mm.kind ?? '-' }}</span>
                  <span class="size">{{ declaredSize(mm) }}</span>
                  <span class="url">{{ mm.url }}</span>
                </figcaption>
              </figure>
            </div>
            <div class="bearers">
              <h4>Bearers</h4>
              <ul>
                <li
                  v-for="b in svc.bearers"
                  :key="`${svc.key}-${b.uri}`"
                  :class="{ current: b.current }"
                >
                  {{ b.uri }}
                </li>
              </ul>
            </div>
            <div v-if="svc.programmes.length" class="epg">
              <h4>
                Programme Information
                <span class="meta">local time, {{ formatLto(svc.programmes[0]!.lto) }}</span>
              </h4>
              <template
                v-for="day in scheduleDays(svc.programmes)"
                :key="`${svc.key}-${day.label}`"
              >
                <div class="day">{{ day.label }}</div>
                <div
                  v-for="p in day.items"
                  :key="`${svc.key}-${p.key}`"
                  class="programme"
                  :class="{ current: p.current }"
                >
                  <span class="time">{{ p.time }}</span>
                  <span class="duration">{{ p.duration }}</span>
                  <span class="title">
                    {{ p.name }}
                    <span v-if="p.description" class="description">– {{ p.description }}</span>
                  </span>
                </div>
              </template>
            </div>
          </div>
        </div>
      </section>

      <section v-if="programmeInformation.length" class="section">
        <h3>Programme Information</h3>
        <div v-for="(pi, index) in programmeInformation" :key="`spi-pi-${index}`" class="pi">
          <span>{{ pi.scope ? formatBearer(pi.scope) : '-' }}</span>
          <span>{{ formatTime(pi.info.scope_start) }} – {{ formatTime(pi.info.scope_end) }}</span>
          <span>{{ plural(pi.info.programmes.length, 'programme') }}</span>
        </div>
      </section>

      <section v-if="objects.length" class="section">
        <h3>Objects</h3>
        <div
          v-for="o in objects"
          :key="`spi-obj-${o.transport_id}`"
          class="object"
          :class="{ invalid: !o.valid }"
          @click.prevent="openObject(o)"
        >
          <span class="tid">{{ o.transport_id }}</span>
          <span class="name">{{ o.content_name ?? '-' }}</span>
          <span>{{ o.content_type }}</span>
          <span>{{ o.detected }}</span>
          <span class="size">{{ formatSize(o.size) }}</span>
        </div>
      </section>
    </div>
    <div v-else class="content content--skeleton">
      <span>no SPI service received</span>
    </div>

    <Modal
      v-if="selected"
      :title="selected.content_name ?? `TID ${selected.transport_id}`"
      @close="closeObject"
    >
      <div class="object-detail">
        <div class="meta">
          <span>TID {{ selected.transport_id }}</span>
          <span>{{ selected.content_type }}</span>
          <span :class="{ invalid: !isValid(selected) }">{{ selected.detected }}</span>
          <span>{{ formatSize(selected.size) }}</span>
          <a v-if="downloadUrl" :href="downloadUrl" :download="selected.content_name ?? 'object'">
            download
          </a>
        </div>
        <img v-if="selected.url" :src="selected.url" :alt="selected.content_name" class="image" />
        <pre v-else-if="selectedText" class="text">{{ selectedText }}</pre>
      </div>
    </Modal>
  </div>
</template>

<style lang="scss" scoped>
.spi {
  border-top: 1px solid hsl(var(--c-fg));
  font-family: var(--t-family-mono);
  font-size: var(--t-fs-s);
}

.invalid {
  color: hsl(var(--c-warning));
}

.icon {
  font-family: var(--t-family-mono);
  &--open {
    margin-top: -9px;
  }
  &--close {
    margin-top: 5px;
  }
}

.content {
  padding: 8px 0;
  max-height: 50vh;
  overflow-y: auto;

  > .status {
    display: grid;
    grid-template-columns: auto 1fr auto auto;
    align-items: center;
    gap: 12px;
    padding: 2px 8px 8px;

    > .progress {
      height: 6px;
      background: hsl(var(--c-fg) / 0.1);
      > .bar {
        display: block;
        height: 100%;
        background: hsl(var(--c-fg));
        transition: width 200ms ease-in-out;
      }
    }
  }

  > .section {
    padding-bottom: 8px;

    > h3 {
      font-size: inherit;
      font-weight: 600;
      padding: 2px 8px;
      margin: 0;

      > .meta {
        font-weight: normal;
        margin-left: 8px;
      }
    }

    > .service {
      &:nth-child(even) {
        background: hsl(var(--c-fg) / 0.03);
      }

      > .row {
        display: grid;
        grid-template-columns: 24px 1fr auto 16px;
        grid-template-areas:
          'logo name    logos icon'
          'logo bearers bearers bearers';
        column-gap: 8px;
        align-items: center;
        padding: 4px 8px;
        cursor: pointer;

        &:hover {
          background: hsl(var(--c-fg) / 0.05);
        }

        > .logo {
          grid-area: logo;
          > img {
            display: block;
            width: 24px;
            height: 24px;
            object-fit: contain;
          }
        }
        > .name {
          grid-area: name;
        }
        > .logos {
          grid-area: logos;
        }
        > .icon {
          grid-area: icon;
          text-align: center;
        }
        > .bearers {
          grid-area: bearers;
          opacity: 0.6;
          white-space: nowrap;
          overflow: hidden;
          text-overflow: ellipsis;
        }
      }

      > .details {
        padding: 8px 8px 12px 40px;

        > .epg {
          padding-top: 12px;

          > h4 {
            font-size: inherit;
            font-weight: 600;
            margin: 0 0 4px;

            > .meta {
              font-weight: normal;
              opacity: 0.6;
              margin-left: 8px;
            }
          }

          > .day {
            padding: 6px 0 2px;
            opacity: 0.6;
          }

          > .programme {
            display: grid;
            grid-template-columns: 48px 56px minmax(0, 1fr);
            gap: 8px;

            &.current {
              font-weight: 600;
            }

            > .duration {
              opacity: 0.6;
            }

            > .title {
              overflow: hidden;
              text-overflow: ellipsis;
              white-space: nowrap;

              > .description {
                opacity: 0.6;
              }
            }
          }
        }

        > .bearers {
          padding-top: 12px;

          > h4 {
            font-size: inherit;
            font-weight: 600;
            margin: 0 0 4px;
          }

          > ul {
            display: grid;
            grid-template-columns: repeat(4, minmax(0, 1fr));
            gap: 2px 12px;
            margin: 0;
            padding: 0;
            list-style: none;

            > li {
              opacity: 0.6;

              &.current {
                opacity: 1;
                font-weight: 600;
              }
            }
          }
        }
      }

      > .details > .multimedia {
        display: grid;
        grid-template-columns: repeat(4, minmax(0, 1fr));
        gap: 12px;

        > figure {
          margin: 0;
          min-width: 0;
          padding: 8px;
          border: 1px solid hsl(var(--c-fg) / 0.2);

          &.clickable {
            cursor: pointer;
          }

          > .image {
            display: flex;
            align-items: center;
            justify-content: center;
            height: 120px;
            background: hsl(var(--c-fg) / 0.05);
            position: relative;

            > img {
              max-width: 100%;
              max-height: 100%;
              object-fit: contain;
            }

            // same overlay as the SLS display in the service detail
            > .info {
              position: absolute;
              bottom: 2px;
              left: 2px;
              right: 2px;
              display: flex;
              justify-content: space-between;
              gap: 4px;
              padding: 2px 4px;
              color: hsl(var(--c-bg));
              background: hsl(var(--c-fg) / 75%);
              font-size: var(--t-fs-xs);
              white-space: nowrap;
              overflow: hidden;
              opacity: 0;
              transition: opacity 100ms ease-in-out;

              > .mimetype {
                text-transform: uppercase;
              }
            }

            &:hover > .info {
              opacity: 1;
            }
          }

          > figcaption {
            display: grid;
            grid-template-columns: minmax(0, 1fr) auto;
            column-gap: 8px;
            padding-top: 2px;

            > .kind {
              overflow: hidden;
              text-overflow: ellipsis;
              white-space: nowrap;
            }

            > .url {
              grid-column: 1 / -1;
              opacity: 0.6;
              overflow: hidden;
              text-overflow: ellipsis;
              white-space: nowrap;
            }
          }
        }
      }
    }

    > .pi {
      display: grid;
      grid-template-columns: 2fr 3fr 1fr;
      gap: 8px;
      padding: 2px 8px;
    }

    > .object {
      display: grid;
      grid-template-columns: 56px 3fr 40px 2fr 72px;
      gap: 8px;
      padding: 2px 8px;
      cursor: pointer;

      &:hover {
        background: hsl(var(--c-fg) / 0.05);
      }

      > .tid,
      > .size {
        text-align: end;
      }

      > .name {
        white-space: nowrap;
        overflow: hidden;
        text-overflow: ellipsis;
      }
    }
  }

  &--skeleton {
    padding: 8px;
  }
}

.object-detail {
  display: flex;
  flex-direction: column;
  gap: 8px;

  > .meta {
    display: flex;
    flex-wrap: wrap;
    gap: 16px;

    > a {
      margin-left: auto;
      text-decoration: underline;
    }
  }

  > .image {
    align-self: center;
    max-width: 100%;
    background: hsl(var(--c-fg) / 0.05);
  }

  > .text {
    margin: 0;
    padding: 8px;
    background: hsl(var(--c-fg) / 0.05);
    white-space: pre-wrap;
    word-break: break-all;
  }
}
</style>
