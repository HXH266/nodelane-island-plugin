#include "ocr.h"
#include <windowsx.h>
#include <wincodec.h>
#include <wrl/client.h>

using Microsoft::WRL::ComPtr;

Image load_image(const wchar_t* file) {
    if (FAILED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED))) throw ImageError;
    ComPtr<IWICImagingFactory> factory;
    ComPtr<IWICBitmapDecoder> decoder;
    ComPtr<IWICBitmapFrameDecode> frame;
    ComPtr<IWICFormatConverter> converted;
    UINT w, h;
    if (FAILED(CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&factory))) ||
        FAILED(factory->CreateDecoderFromFilename(file, nullptr, GENERIC_READ, WICDecodeMetadataCacheOnLoad, &decoder)) ||
        FAILED(decoder->GetFrame(0, &frame)) || FAILED(factory->CreateFormatConverter(&converted)) ||
        FAILED(converted->Initialize(frame.Get(), GUID_WICPixelFormat24bppBGR, WICBitmapDitherTypeNone,
                                     nullptr, 0, WICBitmapPaletteTypeCustom)) ||
        FAILED(converted->GetSize(&w, &h))) throw ImageError;
    Image image{int(w), int(h)};
    if (FAILED(converted->CopyPixels(nullptr, w * 3, UINT(image.bgr.size()), image.bgr.data()))) throw ImageError;
    return image;
}

// 自顶向下的 32 位 DIB，窗口坐标就是像素下标，不受虚拟桌面负原点影响。
struct Surface {
    HDC dc = CreateCompatibleDC(nullptr);
    HBITMAP bitmap{};
    DWORD* pixels{};

    void create(int w, int h) {
        BITMAPINFO info{};
        info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        void* bits = nullptr;
        bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &bits, nullptr, 0);
        if (!dc || !bitmap || !SelectObject(dc, bitmap)) throw ImageError;
        pixels = static_cast<DWORD*>(bits);
    }
    ~Surface() {
        DeleteDC(dc);
        DeleteObject(bitmap);
    }
};

struct Selection {
    int w, h;
    Surface original, dim;
    HFONT font{};
    POINT start{}, cursor{};
    RECT label{};
    wchar_t text[64] = L"拖动框选文字    Esc 或右键取消";
    bool dragging = false, selected = false;
    static constexpr int border = 3;

    Selection(int width, int height) : w(width), h(height) {
        Image::check_size(w, h);
        original.create(w, h);
        dim.create(w, h);
    }
    ~Selection() { DeleteObject(font); }

    bool freeze(HDC desktop, int x, int y) {
        // 只读一次桌面。GDI 写完后再按通道减半，拖动期间两张底图均只读。
        if (!BitBlt(original.dc, 0, 0, w, h, desktop, x, y, SRCCOPY | CAPTUREBLT) || !GdiFlush())
            return false;
        for (int i = 0; i < w * h; ++i)
            dim.pixels[i] = (original.pixels[i] >> 1) & 0x007f7f7f;
        return true;
    }

    RECT box() const {
        return {std::min(start.x, cursor.x), std::min(start.y, cursor.y),
                std::max(start.x, cursor.x), std::max(start.y, cursor.y)};
    }

    void place_label(POINT pos) {
        SIZE size{};
        auto old = SelectObject(dim.dc, font);
        GetTextExtentPoint32W(dim.dc, text, lstrlenW(text), &size);
        SelectObject(dim.dc, old);
        if (dragging) {
            auto area = box();
            pos.x = area.left - border;
            pos.y = area.top >= size.cy + 8 ? area.top - size.cy - 8 : area.bottom + 8;
        }
        pos.x = std::clamp(pos.x, 0L, std::max(0L, w - size.cx));
        pos.y = std::clamp(pos.y, 0L, std::max(0L, h - size.cy));
        label = {pos.x, pos.y, pos.x + size.cx, pos.y + size.cy};
    }

    void move(HWND hwnd, POINT next) {
        // 起点固定，只有移动边扫过的两条带会变。跨过起点时条带自然覆盖旧、新两侧。
        RECT span = box();
        if (next.x != cursor.x) {
            RECT strip{std::min(cursor.x, next.x), std::min(span.top, next.y),
                       std::max(cursor.x, next.x), std::max(span.bottom, next.y)};
            InflateRect(&strip, border, border);
            InvalidateRect(hwnd, &strip, FALSE);
        }
        if (next.y != cursor.y) {
            RECT strip{std::min(span.left, next.x), std::min(cursor.y, next.y),
                       std::max(span.right, next.x), std::max(cursor.y, next.y)};
            InflateRect(&strip, border, border);
            InvalidateRect(hwnd, &strip, FALSE);
        }
        cursor = next;
        InvalidateRect(hwnd, &label, FALSE);
        swprintf_s(text, L"%ld × %ld", std::abs(cursor.x - start.x), std::abs(cursor.y - start.y));
        place_label({});
        InvalidateRect(hwnd, &label, FALSE);
    }

