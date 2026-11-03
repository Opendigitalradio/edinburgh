# RTL-SDR to EDI receiver: research and live trial

Status: implementation prototype and live receive verified, 2026-11-03. The RTL-SDR-only `eti-cmdline` build received 12C and emitted ETI for all 17 services. Rust bridge parsing of captured ETI and AF framing checks pass. The Rust EDI/TCP bridge has been decoded end to end by DABlin; the vendored native decoder now shuts down cleanly after live capture.

## Goal and boundary

Add a standalone receiver that tunes one DAB block with one RTL-SDR and serves
EDI Application Frames over TCP. The existing CLI, ensemble directory, and
frame forwarder already connect to an EDI TCP endpoint. The shared decoder
consumes `deti` (FIC) and `est<n>` (MSC subchannel) tags, so the new receiver
should supply a complete ensemble rather than one selected audio service.

Chosen directory: `air-receiver/`. Package and binary name:
`edinburgh-air-receiver`, matching the existing tool names.

```text
RTL-SDR -> DAB demodulator -> ETI(NI) frames -> Rust ETI-to-EDI bridge -> EDI/TCP
                                                                    |
                                              existing EDInburgh consumers
```

Initial scope: one RTL-SDR, one DAB Mode I block, one EDI/TCP listener with
multiple clients. Tune frequency and manual gain should be configurable. The
demodulator should be a child process with ETI on stdout and diagnostics on
stderr. Keep its executable path configurable so another ETI producer can be
substituted. Vendoring and adapting the demodulator source is acceptable;
the macOS build issues below are portability tasks, not rejection criteria.

## Source selection

