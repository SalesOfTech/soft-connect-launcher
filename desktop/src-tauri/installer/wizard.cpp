// x86 Unicode NSIS plug-in. All exports run on the wizard UI thread with /NOUNLOAD.
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0601
#endif
#ifndef UNICODE
#define UNICODE
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <commctrl.h>
#include <cstring>
#include <cwchar>
#include <strsafe.h>

namespace {
static_assert(sizeof(void*) == 4 && sizeof(wchar_t) == 2, "Requires x86 Unicode NSIS");

// NSIS owns stack entries allocated with GlobalAlloc, including the result.
struct Entry {
    Entry* next;
    wchar_t text[1];
};

template<size_t N>
bool pop(Entry** stack, wchar_t (&text)[N]) {
    if (!stack || !*stack) return false;
    Entry* entry = *stack;
    *stack = entry->next;
    const bool valid = SUCCEEDED(StringCchCopyW(text, N, entry->text));
    GlobalFree(entry);
    return valid;
}

void push(Entry** stack, int capacity, const wchar_t* text) {
    if (!stack || capacity < 8 || capacity > 1048576) return;
    const auto count = static_cast<SIZE_T>(capacity);
    auto* entry = static_cast<Entry*>(GlobalAlloc(GPTR, sizeof(Entry) + count * sizeof(wchar_t)));
    if (!entry) return;
    StringCchCopyW(entry->text, count, text);
    entry->next = *stack;
    *stack = entry;
}

struct Handle {
    HANDLE value = nullptr;
    Handle() = default;
    Handle(const Handle&) = delete;
    Handle& operator=(const Handle&) = delete;
    void reset() {
        if (value && value != INVALID_HANDLE_VALUE) CloseHandle(value);
        value = nullptr;
    }
    ~Handle() { reset(); }
};

struct Session {
    Handle child, input, output;
    HWND owner = nullptr;
    HWND progress = nullptr;
    ULONGLONG trackBy = 0;
    int last = -1;
    bool install = false;
    bool waiting = false;
    bool subclassed = false;
#ifdef CONNECT_WIZARD_TEST
    int failure = 83; // No active session at Finish.
#endif
} app;

// Keep the first failed stage across timer teardown until the smoke harness
// calls Finish. Production only returns the native wizard fallback.
bool failStage(int code) {
#ifdef CONNECT_WIZARD_TEST
    if (app.failure == 83) app.failure = code;
#else
    (void)code;
#endif
    return false;
}

const UINT_PTR timerId = reinterpret_cast<UINT_PTR>(&app);
LRESULT CALLBACK wizardProc(HWND, UINT, WPARAM, LPARAM, UINT_PTR, DWORD_PTR);

bool localWindow(HWND window) {
    DWORD pid = 0;
    return window && GetWindowThreadProcessId(window, &pid) == GetCurrentThreadId()
        && pid == GetCurrentProcessId();
}

bool accessibleSession() {
    HIGHCONTRASTW contrast{};
    contrast.cbSize = sizeof(contrast);
    if (!SystemParametersInfoW(SPI_GETHIGHCONTRAST, sizeof(contrast), &contrast, 0)
        || (contrast.dwFlags & HCF_HIGHCONTRASTON)) return false;
#ifndef CONNECT_WIZARD_TEST
    Handle token;
    TOKEN_ELEVATION elevation{};
    DWORD size = 0;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token.value)
        || !GetTokenInformation(token.value, TokenElevation, &elevation, sizeof(elevation), &size)
        || elevation.TokenIsElevated) return false;
#endif
    return true;
}

