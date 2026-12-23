//! macOS: the menu bar item (`NSStatusItem` with a transient `NSPopover`), Terminal.app, and reduced motion.
//!
//! `NSStatusBar`, `NSStatusItem`, `NSPopover`, `NSViewController`, `NSView`,
//! `NSScrollView`, `NSBox`, `NSButton`, `NSTextField`, `NSImage`, `NSImageView`, `NSColor`,
//! `NSFont`, `NSData`, and `NSTrackingArea` are reached by class name: their `objc2-app-kit`
//! features are not among the ones GPUI turns on, and a new feature would compile GPUI's copy of
//! `objc2-app-kit` a second time (desktop/experience.md, 12.5).

// Calls into the system: every unsafe block says why it is sound.
#![allow(unsafe_code)]

mod offscreen;
mod working;

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::io;
use std::process::Command;
use std::sync::OnceLock;

use desktop_model::clock::Millis;
use desktop_model::menu::{self, Menu, MenuAction, MenuRow, MenuSection, ViewChange};
use desktop_model::notifications::NotificationAnswer;
use desktop_model::style::Tone;
use objc2::encode::{Encode, Encoding};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, NSObject, Sel};
use objc2::{
    DefinedClass as _, MainThreadMarker, MainThreadOnly, class, define_class, msg_send, sel,
};
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSError, NSString};
use objc2_user_notifications::{UNAuthorizationOptions, UNUserNotificationCenter};

pub use offscreen::{Area, Control, Offscreen};
use working::Layout;

use crate::{OnPick, Tray};

/// `NSVariableStatusItemLength`.
const VARIABLE_LENGTH: f64 = -1.;

/// `NSImageLeft`: the mark, then the badge.
const IMAGE_LEFT: usize = 2;

/// `NSPopoverBehaviorTransient`: closes on click-away or Escape.
const POPOVER_TRANSIENT: isize = 1;

/// `NSRectEdgeMinY`: popover appears beneath the status bar button.
const RECT_EDGE_MIN_Y: usize = 1;

/// `NSBoxCustom`: a box whose border, corner radius and fill colour can be styled.
const BOX_CUSTOM: usize = 4;

/// `NSNoTitle`.
const BOX_NO_TITLE: usize = 0;

/// `NSLineBreakByTruncatingTail`.
const TRUNCATE_TAIL: usize = 4;

/// `NSTextAlignmentCenter` / `NSTextAlignmentRight`.
const ALIGN_CENTER: isize = 1;
const ALIGN_RIGHT: isize = 2;

/// `NSImageScaleProportionallyUpOrDown`.
const IMAGE_SCALE_PROPORTIONAL: usize = 3;

/// `NSNoBorder` for `NSScrollView`.
const SCROLL_NO_BORDER: usize = 0;

/// `NSTrackingMouseEnteredAndExited | NSTrackingActiveAlways | NSTrackingInVisibleRect`.
const TRACKING_HOVER: usize = 0x01 | 0x80 | 0x200;

/// Popover width and maximum scrollable body height in points.
const POPOVER_WIDTH: f64 = 356.;
const HEADER_HEIGHT: f64 = 44.;
const UPDATE_BANNER_HEIGHT: f64 = 34.;
const TOOLBAR_HEIGHT: f64 = 38.;
const MAX_BODY_HEIGHT: f64 = 420.;

/// The rondun mark for the menu bar: the two shapes of the brand mark, black on transparent, on
/// an 18 by 18 point page. As a template image, macOS draws it in the menu bar's colour.
const MARK_PDF: &[u8] = include_bytes!("menu-bar-mark.pdf");
const MARK_POINTS: f64 = 18.;

/// Retina 64×64 transparent PNG brand icons for the four coding providers.
const ICON_CLAUDE: &[u8] = include_bytes!("icons/claude.png");
const ICON_ANTIGRAVITY: &[u8] = include_bytes!("icons/antigravity.png");
const ICON_CODEX: &[u8] = include_bytes!("icons/codex.png");
const ICON_GROK: &[u8] = include_bytes!("icons/grok.png");

/// The text mark, when the image can't be made.
const TEXT_MARK: &str = "◧";

/// `NSPoint` (`CGPoint`), without the `objc2-foundation` feature that brings it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Point {
    x: f64,
    y: f64,
}

// SAFETY: the same fields, in the same order, as CGPoint on a 64-bit system.
unsafe impl Encode for Point {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}

/// `NSSize` (`CGSize`), without the `objc2-foundation` feature that brings it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Size {
    width: f64,
    height: f64,
}

// SAFETY: the same fields, in the same order, as CGSize on a 64-bit system.
unsafe impl Encode for Size {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}

/// `NSRect` (`CGRect`), without the `objc2-foundation` feature that brings it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    origin: Point,
    size: Size,
}

// SAFETY: the same fields, in the same order, as CGRect on a 64-bit system.
unsafe impl Encode for Rect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[Point::ENCODING, Size::ENCODING]);
}

impl Rect {
    const fn new(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            origin: Point { x, y },
            size: Size { width, height },
        }
    }
}

/// Loads raw image bytes (PDF or PNG) into an `NSImage`, returning `None` if AppKit rejects them.
fn read_image_bytes(bytes: &[u8]) -> Option<Retained<AnyObject>> {
    // SAFETY: `dataWithBytes:length:` copies the bytes; `initWithData:` takes an NSData and
    // returns nil for data it can't read.
    unsafe {
        let data: Option<Retained<AnyObject>> = msg_send![
            class!(NSData),
            dataWithBytes: bytes.as_ptr().cast::<c_void>(),
            length: bytes.len()
        ];
        let data = data?;
        let image: Allocated<AnyObject> = msg_send![class!(NSImage), alloc];
        let image: Option<Retained<AnyObject>> = msg_send![image, initWithData: &*data];
        let image = image?;
        let valid: bool = msg_send![&*image, isValid];
        valid.then_some(image)
    }
}

/// The mark as an `NSImage` read from the PDF, at the page's size. None if AppKit can't read it.
fn read_mark() -> Option<Retained<AnyObject>> {
    read_image_bytes(MARK_PDF)
}

/// The mark as a template image of `points` by `points`.
fn mark_image_sized(points: f64) -> Option<Retained<AnyObject>> {
    let image = read_mark()?;
    let size = Size {
        width: points,
        height: points,
    };
    // SAFETY: documented NSImage setters.
    unsafe {
        let _: () = msg_send![&*image, setSize: size];
        let _: () = msg_send![&*image, setTemplate: true];
    }
    Some(image)
}

/// The mark as a template image of 18 by 18 points, ready for the status button.
fn mark_image() -> Option<Retained<AnyObject>> {
    mark_image_sized(MARK_POINTS)
}

/// Loads one of the four official provider brand icons as a crisp Retina `NSImage`.
/// Monochrome icons (`codex`, `cursor`) are marked as templates so they adapt automatically
/// to macOS Dark and Light appearances; full-colour marks (`claude-code`, `antigravity`) stay vivid.
fn provider_image(word: &str, points: f64) -> Option<Retained<AnyObject>> {
    let (bytes, template) = match word {
        "claude-code" => (ICON_CLAUDE, false),
        "antigravity" => (ICON_ANTIGRAVITY, false),
        "codex" => (ICON_CODEX, true),
        "cursor" => (ICON_GROK, true),
        _ => return None,
    };
    let image = read_image_bytes(bytes)?;
    let size = Size {
        width: points,
        height: points,
    };
    // SAFETY: documented NSImage setters.
    unsafe {
        let _: () = msg_send![&*image, setSize: size];
        let _: () = msg_send![&*image, setTemplate: template];
    }
    Some(image)
}

struct HoverIvars {
    box_view: Retained<AnyObject>,
    area: RefCell<Option<Retained<AnyObject>>>,
    rest: Retained<AnyObject>,
    hover: Retained<AnyObject>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and HoverOwner has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RondunHoverOwner"]
    #[ivars = HoverIvars]
    struct HoverOwner;

