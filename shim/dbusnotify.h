// C ABI of the Rust core (core/src/ffi.rs). All calls come from the compositor thread; none of them blocks on D-Bus.
#pragma once

#include <stddef.h>
#include <stdint.h>
#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct DnForwarder DnForwarder;

DnForwarder* dn_new(void);
void         dn_free(DnForwarder* f);
bool         dn_valid_urgency(const char* urgency);
void         dn_set_general(DnForwarder* f, bool enabled, const char* app_name, const char* summary);
bool         dn_set_style(DnForwarder* f, uint8_t icon, const char* urgency, const char* icon_name);
bool         dn_available(DnForwarder* f);
uint64_t     dn_notify(DnForwarder* f, const uint8_t* text, size_t len, float time_ms, uint8_t icon); // 0: not sent
void         dn_close(DnForwarder* f, uint64_t token);

#ifdef __cplusplus
}
#endif
