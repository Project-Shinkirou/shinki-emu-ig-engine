//! One archive reader for both IG implementations. Game-relative overrides
//! affect only the logical view. No VM, renderer or audio session is created.
use crate::Archive;
use shinki_emu_abi as abi;
use shinki_emu_sdk::vfs::{self, Entry, Format, ReadCache, ReadOnlyVfs};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

pub(super) static TABLES: [abi::VfsV1; 2] = [
    shinki_emu_sdk::vfs_table!(epsilon, epsilon_tree),
    shinki_emu_sdk::vfs_table!(omega, omega_tree),
];

fn epsilon(root: &Path) -> io::Result<Box<dyn ReadOnlyVfs>> {
    native(root, "dat")
}
fn omega(root: &Path) -> io::Result<Box<dyn ReadOnlyVfs>> {
    native(root, "iga")
}

#[derive(Clone)]
enum Source {
    Member(usize, Vec<u8>),
    Loose(String),
}

type Open<R> = Box<dyn Fn(&str) -> io::Result<R>>;
struct Browser<R> {
    open: Open<R>,
    banks: Vec<RefCell<Archive<R>>>,
    files: Vec<Entry>,
    sources: Vec<Source>,
    cache: ReadCache,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl<R> Browser<R> {
    fn push(&mut self, path: String, size: u64, source: Source) -> io::Result<()> {
        if !vfs::valid_path(&path) || self.files.len() >= abi::VFS_MAX_ENTRIES {
            return Err(invalid());
        }
        let formats = if path.ends_with(".tx") {
            vec![Format::Utf8]
        } else {
            vfs::formats_for(&path)
        };
        self.files.push(Entry {
            id: self.files.len() as u64,
            path,
            size,
            formats,
        });
        self.sources.push(source);
        Ok(())
    }
}

fn epsilon_tree(tree: abi::FileTreeV1) -> io::Result<Box<dyn ReadOnlyVfs>> {
    from_tree(tree, "dat")
}
fn omega_tree(tree: abi::FileTreeV1) -> io::Result<Box<dyn ReadOnlyVfs>> {
    from_tree(tree, "iga")
}
fn from_tree(tree: abi::FileTreeV1, ext: &str) -> io::Result<Box<dyn ReadOnlyVfs>> {
    // The VFS bridge retains the grant for this browser's lifetime.
    let tree = unsafe { vfs::FileTreeVfs::new(tree) }?;
    mount(tree.entries()?, ext, Box::new(move |name| tree.open(name)))
}

fn native(root: &Path, ext: &str) -> io::Result<Box<dyn ReadOnlyVfs>> {
    let dir = vfs::DirectoryVfs::new(root)?;
    mount(dir.entries()?, ext, Box::new(move |name| dir.open(name)))
}

fn mount<R: Read + Seek + 'static>(
    entries: Vec<Entry>,
    ext: &str,
    open: Open<R>,
) -> io::Result<Box<dyn ReadOnlyVfs>> {
    let mut fs = Browser {
        open,
        banks: vec![],
        files: vec![],
        sources: vec![],
        cache: ReadCache::default(),
    };
    let mut logical = BTreeMap::new();
    for entry in &entries {
        let bank = &entry.path;
        let path = Path::new(bank);
        if bank.contains('/')
            || !path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case(ext))
        {
            continue;
        }
        // Non-archive configuration and save data can use the same suffix.
        let Ok(archive) = (fs.open)(bank).and_then(|reader| Archive::from_reader(bank, reader))
        else {
            continue;
        };
        let Some(folder) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let folder = folder.to_ascii_lowercase();
        for (index, key) in archive.names().enumerate() {
            let (name, _, bad) = encoding_rs::SHIFT_JIS.decode(key);
            let leaf = if bad || !vfs::valid_path(&name) {
                format!("__index_{index:06}")
            } else {
                name.into_owned()
            };
            let size = archive.stored_size(key).ok_or_else(invalid)?;
            let source = Source::Member(fs.banks.len(), key.to_owned());
            fs.push(format!("archive/{bank}/{leaf}"), size, source.clone())?;
            logical.insert(format!("{folder}/{leaf}"), (size, source));
        }
        fs.banks.push(RefCell::new(archive));
    }
    if fs.banks.is_empty() {
        return Err(io::ErrorKind::NotFound.into());
    }
    // Only expose loose files in directories and formats used by the loader.
    // Omega resolves mounted scripts and sheets first. Script ordinals in
    // both implementations are defined solely by the original script bank.
    for file in entries {
        let relative = file.path;
        let Some((folder, leaf)) = relative.split_once('/') else {
            continue;
        };
        if leaf.contains('/') {
            continue;
        }
        if !leaf.is_ascii() || !vfs::valid_path(&leaf) || leaf.starts_with('.') {
            continue;
        }
        let suffix = leaf.rsplit_once('.').map(|(_, s)| s).unwrap_or_default();
        let key = relative.to_ascii_lowercase();
        let mounted_first = match (ext, folder, suffix) {
            ("dat", "script", "s") if logical.contains_key(&key) => false,
            ("dat", "script", "tx")
            | ("dat", "bmp" | "system" | "chara", "bmp")
            | (_, "bgm" | "se" | "voice", "ogg") => false,
            ("iga", "system" | "bgimage" | "fgimage", "png") => true,
            _ => continue,
        };

        if mounted_first && logical.contains_key(&key) {
            continue;
        }
        let size = file.size;
        logical.insert(key, (size, Source::Loose(relative)));
        if logical.len() > abi::VFS_MAX_ENTRIES {
            return Err(invalid());
        }
    }
    for (key, (size, source)) in logical {
        fs.push(format!("logical/{key}"), size, source)?;
    }
    Ok(Box::new(fs))
}

