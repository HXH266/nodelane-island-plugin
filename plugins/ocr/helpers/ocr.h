#pragma once
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <algorithm>
#include <cstdint>
#include <string>
#include <vector>

enum Error {
    Failed = 1, Cancelled, Missing, Network, Directory, Integrity, ImageError, Recognition, TooLarge
};

using Bytes = std::vector<uint8_t>;
struct Image {
    int w, h;
    Bytes bgr;

    static void check_size(int w, int h) {
        if (w <= 0 || h <= 0 || w > 32768 || h > 32768 || int64_t(w) * h > 64000000)
            throw ImageError;
    }
    Image(int width, int height) : w(width), h(height) {
        check_size(w, h);
        bgr.resize(size_t(w) * h * 3);
    }
    const uint8_t* pixel(int x, int y) const { return bgr.data() + (y * w + x) * 3; }
};

Image capture_region();
Image load_image(const wchar_t* file);
void progress(unsigned stage, unsigned done, unsigned total);
std::string recognize(const Image& image, const Bytes& det, const Bytes& rec);
