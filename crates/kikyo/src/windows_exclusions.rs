use crate::target_exclusion::TargetExclusion;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
};

#[derive(Clone, Debug)]
pub enum Rule {
    Executable(String),
    Class(String),
    Title(String),
    Target(TargetExclusion),
}

impl Rule {
    pub fn target(value: &str) -> Result<Self, String> {
        let mut rule = TargetExclusion::parse(value)?;
        rule.app = normalize_path(&rule.app);
        rule.class = rule.class.to_lowercase();
        rule.title = rule.title.to_lowercase();
        Ok(Self::Target(rule))
    }

    pub fn parse(key: &str, value: &str) -> Option<Self> {
        if value.is_empty() {
            return None;
        }
        match key {
            "exclude-exe" => Some(Self::Executable(normalize_path(value))),
            "exclude-class" => Some(Self::Class(value.to_lowercase())),
            "exclude-title" => Some(Self::Title(value.to_lowercase())),
            _ => None,
        }
    }

    fn matches(&self, target: &WindowIdentity) -> bool {
        match self {
            Self::Executable(expected) => target.matches_executable(expected),
            Self::Class(expected) => target.class == *expected,
            Self::Title(expected) => target.title.contains(expected),
            Self::Target(rule) => {
                target.matches_executable(&rule.app)
                    && (rule.class.is_empty() || target.class == rule.class)
                    && target.title.contains(&rule.title)
            }
        }
    }
}

fn normalize_path(path: &str) -> String {
    path.replace('/', "\\").to_lowercase()
}

#[derive(Default)]
struct WindowIdentity {
    executable: Option<String>,
    class: String,
    title: String,
}

impl WindowIdentity {
    fn matches_executable(&self, expected: &str) -> bool {
        self.executable.as_ref().is_some_and(|actual| {
            if expected.contains('\\') {
                actual == expected
            } else {
                Path::new(actual)
                    .file_name()
                    .is_some_and(|name| name == expected)
            }
        })
    }
}

/// Foreground metadata is collected on the monitor thread.
#[derive(Default)]
pub struct Exclusions {
    rules: Vec<Rule>,
    needs_executable: bool,
    needs_class: bool,
    needs_title: bool,
    /// Cached `(hwnd, pid, executable, class)` for the active foreground window.
    cached: Option<(usize, u32, Option<String>, Option<String>)>,
}

impl Exclusions {
    pub fn new(rules: Vec<Rule>) -> Self {
        let needs_executable = rules
            .iter()
            .any(|rule| matches!(rule, Rule::Executable(_) | Rule::Target(_)));
        let needs_class = rules.iter().any(|rule| match rule {
            Rule::Class(_) => true,
            Rule::Target(rule) => !rule.class.is_empty(),
            _ => false,
        });
        let needs_title = rules.iter().any(|rule| match rule {
            Rule::Title(_) => true,
            Rule::Target(rule) => !rule.title.is_empty(),
            _ => false,
        });
        Self {
            rules,
            needs_executable,
            needs_class,
            needs_title,
            cached: None,
        }
    }

    /// Missing executable metadata is cached per window/pid and leaves the target in passthrough.
    pub fn allows(&mut self, hwnd: HWND) -> bool {
        if self.rules.is_empty() {
            return true;
        }
        if hwnd.is_null() {
            return false;
        }
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        let window_key = hwnd as usize;
        if self
            .cached
            .as_ref()
            .is_none_or(|(window, cached_pid, _, _)| *window != window_key || *cached_pid != pid)
        {
            let executable = if self.needs_executable {
                process_path(pid)
            } else {
                None
            };
            let class = if self.needs_class {
                let mut buffer = [0u16; 256];
                let count =
                    unsafe { GetClassNameW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
                (count != 0)
                    .then(|| String::from_utf16_lossy(&buffer[..count as usize]).to_lowercase())
            } else {
                None
            };
            self.cached = Some((window_key, pid, executable, class));
        }
        let (_, _, cached_exe, cached_class) = self.cached.as_ref().expect("cache populated");
        let mut target = WindowIdentity::default();
        if self.needs_executable {
            let Some(path) = cached_exe else {
                return false;
            };
            target.executable = Some(path.clone());
        }
        if self.needs_class {
            let Some(class) = cached_class else {
                return false;
            };
            target.class = class.clone();
        }
        if self.needs_title {
            let len = unsafe { GetWindowTextLengthW(hwnd) };
            let mut title = vec![0u16; len as usize + 1];
            let count = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) };
            target.title = String::from_utf16_lossy(&title[..count as usize]).to_lowercase();
        }
        !self.rules.iter().any(|rule| rule.matches(&target))
    }
}

