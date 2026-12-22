#define WIN32_LEAN_AND_MEAN
#define UNICODE
#define _UNICODE
#include <windows.h>
#include "pointers.h"

typedef struct {
    HWND window;
    SoftConnectPointer point;
    int directionX;
    int directionY;
} PointerPanel;

static const WCHAR pointer_class[] = L"SoftConnectDisplayPointer";
static PointerPanel panels[SOFT_CONNECT_POINTER_LIMIT];
static UINT_PTR expiry_timer;
static ULONGLONG last_update;

static void paint_pointer(HWND window, const PointerPanel *panel) {
    PAINTSTRUCT paint;
    RECT box;
    HDC dc = BeginPaint(window, &paint);
    GetClientRect(window, &box);
    HBRUSH transparent = CreateSolidBrush(RGB(1, 2, 3));
    FillRect(dc, &box, transparent);
    DeleteObject(transparent);
    if (panel) {
        const int sx = panel->directionX, sy = panel->directionY;
        const int x = sx > 0 ? 1 : box.right - 2;
        const int y = sy > 0 ? 1 : box.bottom - 2;
        const int unit = box.bottom / 44;
        const uint32_t color = panel->point.color;
        const COLORREF background = RGB(color >> 16, (color >> 8) & 255, color & 255);
        HBRUSH brush = CreateSolidBrush(background);
        HGDIOBJ oldBrush = SelectObject(dc, brush);
        HGDIOBJ oldPen = SelectObject(dc, GetStockObject(WHITE_PEN));
        POINT arrow[] = {{x,y}, {x + sx*17*unit,y + sy*10*unit},
                         {x + sx*10*unit,y + sy*11*unit}, {x + sx*7*unit,y + sy*18*unit}};
        Polygon(dc, arrow, 4);
        const WCHAR *label = (const WCHAR *)panel->point.label;
        if (*label) {
            HFONT font = CreateFontW(-14*unit, 0, 0, 0, FW_SEMIBOLD, FALSE, FALSE, FALSE,
                DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY,
                DEFAULT_PITCH | FF_SWISS, L"Segoe UI");
            HGDIOBJ oldFont = SelectObject(dc, font);
            SIZE extent = {0,0};
            GetTextExtentPoint32W(dc, label, lstrlenW(label), &extent);
            const int width = min(extent.cx + 16*unit, box.right - 20*unit);
            const int left = sx > 0 ? 16*unit : box.right - 16*unit - width;
            const int top = sy > 0 ? 15*unit : 3*unit;
            RECT text = {left + 7*unit, top, left + width - 7*unit, top + 26*unit};
            SelectObject(dc, GetStockObject(NULL_PEN));
            RoundRect(dc, left, top, left + width, top + 26*unit, 10*unit, 10*unit);
            SetBkColor(dc, background);
            SetTextColor(dc, RGB(255,255,255));
            DrawTextW(dc, label, -1, &text, DT_END_ELLIPSIS | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
            SelectObject(dc, oldFont);
            DeleteObject(font);
        }
        SelectObject(dc, oldPen);
        SelectObject(dc, oldBrush);
        DeleteObject(brush);
    }
    EndPaint(window, &paint);
}

static LRESULT CALLBACK pointer_proc(HWND window, UINT message, WPARAM wParam, LPARAM lParam) {
    switch (message) {
    case WM_MOUSEACTIVATE: return MA_NOACTIVATE;
    case WM_NCHITTEST: return HTTRANSPARENT;
    case WM_ERASEBKGND: return 1;
    case WM_DISPLAYCHANGE: ShowWindow(window, SW_HIDE); return 0;
    case WM_PAINT:
        paint_pointer(window, (const PointerPanel *)GetWindowLongPtrW(window, GWLP_USERDATA));
        return 0;
    }
    return DefWindowProcW(window, message, wParam, lParam);
}

static HWND create_pointer(PointerPanel *panel) {
    static ATOM registered;
    HINSTANCE module = GetModuleHandleW(NULL);
    if (!registered) {
        WNDCLASSW cls = {0};
        cls.lpfnWndProc = pointer_proc;
        cls.hInstance = module;
        cls.lpszClassName = pointer_class;
        registered = RegisterClassW(&cls);
        if (!registered) return NULL;
    }
    HWND window = CreateWindowExW(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW |
        WS_EX_NOACTIVATE | WS_EX_TOPMOST, pointer_class, L"", WS_POPUP,
        0, 0, 1, 1, NULL, NULL, module, NULL);
    if (!window) return NULL;
    SetWindowLongPtrW(window, GWLP_USERDATA, (LONG_PTR)panel);
    if (!SetLayeredWindowAttributes(window, RGB(1, 2, 3), 255, LWA_COLORKEY)) {
        DestroyWindow(window);
        return NULL;
    }
    // Before Windows 10 2004 the exclusion flag can be downgraded to a
    // black rectangle. In that case prefer normal sharing to obscuring work.
    DWORD affinity = 0;
    if (SetWindowDisplayAffinity(window, 0x11) &&
        (!GetWindowDisplayAffinity(window, &affinity) || affinity != 0x11)) {
        SetWindowDisplayAffinity(window, WDA_NONE);
    }
    return window;
}

static void remove_from(size_t first) {
    for (size_t i = first; i < SOFT_CONNECT_POINTER_LIMIT; ++i) {
        if (panels[i].window) {
            DestroyWindow(panels[i].window);
            ZeroMemory(&panels[i], sizeof(panels[i]));
        }
    }
}

void soft_connect_pointers_clear(void) {
    if (expiry_timer) KillTimer(NULL, expiry_timer);
    expiry_timer = 0;
    remove_from(0);
}

static void CALLBACK expire_pointers(HWND window, UINT message, UINT_PTR id, DWORD ticks) {
    (void)window; (void)message; (void)ticks;
    if (id == expiry_timer && GetTickCount64() - last_update >= 2400) soft_connect_pointers_clear();
}

static int single_active_display(void) {
    // Mirrored outputs can share one logical monitor. Query the actual paths
    // because GetDisplayConfigBufferSizes may overestimate their count.
    DISPLAYCONFIG_PATH_INFO path;
    DISPLAYCONFIG_MODE_INFO modes[3];
    UINT32 path_count = 1, mode_count = (UINT32)ARRAYSIZE(modes);
    return GetSystemMetrics(SM_CMONITORS) == 1 &&
        QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &path_count, &path, &mode_count, modes, NULL) == ERROR_SUCCESS &&
        path_count == 1;
}

