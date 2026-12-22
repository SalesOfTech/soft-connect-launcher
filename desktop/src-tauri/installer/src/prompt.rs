use crate::{protocol::Phase, Mode};
use std::cell::{Cell, RefCell};
use std::io::{BufRead, Read, Write};
use std::rc::Rc;
use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::core::{w, Interface, Result, HRESULT, HSTRING, PCWSTR, PWSTR};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Storage::FileSystem::{GetFileType, FILE_TYPE_PIPE},
    System::{
        Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
        Console::{GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
        LibraryLoader::GetModuleHandleW,
    },
    UI::{HiDpi::*, Shell::SHCreateMemStream, WindowsAndMessaging::*},
};

const MISSING: i32 = 20;
const FALLBACK: i32 = 21;
const STARTUP: usize = 1;
const POLL: usize = 2;
const DOCUMENT: &str = "https://setup.invalid/prompt.html";

// Only the self-test reports which step failed. No HRESULTs, URLs, paths,
// user profile details or environment values are written to the logs.
#[derive(Clone, Copy)]
#[repr(i32)]
enum Stage {
    Environment = 30,
    Profile = 31,
    Com = 32,
    Runtime = 33,
    Window = 34,
    Timer = 35,
    Browser = 36,
    Controller = 37,
    Settings = 38,
    Handlers = 39,
    Navigate = 40,
    Resource = 41,
    Load = 42,
    Ready = 43,
    Source = 44,
    Message = 45,
    Renderer = 46,
    UnexpectedNavigation = 47,
    NavigationFailed = 48,
    ProfileCleanup = 49,
    ControllerTimeout = 50,
}

// This one-shot helper owns one STA. WM_TIMER and all WebView2 callbacks
// run on it, so a timeout identifies the outstanding asynchronous step.
thread_local! {
    static STEP: Cell<Stage> = const { Cell::new(Stage::Environment) };
    static PHASE: Cell<Phase> = const { Cell::new(Phase::Loading) };
}

// Keep blocking pipe reads off the WebView STA. An orphaned helper closes
// on EOF even while waiting for a click. No IPC message carries a path.
unsafe fn status_stream() -> Option<Receiver<String>> {
    for handle in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE] {
        if GetFileType(GetStdHandle(handle).ok()?) != FILE_TYPE_PIPE {
            return None;
        }
    }
    let (tx, rx) = sync_channel(128);
    std::thread::Builder::new()
        .spawn(move || {
            let mut input = std::io::stdin().lock();
            loop {
                let mut line = String::new();
                if input.by_ref().take(32).read_line(&mut line).is_err() || !line.ends_with('\n') {
                    return;
                }
                line.pop();
                if line == "stop" || tx.try_send(line).is_err() {
                    return;
                }
            }
        })
        .ok()?;
    Some(rx)
}

unsafe fn respond(message: &str, install: bool) -> bool {
    let mut phase = PHASE.get();
    let Some(reply) = phase.from_page(message, install) else {
        return false;
    };
    PHASE.set(phase);
    let mut output = std::io::stdout().lock();
    if writeln!(output, "{reply}")
        .and_then(|_| output.flush())
        .is_err()
    {
        PostQuitMessage(FALLBACK);
        return false;
    }
    if phase == Phase::Closed {
        PostQuitMessage(0);
    }
    true
}

extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // All events run on this one STA. Close never counts as consent.
    unsafe {
        match msg {
            WM_CLOSE => {
                if let Some(reply) = PHASE.get().dismiss() {
                    respond(reply, false);
                }
            }
            WM_TIMER if w.0 == STARTUP => {
                if matches!(STEP.get(), Stage::Controller) {
                    STEP.set(Stage::ControllerTimeout);
                }
                PostQuitMessage(FALLBACK);
            }
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
    }
    LRESULT(0)
}

