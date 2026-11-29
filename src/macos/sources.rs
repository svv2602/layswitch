//! Keyboard layouts ("input sources") via Text Input Sources. Main thread only.

use std::ffi::{c_ulong, c_void};
use std::ptr;
use std::time::{Duration, Instant};

use log::{info, warn};
use objc2::rc::Retained;
use objc2_foundation::NSString;

use super::ffi::*;
use super::keymap;
use crate::key::KeyCode;
use crate::layout::{self, Lang};

/// Copies a CFString (toll-free bridged to NSString) into a Rust string.
pub fn cf_string(s: CFStringRef) -> Option<String> {
    if s.is_null() || unsafe { CFGetTypeID(s) != CFStringGetTypeID() } {
        return None;
    }
    // SAFETY: checked above that this is a live CFString.
    Some(unsafe { &*(s as *const NSString) }.to_string())
}

/// A table cell where the system layout disagrees with `layout.rs`.
pub struct Mismatch {
    pub key: KeyCode,
    pub shift: bool,
    pub expected: char,
    pub actual: Option<char>,
}

pub struct Source {
    ptr: TISInputSourceRef,
    /// E.g. `com.apple.keylayout.RussianWin`.
    pub id: String,
    /// Language of the layout if its letters sit where our tables expect them.
    pub lang: Option<Lang>,
    pub mismatches: Vec<Mismatch>,
}

impl Drop for Source {
    fn drop(&mut self) {
        unsafe { CFRelease(self.ptr) };
    }
}

fn property(source: TISInputSourceRef, key: CFStringRef) -> *const c_void {
    unsafe { TISGetInputSourceProperty(source, key) }
}

/// Character a key produces in the given layout data, ignoring dead keys.
fn translate(layout: *const c_void, vk: u16, shift: bool) -> Option<char> {
    let mut dead = 0u32;
    let mut len: c_ulong = 0;
    let mut buf = [0u16; 4];
    let status = unsafe {
        UCKeyTranslate(
            layout,
            vk,
            kUCKeyActionDown,
            if shift { 2 } else { 0 }, // shiftKey >> 8
            LMGetKbdType() as u32,
            kUCKeyTranslateNoDeadKeysMask,
            &mut dead,
            buf.len() as c_ulong,
            &mut len,
            buf.as_mut_ptr(),
        )
    };
    if status != 0 || len != 1 {
        return None;
    }
    char::from_u32(buf[0] as u32)
}

/// The 26 letter keys: they must agree with the tables, the keys around them may differ.
fn is_core(key: KeyCode) -> bool {
    use KeyCode as K;
    [
        K::KEY_Q, K::KEY_W, K::KEY_E, K::KEY_R, K::KEY_T, K::KEY_Y, K::KEY_U, K::KEY_I, K::KEY_O,
        K::KEY_P, K::KEY_A, K::KEY_S, K::KEY_D, K::KEY_F, K::KEY_G, K::KEY_H, K::KEY_J, K::KEY_K,
        K::KEY_L, K::KEY_Z, K::KEY_X, K::KEY_C, K::KEY_V, K::KEY_B, K::KEY_N, K::KEY_M,
    ]
    .contains(&key)
}

fn compare(lang: Lang, layout: *const c_void) -> Vec<Mismatch> {
    let mut out = Vec::new();
    for key in layout::table_keys() {
        let Some(vk) = keymap::to_native(key) else { continue };
        for shift in [false, true] {
            let expected = layout::char_of(lang, key, shift, false).expect("table key");
            let actual = translate(layout, vk, shift);
            if actual != Some(expected) {
                out.push(Mismatch { key, shift, expected, actual });
            }
        }
    }
    out
}

fn describe(source: TISInputSourceRef) -> Option<Source> {
    let kind = cf_string(property(source, unsafe { kTISPropertyInputSourceType }))?;
    if Some(kind) != cf_string(unsafe { kTISTypeKeyboardLayout }) {
        return None;
    }
    if property(source, unsafe { kTISPropertyInputSourceIsSelectCapable }) != unsafe { kCFBooleanTrue } {
        return None;
    }
    let id = cf_string(property(source, unsafe { kTISPropertyInputSourceID }))?;
    let langs = property(source, unsafe { kTISPropertyInputSourceLanguages });
    let primary = if !langs.is_null() && unsafe { CFArrayGetCount(langs) } > 0 {
        cf_string(unsafe { CFArrayGetValueAtIndex(langs, 0) })
    } else {
        None
    };
    let mut lang = match primary.as_deref() {
        Some("en") => Some(Lang::En),
        Some("ru") => Some(Lang::Ru),
        Some("uk") => Some(Lang::Uk),
        _ => None,
    };
    let mut mismatches = Vec::new();
    if let Some(l) = lang {
        let data = property(source, unsafe { kTISPropertyUnicodeKeyLayoutData });
        if data.is_null() {
            lang = None;
        } else {
            mismatches = compare(l, unsafe { CFDataGetBytePtr(data) } as *const c_void);
            // Dvorak, phonetic and the like: the same keys would spell different words.
            if mismatches.iter().any(|m| is_core(m.key)) {
                lang = None;
            }
        }
    }
    unsafe { CFRetain(source) };
    Some(Source { ptr: source, id, lang, mismatches })
}

