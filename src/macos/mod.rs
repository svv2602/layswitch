//! macOS backend: Quartz event tap, Text Input Sources, menu bar item.
//!
//! Everything runs on the main thread: the tap callback, the engine, TIS calls (they must be
//! made there) and AppKit. Unlike evdev, a tap does not take the keyboard away: an event the
//! engine merely forwards is passed through untouched, and only when the engine rewrites text
//! is the original event swallowed and the engine's output posted as synthetic key events.

mod ffi;
mod keymap;
mod menu;
mod sources;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::{c_ulong, c_void};
use std::process::Command;
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use log::{debug, info, warn};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSWorkspace};
use objc2_foundation::NSString;

use self::ffi::*;
use self::sources::Sources;
use crate::config::{self, Config};
use crate::detect::Detector;
use crate::engine::{Engine, Options, System};
use crate::key::KeyCode;
use crate::layout::{self, Lang};

/// Marks the events we post ("lays"), in case they ever come back through the tap.
const MAGIC: i64 = 0x6c61_7973;
/// What the engine sees when the hotkey is a modifier tapped on its own.
const TAP_HOTKEY: KeyCode = KeyCode::unmapped(0xfff);
/// A modifier held longer than this is not a tap.
const TAP_MAX: Duration = Duration::from_millis(400);
/// Gap between synthetic keys: some applications drop events that arrive in a burst.
const KEY_GAP: Duration = Duration::from_micros(800);

/// For a modifier key: flag of its kind, device bit of this very key, device bits of both sides.
fn modifier_masks(key: KeyCode) -> Option<(u64, u64, u64)> {
    let shift = NX_DEVICELSHIFTKEYMASK | NX_DEVICERSHIFTKEYMASK;
    let ctrl = NX_DEVICELCTLKEYMASK | NX_DEVICERCTLKEYMASK;
    let alt = NX_DEVICELALTKEYMASK | NX_DEVICERALTKEYMASK;
    let cmd = NX_DEVICELCMDKEYMASK | NX_DEVICERCMDKEYMASK;
    Some(match key {
        KeyCode::KEY_LEFTSHIFT => (kCGEventFlagMaskShift, NX_DEVICELSHIFTKEYMASK, shift),
        KeyCode::KEY_RIGHTSHIFT => (kCGEventFlagMaskShift, NX_DEVICERSHIFTKEYMASK, shift),
        KeyCode::KEY_LEFTCTRL => (kCGEventFlagMaskControl, NX_DEVICELCTLKEYMASK, ctrl),
        KeyCode::KEY_RIGHTCTRL => (kCGEventFlagMaskControl, NX_DEVICERCTLKEYMASK, ctrl),
        KeyCode::KEY_LEFTALT => (kCGEventFlagMaskAlternate, NX_DEVICELALTKEYMASK, alt),
        KeyCode::KEY_RIGHTALT => (kCGEventFlagMaskAlternate, NX_DEVICERALTKEYMASK, alt),
        KeyCode::KEY_LEFTMETA => (kCGEventFlagMaskCommand, NX_DEVICELCMDKEYMASK, cmd),
        KeyCode::KEY_RIGHTMETA => (kCGEventFlagMaskCommand, NX_DEVICERCMDKEYMASK, cmd),
        _ => return None,
    })
}

/// Whether a modifier went down or up, judging by the flags of its `flagsChanged` event.
fn modifier_down(key: KeyCode, flags: u64, was_down: bool) -> Option<bool> {
    let (kind, own, both) = modifier_masks(key)?;
    Some(if flags & kind == 0 {
        false
    } else if flags & both != 0 {
        flags & own != 0
    } else {
        // No device bits (a remapper?): assume the key toggled.
        !was_down
    })
}

/// Character a key types. Caps Lock on macOS only raises letters; it never lowers them with Shift.
fn typed_char(lang: Lang, key: KeyCode, shift: bool, caps: bool) -> Option<char> {
    let c = layout::char_of(lang, key, shift, false)?;
    if caps && !shift && c.is_alphabetic() { layout::char_of(lang, key, true, false) } else { Some(c) }
}

/// A key event the engine asked for.
struct Out {
    key: KeyCode,
    value: i32,
    shift: bool,
    /// Character to type, so the result does not depend on how fast the layout switch lands.
    text: Option<char>,
}