    impl HoverOwner {
        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: *mut AnyObject) {
            // SAFETY: `box_view` is an NSBox and `hover` is an NSColor on the main thread.
            unsafe {
                let _: () = msg_send![&*self.ivars().box_view, setFillColor: &*self.ivars().hover];
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: *mut AnyObject) {
            // SAFETY: `box_view` is an NSBox and `rest` is an NSColor on the main thread.
            unsafe {
                let _: () = msg_send![&*self.ivars().box_view, setFillColor: &*self.ivars().rest];
            }
        }
    }
);

impl HoverOwner {
    fn attach(
        mtm: MainThreadMarker,
        box_view: Retained<AnyObject>,
        rest: Retained<AnyObject>,
        hover: Retained<AnyObject>,
    ) -> Retained<HoverOwner> {
        let this = HoverOwner::alloc(mtm).set_ivars(HoverIvars {
            box_view: box_view.clone(),
            area: RefCell::new(None),
            rest,
            hover,
        });
        // SAFETY: NSObject init, then NSTrackingArea attached to `box_view` with `this` as owner.
        // The owner stays alive in `Drawn::hovers` until `detach()` removes the tracking area.
        unsafe {
            let owner: Retained<HoverOwner> = msg_send![super(this), init];
            let alloc: Allocated<AnyObject> = msg_send![class!(NSTrackingArea), alloc];
            let area: Retained<AnyObject> = msg_send![
                alloc,
                initWithRect: Rect::new(0., 0., 0., 0.),
                options: TRACKING_HOVER,
                owner: &*owner,
                userInfo: std::ptr::null::<AnyObject>()
            ];
            let _: () = msg_send![&*box_view, addTrackingArea: &*area];
            *owner.ivars().area.borrow_mut() = Some(area);
            owner
        }
    }

    fn detach(&self) {
        if let Some(area) = self.ivars().area.borrow_mut().take() {
            // SAFETY: removes the tracking area before this owner is dropped.
            unsafe {
                let _: () = msg_send![&*self.ivars().box_view, removeTrackingArea: &*area];
            }
        }
    }
}

/// The mouse button on one of the menu's own buttons. A press lasts from the button's `mouseDown:`
/// until that returns; AppKit runs the app's loop meanwhile, so menus still come.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Press {
    #[default]
    Up,
    Down,
    /// A menu came during the press. It is drawn when the press ends: a button taken away under
    /// the pointer would never do what it was pressed for.
    DownAndBehind,
}

/// A label that says how long ago a row's last event came.
struct AgeLabel {
    label: Retained<AnyObject>,
    row: usize,
    before: &'static str,
}

impl AgeLabel {
    fn write(&self, menu: &Menu, now: Millis) {
        let Some(c) = menu.rows.get(self.row).and_then(|r| r.context.as_ref()) else {
            return;
        };
        let text = format!("{}{}", self.before, menu::age(c.last_event_at, now));
        // SAFETY: documented NSTextField methods on the main thread.
        unsafe {
            let shown: Retained<NSString> = msg_send![&*self.label, stringValue];
            if shown.to_string() != text {
                let _: () = msg_send![&*self.label, setStringValue: &*NSString::from_str(&text)];
            }
        }
    }
}

/// What the open popover shows: the menu as it was drawn, and the parts of its views that are
/// needed again.
struct Drawn {
    menu: Menu,
    root: Retained<AnyObject>,
    /// Every button and what it does; a button's tag is its place here. What a click does comes
    /// from the view that was clicked, never from a menu that came later.
    controls: Vec<(Retained<AnyObject>, MenuAction)>,
    ages: Vec<AgeLabel>,
    hovers: Vec<Retained<HoverOwner>>,
    /// The documents of the two scroll areas; the first only while cards show.
    cards: Option<Retained<AnyObject>>,
    list: Retained<AnyObject>,
}

/// How far the two scroll areas are scrolled, from the top.
#[derive(Clone, Copy, Default)]
struct Scrolled {
    cards: f64,
    list: f64,
}

/// How far a scroll area is scrolled from the top, by its document.
fn from_top(doc: &AnyObject) -> f64 {
    // SAFETY: the document is an NSView in a scroll view.
    unsafe {
        let bounds: Rect = msg_send![doc, bounds];
        let visible: Rect = msg_send![doc, visibleRect];
        (bounds.size.height - visible.origin.y - visible.size.height).max(0.)
    }
}

/// Whether two actions belong to the same control: a control that folds a part asks for the
/// opposite once it did.
fn same_control(a: &MenuAction, b: &MenuAction) -> bool {
    use ViewChange as V;
    match (a, b) {
        (MenuAction::View(V::Turn { .. }), MenuAction::View(V::Turn { .. })) => true,
        (
            MenuAction::View(V::Project { id: a, .. }),
            MenuAction::View(V::Project { id: b, .. }),
        ) => a == b,
        _ => a == b,
    }
}

impl Drawn {
    /// The control that has the keyboard focus: what it does, and which it is of those that do
    /// the same.
    fn focused(&self) -> Option<(MenuAction, usize)> {
        // SAFETY: NSView's window and NSWindow's firstResponder, on the main thread.
        let first: Retained<AnyObject> = unsafe {
            let window: Option<Retained<AnyObject>> = msg_send![&*self.root, window];
            let first: Option<Retained<AnyObject>> = msg_send![&*window?, firstResponder];
            first?
        };
        let is_first = |b: &AnyObject| std::ptr::eq(b, &*first);
        let at = self.controls.iter().position(|(b, _)| is_first(b))?;
        let action = self.controls[at].1.clone();
        let before = self.controls[..at].iter();
        let nth = before.filter(|(_, a)| same_control(a, &action)).count();
        Some((action, nth))
    }

    /// Gives the focus to the control that had it before the views were made again: by session,
    /// wherever its row is now.
    fn focus(&self, (action, nth): &(MenuAction, usize)) {
        let find = |action: &MenuAction| {
            let same = |(_, a): &&(Retained<AnyObject>, MenuAction)| same_control(a, action);
            let all = || self.controls.iter().filter(same);
            all().nth(*nth).or_else(|| all().next())
        };
        let found = find(action).or_else(|| match action {
            // The session can no longer be continued; its row is still there.
            MenuAction::ContinueWork(id) => find(&MenuAction::OpenWork(id.clone())),
            _ => None,
        });
        if let Some((button, _)) = found {
            // SAFETY: the button is in the window's content view, on the main thread.
            unsafe {
                let window: Option<Retained<AnyObject>> = msg_send![&*self.root, window];
                if let Some(window) = window {
                    let _: bool = msg_send![&*window, makeFirstResponder: &**button];
                }
            }
        }
    }

    fn detach(self) {
        for owner in self.hovers {
            owner.detach();
        }
    }
}

pub struct Ivars {
    on_pick: OnPick,
    popover: RefCell<Option<Retained<AnyObject>>>,
    item: RefCell<Option<Retained<AnyObject>>>,
    /// The newest menu, and the time it was given at.
    given: RefCell<(Menu, Millis)>,
    /// What the popover shows; `None` while it is closed, when nothing is drawn.
    drawn: RefCell<Option<Drawn>>,
    press: Cell<Press>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RondunMenuTarget"]
    #[ivars = Ivars]
    pub struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(togglePopover:))]
        fn toggle_popover(&self, sender: *mut AnyObject) {
            let Some(popover) = self.ivars().popover.borrow().clone() else {
                return;
            };
            // SAFETY: documented NSPopover, NSStatusItem, and NSApplication methods on the main thread.
            unsafe {
                let shown: bool = msg_send![&*popover, isShown];
                if shown {
                    let _: () = msg_send![&*popover, performClose: sender];
                    return;
                }
                if let Some(item) = self.ivars().item.borrow().clone() {
                    let button: *mut AnyObject = msg_send![&*item, button];
                    if !button.is_null() {
                        self.open();
                        let bounds: Rect = msg_send![button, bounds];
                        let app: *mut AnyObject =
                            msg_send![class!(NSApplication), sharedApplication];
                        if !app.is_null() {
                            let _: () = msg_send![app, activateIgnoringOtherApps: true];
                        }
                        let _: () = msg_send![
                            &*popover,
                            showRelativeToRect: bounds,
                            ofView: button,
                            preferredEdge: RECT_EDGE_MIN_Y
                        ];
                    }
                }
            }
        }

        /// The popover's delegate method.
        #[unsafe(method(popoverDidClose:))]
        fn popover_did_close(&self, _notification: &AnyObject) {
            // A click on the icon may have opened it again already.
            let popover = self.ivars().popover.borrow().clone();
            // SAFETY: NSPopover's isShown on the main thread.
            if !popover.is_some_and(|p| unsafe { msg_send![&*p, isShown] }) {
                self.closed();
            }
        }

        #[unsafe(method(pick:))]
        fn pick(&self, sender: &AnyObject) {
            // SAFETY: only the menu's own NSButtons use this selector.
            let tag: isize = unsafe { msg_send![sender, tag] };
            let action = usize::try_from(tag).ok().and_then(|tag| {
                let drawn = self.ivars().drawn.borrow();
                Some(drawn.as_ref()?.controls.get(tag)?.1.clone())
            });
            let Some(action) = action else { return };
            if !matches!(action, MenuAction::View(_)) {
                self.closed();
                if let Some(popover) = self.ivars().popover.borrow().clone() {
                    // SAFETY: closes the popover before running the chosen action.
                    unsafe {
                        let _: () = msg_send![&*popover, performClose: sender];
                    }
                }
            }
            (self.ivars().on_pick)(action);
        }
    }
);