bool startChild(const wchar_t* language) {
    // Resolve only the executable packaged alongside this DLL in $PLUGINSDIR.
#ifdef CONNECT_WIZARD_TEST
    constexpr wchar_t name[] = L"connect-setup-test.exe";
#else
    constexpr wchar_t name[] = L"connect-setup-prompt.exe";
#endif
    HMODULE module = nullptr;
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
        GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, reinterpret_cast<LPCWSTR>(&app), &module))
        return false;
    wchar_t directory[MAX_PATH]{}, path[MAX_PATH]{}, command[MAX_PATH + 32]{};
    const DWORD length = GetModuleFileNameW(module, directory, MAX_PATH);
    if (!length || length >= MAX_PATH) return false;
    wchar_t* slash = wcsrchr(directory, L'\\');
    if (!slash) return false;
    *slash = L'\0';
    if (FAILED(StringCchPrintfW(path, MAX_PATH, L"%ls\\%ls", directory, name))
        || FAILED(StringCchPrintfW(command, ARRAYSIZE(command), L"\"%ls\" --%ls %ls",
            path, app.install ? L"install" : L"remove", language))) return false;
    const DWORD attributes = GetFileAttributesW(path);
    if (attributes == INVALID_FILE_ATTRIBUTES ||
        (attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT))) return false;

    Handle childIn, childOut, childErr;
    SECURITY_ATTRIBUTES security{sizeof(SECURITY_ATTRIBUTES), nullptr, TRUE};
    DWORD mode = PIPE_NOWAIT;
    if (!CreatePipe(&childIn.value, &app.input.value, &security, 4096)
        || !SetHandleInformation(app.input.value, HANDLE_FLAG_INHERIT, 0)
        || !SetNamedPipeHandleState(app.input.value, &mode, nullptr, nullptr)
        || !CreatePipe(&app.output.value, &childOut.value, &security, 4096)
        || !SetHandleInformation(app.output.value, HANDLE_FLAG_INHERIT, 0)) return false;
    childErr.value = CreateFileW(L"NUL", GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
        &security, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (childErr.value == INVALID_HANDLE_VALUE) return false;

    STARTUPINFOEXW startup{};
    startup.StartupInfo.cb = sizeof(startup);
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = childIn.value;
    startup.StartupInfo.hStdOutput = childOut.value;
    startup.StartupInfo.hStdError = childErr.value;
    HANDLE inherited[] = {childIn.value, childOut.value, childErr.value};
    SIZE_T bytes = 0;
    InitializeProcThreadAttributeList(nullptr, 1, 0, &bytes);
    if (!bytes) return false;
    auto* list = static_cast<LPPROC_THREAD_ATTRIBUTE_LIST>(HeapAlloc(GetProcessHeap(), 0, bytes));
    if (!list) return false;
    PROCESS_INFORMATION process{};
    if (InitializeProcThreadAttributeList(list, 1, 0, &bytes)) {
        startup.lpAttributeList = list;
        if (UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, inherited,
            sizeof(inherited), nullptr, nullptr) && CreateProcessW(path, command, nullptr, nullptr,
            TRUE, EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW, nullptr, directory,
            &startup.StartupInfo, &process)) {
            CloseHandle(process.hThread);
            app.child.value = process.hProcess;
        }
        DeleteProcThreadAttributeList(list);
    }
    HeapFree(GetProcessHeap(), 0, list);
    return app.child.value != nullptr;
}

bool running() {
    return app.child.value && WaitForSingleObject(app.child.value, 0) == WAIT_TIMEOUT;
}

bool sendLine(const char* line) {
    const DWORD size = static_cast<DWORD>(strlen(line));
    DWORD written = 0;
    return app.input.value && WriteFile(app.input.value, line, size, &written, nullptr)
        && written == size;
}

// Poll just this helper, never dispatch nested page navigation. Read queued
// bytes even after process exit: Cancel/Close may be the last thing it wrote.
using Line = char[16];
bool receive(Line& line, ULONGLONG deadline = 0) {
    size_t count = 0;
    while (app.child.value && localWindow(app.owner)) {
        if (deadline && GetTickCount64() >= deadline) return false;
        DWORD available = 0;
        if (!PeekNamedPipe(app.output.value, nullptr, 0, nullptr, &available, nullptr)) return false;
        if (available) {
            char ch = 0;
            DWORD copied = 0;
            if (!ReadFile(app.output.value, &ch, 1, &copied, nullptr) || copied != 1) return false;
            if (ch == '\n') {
                line[count] = '\0';
                return count != 0;
            }
            if (ch < 'a' || ch > 'z' || count >= sizeof(line) - 1) return false;
            line[count++] = ch;
            continue;
        }
        const DWORD event = MsgWaitForMultipleObjectsEx(1, &app.child.value, 40,
            QS_PAINT | QS_SENDMESSAGE, MWMO_INPUTAVAILABLE);
        if (event == WAIT_FAILED) return false;
        if (event == WAIT_OBJECT_0) {
            if (!PeekNamedPipe(app.output.value, nullptr, 0, nullptr, &available, nullptr)
                || !available) return false;
        } else {
            MSG msg{};
            if (PeekMessageW(&msg, nullptr, WM_PAINT, WM_PAINT, PM_REMOVE)) {
                if (msg.message == WM_QUIT) {
                    PostQuitMessage(static_cast<int>(msg.wParam));
                    return false;
                }
                DispatchMessageW(&msg);
            }
        }
    }
    return false;
}