/// Keys to post instead of the physical event `(key, value)`, or `None` if the engine
/// only forwarded that event.
fn synthetic(out: &[Out], key: KeyCode, value: i32) -> Option<impl Iterator<Item = &Out>> {
    if let [only] = out
        && only.key == key
        && only.value == value
    {
        return None;
    }
    // Modifiers are not posted: they only decide the flags of the keys typed meanwhile.
    Some(out.iter().filter(|o| modifier_masks(o.key).is_none()))
}

struct Mac {
    sources: Sources,
    source: CGEventSourceRef,
    /// Events emitted while handling the current physical event.
    out: Vec<Out>,
    /// Modifiers that are down as far as the engine's output goes.
    held: HashSet<KeyCode>,
    /// Layout the engine is typing in.
    lang: Option<Lang>,
    caps: bool,
    enabled: bool,
    autocorrect: bool,
    switch_delay: Duration,
    notifications: bool,
    menu: menu::Menu,
}

impl Mac {
    fn post(&self, out: &Out) {
        let Some(vk) = keymap::to_native(out.key) else { return };
        unsafe {
            let ev = CGEventCreateKeyboardEvent(self.source, vk, out.value != 0);
            if ev.is_null() {
                return;
            }
            let shift = if out.shift { kCGEventFlagMaskShift | NX_DEVICELSHIFTKEYMASK } else { 0 };
            CGEventSetFlags(ev, kCGEventFlagMaskNonCoalesced | shift);
            if let Some(c) = out.text {
                let mut buf = [0u16; 2];
                let utf16 = c.encode_utf16(&mut buf);
                CGEventKeyboardSetUnicodeString(ev, utf16.len() as c_ulong, utf16.as_ptr());
            }
            CGEventSetIntegerValueField(ev, kCGEventSourceUserData, MAGIC);
            CGEventPost(kCGSessionEventTap, ev);
            CFRelease(ev);
        }
        if out.value == 0 {
            thread::sleep(KEY_GAP);
        }
    }

    /// Delivers what the engine emitted for the physical event `(key, value)`.
    /// Returns true if that is the event itself, which then simply passes through.
    fn flush(&mut self, key: KeyCode, value: i32) -> bool {
        let out = std::mem::take(&mut self.out);
        match synthetic(&out, key, value) {
            None => true,
            Some(keys) => {
                keys.for_each(|o| self.post(o));
                false
            }
        }
    }
}

impl System for Mac {
    fn emit(&mut self, key: KeyCode, value: i32) {
        if modifier_masks(key).is_some() {
            if value == 0 {
                self.held.remove(&key);
            } else {
                self.held.insert(key);
            }
        }
        let shift = self.held.contains(&KeyCode::KEY_LEFTSHIFT) || self.held.contains(&KeyCode::KEY_RIGHTSHIFT);
        let text = self.lang.and_then(|l| typed_char(l, key, shift, self.caps));
        // Backspace and the like go out bare even while the user holds Shift for a "?".
        self.out.push(Out { key, value, shift: shift && text.is_some(), text });
    }

    fn current_layout(&mut self) -> Option<usize> {
        let idx = self.sources.current();
        self.lang = idx.and_then(|i| self.sources.langs().get(i).copied().flatten());
        idx
    }

    fn set_layout(&mut self, idx: usize) -> bool {
        let ok = self.sources.select(idx);
        if ok {
            self.lang = self.sources.langs().get(idx).copied().flatten();
        }
        ok
    }

    fn layouts(&mut self) -> Vec<Option<Lang>> {
        self.sources.langs()
    }

    fn settle(&mut self) {
        thread::sleep(self.switch_delay);
    }

    fn notify(&mut self, text: &str) {
        if !self.notifications {
            return;
        }
        // `{:?}` quotes the text the way AppleScript expects and leaves Cyrillic as is.
        let script = format!("display notification {text:?} with title \"layswitch\"");
        match Command::new("osascript").arg("-e").arg(script).spawn() {
            Ok(mut child) => {
                thread::spawn(move || child.wait());
            }
            Err(e) => warn!("osascript: {e}"),
        }
    }

    fn primary_selection(&mut self) -> Option<String> {
        selected_text()
    }

    fn remember_ignored(&mut self, word: &str) {
        if let Err(e) = config::append_ignored(word) {
            warn!("save ignore list: {e}");
        }
    }

    fn state_changed(&mut self, enabled: bool, autocorrect: bool) {
        self.enabled = enabled;
        self.autocorrect = autocorrect;
        self.menu.set_state(enabled, autocorrect);
    }

    fn corrected(&mut self, from: &str, to: &str) {
        self.menu.set_info(&format!("Последнее: {from} → {to}"));
    }
}