impl MenuTarget {
    fn new(mtm: MainThreadMarker, on_pick: OnPick) -> Retained<MenuTarget> {
        let this = MenuTarget::alloc(mtm).set_ivars(Ivars {
            on_pick,
            popover: RefCell::new(None),
            item: RefCell::new(None),
            given: RefCell::new((Menu::default(), Millis::ZERO)),
            drawn: RefCell::new(None),
            press: Cell::default(),
        });
        // SAFETY: `init` of NSObject.
        unsafe { msg_send![super(this), init] }
    }

    /// Takes a menu: what an open popover shows follows it, a closed one draws it when it opens.
    fn give(&self, menu: &Menu, now: Millis) {
        self.ivars().given.replace((menu.clone(), now));
        self.follow();
    }

    /// Draws the newest menu for a popover that opens: from the top, newest first.
    fn open(&self) {
        self.closed();
        let (menu, now) = self.ivars().given.borrow().clone();
        self.draw(menu, now, Scrolled::default());
    }

    fn closed(&self) {
        if let Some(drawn) = self.ivars().drawn.take() {
            drawn.detach();
        }
    }

    /// Brings an open popover to the newest menu: nothing during a press, only the ages when
    /// nothing else changed, else new views with the order, the scroll places and the focus of
    /// the ones before.
    fn follow(&self) {
        if self.ivars().press.get() != Press::Up {
            self.ivars().press.set(Press::DownAndBehind);
            return;
        }
        let Some(mut before) = self.ivars().drawn.take() else {
            return;
        };
        let (given, now) = self.ivars().given.borrow().clone();
        // The other list is a new question: it starts at its top, in its own order.
        let same_list = given.view.list == before.menu.view.list;
        let next = if same_list {
            given.in_order_of(&before.menu)
        } else {
            given
        };
        if next.differs_only_in_ages(&before.menu) {
            for age in &before.ages {
                age.write(&next, now);
            }
            before.menu = next;
            self.ivars().drawn.replace(Some(before));
            return;
        }
        let focus = before.focused();
        let scrolled = Scrolled {
            cards: before.cards.as_deref().map_or(0., from_top),
            list: if same_list {
                from_top(&before.list)
            } else {
                0.
            },
        };
        self.draw(next, now, scrolled);
        if let (Some(focus), Some(drawn)) = (focus, &*self.ivars().drawn.borrow()) {
            drawn.focus(&focus);
        }
        before.detach();
    }

    /// Makes the popover's views from `menu` and shows them.
    fn draw(&self, menu: Menu, now: Millis, scrolled: Scrolled) {
        let Some(popover) = self.ivars().popover.borrow().clone() else {
            return;
        };
        let (drawn, size) = build_popover_view(self, menu, now, scrolled);
        // SAFETY: NSViewController and NSPopover setters on the main thread.
        unsafe {
            let current: Option<Retained<AnyObject>> = msg_send![&*popover, contentViewController];
            if let Some(vc) = current {
                let _: () = msg_send![&*vc, setView: &*drawn.root];
            } else {
                let vc_alloc: Allocated<AnyObject> = msg_send![class!(NSViewController), alloc];
                let vc: Retained<AnyObject> = msg_send![vc_alloc, init];
                let _: () = msg_send![&*vc, setView: &*drawn.root];
                let _: () = msg_send![&*popover, setContentViewController: &*vc];
            }
            let _: () = msg_send![&*popover, setContentSize: size];
        }
        self.ivars().drawn.replace(Some(drawn));
    }
}

/// `NSButton` with a press the menu knows about ([`Press`]).
fn button_class() -> &'static AnyClass {
    extern "C-unwind" fn mouse_down(this: &AnyObject, _: Sel, event: &AnyObject) {
        // SAFETY: every button of this class is made by `Page::button`, which sets a
        // `MenuTarget` that outlives it. `mouseDown:` is NSResponder's, passed on to NSButton.
        // The button lives until the event is over: the views it is in may be replaced below.
        unsafe {
            let kept = Retained::retain(std::ptr::from_ref(this).cast_mut());
            let _ = kept.map(Retained::autorelease_ptr);
            let target: Option<Retained<MenuTarget>> = msg_send![this, target];
            if let Some(t) = &target {
                t.ivars().press.set(Press::Down);
            }
            let _: () = msg_send![super(this, class!(NSButton)), mouseDown: event];
            if let Some(t) = &target
                && t.ivars().press.replace(Press::Up) == Press::DownAndBehind
            {
                t.follow();
            }
        }
    }
    static CLASS: OnceLock<&'static AnyClass> = OnceLock::new();
    CLASS.get_or_init(|| {
        ClassBuilder::new(c"RondunMenuButton", class!(NSButton)).map_or(
            class!(NSButton),
            |mut b| {
                // SAFETY: `mouseDown:` takes an NSEvent and returns nothing.
                unsafe {
                    b.add_method(
                        sel!(mouseDown:),
                        mouse_down as extern "C-unwind" fn(_, _, _),
                    );
                }
                b.register()
            },
        )
    })
}

/// The popover's views while they are made.
struct Page<'a> {
    target: &'a MenuTarget,
    menu: &'a Menu,
    now: Millis,
    controls: Vec<(Retained<AnyObject>, MenuAction)>,
    ages: Vec<AgeLabel>,
    hovers: Vec<Retained<HoverOwner>>,
}

impl Page<'_> {
    /// Lights `box_view` up while the pointer is on it.
    fn hover(
        &mut self,
        box_view: Retained<AnyObject>,
        rest: Retained<AnyObject>,
        hover: Retained<AnyObject>,
    ) {
        let mtm = self.target.mtm();
        self.hovers
            .push(HoverOwner::attach(mtm, box_view, rest, hover));
    }

    /// Makes `label` say how long ago the last event of row `row` came, after `before`.
    fn age(&mut self, label: &Retained<AnyObject>, row: usize, before: &'static str) {
        let age = AgeLabel {
            label: label.clone(),
            row,
            before,
        };
        age.write(self.menu, self.now);
        self.ages.push(age);
    }

    /// Lays a button over `frame` that does `action`. `name` is what VoiceOver says, with the
    /// state of what it opens; `tip` shows on hover.
    fn button(
        &mut self,
        parent: &AnyObject,
        frame: Rect,
        name: &str,
        tip: &str,
        action: &MenuAction,
    ) -> Retained<AnyObject> {
        // SAFETY: borderless NSButton overlay whose target outlives the popover.
        let button = unsafe {
            let alloc: Allocated<AnyObject> = msg_send![button_class(), alloc];
            let btn: Retained<AnyObject> = msg_send![alloc, initWithFrame: frame];
            let _: () = msg_send![&*btn, setTitle: &*NSString::from_str("")];
            let _: () = msg_send![&*btn, setBordered: false];
            let _: () = msg_send![&*btn, setTarget: self.target];
            let _: () = msg_send![&*btn, setAction: sel!(pick:)];
            let _: () = msg_send![&*btn, setTag: self.controls.len() as isize];
            let _: () = msg_send![&*btn, setToolTip: &*NSString::from_str(tip)];
            let _: () = msg_send![&*btn, setAccessibilityLabel: &*NSString::from_str(name)];
            btn
        };
        add_subview(parent, &button);
        self.controls.push((button.clone(), action.clone()));
        button
    }
}

