//! macOS: the menu bar item (`NSStatusItem` with a transient `NSPopover`), `NSOpenPanel` folder
//! picker, Terminal.app, and reduced motion.
//!
//! `NSStatusBar`, `NSStatusItem`, `NSPopover`, `NSViewController`, `NSOpenPanel`, `NSView`,
//! `NSBox`, `NSButton`, `NSTextField`, `NSImage`, `NSImageView`, `NSColor`, `NSFont`, and `NSData`
//! are reached by class name: their `objc2-app-kit` features are not among the ones GPUI turns on,
//! and a new feature would compile GPUI's copy of `objc2-app-kit` a second time
//! (desktop/experience.md, 12.5).

// Calls into the system: every unsafe block says why it is sound.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::io;
use std::process::Command;

use desktop_model::menu::{Menu, MenuAction, MenuRow, MenuSection};
use desktop_model::style::Tone;
use objc2::encode::{Encode, Encoding};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyObject, NSObject};
use objc2::{
    DefinedClass as _, MainThreadMarker, MainThreadOnly, class, define_class, msg_send, sel,
};
use objc2_app_kit::NSWorkspace;
use objc2_foundation::NSString;

use crate::{MenuLine, Tray};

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

/// `NSTextAlignmentRight`.
const ALIGN_RIGHT: isize = 2;

/// Popover width in points.
const POPOVER_WIDTH: f64 = 336.;

/// The rondun mark for the menu bar: the two shapes of the brand mark, black on transparent, on
/// an 18 by 18 point page. As a template image, macOS draws it in the menu bar's colour.
const MARK_PDF: &[u8] = include_bytes!("menu-bar-mark.pdf");
const MARK_POINTS: f64 = 18.;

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

/// The mark as an `NSImage` read from the PDF, at the page's size. None if AppKit can't read it.
fn read_mark() -> Option<Retained<AnyObject>> {
    // SAFETY: `dataWithBytes:length:` copies the bytes; `initWithData:` takes an NSData and
    // returns nil for data it can't read.
    unsafe {
        let data: Option<Retained<AnyObject>> = msg_send![
            class!(NSData),
            dataWithBytes: MARK_PDF.as_ptr().cast::<c_void>(),
            length: MARK_PDF.len()
        ];
        let data = data?;
        let image: Allocated<AnyObject> = msg_send![class!(NSImage), alloc];
        let image: Option<Retained<AnyObject>> = msg_send![image, initWithData: &*data];
        let image = image?;
        let valid: bool = msg_send![&*image, isValid];
        valid.then_some(image)
    }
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

pub struct Ivars {
    on_pick: RefCell<Box<dyn Fn(usize) + Send>>,
    popover: RefCell<Option<Retained<AnyObject>>>,
    item: RefCell<Option<Retained<AnyObject>>>,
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
        });
        // SAFETY: `init` of NSObject.
        unsafe { msg_send![super(this), init] }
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

fn color_separator() -> Retained<AnyObject> {
    // SAFETY: NSColor class property.
    unsafe { msg_send![class!(NSColor), separatorColor] }
}

