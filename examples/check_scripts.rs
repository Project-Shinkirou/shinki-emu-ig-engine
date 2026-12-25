//! check_scripts E1|E2|O1 ROOT [--archive NAME]. Archive entries are only parsed.
use shinki_emu_ig_engine::Archive;
use shinki_emu_ig_engine::vm::{Dialect, Event, Program};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::PathBuf;

fn main() -> io::Result<()> {
    let usage = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "check_scripts E1|E2|O1 ROOT [--archive NAME]",
        )
    };
    let mut args = std::env::args_os().skip(1);
    let dialect = match args.next().as_deref().and_then(|s| s.to_str()) {
        Some("E1") => Dialect::E1,
        Some("E2") => Dialect::E2,
        Some("O1") => Dialect::O1,
        _ => return Err(usage()),
    };
    let root = PathBuf::from(args.next().ok_or_else(usage)?);
    let archive = match args.next() {
        None => None,
        Some(flag) if flag == "--archive" => {
            let name = args.next().ok_or_else(usage)?;
            if args.next().is_some() {
                return Err(usage());
            }
            Some(Archive::open(&root, name.to_str().ok_or_else(usage)?)?)
        }
        _ => return Err(usage()),
    };
    let parse_only = archive.is_some();
    let mut failures = BTreeMap::new();
    let mut outcomes = BTreeMap::new();
    let mut total = 0;
    let mut parsed = 0;
    let mut check = |bytes: &[u8]| {
        total += 1;
        let result = Program::parse(dialect, total, bytes).and_then(|program| {
            parsed += 1;
            if parse_only {
                return Ok("parsed");
            }
            Ok(match program.start().run(10000)? {
                Event::Return => "return",
                Event::SaveOmegaConfig => "config",
                Event::OmegaStopSkip => "Omega stop skip",
                Event::OmegaRebuild => "Omega skip rebuild",
                Event::OmegaGallery(_) => "Omega gallery image",
                Event::OmegaAudio(_) => "Omega audio",
                Event::OmegaWaitEffect(_) => "Omega effect wait",
                Event::ClickWait(_) => "click wait",
                Event::OmegaPresent(_) => "Omega scene",
                Event::OmegaMovie(_) => "Omega movie",
                Event::OmegaCredits(_) => "Omega credits",
                Event::LilyFeedback(_) => "Omega gauge feedback",
                Event::OmegaMotion(_) => "Omega actor motion",
                Event::OmegaOverlay(_) => "Omega background overlay",
                Event::OmegaFlash(_) => "Omega screen flash",
                Event::OmegaWindow(_) => "Omega text window",
                Event::Scene(_) => "scene",
                Event::Layers(_) => "layers",
                Event::Narration(_) => "narration",
                Event::Presentation(_) => "presentation",
                Event::Audio(_) => "audio",
                Event::Effect(..) => "sound effect",
                Event::Text(..) => "dialogue",
                Event::Choice(..) => "choice",
                Event::Wait(_) => "wait",
                Event::Budget => "budget",
                Event::Music(..) => "music",
                Event::StopMusic => "stop music",
                Event::Transfer(..) => "transfer",
                Event::ClearEpsilonCast => "replay layer reset",
                Event::Cancelled => "cancelled",
            })
        });
        match result {
            Ok(outcome) => *outcomes.entry(outcome).or_insert(0usize) += 1,
            Err(e) => {
                let key = (e.pc, e.tag, e.reason);
                failures.entry(key).or_insert((0usize, e.script)).0 += 1;
            }
        }
    };
    if let Some(mut archive) = archive {
        let names: Vec<_> = archive
            .names()
            .filter(|n| n.len() >= 2 && n[n.len() - 2..].eq_ignore_ascii_case(b".s"))
            .map(<[u8]>::to_vec)
            .collect();
        let mut bytes = Vec::new();
        for name in names {
            bytes.clear();
            let mut entry = archive.entry(&name)?;
            entry.read_to_end(&mut bytes)?;
            if entry.limit() != 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            ig_resources::normalize_script(&mut bytes);
            check(&bytes);
        }
    } else {
        let mut paths = Vec::new();
        for item in std::fs::read_dir(root)? {
            let item = item?;
            let p = item.path();
            if item.file_type()?.is_file()
                && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("s"))
            {
                paths.push(p);
            }
        }
        paths.sort_unstable();
        for path in paths {
            let mut bytes = std::fs::read(path)?;
            ig_resources::normalize_script(&mut bytes);
            check(&bytes);
        }
    }
    println!(
        "{dialect:?} total={total} parsed={parsed} rejected={} {outcomes:?}",
        total - parsed
    );
    for ((pc, tag, reason), (count, first)) in failures {
        println!(
            "{dialect:?} count={count} first_script={first} offset={pc} tag={tag:02X?} {reason}"
        );
    }
    Ok(())
}
