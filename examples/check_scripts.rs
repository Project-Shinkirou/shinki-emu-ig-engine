//! Check plain scripts without displaying game text or touching saves.
use ig_engine::vm::{Dialect, Event, Program};
fn main() -> std::io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let dialect = match args.next().as_deref().and_then(|s| s.to_str()) {
        Some("epsilon") => Dialect::Epsilon,
        Some("omega") => Dialect::Omega,
        _ => return Err(std::io::ErrorKind::InvalidInput.into()),
    };
    let root = args.next().ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut stats = std::collections::BTreeMap::new();
    for item in std::fs::read_dir(root)? {
        let item = item?;
        let p = item.path();
        if !item.file_type()?.is_file()
            || !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("s"))
        {
            continue;
        }
        let bytes = std::fs::read(p)?;
        let result = match Program::parse(dialect, &bytes) {
            Err(e) => format!("parse @{} {}", e.pc, e.reason),
            Ok(prog) => match prog.start().run(10000) {
                Err(e) => format!("execution @{} {}", e.pc, e.reason),
                Ok(ev) => match ev {
                    Event::Exit(_) => "exit",
                    Event::Text(..) => "dialogue",
                    Event::Choice(..) => "choice",
                    Event::Wait(_) => "wait",
                    Event::Budget => "budget",
                    Event::Transfer(..) => "transfer",
                }
                .to_owned(),
            },
        };
        *stats.entry(result).or_insert(0usize) += 1;
    }
    println!("{stats:?}");
    Ok(())
}
