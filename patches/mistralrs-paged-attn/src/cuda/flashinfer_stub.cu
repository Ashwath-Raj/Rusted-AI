#include <cuda_runtime.h>
#include <stdint.h>

extern "C" int flashinfer_mla_decode(
    const void*, const void*, const void*, const void*,
    const int*, const int*, const int*, const void*,
    int, int, int, float, int, float, float, float,
    const int*, const int*, const int*, const int*,
    uint32_t, cudaStream_t) {
  return static_cast<int>(cudaErrorNotSupported);
}

extern "C" void reshape_and_cache_flashinfer(
    const void*, const void*, const void*, const void*,
    const long*, int, int, int, int, int, int, float, float,
    uint32_t, uint32_t, cudaStream_t) {}

extern "C" int flashinfer_decode(
    const void*, const void*, const void*,
    const int*, const int*, const int*,
    const int*, const int*, const int*, const int*,
    const uint8_t*, const void*, const void*, const void*,
    int, int, int, int, int, int, int, int,
    float, int, float, float, float,
    uint32_t, uint32_t, cudaStream_t) {
  return static_cast<int>(cudaErrorNotSupported);
}

extern "C" void gather_kv_cache_flashinfer(
    const void*, const void*, const void*, const void*,
    const int*, const int*, int, int, int, int, int, int,
    uint32_t, uint32_t, float, float, cudaStream_t) {}