void reset(bool restore, bool userFinished = false) {
    const HWND owner = app.owner;
    const bool hidden = app.subclassed;
    app.owner = app.progress = nullptr;
    app.subclassed = false;
    if (hidden) {
        KillTimer(owner, timerId);
        RemoveWindowSubclass(owner, wizardProc, timerId);
    }
    if (app.child.value) sendLine("stop\n");
    app.input.reset();
    app.output.reset();
    // Let a closing helper release its executable before NSIS deletes
    // $PLUGINSDIR. Never wait here from a timer, a fallback or a window message.
    if (userFinished && app.child.value) WaitForSingleObject(app.child.value, 1800);
    app.child.reset();
    if (hidden && restore && localWindow(owner)) ShowWindow(owner, SW_SHOW);
}

bool validProgress(HWND bar) {
    wchar_t type[64]{};
    return localWindow(bar) && IsChild(app.owner, bar)
        && GetClassNameW(bar, type, ARRAYSIZE(type)) && !lstrcmpiW(type, PROGRESS_CLASSW);
}

bool trackExpired() {
    return !app.progress && GetTickCount64() >= app.trackBy;
}

bool trackProgress() {
    DWORD pending = 0;
    if (!running()) return failStage(88);
    if (!PeekNamedPipe(app.output.value, nullptr, 0, nullptr, &pending, nullptr)) return failStage(89);
    if (pending) return failStage(90);
    if (!app.progress) return !trackExpired() || failStage(84);
    if (!validProgress(app.progress)) return failStage(86);
    PBRANGE range{};
    SendMessageW(app.progress, PBM_GETRANGE, 0, reinterpret_cast<LPARAM>(&range));
    const LONGLONG pos = SendMessageW(app.progress, PBM_GETPOS, 0, 0);
    if (range.iHigh <= range.iLow || pos < range.iLow || pos > range.iHigh) return failStage(87);
    const LONGLONG span = static_cast<LONGLONG>(range.iHigh) - range.iLow;
    const int percent = pos == range.iHigh ? 99 : static_cast<int>((pos - range.iLow) * 100 / span);
    // A nonblocking pipe and at most 100 messages, even if the native bar resets.
    if (percent <= app.last) return true;
    app.last = percent;
    char line[16]{};
    if (FAILED(StringCchPrintfA(line, ARRAYSIZE(line), "progress %d\n", percent))
        || !sendLine(line)) return failStage(91);
    return true;
}

bool finishChoice(Line& line) {
    DWORD pending = 0;
    if (trackExpired()) return failStage(84);
    if (!running()) return failStage(92);
    if (!PeekNamedPipe(app.output.value, nullptr, 0, nullptr, &pending, nullptr)) return failStage(93);
    if (pending) return failStage(94);
    if (!sendLine("done\n")) return failStage(95);
    const ULONGLONG deadline = GetTickCount64() + 10000;
    if (!receive(line, deadline)) return failStage(GetTickCount64() >= deadline ? 96 : 97);
    if (strcmp(line, "shown")) return failStage(98);
    if (!receive(line) || (strcmp(line, "close") && (!app.install || strcmp(line, "launch"))))
        return failStage(99);
    return true;
}

