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
