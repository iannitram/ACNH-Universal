/**
 * @file app_icon.cpp
 * @brief Desktop window and macOS Dock application icon loader (`set_window_icon`).
 *
 * Applies the embedded Project Dodo / ACNH Universal RGBA emblem to SDL3 windows on Windows, Linux (X11/Wayland), and direct-launched macOS binaries.
 */
#include <SDL3/SDL.h>

namespace nx::plat {

void set_window_icon(SDL_Window* window) {
    static const unsigned char kPixels[] = {
#include "app_icon_rgba.inc"
    };
    if (!window) return;
    SDL_Surface* s = SDL_CreateSurfaceFrom(128, 128, SDL_PIXELFORMAT_ABGR8888, const_cast<unsigned char*>(kPixels), 128 * 4);
    if (!s) return;
    SDL_SetWindowIcon(window, s);
    SDL_DestroySurface(s);
}

}  // namespace nx::plat
