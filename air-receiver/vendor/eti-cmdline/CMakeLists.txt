cmake_minimum_required(VERSION 3.16)
project(edinburgh_eti_cmdline LANGUAGES C CXX)

set(CMAKE_CXX_STANDARD 11)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

option(ETI_INPUT_RTLSDR "Build the RTL-SDR live receiver" ON)
option(ETI_INPUT_RAWFILES "Build raw unsigned 8-bit IQ file replay" OFF)
if(ETI_INPUT_RTLSDR AND ETI_INPUT_RAWFILES)
  message(FATAL_ERROR "Build either ETI_INPUT_RTLSDR or ETI_INPUT_RAWFILES, not both")
elseif(NOT ETI_INPUT_RTLSDR AND NOT ETI_INPUT_RAWFILES)
  message(FATAL_ERROR "Select ETI_INPUT_RTLSDR or ETI_INPUT_RAWFILES")
endif()

find_package(Threads REQUIRED)
set(ETI_SOURCES
  main.cpp
  eti-class.cpp
  src/ofdm/ofdm-processor.cpp
  src/ofdm/phasereference.cpp
  src/ofdm/phasetable.cpp
  src/ofdm/freq-interleaver.cpp
  src/eti-handling/semaphore.cpp
  src/eti-handling/eti-generator.cpp
  src/eti-handling/viterbi-spiral/viterbi-spiral.cpp
  src/eti-handling/viterbi-spiral/spiral-no-sse.c
  src/eti-handling/fic-handler.cpp
  src/eti-handling/fib-processor.cpp
  src/eti-handling/protection.cpp
  src/eti-handling/eep-protection.cpp
  src/eti-handling/uep-protection.cpp
  src/eti-handling/protTables.cpp
  src/eti-handling/charsets.cpp
  src/support/band-handler.cpp
  src/support/dab-params.cpp
  src/support/fft/fft.cpp
  src/support/fft/kiss_fft.c
  src/support/fft/kiss_fftr.c
  devices/device-handler.cpp
)

if(ETI_INPUT_RTLSDR)
  find_package(PkgConfig REQUIRED)
  pkg_check_modules(RTLSDR REQUIRED IMPORTED_TARGET librtlsdr)
  set(ETI_DEVICE_INCLUDE devices/rtlsdr-handler)
  list(APPEND ETI_SOURCES devices/rtlsdr-handler/rtlsdr-handler.cpp)
  set(ETI_TARGET eti-cmdline-rtlsdr)
else()
  set(ETI_DEVICE_INCLUDE devices/rawfile-handler)
  list(APPEND ETI_SOURCES devices/rawfile-handler/rawfile-handler.cpp)
  set(ETI_TARGET eti-cmdline-rawfiles)
endif()

add_executable(${ETI_TARGET} ${ETI_SOURCES})
target_include_directories(${ETI_TARGET} PRIVATE
  . includes includes/ofdm includes/eti-handling
  includes/eti-handling/viterbi-spiral includes/support includes/support/fft devices
  ${ETI_DEVICE_INCLUDE}
)
target_compile_options(${ETI_TARGET} PRIVATE $<$<COMPILE_LANGUAGE:CXX>:-ffast-math>)
target_link_libraries(${ETI_TARGET} PRIVATE Threads::Threads)
if(ETI_INPUT_RTLSDR)
  target_link_libraries(${ETI_TARGET} PRIVATE PkgConfig::RTLSDR)
  target_compile_definitions(${ETI_TARGET} PRIVATE HAVE_RTLSDR)
else()
  target_compile_definitions(${ETI_TARGET} PRIVATE HAVE_RAWFILES)
endif()