/// Tells VoiceOver whether a button is the chosen one of its group.
fn say_selected(button: &AnyObject, selected: bool) {
    // SAFETY: documented NSAccessibility setters of NSButton.
    unsafe {
        let _: () = msg_send![button, setAccessibilitySelected: selected];
        let value: Retained<AnyObject> = msg_send![class!(NSNumber), numberWithBool: selected];
        let role = NSString::from_str("AXRadioButton");
        let _: () = msg_send![button, setAccessibilityRole: &*role];
        let _: () = msg_send![button, setAccessibilityValue: &*value];
    }
}

/// Semantic AppKit colours (automatically adapt to macOS Light & Dark appearances).
fn color_label() -> Retained<AnyObject> {
    // SAFETY: NSColor class property.
    unsafe { msg_send![class!(NSColor), labelColor] }
}

fn color_secondary() -> Retained<AnyObject> {
    // SAFETY: NSColor class property.
    unsafe { msg_send![class!(NSColor), secondaryLabelColor] }
}

fn color_tertiary() -> Retained<AnyObject> {
    // SAFETY: NSColor class property.
    unsafe { msg_send![class!(NSColor), tertiaryLabelColor] }
}

fn color_clear() -> Retained<AnyObject> {
    // SAFETY: NSColor class property.
    unsafe { msg_send![class!(NSColor), clearColor] }
}

fn color_accent() -> Retained<AnyObject> {
    // SAFETY: NSColor class property.
    unsafe { msg_send![class!(NSColor), controlAccentColor] }
}

fn color_with_alpha(base: &AnyObject, alpha: f64) -> Retained<AnyObject> {
    // SAFETY: documented NSColor method returning a derived semantic colour.
    unsafe { msg_send![base, colorWithAlphaComponent: alpha] }
}

fn color_hairline() -> Retained<AnyObject> {
    // SAFETY: NSColor class property.
    let sep: Retained<AnyObject> = unsafe { msg_send![class!(NSColor), separatorColor] };
    color_with_alpha(&sep, 0.55)
}

fn color_surface_soft() -> Retained<AnyObject> {
    color_with_alpha(&color_label(), 0.045)
}

fn color_surface_hover() -> Retained<AnyObject> {
    color_with_alpha(&color_label(), 0.085)
}

fn color_avatar_well() -> Retained<AnyObject> {
    color_with_alpha(&color_label(), 0.06)
}

fn color_continue_bg() -> Retained<AnyObject> {
    color_with_alpha(&color_accent(), 0.14)
}

fn color_continue_hover() -> Retained<AnyObject> {
    color_with_alpha(&color_accent(), 0.24)
}

fn color_tone(tone: Option<Tone>) -> Retained<AnyObject> {
    // SAFETY: documented NSColor semantic system colours.
    unsafe {
        match tone {
            Some(Tone::Ok) => msg_send![class!(NSColor), systemGreenColor],
            Some(Tone::Wait) => msg_send![class!(NSColor), systemBlueColor],
            Some(Tone::Warn) => msg_send![class!(NSColor), systemOrangeColor],
            Some(Tone::Stop) => msg_send![class!(NSColor), systemRedColor],
            Some(Tone::Off | Tone::Ink) | None => msg_send![class!(NSColor), tertiaryLabelColor],
        }
    }
}

fn font_system(size: f64, weight: f64) -> Retained<AnyObject> {
    // SAFETY: documented NSFont factory.
    unsafe { msg_send![class!(NSFont), systemFontOfSize: size, weight: weight] }
}

fn font_mono(size: f64, weight: f64) -> Retained<AnyObject> {
    // SAFETY: documented NSFont factory.
    unsafe { msg_send![class!(NSFont), monospacedDigitSystemFontOfSize: size, weight: weight] }
}

fn add_subview(parent: &AnyObject, child: &AnyObject) {
    // SAFETY: both are valid NSViews on the main thread.
    unsafe {
        let _: () = msg_send![parent, addSubview: child];
    }
}

fn make_label(
    frame: Rect,
    text: &str,
    font: &AnyObject,
    color: &AnyObject,
    align: Option<isize>,
) -> Retained<AnyObject> {
    // SAFETY: `NSTextField::labelWithString:` creates a non-editable label on the main thread.
    unsafe {
        let ns = NSString::from_str(text);
        let field: Retained<AnyObject> = msg_send![class!(NSTextField), labelWithString: &*ns];
        let _: () = msg_send![&*field, setFrame: frame];
        let _: () = msg_send![&*field, setFont: font];
        let _: () = msg_send![&*field, setTextColor: color];
        let _: () = msg_send![&*field, setLineBreakMode: TRUNCATE_TAIL];
        let _: () = msg_send![&*field, setMaximumNumberOfLines: 1isize];
        if let Some(a) = align {
            let _: () = msg_send![&*field, setAlignment: a];
        }
        field
    }
}

fn make_box(
    frame: Rect,
    radius: f64,
    fill: &AnyObject,
    border: Option<&AnyObject>,
) -> Retained<AnyObject> {
    // SAFETY: NSBox custom styling APIs on the main thread.
    unsafe {
        let alloc: Allocated<AnyObject> = msg_send![class!(NSBox), alloc];
        let bx: Retained<AnyObject> = msg_send![alloc, initWithFrame: frame];
        let _: () = msg_send![&*bx, setBoxType: BOX_CUSTOM];
        let _: () = msg_send![&*bx, setTitlePosition: BOX_NO_TITLE];
        let _: () = msg_send![&*bx, setCornerRadius: radius];
        let _: () = msg_send![&*bx, setFillColor: fill];
        if let Some(b) = border {
            let _: () = msg_send![&*bx, setBorderWidth: 1.0f64];
            let _: () = msg_send![&*bx, setBorderColor: b];
        } else {
            let _: () = msg_send![&*bx, setBorderWidth: 0.0f64];
        }
        bx
    }
}

fn make_image_view(frame: Rect, image: &AnyObject, alpha: f64) -> Retained<AnyObject> {
    // SAFETY: NSImageView initialized with a valid NSImage on the main thread.
    unsafe {
        let alloc: Allocated<AnyObject> = msg_send![class!(NSImageView), alloc];
        let iv: Retained<AnyObject> = msg_send![alloc, initWithFrame: frame];
        let _: () = msg_send![&*iv, setImage: image];
        let _: () = msg_send![&*iv, setImageScaling: IMAGE_SCALE_PROPORTIONAL];
        if alpha < 0.999 {
            let _: () = msg_send![&*iv, setAlphaValue: alpha];
        }
        iv
    }
}

fn make_divider(y: f64) -> Retained<AnyObject> {
    make_box(
        Rect::new(0., y, POPOVER_WIDTH, 1.),
        0.,
        &color_hairline(),
        None,
    )
}

/// The width a label needs to show its text whole. `intrinsicContentSize` is less: it leaves out
/// the label's insets.
fn natural_width(label: &AnyObject) -> f64 {
    // SAFETY: the cell of an NSTextField, and its size.
    let size: Size = unsafe {
        let cell: Retained<AnyObject> = msg_send![label, cell];
        msg_send![&*cell, cellSize]
    };
    size.width.ceil()
}

fn set_frame(view: &AnyObject, frame: Rect) {
    // SAFETY: documented NSView setter on the main thread.
    unsafe {
        let _: () = msg_send![view, setFrame: frame];
    }
}

