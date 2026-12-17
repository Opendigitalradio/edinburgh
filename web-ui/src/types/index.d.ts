export interface Ensemble {
  eid: number
  ecc?: number
  label?: string
  short_label?: string
  services: Service[]
  subchannels: Subchannel[]
  announcements?: Announcement[]
  ews?: Ews
  following?: Following
}

export interface Subchannel {
  id: number
  start: number
  size: number
  bitrate: number
  pl: string
}

export type Transport = 'stream_audio' | 'stream_data' | 'packet_data'

export interface ServiceComponent {
  scid: number
  transport?: Transport
  subchannel_id?: number
  language?: string
  user_apps?: string[] // or Types.UserApplication if enum-based
}

// programme type (FIG 0/17)
export interface ProgrammeType {
  code: number
  name?: string
  dynamic: boolean
}

// announcements that may interrupt a service (FIG 0/18)
export interface AnnouncementSupport {
  flags: number
  types: string[]
  clusters: number[]
}

// announcement going on (FIG 0/19)
export interface Announcement {
  cluster: number
  flags: number
  types: string[]
  subchannel_id: number
}

// service following: where else services can be received (FIG 0/6, 0/21, 0/24)
export interface Following {
  links: LinkageSet[]
  ensembles: ServiceEnsembles[]
  frequencies: FrequencyInfo[]
}

export type Bearer = 'dab' | 'fm_rds' | 'drm' | 'amss' | 'drm_or_amss'

export interface LinkageSet {
  lsn: number
  data: boolean
  hard: boolean
  international: boolean
  active: boolean
  dead: boolean
  services: { bearer: Bearer; id: number; ecc?: number; low_preference: boolean }[]
}

export interface ServiceEnsembles {
  sid: number
  data: boolean
  other: boolean
  eids: number[]
}

export interface FrequencyInfo {
  bearer: Bearer
  id: number
  other: boolean
  frequencies: { khz: number; adjacent?: boolean; continuity: boolean }[]
}

// emergency warning system (FIG 0/15), not set if the ensemble does not take part
export interface Ews {
  alerts: EwsAlert[]
}

export interface EwsAlert {
  ensemble_id?: number // if carried in another ensemble
  subchannel_id?: number
  phase: 'pre_trigger' | 'trigger' | 'sustain'
  start_second?: number
  stage?: string
  incident?: number
  area?: string[] // location codes: unknown if not set, entire ensemble if empty
}

export interface Service {
  sid: number
  label?: string
  short_label?: string
  pty?: ProgrammeType
  announcement_support?: AnnouncementSupport
  // subchannel?: Subchannel
  components: ServiceComponent[]
  audioFormat?: AudioFormat
  isPlaying: boolean
  dl?: DL
  sls?: SLS
  logo?: SpiLogo
  slsProgress?: SlsProgress
  padStats?: PadStats[]
}

// PAD encoding faults that make a receiver lose data
export interface PadFaults {
  length_mismatch: number
  missing_ci: number
  missing_dgli: number
  dl_crc: number
  mot_crc: number
}

// usage of a DAB+ sub-channel in bytes over duration_ms (about one per second)
export interface PadStats {
  scid: number
  duration_ms: number
  total: number
  audio: number
  framing: number
  pad_overhead: number
  dl: number
  mot: number
  other: number
  unused: number
  faults: PadFaults
  // reception time (ms since epoch), set in the store
  t: number
}

// reception progress of the next SLS image
export interface SlsProgress {
  scid: number
  transport_id: number
  content_name?: string
  received: number
  total: number
}

interface DlPlusTag {
  kind: string
  value: string
}

export interface DL {
  scid: number
  label?: string
  dl_plus?: DlPlusTag[]
}

export interface SLS {
  scid: number
  mimetype?: string
  data?: Byte[]
  md5?: string
  url?: string
  width?: number
  height?: number
  len?: number
  click_through_url?: string
  alternative_location_url?: string
}

export type SpiLogoKind =
  | 'logo_unrestricted'
  | 'logo_colour_square'
  | 'logo_colour_rectangle'
  | 'unknown'

export interface SpiLogo {
  sid: number
  ecc: number
  kind?: SpiLogoKind
  width?: number
  height?: number
  mimetype: string
  content_name: string
  md5: string
  data?: number[] | Uint8Array
  // object URL, created in the store
  url?: string
}

export interface SpiNames {
  short_name?: string
  medium_name?: string
  long_name?: string
}

export type SpiBearer =
  | { kind: 'dab'; ecc: number; eid: number; sid: number; scids: number }
  | { kind: 'drm'; sid: number }
  | { kind: 'url'; url: string }

export interface SpiTime {
  utc: number
  lto_minutes?: number
}

export interface SpiMultimedia {
  url?: string
  mimetype?: string
  kind?: SpiLogoKind
  width?: number
  height?: number
}

export interface SpiSiService {
  bearers: SpiBearer[]
  names: SpiNames
  short_description?: string
  multimedia: SpiMultimedia[]
}

export interface SpiServiceInformation {
  scid: number
  address: number
  scope_id?: string
  info: {
    version?: number
    creation_time?: SpiTime
    originator?: string
    service_provider?: string
    ensemble?: { ecc?: number; eid?: number; names: SpiNames }
    services: SpiSiService[]
  }
}

export interface SpiProgramme {
  short_id?: number
  names: SpiNames
  short_description?: string
  long_description?: string
  locations: { time?: SpiTime; duration?: number; bearers: SpiBearer[] }[]
  genres: string[]
}

export interface SpiProgrammeInformation {
  scid: number
  address: number
  scope?: SpiBearer
  info: {
    default_language?: string
    scope_start?: SpiTime
    scope_end?: SpiTime
    scope_services: SpiBearer[]
    programmes: SpiProgramme[]
  }
}

export interface SpiObject {
  scid: number
  address: number
  transport_id: number
  content_name?: string
  content_type: string
  size: number
  detected: string
  body?: Uint8Array
  // object URL for image objects, created in the store
  url?: string
}

export interface SpiCarouselStatus {
  scid: number
  address: number
  objects: number
  received: number
  invalid: number
}

export interface AACSegment {
  scid: number
  audio_format: AudioFormat
  frames: ArrayBuffer[]
}

export interface AudioFormat {
  sbr: boolean
  ps: boolean
  codec: string
  au_count: number
  samplerate: number
  bitrate: number
  channels: number
  asc: ArrayBuffer | Uint8Array
}

//
export interface Level {
  l: number
  r: number
}

//
export type PlayerState = 'stopped' | 'playing' | 'paused'

//
export interface Browser {
  isSupported: boolean
  os: string
  platform: string
  name: string
  version: string
  missing: Array<string>
}