impl<R: Read + Seek> ReadOnlyVfs for Browser<R> {
    fn entries(&self) -> io::Result<Vec<Entry>> {
        Ok(self.files.clone())
    }
    fn index(&self) -> io::Result<std::borrow::Cow<'_, [Entry]>> {
        Ok(std::borrow::Cow::Borrowed(&self.files))
    }
    fn read(&self, id: u64, format: Format, offset: u64, dst: &mut [u8]) -> io::Result<usize> {
        let row = usize::try_from(id).map_err(|_| invalid())?;
        let item = self.files.get(row).ok_or_else(invalid)?;
        if format != Format::Raw && !item.formats.contains(&format) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let source = &self.sources[row];
        if format == Format::Raw {
            if offset >= item.size {
                return Ok(0);
            }
            match source {
                Source::Member(index, key) => {
                    if let Some(n) = self.banks[*index]
                        .borrow_mut()
                        .read_range(key, offset, dst)?
                    {
                        return check_read(n, dst);
                    }
                }
                Source::Loose(relative) => {
                    let mut file = (self.open)(relative)?;
                    file.seek(SeekFrom::Start(offset))?;
                    return check_read(file.take(item.size - offset).read(dst)?, dst);
                }
            }
        }
        self.cache.read(id, format, offset, dst, || {
            if item.size > vfs::MAX_RESOURCE_BYTES as u64 {
                return Err(invalid());
            }
            let mut bytes = vec![0; item.size as usize];
            match source {
                Source::Member(index, key) => self.banks[*index]
                    .borrow_mut()
                    .entry(key)?
                    .read_exact(&mut bytes)?,
                Source::Loose(relative) => (self.open)(relative)?.read_exact(&mut bytes)?,
            }
            if format == Format::Raw {
                Ok(bytes)
            } else {
                vfs::convert(format, &bytes)
            }
        })
    }
}

fn check_read(n: usize, dst: &[u8]) -> io::Result<usize> {
    if n == 0 && !dst.is_empty() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires local E1, E2 and O1 game directories"]
    fn media_samples() {
        for (index, var) in [
            (0, "IG_EPSILON_ROOT"),
            (0, "IG_EPSILON2_ROOT"),
            (1, "IG_OMEGA_ROOT"),
        ] {
            let root = std::env::var_os(var).unwrap();
            let fs = unsafe { vfs::Browser::open(TABLES[index], Path::new(&root)) }.unwrap();
            let entries = fs.entries().unwrap();
            eprintln!("{var}: {} entries", entries.len());
            for (fmt, magic) in [(Format::Png, b"\x89PNG"), (Format::Wav, b"RIFF")] {
                let file = entries
                    .iter()
                    .find(|e| {
                        e.path.starts_with("archive/") && e.size > 128 && e.formats.contains(&fmt)
                    })
                    .unwrap();
                let mut buf = [0; 4];
                assert_eq!(
                    fs.read(file.id, Format::Raw, file.size - 4, &mut buf)
                        .unwrap(),
                    4
                );
                assert_eq!(fs.read(file.id, fmt, 0, &mut buf).unwrap(), 4);
                assert_eq!(&buf, magic);
            }
        }
    }
    #[test]
    fn distinct_implementations_ranges_and_precedence() {
        let temp = std::env::temp_dir().join(format!("ig-vfs-{}", std::process::id()));
        std::fs::create_dir(&temp).unwrap();
        let mut data = vec![0u8; 64];
        data[..8].copy_from_slice(b"PACKDAT.");
        data[8] = 1;
        data[12] = 1;
        data[16..20].copy_from_slice(b"a.tx");
        data[48] = 64;
        data[56] = 3;
        data[60] = 3;
        data.extend_from_slice(b"abc");
        std::fs::write(temp.join("script.dat"), data).unwrap();
        std::fs::create_dir(temp.join("script")).unwrap();
        std::fs::write(temp.join("script/a.tx"), b"other").unwrap();
        let mut data = vec![0u8; 16];
        data[..4].copy_from_slice(b"IGA0");
        data[8] = 2;
        data[12] = 2;
        data.extend_from_slice(&[7, 1, 1, 7, 3, 99, 1, 2, 3]);
        std::fs::write(temp.join("test.iga"), data).unwrap();
        {
            let fs = epsilon(&temp).unwrap();
            let entries = fs.entries().unwrap();
            assert_eq!(entries.len(), 2);
            assert_eq!(entries[0].path, "archive/script.dat/a.tx");
            assert_eq!(entries[1].path, "logical/script/a.tx");
            assert_eq!(entries[1].size, 5);
            let mut out = [0; 2];
            assert_eq!(fs.read(0, Format::Raw, 1, &mut out).unwrap(), 2);
            assert_eq!(out, *b"bc");
            assert_eq!(fs.read(1, Format::Utf8, 2, &mut out).unwrap(), 2);
            assert_eq!(out, *b"he");
            let fs = omega(&temp).unwrap();
            assert_eq!(fs.entries().unwrap()[1].path, "logical/test/1");
            assert_eq!(fs.read(0, Format::Raw, 1, &mut out).unwrap(), 2);
            assert_eq!(out, [1, 7]);
            assert_eq!(fs.read(0, Format::Raw, u64::MAX, &mut out).unwrap(), 0);
            assert!(fs.read(3, Format::Raw, 0, &mut out).is_err());
            assert!(fs.read(1, Format::Png, 0, &mut out).is_err());
        }
        std::fs::remove_dir_all(temp).unwrap();
    }
}