/// Renders a clean `24×24` provider icon tile with an optional bottom-right status dot.
fn add_provider_avatar(
    parent: &AnyObject,
    x: f64,
    y: f64,
    agent: Option<&str>,
    tone: Option<Tone>,
) {
    let tile = make_box(Rect::new(x, y, 24., 24.), 6.0, &color_avatar_well(), None);
    add_subview(parent, &tile);
    if let Some(img) = agent.and_then(|w| provider_image(w, 14.0)) {
        let iv = make_image_view(Rect::new(x + 5., y + 5., 14., 14.), &img, 1.0);
        add_subview(parent, &iv);
    } else {
        let dot = make_box(
            Rect::new(x + 8., y + 8., 8., 8.),
            4.0,
            &color_tone(tone),
            None,
        );
        add_subview(parent, &dot);
        return;
    }
    if let Some(t) = tone {
        let dot = make_box(
            Rect::new(x + 17., y - 1., 7., 7.),
            3.5,
            &color_tone(Some(t)),
            None,
        );
        add_subview(parent, &dot);
    }
}

/// Info rows shown inside the macOS popover body (skips the bare `History` row since the
/// compact bottom toolbar already has a dedicated `History` button).
fn visible_info_rows(menu: &Menu) -> Vec<&MenuRow> {
    menu.rows
        .iter()
        .filter(|r| {
            r.section == MenuSection::Info
                && !(r.action == MenuAction::OpenHistory && r.text == "History")
        })
        .collect()
}

/// The line of the update and its button, when a newer version is ready.
fn update_ready_banner(menu: &Menu) -> Option<(&MenuRow, &MenuRow)> {
    let button = menu
        .rows
        .iter()
        .position(|r| r.action == MenuAction::Update)?;
    Some((menu.rows.get(button.checked_sub(1)?)?, &menu.rows[button]))
}

/// The heights of everything below Working's heading, in the order drawn, with the space above
/// and under it.
fn lower_heights(menu: &Menu, layout: &Layout<'_>) -> Vec<f64> {
    let mut out = vec![4.];
    out.extend(layout.row_heights());
    for section in [MenuSection::TheirTurn, MenuSection::Quiet] {
        let count = menu.rows.iter().filter(|r| r.section == section).count();
        if count > 0 {
            out.push(22.);
            out.extend(std::iter::repeat_n(44., count));
            out.push(4.);
        }
    }
    let info = visible_info_rows(menu).len();
    if info > 0 {
        out.push(4.);
        out.extend(std::iter::repeat_n(26., info));
        out.push(4.);
    }
    out.push(4.);
    out
}

/// How much of a scroll area shows: everything when it fits in `room`, else as much as ends in
/// the middle of a row. The scrollers hide themselves, so the row that is cut says that there is
/// more. `heights` are the rows', from the top.
fn shown_height(heights: &[f64], room: f64) -> f64 {
    let all: f64 = heights.iter().sum();
    if all <= room {
        return all;
    }
    let mut top = 0.;
    let mut shown = room;
    for h in heights {
        let middle = (top + h / 2.).floor();
        if middle > room {
            break;
        }
        shown = middle;
        top += h;
    }
    shown
}

/// The heights of the popover's parts that change with the menu.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Heights {
    /// The scroll area of Your turn's cards.
    cards: f64,
    /// The scroll area of everything below.
    list: f64,
    popover: f64,
}

fn heights(menu: &Menu, layout: &Layout<'_>) -> Heights {
    let fixed = layout.turn_height() + layout.bar_height();
    let lower = lower_heights(menu, layout);
    // The cards leave the list some room on busy days.
    let least = lower.iter().sum::<f64>().min(130.);
    let cards = shown_height(&layout.card_heights(), MAX_BODY_HEIGHT - fixed - least);
    let list = shown_height(&lower, MAX_BODY_HEIGHT - fixed - cards).max(46. - fixed - cards);
    let update = if update_ready_banner(menu).is_some() {
        UPDATE_BANNER_HEIGHT + 1.
    } else {
        0.
    };
    let has_toolbar = menu.rows.iter().any(|r| {
        matches!(
            r.action,
            MenuAction::OpenNow
                | MenuAction::OpenHistory
                | MenuAction::AddRepo
                | MenuAction::OpenSettings
                | MenuAction::Quit
        )
    });
    let toolbar = if has_toolbar { TOOLBAR_HEIGHT + 1. } else { 0. };
    Heights {
        cards,
        list,
        popover: (HEADER_HEIGHT + 1. + fixed + cards + list + update + toolbar).max(112.),
    }
}

/// Adds a hoverable session row for `TheirTurn` or `Quiet` sections inside the scroll document.
fn add_session_row(page: &mut Page<'_>, doc: &AnyObject, y: f64, row: &MenuRow) {
    let row_h = 42.0;
    let row_rect = Rect::new(8., y + 1., POPOVER_WIDTH - 16., row_h);
    let rest = color_clear();
    let hover = color_surface_hover();
    let bg = make_box(row_rect, 7.0, &rest, None);
    add_subview(doc, &bg);
    if row.action != MenuAction::None {
        page.hover(bg, rest, hover);
    }

    add_provider_avatar(doc, 16., y + 10., row.agent.as_deref(), row.tone);

    let badge_w = if row.plan_badge.is_some() { 44.0 } else { 0.0 };
    let prov_w = row.provenance.as_deref().map_or(0.0, |p| {
        (p.len() as f64 * 6.5 + 16.0).clamp(44.0, 88.0) + 4.0
    });
    let text_x = 48.0;
    let text_w = (POPOVER_WIDTH - text_x - 16. - badge_w - prov_w).max(80.);

    if row.detail.is_empty() {
        let title = make_label(
            Rect::new(text_x, y + 13., text_w, 17.),
            &row.text,
            &font_system(12.5, 0.2),
            &color_label(),
            None,
        );
        add_subview(doc, &title);
    } else {
        let title = make_label(
            Rect::new(text_x, y + 22., text_w, 16.),
            &row.text,
            &font_system(12.5, 0.2),
            &color_label(),
            None,
        );
        let sub = make_label(
            Rect::new(text_x, y + 6., text_w, 14.),
            &row.detail,
            &font_system(11.0, 0.0),
            &color_secondary(),
            None,
        );
        add_subview(doc, &title);
        add_subview(doc, &sub);
    }

    let mut rx = POPOVER_WIDTH - 16.0;
    if let Some(badge) = &row.plan_badge {
        let bw = 38.0;
        rx -= bw;
        let pill = make_box(
            Rect::new(rx, y + 13., bw, 18.),
            5.0,
            &color_surface_soft(),
            None,
        );
        let b = make_label(
            Rect::new(rx, y + 14., bw, 15.),
            badge,
            &font_mono(10.5, 0.1),
            &color_secondary(),
            Some(ALIGN_CENTER),
        );
        add_subview(doc, &pill);
        add_subview(doc, &b);
        rx -= 4.0;
    }
    if let Some(prov) = &row.provenance {
        let pw = (prov.len() as f64 * 6.5 + 16.0).clamp(44.0, 88.0);
        rx -= pw;
        let pill = make_box(
            Rect::new(rx, y + 13., pw, 18.),
            5.0,
            &color_continue_bg(),
            None,
        );
        let p = make_label(
            Rect::new(rx, y + 14.5, pw, 15.),
            prov,
            &font_system(10.0, 0.25),
            &color_label(),
            Some(ALIGN_CENTER),
        );
        add_subview(doc, &pill);
        add_subview(doc, &p);
    }

    if row.action != MenuAction::None {
        let name = format!("{} · {}", row.text, row.detail);
        page.button(doc, row_rect, &name, &row.detail, &row.action);
    }
}

/// Adds a compact hoverable pill button in the bottom toolbar.
fn add_toolbar_button(
    page: &mut Page<'_>,
    parent: &AnyObject,
    frame: Rect,
    label: &str,
    (weight, color): (f64, &AnyObject),
    tooltip: &str,
    action: &MenuAction,
) {
    let rest = color_clear();
    let hover = color_surface_hover();
    let bg = make_box(frame, 6.0, &rest, None);
    add_subview(parent, &bg);
    page.hover(bg, rest, hover);

    let lbl = make_label(
        Rect::new(frame.origin.x, frame.origin.y + 4., frame.size.width, 16.),
        label,
        &font_system(11.5, weight),
        color,
        Some(ALIGN_CENTER),
    );
    add_subview(parent, &lbl);
    page.button(parent, frame, tooltip, tooltip, action);
}