/// Selected text of the focused UI element, via the Accessibility API.
fn selected_text() -> Option<String> {
    let attr = |element: AXUIElementRef, name: &str| -> Option<CFTypeRef> {
        let name = NSString::from_str(name);
        let mut value: CFTypeRef = ptr::null();
        let err = unsafe {
            // The keyboard waits for us, so never wait long for a busy application.
            AXUIElementSetMessagingTimeout(element, 0.3);
            AXUIElementCopyAttributeValue(element, Retained::as_ptr(&name) as CFStringRef, &mut value)
        };
        (err == 0 && !value.is_null()).then_some(value)
    };
    unsafe {
        let system = AXUIElementCreateSystemWide();
        let focused = attr(system, "AXFocusedUIElement");
        CFRelease(system);
        let focused = focused?;
        let text = attr(focused, "AXSelectedText");
        CFRelease(focused);
        let text = text?;
        let result = sources::cf_string(text);
        CFRelease(text);
        result
    }
}

struct App {
    engine: Engine<Mac>,
    /// Null until the user grants the Accessibility permission.
    tap: CFMachPortRef,
    /// Modifier that acts as the hotkey when tapped alone.
    tap_hotkey: Option<KeyCode>,
    tap_started: Option<Instant>,
    /// Application name or bundle id -> layout to select when it comes to the front.
    app_layouts: HashMap<String, Lang>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

impl App {
    /// Feeds a key to the engine; true if the physical event should pass through.
    fn dispatch(&mut self, key: KeyCode, value: i32) -> bool {
        self.engine.handle_key(key, value);
        self.engine.sys.flush(key, value)
    }

    /// Another application came to the front.
    fn app_activated(&mut self, id: Option<String>, name: Option<String>) {
        // The word being typed stayed in the other window.
        self.engine.reset();
        self.tap_started = None;
        let Some(&lang) = [&id, &name].into_iter().flatten().find_map(|k| self.app_layouts.get(k)) else { return };
        let sources = &mut self.engine.sys.sources;
        let langs = sources.langs();
        if sources.current().and_then(|i| langs.get(i).copied().flatten()) == Some(lang) {
            return;
        }
        match langs.iter().position(|l| *l == Some(lang)) {
            Some(idx) => {
                debug!("{}: layout {}", name.or(id).unwrap_or_default(), lang.name());
                sources.select(idx);
            }
            None => warn!("app_layouts: no {} layout is enabled", lang.name()),
        }
    }

    /// Releases modifiers whose key-up we never saw (secure input, a disabled tap).
    fn reconcile(&mut self, flags: u64) {
        let stale: Vec<KeyCode> = self
            .engine
            .sys
            .held
            .iter()
            .copied()
            .filter(|k| modifier_masks(*k).is_some_and(|(kind, _, _)| flags & kind == 0))
            .collect();
        for key in stale {
            self.engine.handle_key(key, 0);
        }
        self.engine.sys.out.clear();
    }

