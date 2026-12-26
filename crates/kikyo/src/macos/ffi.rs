use std::ffi::{CStr, c_char, c_void};
use std::ptr::{self, NonNull};

pub(super) type Ref = *mut c_void;
const UTF8: u32 = 0x0800_0100;

pub(super) struct Owned(NonNull<c_void>);

impl Owned {
    /// Takes a Core Foundation object returned under the Create or Copy rule.
    pub(super) unsafe fn new(raw: Ref) -> Option<Self> {
        NonNull::new(raw).map(Self)
    }

    pub(super) fn as_ptr(&self) -> Ref {
        self.0.as_ptr()
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        unsafe { CFEqual(self.as_ptr(), other.as_ptr()) != 0 }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.as_ptr()) }
    }
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub(super) static kCFRunLoopDefaultMode: Ref;
    pub(super) fn CFRunLoopGetCurrent() -> Ref;
    pub(super) fn CFMachPortCreateRunLoopSource(allocator: Ref, port: Ref, order: isize) -> Ref;
    pub(super) fn CFMachPortInvalidate(port: Ref);
    pub(super) fn CFRunLoopAddSource(run_loop: Ref, source: Ref, mode: Ref);
    pub(super) fn CFRunLoopRemoveSource(run_loop: Ref, source: Ref, mode: Ref);
    pub(super) fn CFRunLoopRunInMode(mode: Ref, seconds: f64, return_after_source: u8) -> i32;
    fn CFRelease(value: Ref);
    fn CFEqual(left: Ref, right: Ref) -> u8;
    fn CFStringGetCString(value: Ref, buffer: *mut c_char, len: isize, encoding: u32) -> u8;
    fn CFStringCreateWithCString(allocator: Ref, value: *const c_char, encoding: u32) -> Ref;
    fn CFStringGetLength(value: Ref) -> isize;
    fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    fn CFStringGetTypeID() -> usize;
    pub(super) fn CFGetTypeID(value: Ref) -> usize;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    pub(super) fn CGPreflightListenEventAccess() -> bool;
    pub(super) fn CGPreflightPostEventAccess() -> bool;
    pub(super) fn CGRequestListenEventAccess() -> bool;
    pub(super) fn CGRequestPostEventAccess() -> bool;
    pub(super) fn CGEventTapCreate(
        location: u32,
        placement: u32,
        options: u32,
        mask: u64,
        callback: unsafe extern "C" fn(Ref, u32, Ref, Ref) -> Ref,
        user_info: Ref,
    ) -> Ref;
    pub(super) fn CGEventTapEnable(tap: Ref, enabled: bool);
    pub(super) fn CGEventGetFlags(event: Ref) -> u64;
    pub(super) fn CGEventGetIntegerValueField(event: Ref, field: u32) -> i64;
    pub(super) fn CGEventCreateKeyboardEvent(source: Ref, code: u16, down: bool) -> Ref;
    pub(super) fn CGEventSetFlags(event: Ref, flags: u64);
    pub(super) fn CGEventSetIntegerValueField(event: Ref, field: u32, value: i64);
    pub(super) fn CGEventKeyboardSetUnicodeString(event: Ref, len: usize, text: *const u16);
    pub(super) fn CGEventPostToPid(pid: i32, event: Ref);
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    pub(super) fn AXIsProcessTrusted() -> bool;
    pub(super) fn AXUIElementCreateSystemWide() -> Ref;
    pub(super) fn AXUIElementCreateApplication(pid: i32) -> Ref;
    pub(super) fn AXUIElementSetMessagingTimeout(element: Ref, seconds: f32) -> i32;
    pub(super) fn AXUIElementGetPid(element: Ref, pid: *mut i32) -> i32;
    pub(super) fn AXUIElementCopyAttributeValue(element: Ref, name: Ref, value: *mut Ref) -> i32;
    pub(super) fn AXUIElementCopyParameterizedAttributeValue(
        element: Ref,
        name: Ref,
        parameter: Ref,
        value: *mut Ref,
    ) -> i32;
    pub(super) fn AXValueGetTypeID() -> usize;
    pub(super) fn AXValueGetType(value: Ref) -> u32;
    pub(super) fn AXValueCreate(kind: u32, value: *const c_void) -> Ref;
    pub(super) fn AXValueGetValue(value: Ref, kind: u32, output: *mut c_void) -> bool;

}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyInputSourceID: Ref;
    fn TISCopyCurrentKeyboardInputSource() -> Ref;
    fn TISGetInputSourceProperty(input_source: Ref, property: Ref) -> Ref;
}

fn string(value: Ref) -> Option<String> {
    unsafe {
        if value.is_null() || CFGetTypeID(value) != CFStringGetTypeID() {
            return None;
        }
        let size = CFStringGetMaximumSizeForEncoding(CFStringGetLength(value), UTF8);
        let capacity = usize::try_from(size).ok()?.checked_add(1)?;
        let mut buffer = vec![0; capacity];
        if CFStringGetCString(value, buffer.as_mut_ptr(), capacity as isize, UTF8) == 0 {
            return None;
        }
        Some(
            CStr::from_ptr(buffer.as_ptr())
                .to_string_lossy()
                .into_owned(),
        )
    }
}

pub(super) fn input_source() -> Option<String> {
    unsafe {
        let source = Owned::new(TISCopyCurrentKeyboardInputSource())?;
        string(TISGetInputSourceProperty(
            source.as_ptr(),
            kTISPropertyInputSourceID,
        ))
    }
}

pub(super) fn cf_string(value: &CStr) -> Option<Owned> {
    unsafe {
        Owned::new(CFStringCreateWithCString(
            ptr::null_mut(),
            value.as_ptr(),
            UTF8,
        ))
    }
}

pub(super) fn attribute(element: &Owned, name: &Owned) -> Option<Owned> {
    let mut value = ptr::null_mut();
    let result =
        unsafe { AXUIElementCopyAttributeValue(element.as_ptr(), name.as_ptr(), &mut value) };
    if result != 0 {
        return None;
    }
    unsafe { Owned::new(value) }
}

pub(super) fn title(element: &Owned, name: &Owned) -> Option<String> {
    let value = attribute(element, name)?;
    string(value.as_ptr())
}
