// Placeholder until the macOS host lands. See host.h.
#import "host.h"
int32_t lyra_host_init(const uint8_t *d, size_t dn, const uint8_t *a, size_t an) { return LYRA_UNSUPPORTED; }
uint64_t lyra_host_pump(uint32_t ms, uint8_t *out, size_t cap) { return 0; }
void lyra_host_wake(void) {}
int32_t lyra_host_call(const uint8_t *o, size_t on, const uint8_t *t, size_t tn, const uint8_t *p, size_t pn) { return LYRA_UNSUPPORTED; }
uint64_t lyra_host_query(const uint8_t *n, size_t nn, const uint8_t *t, size_t tn, uint8_t *out, size_t cap) { return 0; }
