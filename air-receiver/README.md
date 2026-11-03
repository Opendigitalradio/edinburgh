# EDInburgh Air Receiver

`edinburgh-air-receiver` receives one DAB Mode I ensemble with an RTL-SDR,
demodulates OFDM/FIC/MSC in Rust, converts every MSC subchannel into EDI
Application Frames, and serves them over TCP. The decoder stages are adapted
from `xoolive/desperado`'s MIT-licensed `dabradio`; the RTL-SDR interface uses
the Rust `rs-rtl` driver over `nusb`. No C/C++ project or system `librtlsdr`
build is required. See [DAB source notices](src/dab/UPSTREAM-NOTICES.md).
See [design and validation notes](DESIGN.md) for implementation details.

## Build

Install Rust and build the standalone crate:

```sh
cargo build --manifest-path Cargo.toml --release
```

## Live reception

```sh
cargo run --manifest-path Cargo.toml --release -- \
  --channel 12C --gain-db 20.7 --listen 127.0.0.1:9201
```

The default channel is 12C, the default manual gain is 20.7 dB, and the EDI
listener is `127.0.0.1:9201`. `--gain-auto` enables the RTL-SDR tuner's
automatic gain control. Close other SDR applications before starting the
receiver so it can claim the USB device. Use the release build for live
reception; the debug build did not keep up with the RTL-SDR sample rate on the
tested Apple Silicon Mac.

Connect an existing EDInburgh consumer to the listener. For an independent
check, pipe the endpoint to DABlin:

```sh
nc 127.0.0.1 9201 | dablin_gtk -f edi -I
```

## Recorded input

Demodulate raw unsigned 8-bit interleaved I/Q samples captured at 2.048 MS/s:

```sh
cargo run --manifest-path Cargo.toml --release -- \
  --channel 12C --iq-file capture.cu8 --listen 127.0.0.1:9201
```

Replay an existing ETI(NI) file through the EDI bridge:

```sh
cargo run --manifest-path Cargo.toml --release -- \
  --eti-file capture.eti --listen 127.0.0.1:9201
```

The listener accepts multiple clients. Each client has a bounded output queue;
a client that cannot keep up is disconnected without stopping radio capture.
