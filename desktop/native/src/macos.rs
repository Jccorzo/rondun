//! macOS: the menu bar item (`NSStatusItem` with a transient `NSPopover`), `NSOpenPanel` folder
//! picker, Terminal.app, and reduced motion.
//!
//! `NSStatusBar`, `NSStatusItem`, `NSPopover`, `NSViewController`, `NSOpenPanel`, `NSView`,
//! `NSScrollView`, `NSBox`, `NSButton`, `NSTextField`, `NSImage`, `NSImageView`, `NSColor`,
//! `NSFont`, `NSData`, and `NSTrackingArea` are reached by class name: their `objc2-app-kit`
//! features are not among the ones GPUI turns on, and a new feature would compile GPUI's copy of
//! `objc2-app-kit` a second time (desktop/experience.md, 12.5).

// Calls into the system: every unsafe block says why it is sound.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::io;
use std::process::Command;

use desktop_model::menu::{Menu, MenuAction, MenuRow, MenuSection};
use desktop_model::notifications::NotificationAnswer;
use desktop_model::style::Tone;
use objc2::encode::{Encode, Encoding};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyObject, Bool, NSObject};
use objc2::{
    DefinedClass as _, MainThreadMarker, MainThreadOnly, class, define_class, msg_send, sel,
};
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSError, NSString};
use objc2_user_notifications::{UNAuthorizationOptions, UNUserNotificationCenter};

use crate::{CONTINUE_TAG_OFFSET, MenuLine, Tray};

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
        // The owner stays alive in `MenuTarget.hovers` until `detach()` removes the tracking area.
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

pub struct Ivars {
    on_pick: RefCell<Box<dyn Fn(usize) + Send>>,
    popover: RefCell<Option<Retained<AnyObject>>>,
    item: RefCell<Option<Retained<AnyObject>>>,
    hovers: RefCell<Vec<Retained<HoverOwner>>>,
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

        #[unsafe(method(pick:))]
        fn pick(&self, sender: &AnyObject) {
            // SAFETY: NSButton and NSMenuItem both expose `tag`.
            let i: isize = unsafe { msg_send![sender, tag] };
            if let Some(popover) = self.ivars().popover.borrow().clone() {
                // SAFETY: closes the popover before running the chosen action.
                unsafe {
                    let _: () = msg_send![&*popover, performClose: sender];
                }
            }
            if let Ok(i) = usize::try_from(i) {
                (self.ivars().on_pick.borrow())(i);
            }
        }
    }
);

impl MenuTarget {
    fn new(mtm: MainThreadMarker, on_pick: Box<dyn Fn(usize) + Send>) -> Retained<MenuTarget> {
        let this = MenuTarget::alloc(mtm).set_ivars(Ivars {
            on_pick: RefCell::new(on_pick),
            popover: RefCell::new(None),
            item: RefCell::new(None),
            hovers: RefCell::new(Vec::new()),
        });
        // SAFETY: `init` of NSObject.
        unsafe { msg_send![super(this), init] }
    }