int32_t soft_connect_pointers_render(uint32_t width, uint32_t height,
                                    const SoftConnectPointer *points, size_t count) {
    POINT origin = {0,0};
    MONITORINFO info = {0};
    info.cbSize = sizeof(info);
    if (count > SOFT_CONNECT_POINTER_LIMIT || !single_active_display() ||
        !GetMonitorInfoW(MonitorFromPoint(origin, MONITOR_DEFAULTTOPRIMARY), &info)) return 0;
    const RECT bounds = info.rcMonitor;
    const int w = bounds.right - bounds.left, h = bounds.bottom - bounds.top;
    if (!soft_connect_same_aspect(width, height, w, h)) return 0;
    remove_from(count);
    if (!count) {
        soft_connect_pointers_clear();
        return 1;
    }
    last_update = GetTickCount64();
    if (!expiry_timer) expiry_timer = SetTimer(NULL, 0, 250, expire_pointers);
    if (!expiry_timer) return 0;
    HDC desktop = GetDC(NULL);
    int unit = desktop ? max(1, min(4, (GetDeviceCaps(desktop, LOGPIXELSX) + 48) / 96)) : 1;
    if (desktop) ReleaseDC(NULL, desktop);
    for (size_t i = 0; i < count; ++i) {
        PointerPanel *panel = &panels[i];
        if (!panel->window) panel->window = create_pointer(panel);
        if (!panel->window) return 0;
        panel->point = points[i];
        const int x = (int)(points[i].x * (w - 1) + 0.5), y = (int)(points[i].y * (h - 1) + 0.5);
        const int ww = min(w, 256*unit), hh = 44*unit;
        panel->directionX = x + ww > w ? -1 : 1;
        panel->directionY = y + hh > h ? -1 : 1;
        if (!SetWindowPos(panel->window, HWND_TOPMOST,
            bounds.left + x + (panel->directionX > 0 ? -1 : 2 - ww),
            bounds.top + y + (panel->directionY > 0 ? -1 : 2 - hh),
            ww, hh, SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW)) return 0;
        InvalidateRect(panel->window, NULL, FALSE);
        UpdateWindow(panel->window);
    }
    return 1;
}
