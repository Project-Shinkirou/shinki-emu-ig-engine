use shinki_emu_sdk::resolve_game_file;
use std::{
    fs::File,
    io::{self, BufReader, Read},
    path::Path,
};

/// Archive evidence only. The VM revision must be confirmed independently.
#[derive(Debug, PartialEq, Eq)]
pub enum Layout {
    PackDat { scripts: u32, tx: u32, s: u32 },
    IgaV2 { scripts: u32 },
}

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}
fn word(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().unwrap())
}

fn pack(mut r: impl Read, len: u64) -> io::Result<Layout> {
    let mut h = [0; 16];
    r.read_exact(&mut h)?;
    let scripts = word(&h[8..]);
    let start = 16 + 48 * u64::from(scripts);
    if &h[..8] != b"PACKDAT." || !(1..=1_000_000).contains(&scripts) || start > len {
        return Err(invalid());
    }
    let (mut tx, mut s) = (0, 0);
    for _ in 0..scripts {
        let mut e = [0; 48];
        r.read_exact(&mut e)?;
        let name = e[..32].split(|&b| b == 0).next().unwrap();
        let pos = u64::from(word(&e[32..]));
        let size = u64::from(word(&e[40..]));
        if name.is_empty() || pos < start || pos + size > len {
            return Err(invalid());
        }
        if name.to_ascii_lowercase().ends_with(b".tx") {
            tx += 1
        }
        if name.to_ascii_lowercase().ends_with(b".s") {
            s += 1
        }
    }
    Ok(Layout::PackDat { scripts, tx, s })
}

// IGA directory integers use seven-bit groups with the low bit terminating the value.
fn number(r: &mut impl Read) -> io::Result<u32> {
    let mut n = 0u32;
    for _ in 0..5 {
        let mut b = [0];
        r.read_exact(&mut b)?;
        n = n.checked_mul(128).ok_or_else(invalid)? | u32::from(b[0] >> 1);
        if b[0] & 1 != 0 {
            return Ok(n);
        }
    }
    Err(invalid())
}
fn iga(mut r: impl Read, len: u64) -> io::Result<Layout> {
    let mut h = [0; 16];
    r.read_exact(&mut h)?;
    if &h[..4] != b"IGA0" || word(&h[8..]) != 2 {
        return Err(invalid());
    }
    let mut tail = r.take(len.checked_sub(16).ok_or_else(invalid)?);
    let bytes = u64::from(number(&mut tail)?);
    if bytes == 0 || bytes > tail.limit() || bytes > 16 * 1024 * 1024 {
        return Err(invalid());
    }
    let mut dir = (&mut tail).take(bytes);
    let (mut scripts, mut last, mut end) = (0, 0, 0);
    while dir.limit() > 0 {
        let name = number(&mut dir)?;
        if (scripts == 0 && name != 0) || (scripts > 0 && name <= last) {
            return Err(invalid());
        }
        last = name;
        let off = u64::from(number(&mut dir)?);
        end = end.max(off + u64::from(number(&mut dir)?));
        scripts += 1;
    }
    let names = number(&mut tail)?;
    if last >= names || u64::from(names) + end > tail.limit() {
        return Err(invalid());
    }
    Ok(Layout::IgaV2 { scripts })
}

pub fn inspect(root: &Path) -> io::Result<Layout> {
    let iga_mode = match (
        root.join("script.dat").try_exists()?,
        root.join("script.iga").try_exists()?,
    ) {
        (true, false) => false,
        (false, true) => true,
        _ => return Err(invalid()),
    };
    let read = |stem: &str| {
        let name = format!("{stem}.{}", if iga_mode { "iga" } else { "dat" });
        let f = File::open(resolve_game_file(root, &name).map_err(|_| invalid())?)?;
        let len = f.metadata()?.len();
        let r = BufReader::new(f);
        if iga_mode { iga(r, len) } else { pack(r, len) }
    };
    read("system")?;
    read(if iga_mode { "bgimage" } else { "bmp" })?;
    let result = read("script")?;
    if matches!(result, Layout::PackDat { tx: 0, s: 0, .. }) {
        return Err(invalid());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn dat() -> Vec<u8> {
        let mut b = vec![0; 65];
        b[..8].copy_from_slice(b"PACKDAT.");
        b[8] = 1;
        b[12] = 1;
        b[16..19].copy_from_slice(b"a.s");
        b[48] = 64;
        b[56] = 1;
        b[60] = 1;
        b
    }
    fn v2() -> Vec<u8> {
        let mut b = vec![0; 16];
        b[..4].copy_from_slice(b"IGA0");
        b[8] = 2;
        b[12] = 2;
        b.extend([7, 1, 1, 3, 3, 99, 0]);
        b
    }
    #[test]
    fn valid_pack() {
        let b = dat();
        assert_eq!(
            pack(&b[..], 65).unwrap(),
            Layout::PackDat {
                scripts: 1,
                tx: 0,
                s: 1
            }
        );
    }
    #[test]
    fn rejects_pack_overlap_and_overflow() {
        for off in [0, 63, 65, u32::MAX] {
            let mut b = dat();
            b[48..52].copy_from_slice(&off.to_le_bytes());
            assert!(pack(&b[..], 65).is_err());
        }
    }
    #[test]
    fn valid_iga() {
        let b = v2();
        assert_eq!(iga(&b[..], 23).unwrap(), Layout::IgaV2 { scripts: 1 });
    }
    #[test]
    fn truncated() {
        let a = dat();
        let b = v2();
        for i in 0..a.len() {
            assert!(pack(&a[..i], i as u64).is_err())
        }
        for i in 0..b.len() {
            assert!(iga(&b[..i], i as u64).is_err())
        }
    }
    #[test]
    fn bad_integer() {
        for mut input in [&[0u8; 5][..], &[254, 254, 254, 254, 255][..]] {
            assert!(number(&mut input).is_err())
        }
    }
    #[test]
    fn rejects_bad_name_range() {
        let mut b = v2();
        b[17] = 3;
        assert!(iga(&b[..], 23).is_err());
    }
    #[test]
    fn mixed_directory() {
        let root = std::env::temp_dir().join(format!("ig-layout-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        for name in ["script.dat", "system.dat", "bmp.dat"] {
            std::fs::write(root.join(name), dat()).unwrap();
        }
        assert!(inspect(&root).is_ok());
        std::fs::write(root.join("script.iga"), v2()).unwrap();
        assert_eq!(
            inspect(&root).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        for name in ["script.dat", "system.dat", "bmp.dat", "script.iga"] {
            std::fs::remove_file(root.join(name)).unwrap();
        }
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    #[ignore = "requires three local game directories under IG_GAME_ROOT"]
    fn local_samples() {
        let root = std::path::PathBuf::from(std::env::var_os("IG_GAME_ROOT").unwrap());
        for (game, expected) in [
            (
                "壳之少女",
                Layout::PackDat {
                    scripts: 1025,
                    tx: 424,
                    s: 601,
                },
            ),
            (
                "恋狱 ～月狂病～",
                Layout::PackDat {
                    scripts: 266,
                    tx: 0,
                    s: 266,
                },
            ),
            ("FLOWERS 春篇", Layout::IgaV2 { scripts: 89 }),
        ] {
            assert_eq!(inspect(&root.join(game)).unwrap(), expected);
        }
    }
}
pub mod epsilon;