    fn replace_hovers(&self, next: Vec<Retained<HoverOwner>>) {
        let old = std::mem::replace(&mut *self.ivars().hovers.borrow_mut(), next);
        for owner in old {
            owner.detach();
        }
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

fn make_hit_button(
    frame: Rect,
    tag: usize,
    tooltip: &str,
    target: &MenuTarget,
) -> Retained<AnyObject> {
    // SAFETY: borderless NSButton overlay whose target outlives the popover.
    unsafe {
        let alloc: Allocated<AnyObject> = msg_send![class!(NSButton), alloc];
        let btn: Retained<AnyObject> = msg_send![alloc, initWithFrame: frame];
        let empty = NSString::from_str("");
        let _: () = msg_send![&*btn, setTitle: &*empty];
        let _: () = msg_send![&*btn, setBordered: false];
        let _: () = msg_send![&*btn, setTarget: target];
        let _: () = msg_send![&*btn, setAction: sel!(pick:)];
        let _: () = msg_send![&*btn, setTag: tag as isize];
        if !tooltip.is_empty() {
            let tip = NSString::from_str(tooltip);
            let _: () = msg_send![&*btn, setToolTip: &*tip];
        }
        btn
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
fn visible_info_rows(menu: &Menu) -> Vec<(usize, &MenuRow)> {
    menu.rows
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            r.section == MenuSection::Info
                && !(r.action == MenuAction::OpenHistory && r.text == "History")
        })
        .collect()
}

/// Finds an actionable update-ready banner in the footer, if a newer version is ready.
fn update_ready_banner(menu: &Menu) -> Option<(usize, String, usize, String)> {
    let update_idx = menu
        .rows
        .iter()
        .position(|r| r.action == MenuAction::Update)?;
    let button_label = menu.rows[update_idx].text.clone();
    let label_idx = update_idx.checked_sub(1)?;
    let line = menu.rows[label_idx].text.clone();
    Some((label_idx, line, update_idx, button_label))
}

/// Natural height of the scrollable sessions body (before clamping to `MAX_BODY_HEIGHT`).
fn body_natural_height(menu: &Menu) -> f64 {
    let mut h = 8.0; // top & bottom breathing room
    let attention: Vec<_> = menu
        .rows
        .iter()
        .filter(|r| r.section == MenuSection::Attention)
        .collect();
    if !attention.is_empty() {
        h += 22.0; // section label
        for r in &attention {
            h += if r.detail.is_empty() { 38.0 } else { 52.0 } + 6.0;
        }
        h += 4.0;
    }
    let active_count = menu
        .rows
        .iter()
        .filter(|r| r.section == MenuSection::Active)
        .count();
    if active_count > 0 {
        h += 22.0 + active_count as f64 * 44.0 + 4.0;
    }
    let waiting_count = menu
        .rows
        .iter()
        .filter(|r| r.section == MenuSection::Waiting)
        .count();
    if waiting_count > 0 {
        h += 22.0 + waiting_count as f64 * 44.0 + 4.0;
    }
    let theirs_count = menu
        .rows
        .iter()
        .filter(|r| r.section == MenuSection::TheirTurn)
        .count();
    if theirs_count > 0 {
        h += 22.0 + theirs_count as f64 * 44.0 + 4.0;
    }
    let quiet_count = menu
        .rows
        .iter()
        .filter(|r| r.section == MenuSection::Quiet)
        .count();
    if quiet_count > 0 {
        h += 22.0 + quiet_count as f64 * 44.0 + 4.0;
    }
    let info_count = visible_info_rows(menu).len();
    if info_count > 0 {
        h += 4.0 + info_count as f64 * 26.0 + 4.0;
    }
    h.max(46.0)
}

/// Total height of the popover window, capping the scrollable sessions area at `MAX_BODY_HEIGHT`.
fn popover_height(menu: &Menu) -> f64 {
    let body_h = body_natural_height(menu).min(MAX_BODY_HEIGHT);
    let update_h = if update_ready_banner(menu).is_some() {
        UPDATE_BANNER_HEIGHT + 1.0
    } else {
        0.0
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
    let toolbar_h = if has_toolbar {
        TOOLBAR_HEIGHT + 1.0
    } else {
        0.0
    };
    (HEADER_HEIGHT + 1.0 + body_h + update_h + toolbar_h).max(112.0)
}

/// Adds a hoverable session row for `Active` or `Waiting` sections inside the scroll document.
#[allow(clippy::too_many_arguments)]
fn add_session_row(
    mtm: MainThreadMarker,
    doc: &AnyObject,
    hovers: &mut Vec<Retained<HoverOwner>>,
    y: f64,
    idx: usize,
    row: &MenuRow,
    target: &MenuTarget,
) {
    let row_h = 42.0;
    let row_rect = Rect::new(8., y + 1., POPOVER_WIDTH - 16., row_h);
    let rest = color_clear();
    let hover = color_surface_hover();
    let bg = make_box(row_rect, 7.0, &rest, None);
    add_subview(doc, &bg);
    if row.action != MenuAction::None {
        hovers.push(HoverOwner::attach(mtm, bg, rest, hover));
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
            &color_accent(),
            Some(ALIGN_CENTER),
        );
        add_subview(doc, &pill);
        add_subview(doc, &p);
    }

    if row.action != MenuAction::None {
        let hit = make_hit_button(row_rect, idx, &row.detail, target);
        add_subview(doc, &hit);
    }
}

/// Adds a compact hoverable pill button in the bottom toolbar.
#[allow(clippy::too_many_arguments)]
fn add_toolbar_button(
    mtm: MainThreadMarker,
    parent: &AnyObject,
    hovers: &mut Vec<Retained<HoverOwner>>,
    frame: Rect,
    label: &str,
    weight: f64,
    color: &AnyObject,
    tag: usize,
    tooltip: &str,
    target: &MenuTarget,
) {
    let rest = color_clear();
    let hover = color_surface_hover();
    let bg = make_box(frame, 6.0, &rest, None);
    add_subview(parent, &bg);
    hovers.push(HoverOwner::attach(mtm, bg, rest, hover));

    let lbl = make_label(
        Rect::new(frame.origin.x, frame.origin.y + 4., frame.size.width, 16.),
        label,
        &font_system(11.5, weight),
        color,
        Some(ALIGN_CENTER),
    );
    add_subview(parent, &lbl);

    let hit = make_hit_button(frame, tag, tooltip, target);
    add_subview(parent, &hit);
}

/// Builds the AppKit `NSView` for the popover from the model's [`Menu`].
fn build_popover_view(
    mtm: MainThreadMarker,
    menu: &Menu,
    target: &MenuTarget,
) -> (Retained<AnyObject>, Size, Vec<Retained<HoverOwner>>) {
    let height = popover_height(menu);
    let size = Size {
        width: POPOVER_WIDTH,
        height,
    };
    let mut hovers: Vec<Retained<HoverOwner>> = Vec::new();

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
        Some(team) if !team.is_empty() => format!("{} · {team}", desktop_model::PRODUCT),
        _ => desktop_model::PRODUCT.to_owned(),
    };
    let providers_width = if menu.providers.is_empty() {
        0.0
    } else {
        menu.providers.len() as f64 * 28.0 + 4.0
    };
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

    // Real provider icon pills on the right of the header (clicking opens Providers).
    if !menu.providers.is_empty() {
        let tools_idx = menu
            .rows
            .iter()
            .position(|r| r.action == MenuAction::OpenTools);
        let mut px = POPOVER_WIDTH - 12.0 - menu.providers.len() as f64 * 28.0 + 4.0;
        for prov in &menu.providers {
            let pill_rect = Rect::new(px, header_y + 10., 24., 24.);
            let rest = color_surface_soft();
            let hover = color_surface_hover();
            let pill = make_box(pill_rect, 6.0, &rest, None);
            add_subview(&root, &pill);
            if tools_idx.is_some() {
                hovers.push(HoverOwner::attach(mtm, pill, rest, hover));
            }
            if let Some(img) = provider_image(&prov.word, 14.0) {
                let alpha = if prov.connected { 1.0 } else { 0.35 };
                let iv = make_image_view(Rect::new(px + 5., header_y + 15., 14., 14.), &img, alpha);
                add_subview(&root, &iv);
            }
            if prov.connected {
                let dot = make_box(
                    Rect::new(px + 18., header_y + 9., 6., 6.),
                    3.0,
                    &color_tone(Some(Tone::Ok)),
                    None,
                );
                add_subview(&root, &dot);
            }
            if let Some(idx) = tools_idx {
                let status = if prov.connected {
                    "Connected"
                } else {
                    "Not connected"
                };
                let tip = format!("{} · {status}", prov.name);
                let hit = make_hit_button(pill_rect, idx, &tip, target);
                add_subview(&root, &hit);
            }
            px += 28.0;
        }
    }

    let header_div_y = header_y - 1.0;
    add_subview(&root, &make_divider(header_div_y));

    // 2. Bottom fixed chrome: compact toolbar + optional update-ready banner
    let mut bottom_y = 0.0;
    let open_now_idx = menu
        .rows
        .iter()
        .position(|r| r.action == MenuAction::OpenNow);
    let history_idx = menu
        .rows
        .iter()
        .position(|r| r.action == MenuAction::OpenHistory);
    let add_repo_idx = menu
        .rows
        .iter()
        .position(|r| r.action == MenuAction::AddRepo);
    let settings_idx = menu
        .rows
        .iter()
        .position(|r| r.action == MenuAction::OpenSettings);
    let quit_idx = menu.rows.iter().position(|r| r.action == MenuAction::Quit);

    let has_toolbar = open_now_idx.is_some()
        || history_idx.is_some()
        || add_repo_idx.is_some()
        || settings_idx.is_some()
        || quit_idx.is_some();

    if has_toolbar {
        let mut lx = 10.0;
        if let Some(idx) = open_now_idx {
            let w = 88.0;
            add_toolbar_button(
                mtm,
                &root,
                &mut hovers,
                Rect::new(lx, 7., w, 24.),
                "Open rondun",
                0.25,
                &color_label(),
                idx,
                "Open the rondun window",
                target,
            );
            lx += w + 4.0;
        }
        if let Some(idx) = history_idx {
            let w = 54.0;
            add_toolbar_button(
                mtm,
                &root,
                &mut hovers,
                Rect::new(lx, 7., w, 24.),
                "History",
                0.0,
                &color_secondary(),
                idx,
                "View finished sessions",
                target,
            );
        }

        let mut rx = POPOVER_WIDTH - 10.0;
        if let Some(idx) = quit_idx {
            let w = 38.0;
            rx -= w;
            add_toolbar_button(
                mtm,
                &root,
                &mut hovers,
                Rect::new(rx, 7., w, 24.),
                "Quit",
                0.0,
                &color_tertiary(),
                idx,
                "Quit rondun",
                target,
            );
            rx -= 2.0;
        }
        if let Some(idx) = settings_idx {
            let w = 58.0;
            rx -= w;
            add_toolbar_button(
                mtm,
                &root,
                &mut hovers,
                Rect::new(rx, 7., w, 24.),
                "Settings",
                0.0,
                &color_secondary(),
                idx,
                "Open Settings",
                target,
            );
            rx -= 2.0;
        }
        if let Some(idx) = add_repo_idx {
            let w = 48.0;
            rx -= w;
            add_toolbar_button(
                mtm,
                &root,
                &mut hovers,
                Rect::new(rx, 7., w, 24.),
                "+ Link",
                0.2,
                &color_secondary(),
                idx,
                "Link a repository or folder",
                target,
            );
        }

        bottom_y = TOOLBAR_HEIGHT;
        add_subview(&root, &make_divider(bottom_y));
        bottom_y += 1.0;
    }

    if let Some((label_idx, line_text, update_idx, btn_label)) = update_ready_banner(menu) {
        let banner_bg = make_box(
            Rect::new(0., bottom_y, POPOVER_WIDTH, UPDATE_BANNER_HEIGHT),
            0.0,
            &color_continue_bg(),
            None,
        );
        add_subview(&root, &banner_bg);
        let lbl = make_label(
            Rect::new(14., bottom_y + 9., POPOVER_WIDTH - 100., 16.),
            &line_text,
            &font_system(11.5, 0.2),
            &color_label(),
            None,
        );
        add_subview(&root, &lbl);
        let lbl_hit = make_hit_button(
            Rect::new(0., bottom_y, POPOVER_WIDTH - 80., UPDATE_BANNER_HEIGHT),
            label_idx,
            &line_text,
            target,
        );
        add_subview(&root, &lbl_hit);

        let pill_rect = Rect::new(POPOVER_WIDTH - 76., bottom_y + 6., 64., 22.);
        let rest = color_continue_bg();
        let hover = color_continue_hover();
        let pill = make_box(pill_rect, 6.0, &rest, None);
        add_subview(&root, &pill);
        hovers.push(HoverOwner::attach(mtm, pill, rest, hover));
        let btn_lbl = make_label(
            Rect::new(POPOVER_WIDTH - 76., bottom_y + 9., 64., 15.),
            &btn_label,
            &font_system(11.0, 0.3),
            &color_accent(),
            Some(ALIGN_CENTER),
        );
        add_subview(&root, &btn_lbl);
        let hit = make_hit_button(pill_rect, update_idx, "Update rondun now", target);
        add_subview(&root, &hit);

        bottom_y += UPDATE_BANNER_HEIGHT;
        add_subview(&root, &make_divider(bottom_y));
        bottom_y += 1.0;
    }

    // 3. Scrollable sessions body filling [bottom_y .. header_div_y]
    let scroll_h = (header_div_y - bottom_y).max(46.0);
    let doc_h = body_natural_height(menu).max(scroll_h);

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

    let indexed: Vec<(usize, &MenuRow)> = menu.rows.iter().enumerate().collect();
    let mut y = doc_h - 4.0;

    // 3a. Needs you (Attention)
    let attention: Vec<(usize, &MenuRow)> = indexed
        .iter()
        .copied()
        .filter(|(_, r)| r.section == MenuSection::Attention)
        .collect();
    if !attention.is_empty() {
        y -= 22.0;
        let lbl = make_label(
            Rect::new(14., y + 4., POPOVER_WIDTH - 60., 14.),
            "NEEDS YOU",
            &font_system(10.0, 0.35),
            &color_tertiary(),
            None,
        );
        let cnt = make_label(
            Rect::new(POPOVER_WIDTH - 46., y + 4., 32., 14.),
            &attention.len().to_string(),
            &font_mono(10.0, 0.2),
            &color_tertiary(),
            Some(ALIGN_RIGHT),
        );
        add_subview(&doc, &lbl);
        add_subview(&doc, &cnt);

        for (idx, row) in attention {
            let card_h = if row.detail.is_empty() { 38.0 } else { 52.0 };
            y -= card_h;
            let card_rect = Rect::new(8., y, POPOVER_WIDTH - 16., card_h);
            let rest = color_surface_soft();
            let hover = color_surface_hover();
            let card = make_box(card_rect, 8.0, &rest, None);
            add_subview(&doc, &card);
            if row.action != MenuAction::None {
                hovers.push(HoverOwner::attach(mtm, card, rest, hover));
            }

            add_provider_avatar(
                &doc,
                16.,
                y + (card_h - 24.) * 0.5,
                row.agent.as_deref(),
                row.tone,
            );

            let has_continue = row.continue_action.is_some();
            let continue_w = if has_continue { 72.0 } else { 0.0 };
            let badge_w = if row.plan_badge.is_some() { 40.0 } else { 0.0 };
            let text_x = 48.0;
            let title_w = (POPOVER_WIDTH - text_x - 16. - continue_w - badge_w).max(80.);
            let sub_w = (POPOVER_WIDTH - text_x - 16. - continue_w).max(80.);

            if row.detail.is_empty() {
                let title = make_label(
                    Rect::new(text_x, y + 11., title_w, 16.),
                    &row.text,
                    &font_system(12.5, 0.25),
                    &color_label(),
                    None,
                );
                add_subview(&doc, &title);
            } else {
                let title = make_label(
                    Rect::new(text_x, y + card_h - 22., title_w, 16.),
                    &row.text,
                    &font_system(12.5, 0.25),
                    &color_label(),
                    None,
                );
                let sub_text = match &row.provenance {
                    Some(p) => format!("{} · {p}", row.detail),
                    None => row.detail.clone(),
                };
                let sub = make_label(
                    Rect::new(text_x, y + 8., sub_w, 15.),
                    &sub_text,
                    &font_system(11.0, 0.0),
                    &color_secondary(),
                    None,
                );
                add_subview(&doc, &title);
                add_subview(&doc, &sub);
            }

            if let Some(badge) = &row.plan_badge {
                let bx = POPOVER_WIDTH - 16. - continue_w - 36.;
                let b = make_label(
                    Rect::new(bx, y + card_h - 22., 34., 16.),
                    badge,
                    &font_mono(10.5, 0.1),
                    &color_secondary(),
                    Some(ALIGN_RIGHT),
                );
                add_subview(&doc, &b);
            }

            if row.action != MenuAction::None {
                let hit = make_hit_button(card_rect, idx, &row.detail, target);
                add_subview(&doc, &hit);
            }

            // Quick-continue pill button layered on top of the card hit region.
            if has_continue {
                let btn_rect = Rect::new(
                    POPOVER_WIDTH - 16. - 66.,
                    y + (card_h - 22.) * 0.5,
                    66.,
                    22.,
                );
                let c_rest = color_continue_bg();
                let c_hover = color_continue_hover();
                let c_box = make_box(btn_rect, 6.0, &c_rest, None);
                add_subview(&doc, &c_box);
                hovers.push(HoverOwner::attach(mtm, c_box, c_rest, c_hover));
                let c_lbl = make_label(
                    Rect::new(btn_rect.origin.x, btn_rect.origin.y + 3.5, 66., 15.),
                    "Continue",
                    &font_system(11.0, 0.3),
                    &color_accent(),
                    Some(ALIGN_CENTER),
                );
                add_subview(&doc, &c_lbl);
                let c_hit = make_hit_button(
                    btn_rect,
                    idx + CONTINUE_TAG_OFFSET,
                    "Continue in another provider",
                    target,
                );
                add_subview(&doc, &c_hit);
            }

            y -= 6.0;
        }
        y -= 4.0;
    }

    // 3b. Your turn (Waiting)
    let waiting: Vec<(usize, &MenuRow)> = indexed
        .iter()
        .copied()
        .filter(|(_, r)| r.section == MenuSection::Waiting)
        .collect();
    if !waiting.is_empty() {
        y -= 22.0;
        let lbl = make_label(
            Rect::new(14., y + 4., POPOVER_WIDTH - 60., 14.),
            "YOUR TURN",
            &font_system(10.0, 0.35),
            &color_tertiary(),
            None,
        );
        let cnt = make_label(
            Rect::new(POPOVER_WIDTH - 46., y + 4., 32., 14.),
            &waiting.len().to_string(),
            &font_mono(10.0, 0.2),
            &color_tertiary(),
            Some(ALIGN_RIGHT),
        );
        add_subview(&doc, &lbl);
        add_subview(&doc, &cnt);

        for (idx, row) in waiting {
            y -= 44.0;
            add_session_row(mtm, &doc, &mut hovers, y, idx, row, target);
        }
        y -= 4.0;
    }

    // 3c. Working (Active)
    let active: Vec<(usize, &MenuRow)> = indexed
        .iter()
        .copied()
        .filter(|(_, r)| r.section == MenuSection::Active)
        .collect();
    if !active.is_empty() {
        y -= 22.0;
        let lbl = make_label(
            Rect::new(14., y + 4., POPOVER_WIDTH - 60., 14.),
            "WORKING",
            &font_system(10.0, 0.35),
            &color_tertiary(),
            None,
        );
        let cnt = make_label(
            Rect::new(POPOVER_WIDTH - 46., y + 4., 32., 14.),
            &active.len().to_string(),
            &font_mono(10.0, 0.2),
            &color_tertiary(),
            Some(ALIGN_RIGHT),
        );
        add_subview(&doc, &lbl);
        add_subview(&doc, &cnt);

        for (idx, row) in active {
            y -= 44.0;
            add_session_row(mtm, &doc, &mut hovers, y, idx, row, target);
        }
        y -= 4.0;
    }

    // 3d. Their turn
    let theirs: Vec<(usize, &MenuRow)> = indexed
        .iter()
        .copied()
        .filter(|(_, r)| r.section == MenuSection::TheirTurn)
        .collect();
    if !theirs.is_empty() {
        y -= 22.0;
        let lbl = make_label(
            Rect::new(14., y + 4., POPOVER_WIDTH - 60., 14.),
            "THEIR TURN",
            &font_system(10.0, 0.35),
            &color_tertiary(),
            None,
        );
        let cnt = make_label(
            Rect::new(POPOVER_WIDTH - 46., y + 4., 32., 14.),
            &theirs.len().to_string(),
            &font_mono(10.0, 0.2),
            &color_tertiary(),
            Some(ALIGN_RIGHT),
        );
        add_subview(&doc, &lbl);
        add_subview(&doc, &cnt);

        for (idx, row) in theirs {
            y -= 44.0;
            add_session_row(mtm, &doc, &mut hovers, y, idx, row, target);
        }
        y -= 4.0;
    }

    // 3e. Quiet
    let quiet: Vec<(usize, &MenuRow)> = indexed
        .iter()
        .copied()
        .filter(|(_, r)| r.section == MenuSection::Quiet)
        .collect();
    if !quiet.is_empty() {
        y -= 22.0;
        let lbl = make_label(
            Rect::new(14., y + 4., POPOVER_WIDTH - 60., 14.),
            "QUIET",
            &font_system(10.0, 0.35),
            &color_tertiary(),
            None,
        );
        let cnt = make_label(
            Rect::new(POPOVER_WIDTH - 46., y + 4., 32., 14.),
            &quiet.len().to_string(),
            &font_mono(10.0, 0.2),
            &color_tertiary(),
            Some(ALIGN_RIGHT),
        );
        add_subview(&doc, &lbl);
        add_subview(&doc, &cnt);

        for (idx, row) in quiet {
            y -= 44.0;
            add_session_row(mtm, &doc, &mut hovers, y, idx, row, target);
        }
        y -= 4.0;
    }

    // 3f. Info lines (empty state or "N ended today")
    let info = visible_info_rows(menu);
    if !info.is_empty() {
        y -= 4.0;
        for (idx, row) in info {
            y -= 26.0;
            let row_rect = Rect::new(8., y, POPOVER_WIDTH - 16., 24.);
            if row.action != MenuAction::None {
                let rest = color_clear();
                let hover = color_surface_hover();
                let bg = make_box(row_rect, 6.0, &rest, None);
                add_subview(&doc, &bg);
                hovers.push(HoverOwner::attach(mtm, bg, rest, hover));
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
                let hit = make_hit_button(row_rect, idx, &row.detail, target);
                add_subview(&doc, &hit);
            }
        }
    }

    // Attach document view and start scrolled to the TOP (highest y in non-flipped coordinates).
    // SAFETY: documented NSScrollView / NSClipView methods on the main thread.
    unsafe {
        let _: () = msg_send![&*scroll, setDocumentView: &*doc];
        let clip: *mut AnyObject = msg_send![&*scroll, contentView];
        if !clip.is_null() {
            let top = Point {
                x: 0.0,
                y: (doc_h - scroll_h).max(0.0),
            };
            let _: () = msg_send![clip, scrollToPoint: top];
            let _: () = msg_send![&*scroll, reflectScrolledClipView: clip];
        }
    }
    add_subview(&root, &scroll);

    (root, size, hovers)
}

pub struct StatusItem {
    mtm: MainThreadMarker,
    item: Retained<AnyObject>,
    popover: Retained<AnyObject>,
    target: Retained<MenuTarget>,
    /// The button shows the mark as an image; when false, as text.
    image: bool,
}

impl StatusItem {
    pub fn new(on_pick: Box<dyn Fn(usize) + Send>) -> io::Result<StatusItem> {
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
        let mut image = false;
        // SAFETY: `button` is the item's NSStatusBarButton; wire its click to `togglePopover:`.
        unsafe {
            let button: *mut AnyObject = msg_send![&*item, button];
            if !button.is_null() {
                let _: () = msg_send![button, setTarget: &*target];
                let _: () = msg_send![button, setAction: sel!(togglePopover:)];
                if let Some(mark) = mark_image() {
                    let _: () = msg_send![button, setImage: &*mark];
                    let _: () = msg_send![button, setImagePosition: IMAGE_LEFT];
                    image = true;
                }
            }
        }
        let mut this = StatusItem {
            mtm,
            item,
            popover,
            target,
            image,
        };
        this.set(&Menu::default(), &[], "");
        Ok(this)
    }