fn color_card_bg() -> Retained<AnyObject> {
    // SAFETY: NSColor class property.
    unsafe { msg_send![class!(NSColor), controlBackgroundColor] }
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
    right_aligned: bool,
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
        if right_aligned {
            let _: () = msg_send![&*field, setAlignment: ALIGN_RIGHT];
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

fn make_divider(y: f64) -> Retained<AnyObject> {
    make_box(
        Rect::new(0., y, POPOVER_WIDTH, 1.),
        0.,
        &color_separator(),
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

fn provider_short(word: &str) -> &'static str {
    match word {
        "claude-code" => "C",
        "antigravity" => "A",
        "codex" => "O",
        "cursor" => "G",
        _ => "•",
    }
}

/// Computes the total height of the popover view so bottom-left AppKit coordinates are exact.
fn popover_height(menu: &Menu) -> f64 {
    let mut h = 42.0; // header + divider
    let attention: Vec<_> = menu
        .rows
        .iter()
        .filter(|r| r.section == MenuSection::Attention)
        .collect();
    if !attention.is_empty() {
        h += 24.0; // section label + top padding
        for r in &attention {
            h += if r.detail.is_empty() { 34.0 } else { 48.0 } + 6.0;
        }
        h += 6.0;
    }
    let active: Vec<_> = menu
        .rows
        .iter()
        .filter(|r| r.section == MenuSection::Active)
        .collect();
    if !active.is_empty() {
        h += 24.0;
        h += active.len() as f64 * 28.0 + 6.0;
    }
    let info: Vec<_> = menu
        .rows
        .iter()
        .filter(|r| r.section == MenuSection::Info)
        .collect();
    if !info.is_empty() {
        h += 6.0 + info.len() as f64 * 24.0 + 6.0;
    }
    let footer: Vec<_> = menu
        .rows
        .iter()
        .filter(|r| r.section == MenuSection::Footer)
        .collect();
    if !footer.is_empty() {
        h += 1.0 + 6.0; // divider + padding
        for (idx, r) in footer.iter().enumerate() {
            if r.separated && idx > 0 {
                h += 9.0;
            }
            h += 26.0;
        }
        h += 6.0;
    }
    h.max(96.0)
}

/// Builds the AppKit `NSView` for the popover from the model's [`Menu`].
fn build_popover_view(menu: &Menu, target: &MenuTarget) -> (Retained<AnyObject>, Size) {
    let height = popover_height(menu);
    let size = Size {
        width: POPOVER_WIDTH,
        height,
    };
    // SAFETY: NSView created on the main thread with exact bounds.
    let root: Retained<AnyObject> = unsafe {
        let alloc: Allocated<AnyObject> = msg_send![class!(NSView), alloc];
        msg_send![alloc, initWithFrame: Rect::new(0., 0., POPOVER_WIDTH, height)]
    };

    let mut y = height;

    // 1. Header bar (40pt)
    y -= 40.0;
    let mut x = 12.0;
    if let Some(mark) = mark_image_sized(15.0) {
        // SAFETY: NSImageView initialized with our template NSImage.
        let iv: Retained<AnyObject> = unsafe {
            let alloc: Allocated<AnyObject> = msg_send![class!(NSImageView), alloc];
            let v: Retained<AnyObject> =
                msg_send![alloc, initWithFrame: Rect::new(x, y + 12., 15., 15.)];
            let _: () = msg_send![&*v, setImage: &*mark];
            v
        };
        add_subview(&root, &iv);
        x += 20.0;
    }
    let header_title = match &menu.active_team {
        Some(team) if !team.is_empty() => format!("{} · {team}", desktop_model::PRODUCT),
        _ => desktop_model::PRODUCT.to_owned(),
    };
    let providers_width = if menu.providers.is_empty() {
        0.0
    } else {
        menu.providers.len() as f64 * 24.0 + 8.0
    };
    let title_lbl = make_label(
        Rect::new(
            x,
            y + 11.,
            (POPOVER_WIDTH - x - providers_width - 12.).max(60.),
            18.,
        ),
        &header_title,
        &font_system(12.5, 0.3),
        &color_label(),
        false,
    );
    add_subview(&root, &title_lbl);

    // Provider status strip on the right of the header (clicking opens Providers).
    if !menu.providers.is_empty() {
        let tools_idx = menu
            .rows
            .iter()
            .position(|r| r.action == MenuAction::OpenTools);
        let mut px = POPOVER_WIDTH - 12.0 - menu.providers.len() as f64 * 24.0;
        for prov in &menu.providers {
            let pill = make_box(
                Rect::new(px, y + 10., 20., 20.),
                4.0,
                &color_card_bg(),
                Some(&color_separator()),
            );
            let glyph_color = if prov.connected {
                color_label()
            } else {
                color_tertiary()
            };
            let glyph = make_label(
                Rect::new(px, y + 12., 20., 16.),
                provider_short(&prov.word),
                &font_system(10.5, 0.3),
                &glyph_color,
                false,
            );
            // Center the single letter in the 20pt pill (`NSTextAlignmentCenter = 1`).
            // SAFETY: NSTextField setAlignment:.
            unsafe {
                let _: () = msg_send![&*glyph, setAlignment: 1isize];
            }
            let dot = make_box(
                Rect::new(px + 14., y + 9., 6., 6.),
                3.0,
                &color_tone(if prov.connected {
                    Some(Tone::Ok)
                } else {
                    Some(Tone::Off)
                }),
                None,
            );
            add_subview(&root, &pill);
            add_subview(&root, &glyph);
            add_subview(&root, &dot);
            if let Some(idx) = tools_idx {
                let status = if prov.connected {
                    "Connected"
                } else {
                    "Not connected"
                };
                let tip = format!("{} · {status}", prov.name);
                let hit = make_hit_button(Rect::new(px, y + 10., 20., 20.), idx, &tip, target);
                add_subview(&root, &hit);
            }
            px += 24.0;
        }
    }

    y -= 2.0;
    add_subview(&root, &make_divider(y));

    let indexed: Vec<(usize, &MenuRow)> = menu.rows.iter().enumerate().collect();

    // 2. Needs Attention cards
    let attention: Vec<(usize, &MenuRow)> = indexed
        .iter()
        .copied()
        .filter(|(_, r)| r.section == MenuSection::Attention)
        .collect();
    if !attention.is_empty() {
        y -= 24.0;
        let lbl = make_label(
            Rect::new(12., y + 4., POPOVER_WIDTH - 24., 14.),
            "NEEDS ATTENTION",
            &font_system(10.0, 0.3),
            &color_tertiary(),
            false,
        );
        add_subview(&root, &lbl);
        for (idx, row) in attention {
            let card_h = if row.detail.is_empty() { 34.0 } else { 48.0 };
            y -= card_h;
            let card_rect = Rect::new(10., y, POPOVER_WIDTH - 20., card_h);
            let card = make_box(card_rect, 6.0, &color_card_bg(), Some(&color_separator()));
            add_subview(&root, &card);

            let dot = make_box(
                Rect::new(20., y + card_h - 17., 8., 8.),
                4.0,
                &color_tone(row.tone),
                None,
            );
            add_subview(&root, &dot);

            let badge_w = if row.plan_badge.is_some() { 40.0 } else { 0.0 };
            let title = make_label(
                Rect::new(34., y + card_h - 21., POPOVER_WIDTH - 56. - badge_w, 16.),
                &row.text,
                &font_system(12.0, 0.23),
                &color_label(),
                false,
            );
            add_subview(&root, &title);

            if let Some(badge) = &row.plan_badge {
                let b = make_label(
                    Rect::new(POPOVER_WIDTH - 54., y + card_h - 21., 36., 16.),
                    badge,
                    &font_mono(11.0, 0.0),
                    &color_secondary(),
                    true,
                );
                add_subview(&root, &b);
            }

            if !row.detail.is_empty() {
                let sub = make_label(
                    Rect::new(34., y + 7., POPOVER_WIDTH - 56., 15.),
                    &row.detail,
                    &font_system(11.0, 0.0),
                    &color_secondary(),
                    false,
                );
                add_subview(&root, &sub);
            }

            if row.action != MenuAction::None {
                let hit = make_hit_button(card_rect, idx, &row.detail, target);
                add_subview(&root, &hit);
            }
            y -= 6.0;
        }
        y -= 6.0;
    }

    // 3. Active sessions
    let active: Vec<(usize, &MenuRow)> = indexed
        .iter()
        .copied()
        .filter(|(_, r)| r.section == MenuSection::Active)
        .collect();
    if !active.is_empty() {
        y -= 24.0;
        let lbl = make_label(
            Rect::new(12., y + 4., POPOVER_WIDTH - 24., 14.),
            "ACTIVE SESSIONS",
            &font_system(10.0, 0.3),
            &color_tertiary(),
            false,
        );
        add_subview(&root, &lbl);
        for (idx, row) in active {
            y -= 28.0;
            let row_rect = Rect::new(8., y, POPOVER_WIDTH - 16., 28.);
            if row.tone.is_some() {
                let dot = make_box(
                    Rect::new(14., y + 10., 7., 7.),
                    3.5,
                    &color_tone(row.tone),
                    None,
                );
                add_subview(&root, &dot);
            }
            let text_x = if row.tone.is_some() { 27.0 } else { 14.0 };
            let badge_w = if row.plan_badge.is_some() { 42.0 } else { 0.0 };
            let title = make_label(
                Rect::new(text_x, y + 6., POPOVER_WIDTH - text_x - 16. - badge_w, 16.),
                &row.text,
                &font_system(12.0, 0.0),
                &color_label(),
                false,
            );
            add_subview(&root, &title);
            if let Some(badge) = &row.plan_badge {
                let b = make_label(
                    Rect::new(POPOVER_WIDTH - 52., y + 6., 38., 16.),
                    badge,
                    &font_mono(11.0, 0.0),
                    &color_secondary(),
                    true,
                );
                add_subview(&root, &b);
            }
            if row.action != MenuAction::None {
                let hit = make_hit_button(row_rect, idx, &row.detail, target);
                add_subview(&root, &hit);
            }
        }
        y -= 6.0;
    }

    // 4. Info lines (waiting / ended today / empty state)
    let info: Vec<(usize, &MenuRow)> = indexed
        .iter()
        .copied()
        .filter(|(_, r)| r.section == MenuSection::Info)
        .collect();
    if !info.is_empty() {
        y -= 6.0;
        for (idx, row) in info {
            y -= 24.0;
            let row_rect = Rect::new(8., y, POPOVER_WIDTH - 16., 24.);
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
                false,
            );
            add_subview(&root, &lbl);
            if row.action != MenuAction::None {
                let hit = make_hit_button(row_rect, idx, &row.detail, target);
                add_subview(&root, &hit);
            }
        }
        y -= 6.0;
    }

    // 5. Footer actions
    let footer: Vec<(usize, &MenuRow)> = indexed
        .iter()
        .copied()
        .filter(|(_, r)| r.section == MenuSection::Footer)
        .collect();
    if !footer.is_empty() {
        y -= 1.0;
        add_subview(&root, &make_divider(y));
        y -= 6.0;
        for (pos, (idx, row)) in footer.iter().enumerate() {
            if row.separated && pos > 0 {
                y -= 5.0;
                add_subview(&root, &make_divider(y));
                y -= 4.0;
            }
            y -= 26.0;
            let row_rect = Rect::new(8., y, POPOVER_WIDTH - 16., 26.);
            let lbl = make_label(
                Rect::new(14., y + 5., POPOVER_WIDTH - 28., 16.),
                &row.text,
                &font_system(12.5, 0.0),
                &color_label(),
                false,
            );
            add_subview(&root, &lbl);
            if row.action != MenuAction::None {
                let hit = make_hit_button(row_rect, *idx, &row.detail, target);
                add_subview(&root, &hit);
            }
        }
    }

    (root, size)
}

pub struct StatusItem {
    _mtm: MainThreadMarker,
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
            _mtm: mtm,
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
        let (content_view, size) = build_popover_view(menu, &self.target);
        // SAFETY: NSViewController and NSPopover setters on the main thread.
        unsafe {
            let vc_alloc: Allocated<AnyObject> = msg_send![class!(NSViewController), alloc];
            let vc: Retained<AnyObject> = msg_send![vc_alloc, init];
            let _: () = msg_send![&*vc, setView: &*content_view];
            let _: () = msg_send![&*self.popover, setContentViewController: &*vc];
            let _: () = msg_send![&*self.popover, setContentSize: size];
        }
    }
}

impl Drop for StatusItem {
    fn drop(&mut self) {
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
    fn popover_height_grows_with_sections() {
        let empty = Menu::default();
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
                MenuRow {
                    text: "Stopped: usage limit · Checkout".into(),
                    detail: "Claude Code · shop".into(),
                    tone: Some(Tone::Stop),
                    agent: Some("claude-code".into()),
                    plan_badge: Some("3/6".into()),
                    section: MenuSection::Attention,
                    action: MenuAction::OpenWork("s1".into()),
                    separated: false,
                },
                MenuRow {
                    text: "Working · Search".into(),
                    detail: "Antigravity · shop".into(),
                    tone: Some(Tone::Ok),
                    agent: Some("antigravity".into()),
                    plan_badge: Some("2/4".into()),
                    section: MenuSection::Active,
                    action: MenuAction::OpenWork("s2".into()),
                    separated: false,
                },
                MenuRow {
                    text: "+ Add repo…".into(),
                    detail: String::new(),
                    tone: None,
                    agent: None,
                    plan_badge: None,
                    section: MenuSection::Footer,
                    action: MenuAction::AddRepo,
                    separated: true,
                },
                MenuRow {
                    text: "Quit rondun".into(),
                    detail: String::new(),
                    tone: None,
                    agent: None,
                    plan_badge: None,
                    section: MenuSection::Footer,
                    action: MenuAction::Quit,
                    separated: true,
                },
            ],
        };
        assert!(popover_height(&rich) > popover_height(&empty));
    }
}
