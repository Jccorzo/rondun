//! macOS: the menu bar item (`NSStatusItem` with an `NSMenu`), Terminal.app, reduced motion.
//!
//! `NSStatusBar` and `NSStatusItem` are reached by class name: their objc2-app-kit features
//! are not among the ones GPUI turns on, and a new feature would compile GPUI's copy of
//! objc2-app-kit a second time (desktop/experience.md, 12.5). `NSImage` and `NSData`, for the
//! mark, are reached the same way.

// Calls into the system: every unsafe block says why it is sound.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::io;
use std::process::Command;

use objc2::encode::{Encode, Encoding};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{
    DefinedClass as _, MainThreadMarker, MainThreadOnly, class, define_class, msg_send, sel,
};
use objc2_app_kit::{NSMenu, NSMenuItem, NSWorkspace};
use objc2_foundation::NSString;

use crate::{MenuLine, Tray};

/// `NSVariableStatusItemLength`.
const VARIABLE_LENGTH: f64 = -1.;

/// `NSImageLeft`: the mark, then the badge.
const IMAGE_LEFT: usize = 2;

/// The rondun mark for the menu bar: the two shapes of the brand mark, black on transparent, on
/// an 18 by 18 point page. As a template image, macOS draws it in the menu bar's colour.
const MARK_PDF: &[u8] = include_bytes!("menu-bar-mark.pdf");
const MARK_POINTS: f64 = 18.;

/// The text mark, when the image can't be made.
const TEXT_MARK: &str = "◧";

/// `NSSize` (`CGSize`), without the objc2-foundation feature that brings it.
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
        let image: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSImage), alloc];
        let image: Option<Retained<AnyObject>> = msg_send![image, initWithData: &*data];
        let image = image?;
        let valid: bool = msg_send![&*image, isValid];
        valid.then_some(image)
    }
}

/// The mark as a template image of 18 by 18 points, ready for the status button.
fn mark_image() -> Option<Retained<AnyObject>> {
    let image = read_mark()?;
    let size = Size {
        width: MARK_POINTS,
        height: MARK_POINTS,
    };
    // SAFETY: documented NSImage setters.
    unsafe {
        let _: () = msg_send![&*image, setSize: size];
        let _: () = msg_send![&*image, setTemplate: true];
    }
    Some(image)
}

pub struct Ivars {
    on_pick: RefCell<Box<dyn Fn(usize) + Send>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RondunMenuTarget"]
    #[ivars = Ivars]
    pub struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(pick:))]
        fn pick(&self, sender: &NSMenuItem) {
            let i = sender.tag();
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
        });
        // SAFETY: `init` of NSObject.
        unsafe { msg_send![super(this), init] }
    }
}

pub struct StatusItem {
    mtm: MainThreadMarker,
    item: Retained<AnyObject>,
    menu: Retained<NSMenu>,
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
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        // SAFETY: `setMenu:` takes an NSMenu.
        unsafe {
            let _: () = msg_send![&*item, setMenu: &*menu];
        }
        let target = MenuTarget::new(mtm, on_pick);
        let mut image = false;
        // SAFETY: `button` is the item's NSStatusBarButton; `setImage:` takes an NSImage and
        // `setImagePosition:` an NSCellImagePosition.
        unsafe {
            let button: *mut AnyObject = msg_send![&*item, button];
            if let (false, Some(mark)) = (button.is_null(), mark_image()) {
                let _: () = msg_send![button, setImage: &*mark];
                let _: () = msg_send![button, setImagePosition: IMAGE_LEFT];
                image = true;
            }
        }
        let mut this = StatusItem {
            mtm,
            item,
            menu,
            target,
            image,
        };
        this.set(&[], "");
        Ok(this)
    }

    pub fn set(&mut self, lines: &[MenuLine], badge: &str) {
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
        self.menu.removeAllItems();
        for (i, line) in lines.iter().enumerate() {
            if line.separated && i > 0 {
                self.menu.addItem(&NSMenuItem::separatorItem(self.mtm));
            }
            // SAFETY: a plain menu item whose action is our target's `pick:`.
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(self.mtm),
                    &NSString::from_str(&line.text),
                    Some(sel!(pick:)),
                    &NSString::from_str(""),
                )
            };
            // SAFETY: the target outlives the menu (both are fields of self).
            unsafe { item.setTarget(Some(&self.target)) };
            item.setTag(i as isize);
            item.setEnabled(line.enabled);
            if !line.detail.is_empty() {
                item.setToolTip(Some(&NSString::from_str(&line.detail)));
            }
            self.menu.addItem(&item);
        }
    }
}

impl Drop for StatusItem {
    fn drop(&mut self) {
        // SAFETY: removes the item from the menu bar.
        unsafe {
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

#[cfg(test)]
mod tests {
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
}