/// Adds a scroll area with an empty document of `doc_h`, scrolled `offset` from its top.
fn scroll_document(
    root: &AnyObject,
    bottom_y: f64,
    scroll_h: f64,
    doc_h: f64,
    offset: f64,
) -> Retained<AnyObject> {
    // SAFETY: NSScrollView and document NSView created on the main thread.
    let (scroll, doc): (Retained<AnyObject>, Retained<AnyObject>) = unsafe {
        let s_alloc: Allocated<AnyObject> = msg_send![class!(NSScrollView), alloc];
        let s: Retained<AnyObject> =
            msg_send![s_alloc, initWithFrame: Rect::new(0., bottom_y, POPOVER_WIDTH, scroll_h)];
        let _: () = msg_send![&*s, setHasVerticalScroller: true];
        let _: () = msg_send![&*s, setHasHorizontalScroller: false];
        let _: () = msg_send![&*s, setAutohidesScrollers: true];
        let _: () = msg_send![&*s, setDrawsBackground: false];
        let _: () = msg_send![&*s, setBorderType: SCROLL_NO_BORDER];

        let d_alloc: Allocated<AnyObject> = msg_send![class!(NSView), alloc];
        let d: Retained<AnyObject> =
            msg_send![d_alloc, initWithFrame: Rect::new(0., 0., POPOVER_WIDTH, doc_h)];
        (s, d)
    };

    // AppKit measures from the bottom. Keep the offset from the top across refreshes.
    // SAFETY: documented NSScrollView / NSClipView methods on the main thread.
    unsafe {
        let _: () = msg_send![&*scroll, setDocumentView: &*doc];
        let clip: *mut AnyObject = msg_send![&*scroll, contentView];
        if !clip.is_null() {
            let top = Point {
                x: 0.0,
                y: (doc_h - scroll_h - offset).max(0.0),
            };
            let _: () = msg_send![clip, scrollToPoint: top];
            let _: () = msg_send![&*scroll, reflectScrolledClipView: clip];
        }
    }
    add_subview(root, &scroll);

    doc
}

/// Builds the AppKit `NSView` for the popover from the model's [`Menu`].
fn build_popover_view(
    target: &MenuTarget,
    menu: Menu,
    now: Millis,
    scrolled: Scrolled,
) -> (Drawn, Size) {
    let layout = &Layout::new(&menu);
    let heights = heights(&menu, layout);
    let height = heights.popover;
    let size = Size {
        width: POPOVER_WIDTH,
        height,
    };
    let mut made = Page {
        target,
        menu: &menu,
        now,
        controls: Vec::new(),
        ages: Vec::new(),
        hovers: Vec::new(),
    };
    let page = &mut made;

    // SAFETY: NSView created on the main thread with exact bounds.
    let root: Retained<AnyObject> = unsafe {
        let alloc: Allocated<AnyObject> = msg_send![class!(NSView), alloc];
        msg_send![alloc, initWithFrame: Rect::new(0., 0., POPOVER_WIDTH, height)]
    };

    // 1. Fixed Header bar (44pt at top)
    let header_y = height - HEADER_HEIGHT;
    let mut x = 14.0;
    if let Some(mark) = mark_image_sized(15.0) {
        let iv = make_image_view(Rect::new(x, header_y + 14., 15., 15.), &mark, 1.0);
        add_subview(&root, &iv);
        x += 21.0;
    }
    let header_title = match &menu.active_team {
        Some(team) if !team.is_empty() => team.clone(),
        _ => desktop_model::PRODUCT.to_owned(),
    };
    // The connected providers by icon, then one button while any is missing: it is how the
    // person gets to Providers, and it says which one is gone.
    let connected: Vec<_> = menu
        .providers
        .iter()
        .filter(|p| p.connected)
        .filter_map(|p| Some((p.name.as_str(), provider_image(&p.word, 15.)?)))
        .collect();
    let missing: Vec<&str> = menu
        .providers
        .iter()
        .filter(|p| !p.connected)
        .map(|p| p.name.as_str())
        .collect();
    let providers_width = (connected.len() + usize::from(!missing.is_empty())) as f64 * 26.;
    let title_lbl = make_label(
        Rect::new(
            x,
            header_y + 13.,
            (POPOVER_WIDTH - x - providers_width - 12.).max(60.),
            18.,
        ),
        &header_title,
        &font_system(13.0, 0.3),
        &color_label(),
        None,
    );
    add_subview(&root, &title_lbl);

    let mut px = POPOVER_WIDTH - 12.0 - providers_width;
    let mut pill = |page: &mut Page<'_>, tip: &str, picture: &AnyObject, inset: f64| {
        let rect = Rect::new(px, header_y + 10., 24., 24.);
        px += 26.0;
        let rest = color_clear();
        let bg = make_box(rect, 6.0, &rest, None);
        add_subview(&root, &bg);
        page.hover(bg, rest, color_surface_hover());
        let size = 24. - 2. * inset;
        let at = Rect::new(rect.origin.x + inset, rect.origin.y + inset, size, size);
        set_frame(picture, at);
        add_subview(&root, picture);
        // Last, over the picture, or the picture gets the clicks.
        page.button(&root, rect, tip, tip, &MenuAction::OpenTools);
    };
    for (name, img) in connected {
        let icon = make_image_view(Rect::new(0., 0., 15., 15.), &img, 1.);
        pill(page, &format!("{name} · Connected"), &icon, 4.5);
    }
    if !missing.is_empty() {
        let tip = format!("Connect a provider · {} not connected", missing.join(", "));
        let plus = make_label(
            Rect::new(0., 0., 0., 0.),
            "+",
            &font_system(14., 0.2),
            &color_secondary(),
            Some(ALIGN_CENTER),
        );
        pill(page, &tip, &plus, 3.);
    }

    let header_div_y = header_y - 1.0;
    add_subview(&root, &make_divider(header_div_y));

    // 2. Bottom fixed chrome: compact toolbar + optional update-ready banner
    let mut bottom_y = 0.0;
    let has = |wanted: &MenuAction| menu.rows.iter().any(|r| &r.action == wanted);
    // Label, width, look, tooltip and action: from the left, then from the right.
    let (label, second, third) = (color_label(), color_secondary(), color_tertiary());
    let left = [
        (
            "Open rondun ↗",
            102.,
            (0.25, &label),
            "Open the rondun window",
            MenuAction::OpenNow,
        ),
        (
            "History",
            54.,
            (0., &second),
            "View finished sessions",
            MenuAction::OpenHistory,
        ),
    ];
    let right = [
        ("Quit", 38., (0., &third), "Quit rondun", MenuAction::Quit),
        (
            "⚙",
            30.,
            (0., &second),
            "Open Settings",
            MenuAction::OpenSettings,
        ),
        (
            "+ Link",
            48.,
            (0.2, &second),
            "Link a repository or folder",
            MenuAction::AddRepo,
        ),
    ];
    if left.iter().chain(&right).any(|(.., action)| has(action)) {
        let mut lx = 10.0;
        for (text, w, (weight, color), tip, action) in &left {
            if has(action) {
                let frame = Rect::new(lx, 7., *w, 24.);
                add_toolbar_button(page, &root, frame, text, (*weight, color), tip, action);
                lx += w + 4.0;
            }
        }
        let mut rx = POPOVER_WIDTH - 10.0;
        for (text, w, (weight, color), tip, action) in &right {
            if has(action) {
                rx -= w;
                let frame = Rect::new(rx, 7., *w, 24.);
                add_toolbar_button(page, &root, frame, text, (*weight, color), tip, action);
                rx -= 2.0;
            }
        }
        bottom_y = TOOLBAR_HEIGHT;
        add_subview(&root, &make_divider(bottom_y));
        bottom_y += 1.0;
    }

    if let Some((line, button)) = update_ready_banner(&menu) {
        let banner_bg = make_box(
            Rect::new(0., bottom_y, POPOVER_WIDTH, UPDATE_BANNER_HEIGHT),
            0.0,
            &color_continue_bg(),
            None,
        );
        add_subview(&root, &banner_bg);
        let lbl = make_label(
            Rect::new(14., bottom_y + 9., POPOVER_WIDTH - 100., 16.),
            &line.text,
            &font_system(11.5, 0.2),
            &color_label(),
            None,
        );
        add_subview(&root, &lbl);
        page.button(
            &root,
            Rect::new(0., bottom_y, POPOVER_WIDTH - 80., UPDATE_BANNER_HEIGHT),
            &line.text,
            &line.text,
            &line.action,
        );

        let pill_rect = Rect::new(POPOVER_WIDTH - 76., bottom_y + 6., 64., 22.);
        let rest = color_continue_bg();
        let hover = color_continue_hover();
        let pill = make_box(pill_rect, 6.0, &rest, None);
        add_subview(&root, &pill);
        page.hover(pill, rest, hover);
        let btn_lbl = make_label(
            Rect::new(POPOVER_WIDTH - 76., bottom_y + 9., 64., 15.),
            &button.text,
            &font_system(11.0, 0.3),
            &color_label(),
            Some(ALIGN_CENTER),
        );
        add_subview(&root, &btn_lbl);
        let tip = "Update rondun now";
        page.button(&root, pill_rect, tip, tip, &button.action);

        bottom_y += UPDATE_BANNER_HEIGHT;
        add_subview(&root, &make_divider(bottom_y));
        bottom_y += 1.0;
    }

    // Your turn stays above Working, with a scroll area of its own on busy days.
    let turn_y = header_div_y - layout.turn_height();
    layout.turn(page, &root, turn_y);
    let cards = (heights.cards > 0.).then(|| {
        let doc_h = layout.card_heights().iter().sum();
        let bottom = turn_y - heights.cards;
        let doc = scroll_document(&root, bottom, heights.cards, doc_h, scrolled.cards);
        layout.cards(page, &doc, doc_h);
        doc
    });
    let bar_y = turn_y - heights.cards - layout.bar_height();
    layout.bar(page, &root, bar_y);
    let scroll_h = bar_y - bottom_y;
    let doc_h = lower_heights(&menu, layout)
        .iter()
        .sum::<f64>()
        .max(scroll_h);
    let doc = scroll_document(&root, bottom_y, scroll_h, doc_h, scrolled.list);
    let mut y = layout.list(page, &doc, doc_h - 4.);

    // Their turn and Quiet: a heading with its count, and a row a session.
    for (section, title) in [
        (MenuSection::TheirTurn, "Their turn"),
        (MenuSection::Quiet, "Quiet"),
    ] {
        let rows: Vec<&MenuRow> = menu.rows.iter().filter(|r| r.section == section).collect();
        if rows.is_empty() {
            continue;
        }
        y -= 22.0;
        let lbl = make_label(
            Rect::new(14., y + 4., POPOVER_WIDTH - 60., 14.),
            title,
            &font_system(10.0, 0.35),
            &color_tertiary(),
            None,
        );
        let cnt = make_label(
            Rect::new(POPOVER_WIDTH - 46., y + 4., 32., 14.),
            &rows.len().to_string(),
            &font_mono(10.0, 0.2),
            &color_tertiary(),
            Some(ALIGN_RIGHT),
        );
        add_subview(&doc, &lbl);
        add_subview(&doc, &cnt);
        for row in rows {
            y -= 44.0;
            add_session_row(page, &doc, y, row);
        }
        y -= 4.0;
    }

    // Info lines (empty state or "N ended today")
    let info = visible_info_rows(&menu);
    if !info.is_empty() {
        y -= 4.0;
        for row in info {
            y -= 26.0;
            let row_rect = Rect::new(8., y, POPOVER_WIDTH - 16., 24.);
            if row.action != MenuAction::None {
                let rest = color_clear();
                let hover = color_surface_hover();
                let bg = make_box(row_rect, 6.0, &rest, None);
                add_subview(&doc, &bg);
                page.hover(bg, rest, hover);
            }
            let lbl_color = if row.action != MenuAction::None {
                color_secondary()
            } else {
                color_tertiary()
            };
            let lbl = make_label(
                Rect::new(14., y + 4., POPOVER_WIDTH - 28., 16.),
                &row.text,
                &font_system(12.0, 0.0),
                &lbl_color,
                None,
            );
            add_subview(&doc, &lbl);
            if row.action != MenuAction::None {
                page.button(&doc, row_rect, &row.text, &row.text, &row.action);
            }
        }
    }

    let Page {
        controls,
        ages,
        hovers,
        ..
    } = made;
    let drawn = Drawn {
        root,
        controls,
        ages,
        hovers,
        cards,
        list: doc,
        menu,
    };
    (drawn, size)
}

