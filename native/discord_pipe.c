/* Windows Discord transport. No Lyra host calls; only local pipe I/O. */
#include <stdint.h>
#include <stddef.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <wchar.h>

uint64_t lyra_discord_pipe_open(void) {
    wchar_t name[] = L"\\\\.\\pipe\\discord-ipc-0";
    for (wchar_t i = L'0'; i <= L'9'; ++i) {
        name[sizeof(name) / sizeof(name[0]) - 2] = i;
        HANDLE pipe = CreateFileW(name, GENERIC_READ | GENERIC_WRITE, 0, NULL,
                                 OPEN_EXISTING, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, NULL);
        if (pipe == INVALID_HANDLE_VALUE) continue;
        DWORD mode = PIPE_READMODE_BYTE | PIPE_NOWAIT;
        if (SetNamedPipeHandleState(pipe, &mode, NULL, NULL)) return (uint64_t)(uintptr_t)pipe;
        CloseHandle(pipe);
    }
    return 0;
}

int32_t lyra_discord_pipe_read(uint64_t handle, uint8_t *buf, size_t len) {
    DWORD n = 0;
    if (ReadFile((HANDLE)(uintptr_t)handle, buf, (DWORD)len, &n, NULL)) return (int32_t)n;
    return GetLastError() == ERROR_NO_DATA ? 0 : -1;
}

int32_t lyra_discord_pipe_write(uint64_t handle, const uint8_t *buf, size_t len) {
    DWORD n = 0;
    if (WriteFile((HANDLE)(uintptr_t)handle, buf, (DWORD)len, &n, NULL)) return (int32_t)n;
    return GetLastError() == ERROR_NO_DATA ? 0 : -1;
}

void lyra_discord_pipe_close(uint64_t handle) { CloseHandle((HANDLE)(uintptr_t)handle); }
#else
uint64_t lyra_discord_pipe_open(void) { return 0; }
int32_t lyra_discord_pipe_read(uint64_t h, uint8_t *p, size_t n) { (void)h; (void)p; (void)n; return -1; }
int32_t lyra_discord_pipe_write(uint64_t h, const uint8_t *p, size_t n) { (void)h; (void)p; (void)n; return -1; }
void lyra_discord_pipe_close(uint64_t h) { (void)h; }
#endif