Prefer projects in the [OpenDigitalRadio organization](https://github.com/orgs/Opendigitalradio/repositories).

| Tool | Role and assessment |
| --- | --- |
| [OpenDigitalRadio/dabtools](https://github.com/Opendigitalradio/dabtools) `dab2eti` | Direct fit on paper: RTL-SDR input and ETI(NI) on stdout. The repository explicitly says it is unmaintained; it is an ODR-hosted fork of `linuxstb/dabtools`, based on older RTL-DAB work, not a current ODR receiver project. It needs `librtlsdr` and FFTW. |
| [OpenDigitalRadio/dablin](https://github.com/Opendigitalradio/dablin) | Independent ETI/EDI playback check. It cannot tune the SDR alone; its live examples pipe `dab2eti` or `eti-cmdline` into it. |
| [OpenDigitalRadio/etisnoop](https://github.com/Opendigitalradio/etisnoop) | ETI frame/FIC inspection once ETI capture exists. It is an analyser, not a demodulator. |
| [JvanKatwijk/eti-stuff](https://github.com/JvanKatwijk/eti-stuff) `eti-cmdline` | Selected demodulator. It supports RTL-SDR, live ETI output, raw IQ file input, and DABlin playback. DABlin says it has better sensitivity than `dab2eti`, with higher CPU use, and does not require an E4000 for automatic gain. Outside OpenDigitalRadio, described by its author as experimental, and incorporates dabtools code. |
| [jketterl/csdr-eti](https://github.com/jketterl/csdr-eti) | IQ-to-ETI alternative, but requires csdr and FFTW; outside OpenDigitalRadio. |
| Rust `dabradio` / Rust RTL-SDR drivers | Useful longer-term research. The documented `dabradio` output selects a service or audio frames, not complete ETI/EDI. Pure Rust RTL-SDR access alone does not solve DAB ensemble demodulation. |

OpenDigitalRadio's [DABlin live-reception instructions](https://github.com/Opendigitalradio/dablin#dab-live-reception)
show both `dab2eti <frequency-hz> | dablin_gtk` and `eti-cmdline` as sources, with a note that `eti-cmdline` has higher sensitivity at higher CPU cost. The [ETI](https://www.etsi.org/deliver/etsi_i_ets/300700_300799/300799/01_30_9733/ets_300799e01v.pdf)
and [EDI](https://www.etsi.org/deliver/etsi_ts/102600_102699/102693/01.01.02_60/ts_102693v010102p.pdf)
specifications define the bridge. It must parse ETI framing and stream
characterization, carry FIC in `deti`, map every MSC subchannel to ordered
`est<n>` tags, and construct valid EDI AF framing and CRC. It must preserve
frame counters and handle missing/corrupt ETI frames deliberately. EDI output
should be paced by the live source, with bounded per-client queues so a slow
client cannot stop radio reception.

## Live hardware findings on this Mac

- Host: macOS on arm64. Homebrew `librtlsdr` and FFTW, `rtl_test`, `rtl_sdr`,
  `dablin`, and `dablin_gtk` are installed. `dab2eti` is not installed.
- User confirmed that block 12C receives reliably in AbracaDABra. The
  [Swiss regulator's block table](https://www.bakom.admin.ch/dam/en/sd-web/L0V7vygPjxML/band_iii_t-dab.pdf)
  gives its centre frequency as **227.360 MHz**.
- Connected device: Realtek RTL2838UHIDIR, USB `0bda:2838`, serial `00000001`.
  Direct `rtl_test -t` access identified a **Rafael Micro R820T** tuner,
  supported gains from 0.0 through 49.6 dB, and 2.048 MS/s sampling. The
  test's final `No E4000 tuner found` refers to its E4000-specific test path.
- AbracaDABra initially held the USB interface. Once it closed, `rtl_test`
  could open the dongle. A receiver trial must use the dongle exclusively.
- `rtl_sdr -d 0 -f 227360000 -s 2048000 -g 32.8 -n 20480000`
  captured 40,960,000 bytes (10 seconds of interleaved unsigned 8-bit IQ) to
  `/private/tmp/edinburgh-12c.cu8`. This confirms sample capture, not DAB
  synchronization or ETI decoding. The capture is temporary.
- The initial OpenDigitalRadio `dabtools` trial failed to synchronize despite
  tuning and gain sweeps. It is explicitly unmaintained; the temporary copy and
  the first in-project vendor experiment have been removed.
- AbracaDABra receives the ensemble `SRG SSR D01` at 18.7–18.9 dB SNR, with
  55 dB displayed gain and about -64.5 dBm RF level. `rtl_test` reports this
  tuner supports manual gains only up to 49.6 dB; the app's displayed gain is
  therefore on a different scale or includes other gain stages.
- User testing reports that 12C works quite well at a 20 dB gain setting.
  This R820T's closest supported manual gain is 20.7 dB; the receiver now
  defaults to that value. The first follow-up attempt found the dongle still
  claimed by a process that the user then stopped; the subsequent live test
  succeeded at 20.7 dB.
- `dab2eti` was tried at manual gains 20.7, 32.8, 43.4, and 49.6 dB, plus
  automatic gain. At 49.6 dB it tuned successfully but only reached its
  demodulation stage once across 300 IQ buffers, emitted no FIBs, and wrote no
  ETI frames. The gain scan alone did not resolve the problem.
- `dab2eti` also makes dynamic centre-frequency adjustments based on its own
  coarse/fine frequency estimates. This is one possible cause to investigate,
  but has not been established as the cause of failed sync.
- The selected `eti-cmdline` source is vendored under `vendor/eti-cmdline` from
  commit `c9477351aec46495f63f0a01ce7a8b8639ff3cf7`. The RTL-SDR and raw IQ
  input variants build on macOS after a portable aligned-allocation change. A
  replay recognized `SRG SSR D01` and 17 services. DABlin independently read
  the ETI, decoded Swiss Pop+ (SubChId 16), synchronized DAB+ superframes and
  produced PCM.
- The packaged live receiver tuned 12C at 49.6 dB, identified all 17 services,
  and emitted 610 ETI frames in a bounded capture. Its shutdown printed
  `ofdmProcessor is shutting down` and ended with signal 11. Initializing the generator's previously uninitialized `outputFile` pointer
  fixed the crash; the vendored program now exits cleanly with status 0.
- The Rust integration test parses 318 captured ETI frames and verifies AF
  framing plus `deti` and `est` tags on generated EDI output. 

## Native-code approach under evaluation

Vendor a pinned, RTL-SDR-only adaptation of `eti-cmdline` as a separate
executable that the Rust service starts and supervises. Retain source notices
and build both RTL-SDR and raw-file input modes. The current reduced build links
`librtlsdr` and uses its included KISS FFT implementation; it does not need
FFTW, libsndfile, or libsamplerate for these modes.

The reduced build excludes every non-RTL-SDR device backend except the raw
IQ file reader used for deterministic reception checks. It keeps GPL-2.0
upstream notices and the Carnegie Mellon BSD notice for the Viterbi code.
The process boundary keeps this native decoder separate from the Rust crate.
## Implementation choices and follow-up

1. **Use `eti-cmdline` as the demodulator.** It decoded the recorded capture
   and worked on the live RTL-SDR, while the ODR-hosted `dabtools` trial did
   not synchronize. `dabtools` has been removed from the project.
2. `eti-cmdline` decoded the IQ capture, DABlin independently decoded its ETI
   output, and the vendored live build identified `SRG SSR D01` and all 17
   services at 49.6 dB. User reports 12C receives well at 20 dB; the default
   is now the nearest R820T step, 20.7 dB. A live run at this setting acquired
   the ensemble and sent over 1,250 EDI frames with zero invalid ETI frames.
   DABlin connected to the live feed, selected Swiss Pop+, and identified its
   HE-AAC 48 kHz stereo, 64 kbit/s format.
3. Keep `eti-cmdline` behind the ETI process boundary and retain the GPL-2.0
   notices. Revisit Qt-DAB or welle.io only if `eti-cmdline` cannot be made
   stable or maintainable.
4. Remaining follow-up: verify longer captures and signal loss at the lower
   default gain, measure CPU use, inspect frames with `etisnoop`, exercise
   multi-client behavior, and add native dependency packaging for supported
   platforms.

- End-to-end EDI/TCP validation is now complete: replaying a repeated live ETI
  capture, DABlin connected over localhost, decoded ensemble `SRG SSR D01` and
  Swiss Pop+, synchronized HE-AAC superframes, and emitted PCM. The Rust service
  reported 750 EDI frames and zero invalid ETI frames before the check ended.
- User's live DABlin EDI/TCP check also decoded ensemble metadata and services
  but reported intermittent FIB errors, DAB+ superframe resynchronization,
  silence, and glitches. The capture/log is consistent with imperfect RF
  reception; it does not yet establish whether the SDR demodulator or EDI
  conversion contributes. User reports 12C improves at about 20 dB and 9D is
  somewhat better but still glitches. Recheck at 20.7 dB and compare FIB/AU
  CRC rates against AbracaDABra before attributing this to the bridge.
- At the 20.7 dB live retest, `eti-cmdline` acquired the ensemble and the
  bridge sent over 1,250 frames with no invalid ETI frames. DABlin selected
  Swiss Pop+ and identified HE-AAC at 48 kHz stereo, 64 kbit/s. This confirms
  live EDI reception and service selection at the lower gain; it does not yet
  establish whether the user's earlier audible glitches persist at this gain.