unsafe fn create_window() -> Result<HWND> {
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        lpszClassName: w!("SOFT.Connect.Setup"),
        hInstance: GetModuleHandleW(None)?.into(),
        ..Default::default()
    };
    if RegisterClassW(&class) == 0 {
        return Err(windows::core::Error::from_thread());
    }
    // The local title strip owns the controls. Keep the system menu for
    // Alt+F4 and the taskbar, without a second Windows title bar.
    let style = WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX;
    let dpi = GetDpiForSystem();
    let mut size = RECT {
        right: (560 * dpi / 96) as i32,
        bottom: (320 * dpi / 96) as i32,
        ..Default::default()
    };
    AdjustWindowRectExForDpi(&mut size, style, false, Default::default(), dpi)?;
    let width = size.right - size.left;
    let height = size.bottom - size.top;
    CreateWindowExW(
        Default::default(),
        class.lpszClassName,
        w!("SOFT.Connect"),
        style,
        (GetSystemMetrics(SM_CXSCREEN) - width) / 2,
        (GetSystemMetrics(SM_CYSCREEN) - height) / 2,
        width,
        height,
        None,
        None,
        Some(class.hInstance),
        None,
    )
}

unsafe fn attach(
    hwnd: HWND,
    environment: &ICoreWebView2Environment,
    controller: &ICoreWebView2Controller,
    content: &str,
    mode: Mode,
) -> Result<()> {
    STEP.set(Stage::Settings);
    let mut bounds = RECT::default();
    GetClientRect(hwnd, &mut bounds)?;
    controller.SetBounds(bounds)?;
    controller.SetIsVisible(true)?;
    controller
        .cast::<ICoreWebView2Controller4>()?
        .SetAllowExternalDrop(false)?;
    let web = controller.CoreWebView2()?;
    let settings = web.Settings()?;
    settings.SetIsWebMessageEnabled(true)?;
    settings.SetAreDefaultContextMenusEnabled(false)?;
    settings.SetAreDefaultScriptDialogsEnabled(false)?;
    settings.SetAreDevToolsEnabled(false)?;
    settings.SetIsZoomControlEnabled(false)?;
    settings.SetIsStatusBarEnabled(false)?;
    settings.SetAreHostObjectsAllowed(false)?;
    // Require native dragging for the frameless prompt. Older runtimes use
    // the standard wizard, keeping all window controls available.
    settings
        .cast::<ICoreWebView2Settings9>()?
        .SetIsNonClientRegionSupportEnabled(true)?;
    settings
        .cast::<ICoreWebView2Settings3>()?
        .SetAreBrowserAcceleratorKeysEnabled(false)?;

    // Serve one in-memory document from a reserved, non-resolving origin.
    // No ambiguous about:blank identity or mutable HTML file on disk.
    STEP.set(Stage::Handlers);
    let mut token = 0;
    let stream = SHCreateMemStream(Some(content.as_bytes()))
        .ok_or_else(windows::core::Error::from_thread)?;
    let document = environment.CreateWebResourceResponse(
        &stream,
        200,
        w!("OK"),
        w!("Content-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff"),
    )?;
    let denied = environment.CreateWebResourceResponse(
        None,
        403,
        w!("Forbidden"),
        w!("Cache-Control: no-store"),
    )?;
    let served = Rc::new(Cell::new(false));
    let delivered = served.clone();
    web.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
    web.add_WebResourceRequested(
        &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            // Deny by default, including any requests for a favicon.
            args.SetResponse(&denied)?;
            let mut uri = PWSTR::null();
            args.Request()?.Uri(&mut uri)?;
            if !delivered.get() && CoTaskMemPWSTR::from(uri).to_string() == DOCUMENT {
                args.SetResponse(&document)?;
                delivered.set(true);
                STEP.set(Stage::Load);
            }
            Ok(())
        })),
        &mut token,
    )?;
    let first = Cell::new(true);
    web.add_NavigationStarting(
        &NavigationStartingEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                let mut uri = PWSTR::null();
                let allowed = first.replace(false)
                    && args.Uri(&mut uri).is_ok()
                    && CoTaskMemPWSTR::from(uri).to_string() == DOCUMENT;
                args.SetCancel(!allowed)?;
                if allowed {
                    STEP.set(Stage::Resource);
                } else {
                    STEP.set(Stage::UnexpectedNavigation);
                    PostQuitMessage(FALLBACK);
                }
            }
            Ok(())
        })),
        &mut token,
    )?;
    web.add_NavigationCompleted(
        &NavigationCompletedEventHandler::create(Box::new(|_, args| {
            let mut ok = windows::core::BOOL::default();
            if let Some(args) = args {
                args.IsSuccess(&mut ok)?;
            }
            if ok.as_bool() {
                STEP.set(Stage::Ready);
            } else {
                STEP.set(Stage::NavigationFailed);
                PostQuitMessage(FALLBACK);
            }
            Ok(())
        })),
        &mut token,
    )?;
    web.add_NewWindowRequested(
        &NewWindowRequestedEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                args.SetHandled(true)?;
            }
            Ok(())
        })),
        &mut token,
    )?;
    web.add_ProcessFailed(
        &ProcessFailedEventHandler::create(Box::new(|_, _| {
            STEP.set(Stage::Renderer);
            PostQuitMessage(FALLBACK);
            Ok(())
        })),
        &mut token,
    )?;
    web.add_WebMessageReceived(
        &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            STEP.set(Stage::Source);
            let mut source = PWSTR::null();
            args.Source(&mut source)?;
            if CoTaskMemPWSTR::from(source).to_string() != DOCUMENT || !served.get() {
                PostQuitMessage(FALLBACK);
                return Ok(());
            }
            STEP.set(Stage::Message);
            let mut message = PWSTR::null();
            args.TryGetWebMessageAsString(&mut message)?;
            match CoTaskMemPWSTR::from(message).to_string().as_str() {
                "ready" if PHASE.get() == Phase::Loading => {
                    let _ = KillTimer(Some(hwnd), STARTUP);
                    if mode == Mode::Check {
                        PostQuitMessage(0);
                    } else if respond("ready", false) {
                        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
                    }
                }
                "minimize" if mode != Mode::Check => {
                    let _ = ShowWindow(hwnd, SW_MINIMIZE);
                }
                line if mode != Mode::Check => {
                    respond(line, mode == Mode::Install);
                }
                _ => {}
            }
            Ok(())
        })),
        &mut token,
    )?;
    STEP.set(Stage::Navigate);
    web.Navigate(&HSTRING::from(DOCUMENT))
}