pub(crate) fn foreground_target() -> Option<TargetExclusion> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let window = unsafe { GetForegroundWindow() };
    if window.is_null() {
        return None;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    if pid == 0 || pid == std::process::id() {
        return None;
    }
    let app = process_path(pid)?;
    let len = unsafe { GetWindowTextLengthW(window) };
    let mut title = vec![0u16; len as usize + 1];
    let count = unsafe { GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32) };
    let mut class = [0u16; 256];
    let class_count = unsafe { GetClassNameW(window, class.as_mut_ptr(), class.len() as i32) };
    if unsafe { GetForegroundWindow() } != window {
        return None;
    }
    Some(TargetExclusion {
        app,
        title: String::from_utf16_lossy(&title[..count as usize]),
        class: String::from_utf16_lossy(&class[..class_count as usize]),
    })
}

fn process_path(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut stack_buf = [0u16; 1024];
        let mut len = stack_buf.len() as u32;
        if QueryFullProcessImageNameW(process, 0, stack_buf.as_mut_ptr(), &mut len) != 0 {
            CloseHandle(process);
            return Some(normalize_path(&String::from_utf16_lossy(
                &stack_buf[..len as usize],
            )));
        }
        let mut buffer = vec![0u16; 32_768];
        let mut len = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut len);
        CloseHandle(process);
        (ok != 0).then(|| normalize_path(&String::from_utf16_lossy(&buffer[..len as usize])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    #[test]
    fn rules_match_path_basename_class_and_title() {
        let target = WindowIdentity {
            executable: Some(normalize_path("C:/Program Files/Example/EDITOR.EXE")),
            class: "editorwindow".into(),
            title: "原稿 – editor".into(),
        };
        for (key, value) in [
            ("exclude-exe", "editor.exe"),
            ("exclude-exe", "c:/program files/example/editor.exe"),
            ("exclude-class", "EditorWindow"),
            ("exclude-title", "原稿 – EDITOR"),
        ] {
            assert!(Rule::parse(key, value).unwrap().matches(&target));
        }
        assert!(
            !Rule::parse("exclude-exe", "D:/Example/editor.exe")
                .unwrap()
                .matches(&target)
        );
        assert!(Rule::parse("exclude-title", "").is_none());
    }

    #[test]
    fn actual_window_class_title_and_process_are_read_from_win32() {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow};
        let class: Vec<_> = "STATIC\0".encode_utf16().collect();
        let title: Vec<_> = "Kikyo2 Exclusion Test\0".encode_utf16().collect();
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                0,
                0,
                0,
                10,
                10,
                ptr::null_mut(),
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        assert!(!hwnd.is_null());
        let path = std::env::current_exe().unwrap();
        let mut result: Vec<_> = [
            ("exclude-exe", path.file_name().unwrap().to_str().unwrap()),
            ("exclude-class", "STATIC"),
            ("exclude-title", "exclusion test"),
            ("exclude-title", "unrelated"),
        ]
        .into_iter()
        .map(|(key, value)| Exclusions::new(vec![Rule::parse(key, value).unwrap()]).allows(hwnd))
        .collect();
        for (app, class, title) in [
            (path.to_str().unwrap(), "STATIC", "exclusion test"),
            ("unrelated.exe", "STATIC", "exclusion test"),
            (path.to_str().unwrap(), "EDIT", "exclusion test"),
            (path.to_str().unwrap(), "STATIC", "unrelated"),
        ] {
            let target = serde_json::json!({"app":app,"class":class,"title":title});
            result.push(
                Exclusions::new(vec![Rule::target(&target.to_string()).unwrap()]).allows(hwnd),
            );
        }
        unsafe {
            DestroyWindow(hwnd);
        }
        assert_eq!(result, [false, false, false, true, false, true, true, true]);
    }
}