    pub fn set(&mut self, menu: &Menu, _lines: &[MenuLine], badge: &str) {
        // The mark is the button's image; the title is the number that needs the person, empty
        // when there is none. Without the image, the mark is text before it.
        let title = match (self.image, badge.is_empty()) {
            (true, _) => badge.to_owned(),
            (false, true) => TEXT_MARK.to_owned(),
            (false, false) => format!("{TEXT_MARK} {badge}"),
        };
        // SAFETY: `button` is the item's NSStatusBarButton; `setTitle:` takes an NSString.
        unsafe {
            let button: *mut AnyObject = msg_send![&*self.item, button];
            if !button.is_null() {
                let _: () = msg_send![button, setTitle: &*NSString::from_str(&title)];
                let tip = NSString::from_str(desktop_model::PRODUCT);
                let _: () = msg_send![button, setToolTip: &*tip];
            }
        }
        let (content_view, size, hovers) = build_popover_view(self.mtm, menu, &self.target);
        // SAFETY: NSViewController and NSPopover setters on the main thread.
        unsafe {
            let vc_alloc: Allocated<AnyObject> = msg_send![class!(NSViewController), alloc];
            let vc: Retained<AnyObject> = msg_send![vc_alloc, init];
            let _: () = msg_send![&*vc, setView: &*content_view];
            let _: () = msg_send![&*self.popover, setContentViewController: &*vc];
            let _: () = msg_send![&*self.popover, setContentSize: size];
        }
        self.target.replace_hovers(hovers);
    }
}

impl Drop for StatusItem {
    fn drop(&mut self) {
        self.target.replace_hovers(Vec::new());
        // Break retain cycles between target and popover/status item first.
        let _ = self.target.ivars().popover.borrow_mut().take();
        let _ = self.target.ivars().item.borrow_mut().take();
        // SAFETY: closes popover and removes the item from the menu bar.
        unsafe {
            let _: () = msg_send![&*self.popover, close];
            let bar: *mut AnyObject = msg_send![class!(NSStatusBar), systemStatusBar];
            let _: () = msg_send![bar, removeStatusItem: &*self.item];
        }
    }
}

/// Opens the native macOS folder picker (`NSOpenPanel`) on the main thread.
pub fn pick_folder() -> Option<String> {
    let _mtm = MainThreadMarker::new()?;
    // SAFETY: documented AppKit NSOpenPanel APIs called on the main thread.
    unsafe {
        let panel: Retained<AnyObject> = msg_send![class!(NSOpenPanel), openPanel];
        let _: () = msg_send![&*panel, setCanChooseFiles: false];
        let _: () = msg_send![&*panel, setCanChooseDirectories: true];
        let _: () = msg_send![&*panel, setAllowsMultipleSelection: false];
        let _: () = msg_send![&*panel, setCanCreateDirectories: true];
        let msg = NSString::from_str("Choose a repository or folder to track in rondun");
        let _: () = msg_send![&*panel, setMessage: &*msg];
        let prompt = NSString::from_str("Choose");
        let _: () = msg_send![&*panel, setPrompt: &*prompt];
        let response: isize = msg_send![&*panel, runModal];
        // NSModalResponseOK == 1
        if response != 1 {
            return None;
        }
        let url: Option<Retained<AnyObject>> = msg_send![&*panel, URL];
        let url = url?;
        let path: Option<Retained<NSString>> = msg_send![&*url, path];
        path.map(|s| s.to_string())
    }
}

pub fn pick_file() -> Option<String> {
    let _mtm = MainThreadMarker::new()?;
    // SAFETY: documented AppKit NSOpenPanel APIs called on the main thread.
    unsafe {
        let panel: Retained<AnyObject> = msg_send![class!(NSOpenPanel), openPanel];
        let _: () = msg_send![&*panel, setCanChooseFiles: true];
        let _: () = msg_send![&*panel, setCanChooseDirectories: false];
        let _: () = msg_send![&*panel, setAllowsMultipleSelection: false];
        let _: () = msg_send![&*panel, setCanCreateDirectories: false];
        let msg = NSString::from_str("Choose a file to add to the project");
        let _: () = msg_send![&*panel, setMessage: &*msg];
        let prompt = NSString::from_str("Add");
        let _: () = msg_send![&*panel, setPrompt: &*prompt];
        let response: isize = msg_send![&*panel, runModal];
        // NSModalResponseOK == 1
        if response != 1 {
            return None;
        }
        let url: Option<Retained<AnyObject>> = msg_send![&*panel, URL];
        let url = url?;
        let path: Option<Retained<NSString>> = msg_send![&*url, path];
        path.map(|s| s.to_string())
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
    use desktop_model::menu::MenuProvider;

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

    #[test]
    fn popover_height_grows_and_caps_for_scrolling() {
        let empty = Menu::default();
        let make_row = |i: usize, section: MenuSection| MenuRow {
            text: format!("Session {i}"),
            detail: "Claude Code · rondun".into(),
            tone: Some(Tone::Ok),
            agent: Some("claude-code".into()),
            plan_badge: Some("3/6".into()),
            provenance: (section == MenuSection::Active).then(|| "Cloud".into()),
            continue_action: (section == MenuSection::Attention)
                .then(|| MenuAction::ContinueWork(format!("s{i}"))),
            section,
            action: MenuAction::OpenWork(format!("s{i}")),
            separated: false,
        };
        let rich = Menu {
            badge: 1,
            active_team: Some("Acme".into()),
            providers: vec![
                MenuProvider {
                    word: "claude-code".into(),
                    name: "Claude Code".into(),
                    connected: true,
                },
                MenuProvider {
                    word: "antigravity".into(),
                    name: "Antigravity".into(),
                    connected: true,
                },
            ],
            rows: vec![
                make_row(1, MenuSection::Attention),
                make_row(2, MenuSection::Active),
                make_row(3, MenuSection::Waiting),
                MenuRow {
                    text: "Open rondun".into(),
                    detail: String::new(),
                    tone: None,
                    agent: None,
                    plan_badge: None,
                    provenance: None,
                    continue_action: None,
                    section: MenuSection::Footer,
                    action: MenuAction::OpenNow,
                    separated: false,
                },
                MenuRow {
                    text: "Quit rondun".into(),
                    detail: String::new(),
                    tone: None,
                    agent: None,
                    plan_badge: None,
                    provenance: None,
                    continue_action: None,
                    section: MenuSection::Footer,
                    action: MenuAction::Quit,
                    separated: true,
                },
            ],
        };
        assert!(popover_height(&rich) > popover_height(&empty));

        // 20 live sessions should exceed MAX_BODY_HEIGHT naturally but clamp popover_height cleanly.
        let mut huge = rich.clone();
        for i in 10..30 {
            huge.rows.insert(1, make_row(i, MenuSection::Active));
        }
        assert!(body_natural_height(&huge) > MAX_BODY_HEIGHT);
        let expected_cap = HEADER_HEIGHT + 1.0 + MAX_BODY_HEIGHT + TOOLBAR_HEIGHT + 1.0;
        assert!((popover_height(&huge) - expected_cap).abs() < 0.01);
    }
}