pub struct StatusItem {
    item: Retained<AnyObject>,
    popover: Retained<AnyObject>,
    target: Retained<MenuTarget>,
    /// The button shows the mark as an image; when false, as text.
    image: bool,
    /// The number beside the mark, as the button has it.
    badge: String,
}

impl StatusItem {
    pub fn new(on_pick: OnPick) -> io::Result<StatusItem> {
        let mtm = MainThreadMarker::new().ok_or_else(|| {
            io::Error::other("the menu bar item can only be made on the main thread")
        })?;
        // SAFETY: documented class methods; the status bar lives as long as the app.
        let item: Retained<AnyObject> = unsafe {
            let bar: *mut AnyObject = msg_send![class!(NSStatusBar), systemStatusBar];
            msg_send![bar, statusItemWithLength: VARIABLE_LENGTH]
        };
        // SAFETY: NSPopover initialization on the main thread.
        let popover: Retained<AnyObject> = unsafe {
            let alloc: Allocated<AnyObject> = msg_send![class!(NSPopover), alloc];
            let p: Retained<AnyObject> = msg_send![alloc, init];
            let _: () = msg_send![&*p, setBehavior: POPOVER_TRANSIENT];
            let _: () = msg_send![&*p, setAnimates: true];
            p
        };
        let target = MenuTarget::new(mtm, on_pick);
        *target.ivars().popover.borrow_mut() = Some(popover.clone());
        *target.ivars().item.borrow_mut() = Some(item.clone());
        // SAFETY: the target answers `popoverDidClose:` and outlives the popover's use of it; the
        // popover doesn't retain its delegate, and `drop` clears it.
        unsafe {
            let _: () = msg_send![&*popover, setDelegate: &*target];
        }
        let mut image = false;
        // SAFETY: `button` is the item's NSStatusBarButton; wire its click to `togglePopover:`.
        unsafe {
            let button: *mut AnyObject = msg_send![&*item, button];
            if !button.is_null() {
                let _: () = msg_send![button, setTarget: &*target];
                let _: () = msg_send![button, setAction: sel!(togglePopover:)];
                let tip = NSString::from_str(desktop_model::PRODUCT);
                let _: () = msg_send![button, setToolTip: &*tip];
                if let Some(mark) = mark_image() {
                    let _: () = msg_send![button, setImage: &*mark];
                    let _: () = msg_send![button, setImagePosition: IMAGE_LEFT];
                    image = true;
                }
            }
        }
        let this = StatusItem {
            item,
            popover,
            target,
            image,
            badge: String::new(),
        };
        this.write_badge();
        Ok(this)
    }

    pub fn set(&mut self, menu: &Menu, badge: &str, now: Millis) {
        if self.badge != badge {
            self.badge = badge.to_owned();
            self.write_badge();
        }
        self.target.give(menu, now);
    }

    /// The mark is the button's image; the title is the number that needs the person, empty when
    /// there is none. Without the image, the mark is text before it.
    fn write_badge(&self) {
        let title = match (self.image, self.badge.is_empty()) {
            (true, _) => self.badge.clone(),
            (false, true) => TEXT_MARK.to_owned(),
            (false, false) => format!("{TEXT_MARK} {}", self.badge),
        };
        // SAFETY: `button` is the item's NSStatusBarButton; `setTitle:` takes an NSString.
        unsafe {
            let button: *mut AnyObject = msg_send![&*self.item, button];
            if !button.is_null() {
                let _: () = msg_send![button, setTitle: &*NSString::from_str(&title)];
            }
        }
    }
}