LRESULT CALLBACK wizardProc(HWND window, UINT message, WPARAM w, LPARAM l, UINT_PTR, DWORD_PTR) {
    if (window == app.owner) {
        if (message == WM_WINDOWPOSCHANGING && l) {
            auto* pos = reinterpret_cast<WINDOWPOS*>(l);
            pos->flags = (pos->flags & ~static_cast<UINT>(SWP_SHOWWINDOW)) | SWP_NOACTIVATE;
        } else if (message == WM_TIMER && w == timerId) {
            if (!app.waiting && !trackProgress()) reset(true);
            return 0;
        } else if (message == WM_NCDESTROY) {
            reset(false);
        }
    }
    return DefSubclassProc(window, message, w, l);
}

const wchar_t* begin(HWND owner, const wchar_t* action, const wchar_t* language) {
    if (!localWindow(owner) || !accessibleSession()
        || (wcscmp(action, L"install") && wcscmp(action, L"remove"))
        || (wcscmp(language, L"1033") && wcscmp(language, L"1049") && wcscmp(language, L"1029")))
        return L"native";
    app.owner = owner;
    app.install = !wcscmp(action, L"install");
    Line line{};
    if (!startChild(language) || !receive(line, GetTickCount64() + 25000)
        || strcmp(line, "ready") || !receive(line)) return L"native";
    if (!strcmp(line, "cancel")) return L"cancel";
    if (strcmp(line, "proceed") || !running()
        || !SetWindowSubclass(owner, wizardProc, timerId, 0)) return L"native";
    app.subclassed = true;
    app.trackBy = GetTickCount64() + 6000;
    app.last = -1;
    if (!SetTimer(owner, timerId, 150, nullptr)) return L"native";
    ShowWindow(owner, SW_HIDE);
    return app.subclassed ? L"proceed" : L"native";
}
} // namespace

#define NSIS_EXPORT extern "C" __declspec(dllexport) void __cdecl

NSIS_EXPORT Start(HWND owner, int capacity, wchar_t*, Entry** stack, void*) {
    wchar_t action[16]{}, language[16]{};
    const bool hasAction = pop(stack, action);
    const bool hasLanguage = pop(stack, language);
    if (app.waiting || app.owner || !hasAction || !hasLanguage) {
        push(stack, capacity, L"native");
        return;
    }
    app.waiting = true;
#ifdef CONNECT_WIZARD_TEST
    app.failure = 83;
#endif
    const wchar_t* result = begin(owner, action, language);
    if (wcscmp(result, L"proceed")) reset(true, !wcscmp(result, L"cancel"));
    app.waiting = false;
    push(stack, capacity, result);
}

NSIS_EXPORT Track(HWND owner, int, wchar_t*, Entry** stack, void*) {
    wchar_t value[32]{};
    const bool supplied = pop(stack, value);
    if (app.waiting || !app.subclassed || app.owner != owner) return;
    if (trackExpired()) {
        failStage(84);
        return reset(true);
    }
    wchar_t* end = nullptr;
    app.progress = reinterpret_cast<HWND>(wcstoul(value, &end, 0));
    if (!supplied || !end || *end || !app.progress) {
        failStage(85);
        return reset(true);
    }
    if (!trackProgress()) reset(true);
}

NSIS_EXPORT Finish(HWND owner, int capacity, wchar_t*, Entry** stack, void*) {
    const wchar_t* result = L"native";
    if (!app.waiting && app.subclassed && app.owner == owner) {
        app.waiting = true;
        KillTimer(owner, timerId);
        Line line{};
        if (finishChoice(line)) result = !strcmp(line, "close") ? L"close" : L"launch";
        const bool fallback = !wcscmp(result, L"native");
        reset(fallback, !fallback);
        app.waiting = false;
    }
#ifdef CONNECT_WIZARD_TEST
    wchar_t diagnostic[4]{};
    if (!wcscmp(result, L"native") &&
        SUCCEEDED(StringCchPrintfW(diagnostic, ARRAYSIZE(diagnostic), L"%d", app.failure)))
        result = diagnostic;
#endif
    push(stack, capacity, result);
}

NSIS_EXPORT Stop(HWND owner, int, wchar_t*, Entry**, void*) {
    if (app.owner == owner) reset(true);
}
