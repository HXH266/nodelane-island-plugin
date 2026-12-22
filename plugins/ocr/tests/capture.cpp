#include "../helpers/capture.cpp"
#include <cassert>

int main() {
    // 隔离桌面只用于取得真实窗口的更新区域，不切换用户桌面、不读取屏幕。
    auto name = L"IslandOcrTest" + std::to_wstring(GetCurrentProcessId());
    HDESK desk = CreateDesktopW(name.c_str(), nullptr, nullptr, 0, GENERIC_ALL, nullptr);
    assert(desk && SetThreadDesktop(desk));
    constexpr int w = 640, h = 480;
    Selection s(w, h);
    Surface live, frame, expected;
    for (auto p : {&live, &frame, &expected}) p->create(w, h);
    // 模拟左上方的副屏和横跨两屏的选区；截图后源画面立刻改变。
    for (int i = 0; i < w * h; ++i) live.pixels[i] = 0x00804020 + i;
    SetViewportOrgEx(live.dc, 320, 120, nullptr);
    assert(s.freeze(live.dc, -320, -120));
    std::fill_n(live.pixels, w * h, 0);
    assert(s.dim.pixels[0] == 0x00402010);

    WNDCLASSW wc{};
    wc.lpfnWndProc = overlay;
    wc.lpszClassName = L"SelectionTest";
    wc.hInstance = GetModuleHandleW(nullptr);
    assert(RegisterClassW(&wc));
    HWND win = CreateWindowExW(0, wc.lpszClassName, nullptr, WS_POPUP, 0, 0, w, h, nullptr, nullptr, wc.hInstance, nullptr);
    assert(win);
    SetWindowLongPtrW(win, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(&s));
    s.place_label({24, 24});
    ShowWindow(win, SW_SHOWNOACTIVATE);
    UpdateWindow(win);
    const RECT full{0, 0, w, h};
    s.paint(frame.dc, full);
    SendMessageW(win, WM_LBUTTONDOWN, MK_LBUTTON, MAKELPARAM(380, 260));
    HRGN dirty = CreateRectRgn(0, 0, 0, 0);
    for (POINT pt : {POINT{600, 450}, {601, 451}, {200, 350}, {200, 20}, {380, 20}, {650, -5}, {12, 50}}) {
        SendMessageW(win, WM_MOUSEMOVE, MK_LBUTTON, MAKELPARAM(pt.x, pt.y));
        assert(GetUpdateRgn(win, dirty, FALSE) > NULLREGION);
        if (pt.x == 601) assert(!PtInRegion(dirty, 490, 360));
        // 将实际脏区重绘与整帧逐像素比对，覆盖反向、跨起点、贴边和标签换位。
        RECT bounds;
        GetRgnBox(dirty, &bounds);
        SelectClipRgn(frame.dc, dirty);
        s.paint(frame.dc, bounds);
        s.paint(expected.dc, full);
        GdiFlush();
        assert(!memcmp(frame.pixels, expected.pixels, w * h * sizeof(DWORD)));
        ValidateRect(win, nullptr);
    }
    DeleteObject(dirty);
    SendMessageW(win, WM_LBUTTONUP, 0, MAKELPARAM(11, 49));
    auto image = s.crop();
    assert(image.w == 369 && image.h == 211);
    for (int y = 0; y < image.h; ++y) {
        for (int x = 0; x < image.w; ++x) {
            DWORD pixel = 0x00804020 + (y + 49) * w + x + 11;
            assert(!memcmp(image.pixel(x, y), &pixel, 3));
        }
    }
}
