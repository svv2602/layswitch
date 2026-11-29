//! layswitch: automatic keyboard layout switching (en/ru/uk) for KDE Plasma on Wayland and macOS.

mod config;
mod detect;
mod dict;
mod engine;
mod key;
mod layout;

#[cfg(target_os = "linux")]
mod devices;
#[cfg(target_os = "linux")]
mod kde;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod tray;
#[cfg(target_os = "linux")]
use linux as platform;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;

use std::time::Instant;

use anyhow::{Result, anyhow};
use log::info;

use config::Config;
use detect::Detector;
use dict::{Dict, Dicts};
use layout::Lang;

fn detector(cfg: &Config) -> Result<Detector> {
    let prefer = match &cfg.prefer {
        Some(name) => Some(
            Lang::ALL
                .into_iter()
                .find(|l| l.name() == name)
                .ok_or_else(|| anyhow!("prefer = {name:?}: expected \"en\", \"ru\" or \"uk\""))?,
        ),
        None => None,
    };
    let mut dicts = Dicts::builtin();
    dicts.add_user_words(config::load_words());
    Ok(Detector { dicts, lm_margin: cfg.lm_margin, min_lm_len: cfg.min_lm_len, prefer })
}

fn run(cfg: Config) -> Result<()> {
    let started = Instant::now();
    let detector = detector(&cfg)?;
    info!("dictionaries loaded in {:?}", started.elapsed());
    platform::run(cfg, detector)
}

/// Prints what the detector would do with each word, as if typed in its own script's layout.
fn check(cfg: &Config, words: &[String]) -> Result<()> {
    let det = detector(cfg)?;
    let layouts = [Some(Lang::En), Some(Lang::Ru), Some(Lang::Uk)];
    for w in words {
        let Some((cur, strokes)) =
            Lang::ALL.iter().enumerate().find_map(|(i, &l)| layout::encode(l, w).map(|s| (i, s)))
        else {
            println!("{w}: cannot be typed");
            continue;
        };
        match det.decide(&strokes, false, cur, &layouts, &[cur]) {
            Some(sw) => println!("{w} [{}] -> {} [{}]", Lang::ALL[cur].name(), sw.word, Lang::ALL[sw.target].name()),
            None => match det.typo_fix(Lang::ALL[cur], w) {
                Some(fix) => println!("{w} [{}]: keep (typo fix: {fix})", Lang::ALL[cur].name()),
                None => println!("{w} [{}]: keep", Lang::ALL[cur].name()),
            },
        }
    }
    Ok(())
}

/// Measures the language-model fallback on words the dictionaries do not contain.
fn eval() {
    const TRAIN: usize = 30000;
    let texts = [
        (Lang::En, include_str!("../data/en_50k.txt")),
        (Lang::Ru, include_str!("../data/ru_50k.txt")),
        (Lang::Uk, include_str!("../data/uk_50k.txt")),
    ];
    let layouts = [Some(Lang::En), Some(Lang::Ru), Some(Lang::Uk)];
    let tests: Vec<(usize, Vec<String>)> = texts
        .iter()
        .enumerate()
        .map(|(i, (lang, text))| {
            let words = text
                .lines()
                .skip(TRAIN)
                .filter_map(|l| l.split_whitespace().next())
                .filter(|w| w.chars().count() >= 4 && w.chars().all(|c| lang.is_letter(c)))
                .map(str::to_lowercase)
                .collect();
            (i, words)
        })
        .collect();
    for margin in [0.75f32, 1.0, 1.25] {
        let det = Detector {
            dicts: Dicts::from_dicts(texts.iter().map(|(l, t)| Dict::from_freq_list(*l, t, TRAIN)).collect()),
            lm_margin: margin,
            min_lm_len: 4,
            prefer: None,
        };
        println!("margin {margin}");
        for (i, words) in &tests {
            let lang = Lang::ALL[*i];
            let mut false_switch = 0;
            for w in words {
                let Some(strokes) = layout::encode(lang, w) else { eprintln!("untypeable {w:?}"); continue };
                if det.decide(&strokes, false, *i, &layouts, &[*i]).is_some() {
                    false_switch += 1;
                }
            }
            print!("  {}: wrongly switched {:.1}%", lang.name(), 100.0 * false_switch as f32 / words.len() as f32);
            for (j, other) in Lang::ALL.iter().enumerate() {
                if j == *i || (lang.is_cyrillic() && other.is_cyrillic()) {
                    continue;
                }
                let (mut fixed, mut total) = (0, 0);
                for w in words {
                    let Some(strokes) = layout::encode(lang, w) else { eprintln!("untypeable {w:?}"); continue };
                    total += 1;
                    if det.decide(&strokes, false, j, &layouts, &[*i]).is_some_and(|s| s.word == *w) {
                        fixed += 1;
                    }
                }
                print!(", typed in {}: fixed {:.1}%", other.name(), 100.0 * fixed as f32 / total as f32);
            }
            println!();
        }
    }
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let cfg = Config::load()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("run") => run(cfg),
        Some("check") => check(&cfg, &args[1..]),
        Some("layouts") => platform::print_layouts(),
        Some("eval") => {
            eval();
            Ok(())
        }
        Some(other) => Err(anyhow!("unknown command {other:?}; use run, layouts, check WORD..., eval")),
    }
}