pub struct Sources {
    list: Vec<Source>,
    fetched: Option<Instant>,
}

impl Sources {
    /// Reads the enabled layouts and adapts the tables in `layout.rs` to them:
    /// Apple's layouts differ from xkb outside the letter keys (ё, ґ, apostrophe, punctuation).
    /// The first usable layout of each language wins. Returns the cells that were changed.
    pub fn new() -> (Sources, Vec<(Lang, Mismatch)>) {
        let mut s = Sources { list: Vec::new(), fetched: None };
        s.refresh();
        let mut patched: Vec<(Lang, Mismatch)> = Vec::new();
        for src in &mut s.list {
            let Some(lang) = src.lang else { continue };
            if patched.iter().all(|(l, _)| *l != lang) {
                patched.extend(src.mismatches.drain(..).filter(|m| m.actual.is_some()).map(|m| (lang, m)));
            }
        }
        if !patched.is_empty() {
            layout::customize(patched.iter().map(|(l, m)| (*l, m.key, m.shift, m.actual.expect("filtered"))));
            s.refresh();
        }
        for src in &s.list {
            match src.lang {
                Some(l) if src.mismatches.is_empty() => info!("layout {} ({})", src.id, l.name()),
                Some(l) => warn!(
                    "layout {} ({}): {} keys differ from the tables, see `layswitch layouts`",
                    src.id,
                    l.name(),
                    src.mismatches.len()
                ),
                None => info!("layout {} (not supported)", src.id),
            }
        }
        (s, patched)
    }

    fn refresh(&mut self) {
        self.fetched = Some(Instant::now());
        let array = unsafe { TISCreateInputSourceList(ptr::null(), 0) };
        if array.is_null() {
            warn!("TISCreateInputSourceList failed");
            return;
        }
        let count = unsafe { CFArrayGetCount(array) };
        self.list = (0..count)
            .filter_map(|i| describe(unsafe { CFArrayGetValueAtIndex(array, i) } as TISInputSourceRef))
            .collect();
        unsafe { CFRelease(array) };
    }

    /// Enabled layouts; refreshed now and then in case settings change.
    pub fn list(&mut self) -> &[Source] {
        if self.fetched.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
            self.refresh();
        }
        &self.list
    }

    pub fn langs(&mut self) -> Vec<Option<Lang>> {
        self.list().iter().map(|s| s.lang).collect()
    }

    pub fn current(&mut self) -> Option<usize> {
        let cur = unsafe { TISCopyCurrentKeyboardInputSource() };
        if cur.is_null() {
            return None;
        }
        let id = cf_string(property(cur, unsafe { kTISPropertyInputSourceID }));
        unsafe { CFRelease(cur) };
        let id = id?;
        if let Some(i) = self.list().iter().position(|s| s.id == id) {
            return Some(i);
        }
        // A layout enabled since the last refresh.
        self.refresh();
        self.list.iter().position(|s| s.id == id)
    }

    /// Layouts in the order the user last had them selected, most recent first.
    ///
    /// macOS keeps this list in the HIToolbox preferences. The key is not documented,
    /// so anything unexpected there simply means "no history".
    pub fn history(&mut self) -> Vec<usize> {
        let cf = |s: &str| NSString::from_str(s);
        let (key, app, name_key) =
            (cf("AppleInputSourceHistory"), cf("com.apple.HIToolbox"), cf("KeyboardLayout Name"));
        let ptr = |s: &Retained<NSString>| Retained::as_ptr(s) as *const c_void;
        let mut order = Vec::new();
        unsafe {
            let array = CFPreferencesCopyAppValue(ptr(&key), ptr(&app));
            if array.is_null() {
                return order;
            }
            if CFGetTypeID(array) == CFArrayGetTypeID() {
                for i in 0..CFArrayGetCount(array) {
                    let entry = CFArrayGetValueAtIndex(array, i);
                    if entry.is_null() || CFGetTypeID(entry) != CFDictionaryGetTypeID() {
                        continue;
                    }
                    // Absent for input methods, which are not layouts anyway.
                    let Some(name) = cf_string(CFDictionaryGetValue(entry, ptr(&name_key))) else { continue };
                    let id = format!("com.apple.keylayout.{name}");
                    if let Some(idx) = self.list().iter().position(|s| s.id == id)
                        && !order.contains(&idx)
                    {
                        order.push(idx);
                    }
                }
            }
            CFRelease(array);
        }
        order
    }

    pub fn select(&mut self, idx: usize) -> bool {
        let Some(src) = self.list.get(idx) else { return false };
        let status = unsafe { TISSelectInputSource(src.ptr) };
        if status != 0 {
            warn!("TISSelectInputSource({}): {status}", src.id);
        }
        status == 0
    }
}
