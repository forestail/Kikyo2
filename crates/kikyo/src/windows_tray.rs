use std::cell::Cell;
use std::io;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::{Shell::*, WindowsAndMessaging::*};
use windows_sys::w;

const CLASS: *const u16 = w!("Kikyo2.Tray");
const CALLBACK: u32 = WM_APP + 1;
const KEY_SELECT: u32 = NIN_SELECT | 1;
const TOGGLE: usize = 1;
const EXIT: usize = 2;
const RELOAD: usize = 3;

#[derive(Clone, Copy)]
struct State {
    input_thread: u32,
    set_enabled: u32,
    stop: u32,
    taskbar_created: u32,
    enabled: bool,
    reload: Option<u32>,
}

thread_local! {
    static STATE: Cell<Option<State>> = const { Cell::new(None) };
}

pub(crate) struct Tray {
    window: isize,
    worker: Option<JoinHandle<()>>,
}

impl Tray {
    pub(crate) fn start(
        input_thread: u32,
        set_enabled: u32,
        stop: u32,
        enabled: bool,
        reload: Option<u32>,
    ) -> io::Result<Self> {
        let (ready, window) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("kikyo-tray".into())
            .spawn(move || {
                let state = State {
                    input_thread,
                    set_enabled,
                    stop,
                    taskbar_created: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
                    enabled,
                    reload,
                };
                STATE.set(Some(state));
                let hwnd = match create_window() {
                    Ok(hwnd) => hwnd,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                if ready.send(Ok(hwnd as isize)).is_ok() {
                    unsafe {
                        add_icon(hwnd, state.enabled);
                        let mut message: MSG = zeroed();
                        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                            TranslateMessage(&message);
                            DispatchMessageW(&message);
                        }
                    }
                }
                unsafe {
                    if IsWindow(hwnd) != 0 {
                        DestroyWindow(hwnd);
                    }
                    UnregisterClassW(CLASS, GetModuleHandleW(null_mut()));
                }
            })?;
        match window.recv() {
            Ok(Ok(window)) => Ok(Self {
                window,
                worker: Some(worker),
            }),
            result => {
                let _ = worker.join();
                Err(result.map_or_else(io::Error::other, |result| result.unwrap_err()))
            }
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            PostMessageW(self.window as HWND, WM_CANCELMODE, 0, 0);
            PostMessageW(self.window as HWND, WM_CLOSE, 0, 0);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn create_window() -> io::Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(null_mut());
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: CLASS,
            ..zeroed()
        };
        if RegisterClassW(&class) == 0 {
            return Err(io::Error::last_os_error());
        }
        // A hidden top-level window also receives the taskbar broadcast.
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            CLASS,
            w!("Kikyo2"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null_mut(),
        );
        if window.is_null() {
            let error = io::Error::last_os_error();
            UnregisterClassW(CLASS, instance);
            return Err(error);
        }
        Ok(window)
    }
}

unsafe fn icon(hwnd: HWND, enabled: bool) -> NOTIFYICONDATAW {
    let mut data: NOTIFYICONDATAW = unsafe { zeroed() };
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = 1;
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
    data.uCallbackMessage = CALLBACK;
    data.hIcon = unsafe { LoadIconW(null_mut(), IDI_APPLICATION) };
    let tip = if enabled { "Kikyo2" } else { "Kikyo2 (paused)" };
    for (slot, unit) in data.szTip.iter_mut().zip(tip.encode_utf16()) {
        *slot = unit;
    }
    data
}

unsafe fn add_icon(hwnd: HWND, enabled: bool) {
    let mut data = unsafe { icon(hwnd, enabled) };
    unsafe {
        if Shell_NotifyIconW(NIM_ADD, &data) != 0 {
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            Shell_NotifyIconW(NIM_SETVERSION, &data);
        }
    }
}

