# EDInburgh Air Receiver

`edinburgh-air-receiver` receives a DAB Mode I ensemble with an RTL-SDR and
serves all decoded subchannels as EDI Application Frames over TCP. Existing
EDInburgh consumers can connect to that endpoint.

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
RUST_LOG=info,edinburgh_air_receiver::gain=debug cargo run --release -- --gain-auto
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
```
