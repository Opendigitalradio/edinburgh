# EDInburgh Air Receiver

`edinburgh-air-receiver` receives a DAB Mode I ensemble with an RTL-SDR and
serves all decoded subchannels as EDI Application Frames over TCP. Existing
EDInburgh consumers can connect to that endpoint. Scan mode discovers ensembles
across Band III.

OFDM/FIC/MSC decoding is in Rust, adapted from `xoolive/desperado`'s `dabradio`.
The `rs-rtl` driver uses `nusb`; no C/C++ project or system `librtlsdr` build is
required. See [source notices](src/dab/UPSTREAM-NOTICES.md) and
[design and validation notes](DESIGN.md).

## Build and receive

From this directory:

```sh
cargo run --release -- --channel 12C --gain-db 20.7 --listen 127.0.0.1:9201
```

12C, 20.7 dB manual gain, and `127.0.0.1:9201` are the defaults. Close other
SDR applications before starting the receiver. Use a release build for live
reception; the debug build did not keep up on the tested Apple Silicon Mac.

Connect EDInburgh or DABlin in another terminal:

```sh
edinburgh --addr 127.0.0.1:9201
nc 127.0.0.1 9201 | dablin_gtk -f edi
```

## Scan for ensembles

```sh
cargo run --release -- --scan --gain-auto
```

This scans the 38 blocks in the built-in Band III table (5A–13F), prints each
discovered ensemble, and exits. Results go to stdout as a table containing the
block, frequency, ensemble ID, FIC CRC success percentage, and ensemble label.
Progress goes to stderr through tracing; gain configuration and adjustments
are debug-level events available with `-v`. The same ensemble on different
frequencies gets a separate row for each block. A confirmed ensemble without
a received label is still reported. At the end, a summary repeats all discovered
ensembles together in one table, or reports that none were found.

The base timeout is two seconds per block. The first candidate or a gain change
can extend that timeout, capped at four seconds per block. A confirmed ensemble
with a label can finish earlier, after at least one second and one second since
the last gain change. Retuning and stream shutdown add some overhead. A sweep
can therefore take a few minutes, particularly with automatic gain on quiet
blocks. Increase the timeout for weak reception or slower gain convergence:

```sh
cargo run --release -- --scan --gain-auto --scan-dwell 3
```

`--scan-dwell` accepts 0.5–30 seconds; its extension cap is twice the requested
value. `--gain-db` retains its usual meaning: fixed gain, or the starting gain
with `--gain-auto`. The tuner, decoder and software gain state are reset for
each block, and queued samples from the previous block are discarded.

Scan mode uses OFDM/FIC signalling to identify ensembles. It does not decode
MSC or validate audio playback. The FIC percentage describes decoded FIB CRCs
during that probe, including acquisition; it is not an RF level or SNR reading.
Select a discovered block with `--channel` for normal EDI reception.

The scan does not open an EDI listener. `--scan` cannot be combined with an
explicit `--channel`, `--listen`, `--iq-file`, or `--eti-file`. Each result is
flushed immediately, so results already printed remain available if interrupted.

## HTTP control

Enable the optional control API on a separate port from raw EDI/TCP:

```sh
cargo run --release -- --channel 12C --gain-db 20.7 --http-listen 127.0.0.1:9202
```

```sh
curl http://127.0.0.1:9202/status
curl -X PUT http://127.0.0.1:9202/channel \
  -H 'Content-Type: application/json' -d '{"channel":"9D"}'
curl -X POST http://127.0.0.1:9202/scan
curl http://127.0.0.1:9202/status
```

Channel switches and scans return `202 Accepted` once queued. Poll `/status`
for `starting`, `receiving`, `switching`, `scanning`, or `error`, together with
the current channel or tuning target, its `frequency_hz`, `selected_channel`
(the reception channel to restore after scanning), and `last_error`. During a
scan, `state` is `scanning` and `channel`/`frequency_hz` follow the scan block.
`receiving` means the live stream has started; it does not guarantee RF lock
or playable audio. Channels are case-insensitive. Unknown channels return
`400`; requests while starting, switching, or scanning return `409 Conflict`.
An unavailable receiver returns `503`.