unsafe fn show_menu(hwnd: HWND, point: POINT, state: State) -> usize {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return 0;
        }
        let toggle = if state.enabled {
            w!("Pause conversion")
        } else {
            w!("Resume conversion")
        };
        let command = if AppendMenuW(menu, MF_STRING, TOGGLE, toggle) != 0
            && (state.reload.is_none()
                || AppendMenuW(menu, MF_STRING, RELOAD, w!("Reload layout")) != 0)
            && AppendMenuW(menu, MF_STRING, EXIT, w!("Exit Kikyo2")) != 0
        {
            SetForegroundWindow(hwnd);
            TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                0,
                hwnd,
                null_mut(),
            ) as usize
        } else {
            0
        };
        DestroyMenu(menu);
        PostMessageW(hwnd, WM_NULL, 0, 0);
        command
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(mut state) = STATE.get() else {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };
    match msg {
        WM_DESTROY => unsafe {
            Shell_NotifyIconW(NIM_DELETE, &icon(hwnd, state.enabled));
            PostQuitMessage(0);
        },
        msg if state.taskbar_created != 0 && msg == state.taskbar_created => unsafe {
            add_icon(hwnd, state.enabled)
        },
        CALLBACK
            if matches!(
                lparam as u16 as u32,
                WM_CONTEXTMENU | NIN_SELECT | KEY_SELECT
            ) =>
        {
            let point = POINT {
                x: i32::from(wparam as i16),
                y: i32::from((wparam >> 16) as i16),
            };
            let command = unsafe { show_menu(hwnd, point, state) };
            // The menu runs a nested loop, so queue its command after it closes.
            unsafe { PostMessageW(hwnd, WM_COMMAND, command, 0) };
        }
        WM_COMMAND if wparam == TOGGLE => unsafe {
            let next = !state.enabled;
            if PostThreadMessageW(state.input_thread, state.set_enabled, usize::from(next), 0) != 0
            {
                state.enabled = next;
                STATE.set(Some(state));
                Shell_NotifyIconW(NIM_MODIFY, &icon(hwnd, next));
            }
        },
        WM_COMMAND if wparam == RELOAD => {
            if let Some(message) = state.reload {
                unsafe { PostThreadMessageW(state.input_thread, message, 0, 0) };
            }
        }
        WM_COMMAND if wparam == EXIT => unsafe {
            PostThreadMessageW(state.input_thread, state.stop, 0, 0);
        },
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;

    #[test]
    #[ignore = "requires the Windows notification area"]
    fn native_tray_registers_and_posts_resident_commands() {
        const ENABLED: u32 = WM_APP + 10;
        const STOP: u32 = WM_APP + 11;
        const RELOAD_LAYOUT: u32 = WM_APP + 12;
        unsafe {
            let mut message: MSG = zeroed();
            PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
            let tray = Tray::start(
                GetCurrentThreadId(),
                ENABLED,
                STOP,
                true,
                Some(RELOAD_LAYOUT),
            )
            .unwrap();
            let hwnd = tray.window as HWND;
            let identifier = NOTIFYICONIDENTIFIER {
                cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
                hWnd: hwnd,
                uID: 1,
                ..zeroed()
            };
            let mut rect: RECT = zeroed();
            wait_for(|| Shell_NotifyIconGetRect(&identifier, &mut rect) >= 0);

            for (command, expected, value) in [
                (TOGGLE, ENABLED, 0),
                (TOGGLE, ENABLED, 1),
                (RELOAD, RELOAD_LAYOUT, 0),
                (EXIT, STOP, 0),
            ] {
                assert_ne!(PostMessageW(hwnd, WM_COMMAND, command, 0), 0);
                wait_for(|| {
                    PeekMessageW(&mut message, null_mut(), expected, expected, PM_REMOVE) != 0
                });
                assert_eq!(message.wParam, value);
            }
            drop(tray);
            assert_eq!(IsWindow(hwnd), 0);
            assert!(Shell_NotifyIconGetRect(&identifier, &mut rect) < 0);
        }
    }

    fn wait_for(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !condition() {
            assert!(
                Instant::now() < deadline,
                "notification area operation timed out"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}