impl Drop for StatusItem {
    fn drop(&mut self) {
        self.target.closed();
        // Break retain cycles between target and popover/status item first.
        let _ = self.target.ivars().popover.borrow_mut().take();
        let _ = self.target.ivars().item.borrow_mut().take();
        // SAFETY: closes popover and removes the item from the menu bar.
        unsafe {
            let _: () = msg_send![&*self.popover, setDelegate: std::ptr::null::<AnyObject>()];
            let _: () = msg_send![&*self.popover, close];
            let bar: *mut AnyObject = msg_send![class!(NSStatusBar), systemStatusBar];
            let _: () = msg_send![bar, removeStatusItem: &*self.item];
        }
    }
}

pub fn open_terminal(folder: &str, command: &str) -> io::Result<()> {
    let status = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(crate::terminal_script(folder, command))
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("osascript ended with {status}")))
    }
}

pub fn reduce_motion() -> bool {
    let ws = NSWorkspace::sharedWorkspace();
    // SAFETY: a documented BOOL property of NSWorkspace.
    unsafe { msg_send![&*ws, accessibilityDisplayShouldReduceMotion] }
}

pub fn tray() -> Tray {
    Tray::Shown
}

/// Whether this process runs from an app bundle. UserNotifications aborts the process when
/// it doesn't (a binary run straight from `target/`), so nothing asks then.
fn in_app_bundle() -> bool {
    // SAFETY: `mainBundle` and `bundleIdentifier` are documented NSBundle methods that return
    // an object or nil; nothing is kept past this call.
    unsafe {
        let bundle: *mut AnyObject = msg_send![class!(NSBundle), mainBundle];
        if bundle.is_null() {
            return false;
        }
        let id: *mut AnyObject = msg_send![bundle, bundleIdentifier];
        !id.is_null()
    }
}

pub fn ask_notifications(done: impl FnOnce(NotificationAnswer) + Send + 'static) {
    if !in_app_bundle() {
        done(NotificationAnswer::Unavailable);
        return;
    }
    // The notification center can wait on its service: ask from a thread of its own.
    let started = std::thread::Builder::new()
        .name("notification-permission".into())
        .spawn(move || {
            let done = std::sync::Mutex::new(Some(done));
            let completion = block2::RcBlock::new(move |granted: Bool, error: *mut NSError| {
                let answer = if granted.as_bool() {
                    NotificationAnswer::Allowed
                } else if error.is_null() {
                    NotificationAnswer::Denied
                } else {
                    // An unsigned or ad hoc signed build gets an error instead of a prompt.
                    NotificationAnswer::Unavailable
                };
                if let Some(done) = done.lock().ok().and_then(|mut d| d.take()) {
                    done(answer);
                }
            });
            UNUserNotificationCenter::currentNotificationCenter()
                .requestAuthorizationWithOptions_completionHandler(
                    UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                    &completion,
                );
        });
    if let Err(e) = started {
        eprintln!("rondun: could not ask for notification permission: {e}");
    }
}

#[cfg(test)]
mod tests {
    use desktop_model::menu::{MenuParts, MenuProject, MenuSession, WorkingList};

    use super::*;

    fn size(image: &AnyObject) -> Size {
        // SAFETY: a documented NSSize property of NSImage.
        unsafe { msg_send![image, size] }
    }

    #[test]
    fn the_mark_is_an_18_point_template_image() {
        objc2::rc::autoreleasepool(|_| {
            let read = read_mark().expect("AppKit reads the mark");
            let page = Size {
                width: MARK_POINTS,
                height: MARK_POINTS,
            };
            assert_eq!(size(&read), page, "the PDF's page is 18 by 18 points");

            let mark = mark_image().expect("the mark is made");
            assert_eq!(size(&mark), page);
            // SAFETY: documented NSImage properties.
            let (template, reps): (bool, usize) = unsafe {
                let reps: *mut AnyObject = msg_send![&*mark, representations];
                (msg_send![&*mark, isTemplate], msg_send![reps, count])
            };
            assert!(template, "the mark follows the menu bar's colour");
            assert!(reps >= 1, "the mark has something to draw");
        });
    }

    #[test]
    fn provider_icons_load_with_expected_template_mode() {
        objc2::rc::autoreleasepool(|_| {
            for (word, expected_template) in [
                ("claude-code", false),
                ("antigravity", false),
                ("codex", true),
                ("cursor", true),
            ] {
                let img = provider_image(word, 14.0).expect(word);
                assert_eq!(
                    size(&img),
                    Size {
                        width: 14.0,
                        height: 14.0
                    }
                );
                // SAFETY: documented NSImage property.
                let is_template: bool = unsafe { msg_send![&*img, isTemplate] };
                assert_eq!(is_template, expected_template, "{word}");
            }
            assert!(provider_image("unknown", 14.0).is_none());
        });
    }

    fn row(id: &str, section: MenuSection) -> MenuRow {
        MenuRow {
            text: format!("Session {id}"),
            detail: "Claude Code · rondun".into(),
            context: Some(MenuSession {
                project_id: "p1".into(),
                project: "rondun".into(),
                last_event_at: Millis::ZERO,
                reason: None,
            }),
            tone: Some(Tone::Ok),
            agent: Some("claude-code".into()),
            plan_badge: None,
            provenance: None,
            continue_action: None,
            section,
            action: MenuAction::OpenWork(id.into()),
            separated: false,
        }
    }

    /// The model's own empty menu with these rows in it, under one project.
    fn menu(rows: Vec<MenuRow>) -> Menu {
        let mut menu = menu::menu(&MenuParts::default());
        menu.rows.retain(|r| r.text != "No agent is working");
        menu.rows.splice(0..0, rows);
        menu.projects = vec![MenuProject {
            id: "p1".into(),
            name: "rondun".into(),
        }];
        menu
    }

    fn many(section: MenuSection, n: usize) -> impl Iterator<Item = MenuRow> {
        (0..n).map(move |i| row(&format!("{section:?}{i}"), section))
    }

    #[test]
    fn the_popover_grows_with_its_rows_and_then_scrolls() {
        let of = |m: &Menu| heights(m, &Layout::new(m));
        let empty = menu(Vec::new());
        let few = menu(many(MenuSection::Active, 3).collect());
        let busy = menu(many(MenuSection::Active, 40).collect());
        assert!(of(&empty).popover < of(&few).popover);
        assert!(of(&few).popover < of(&busy).popover);
        let most = HEADER_HEIGHT + 1. + MAX_BODY_HEIGHT + TOOLBAR_HEIGHT + 1.;
        assert!(of(&busy).popover <= most);
        // Folding Your turn away or a project leaves no room for what doesn't show.
        let mut folded = few.clone();
        folded.view.closed.insert("p1".into());
        assert!(of(&folded).popover < of(&few).popover);
    }

    /// A scroll area with more in it ends in the middle of a row, never between two: that is all
    /// that shows there is more, because the scrollers hide themselves.
    #[test]
    fn a_scroll_area_with_more_in_it_ends_inside_a_row() {
        assert_eq!(shown_height(&[57.; 3], 200.), 171., "all of it fits");
        assert_eq!(shown_height(&[57.; 8], 226.), 199.);
        for (cards, working) in [(8, 12), (0, 40), (3, 40), (1, 0), (20, 1), (5, 5)] {
            let rows = many(MenuSection::Attention, cards)
                .chain(many(MenuSection::Active, working))
                .collect();
            let mut m = menu(rows);
            for list in [WorkingList::Projects, WorkingList::Recent] {
                m.view.list = list;
                let layout = Layout::new(&m);
                let h = heights(&m, &layout);
                for (shown, rows) in [
                    (h.cards, layout.card_heights()),
                    (h.list, lower_heights(&m, &layout)),
                ] {
                    let mut edge = 0.;
                    let all: f64 = rows.iter().sum();
                    let cut = rows.iter().any(|r| {
                        edge += r;
                        // At least a third of the row shows, and a third is missing.
                        (edge - r + r / 3. ..edge - r / 3.).contains(&shown)
                    });
                    assert!(shown >= all || cut, "{shown} of {all}: {m:?}");
                }
            }
        }
    }
}