unsafe fn run(hwnd: HWND, content: String, data: &HSTRING, mode: Mode) -> Result<i32> {
    STEP.set(Stage::Timer);
    let channel = if mode == Mode::Check {
        None
    } else {
        let Some(channel) = status_stream() else {
            return Ok(FALLBACK);
        };
        if SetTimer(Some(hwnd), POLL, 65, None) == 0 {
            return Ok(FALLBACK);
        }
        Some(channel)
    };
    // Cold WebView2 profiles can take more than nine seconds to initialize.
    // The parent has a separate deadline for a hung helper (wizard.cpp).
    if SetTimer(Some(hwnd), STARTUP, 20_000, None) == 0 {
        return Ok(FALLBACK);
    }
    let saved = Rc::new(RefCell::new(None));
    let keeper = saved.clone();
    let completed =
        CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |status, env| {
            let Some(env) = env.filter(|_| status.is_ok()) else {
                PostQuitMessage(FALLBACK);
                return Ok(());
            };
            STEP.set(Stage::Controller);
            let environment = env.clone();
            let created = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                move |status, ctrl| {
                    let Some(ctrl) = ctrl.filter(|_| status.is_ok()) else {
                        PostQuitMessage(FALLBACK);
                        return Ok(());
                    };
                    if attach(hwnd, &environment, &ctrl, &content, mode).is_err() {
                        PostQuitMessage(FALLBACK);
                    }
                    *keeper.borrow_mut() = Some(ctrl);
                    Ok(())
                },
            ));
            if env.CreateCoreWebView2Controller(hwnd, &created).is_err() {
                PostQuitMessage(FALLBACK);
            }
            Ok(())
        }));
    STEP.set(Stage::Browser);
    CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), data, None, &completed)?;
    let mut msg = MSG::default();
    let result = 'pump: loop {
        match GetMessageW(&mut msg, None, 0, 0).0 {
            -1 => break FALLBACK,
            0 => break msg.wParam.0 as i32,
            _ if msg.hwnd == hwnd && msg.message == WM_TIMER && msg.wParam.0 == POLL => {
                let Some(channel) = &channel else { continue };
                loop {
                    let line = match channel.try_recv() {
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => break 'pump FALLBACK,
                        Ok(line) => line,
                    };
                    let mut phase = PHASE.get();
                    if !phase.accept_status(&line) {
                        break 'pump FALLBACK;
                    }
                    PHASE.set(phase);
                    let Some(ctrl) = saved.borrow().clone() else {
                        break 'pump FALLBACK;
                    };
                    if ctrl
                        .CoreWebView2()
                        .and_then(|web| web.PostWebMessageAsString(&HSTRING::from(line)))
                        .is_err()
                    {
                        break 'pump FALLBACK;
                    }
                }
            }
            _ => {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    };
    let _ = KillTimer(Some(hwnd), STARTUP);
    let _ = KillTimer(Some(hwnd), POLL);
    let _ = ShowWindow(hwnd, SW_HIDE);
    let controller = saved.borrow_mut().take();
    if let Some(controller) = controller {
        close_browser(controller);
    }
    Ok(result)
}

