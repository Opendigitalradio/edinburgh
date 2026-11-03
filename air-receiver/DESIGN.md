# Air Receiver: RTL-SDR to EDI

The receiver is a standalone Rust crate beside the main workspace. Its output
is an EDI AF stream over TCP, so downstream EDInburgh tools need no RF-specific
changes. It supports RTL-SDR and DAB Mode I.

```text
RTL-SDR CU8 IQ -> OFDM / FFT / DQPSK -> FIC + MSC -> decoded CIF -> EDI AF -> TCP
```

## Organization

- `src/main.rs`: startup, errors, and tracing setup, following the CLI's
  `-v` / `RUST_LOG` conventions.
- `src/args.rs`: Clap arguments, channel/gain validation, typed paths and address.
- `src/input.rs`: SDR/file input, CU8 conversion, replay clock, and EDI publication.
- `src/gain.rs`: software tuner-gain control.
- `src/output.rs`: TCP clients and bounded per-client queues.
- `src/dab/`: the extracted OFDM/FIC/FEC/MSC decoder stages and ensemble receiver.
- `src/eti.rs`: ETI(NI) parsing and EDI encoding, also accepting decoded CIFs directly.

Input and DSP are blocking, so they run outside a network event loop. Each TCP
client has a writer thread and bounded queue; a slow client cannot block the
RF processing path. Writes time out, idle disconnected clients are removed,
and dropping the server closes sockets and stops the listener.

The DAB stages are adapted from `xoolive/desperado`'s `dabradio` crate at
commit `6705d66`. The inspection clone under `__ref/` is not a build dependency.
Audio/PAD decoding, service listing, and JSON output from the upstream app are
not included: their FIC data is forwarded for downstream tools to interpret.
The complete upstream MIT notice is in [src/dab/LICENSE](src/dab/LICENSE).

## CIF continuity and configuration

Each Mode I transmission frame carries four CIFs. The receiver processes their
FIC groups and MSC symbols in order. It uses CRC-valid FIG 0/0 counters when
available and advances the counter when they are missing; it never reuses a
cached counter as if it were a fresh observation.

MSC time deinterleaving delays output by 16 CIFs. The matching original FIC
is buffered for exactly that delay. All original FIB positions, including
CRC-invalid FIBs, survive transport. Only valid FIBs update receiver state.

A CIF discontinuity resets the MSC history and FIC delay. OFDM reacquisition
also clears the old ensemble configuration. Changing the subchannel layout
restarts all handlers together; keeping old ready handlers while clearing
their FIC delay would pair old MSC with newer signalling. Unsupported
configurations suspend complete-ensemble output, log their parameters once
per configuration change, and cannot grow the FIC buffer without bound.

The receiver collects C/N=1 subchannel configurations separately, ignores
other-ensemble configuration, and switches at the announced occurrence CIF.
As in `shared/src/dab/ensemble.rs`, it requires at least two transmission
frames of next-configuration collection and ages out current entries no longer
announced for roughly two seconds. If the announcement/configuration is missed,
it recollects current signalling. Reconfiguration can produce a warmup gap;
seamless switching is not implemented.

