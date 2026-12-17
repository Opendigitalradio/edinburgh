# SPI fixtures

Raw packet mode sub-channel data (sequence of 24-byte packets, packet address 1).

- `carousel-dir-si.bin`: MOT directory (61 entries) and the basic profile SI object of the
  ensemble 0x4401 "DIG D04 - ZH", captured from sub-channel 30 of the live EDI stream. The SI
  object is placed before the directory. The logo bodies are not included.
- `odr-dabmux-subch30-head.bin`: start of the same carousel as sub-channel 30 output by
  ODR-DabMux (enhanced packet mode): the MOT directory, padding and FEC packets (address 1022).
