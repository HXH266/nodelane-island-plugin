#include "ocr.h"
#include <dwmapi.h>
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

static POINT start, cursor, hint;
static bool dragging, selected;
static constexpr COLORREF clear = RGB(1, 2, 3);

static RECT selection() {
    return {std::min(start.x, cursor.x), std::min(start.y, cursor.y),
            std::max(start.x, cursor.x), std::max(start.y, cursor.y)};
}

static LRESULT CALLBACK overlay(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    switch (msg) {
    case WM_LBUTTONDOWN:
        dragging = true;
        start = cursor = {GET_X_LPARAM(lp), GET_Y_LPARAM(lp)};
        SetCapture(hwnd);
        return 0;
    case WM_MOUSEMOVE:
        if (dragging) {
            cursor = {GET_X_LPARAM(lp), GET_Y_LPARAM(lp)};
            InvalidateRect(hwnd, nullptr, FALSE);
        }
        return 0;
    case WM_LBUTTONUP:
        if (dragging) {
            cursor = {GET_X_LPARAM(lp), GET_Y_LPARAM(lp)};
            selected = true;
            DestroyWindow(hwnd);
        }
        return 0;
    case WM_RBUTTONDOWN:
        // 等抬起后才关窗，避免右键穿透到原应用。
        dragging = false;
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
        FillRect(dc, &ps.rcPaint, static_cast<HBRUSH>(GetStockObject(BLACK_BRUSH)));
        auto box = selection();
        if (dragging) {
            // 拖动中已捕获鼠标，色键挖空选区，原文保持正常亮度。
            auto fill = CreateSolidBrush(clear);
            FillRect(dc, &box, fill);
            DeleteObject(fill);
            auto border = CreateSolidBrush(RGB(65, 205, 255));
            for (int i = 0; i < 3; ++i) {
                InflateRect(&box, 1, 1);
                FrameRect(dc, &box, border);
            }
            DeleteObject(border);
        }
        HFONT font = CreateFontW(-MulDiv(17, GetDpiForWindow(hwnd), 96), 0, 0, 0, FW_SEMIBOLD,
                                 FALSE, FALSE, FALSE, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
                                 ANTIALIASED_QUALITY, DEFAULT_PITCH, L"Microsoft YaHei UI");
        auto old = SelectObject(dc, font);
        SetTextColor(dc, RGB(255, 255, 255));
        SetBkColor(dc, RGB(0, 0, 0));
        auto label = dragging ? std::to_wstring(std::abs(cursor.x - start.x)) + L" × " +
                                std::to_wstring(std::abs(cursor.y - start.y))
                              : std::wstring(L"拖动框选文字    Esc 或右键取消");
        auto pos = dragging ? POINT{box.left, box.top > 40 ? box.top - 32 : box.bottom + 6} : hint;
        TextOutW(dc, pos.x, pos.y, label.c_str(), int(label.size()));
        SelectObject(dc, old);
        DeleteObject(font);
        EndPaint(hwnd, &ps);
        return 0;
    }
    case WM_DESTROY:
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

RECT select_region() {
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    int vx = GetSystemMetrics(SM_XVIRTUALSCREEN), vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
    int vw = GetSystemMetrics(SM_CXVIRTUALSCREEN), vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
    POINT pt{};
    GetCursorPos(&pt);
    MONITORINFO screen{};
    screen.cbSize = sizeof screen;
    GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &screen);
    hint = {screen.rcWork.left - vx + 24, screen.rcWork.top - vy + 24};
    WNDCLASSW wc{};
    wc.lpfnWndProc = overlay;
    wc.hInstance = GetModuleHandleW(nullptr);
    wc.lpszClassName = L"IslandOcrOverlay";
    wc.hCursor = LoadCursorW(nullptr, IDC_CROSS);
    if (!RegisterClassW(&wc)) throw ImageError;
    auto hwnd = CreateWindowExW(WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW, wc.lpszClassName,
                                L"截图识别", WS_POPUP, vx, vy, vw, vh, nullptr, nullptr, wc.hInstance, nullptr);
    if (!hwnd || !SetLayeredWindowAttributes(hwnd, clear, 128, LWA_ALPHA | LWA_COLORKEY)) throw ImageError;
    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
    MSG msg;
    while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    auto area = selection();
    if (!selected || area.right - area.left < 4 || area.bottom - area.top < 4) throw Cancelled;
    OffsetRect(&area, vx, vy);
    return area;
}

Image capture_region(RECT area) {
    // 先等合成器移除遮罩，只读取框选的像素；24 位 DIB 每行按四字节对齐。
    DwmFlush();
    int w = area.right - area.left, h = area.bottom - area.top;
    Image image(w, h);
    int stride = (w * 3 + 3) & ~3;
    Bytes pixels(size_t(stride) * h);
    BITMAPINFO info{};
    info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    info.bmiHeader.biWidth = w;
    info.bmiHeader.biHeight = -h;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 24;
    HDC desktop = GetDC(nullptr);
    HDC mem = CreateCompatibleDC(desktop);
    HBITMAP bmp = CreateCompatibleBitmap(desktop, w, h);
    auto old = SelectObject(mem, bmp);
    bool ok = desktop && old && BitBlt(mem, 0, 0, w, h, desktop, area.left, area.top, SRCCOPY | CAPTUREBLT);
    SelectObject(mem, old);
    if (ok) ok = GetDIBits(mem, bmp, 0, h, pixels.data(), &info, DIB_RGB_COLORS) == h;
    DeleteObject(bmp);
    DeleteDC(mem);
    ReleaseDC(nullptr, desktop);
    if (!ok) throw ImageError;
    for (int y = 0; y < h; ++y)
        memcpy(image.bgr.data() + y * w * 3, pixels.data() + y * stride, size_t(w) * 3);
    return image;
}
