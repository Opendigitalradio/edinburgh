# Vendored `eti-cmdline`

Source: [`JvanKatwijk/eti-stuff`](https://github.com/JvanKatwijk/eti-stuff),
commit `c9477351aec46495f63f0a01ce7a8b8639ff3cf7`.

The upstream `eti-cmdline` README identifies the project as GPL-2.0. The root
`LICENSE` and upstream source headers are retained. Some Viterbi code has its
own Carnegie Mellon BSD-style notice, retained in source. This is a separate
native executable; `edinburgh-air-receiver` communicates with it over ETI on
stdout.

This reduced build keeps the common decoder plus the RTL-SDR live and raw
unsigned 8-bit IQ file input handlers. Other SDR backends and the Qt GUI are
excluded. Local changes fix macOS aligned allocation, initialize USB string
buffers and the device handle, use a standard vector for gain enumeration, and
select the reported gain-table entry by percentage.

## Dependencies

- CMake 3.16 or newer
- C and C++ compilers with C++11 support
- `librtlsdr` for live RTL-SDR input
- pthreads (provided by macOS and standard Linux toolchains)

## Build live receiver

```sh
cmake -S vendor/eti-cmdline -B vendor/eti-cmdline/build \
  -DETI_INPUT_RTLSDR=ON -DETI_INPUT_RAWFILES=OFF -DCMAKE_BUILD_TYPE=Release
cmake --build vendor/eti-cmdline/build --parallel
```

Executable: `vendor/eti-cmdline/build/eti-cmdline-rtlsdr`.

## Build raw IQ replay tool

Use a separate build directory because CMake selects one input backend per
binary:

```sh
cmake -S vendor/eti-cmdline -B vendor/eti-cmdline/build-rawfiles \
  -DETI_INPUT_RTLSDR=OFF -DETI_INPUT_RAWFILES=ON -DCMAKE_BUILD_TYPE=Release
cmake --build vendor/eti-cmdline/build-rawfiles --parallel
```

Replay unsigned 8-bit I/Q samples captured at 2.048 MS/s:

```sh
vendor/eti-cmdline/build-rawfiles/eti-cmdline-rawfiles \
  -F capture.cu8 -S > capture.eti
```

## Run air receiver

```sh
cargo run --manifest-path Cargo.toml -- --channel 12C \
  --gain-db 20.7 --listen 127.0.0.1:9201
```

Gain is mapped to the closest listed RTL-SDR tuner gain using the upstream
percentage input. The tested R820T supports a 20.7 dB step, which is the
default because the user reports that 12C reception works well at about 20 dB.
Specify `--gain-db` to tune for other antennas and signal conditions. The
channel defaults to 12C. The service emits EDI Application Frames on TCP port
9201 for existing EDInburgh consumers.

`--eti-file FILE` replays an ETI(NI) recording through the Rust bridge at one
frame per 24 ms. Use `--eti-cmdline PATH` to select another built
`eti-cmdline` executable. `--eti-source PATH` supports a separate ETI-NI source
that accepts channel and optional gain arguments.