    /// Tap callback body; true if the event should pass through.
    #[allow(non_upper_case_globals)]
    fn handle(&mut self, kind: u32, event: CGEventRef) -> bool {
        match kind {
            kCGEventTapDisabledByTimeout | kCGEventTapDisabledByUserInput => {
                warn!("event tap was disabled ({kind:#x}), enabling it again");
                unsafe { CGEventTapEnable(self.tap, true) };
                self.engine.reset();
                self.reconcile(0);
                return true;
            }
            kCGEventLeftMouseDown | kCGEventRightMouseDown | kCGEventOtherMouseDown => {
                // The text cursor may have moved.
                self.engine.reset();
                self.tap_started = None;
                return true;
            }
            kCGEventKeyDown | kCGEventKeyUp | kCGEventFlagsChanged => {}
            _ => return true,
        }
        if unsafe { CGEventGetIntegerValueField(event, kCGEventSourceUserData) } == MAGIC {
            return true;
        }
        let key = keymap::from_native(unsafe { CGEventGetIntegerValueField(event, kCGKeyboardEventKeycode) } as u16);
        let flags = unsafe { CGEventGetFlags(event) };
        self.engine.sys.caps = flags & kCGEventFlagMaskAlphaShift != 0;

        let value = match kind {
            kCGEventKeyUp => 0,
            kCGEventKeyDown => {
                self.reconcile(flags);
                if unsafe { CGEventGetIntegerValueField(event, kCGKeyboardEventAutorepeat) } != 0 { 2 } else { 1 }
            }
            _ => {
                // Caps Lock and Fn: the state is read from the flags of every event instead.
                let was_down = self.engine.sys.held.contains(&key);
                let Some(down) = modifier_down(key, flags, was_down) else { return true };
                down as i32
            }
        };

        let mut fire = false;
        if let Some(hotkey) = self.tap_hotkey {
            if kind == kCGEventFlagsChanged && key == hotkey {
                if value == 1 {
                    self.tap_started = Some(Instant::now());
                } else if let Some(started) = self.tap_started.take() {
                    fire = started.elapsed() < TAP_MAX;
                }
            } else if value != 0 {
                // Something else was pressed meanwhile: the modifier is used as a modifier.
                self.tap_started = None;
            }
        }

        let pass = self.dispatch(key, value);
        if fire {
            self.dispatch(TAP_HOTKEY, 1);
            self.dispatch(TAP_HOTKEY, 0);
        }
        pass
    }
}

unsafe extern "C" fn tap_callback(
    _proxy: CGEventTapProxy,
    kind: u32,
    event: CGEventRef,
    _user: *mut c_void,
) -> CGEventRef {
    let pass = APP.with(|app| match app.try_borrow_mut() {
        Ok(mut app) => app.as_mut().is_none_or(|app| app.handle(kind, event)),
        Err(_) => true,
    });
    if pass { event } else { ptr::null_mut() }
}

fn app_activated() {
    let front = NSWorkspace::sharedWorkspace().frontmostApplication();
    let id = front.as_ref().and_then(|a| a.bundleIdentifier()).map(|s| s.to_string());
    let name = front.as_ref().and_then(|a| a.localizedName()).map(|s| s.to_string());
    APP.with(|app| {
        if let Ok(mut app) = app.try_borrow_mut()
            && let Some(app) = app.as_mut()
        {
            app.app_activated(id, name);
        }
    });
}

fn menu_action(action: menu::Action) {
    if let menu::Action::Quit = action {
        info!("quit");
        if let Some(mtm) = MainThreadMarker::new() {
            NSApplication::sharedApplication(mtm).terminate(None);
        }
        return;
    }
    APP.with(|app| {
        let Ok(mut app) = app.try_borrow_mut() else { return };
        let Some(app) = app.as_mut() else { return };
        match action {
            menu::Action::ToggleEnabled => {
                let on = !app.engine.sys.enabled;
                app.engine.set_enabled(on);
            }
            menu::Action::ToggleAutocorrect => {
                let on = !app.engine.sys.autocorrect;
                app.engine.set_autocorrect(on);
            }
            menu::Action::Quit => {}
        }
    });
}

fn trusted(prompt: bool) -> bool {
    unsafe {
        if !prompt {
            return AXIsProcessTrusted() != 0;
        }
        let keys = [kAXTrustedCheckOptionPrompt];
        let values = [kCFBooleanTrue];
        let options = CFDictionaryCreate(
            ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        );
        let ok = AXIsProcessTrustedWithOptions(options) != 0;
        CFRelease(options);
        ok
    }
}

const NO_PERMISSION: &str = "Нет доступа: Конфиденциальность → Универсальный доступ";

/// Installs the event tap once the user has let us watch and post key events;
/// until then keeps asking every couple of seconds while the menu stays usable.
fn start_tap() {
    APP.with(|app| {
        let mut app = app.borrow_mut();
        let Some(app) = app.as_mut() else { return };
        if !app.tap.is_null() {
            return;
        }
        if !trusted(false) {
            app.engine.sys.menu.poll_permission_later();
            return;
        }
        let mask = [
            kCGEventKeyDown,
            kCGEventKeyUp,
            kCGEventFlagsChanged,
            kCGEventLeftMouseDown,
            kCGEventRightMouseDown,
            kCGEventOtherMouseDown,
        ]
        .iter()
        .fold(0u64, |m, t| m | 1 << t);
        let create = |location: u32| unsafe {
            CGEventTapCreate(location, kCGHeadInsertEventTap, kCGEventTapOptionDefault, mask, tap_callback, ptr::null_mut())
        };
        // The tap sits at the HID level and we post at the session level, further downstream:
        // our own events never come back, and they stay ahead of keys still waiting in the tap.
        let mut tap = create(kCGHIDEventTap);
        if tap.is_null() {
            // Works too, but a key pressed during a correction may overtake the corrected text.
            warn!("no event tap at the HID level, falling back to the session level");
            tap = create(kCGSessionEventTap);
        }
        if tap.is_null() {
            // launchd starts us again; a fresh process sometimes is all it takes after a grant.
            log::error!("cannot create the event tap: check Accessibility and Input Monitoring in Privacy & Security");
            std::process::exit(1);
        }
        unsafe {
            let source = CFMachPortCreateRunLoopSource(ptr::null(), tap, 0);
            // Common modes: keys must keep flowing while a menu is open.
            CFRunLoopAddSource(CFRunLoopGetMain(), source, kCFRunLoopCommonModes);
            CFRelease(source);
            CGEventTapEnable(tap, true);
        }
        app.tap = tap;
        let sys = &app.engine.sys;
        sys.menu.set_info("Исправлений пока не было");
        sys.menu.set_state(sys.enabled, sys.autocorrect);
        info!("event tap installed, running");
    });
}

fn hotkey_hint(key: KeyCode) -> String {
    let name = match key {
        KeyCode::KEY_RIGHTALT => "правый ⌥".to_string(),
        KeyCode::KEY_LEFTALT => "левый ⌥".to_string(),
        KeyCode::KEY_RIGHTMETA => "правый ⌘".to_string(),
        KeyCode::KEY_RIGHTCTRL => "правый ⌃".to_string(),
        KeyCode::KEY_RIGHTSHIFT => "правый ⇧".to_string(),
        other => format!("{other:?}").trim_start_matches("KEY_").to_string(),
    };
    format!("{name} — откат/конвертация, с ⇧ — вкл/выкл, с ⌃ — выделенное")
}

pub fn run(cfg: Config, detector: Detector) -> Result<()> {
    let mtm = MainThreadMarker::new().ok_or_else(|| anyhow!("must run on the main thread"))?;
    let configured: KeyCode = cfg.hotkey.parse().map_err(|_| anyhow!("unknown hotkey {:?}", cfg.hotkey))?;
    // A modifier works as a hotkey when tapped alone; any other key is taken over entirely.
    let (hotkey, tap_hotkey) = if modifier_masks(configured).is_some() {
        (TAP_HOTKEY, Some(configured))
    } else if keymap::to_native(configured).is_some() {
        (configured, None)
    } else {
        bail!("hotkey {configured:?} does not exist on macOS keyboards");
    };

    let app_layouts = cfg
        .app_layouts
        .iter()
        .map(|(app, lang)| {
            let lang = Lang::ALL.into_iter().find(|l| l.name() == lang);
            Ok((app.clone(), lang.ok_or_else(|| anyhow!("app_layouts: {app:?} must be \"en\", \"ru\" or \"uk\""))?))
        })
        .collect::<Result<HashMap<String, Lang>>>()?;

    let app = NSApplication::sharedApplication(mtm);
    // No Dock icon, no main menu.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let (sources, _) = Sources::new();
    let source = unsafe { CGEventSourceCreate(kCGEventSourceStatePrivate) };
    if source.is_null() {
        bail!("CGEventSourceCreate failed");
    }
    unsafe { CGEventSourceSetLocalEventsSuppressionInterval(source, 0.0) };
    let menu = menu::Menu::new(mtm, false, cfg.autocorrect, &hotkey_hint(configured));
    menu.set_info(NO_PERMISSION);
    let sys = Mac {
        sources,
        source,
        out: Vec::new(),
        held: HashSet::new(),
        lang: None,
        caps: false,
        enabled: true,
        autocorrect: cfg.autocorrect,
        switch_delay: Duration::from_millis(cfg.switch_delay_ms),
        notifications: cfg.notifications,
        menu,
    };
    let opts = Options { auto_switch: cfg.auto_switch, autocorrect: cfg.autocorrect, hotkey };
    let mut engine = Engine::new(sys, detector, opts, config::load_ignored());
    // Without this the first word that reads the same in ru and uk goes to whichever
    // of the two the system happens to list first.
    let recent = engine.sys.sources.history();
    info!("layouts by last use: {recent:?}");
    engine.set_recent(recent);
    APP.with(|app| {
        *app.borrow_mut() = Some(App { engine, tap: ptr::null_mut(), tap_hotkey, tap_started: None, app_layouts })
    });

    info!("hotkey {configured:?}{}", if tap_hotkey.is_some() { " (tap)" } else { "" });
    // With LAYSWITCH_NO_PROMPT set, wait for the permission without the system dialog.
    if !trusted(std::env::var_os("LAYSWITCH_NO_PROMPT").is_none()) {
        warn!(
            "waiting for permission: System Settings → Privacy & Security → Accessibility, enable layswitch \
             (or the terminal it was started from)"
        );
    }
    start_tap();
    app.run();
    Ok(())
}

/// `layswitch layouts`: enabled layouts, which one is active and how they differ from our tables.
pub fn print_layouts() -> Result<()> {
    let (mut sources, patched) = Sources::new();
    let cur = sources.current();
    let key = |m: &sources::Mismatch| format!("{}{:?}", if m.shift { "Shift+" } else { "" }, m.key);
    for (i, src) in sources.list().iter().enumerate() {
        let mark = if cur == Some(i) { "*" } else { " " };
        println!("{mark} {i}: {} ({})", src.id, src.lang.map_or("not supported", |l| l.name()));
        for m in &src.mismatches {
            println!("      {}: expected {:?}, the layout gives {:?}", key(m), m.expected, m.actual);
        }
    }
    for (lang, m) in &patched {
        println!("table {}: {} is {:?} here (xkb: {:?})", lang.name(), key(m), m.actual.unwrap_or(' '), m.expected);
    }
    let recent = sources.history();
    let list = sources.list();
    let recent: Vec<&str> = recent.iter().map(|&i| list[i].id.as_str()).collect();
    println!("by last use: {}", recent.join(", "));
    println!("accessibility permission: {}", if trusted(false) { "granted" } else { "not granted" });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_lock_only_raises_letters() {
        assert_eq!(typed_char(Lang::En, KeyCode::KEY_A, false, true), Some('A'));
        assert_eq!(typed_char(Lang::En, KeyCode::KEY_A, true, true), Some('A'));
        assert_eq!(typed_char(Lang::En, KeyCode::KEY_A, false, false), Some('a'));
        assert_eq!(typed_char(Lang::En, KeyCode::KEY_1, false, true), Some('1'));
        assert_eq!(typed_char(Lang::Ru, KeyCode::KEY_COMMA, false, true), Some('Б'));
        assert_eq!(typed_char(Lang::En, KeyCode::KEY_BACKSPACE, false, false), None);
    }

    #[test]
    fn modifier_state_from_flags() {
        let (l, r) = (KeyCode::KEY_LEFTSHIFT, KeyCode::KEY_RIGHTSHIFT);
        let both = kCGEventFlagMaskShift | NX_DEVICELSHIFTKEYMASK | NX_DEVICERSHIFTKEYMASK;
        assert_eq!(modifier_down(l, both, false), Some(true));
        // Left released while right is still held.
        assert_eq!(modifier_down(l, kCGEventFlagMaskShift | NX_DEVICERSHIFTKEYMASK, true), Some(false));
        assert_eq!(modifier_down(r, kCGEventFlagMaskShift | NX_DEVICERSHIFTKEYMASK, false), Some(true));
        assert_eq!(modifier_down(r, 0, true), Some(false));
        // Without device bits the key is assumed to toggle.
        assert_eq!(modifier_down(l, kCGEventFlagMaskShift, false), Some(true));
        assert_eq!(modifier_down(l, kCGEventFlagMaskShift, true), Some(false));
        assert_eq!(modifier_down(KeyCode::KEY_CAPSLOCK, kCGEventFlagMaskAlphaShift, false), None);
    }

    #[test]
    fn forwarded_event_passes_through() {
        let out = |keys: &[(KeyCode, i32)]| -> Vec<Out> {
            keys.iter().map(|&(key, value)| Out { key, value, shift: false, text: None }).collect()
        };
        let posted = |o: &[Out], key, value| -> Option<Vec<(KeyCode, i32)>> {
            synthetic(o, key, value).map(|keys| keys.map(|o| (o.key, o.value)).collect())
        };
        let (a, bs, shift) = (KeyCode::KEY_A, KeyCode::KEY_BACKSPACE, KeyCode::KEY_LEFTSHIFT);
        assert_eq!(posted(&out(&[(a, 1)]), a, 1), None);
        // A swallowed key: nothing to post, and the event does not pass.
        assert_eq!(posted(&out(&[]), a, 1), Some(vec![]));
        // A rewrite replaces the event; shift only shapes the flags.
        let rewrite = out(&[(bs, 1), (bs, 0), (shift, 1), (a, 1), (a, 0), (shift, 0)]);
        assert_eq!(posted(&rewrite, KeyCode::KEY_SPACE, 1), Some(vec![(bs, 1), (bs, 0), (a, 1), (a, 0)]));
    }
}
