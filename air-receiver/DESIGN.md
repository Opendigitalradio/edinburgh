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
- `src/http.rs`: optional Axum control API and `/edi` WebSocket output, with its own Tokio runtime thread.
- `src/control.rs`: bounded command queue and shared receiver/scan snapshots.
- `src/input.rs`: SDR/file input, CU8 conversion, replay clock, and EDI publication.
- `src/iq.rs`: CU8 conversion and partial-read handling shared by receive and scan.
- `src/sdr.rs`: device opening, initial gain and gain updates shared by both modes.
- `src/scan.rs`: scan orchestration, dwell budgets, and discovery table output.
- `src/gain.rs`: software tuner-gain control.
- `src/output.rs`: TCP clients and bounded per-client queues.
- `src/dab/`: the extracted OFDM/FIC/FEC/MSC decoder stages and ensemble receiver.
- `src/eti.rs`: ETI(NI) parsing and EDI encoding, also accepting decoded CIFs directly.

The main thread runs input processing and DSP synchronously; TCP acceptance
has a separate thread. Each client has a writer thread and a queue of at most
32 AF frames. Publication
uses nonblocking queue sends; a full queue disconnects that client instead of
waiting for its socket. Socket writes have a one-second timeout, and idle
disconnected clients are checked about once per second. Dropping the server
stops the listener and closes client sockets; pending output is not guaranteed
to drain on shutdown.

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

MSC time deinterleaving delays decoded data by 16 input CIFs (384 ms). The
matching original FIC is buffered for that delay, retaining at most 16 groups
between input CIFs. This is the interleaver delay, not the total receiver
latency: OFDM acquisition, configuration collection, input buffering, and the
consumer add further delay. In each emitted CIF, all three original FIB slots,
including CRC-invalid FIBs, are preserved. Only valid FIBs update receiver state.

A CIF discontinuity resets the MSC history and FIC delay. OFDM reacquisition
also clears the old ensemble configuration. Changing the subchannel layout
restarts all handlers together; keeping old ready handlers while clearing
their FIC delay would pair old MSC with newer signalling. Unsupported
configurations suspend complete-ensemble output, log their parameters once
per configuration change, and cannot grow the FIC buffer without bound.
Output requires a decoded payload from every subchannel in the currently
known configuration. There is no separate proof that all configuration FIGs
have been received during initial acquisition.

The receiver collects C/N=1 subchannel configurations separately, ignores
other-ensemble configuration, and switches at the announced occurrence CIF.
As in `dablib/src/dab/ensemble.rs`, it requires at least eight CIFs (192 ms,
two transmission frames) of next-configuration collection. This is a minimum
collection period, not an explicit completeness check. Current entries expire
after more than 83 CIFs without an announcement; a sweep every 40 CIFs makes
actual removal occur after about 2–3 seconds of CIF-clock time. Missing or
too-recent next configuration at a scheduled switch clears the current layout
for recollection. If the change announcement itself was missed, stale entries
are removed by expiry. Reconfiguration can produce a warmup gap; seamless
switching is not implemented.

