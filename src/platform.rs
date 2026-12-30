use std::path::Path;

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
pub fn is_elevated() -> bool {
    use windows_sys::Win32::UI::Shell::IsUserAnAdmin;
    unsafe { IsUserAnAdmin() != 0 }
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    true
}


// ---------------- system tray ----------------

#[cfg(windows)]
static TRAY_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
#[cfg(windows)]
static MAIN_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
#[cfg(windows)]
const TRAY_ICON_ID: u32 = 1;
#[cfg(windows)]
const TRAY_CALLBACK_MSG: u32 = 0x8001; // WM_APP + 1
#[cfg(windows)]
const TRAY_CMD_OPEN: u32 = 1;
#[cfg(windows)]
const TRAY_CMD_EXIT: u32 = 2;

/// Spawn the tray-icon thread: registers a hidden message window,
/// adds the notification-area icon and pumps messages until quit.
#[cfg(windows)]
pub fn init_tray() {
    std::thread::spawn(|| unsafe {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::Shell::{
            ExtractIconExW, Shell_NotifyIconW, NOTIFYICONDATAW, NIF_ICON, NIF_MESSAGE, NIF_TIP,
            NIM_ADD,
        };
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DispatchMessageW, GetMessageW, LoadCursorW, RegisterClassW,
            TranslateMessage, MSG, WNDCLASSW, IDC_ARROW, WM_APP,
        };

        let hinstance = GetModuleHandleW(std::ptr::null());
        let class_name = wide("SwitchHostsNativeTray");

        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(tray_wndproc);
        wc.hInstance = hinstance;
        wc.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
        wc.lpszClassName = class_name.as_ptr();
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            -3isize as HWND, // HWND_MESSAGE
            std::ptr::null_mut(),
            hinstance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }
        TRAY_HWND.store(hwnd as isize, std::sync::atomic::Ordering::SeqCst);

        // icon from our own exe resource (embedded via winresource)
        let mut icon: windows_sys::Win32::UI::WindowsAndMessaging::HICON = std::ptr::null_mut();
        if let Ok(exe) = std::env::current_exe() {
            let exe_w = wide(&exe.to_string_lossy());
            let mut large: [windows_sys::Win32::UI::WindowsAndMessaging::HICON; 1] =
                [std::ptr::null_mut()];
            if ExtractIconExW(exe_w.as_ptr(), 0, large.as_mut_ptr(), std::ptr::null_mut(), 1) > 0 {
                icon = large[0];
            }
        }
        if icon.is_null() {
            icon = LoadCursorW(std::ptr::null_mut(), IDC_ARROW); // fallback shape; rarely used
        }

        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ICON_ID;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_APP + 1;
        nid.hIcon = icon;
        for (i, c) in wide("SwitchHosts Native").iter().take(127).enumerate() {
            nid.szTip[i] = *c;
        }
        Shell_NotifyIconW(NIM_ADD, &mut nid);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

#[cfg(not(windows))]
pub fn init_tray() {}

#[cfg(windows)]
unsafe extern "system" fn tray_wndproc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    _wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::Shell::Shell_NotifyIconW;
    use windows_sys::Win32::UI::Shell::NOTIFYICONDATAW;
    use windows_sys::Win32::UI::Shell::NIM_DELETE;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, PostMessageW,
        SetForegroundWindow, TrackPopupMenu, MF_SEPARATOR, MF_STRING, TPM_RETURNCMD,
        TPM_RIGHTBUTTON, WM_NULL,
    };
    use windows_sys::Win32::Foundation::POINT;
    if msg == TRAY_CALLBACK_MSG {
        match lparam as u32 {
            // left click / double click: bring the window back
            0x0202 | 0x0203 => {
                show_main_window();
            }
            // right click: context menu
            0x0205 => {
                SetForegroundWindow(hwnd);
                let menu = CreatePopupMenu();
                AppendMenuW(menu, MF_STRING, TRAY_CMD_OPEN as usize, wide("打开主窗口").as_ptr());
                AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                AppendMenuW(menu, MF_STRING, TRAY_CMD_EXIT as usize, wide("退出").as_ptr());
                let mut pt: POINT = std::mem::zeroed();
                GetCursorPos(&mut pt);
                let cmd = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    pt.x,
                    pt.y,
                    0,
                    hwnd,
                    std::ptr::null(),
                );
                DestroyMenu(menu);
                PostMessageW(hwnd, WM_NULL, 0, 0);
                match cmd as u32 {
                    TRAY_CMD_OPEN => show_main_window(),
                    TRAY_CMD_EXIT => {
                        let _ = slint::invoke_from_event_loop(|| {
                            let _ = slint::quit_event_loop();
                        });
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        return 0;
    }
    if msg == 0x0010 {
        // WM_CLOSE on the hidden tray window: delete icon and stop pumping
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ICON_ID;
        Shell_NotifyIconW(NIM_DELETE, &mut nid);
        let _ = Shell_NotifyIconW;
        windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
        return 0;
    }
    windows_sys::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, msg, _wparam, lparam)
}

/// Hide the main window (stays reachable through the tray icon).
#[cfg(windows)]
pub fn hide_main_window() -> bool {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
    let hwnd = find_main_hwnd(true);
    if hwnd == 0 {
        return false;
    }
    unsafe { ShowWindow(hwnd as HWND, SW_HIDE) != 0 }
}

#[cfg(not(windows))]
pub fn hide_main_window() -> bool {
    false
}

/// Restore and focus the main window (e.g. from the tray icon).
#[cfg(windows)]
pub fn show_main_window() {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetForegroundWindow, ShowWindow, SW_RESTORE,
    };
    let hwnd = find_main_hwnd(false);
    if hwnd != 0 {
        unsafe {
            ShowWindow(hwnd as HWND, SW_RESTORE);
            SetForegroundWindow(hwnd as HWND);
        }
    }
}

