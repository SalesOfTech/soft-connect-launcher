use std::cell::{Cell, RefCell};
use std::rc::Rc;
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::core::{w, Interface, Owned, Result, HRESULT, HSTRING, PCWSTR, PWSTR};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    System::{
        Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
        LibraryLoader::GetModuleHandleW,
        Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE},
    },
    UI::{HiDpi::*, WindowsAndMessaging::*},
};

const NEXT: i32 = 10;
const CANCEL: i32 = 11;
const MISSING: i32 = 20;
const FALLBACK: i32 = 21;
const STARTUP: usize = 1;

extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // All events run on this one STA. Close never counts as consent.
    unsafe {
        match msg {
            WM_CLOSE => PostQuitMessage(CANCEL),
            WM_TIMER if w.0 == STARTUP => PostQuitMessage(FALLBACK),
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
    controller: &ICoreWebView2Controller,
    content: &str,
    check: bool,
) -> Result<()> {
    let mut bounds = RECT::default();
    GetClientRect(hwnd, &mut bounds)?;
    controller.SetBounds(bounds)?;
    controller.SetIsVisible(true)?;
    controller
        .cast::<ICoreWebView2Controller4>()?
        .SetAllowExternalDrop(false)?;
    let web = controller.CoreWebView2()?;
    let settings = web.Settings()?;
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

    // NavigateToString uses about:blank. No subsequent navigation, new windows,
    // command bridge or access to the profile of the installed app is allowed.
    let mut token = 0;
    let first = Cell::new(true);
    web.add_NavigationStarting(
        &NavigationStartingEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                let mut uri = PWSTR::null();
                let allowed = first.replace(false)
                    && args.Uri(&mut uri).is_ok()
                    && CoTaskMemPWSTR::from(uri).to_string() == "about:blank";
                args.SetCancel(!allowed)?;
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
            PostQuitMessage(FALLBACK);
            Ok(())
        })),
        &mut token,
    )?;
    let ready = Cell::new(false);
    web.add_WebMessageReceived(
        &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut source = PWSTR::null();
            args.Source(&mut source)?;
            if CoTaskMemPWSTR::from(source).to_string() != "about:blank" {
                return Ok(());
            }
            let mut message = PWSTR::null();
            args.TryGetWebMessageAsString(&mut message)?;
            match CoTaskMemPWSTR::from(message).to_string().as_str() {
                "ready" if !ready.replace(true) => {
                    let _ = KillTimer(Some(hwnd), STARTUP);
                    if check {
                        PostQuitMessage(0);
                    } else {
                        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
                    }
                }
                "next" if ready.get() && !check => PostQuitMessage(NEXT),
                "minimize" if ready.get() && !check => {
                    let _ = ShowWindow(hwnd, SW_MINIMIZE);
                }
                "cancel" => PostQuitMessage(CANCEL),
                _ => {}
            }
            Ok(())
        })),
        &mut token,
    )?;
    web.NavigateToString(&HSTRING::from(content))
}

unsafe fn run(hwnd: HWND, content: String, data: &HSTRING, check: bool) -> Result<i32> {
    if SetTimer(Some(hwnd), STARTUP, 9000, None) == 0 {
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
            let created = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                move |status, ctrl| {
                    let Some(ctrl) = ctrl.filter(|_| status.is_ok()) else {
                        PostQuitMessage(FALLBACK);
                        return Ok(());
                    };
                    if attach(hwnd, &ctrl, &content, check).is_err() {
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
    CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), data, None, &completed)?;
    let mut msg = MSG::default();
    let result = loop {
        match GetMessageW(&mut msg, None, 0, 0).0 {
            -1 => break FALLBACK,
            0 => break msg.wParam.0 as i32,
            _ => {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    };
    if let Some(controller) = saved.borrow_mut().take() {
        let mut pid = 0;
        let _ = controller
            .CoreWebView2()
            .and_then(|web| web.BrowserProcessId(&mut pid));
        let browser = OpenProcess(PROCESS_SYNCHRONIZE, false, pid)
            .ok()
            .map(|p| Owned::new(p));
        let _ = controller.Close();
        drop(controller);
        if let Some(browser) = browser {
            let _ = WaitForSingleObject(*browser, 1500);
        }
    }
    Ok(result)
}

pub fn show(content: String, check: bool) -> i32 {
    // Never allow environment overrides to select another executable or profile.
    if std::env::vars_os().any(|(key, _)| {
        key.to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("WEBVIEW2_")
    }) {
        return FALLBACK;
    }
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
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            FALLBACK
        } else {
            let mut version = PWSTR::null();
            let result =
                match GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) {
                    Err(err) if err.code() == HRESULT::from_win32(2) => MISSING,
                    Err(_) => FALLBACK,
                    Ok(()) => {
                        drop(CoTaskMemPWSTR::from(version));
                        match create_window() {
                            Ok(hwnd) => {
                                let code =
                                    run(hwnd, content, &HSTRING::from(path.as_os_str()), check)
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
    let _ = std::fs::remove_dir_all(path);
    code
}
