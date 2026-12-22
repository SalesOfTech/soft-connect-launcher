// Standalone Win32 smoke test. Inspect only this thread's windows and never
// move the mouse, inject input, read screen pixels or launch the desktop app.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include "../src-tauri/native/pointers.h"

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "Pointer check failed at line %d: %s\n", __LINE__, #expr); \
    return 1; \
} } while (0)

typedef struct {
    HWND windows[SOFT_CONNECT_POINTER_LIMIT];
    size_t count;
} Panels;

static BOOL CALLBACK collect(HWND hwnd, LPARAM context) {
    Panels *panels = (Panels *)context;
    WCHAR name[64];
    if (GetClassNameW(hwnd, name, ARRAYSIZE(name)) && !lstrcmpW(name, L"SoftConnectDisplayPointer")) {
        if (panels->count < ARRAYSIZE(panels->windows)) panels->windows[panels->count] = hwnd;
        ++panels->count;
    }
    return TRUE;
}

static Panels snapshot(void) {
    Panels panels = {0};
    EnumThreadWindows(GetCurrentThreadId(), collect, (LPARAM)&panels);
    return panels;
}

static HWND pointer_at(Panels panels, int x, int y) {
    const LONG_PTR flags = WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
    for (size_t i = 0; i < panels.count && i < ARRAYSIZE(panels.windows); ++i) {
        HWND hwnd = panels.windows[i];
        RECT rect;
        if (!GetWindowRect(hwnd, &rect) || !IsWindowVisible(hwnd)) continue;
        // The arrow can point either way near an edge. Its tip must stay at
        // the intended pixel, regardless of caption dimensions and DPI.
        if (min(labs(rect.left - x), labs(rect.right - x)) > 2 ||
            min(labs(rect.top - y), labs(rect.bottom - y)) > 2) continue;
        if ((GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & flags) != flags || GetActiveWindow() == hwnd ||
            SendMessageW(hwnd, WM_NCHITTEST, 0, MAKELPARAM(x, y)) != HTTRANSPARENT ||
            SendMessageW(hwnd, WM_MOUSEACTIVATE, (WPARAM)hwnd, MAKELPARAM(HTCLIENT, WM_LBUTTONDOWN)) != MA_NOACTIVATE)
            return NULL;
        return hwnd;
    }
    return NULL;
}

static void pump(DWORD milliseconds) {
    ULONGLONG until = GetTickCount64() + milliseconds;
    while (GetTickCount64() < until) {
        MSG message;
        while (PeekMessageW(&message, NULL, 0, 0, PM_REMOVE)) {
            TranslateMessage(&message);
            DispatchMessageW(&message); // Runs the real SetTimer callback.
        }
        Sleep(10);
    }
}

static int exercise(int w, int h) {
    SoftConnectPointer points[] = {
        {0.25, 0.25, 0x167ada, {'A', 0}},
        {0.95, 0.95, 0x199c64, {'B', 0}},
    };
    CHECK(soft_connect_pointers_render(w, h, NULL, 0));
    CHECK(!soft_connect_pointers_render(w, h / 2, points, 1));
    CHECK(snapshot().count == 0);
    CHECK(soft_connect_pointers_render(w, h, points, 2));
    pump(100);
    Panels both = snapshot();
    CHECK(both.count == 2);
    HWND first = pointer_at(both, (int)((w - 1) * 0.25 + 0.5), (int)((h - 1) * 0.25 + 0.5));
    HWND second = pointer_at(both, (int)((w - 1) * 0.95 + 0.5), (int)((h - 1) * 0.95 + 0.5));
    CHECK(first && second && first != second);

    points[0].x = points[0].y = 0.5;
    CHECK(soft_connect_pointers_render(w, h, points, 1));
    pump(300);
    CHECK(!IsWindow(second) && snapshot().count == 1);
    CHECK(pointer_at(snapshot(), w / 2, h / 2) == first);
    pump(3000);
    CHECK(!IsWindow(first) && snapshot().count == 0);

    CHECK(soft_connect_pointers_render(w, h, points, 1));
    CHECK(snapshot().count == 1);
    CHECK(soft_connect_pointers_render(w, h, NULL, 0));
    CHECK(snapshot().count == 0);
    CHECK(soft_connect_pointers_render(w, h, points, 2));
    CHECK(snapshot().count == 2);
    soft_connect_pointers_clear();
    CHECK(snapshot().count == 0);
    puts("PASS Win32 pointers: positions, click-through, removal, expiry and clear");
    return 0;
}

int main(void) {
    DISPLAYCONFIG_PATH_INFO paths[2];
    DISPLAYCONFIG_MODE_INFO modes[8];
    UINT32 path_count = ARRAYSIZE(paths), mode_count = ARRAYSIZE(modes);
    LONG status = QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &path_count, paths, &mode_count, modes, NULL);
    if (status != ERROR_SUCCESS || path_count != 1 || GetSystemMetrics(SM_CMONITORS) != 1) {
        fprintf(stderr, "SKIP Win32 pointers: need one interactive display (status %ld)\n", status);
        return 77;
    }
    int result = exercise(GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    soft_connect_pointers_clear();
    return result;
}
