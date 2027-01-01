/* The tray glyph of Lyra, a ring with a play triangle. The same pixels on every system. */
#ifndef LYRA_TRAY_ICON_H
#define LYRA_TRAY_ICON_H
#include <math.h>
#include <stdint.h>

#define LYRA_TRAY_SIZE 44

/* Fills straight (not premultiplied) RGBA rows, top row first. `ink` is 0 for black, 255 for white. */
static inline void lyra_tray_pixels(uint8_t ink, uint8_t out[LYRA_TRAY_SIZE * LYRA_TRAY_SIZE * 4]) {
    for (int py = 0; py < LYRA_TRAY_SIZE; ++py) {
        for (int px = 0; px < LYRA_TRAY_SIZE; ++px) {
            int samples = 0;
            for (int i = 0; i < 16; ++i) {
                const double x = px + 0.125 + 0.25 * (i % 4) - 22.0;
                const double y = py + 0.125 + 0.25 * (i / 4) - 22.0;
                const double r = hypot(x, y);
                const int ring = r >= 15.5 && r <= 19.0;
                const int play = x >= -5.0 && x <= 9.0 && fabs(y) <= (9.0 - x) * 0.62;
                samples += ring || play;
            }
            uint8_t *p = out + (py * LYRA_TRAY_SIZE + px) * 4;
            p[0] = p[1] = p[2] = ink;
            p[3] = (uint8_t)(samples * 255 / 16);
        }
    }
}
#endif
