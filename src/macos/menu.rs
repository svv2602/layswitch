//! Menu bar item with on/off state and a small menu; also the observer of application switches.

use std::path::Path;
use std::process::Command;
use std::thread;

use log::warn;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSControlStateValueOff, NSControlStateValueOn, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength, NSWorkspace, NSWorkspaceDidActivateApplicationNotification,
};
use objc2_foundation::NSString;

use crate::config;

pub enum Action {
    ToggleEnabled,
    ToggleAutocorrect,
    Quit,
}

/// Opens a file in the default text editor, creating it from `default` first.
fn open_file(path: &Path, default: &str) {
    if !path.exists() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(path, default) {
            warn!("create {}: {e}", path.display());
        }
    }
    match Command::new("open").arg("-t").arg(path).spawn() {
        Ok(mut child) => {
            thread::spawn(move || child.wait());
        }
        Err(e) => warn!("open: {e}"),
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `Target` does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LayswitchMenuTarget"]
    struct Target;

    impl Target {
        #[unsafe(method(toggleEnabled:))]
        fn toggle_enabled(&self, _sender: Option<&AnyObject>) {
            super::menu_action(Action::ToggleEnabled);
        }

        #[unsafe(method(toggleAutocorrect:))]
        fn toggle_autocorrect(&self, _sender: Option<&AnyObject>) {
            super::menu_action(Action::ToggleAutocorrect);
        }

        #[unsafe(method(openIgnored:))]
        fn open_ignored(&self, _sender: Option<&AnyObject>) {
            open_file(&config::dir().join("ignore.txt"), "");
        }

        #[unsafe(method(openWords:))]
        fn open_words(&self, _sender: Option<&AnyObject>) {
            open_file(&config::dir().join("words.txt"), config::WORDS_HEADER);
        }

        #[unsafe(method(openConfig:))]
        fn open_config(&self, _sender: Option<&AnyObject>) {
            open_file(&config::dir().join("config.toml"), config::EXAMPLE);
        }

        /// NSWorkspaceDidActivateApplicationNotification.
        #[unsafe(method(appActivated:))]
        fn app_activated(&self, _notification: Option<&AnyObject>) {
            super::app_activated();
        }

        #[unsafe(method(pollPermission:))]
        fn poll_permission(&self, _arg: Option<&AnyObject>) {
            super::start_tap();
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: Option<&AnyObject>) {
            super::menu_action(Action::Quit);
        }
    }

    unsafe impl NSObjectProtocol for Target {}
);

pub struct Menu {
    item: Retained<NSStatusItem>,
    enabled: Retained<NSMenuItem>,
    autocorrect: Retained<NSMenuItem>,
    last: Retained<NSMenuItem>,
    /// Menu items do not retain their target.
    _target: Retained<Target>,
    mtm: MainThreadMarker,
}

impl Menu {
    pub fn new(mtm: MainThreadMarker, enabled: bool, autocorrect: bool, hint: &str) -> Menu {
        let target: Retained<Target> = unsafe { msg_send![super(mtm.alloc::<Target>().set_ivars(())), init] };
        unsafe {
            NSWorkspace::sharedWorkspace().notificationCenter().addObserver_selector_name_object(
                &target,
                sel!(appActivated:),
                Some(NSWorkspaceDidActivateApplicationNotification),
                None,
            );
        }
        let entry = |title: &str, action: Option<Sel>| {
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc(),
                    &NSString::from_str(title),
                    action,
                    &NSString::from_str(""),
                )
            };
            if action.is_some() {
                unsafe { item.setTarget(Some(&target)) };
            }
            item
        };

        let menu = NSMenu::new(mtm);
        let enabled_item = entry("Автопереключение раскладки", Some(sel!(toggleEnabled:)));
        let autocorrect_item = entry("Исправление опечаток", Some(sel!(toggleAutocorrect:)));
        // Items without an action are shown greyed out: used as info lines.
        let last = entry("", None);
        menu.addItem(&enabled_item);
        menu.addItem(&autocorrect_item);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&last);
        menu.addItem(&entry(hint, None));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&entry("Исключения…", Some(sel!(openIgnored:))));
        menu.addItem(&entry("Мои слова…", Some(sel!(openWords:))));
        menu.addItem(&entry("Настройки…", Some(sel!(openConfig:))));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&entry("Выход", Some(sel!(quit:))));

        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        if let Some(button) = item.button(mtm) {
            let symbol = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("keyboard"),
                Some(&NSString::from_str("layswitch")),
            );
            match symbol {
                Some(image) => button.setImage(Some(&image)),
                None => button.setTitle(&NSString::from_str("⌨")),
            }
        }
        item.setMenu(Some(&menu));

        let this = Menu { item, enabled: enabled_item, autocorrect: autocorrect_item, last, _target: target, mtm };
        this.set_state(enabled, autocorrect);
        this
    }

    pub fn set_state(&self, enabled: bool, autocorrect: bool) {
        let state = |on: bool| if on { NSControlStateValueOn } else { NSControlStateValueOff };
        self.enabled.setState(state(enabled));
        self.autocorrect.setState(state(autocorrect));
        if let Some(button) = self.item.button(self.mtm) {
            // Dimmed icon while auto switching is off.
            button.setAppearsDisabled(!enabled);
            let tip = if enabled { "Автопереключение включено" } else { "Автопереключение выключено" };
            button.setToolTip(Some(&NSString::from_str(tip)));
        }
    }

    /// The greyed-out status line of the menu.
    pub fn set_info(&self, text: &str) {
        self.last.setTitle(&NSString::from_str(text));
    }

    /// Calls `start_tap` again in a couple of seconds, without blocking the menu.
    pub fn poll_permission_later(&self) {
        let _: () = unsafe {
            msg_send![
                &*self._target,
                performSelector: sel!(pollPermission:),
                withObject: None::<&AnyObject>,
                afterDelay: 2.0f64,
            ]
        };
    }
}