EEP-A, EEP-B and table-driven legacy UEP are supported. The EDI protection
field includes the EEP option bits, and EEP 2-A at 8 kbit/s uses its special
puncturing profile. Reference implementations:
[ODR-DabMux protection encoding](https://github.com/Opendigitalradio/ODR-DabMux/blob/master/src/MuxElements.cpp),
[welle.io EEP profiles](https://github.com/AlbrechtL/welle.io/blob/master/src/backend/eep-protection.cpp).

CIF soft bits are assembled once per ensemble, then sliced per subchannel.
The Viterbi decoder traces back from the known zero termination state for
both FIC and MSC. Its fixed-state tables and contiguous survivor buffer avoid
allocating a separate vector for every trellis step.

## Gain control

`--gain-db` chooses the nearest supported manual tuner-gain step. With
`--gain-auto`, that is the initial gain for an application-controlled loop;
the flags can be combined. Hardware tuner AGC stays disabled. This replaces
the old direct `rs-rtl::set_gain_auto()` call, which decoded metadata but
produced corrupt audio on the tested dongle. AbracaDABra also distinguishes
software, driver, hardware and manual gain modes, with software as its default
([input documentation](https://github.com/KejPi/AbracaDABra#rtl-sdr)).

The controller measures centered CU8 component RMS and clipping over 250 ms,
allows 500 ms of settling after changes, and targets approximately -16 dBFS
with a -20 to -12 dBFS dead band. It reduces gain when overloaded and only
increases low-level input when FIC decoding is not already reliable. The loop
uses supported tuner steps and logs every requested adjustment; measurement
details are debug-level events. It does not estimate RF power in dBm or prove
that a gain is optimal in every interference environment.

`rs-rtl` 0.5.1's register-derived `read_gain()` value was previously divided by
ten and logged as dB (e.g. 3.1 dB after setting 20.7). It is not used to confirm
the configured manual step. The application logs the requested supported step.

## Input and diagnostics

File replay uses an absolute media clock, avoiding accumulated read/decode/sleep
overhead. Arbitrary IQ read boundaries preserve an unmatched I byte until its
Q byte arrives; a half sample at EOF is an error. ETI replay distinguishes a
clean EOF from a truncated final frame.

Progress is reported every five seconds, including when synchronization fails.
It includes input throughput, valid/invalid FIBs and emitted CIFs. A low live
processing rate warns about possible sample loss; it does not measure USB FIFO
overruns directly. Ten seconds without IQ from the driver ends with a timeout
instead of leaving an apparently active receiver stalled indefinitely.

## Validation

Host: Apple Silicon macOS. Device: RTL2838UHIDIR (`0bda:2838`, serial
`00000001`), R820T tuner. 12C is 227.360 MHz, ensemble `SRG SSR D01`.
AbracaDABra reported about 18.8 dB SNR; manual 20.7 dB works reliably here.
Release mode is required for live processing on the tested machine.

The earlier `eti-cmdline` prototype and subsequent Rust decoder both established
EDI interoperability with DABlin. Native sources have been removed. The
2026-11-03 review additionally checked:

- Recorded 12C CU8 input through the refactored receiver: independent AF CRC,
  sequence, consecutive CIF count and FIG 0/0 alignment checks, with all 17
  subchannels present; DABlin decoded Swiss Pop+ to PCM.
- A live software-AGC recovery test starting at 49.6 dB: initial clipping was
  about 24%. Gain fell through 43.4 and 37.2 to 29.7 dB, where clipping stopped
  and FIC decoding settled. It delivered 847 consecutive EDI frames with all
  17 subchannels and no CIF gaps. DABlin wrote 3,863,040 PCM bytes (20.12 s,
  48 kHz stereo). EDInburgh consumed the same live endpoint, identified the
  services and SPI subchannel, and logged no audio-unit CRC mismatch in that run.
- The user's automatic-gain case from the default 20.7 dB start also passed:
  495 consecutive EDI frames, all 17 subchannels, and 2,227,200 PCM bytes
  (11.6 s) from DABlin. The controller retained 20.7 dB because decoding was
  already reliable; it did not increase gain merely to raise the ADC level.
- Regression tests cover counter loss/wrap, FIC/MSC delay, configuration changes,
  metadata expiry, EEP/UEP, gain decisions/settling, fragmented/truncated input,
  and TCP delivery/shutdown. Optional recorded IQ and ETI tests have explicit
  fixture environment variables and are ignored in normal `cargo test` runs.

Earlier EDInburgh runs reported five AU CRC mismatches. These were not reproduced
in the software-AGC test; no single cause has been established. Longer reception,
other ensembles, changing interference and recovery after physical signal loss
remain useful validation. Unit tests exercise reconfiguration boundaries; a live
on-air multiplex reconfiguration has not been observed in this review.

## Other tooling considered

| Project | Role |
| --- | --- |
| [Opendigitalradio/dablin](https://github.com/Opendigitalradio/dablin) | Independent EDI/ETI and audio validation. |
| [Opendigitalradio/etisnoop](https://github.com/Opendigitalradio/etisnoop) | ETI/FIC/subchannel inspection. |
| [Opendigitalradio/dabtools](https://github.com/Opendigitalradio/dabtools) | Earlier receiver trial; unmaintained and did not synchronize reliably here. |
| [JvanKatwijk/eti-stuff](https://github.com/JvanKatwijk/eti-stuff) | Former `eti-cmdline` prototype, replaced by the extracted Rust stages. |