#[cfg(not(windows))]
pub fn show_main_window() {}

/// Find the process's main top-level window. With visible_only it picks the
/// visible one; otherwise the largest-area window (works while hidden).
#[cfg(windows)]
fn find_main_hwnd(visible_only: bool) -> isize {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindow;

    let cached = MAIN_HWND.load(std::sync::atomic::Ordering::SeqCst);
    if cached != 0 && unsafe { IsWindow(cached as HWND) != 0 } {
        return cached;
    }

    let hwnd = unsafe { enum_main_windows_pick(visible_only) };
    if hwnd == 0 {
        return 0;
    }
    if hwnd != 0 {
        MAIN_HWND.store(hwnd, std::sync::atomic::Ordering::SeqCst);
    }
    hwnd
}

#[cfg(windows)]
unsafe fn enum_main_windows_pick(visible_only: bool) -> isize {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible,
    };
    static BEST_VISIBLE: std::sync::atomic::AtomicIsize =
        std::sync::atomic::AtomicIsize::new(0);
    static BEST_VISIBLE_AREA: std::sync::atomic::AtomicI64 =
        std::sync::atomic::AtomicI64::new(0);
    static BEST_ANY: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
    static BEST_ANY_AREA: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
    BEST_VISIBLE.store(0, std::sync::atomic::Ordering::SeqCst);
    BEST_VISIBLE_AREA.store(0, std::sync::atomic::Ordering::SeqCst);
    BEST_ANY.store(0, std::sync::atomic::Ordering::SeqCst);
    BEST_ANY_AREA.store(0, std::sync::atomic::Ordering::SeqCst);
    unsafe extern "system" fn cb(
        hwnd: HWND,
        _l: windows_sys::Win32::Foundation::LPARAM,
    ) -> windows_sys::core::BOOL {
        let mut pid: u32 = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid != std::process::id() {
            return 1;
        }
        let mut rect = windows_sys::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            return 1;
        }
        let area = ((rect.right - rect.left) as i64) * ((rect.bottom - rect.top) as i64);
        // ignore tiny helper windows so only the real app window is a candidate
        if area < 300 * 200 {
            return 1;
        }
        let visible = unsafe { IsWindowVisible(hwnd) != 0 };
        if visible && area > BEST_VISIBLE_AREA.load(std::sync::atomic::Ordering::SeqCst) {
            BEST_VISIBLE_AREA.store(area, std::sync::atomic::Ordering::SeqCst);
            BEST_VISIBLE.store(hwnd as isize, std::sync::atomic::Ordering::SeqCst);
        }
        if area > BEST_ANY_AREA.load(std::sync::atomic::Ordering::SeqCst) {
            BEST_ANY_AREA.store(area, std::sync::atomic::Ordering::SeqCst);
            BEST_ANY.store(hwnd as isize, std::sync::atomic::Ordering::SeqCst);
        }
        1
    }
    unsafe { EnumWindows(Some(cb), 0) };
    let best_visible = BEST_VISIBLE.load(std::sync::atomic::Ordering::SeqCst);
    let best_any = BEST_ANY.load(std::sync::atomic::Ordering::SeqCst);
    if visible_only {
        best_visible
    } else if best_visible != 0 {
        best_visible
    } else {
        best_any
    }
}