// BrowserProcessExited is issued after the child processes release the
// profile. Blocking the STA on the browser handle can prevent that shutdown.
unsafe fn close_browser(controller: ICoreWebView2Controller) {
    let exited = Rc::new(Cell::new(false));
    let signal = exited.clone();
    let mut token = 0;
    let environment = controller
        .CoreWebView2()
        .and_then(|web| web.cast::<ICoreWebView2_2>())
        .and_then(|web| web.Environment())
        .and_then(|env| env.cast::<ICoreWebView2Environment5>())
        .and_then(|env| {
            env.add_BrowserProcessExited(
                &BrowserProcessExitedEventHandler::create(Box::new(move |_, _| {
                    signal.set(true);
                    Ok(())
                })),
                &mut token,
            )?;
            Ok(env)
        });
    let _ = controller.Close();
    drop(controller);
    if let Ok(env) = environment {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut msg = MSG::default();
        while !exited.get() && std::time::Instant::now() < deadline {
            if PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message != WM_QUIT {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            } else {
                let _ = MsgWaitForMultipleObjectsEx(None, 50, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            }
        }
        let _ = env.remove_BrowserProcessExited(token);
    }
}

pub fn show(content: String, mode: Mode) -> i32 {
    let code = start(content, mode);
    if mode == Mode::Check && code == FALLBACK {
        STEP.get() as i32
    } else {
        code
    }
}

fn start(content: String, mode: Mode) -> i32 {
    // Never allow environment overrides to select another executable or profile.
    if std::env::vars_os().any(|(key, _)| {
        key.to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("WEBVIEW2_")
    }) {
        return FALLBACK;
    }
    STEP.set(Stage::Profile);
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("connect-prompt-{}-{nonce}", std::process::id()));
    if std::fs::create_dir(&path).is_err() {
        return FALLBACK;
    }
    // SAFETY: this program owns its only window, STA, message loop and profile.
    // The setup process and the installed Connect client never share handles.
    let code = unsafe {
        STEP.set(Stage::Com);
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            FALLBACK
        } else {
            STEP.set(Stage::Runtime);
            let mut version = PWSTR::null();
            let result =
                match GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) {
                    Err(err) if err.code() == HRESULT::from_win32(2) => MISSING,
                    Err(_) => FALLBACK,
                    Ok(()) => {
                        drop(CoTaskMemPWSTR::from(version));
                        STEP.set(Stage::Window);
                        match create_window() {
                            Ok(hwnd) => {
                                let code =
                                    run(hwnd, content, &HSTRING::from(path.as_os_str()), mode)
                                        .unwrap_or(FALLBACK);
                                let _ = DestroyWindow(hwnd);
                                code
                            }
                            Err(_) => FALLBACK,
                        }
                    }
                };
            CoUninitialize();
            result
        }
    };
    for _ in 0..20 {
        if std::fs::remove_dir_all(&path).is_ok() || !path.exists() {
            return code;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if code == 0 && mode == Mode::Check {
        return Stage::ProfileCleanup as i32;
    }
    code
}
