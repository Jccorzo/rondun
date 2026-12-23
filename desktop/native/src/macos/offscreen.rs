//! The popover away from the screen, for `tests/popover.rs` and `examples/menu_pictures.rs`: the
//! same views and the same target as the app's, in a popover and a window that are never shown.
//! It reads and writes no setting: how the popover was left comes with each menu.
use super::*;

/// One of the popover's two scroll areas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Area {
    /// Your turn's cards.
    Cards,
    /// Everything below.
    List,
}

/// One button, as VoiceOver and the pointer find it. Lengths are points, `top` from the
/// popover's top.
#[derive(Clone, Debug, PartialEq)]
pub struct Control {
    pub name: String,
    pub tip: String,
    pub action: MenuAction,
    /// It is one of a group and says whether it is the chosen one.
    pub selected: Option<bool>,
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone)]
pub struct Offscreen {
    target: Retained<MenuTarget>,
    popover: Retained<AnyObject>,
    window: Retained<AnyObject>,
    look: Retained<AnyObject>,
    picked: std::sync::Arc<std::sync::Mutex<Vec<MenuAction>>>,
}

type Object = Retained<AnyObject>;

impl Offscreen {
    /// A closed popover. Fails away from the main thread, where AppKit makes no views.
    pub fn new(dark: bool) -> io::Result<Offscreen> {
        let mtm = MainThreadMarker::new()
            .ok_or_else(|| io::Error::other("views can only be made on the main thread"))?;
        // SAFETY: documented class methods. The policy keeps this process out of the Dock and the
        // menu bar, and the window is never ordered in.
        let (look, popover, window) = unsafe {
            let app: Object = msg_send![class!(NSApplication), sharedApplication];
            const PROHIBITED: isize = 2;
            let _: bool = msg_send![&*app, setActivationPolicy: PROHIBITED];
            let name = NSString::from_str(if dark {
                "NSAppearanceNameDarkAqua"
            } else {
                "NSAppearanceNameAqua"
            });
            let look: Option<Object> = msg_send![class!(NSAppearance), appearanceNamed: &*name];
            let look = look.ok_or_else(|| io::Error::other("AppKit has no such appearance"))?;
            // Colours are made for the current appearance, as in the app.
            let _: () = msg_send![class!(NSAppearance), setCurrentAppearance: &*look];
            let alloc: Allocated<AnyObject> = msg_send![class!(NSPopover), alloc];
            let popover: Object = msg_send![alloc, init];
            const BUFFERED: usize = 2;
            let alloc: Allocated<AnyObject> = msg_send![class!(NSWindow), alloc];
            let window: Object = msg_send![
                alloc,
                initWithContentRect: Rect::new(0., 0., POPOVER_WIDTH, 100.),
                styleMask: 0usize,
                backing: BUFFERED,
                defer: true
            ];
            let _: () = msg_send![&*window, setReleasedWhenClosed: false];
            (look, popover, window)
        };
        let picked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let picks = picked.clone();
        let target = MenuTarget::new(
            mtm,
            Box::new(move |action| {
                if let Ok(mut picks) = picks.lock() {
                    picks.push(action);
                }
            }),
        );
        target.ivars().popover.replace(Some(popover.clone()));
        Ok(Offscreen {
            target,
            popover,
            window,
            look,
            picked,
        })
    }

    /// Hands the menu over, as the app does about every second.
    pub fn give(&self, menu: &Menu, now: Millis) {
        self.target.give(menu, now);
    }

    /// Opens the popover, as a click on the icon does.
    pub fn open(&self) {
        self.target.open();
        // SAFETY: the popover has the view controller `open` gave it; the window takes its view.
        unsafe {
            let vc: Object = msg_send![&*self.popover, contentViewController];
            let _: () = msg_send![&*self.window, setContentViewController: &*vc];
        }
    }

    pub fn close(&self) {
        self.target.closed();
    }

    /// Which views show, by address: new views are made before the old ones go, so theirs is
    /// another one. `None` while the popover is closed.
    pub fn drawing(&self) -> Option<*const AnyObject> {
        self.drawn(|d| Retained::as_ptr(&d.root).cast())
    }

    /// What was chosen since the last call.
    pub fn picked(&self) -> Vec<MenuAction> {
        self.picked
            .lock()
            .map(|mut p| std::mem::take(&mut *p))
            .unwrap_or_default()
    }

    fn drawn<T>(&self, read: impl FnOnce(&Drawn) -> T) -> Option<T> {
        self.target.ivars().drawn.borrow().as_ref().map(read)
    }

    fn height(root: &AnyObject) -> f64 {
        // SAFETY: an NSRect property of NSView.
        let bounds: Rect = unsafe { msg_send![root, bounds] };
        bounds.size.height
    }