#[cfg(windows)]
pub fn remove_tray_icon() {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NOTIFYICONDATAW, NIM_DELETE};
    use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;
    let hwnd = TRAY_HWND.load(std::sync::atomic::Ordering::SeqCst);
    if hwnd == 0 {
        return;
    }
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd as HWND;
        nid.uID = TRAY_ICON_ID;
        Shell_NotifyIconW(NIM_DELETE, &mut nid);
        PostMessageW(hwnd as HWND, 0x0010, 0, 0); // WM_CLOSE ends the tray thread
    }
    TRAY_HWND.store(0, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(not(windows))]
pub fn remove_tray_icon() {}

/// Center the main window, retrying until winit has actually mapped it
/// (window creation is asynchronous after show()).
#[cfg(windows)]
pub fn center_main_window_with_retry() {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowRect, SetWindowPos, SWP_NOZORDER, SWP_NOSIZE,
    };

    let timer: &'static slint::Timer = Box::leak(Box::new(slint::Timer::default()));
    let attempts: &'static std::cell::Cell<u32> =
        Box::leak(Box::new(std::cell::Cell::new(0u32)));
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(100),
        move || {
            let n = attempts.get();
            attempts.set(n + 1);
            if n > 40 {
                timer.stop();
                return;
            }
            let hwnd = find_main_hwnd(true) as HWND;
            if hwnd.is_null() {
                return;
            }
            let mut rect = unsafe { std::mem::zeroed() };
            if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
                return;
            }
            let ww = rect.right - rect.left;
            let wh = rect.bottom - rect.top;
            // wait until the real app window is mapped (helpers are tiny)
            if ww < 300 || wh < 200 {
                return;
            }
            unsafe {
                let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                let mut mi: MONITORINFO = std::mem::zeroed();
                mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                if GetMonitorInfoW(hmon, &mut mi) == 0 {
                    timer.stop();
                    return;
                }
                let x = mi.rcWork.left + ((mi.rcWork.right - mi.rcWork.left) - ww) / 2;
                let y = mi.rcWork.top + ((mi.rcWork.bottom - mi.rcWork.top) - wh) / 2;
                SetWindowPos(hwnd, std::ptr::null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
            }
            timer.stop();
        },
    );
}

#[cfg(not(windows))]
pub fn center_main_window_with_retry() {}

#[cfg(not(windows))]
pub fn center_main_window() {}

/// Local timezone offset in minutes (local = UTC + offset).
#[cfg(windows)]
pub fn utc_offset_minutes() -> i32 {
    use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    unsafe {
        let mut tzi: TIME_ZONE_INFORMATION = std::mem::zeroed();
        let result = GetTimeZoneInformation(&mut tzi);
        let mut bias = tzi.Bias as i32;
        if result == 1 {
            bias += tzi.StandardBias as i32;
        } else if result == 2 {
            bias += tzi.DaylightBias as i32;
        }
        -bias
    }
}