    void paint(HDC dc, const RECT& dirty) const {
        // BeginPaint 的裁剪区保留各条带和标签之间的空隙，即使外接矩形很大也不重画内部。
        BitBlt(dc, dirty.left, dirty.top, dirty.right - dirty.left, dirty.bottom - dirty.top,
               dim.dc, dirty.left, dirty.top, SRCCOPY);
        auto area = box();
        if (!IsRectEmpty(&area)) {
            BitBlt(dc, area.left, area.top, area.right - area.left, area.bottom - area.top,
                   original.dc, area.left, area.top, SRCCOPY);
            SetDCBrushColor(dc, RGB(65, 205, 255));
            for (int i = 0; i < border; ++i) {
                InflateRect(&area, 1, 1);
                FrameRect(dc, &area, static_cast<HBRUSH>(GetStockObject(DC_BRUSH)));
            }
        }
        auto old = SelectObject(dc, font);
        SetTextColor(dc, RGB(255, 255, 255));
        SetBkColor(dc, RGB(0, 0, 0));
        ExtTextOutW(dc, label.left, label.top, ETO_OPAQUE | ETO_CLIPPED, &label, text, lstrlenW(text), nullptr);
        SelectObject(dc, old);
    }

    Image crop() const {
        const auto area = box();
        if (!selected || area.right - area.left < 4 || area.bottom - area.top < 4) throw Cancelled;
        Image image(area.right - area.left, area.bottom - area.top);
        // 只从原图取 BGR，排除窗口上的遮罩、边框和尺寸文字。
        auto dst = image.bgr.data();
        for (int y = area.top; y < area.bottom; ++y) {
            const auto src = original.pixels + y * w + area.left;
            for (int x = 0; x < image.w; ++x, dst += 3) memcpy(dst, src + x, 3);
        }
        return image;
    }
};

static LRESULT CALLBACK overlay(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    auto s = reinterpret_cast<Selection*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if (!s) return DefWindowProcW(hwnd, msg, wp, lp);
    // 捕获鼠标后坐标可能越界，裁剪前限制在冻结图的边界内。
    auto point = [&]() -> POINT {
        return {std::clamp(GET_X_LPARAM(lp), 0, s->w), std::clamp(GET_Y_LPARAM(lp), 0, s->h)};
    };
    switch (msg) {
    case WM_LBUTTONDOWN:
        s->dragging = true;
        s->start = s->cursor = point();
        s->move(hwnd, s->cursor);
        SetCapture(hwnd);
        return 0;
    case WM_MOUSEMOVE:
        if (s->dragging) s->move(hwnd, point());
        return 0;
    case WM_LBUTTONUP:
        if (s->dragging) {
            s->cursor = point();
            s->selected = true;
            DestroyWindow(hwnd);
        }
        return 0;
    case WM_RBUTTONDOWN:
        // 等抬起后才关窗，避免右键穿透到原应用。
        s->dragging = false;
        SetCapture(hwnd);
        return 0;
    case WM_RBUTTONUP:
    case WM_KILLFOCUS:
    case WM_DISPLAYCHANGE:
        DestroyWindow(hwnd);
        return 0;
    case WM_KEYDOWN:
    case WM_SYSKEYDOWN:
        if (wp == VK_ESCAPE) DestroyWindow(hwnd);
        return 0;
    case WM_PAINT: {
        PAINTSTRUCT ps;
        HDC dc = BeginPaint(hwnd, &ps);
        s->paint(dc, ps.rcPaint);
        EndPaint(hwnd, &ps);
        return 0;
    }
    case WM_DESTROY:
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

Image capture_region() {
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    int vx = GetSystemMetrics(SM_XVIRTUALSCREEN), vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
    int vw = GetSystemMetrics(SM_CXVIRTUALSCREEN), vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
    POINT pt{};
    GetCursorPos(&pt);
    MONITORINFO screen{};
    screen.cbSize = sizeof screen;
    GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &screen);
    Selection s(vw, vh);
    HDC desktop = GetDC(nullptr);
    if (!desktop) throw ImageError;
    bool ok = s.freeze(desktop, vx, vy);
    ReleaseDC(nullptr, desktop);
    if (!ok) throw ImageError;
    WNDCLASSW wc{};
    wc.lpfnWndProc = overlay;
    wc.hInstance = GetModuleHandleW(nullptr);
    wc.lpszClassName = L"IslandOcrOverlay";
    wc.hCursor = LoadCursorW(nullptr, IDC_CROSS);
    if (!RegisterClassW(&wc)) throw ImageError;
    auto hwnd = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, wc.lpszClassName,
                                L"截图识别", WS_POPUP, vx, vy, vw, vh, nullptr, nullptr, wc.hInstance, nullptr);
    if (!hwnd) throw ImageError;
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(&s));
    s.font = CreateFontW(-MulDiv(17, GetDpiForWindow(hwnd), 96), 0, 0, 0, FW_SEMIBOLD,
                         FALSE, FALSE, FALSE, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
                         ANTIALIASED_QUALITY, DEFAULT_PITCH, L"Microsoft YaHei UI");
    s.place_label({screen.rcWork.left - vx + 24, screen.rcWork.top - vy + 24});
    ShowWindow(hwnd, SW_SHOW);
    UpdateWindow(hwnd);
    SetForegroundWindow(hwnd);
    MSG msg;
    while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    return s.crop();
}
