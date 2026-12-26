use std::cell::Cell;
use std::io;
use std::mem::{size_of, zeroed};
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::{Shell::*, WindowsAndMessaging::*};
use windows_sys::w;

use crate::profile::{RegisteredLayout, UpdateRequest, tray_layouts};

const CLASS: *const u16 = w!("Kikyo2.Tray");
const CALLBACK: u32 = WM_APP + 1;
const LAYOUT_CHANGED: u32 = WM_APP + 2;
const KEY_SELECT: u32 = NIN_SELECT | 1;
const TOGGLE: usize = 1;
const SETTINGS: usize = 5;
const OPEN_SETTINGS_MSG: *const u16 = w!("Kikyo2.OpenSettings");
pub fn activate() -> bool {
    unsafe {
        let hwnd = FindWindowW(CLASS, w!("Kikyo2"));
        let msg = RegisterWindowMessageW(OPEN_SETTINGS_MSG);
        !hwnd.is_null() && msg != 0 && PostMessageW(hwnd, msg, 0, 0) != 0
    }
}
const ICON_ENABLED: usize = 101;
const ICON_DISABLED: usize = 102;
const EXIT: usize = 2;
const RELOAD_LAYOUT: usize = 3;
const FIRST_LAYOUT: usize = 6;

#[derive(Clone, Copy)]
struct State {
    input_thread: u32,
    set_enabled: u32,
    stop: u32,
    taskbar_created: u32,
    open_settings: u32,
    enabled: bool,
}

thread_local! {
    static PANEL:std::cell::RefCell<Option<crate::settings::Panel>>=const{std::cell::RefCell::new(None)};
    static LAYOUT_MENU: std::cell::RefCell<Option<(PathBuf, mpsc::Sender<UpdateRequest>)>> = const { std::cell::RefCell::new(None) };
    static LAYOUT_LABELS: std::cell::RefCell<Option<mpsc::Receiver<Arc<str>>>> = const { std::cell::RefCell::new(None) };
    static STATE: Cell<Option<State>> = const { Cell::new(None) };
}

pub(crate) struct Tray {
    window: isize,
    worker: Option<JoinHandle<()>>,
    layout_labels: mpsc::Sender<Arc<str>>,
}

impl Tray {
    pub(crate) fn toggle(&self) -> bool {
        unsafe { PostMessageW(self.window as HWND, WM_COMMAND, TOGGLE, 0) != 0 }
    }