    /// `view`'s frame in the popover, `y` from the popover's top.
    fn place(root: &AnyObject, view: &AnyObject) -> Rect {
        // SAFETY: both are views of the same window.
        let r: Rect = unsafe {
            let bounds: Rect = msg_send![view, bounds];
            msg_send![view, convertRect: bounds, toView: root]
        };
        let top = Self::height(root) - r.origin.y - r.size.height;
        Rect::new(r.origin.x, top, r.size.width, r.size.height)
    }

    pub fn height_shown(&self) -> f64 {
        self.drawn(|d| Self::height(&d.root)).unwrap_or(0.)
    }

    pub fn controls(&self) -> Vec<Control> {
        let one = |root: &AnyObject, button: &AnyObject, action: &MenuAction| {
            let at = Self::place(root, button);
            // SAFETY: documented NSView and NSAccessibility getters.
            let (name, tip, role, selected): (Option<_>, Option<_>, Option<_>, bool) = unsafe {
                (
                    msg_send![button, accessibilityLabel],
                    msg_send![button, toolTip],
                    msg_send![button, accessibilityRole],
                    msg_send![button, isAccessibilitySelected],
                )
            };
            let text = |s: Option<Retained<NSString>>| s.map(|s| s.to_string()).unwrap_or_default();
            Control {
                name: text(name),
                tip: text(tip),
                action: action.clone(),
                selected: (text(role) == "AXRadioButton").then_some(selected),
                left: at.origin.x,
                top: at.origin.y,
                width: at.size.width,
                height: at.size.height,
            }
        };
        self.drawn(|d| {
            let controls = d.controls.iter();
            controls.map(|(b, a)| one(&d.root, b, a)).collect()
        })
        .unwrap_or_default()
    }

    /// Every text, and whether it is cut short: AppKit has a wider frame to show it in then.
    pub fn texts(&self) -> Vec<(String, bool)> {
        fn walk(view: &AnyObject, out: &mut Vec<(String, bool)>) {
            // SAFETY: documented NSView and NSTextField getters.
            unsafe {
                let label: bool = msg_send![view, isKindOfClass: class!(NSTextField)];
                if label {
                    let text: Retained<NSString> = msg_send![view, stringValue];
                    let bounds: Rect = msg_send![view, bounds];
                    let cell: Object = msg_send![view, cell];
                    let whole: Rect =
                        msg_send![&*cell, expansionFrameWithFrame: bounds, inView: view];
                    out.push((text.to_string(), whole.size.width > 0.));
                }
                let children: Object = msg_send![view, subviews];
                let count: usize = msg_send![&*children, count];
                for i in 0..count {
                    let child: Object = msg_send![&*children, objectAtIndex: i];
                    walk(&child, out);
                }
            }
        }
        let mut out = Vec::new();
        self.drawn(|d| walk(&d.root, &mut out));
        out
    }

    /// What a click at this point would do.
    pub fn at(&self, left: f64, top: f64) -> Option<MenuAction> {
        self.drawn(|d| {
            let point = Point {
                x: left,
                y: Self::height(&d.root) - top,
            };
            // SAFETY: NSView's hitTest: with a point in the superview; the root is at its origin.
            let hit: Option<Object> = unsafe { msg_send![&*d.root, hitTest: point] };
            let hit = hit?;
            let mut controls = d.controls.iter();
            let found = controls.find(|(b, _)| std::ptr::eq(&**b, &*hit));
            found.map(|(_, a)| a.clone())
        })
        .flatten()
    }

    fn document(&self, area: Area) -> Option<Object> {
        self.drawn(|d| match area {
            Area::Cards => d.cards.clone(),
            Area::List => Some(d.list.clone()),
        })
        .flatten()
    }

    /// How far the area is scrolled from its top.
    pub fn scrolled(&self, area: Area) -> Option<f64> {
        self.document(area).map(|doc| from_top(&doc))
    }

    pub fn scroll(&self, area: Area, to: f64) {
        if let Some(doc) = self.document(area) {
            // SAFETY: the document's superview is its scroll view's clip view.
            unsafe {
                let clip: Object = msg_send![&*doc, superview];
                let shown: Rect = msg_send![&*clip, bounds];
                let y = (Self::height(&doc) - shown.size.height - to).max(0.);
                let _: () = msg_send![&*clip, scrollToPoint: Point { x: 0., y }];
            }
        }
    }

    fn button(&self, action: &MenuAction) -> Option<Object> {
        self.drawn(|d| {
            let mut controls = d.controls.iter();
            controls.find(|(_, a)| a == action).map(|(b, _)| b.clone())
        })
        .flatten()
    }

    /// Gives the keyboard focus to the control that does `action`.
    pub fn focus(&self, action: &MenuAction) -> bool {
        self.button(action).is_some_and(|b| {
            // SAFETY: the button is in the window.
            unsafe { msg_send![&*self.window, makeFirstResponder: &*b] }
        })
    }

    pub fn focused(&self) -> Option<MenuAction> {
        self.drawn(Drawn::focused).flatten().map(|(a, _)| a)
    }

