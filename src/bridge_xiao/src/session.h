// The goggles session: replays the app's own bytes from session.bin (src/tools/make_session.py),
// then shares the USB pipe between the app's keep-alive loop and the PC's video packets.
#pragma once
#include <stdint.h>

bool session_load();               // index session.bin in the "session" partition
void session_start_task();         // writer (core 1) and goggles-message reader tasks
bool session_ready();              // start part done; video may flow
uint32_t session_video_bytes();    // video bytes the goggles have read
uint32_t session_keep_sent();      // keep-alive records sent
void session_print_kinds();        // append the goggles' message counts to the current log line