    pub(crate) fn notify_hotkey_error(&self, error: &str) {
        let mut data = unsafe { icon(self.window as HWND, true) };
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_WARNING;
        let title = "ホットキーを変更できません";
        let message = format!("以前の割り当てを使用します。{error}");
        for (slot, unit) in data
            .szInfoTitle
            .iter_mut()
            .zip(title.encode_utf16().take(63))
        {
            *slot = unit;
        }
        for (slot, unit) in data.szInfo.iter_mut().zip(message.encode_utf16().take(255)) {
            *slot = unit;
        }
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    pub(crate) fn set_layout_label(&self, label: Arc<str>) {
        if self.layout_labels.send(label).is_ok() {
            unsafe { PostMessageW(self.window as HWND, LAYOUT_CHANGED, 0, 0) };
        }
    }

    pub(crate) fn start(
        input_thread: u32,
        set_enabled: u32,
        stop: u32,
        enabled: bool,
        requests: Option<mpsc::Sender<UpdateRequest>>,
        path: Option<PathBuf>,
    ) -> io::Result<Self> {
        let (ready, window) = mpsc::sync_channel(1);
        let (layout_labels, labels) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("kikyo-tray".into())
            .spawn(move || {
                let state = State {
                    input_thread,
                    set_enabled,
                    stop,
                    taskbar_created: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
                    open_settings: unsafe { RegisterWindowMessageW(OPEN_SETTINGS_MSG) },
                    enabled,
                };
                STATE.set(Some(state));
                LAYOUT_LABELS.with(|slot| slot.replace(Some(labels)));
                LAYOUT_MENU.with(|slot| slot.replace(path.clone().zip(requests)));
                PANEL.with(|p| p.replace(path.map(crate::settings::Panel::new)));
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
                layout_labels,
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

unsafe fn load_tray_icon(enabled: bool) -> HICON {
    let id = if enabled { ICON_ENABLED } else { ICON_DISABLED } as *const u16;
    let module = unsafe { GetModuleHandleW(null_mut()) };
    let cx = unsafe { GetSystemMetrics(SM_CXSMICON) };
    let cy = unsafe { GetSystemMetrics(SM_CYSMICON) };
    let handle = unsafe { LoadImageW(module, id, IMAGE_ICON, cx, cy, LR_DEFAULTCOLOR | LR_SHARED) };
    if !handle.is_null() {
        handle as HICON
    } else {
        unsafe { LoadIconW(module, id) }
    }
}

unsafe fn icon(hwnd: HWND, enabled: bool) -> NOTIFYICONDATAW {
    let mut data: NOTIFYICONDATAW = unsafe { zeroed() };
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = 1;
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
    data.uCallbackMessage = CALLBACK;
    data.hIcon = unsafe { load_tray_icon(enabled) };
    let tip = if enabled {
        "Kikyo2"
    } else {
        "Kikyo2 ・ 一時停止中"
    };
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

unsafe fn show_menu(
    hwnd: HWND,
    point: POINT,
    enabled: bool,
    can_reload: bool,
    layouts: &[RegisteredLayout],
) -> usize {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return 0;
        }
        let toggle = if enabled {
            w!("変換を一時停止")
        } else {
            w!("変換を再開")
        };
        let command = if AppendMenuW(menu, MF_STRING, SETTINGS, w!("設定を開く…")) != 0
            && AppendMenuW(menu, MF_SEPARATOR, 0, null_mut()) != 0
            && AppendMenuW(menu, MF_STRING, TOGGLE, toggle) != 0
            && (layouts.is_empty() || AppendMenuW(menu, MF_SEPARATOR, 0, null_mut()) != 0)
            && layouts.iter().enumerate().all(|(index, layout)| {
                let label: Vec<_> = layout
                    .label
                    .replace('&', "&&")
                    .encode_utf16()
                    .chain([0])
                    .collect();
                let flags = if layout.active {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                };
                AppendMenuW(
                    menu,
                    MF_STRING | flags,
                    FIRST_LAYOUT + index,
                    label.as_ptr(),
                ) != 0
            })
            && (layouts.is_empty() || AppendMenuW(menu, MF_SEPARATOR, 0, null_mut()) != 0)
            && (!can_reload
                || AppendMenuW(menu, MF_STRING, RELOAD_LAYOUT, w!("配列を再読み込み")) != 0)
            && AppendMenuW(menu, MF_SEPARATOR, 0, null_mut()) != 0
            && AppendMenuW(menu, MF_STRING, EXIT, w!("Kikyo2 を終了")) != 0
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
        msg if state.open_settings != 0 && msg == state.open_settings => unsafe {
            PostMessageW(hwnd, WM_COMMAND, SETTINGS, 0);
        },
        CALLBACK
            if matches!(
                lparam as u16 as u32,
                WM_CONTEXTMENU | NIN_SELECT | KEY_SELECT
            ) =>
        {
            let command = if lparam as u16 as u32 == WM_CONTEXTMENU {
                // WM_CONTEXTMENU has no documented anchor in the tray callback.
                // Read the pointer in the same DPI context as TrackPopupMenu.
                let mut point = POINT::default();
                if unsafe { GetCursorPos(&mut point) } == 0 {
                    return 0;
                }
                let source = LAYOUT_MENU.with(|slot| slot.borrow().clone());
                let layouts = source
                    .as_ref()
                    .map_or_else(Vec::new, |(path, _)| tray_layouts(path));
                let command =
                    unsafe { show_menu(hwnd, point, state.enabled, source.is_some(), &layouts) };
                if let Some((_, sender)) = source
                    && let Some(layout) = command
                        .checked_sub(FIRST_LAYOUT)
                        .and_then(|i| layouts.get(i))
                {
                    let _ = sender.send(UpdateRequest::Select(layout.id.clone()));
                    return 0;
                }
                command
            } else {
                SETTINGS
            };
            // The menu runs a nested loop, so queue its command after it closes.
            unsafe { PostMessageW(hwnd, WM_COMMAND, command, 0) };
        }
        LAYOUT_CHANGED => {
            let label = LAYOUT_LABELS.with(|slot| slot.borrow().as_ref()?.try_iter().last());
            if let Some(label) = label {
                PANEL.with(|slot| {
                    if let Some(panel) = slot.borrow_mut().as_mut() {
                        panel.set_layout_label(label);
                    }
                });
            }
        }
        WM_COMMAND if wparam == SETTINGS => {
            let result = PANEL.with(|p| {
                let tray_window = hwnd as isize;
                if let Some(panel) = p.borrow_mut().as_mut() {
                    panel.open(state.enabled, move || unsafe {
                        PostMessageW(tray_window as HWND, WM_COMMAND, TOGGLE, 0);
                    })
                } else {
                    Ok(())
                }
            });
            if let Err(e) = result {
                let message: Vec<u16> = format!("{e}\0").encode_utf16().collect();
                unsafe {
                    MessageBoxW(hwnd, message.as_ptr(), w!("Kikyo2"), MB_ICONERROR);
                }
            }
        }
        WM_COMMAND if wparam == TOGGLE => unsafe {
            let next = !state.enabled;
            if PostThreadMessageW(state.input_thread, state.set_enabled, usize::from(next), 0) != 0
            {
                state.enabled = next;
                STATE.set(Some(state));
                Shell_NotifyIconW(NIM_MODIFY, &icon(hwnd, next));
                PANEL.with(|p| {
                    if let Some(panel) = p.borrow_mut().as_mut() {
                        panel.set_enabled(next);
                    }
                });
            }
        },
        WM_COMMAND if wparam == RELOAD_LAYOUT => LAYOUT_MENU.with(|slot| {
            if let Some((_, sender)) = slot.borrow().as_ref() {
                let _ = sender.send(UpdateRequest::Reload);
            }
        }),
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
    fn tray_icon_and_tooltip_reflect_enabled_state() {
        let enabled = unsafe { icon(null_mut(), true) };
        let disabled = unsafe { icon(null_mut(), false) };
        assert!(!enabled.hIcon.is_null());
        assert!(!disabled.hIcon.is_null());
        assert_ne!(enabled.hIcon, disabled.hIcon);

        let tip = |data: &NOTIFYICONDATAW| {
            let len = data
                .szTip
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(data.szTip.len());
            String::from_utf16_lossy(&data.szTip[..len])
        };
        assert_eq!(tip(&enabled), "Kikyo2");
        assert_eq!(tip(&disabled), "Kikyo2 ・ 一時停止中");
    }

    #[test]
    #[ignore = "requires the Windows notification area"]
    fn native_tray_registers_and_posts_resident_commands() {
        const ENABLED: u32 = WM_APP + 10;
        const STOP: u32 = WM_APP + 11;
        unsafe {
            let mut message: MSG = zeroed();
            PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
            let (requests, commands) = mpsc::channel();
            let tray = Tray::start(
                GetCurrentThreadId(),
                ENABLED,
                STOP,
                true,
                Some(requests),
                Some(PathBuf::from("settings.ini")),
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

            for (command, expected, value) in
                [(TOGGLE, ENABLED, 0), (TOGGLE, ENABLED, 1), (EXIT, STOP, 0)]
            {
                assert_ne!(PostMessageW(hwnd, WM_COMMAND, command, 0), 0);
                wait_for(|| {
                    PeekMessageW(&mut message, null_mut(), expected, expected, PM_REMOVE) != 0
                });
                assert_eq!(message.wParam, value);
            }
            assert_ne!(PostMessageW(hwnd, WM_COMMAND, RELOAD_LAYOUT, 0), 0);
            assert!(matches!(
                commands.recv_timeout(Duration::from_secs(3)),
                Ok(UpdateRequest::Reload)
            ));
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
