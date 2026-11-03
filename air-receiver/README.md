# EDInburgh Air Receiver

`edinburgh-air-receiver` tunes one DAB ensemble with an RTL-SDR, converts its
ETI(NI) frames to EDI Application Frames, and serves them to existing
EDInburgh tools over TCP. The native demodulator is a separate, pinned,
RTL-SDR-only build of `eti-cmdline`; ETI parsing and EDI framing are in Rust.

## Build

Install CMake, a C/C++ toolchain, `librtlsdr` and Rust. On macOS with Homebrew:

```sh
brew install cmake librtlsdr pkg-config
cmake -S vendor/eti-cmdline -B vendor/eti-cmdline/build \
  -DETI_INPUT_RTLSDR=ON -DETI_INPUT_RAWFILES=OFF -DCMAKE_BUILD_TYPE=Release
cmake --build vendor/eti-cmdline/build --parallel
cargo build --manifest-path Cargo.toml --release
```

See [vendor/eti-cmdline/BUILD.md](vendor/eti-cmdline/BUILD.md) for provenance,
raw IQ replay, gain behavior, and detailed commands.

## Run

```sh
cargo run --manifest-path Cargo.toml --release -- \
  --channel 12C --gain-db 20.7 --listen 127.0.0.1:9201
```

The default channel is 12C, the default gain is 20.7 dB, and the default EDI
listener is `127.0.0.1:9201`. This is the nearest supported R820T gain to the
20 dB setting reported to receive 12C well on the tested setup. Adjust it for
other antennas and signal conditions. Connect existing
EDInburgh tools to that TCP endpoint. Close AbracaDABra or any other SDR
application first so this process can access the dongle.

To replay an ETI(NI) file through the EDI bridge without opening an SDR:

```sh
cargo run --manifest-path Cargo.toml -- --eti-file capture.eti
```

The listener is multi-client. Each client has a bounded output queue; a client
that cannot keep up is disconnected so it cannot stall radio capture.
