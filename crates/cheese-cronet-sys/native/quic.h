#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// One caller per connection. Native objects live on the IO thread. All
// buffers are borrowed for one call. Callbacks remain valid through destroy.
typedef struct CheeseQuic CheeseQuic;
typedef struct CheeseBytes {
  const uint8_t* data;
  size_t size;
} CheeseBytes;
typedef struct CheeseQuicOptions {
  uintptr_t socket;
  const char* address;
  uint16_t port;
  const char* host;
  void* context;
  bool (*verify)(void*, const CheeseBytes*, size_t);
  void (*wake)(void*);
} CheeseQuicOptions;
#ifdef __cplusplus
extern "C" {
#endif
uint32_t cheese_quic_abi(void);
CheeseQuic* cheese_quic_create(const CheeseQuicOptions*, bool* adopted);
void cheese_quic_destroy(CheeseQuic*);
// -1: wait for progress. -2: terminal error. Nonnegative: result.
int cheese_quic_ready(CheeseQuic*);
int cheese_quic_post(CheeseQuic*, const char* authority, const char* path,
                     const char* const* names, const char* const* values, size_t count);
int cheese_quic_status(CheeseQuic*);
int cheese_quic_header(CheeseQuic*, const char*, char*, size_t);
int64_t cheese_quic_open(CheeseQuic*);
void cheese_quic_cancel(CheeseQuic*, uint32_t);
int cheese_quic_read(CheeseQuic*, uint32_t, char*, size_t);
int cheese_quic_write(CheeseQuic*, uint32_t, const char*, size_t);
int cheese_quic_flush(CheeseQuic*, uint32_t);
int cheese_quic_finish(CheeseQuic*, uint32_t);
int cheese_quic_max_datagram(CheeseQuic*);
int cheese_quic_send(CheeseQuic*, const char*, size_t);
int cheese_quic_recv(CheeseQuic*, char*, size_t);
#ifdef __cplusplus
}
#endif
