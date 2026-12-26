use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSEvent, NSPanel,
    NSScreen, NSStatusWindowLevel, NSTextField, NSView, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRange, NSRect, NSSize, NSString};

use super::ffi::{
    AXUIElementCopyParameterizedAttributeValue, AXUIElementCreateApplication, AXUIElementGetPid,
    AXUIElementSetMessagingTimeout, AXValueCreate, AXValueGetType, AXValueGetTypeID,
    AXValueGetValue, CFGetTypeID, Owned, attribute, cf_string,
};
use crate::layout_help::Position;

const AX_RECT: u32 = 3;
const AX_RANGE: u32 = 4;

#[derive(Default)]
pub(super) struct Popup {
    panel: Option<Retained<NSPanel>>,
    anchor: Option<(i32, NSRect)>,
}

impl Popup {
    pub fn hide(&mut self) {
        self.anchor = None;
        if let Some(panel) = &self.panel {
            panel.orderOut(None);
        }
    }

    pub fn show(&mut self, pid: i32, text: &str, side: Position) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let panel = self.panel.get_or_insert_with(|| {
            NSApplication::sharedApplication(mtm)
                .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
            let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
                NSPanel::alloc(mtm),
                NSRect::ZERO,
                NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                NSBackingStoreType::Buffered,
                false,
            );
            unsafe { panel.setReleasedWhenClosed(false) };
            panel.setBackgroundColor(Some(&NSColor::windowBackgroundColor()));
            panel.setHidesOnDeactivate(false);
            panel.setIgnoresMouseEvents(true);
            panel.setLevel(NSStatusWindowLevel);
            panel.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );
            panel
        });
        let screens = NSScreen::screens(mtm);
        let Some(primary) = screens.firstObject() else {
            return;
        };
        if self.anchor.is_none_or(|(owner, _)| owner != pid) || text == crate::layout_help::PROMPT {
            let anchor = caret(pid).map_or_else(
                || NSRect::new(NSEvent::mouseLocation(), NSSize::new(1., 1.)),
                |mut rect| {
                    // Accessibility uses a top-left origin on the primary display.
                    rect.origin.y = primary.frame().size.height - rect.origin.y - rect.size.height;
                    rect
                },
            );
            self.anchor = Some((pid, anchor));
        }
        let (_, anchor) = self.anchor.unwrap();
        let screen = screens
            .iter()
            .find(|screen| {
                let rect = screen.frame();
                anchor.origin.x >= rect.origin.x
                    && anchor.origin.x < rect.origin.x + rect.size.width
                    && anchor.origin.y >= rect.origin.y
                    && anchor.origin.y < rect.origin.y + rect.size.height
            })
            .unwrap_or(primary);
        let area = screen.visibleFrame();
        let labels: Vec<_> = text
            .lines()
            .map(|line| {
                let label = NSTextField::labelWithString(&NSString::from_str(line), mtm);
                label.sizeToFit();
                label
            })
            .collect();
        let content = labels
            .iter()
            .map(|label| label.frame().size)
            .fold(NSSize::ZERO, |size, line| {
                NSSize::new(size.width.max(line.width), size.height + line.height)
            });
        let width = (content.width + 20.).min(area.size.width);
        let height = (content.height + 12.).min(area.size.height);
        let view = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::ZERO, NSSize::new(width, height)),
        );
        let mut y = height - 6.;
        for label in labels {
            let line_height = label.frame().size.height;
            y -= line_height;
            label.setFrame(NSRect::new(
                NSPoint::new(10., y),
                NSSize::new((width - 20.).max(0.), line_height),
            ));
            view.addSubview(&label);
        }
        panel.setContentView(Some(&view));
        panel.setFrame_display(place(anchor, area, NSSize::new(width, height), side), true);
        panel.orderFrontRegardless();
    }
}

fn place(anchor: NSRect, area: NSRect, size: NSSize, side: Position) -> NSRect {
    let left = anchor.origin.x - 8. - size.width;
    let right = anchor.origin.x + anchor.size.width + 8.;
    let above = anchor.origin.y + anchor.size.height + 8.;
    let below = anchor.origin.y - 8. - size.height;
    let max_x = area.origin.x + area.size.width - size.width;
    let max_y = area.origin.y + area.size.height - size.height;
    let (x, y) = match side {
        Position::Above => (anchor.origin.x, if above > max_y { below } else { above }),
        Position::Below => (
            anchor.origin.x,
            if below < area.origin.y { above } else { below },
        ),
        Position::Left => (
            if left < area.origin.x { right } else { left },
            above - 8. - size.height,
        ),
        Position::Right => (
            if right > max_x { left } else { right },
            above - 8. - size.height,
        ),
    };
    NSRect::new(
        NSPoint::new(
            x.clamp(area.origin.x, max_x.max(area.origin.x)),
            y.clamp(area.origin.y, max_y.max(area.origin.y)),
        ),
        size,
    )
}

fn caret(pid: i32) -> Option<NSRect> {
    unsafe {
        let app = Owned::new(AXUIElementCreateApplication(pid))?;
        AXUIElementSetMessagingTimeout(app.as_ptr(), 0.025);
        let focused = attribute(&app, &cf_string(c"AXFocusedUIElement")?)?;
        let mut focused_pid = 0;
        if AXUIElementGetPid(focused.as_ptr(), &mut focused_pid) != 0 || focused_pid != pid {
            return None;
        }
        AXUIElementSetMessagingTimeout(focused.as_ptr(), 0.025);
        let selected = attribute(&focused, &cf_string(c"AXSelectedTextRange")?)?;
        let mut range = NSRange::new(0, 0);
        if CFGetTypeID(selected.as_ptr()) != AXValueGetTypeID()
            || AXValueGetType(selected.as_ptr()) != AX_RANGE
            || !AXValueGetValue(
                selected.as_ptr(),
                AX_RANGE,
                (&mut range as *mut NSRange).cast(),
            )
        {
            return None;
        }
        let insertion = NSRange::new(range.location.checked_add(range.length)?, 0);
        let value = Owned::new(AXValueCreate(
            AX_RANGE,
            (&insertion as *const NSRange).cast(),
        ))?;
        let mut bounds = std::ptr::null_mut();
        if AXUIElementCopyParameterizedAttributeValue(
            focused.as_ptr(),
            cf_string(c"AXBoundsForRange")?.as_ptr(),
            value.as_ptr(),
            &mut bounds,
        ) != 0
        {
            return None;
        }
        let bounds = Owned::new(bounds)?;
        let mut rect = NSRect::ZERO;
        if CFGetTypeID(bounds.as_ptr()) != AXValueGetTypeID()
            || AXValueGetType(bounds.as_ptr()) != AX_RECT
            || !AXValueGetValue(bounds.as_ptr(), AX_RECT, (&mut rect as *mut NSRect).cast())
            || ![
                rect.origin.x,
                rect.origin.y,
                rect.size.width,
                rect.size.height,
            ]
            .iter()
            .all(|value| value.is_finite())
            || rect.size.height <= 0.
        {
            return None;
        }
        Some(rect)
    }
}
