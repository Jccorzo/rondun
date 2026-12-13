//! macOS: the menu bar item (`NSStatusItem` with an `NSMenu`), Terminal.app, reduced motion.
//!
//! `NSStatusBar` and `NSStatusItem` are reached by class name: their objc2-app-kit features
//! are not among the ones GPUI turns on, and a new feature would compile GPUI's copy of
//! objc2-app-kit a second time (desktop/experience.md, 12.5).

// Calls into the system: every unsafe block says why it is sound.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::io;
use std::process::Command;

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

pub struct Ivars {
    on_pick: RefCell<Box<dyn Fn(usize) + Send>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AgentSyncMenuTarget"]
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
        let mut this = StatusItem {
            mtm,
            item,
            menu,
            target,
        };
        this.set(&[], "");
        Ok(this)
    }

    pub fn set(&mut self, lines: &[MenuLine], badge: &str) {
        // The mark, then the number that needs the person. The title is text so it follows
        // the menu bar's light or dark.
        let title = if badge.is_empty() {
            "◧".to_owned()
        } else {
            format!("◧ {badge}")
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

/// Start at login needs `SMAppService` (ServiceManagement), which only works from a signed
/// app bundle. Until the bundle exists it stays off (docs/open-questions.md).
pub fn start_at_login() -> bool {
    false
}

pub fn set_start_at_login(on: bool) -> io::Result<()> {
    if on {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "start at login needs the signed app bundle",
        ))
    } else {
        Ok(())
    }
}

pub fn tray() -> Tray {
    Tray::Shown
}