    /// Presses the control that does `action` with a real mouse press through AppKit's own loop,
    /// and runs `during` while the button is down, as the app's loop does. False when there is no
    /// such control.
    pub fn press(&self, action: &MenuAction, during: impl FnOnce() + 'static) -> bool {
        struct Work {
            during: Box<dyn FnOnce()>,
            up: Object,
            app: Object,
        }
        unsafe extern "C" {
            static _dispatch_main_q: c_void;
            fn dispatch_async_f(
                queue: *const c_void,
                context: *mut c_void,
                work: extern "C" fn(*mut c_void),
            );
        }
        extern "C" fn run(work: *mut c_void) {
            // SAFETY: the box `press` gave up, taken back once.
            let work = unsafe { Box::from_raw(work.cast::<Work>()) };
            (work.during)();
            // SAFETY: NSApplication's own queue of events.
            unsafe {
                let _: () = msg_send![&*work.app, postEvent: &*work.up, atStart: false];
            }
        }
        let Some(button) = self.button(action) else {
            return false;
        };
        // SAFETY: documented AppKit calls on the main thread. The button waits in its own loop
        // for the event `run` posts, and the main queue's work runs in that loop.
        unsafe {
            let bounds: Rect = msg_send![&*button, bounds];
            let r: Rect = msg_send![
                &*button,
                convertRect: bounds,
                toView: std::ptr::null::<AnyObject>()
            ];
            let at = Point {
                x: r.origin.x + 12.,
                y: r.origin.y + r.size.height / 2.,
            };
            let number: isize = msg_send![&*self.window, windowNumber];
            let mouse = |kind: usize| -> Object {
                msg_send![
                    class!(NSEvent),
                    mouseEventWithType: kind,
                    location: at,
                    modifierFlags: 0usize,
                    timestamp: 0f64,
                    windowNumber: number,
                    context: std::ptr::null::<AnyObject>(),
                    eventNumber: 0isize,
                    clickCount: 1isize,
                    pressure: 1f32
                ]
            };
            const DOWN: usize = 1;
            const UP: usize = 2;
            let work = Box::new(Work {
                during: Box::new(during),
                up: mouse(UP),
                app: msg_send![class!(NSApplication), sharedApplication],
            });
            dispatch_async_f(&raw const _dispatch_main_q, Box::into_raw(work).cast(), run);
            let _: () = msg_send![&*button, mouseDown: &*mouse(DOWN)];
        }
        true
    }

    /// The popover as a PNG of two pixels a point. It takes the views out of the window: for
    /// pictures only.
    pub fn png(&self) -> io::Result<Vec<u8>> {
        const SCALE: f64 = 2.;
        /// `NSBitmapImageFileTypePNG`.
        const PNG: usize = 4;
        let failed = || io::Error::other("AppKit could not draw the menu");
        let root = self.drawn(|d| d.root.clone()).ok_or_else(failed)?;
        let size = Size {
            width: POPOVER_WIDTH,
            height: Self::height(&root),
        };
        let bounds = Rect::new(0., 0., size.width, size.height);
        // The popover brings its own background; a picture needs one.
        // SAFETY: an NSColor class property.
        let back: Object = unsafe { msg_send![class!(NSColor), windowBackgroundColor] };
        // SAFETY: an NSView, a bitmap AppKit allocates itself (no planes given), and documented
        // calls on both, on the main thread. The NSData outlives the copy of its bytes.
        unsafe {
            let alloc: Allocated<AnyObject> = msg_send![class!(NSView), alloc];
            let page: Object = msg_send![alloc, initWithFrame: bounds];
            let _: () = msg_send![&*page, setAppearance: &*self.look];
            add_subview(&page, &make_box(bounds, 0., &back, None));
            add_subview(&page, &root);
            let alloc: Allocated<AnyObject> = msg_send![class!(NSBitmapImageRep), alloc];
            let bitmap: Option<Object> = msg_send![
                alloc,
                initWithBitmapDataPlanes: std::ptr::null_mut::<*mut u8>(),
                pixelsWide: (size.width * SCALE) as isize,
                pixelsHigh: (size.height * SCALE) as isize,
                bitsPerSample: 8isize,
                samplesPerPixel: 4isize,
                hasAlpha: true,
                isPlanar: false,
                colorSpaceName: &*NSString::from_str("NSCalibratedRGBColorSpace"),
                bytesPerRow: 0isize,
                bitsPerPixel: 0isize
            ];
            let bitmap = bitmap.ok_or_else(failed)?;
            let _: () = msg_send![&*bitmap, setSize: size];
            let _: () = msg_send![&*page, cacheDisplayInRect: bounds, toBitmapImageRep: &*bitmap];
            let none: Object = msg_send![class!(NSDictionary), dictionary];
            let data: Option<Object> =
                msg_send![&*bitmap, representationUsingType: PNG, properties: &*none];
            let data = data.ok_or_else(failed)?;
            let bytes: *const c_void = msg_send![&*data, bytes];
            let length: usize = msg_send![&*data, length];
            Ok(std::slice::from_raw_parts(bytes.cast::<u8>(), length).to_vec())
        }
    }
}