The same `GET /status` response includes a `scan` object with the latest scan's
`state` (`not_started`, `running`, `complete`, or `failed`), `current_channel`, `completed_blocks`, `total_blocks`,
`ensembles`, and `error`. Each ensemble contains `channel`, `frequency_hz`,
numeric `ensemble_id`, nullable `label`, and `fic_crc_percent`. Starting a new
scan clears the previous results; discoveries appear progressively. Scans use
the CLI gain settings and `--scan-dwell`, and restore the selected channel
after completion or failure. Partial results remain available if a scan fails.
Receiver state and scan progress are captured together under one lock. After
reception resumes, top-level `state` is `receiving` while `scan.state` remains
`complete` (or `failed`) to describe the last scan. Results live in
`scan.ensembles`; there is no separate `/ensembles` endpoint.

The EDI listener and client connections stay open through both operations.
Output pauses during retuning/acquisition and scanning, then resumes with the
new or restored ensemble. AF sequence numbers continue; broadcast CIF counters
and ensemble contents may change. There is no special ensemble-change signalling
or consumer reset in this PoC. Slow clients can still be disconnected under the
normal output queue policy.

HTTP control is available only with live RTL-SDR input, not file replay or the
one-shot `--scan` mode. It is disabled unless `--http-listen` is supplied and
has no authentication. CORS is permissive so a web UI on another origin can
use it.

### EDI over WebSocket

`GET /edi` on the same port upgrades to a WebSocket that carries the EDI/TCP
output, one complete EDI frame per binary message, so a browser can connect
without the frame-forwarder:

```sh
websocat -b ws://127.0.0.1:9202/edi | xxd | head
```

Like EDI/TCP, the stream follows the tuner: it pauses during retuning and
scanning and resumes with the new ensemble. A client that falls behind skips
frames instead of being disconnected.

## Automatic gain

```sh
cargo run --release -- --channel 12C --gain-auto --gain-db 20.7
```

`--gain-auto` adjusts tuner gain in software using IQ level, ADC clipping, and
FIC decoding quality. `--gain-db` supplies its starting gain; the options can
be combined. Without `--gain-auto`, the selected gain stays fixed.

The tuner stays in manual mode in both cases. The previous implementation
of `--gain-auto` enabled hardware tuner AGC, which gave poor reception on the
tested dongle. That path has been replaced.

## Logging

Use `-v` for receiver and gain-control details. `RUST_LOG` overrides the log
filter, for example:

```sh
RUST_LOG=info,edinburgh_air_receiver=debug cargo run --release -- --gain-auto
```

Logs go to stderr. Progress reports every five seconds include IQ processing
rate, decoded OFDM frames, valid/invalid FIBs, and emitted CIFs, even while
there is no output. Input-rate warnings indicate that processing may be
falling behind. Gain-change logs report the supported step requested from the
driver, not a calibrated hardware gain measurement.

## Recorded input

Replay raw unsigned 8-bit interleaved I/Q samples captured at 2.048 MS/s:

```sh
cargo run --release -- --iq-file capture.cu8
```

Replay an ETI(NI) file through the EDI bridge:

```sh
cargo run --release -- --eti-file capture.eti
```

Replay follows the recording's sample/frame clock. Truncated I/Q samples and
ETI frames are reported as errors. The listener supports multiple clients;
a client whose bounded output queue fills is disconnected. Signal loss or a
subchannel reconfiguration can pause output while the 16-CIF deinterleavers
warm up again (384 ms after configuration is available).

## Checks

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt -- --check
```

Tests requiring local RF captures are ignored by default. Run them explicitly:

```sh
AIR_RECEIVER_ETI_FIXTURE=/path/to/capture.eti cargo test --test real_eti -- --ignored
AIR_RECEIVER_IQ_FIXTURE=/path/to/stable.cu8 cargo test --release --test real_iq -- --ignored
AIR_RECEIVER_IQ_FIXTURE=/path/to/stable.cu8 cargo test --release --test real_scan -- --ignored
```
