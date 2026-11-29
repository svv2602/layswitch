//! Linux backend: evdev/uinput keyboards, KDE Plasma layouts over D-Bus, StatusNotifier tray.

use std::io::Read;
use std::process::{Command, Stdio};
use std::str::FromStr;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use evdev::uinput::VirtualDevice;
use evdev::{EventType, InputEvent};
use log::{info, warn};

use crate::config::{self, Config};
use crate::detect::Detector;
use crate::devices::{self, Leds, Msg};
use crate::engine::{Engine, Options, System};
use crate::key::KeyCode;
use crate::layout::Lang;
use crate::{kde, tray};

struct Desktop {
    keyboard: VirtualDevice,
    kde: kde::Kde,
    leds: Leds,
    switch_delay: Duration,
    notifications: bool,
    tray: Option<ksni::blocking::Handle<tray::Tray>>,
}

impl System for Desktop {
    fn emit(&mut self, key: KeyCode, value: i32) {
        let ev = InputEvent::new(EventType::KEY.0, key.code(), value);
        if let Err(e) = self.keyboard.emit(&[ev]) {
            warn!("uinput: {e}");
        }
    }

    fn current_layout(&mut self) -> Option<usize> {
        self.kde.current()
    }

    fn set_layout(&mut self, idx: usize) -> bool {
        self.kde.set(idx)
    }

    fn layouts(&mut self) -> Vec<Option<Lang>> {
        self.kde.layouts()
    }

    fn settle(&mut self) {
        thread::sleep(self.switch_delay);
    }

    fn notify(&mut self, text: &str) {
        if self.notifications {
            self.kde.notify(text);
        }
    }

    fn primary_selection(&mut self) -> Option<String> {
        read_primary_selection().map_err(|e| warn!("primary selection: {e}")).ok()
    }

    fn caps_led(&mut self, on: bool) {
        self.leds.set_caps(on);
    }

    fn remember_ignored(&mut self, word: &str) {
        if let Err(e) = config::append_ignored(word) {
            warn!("save ignore list: {e}");
        }
    }

    fn state_changed(&mut self, enabled: bool, autocorrect: bool) {
        if let Some(tray) = &self.tray {
            tray.update(|t| {
                t.enabled = enabled;
                t.autocorrect = autocorrect;
            });
        }
    }

    fn corrected(&mut self, from: &str, to: &str) {
        if let Some(tray) = &self.tray {
            let last = format!("{from} → {to}");
            tray.update(|t| t.last = Some(last));
        }
    }
}

/// Runs wl-paste with a hard timeout: the keyboard is frozen while we wait.
fn read_primary_selection() -> Result<String> {
    let mut child = Command::new("wl-paste")
        .args(["--primary", "--no-newline"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("run wl-paste (apt install wl-clipboard)")?;
    let stdout = child.stdout.take().expect("piped stdout");
    let reader = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.take(64 * 1024).read_to_end(&mut buf);
        buf
    });
    let start = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if start.elapsed() > Duration::from_millis(500) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(anyhow!("wl-paste timed out"));
        }
        thread::sleep(Duration::from_millis(10));
    }
    let bytes = reader.join().map_err(|_| anyhow!("reader panicked"))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn run(cfg: Config, detector: Detector) -> Result<()> {
    // evdev knows every key name, not only the ones the core cares about.
    let hotkey = evdev::KeyCode::from_str(&cfg.hotkey)
        .map(|k| KeyCode::new(k.code()))
        .map_err(|_| anyhow!("unknown hotkey {:?}", cfg.hotkey))?;

    if !cfg.app_layouts.is_empty() {
        warn!("app_layouts is only supported on macOS, ignoring it");
    }
    let kde = kde::Kde::connect().context("connect to KDE keyboard service on the session bus")?;
    let keyboard = devices::virtual_keyboard()?;
    let mut pointer = devices::virtual_pointer()?;
    let (tx, rx) = mpsc::channel();
    let tray = tray::spawn(true, cfg.autocorrect, tx.clone());
    let sys = Desktop {
        keyboard,
        kde,
        leds: Leds::new(),
        switch_delay: Duration::from_millis(cfg.switch_delay_ms),
        notifications: cfg.notifications,
        tray,
    };
    let opts = Options { auto_switch: cfg.auto_switch, autocorrect: cfg.autocorrect, hotkey };
    let mut engine = Engine::new(sys, detector, opts, config::load_ignored());

    devices::spawn_scanner(tx, cfg.exclude_devices);
    info!("running; hotkey {hotkey:?}");

    for msg in rx {
        match msg {
            Msg::Key(key, value) => engine.handle_key(KeyCode::new(key.code()), value),
            Msg::Pointer(events) => {
                if events.iter().any(|e| e.event_type() == EventType::KEY && e.value() == 1) {
                    engine.reset();
                }
                if let Err(e) = pointer.emit(&events) {
                    warn!("uinput pointer: {e}");
                }
            }
            Msg::Click => engine.reset(),
            Msg::Keyboard(path) => {
                if let Some(caps) = engine.sys.leds.add(&path) {
                    engine.set_caps(caps);
                }
            }
            Msg::Tray(tray::Command::SetEnabled(on)) => engine.set_enabled(on),
            Msg::Tray(tray::Command::SetAutocorrect(on)) => engine.set_autocorrect(on),
            Msg::Tray(tray::Command::Quit) => break,
        }
    }
    info!("quit");
    Ok(())
}

/// `layswitch layouts`: KDE layouts and which one is active.
pub fn print_layouts() -> Result<()> {
    let mut kde = kde::Kde::connect()?;
    let names = kde.layout_names()?;
    let cur = kde.current();
    for (i, (name, lang)) in names.iter().zip(kde.layouts()).enumerate() {
        let mark = if cur == Some(i) { "*" } else { " " };
        println!("{mark} {i}: {name} ({})", lang.map_or("not supported", |l| l.name()));
    }
    Ok(())
}
