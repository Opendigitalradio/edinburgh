# Air Receiver: RTL-SDR to EDI

Status: Rust demodulator extraction and integration implemented. Live 12C
reception at 20.7 dB has been checked with both DABlin and the EDInburgh CLI.

## Goal

Tune one DAB Band III ensemble with an RTL-SDR and serve the complete ensemble
as EDI Application Frames. Existing EDInburgh tools continue to connect to the
same TCP interface; they do not need to know about RF input.

```text
RTL-SDR IQ -> Rust OFDM/FIC/MSC -> CIF + all subchannels -> Rust EDI -> TCP
```

The DAB stages are copied and adapted into `src/dab/`, rather than depending on
the `dabradio` application. The separate Rust `rs-rtl` crate handles the
RTL-SDR USB device through `nusb`. The adapted decoder source and MIT
attribution are recorded in [UPSTREAM-NOTICES.md](src/dab/UPSTREAM-NOTICES.md).

## Why `dabradio` is a useful base

The local inspection clone is at `../__ref/desperado` for development only.
Its DAB implementation is split into OFDM synchronization/FFT/DQPSK, FIC/FIB,
MSC subchannel extraction, and FEC modules. Its app currently chooses one
subchannel for audio playback, so this receiver must instantiate an MSC
handler for each subchannel described by the FIC. Audio playback, AAC decoding,
PAD, terminal UI, and JSON output are outside this receiver's required path.

Adapted modules in this crate:

- `src/dab/ofdm/`: Mode I frame synchronization, FFT, DQPSK and frequency
  deinterleaving.
- `src/dab/fic/`: FIC/FIB decoding and ensemble/subchannel metadata.
- `src/dab/fec/`: depuncturing, Viterbi decoding and energy dispersal.
- `src/dab/msc/`: CIF assembly, time deinterleaving, subchannel extraction and
  FEC.
- `src/dab/receiver.rs`: all-subchannel orchestration and CIF output.

Each Mode I transmission frame contains four CIFs. FIC groups are buffered to
stay aligned with the MSC time-deinterleaver's 16-CIF startup latency; each
output CIF is paired with its three FIBs and the decoded data for every
subchannel. EDI EST tags are ordered by subchannel ID.

## Earlier source research and live hardware results

ODR tools remain useful independent references and validators:

| Project | Role |
| --- | --- |
| [Opendigitalradio/dablin](https://github.com/Opendigitalradio/dablin) | Independent ETI/EDI playback check; supports live sources by piping ETI or connecting to EDI. |
| [Opendigitalradio/etisnoop](https://github.com/Opendigitalradio/etisnoop) | Inspect ETI, FIC and subchannels. |
| [Opendigitalradio/dabtools](https://github.com/Opendigitalradio/dabtools) | RTL-SDR-to-ETI alternative; source describes it as unmaintained. A trial did not synchronize reliably on this Mac. |
| [JvanKatwijk/eti-stuff](https://github.com/JvanKatwijk/eti-stuff) `eti-cmdline` | Previously used as the demodulator prototype; supports RTL-SDR and raw IQ. Removed after Rust `dabradio` modules were identified as a viable base. |

Hardware and reception facts:

- Host is Apple Silicon macOS. The connected dongle enumerates as Realtek
  RTL2838UHIDIR (`0bda:2838`, serial `00000001`) with an R820T tuner.
- 12C (227.360 MHz) receives as ensemble `SRG SSR D01` in AbracaDABra. The
  user reports that about 20 dB gain works well; the tuner supports a 20.7 dB
  manual step, now the receiver's default.
- AbracaDABra showed 18.7–18.9 dB SNR, roughly -64.5 dBm RF level, and a UI
  gain value of 55 dB. The UI gain scale differs from the RTL-SDR tuner gain
  table.
- A 20.7 dB live run using the earlier `eti-cmdline` prototype acquired 12C,
  identified 17 services, and delivered over 1,250 EDI frames with no invalid
  ETI frames. DABlin selected Swiss Pop+ and reported HE-AAC 48 kHz stereo at
  64 kbit/s. This validated the gain setting and EDI endpoint.
- A user-run DABlin check previously decoded the ensemble and service metadata
  but reported intermittent FIB errors, DAB+ resynchronization, silence and
  audible glitches.
- The Rust demodulator processed a 10-second raw CU8 capture of 12C at
  2.048 MS/s: 102 OFDM frames, 1,183 CRC-valid FIBs, and 376 emitted CIFs
  after synchronization and MSC time-deinterleaver warmup.
- DABlin connected to the Rust receiver's EDI/TCP output, identified ensemble
  `SRG SSR D01` and all 17 audio services, selected Swiss Pop+ (SubChId 16),
  acquired DAB+ superframe sync, and reported HE-AAC 48 kHz stereo at
  64 kbit/s. Its PCM output contained 1,697,280 bytes before the recorded
  stream ended. This checks FIC/MSC alignment and EDI framing on the capture;
  it does not yet establish uninterrupted reception or subjective audio quality.
- Live validation on this Mac (12C, manual 20.7 dB, optimized build): over an
  18-second EDI capture, the receiver emitted 752 CIFs with 2,304 valid FIBs
  from 192 OFDM frames. DABlin identified `SRG SSR D01`, selected Swiss Pop+,
  acquired HE-AAC 48 kHz stereo at 64 kbit/s, and wrote 3,425,280 bytes of PCM
  (about 17.8 seconds of stereo audio). The EDInburgh CLI also consumed the
  stream, with five `AU CRC mismatch` messages during that run.
- The debug build did not keep up with the live sample rate in the same setup:
  its 20-second capture yielded only 252 CIFs / 67 OFDM frames and no PCM from
  DABlin. Use `--release` for live reception on this machine.

## Current implementation and follow-up

- `src/dab/receiver.rs` runs the OFDM processor, decodes and validates FIBs,
  updates the ensemble, creates one `MscHandler` per signalled subchannel, and
  pairs deinterleaved MSC CIFs with buffered FIC CIFs.
- `src/eti.rs` retains ETI(NI) parsing/replay and adds direct EDI encoding from
  decoded CIFs. This keeps ETI-file replay available for bridge regression
  checks while the live path no longer emits intermediate ETI.
- The new live path uses `rs-rtl` for frequency/sample-rate/gain control and
  IQ streaming. It supports manual gain and tuner AGC selection.
- Remaining verification: investigate the five AU CRC mismatches reported by
  the EDInburgh CLI, assess longer-term audio continuity and recovery after
  signal loss, and verify multiple-client behavior under sustained reception.