EEP-A, EEP-B and table-driven legacy UEP are supported. The EDI protection
field includes the EEP option bits, and EEP 2-A at 8 kbit/s uses its special
puncturing profile. Reference implementations:
[ODR-DabMux protection encoding](https://github.com/Opendigitalradio/ODR-DabMux/blob/master/src/MuxElements.cpp),
[welle.io EEP profiles](https://github.com/AlbrechtL/welle.io/blob/master/src/backend/eep-protection.cpp).

CIF soft bits are assembled once per ensemble, then sliced per subchannel.
The Viterbi decoder traces back from the known zero termination state for
both FIC and MSC. Its fixed-state tables and contiguous survivor buffer avoid
allocating a separate vector for every trellis step.

## Ensemble scanning

`--scan` performs one sweep over the existing 38-block Band III table and exits.
It opens the RTL-SDR once and does not bind the EDI listener. Each block stops
and drops its streaming handle before the next retune; that joins the old USB
worker and discards its delivery queue. A new stream resets the USB endpoint.
The scan additionally discards the first 100 ms of IQ after tuning and creates
a fresh decoder, IQ converter, and software gain controller for every block.

`src/dab/fic/probe.rs` reuses OFDM acquisition, DQPSK, FIC FEC, CRC checks and
ensemble metadata parsing. OFDM still acquires a complete transmission frame,
but only the PRS and three FIC symbols are passed to DQPSK/FEC; no MSC handlers,
time-deinterleavers or EDI frames are created. FIC quality is fed back into OFDM
frequency tracking and software gain control as in normal reception.

Discovery requires the same ensemble ID in current-ensemble, CRC-valid FIG 0/0
announcements from at least two distinct OFDM frames, with advancing CIF counts,
and at least three valid FIBs during the probe. Duplicate announcements within
one frame do not count as separate confirmations. Other-ensemble/next-config
announcements are ignored; conflicting IDs within a frame discard the candidate.
The ensemble label is taken only from valid signalling for the matching ID.
Confirmed IDs are reported at timeout even if their label is still missing.

The default base timeout is two seconds. The first candidate or each requested
gain change can extend the deadline to one second after that event, bounded by
twice the base timeout. A confirmed, labelled ensemble may finish after the
smaller of the base timeout and one second, provided at least one second has
elapsed since the last gain change. `--scan-dwell` controls the base timeout
(0.5–30 seconds). These are processing-time budgets; tuning and USB teardown
add overhead. A block with no usable IQ fails the scan instead of being reported
as an empty RF channel. Driver errors also terminate the scan with an error.

Results are flushed to stdout immediately, one row per discovered block, including
block/frequency, ID, label and FIC CRC percentage across the probe. The same ID
on multiple frequencies is preserved as separate discoveries. Progress uses
tracing on stderr, with gain configuration and adjustments at debug level.
After device shutdown, the complete discoveries are repeated together in a
final summary table. A successful sweep with no discoveries exits normally
and prints an explicit no-ensembles-found summary. Scan confirms ensemble
signalling, not playable audio.

## HTTP control and retuning

`--http-listen ADDR` enables an optional Axum HTTP server on a separate port
from the raw EDI stream. It runs a single-thread Tokio runtime; HTTP handlers
never perform USB operations or DSP. The existing main-thread receiver owns
the dongle for its lifetime. Shared state is protected by a short-lived mutex,
and commands use a bounded synchronous queue of capacity one. Submission
reserves the operation under the same mutex as the busy check, so simultaneous
requests cannot enqueue competing operations. The worker checks commands
between IQ chunks, including while waiting for input.

`PUT /channel` validates and normalizes the block before queuing a switch.
`POST /scan` queues a complete Band III sweep. Both return 202 on acceptance,
not on completion; busy operations return 409. `GET /status` returns receiver
state, current channel/frequency or tuning target and the last operation error.
During scanning, channel/frequency follow the probe while `selected_channel`
retains the channel to restore.
`receiving` describes a running input stream, not a demodulator-lock guarantee.
The same `/status` response includes progressive results and scan state under
`scan`, including completed block count and the currently probed block. A single
mutex guards the full snapshot, so receiver and scan state are read atomically;
there is no separate `/ensembles` route. Once reception resumes, top-level state
is `receiving` and `scan.state` describes the most recent scan's outcome. A new
scan replaces the previous results; a failed scan retains discoveries from completed blocks.

Before a channel switch or scan, returning from the live session drops and
joins the USB stream. Each reception session creates fresh IQ, OFDM/FIC/MSC,
progress and software-gain state. The EDI encoder's AF sequence is retained,
as are the output listener and client connections. Broadcast CIF counters
are allowed to jump; no additional ensemble-change signalling is emitted.
Frames already queued may still be delivered before new-ensemble frames.
Consumers must handle the changed ensemble themselves.

The scanner reuses the worker's open device and reports progress via a callback;
its CLI table output remains in the standalone scan wrapper. After a scan,
including a scan error, the worker attempts to restore the selected channel
using the configured initial gain. It remains busy until the live stream has
restarted. A tune/stream failure is fatal to the process, as in normal reception.
There is no scan cancellation or channel switching during a scan in this PoC.
The HTTP listener is disabled by default and is restricted to live input by
Clap. Server shutdown cancels the HTTP runtime rather than waiting indefinitely
for clients with incomplete requests. Authentication is not implemented; CORS
is permissive for browser UIs on other origins.

`GET /edi` upgrades to a WebSocket fed from a `tokio::sync::broadcast` channel
that `EdiServer::publish` fills next to the per-client TCP queues. Each binary
message is exactly one EDI frame, matching what the frame-forwarder sends, so
browsers can connect directly. The broadcast holds 32 frames; a lagging client
skips frames (each message stands alone) rather than being disconnected as on
TCP. The subscription is taken before the upgrade response.

## Gain control

`--gain-db` chooses the nearest supported manual tuner-gain step. With
`--gain-auto`, that is the initial gain for an application-controlled loop;
the flags can be combined. The R820T LNA/mixer hardware AGC stays disabled;
the application adjusts those stages through manual-gain commands. The
RTL2832's separate digital AGC has no CLI option here. This replaces
the old direct `rs-rtl::set_gain_auto()` call, which decoded metadata but
produced corrupt audio on the tested dongle. AbracaDABra also distinguishes
software, driver, hardware and manual gain modes, with software as its default
([input documentation](https://github.com/KejPi/AbracaDABra#rtl-sdr)).

The controller measures CU8 components centered on 127.5 over approximately
250 ms of input, skipping 500 ms of samples at startup and after each change.
Its RMS level uses component full scale as the dBFS reference. The nominal
target is -16 dBFS, with these decisions:

- Reduce gain above -12 dBFS or when more than 0.1% of component values are
  at or near the ADC rails (codes 0–1 or 254–255).
- Increase gain below -20 dBFS only when FIC decoding is not already reliable.
  Reliable means at least 12 FIBs decoded since the preceding measurement,
  with at least 95% passing CRC. This count can include the settling period.
- Otherwise retain the gain. A reliable decode can therefore hold a gain even
  below the nominal level band, as in the 20.7 dB live test.

The requested correction is limited to +/-6 dB before rounding to the nearest
supported tuner step; the actual step difference can be larger. Runtime changes
are queued through the driver's asynchronous control handle. Logs report the
requested step, not a hardware acknowledgement or gain measurement; driver
errors are logged by `rs-rtl`. Gain configuration, change requests, and level
measurements are debug-level events, enabled by `-v` or `RUST_LOG`.
The controller does not estimate RF power in dBm or establish an optimal gain
for every interference environment.

`rs-rtl` 0.5.1's register-derived `read_gain()` value was previously divided by
ten and logged as dB (e.g. 3.1 dB after setting 20.7). It is not used to confirm
the configured manual step. The application logs the requested supported step.

## Input and diagnostics

File replay uses an absolute media clock, avoiding accumulated read/decode/sleep
overhead. Arbitrary IQ read boundaries preserve an unmatched I byte until its
Q byte arrives; a half sample at EOF is an error. ETI replay distinguishes a
clean EOF from a truncated final frame.

The IQ input loop emits an info-level progress report about every five seconds,
including while it receives samples without finding synchronization. These
reports depend on the loop making progress and the selected log filter; there
is no independent monitoring thread. Reports include input throughput, OFDM
frames, valid/invalid FIBs, resynchronizations, known subchannels and emitted
CIFs. Live throughput below 90% of the expected 2.048 MS/s warns about possible
sample loss; it does not measure USB FIFO overruns directly. If the live loop
receives no further IQ chunks for ten seconds, it returns a timeout error.
ETI replay reports valid and invalid ETI frame counts separately.

## Validation

Host: Apple Silicon macOS. Device: RTL2838UHIDIR (`0bda:2838`, serial
`00000001`), R820T tuner. 12C is 227.360 MHz, ensemble `SRG SSR D01`.
AbracaDABra reported about 18.8 dB SNR; manual 20.7 dB works reliably here.
Live validation used release builds. An earlier debug build failed to keep up
on this machine; debug throughput has not been remeasured after the allocation
and copying optimizations. Release mode remains the documented way to run live
reception.

The earlier `eti-cmdline` prototype and subsequent Rust decoder both established
EDI interoperability with DABlin. Native sources have been removed. The
2026-11-03 review additionally checked the following. For both live gain tests,
EDI was captured from the receiver over TCP and independently checked for AF
CRC validity and CIF continuity. DABlin then decoded the captured EDI to PCM;
EDInburgh was connected directly to the live endpoint at the same time. PCM
output verifies audio decoding; these checks did not include subjective listening
or a long-duration reception test.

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
- All 57 regular tests passed, along with Clippy with warnings denied and
  formatting checks. Regression tests cover counter loss/wrap, FIC/MSC delay,
  configuration changes, metadata expiry, EEP/UEP, gain decisions/settling,
  fragmented/truncated input, and TCP delivery/shutdown. Both optional recorded
  IQ and ETI tests were also run explicitly and passed. They require local
  fixture environment variables and are ignored in normal `cargo test` runs.
  Reproduction commands are in [README.md](README.md#checks).

Earlier EDInburgh runs reported five AU CRC mismatches. These were not reproduced
in the software-AGC test; no single cause has been established. Longer reception,
other ensembles, changing interference and recovery after physical signal loss
remain useful validation. Unit tests exercise reconfiguration boundaries; a live
on-air multiplex reconfiguration has not been observed in this review.

## Scan validation (2026-11-03)

The recorded-IQ regression compares the FIC-only probe with normal reception
on the same 12C capture. Ensemble ID, label, valid/invalid FIB counts match;
the probe emits no MSC CIFs while the normal receiver does.

A complete live `--scan --gain-auto` sweep opened the dongle once and processed
all 38 blocks. It exited successfully and found:

| Block | Frequency | Ensemble ID | Label | FIC CRC during probe |
| --- | --- | --- | --- | --- |
| 7A | 188.928 MHz | 0x4201 | SMC D03 N-CH | 83.9% |
| 7D | 194.064 MHz | 0x4200 | SMC D02 | 94.0% |
| 9D | 208.064 MHz | 0x4401 | DIG D04 - ZH | 73.9% |
| 12C | 227.360 MHz | 0x4001 | SRG SSR D01 | 63.6% |

These percentages include acquisition and gain adjustments, not just reception
after settling. The scan establishes signalling discovery, not audio quality or
that every weak ensemble in range was found. Most quiet blocks used their full
four-second extended budget as gain increased; allow a few minutes for a full
automatic-gain sweep. Tests also cover CRC-invalid signalling, duplicate or
conflicting identities, counter wrap/backtracking, missing labels, quiet/noise
input, bounded deadlines, CLI conflicts, and preserving a separate result per
frequency. Live retuning checked that empty blocks did not retain a previous
block's ensemble.

With scan support added, all 69 regular tests, the three optional recorded-IQ /
ETI / FIC-probe regressions, Clippy with warnings denied, and formatting checks
passed. A final normal-reception check after the shared SDR/IQ refactor tuned
12C at fixed 20.7 dB and delivered 489 consecutive EDI frames with all 17
subchannels and no CIF gaps. DABlin decoded 2,135,040 PCM bytes (11.12 s), and
EDInburgh consumed the same live endpoint.

## HTTP control validation (2026-11-03)

All 73 regular tests passed, including HTTP routing/channel validation, busy
responses, command reservation, scan failure/restoration state, and CLI source
conflicts. Clippy with warnings denied, formatting, and the release build passed.

A live HTTP-triggered sweep at fixed 20.7 dB and the default two-second dwell
completed all 38 blocks, discovering 7A (`0x4201`, `SMC D03 N-CH`) and 12C
(`0x4001`, `SRG SSR D01`). Concurrent scan/channel requests returned 409;
invalid channels returned 400. Progressive results and final status were read
through HTTP. Reception resumed on the selected 12C without reconnecting EDI.

A second live run switched 12C -> 7A -> 12C, then performed a shorter sweep
and restored 12C. Independent captured-frame checks verified AF CRCs, continuous
AF sequence numbers on the same TCP connection, and current-ensemble FIG 0/0
IDs: `0x4001`, `0x4201`, then `0x4001`. Captures contained 309 initial 12C
frames, 51 7A frames, 282 returned 12C frames, and 309 restored-after-scan
frames. DABlin decoded Swiss Pop+ from the initial and restored captures to
1,374,720 and 1,259,520 PCM bytes respectively (7.16 s and 6.56 s). This tests
output recovery; DABlin was run separately on each capture, not kept decoding
through the ensemble changes.

Reception on 7A was intermittent at this fixed gain, and 9D produced no frames
in its eight-second test window. The 0.5-second dwell sweep completed with no
confirmed ensembles; the default dwell found both ensembles above. These checks
do not establish reception quality across channels or guarantee discovery at
short dwell times. No subjective audio listening was performed.

## Other tooling considered

| Project | Role |
| --- | --- |
| [Opendigitalradio/dablin](https://github.com/Opendigitalradio/dablin) | Independent EDI/ETI and audio validation. |
| [Opendigitalradio/etisnoop](https://github.com/Opendigitalradio/etisnoop) | ETI/FIC/subchannel inspection. |
| [Opendigitalradio/dabtools](https://github.com/Opendigitalradio/dabtools) | Earlier receiver trial; did not synchronize reliably here. |
| [JvanKatwijk/eti-stuff](https://github.com/JvanKatwijk/eti-stuff) | Former `eti-cmdline` prototype, replaced by the extracted Rust stages. |