#[cfg(not(windows))]
pub fn utc_offset_minutes() -> i32 {
    0
}

/// Relaunch the current exe as administrator with the same arguments.
/// Returns Ok when the new process was launched (caller should exit),
/// Err when the user cancelled UAC or the launch failed.
#[cfg(windows)]
pub fn relaunch_elevated(args: &[String]) -> Result<(), String> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let exe = std::env::current_exe().map_err(|e| format!("无法定位程序自身：{e}"))?;
    let exe_str = exe.to_string_lossy().to_string();
    let params = args.join(" ");
    let dir = exe
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    let verb = wide("runas");
    let file = wide(&exe_str);
    let params_w = wide(&params);
    let dir_w = wide(&dir);

    unsafe {
        let hr = CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        );
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = if params.is_empty() {
            std::ptr::null()
        } else {
            params_w.as_ptr()
        };
        info.lpDirectory = if dir.is_empty() {
            std::ptr::null()
        } else {
            dir_w.as_ptr()
        };
        info.nShow = SW_SHOWNORMAL;

        let launched = ShellExecuteExW(&mut info);
        if hr >= 0 {
            CoUninitialize();
        }
        if launched == 0 {
            let code = GetLastError();
            if code == 1223 {
                return Err("已取消管理员授权".into());
            }
            return Err(format!("无法以管理员身份重启（错误码 {code}）"));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
pub fn relaunch_elevated(_args: &[String]) -> Result<(), String> {
    Ok(())
}

#[cfg(windows)]
pub fn run_elevated_apply(payload: &Path, hosts: &Path) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED};
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, WaitForSingleObject, INFINITE,
    };
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SHELLEXECUTEINFOW, SEE_MASK_NOCLOSEPROCESS, SEE_MASK_NOASYNC,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let exe = std::env::current_exe().map_err(|e| format!("无法定位程序自身：{e}"))?;
    let exe_str = exe.to_string_lossy().to_string();
    let params = format!(
        "--elevated-apply \"{}\" \"{}\"",
        payload.to_string_lossy(),
        hosts.to_string_lossy()
    );
    let dir = exe
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    let verb = wide("runas");
    let file = wide(&exe_str);
    let params_w = wide(&params);
    let dir_w = wide(&dir);

    unsafe {
        let hr = CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        );
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params_w.as_ptr();
        info.lpDirectory = if dir.is_empty() {
            std::ptr::null()
        } else {
            dir_w.as_ptr()
        };
        info.nShow = SW_HIDE;

        let launched = ShellExecuteExW(&mut info);
        if launched == 0 {
            let code = GetLastError();
            if hr >= 0 {
                CoUninitialize();
            }
            if code == ERROR_CANCELLED {
                return Err("已取消管理员授权，系统 Hosts 未更改".into());
            }
            return Err(format!("无法启动管理员写入进程（错误码 {code}）"));
        }

        let mut exit_code: u32 = 1;
        if !info.hProcess.is_null() {
            WaitForSingleObject(info.hProcess, INFINITE);
            GetExitCodeProcess(info.hProcess, &mut exit_code);
            CloseHandle(info.hProcess);
        }
        if hr >= 0 {
            CoUninitialize();
        }
        if exit_code == 0 {
            Ok(())
        } else {
            Err("写入系统 Hosts 失败，请确认已在 UAC 提示中允许".into())
        }
    }
}

#[cfg(not(windows))]
pub fn run_elevated_apply(_payload: &Path, _hosts: &Path) -> Result<(), String> {
    Err("当前平台不支持提权写入".into())
}

#[cfg(windows)]
pub fn show_error(title: &str, message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    let title_w = wide(title);
    let message_w = wide(message);
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            message_w.as_ptr(),
            title_w.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(windows))]
pub fn show_error(title: &str, message: &str) {
    eprintln!("{title}: {message}");
}
