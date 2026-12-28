use shinki_emu_sdk::resolve_game_file;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, BufReader, Cursor, Read, Seek, SeekFrom},
    path::Path,
};

/// Archive evidence only. The VM revision must be confirmed independently.
#[derive(Debug, PartialEq, Eq)]
pub enum Layout {
    PackDat {
        scripts: u32,
        tx: u32,
        s: u32,
    },
    IgaV2 {
        entries: u32,
        s: u32,
        has_start: bool,
    },
}

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}
fn word(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().unwrap())
}

#[derive(Clone, Copy)]
struct Span {
    pos: u64,
    unpacked: u64,
    packed: u64,
    flags: u32,
}

#[derive(Default)]
struct Index {
    files: BTreeMap<Vec<u8>, Span>,
    end: u64,
    s: u32,
    tx: u32,
}

impl Index {
    fn add(&mut self, name: &[u8], pos: u64, unpacked: u64, packed: u64, flags: u32) -> io::Result<()> {
        if name.is_empty()
            || name.ends_with(b".")
            || name.ends_with(b" ")
            || name
                .iter()
                .any(|&b| b < 32 || matches!(b, b'/' | b'\\' | b':'))
            || pos < self.end
            || unpacked == 0
            || packed == 0
        {
            return Err(invalid());
        }
        let key = name.to_ascii_lowercase();
        self.s += u32::from(key.len() > 2 && key.ends_with(b".s"));
        self.tx += u32::from(key.len() > 3 && key.ends_with(b".tx"));
        if self
            .files
            .insert(
                key,
                Span {
                    pos,
                    unpacked,
                    packed,
                    flags,
                },
            )
            .is_some()
        {
            return Err(invalid());
        }
        self.end = pos.checked_add(packed).ok_or_else(invalid)?;
        Ok(())
    }

    fn layout(&self, iga: bool) -> Layout {
        let entries = self.files.len() as u32;
        if iga {
            Layout::IgaV2 {
                entries,
                s: self.s,
                has_start: self.files.contains_key(b"start.s".as_slice()),
            }
        } else {
            Layout::PackDat {
                scripts: entries,
                tx: self.tx,
                s: self.s,
            }
        }
    }
}

fn pack(mut r: impl Read, len: u64) -> io::Result<Index> {
    let mut h = [0; 16];
    r.read_exact(&mut h)?;
    let scripts = word(&h[8..]);
    let start = 16 + 48 * u64::from(scripts);
    if &h[..8] != b"PACKDAT." || !(1..=1_000_000).contains(&scripts) || start > len {
        return Err(invalid());
    }
    let mut index = Index {
        end: start,
        ..Index::default()
    };
    for _ in 0..scripts {
        let mut e = [0; 48];
        r.read_exact(&mut e)?;
        let name = e[..32].split(|&b| b == 0).next().unwrap();
        let pos = u64::from(word(&e[32..]));
        let flags = word(&e[36..]);
        let unpacked = u64::from(word(&e[40..]));
        let packed = u64::from(word(&e[44..]));
        if name.is_empty()
            || pos < start
            || pos.checked_add(packed).is_none_or(|end| end > len)
            || ((flags & 0x00ff_ffff) == 0 && packed != unpacked)
        {
            return Err(invalid());
        }
        index.add(name, pos, unpacked, packed, flags)?;
    }
    Ok(index)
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
fn iga(mut r: impl Read, len: u64) -> io::Result<Index> {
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
    let mut offsets = Vec::new();
    let mut end = 0;
    while dir.limit() > 0 {
        let name = number(&mut dir)?;
        if offsets.len() >= 1_000_000
            || offsets
                .last()
                .map_or(name != 0, |&(prev, _, _)| name <= prev)
        {
            return Err(invalid());
        }
        let off = u64::from(number(&mut dir)?);
        let size = u64::from(number(&mut dir)?);
        offsets.push((name, off, size));
        end = end.max(off + size);
    }
    let names = number(&mut tail)?;
    if names > 16 * 1024 * 1024
        || offsets.last().is_none_or(|&(last, _, _)| last >= names)
        || u64::from(names) + end > tail.limit()
    {
        return Err(invalid());
    }
    // Offsets address the packed name table. Never consume bytes from the payload.
    let base = len - tail.limit() + u64::from(names);
    offsets.push((names, 0, 0));
    let mut table = tail.take(u64::from(names));
    let mut index = Index::default();
    let mut name = Vec::new();
    for span in offsets.windows(2) {
        let (start, off, size) = span[0];
        let mut field = (&mut table).take(u64::from(span[1].0 - start));
        name.clear();
        while field.limit() > 0 {
            let byte = u8::try_from(number(&mut field)?).map_err(|_| invalid())?;
            if byte == 0 || name.len() >= 4096 {
                return Err(invalid());
            }
            name.push(byte);
        }
        index.add(&name, base + off, size, size, 0)?;
    }
    Ok(index)
}

/// Raw archive by default. Runtime image banks opt into loose overrides.
pub struct Archive<R = File> {
    file: R,
    index: Index,
    iga: bool,
    images: Option<ImageDirectory>,
}

struct ImageDirectory {
    root: std::path::PathBuf,
    folder: String,
    current: Option<File>,
}

/// Decoded archive or loose-file stream.
pub enum Entry<'a, R = File> {
    Loose(io::Take<&'a mut File>),
    Plain(io::Take<&'a mut R>),
    IgaV2 {
        inner: io::Take<&'a mut R>,
        offset: u64,
    },
    Decoded(Cursor<Vec<u8>>),
}

impl<R> Entry<'_, R> {
    pub fn limit(&self) -> u64 {
        match self {
            Self::Loose(inner) => inner.limit(),
            Self::Plain(inner) | Self::IgaV2 { inner, .. } => inner.limit(),
            Self::Decoded(cursor) => {
                (cursor.get_ref().len() as u64).saturating_sub(cursor.position())
            }
        }
    }
}

impl<R: Read> Read for Entry<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Loose(inner) => inner.read(buf),
            Self::Plain(inner) => inner.read(buf),
            Self::IgaV2 { inner, offset } => {
                // Himorogi.dll 1001C4B0 / 1001B100: IGA v2 XORs logical byte i with (i + 2) & 0xFF.
                let n = inner.read(buf)?;
                for byte in &mut buf[..n] {
                    *byte ^= offset.wrapping_add(2) as u8;
                    *offset += 1;
                }
                Ok(n)
            }
            Self::Decoded(cursor) => cursor.read(buf),
        }
    }
}

const MAX_PACKDAT_DECODE: u64 = 64 * 1024 * 1024;
const PACKDAT_SUPPORTED_FLAGS: u32 = 0x10000 | 0x0001 | 0x0002 | 0x0200 | 0x0100;

fn be_u32(src: &[u8]) -> io::Result<u32> {
    Ok(u32::from_be_bytes(
        src.get(..4).ok_or_else(invalid)?.try_into().unwrap(),
    ))
}

// E1 004047C0: PACKDAT pipeline (0x10000 rolling XOR, 0x0001 MTF+gamma,
// 0x0002 range coder, 0x0200 LZSS, 0x0100 inverse BWT).
fn decode_packdat(mut data: Vec<u8>, flags: u32, expected: u64) -> io::Result<Vec<u8>> {
    let active = flags & 0x00ff_ffff;
    if active & !PACKDAT_SUPPORTED_FLAGS != 0 {
        return Err(invalid());
    }
    if active & 0x10000 != 0 {
        let count = (data.len() >> 2) as u32;
        let mut key = count ^ count.wrapping_shl((count & 7) + 8);
        for chunk in data.as_chunks_mut::<4>().0 {
            let word = u32::from_le_bytes(*chunk) ^ key;
            *chunk = word.to_le_bytes();
            key = key.rotate_left(word % 24);
        }
    }
    if active & 0x0001 != 0 {
        data = decode_mtf(&data)?;
    }
    if active & 0x0002 != 0 {
        data = decode_range(&data)?;
    }
    if active & 0x0200 != 0 {
        data = decode_lzss(&data)?;
    }
    if active & 0x0100 != 0 {
        data = decode_bwt(&data)?;
    }
    if data.len() as u64 != expected {
        return Err(invalid());
    }
    Ok(data)
}

fn decode_mtf(src: &[u8]) -> io::Result<Vec<u8>> {
    let out_len = u64::from(be_u32(src)?);
    if out_len > MAX_PACKDAT_DECODE {
        return Err(invalid());
    }
    let mut pos = 4usize;
    let mut bit_buf = 0u32;
    let mut bit_count = 0i32;
    let read_bit = |pos: &mut usize, bit_buf: &mut u32, bit_count: &mut i32| -> io::Result<u32> {
        *bit_count -= 1;
        if *bit_count < 0 {
            *bit_count = 7;
            *bit_buf = u32::from(*src.get(*pos).ok_or_else(invalid)?);
            *pos += 1;
        }
        Ok((*bit_buf >> *bit_count) & 1)
    };
    let read_bits = |mut n: i32,
                     pos: &mut usize,
                     bit_buf: &mut u32,
                     bit_count: &mut i32|
     -> io::Result<u32> {
        let mut out = 0u32;
        if n > *bit_count {
            loop {
                n -= *bit_count;
                let low = *bit_buf & ((1u32 << *bit_count) - 1);
                *bit_buf = u32::from(*src.get(*pos).ok_or_else(invalid)?);
                *pos += 1;
                *bit_count = 8;
                out |= low << n;
                if n <= 8 {
                    break;
                }
            }
        }
        *bit_count -= n;
        Ok(out | (((1u32 << n) - 1) & (*bit_buf >> *bit_count)))
    };
    let mut rank = [0i32; 257];
    let mut prev = [256usize; 257];
    let mut next = [256usize; 257];
    let mut out = Vec::with_capacity(out_len as usize);
    for _ in 0..out_len {
        let sym = if read_bit(&mut pos, &mut bit_buf, &mut bit_count)? != 0 {
            let mut zeros = 0u32;
            while read_bit(&mut pos, &mut bit_buf, &mut bit_count)? == 0 {
                zeros += 1;
                if zeros > 16 {
                    return Err(invalid());
                }
            }
            let mut target = 1i32;
            for _ in 0..zeros {
                target = (target << 1) + read_bit(&mut pos, &mut bit_buf, &mut bit_count)? as i32;
            }
            let mut cur = next[256];
            while cur != 256 && rank[cur] != target {
                cur = next[cur];
            }
            if cur == 256 {
                return Err(invalid());
            }
            cur
        } else {
            read_bits(8, &mut pos, &mut bit_buf, &mut bit_count)? as usize
        };
        out.push(sym as u8);
        let old = rank[sym];
        let mut walk = if old == 0 { next[256] } else { next[sym] };
        while walk != 256 {
            rank[walk] += 1;
            walk = next[walk];
        }
        if old != 0 {
            let p = prev[sym];
            let n = next[sym];
            next[p] = n;
            prev[n] = p;
        }
        let tail = prev[256];
        rank[sym] = 1;
        prev[sym] = tail;
        prev[256] = sym;
        next[tail] = sym;
        next[sym] = 256;
        let head = next[256];
        if rank[head] >= 16 {
            let p = prev[head];
            let n = next[head];
            rank[head] = 0;
            next[p] = n;
            prev[n] = p;
        }
    }
    Ok(out)
}

fn decode_range(src: &[u8]) -> io::Result<Vec<u8>> {
    let out_len = u64::from(be_u32(src)?);
    if out_len > MAX_PACKDAT_DECODE || src.len() < 8 {
        return Err(invalid());
    }
    let mut freq = [1u32; 257];
    let mut cum = [0u32; 258];
    for i in 0..257 {
        cum[i + 1] = (i + 1) as u32;
    }
    let mut pos = 4usize;
    let mut code = be_u32(&src[pos..])?;
    pos += 4;
    let mut low = 0u32;
    let mut range = u32::MAX;
    let mut out = Vec::with_capacity(out_len as usize);
    loop {
        let total = cum[257];
        let step = range / total;
        if step == 0 {
            return Err(invalid());
        }
        let value = code.wrapping_sub(low) / step;
        let mut sym = 0usize;
        while sym < 257 && !(cum[sym] <= value && value < cum[sym + 1]) {
            sym += 1;
        }
        if sym >= 257 {
            return Err(invalid());
        }
        if sym == 256 {
            break;
        }
        if out.len() as u64 >= out_len {
            return Err(invalid());
        }
        out.push(sym as u8);
        low = low.wrapping_add(step.wrapping_mul(cum[sym]));
        range = step.wrapping_mul(freq[sym]);
        freq[sym] += 1;
        for c in &mut cum[sym + 1..=257] {
            *c += 1;
        }
        if cum[257] >= 0x10000 {
            cum[0] = 0;
            for i in 0..257 {
                freq[i] = (freq[i] | 2) >> 1;
                cum[i + 1] = cum[i] + freq[i];
            }
        }
        while ((low ^ low.wrapping_add(range)) & 0xff00_0000) == 0 {
            low <<= 8;
            range <<= 8;
            let b = u32::from(*src.get(pos).unwrap_or(&0));
            pos = (pos + 1).min(src.len());
            code = (code << 8) | b;
        }
        while range < 0x10000 {
            range = 0x0100_0000u32.wrapping_sub((low & 0xffff) << 8);
            let b = u32::from(*src.get(pos).unwrap_or(&0));
            pos = (pos + 1).min(src.len());
            code = (code << 8) | b;
            low <<= 8;
        }
    }
    Ok(out)
}

fn decode_lzss(src: &[u8]) -> io::Result<Vec<u8>> {
    let out_len = u64::from(be_u32(src)?);
    if out_len > MAX_PACKDAT_DECODE {
        return Err(invalid());
    }
    let mut ring = [0u8; 4096];
    let mut r = 4078usize;
    let mut pos = 4usize;
    let mut flags = 0u32;
    let mut out = Vec::with_capacity(out_len as usize);
    loop {
        flags >>= 1;
        if flags & 0x100 == 0 {
            let Some(&b) = src.get(pos) else { break };
            pos += 1;
            flags = u32::from(b) | 0xff00;
        }
        if flags & 1 != 0 {
            let Some(&b) = src.get(pos) else { break };
            pos += 1;
            if out.len() as u64 >= MAX_PACKDAT_DECODE {
                return Err(invalid());
            }
            out.push(b);
            ring[r] = b;
            r = (r + 1) & 0xfff;
        } else {
            let (Some(&lo), Some(&hi)) = (src.get(pos), src.get(pos + 1)) else {
                break;
            };
            pos += 2;
            let offset = usize::from(lo) | (usize::from(hi & 0xf0) << 4);
            let count = usize::from(hi & 0x0f) + 3;
            if out.len() as u64 + count as u64 > MAX_PACKDAT_DECODE {
                return Err(invalid());
            }
            for k in 0..count {
                let b = ring[(offset + k) & 0xfff];
                out.push(b);
                ring[r] = b;
                r = (r + 1) & 0xfff;
            }
        }
    }
    Ok(out)
}

fn decode_bwt(src: &[u8]) -> io::Result<Vec<u8>> {
    if src.len() < 4 || src.len() as u64 > MAX_PACKDAT_DECODE + 4 {
        return Err(invalid());
    }
    let n = src.len() - 4;
    let data = &src[..n];
    let primary = be_u32(&src[n..])? as usize;
    if n == 0 {
        return Ok(Vec::new());
    }
    if primary >= n {
        return Err(invalid());
    }
    let mut count = [0usize; 256];
    for &b in data {
        count[usize::from(b)] += 1;
    }
    for i in 1..256 {
        count[i] += count[i - 1];
    }
    let mut next = vec![0usize; n];
    for (i, &b) in data.iter().enumerate().rev() {
        let slot = &mut count[usize::from(b)];
        *slot -= 1;
        next[*slot] = i;
    }
    let mut out = vec![0u8; n];
    let mut idx = next[primary];
    for slot in &mut out {
        *slot = data[idx];
        idx = next[idx];
    }
    Ok(out)
}

impl Archive {
    pub fn open(root: &Path, name: &str) -> io::Result<Self> {
        let file = File::open(resolve_game_file(root, name).map_err(|_| invalid())?)?;
        Self::from_reader(name, file)
    }

    pub fn open_images(root: &Path, name: &str) -> io::Result<Self> {
        let folder = match name {
            "system.dat" => "system",
            "bmp.dat" => "bmp",
            "chara.dat" => "chara",
            _ => return Err(invalid()),
        };
        let mut bank = Self::open(root, name)?;
        if root.join(folder).try_exists()? {
            bank.images = Some(ImageDirectory {
                root: root.to_owned(),
                folder: folder.into(),
                current: None,
            });
        }
        Ok(bank)
    }
}

impl<R: Read + Seek> Archive<R> {
    /// Parse either an OS file or a seekable host-granted tree resource.
    pub fn from_reader(name: &str, mut file: R) -> io::Result<Self> {
        let iga_mode = match name.rsplit_once('.') {
            Some((_, ext)) if ext.eq_ignore_ascii_case("iga") => true,
            Some((_, ext)) if ext.eq_ignore_ascii_case("dat") => false,
            _ => return Err(invalid()),
        };
        let len = file.seek(SeekFrom::End(0))?;
        file.rewind()?;
        let r = BufReader::new(&mut file);
        let index = if iga_mode {
            iga(r, len)?
        } else {
            pack(r, len)?
        };
        Ok(Self {
            file,
            index,
            iga: iga_mode,
            images: None,
        })
    }

    pub fn script_name(&self, field: &mut [u8]) -> io::Result<&[u8]> {
        let end = field.iter().position(|&b| b == 0).ok_or_else(invalid)?;
        let name = &mut field[..end];
        name.make_ascii_lowercase();
        if !name.ends_with(b".s") {
            return Err(invalid());
        }
        self.lookup(name).ok_or_else(invalid)
    }

    pub fn layout(&self) -> Layout {
        self.index.layout(self.iga)
    }

    /// Index keys are ASCII-folded at insertion.
    pub fn lookup(&self, lowercase: &[u8]) -> Option<&[u8]> {
        self.index
            .files
            .get_key_value(lowercase)
            .map(|(key, _)| key.as_slice())
    }

    pub fn stored_size(&self, lowercase: &[u8]) -> Option<u64> {
        self.index.files.get(lowercase).map(|span| span.unpacked)
    }

    pub fn names(&self) -> impl Iterator<Item = &[u8]> {
        self.index.files.keys().map(Vec::as_slice)
    }

    pub fn entry(&mut self, name: &[u8]) -> io::Result<Entry<'_, R>> {
        if let Some(images) = &mut self.images {
            let leaf = std::str::from_utf8(name).map_err(|_| invalid())?;
            if !leaf.is_ascii()
                || leaf.starts_with('.')
                || leaf.contains(['/', '\\', ':', '\0'])
                || !leaf.to_ascii_lowercase().ends_with(".bmp")
            {
                return Err(invalid());
            }
            let relative = format!("{}/{leaf}", images.folder);
            match images.root.join(&relative).symlink_metadata() {
                Ok(_) => {
                    let path = resolve_game_file(&images.root, &relative).map_err(|_| invalid())?;
                    let file = File::open(path)?;
                    let metadata = file.metadata()?;
                    if !metadata.is_file() || metadata.len() == 0 {
                        return Err(invalid());
                    }
                    return Ok(Entry::Loose(
                        images.current.insert(file).take(metadata.len()),
                    ));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        let &span = self
            .index
            .files
            .get(&name.to_ascii_lowercase())
            .ok_or(io::ErrorKind::NotFound)?;
        Self::bank_entry(&mut self.file, span, self.iga, 0)
    }

    /// Read an uncompressed archive member without loading its prefix. Coded
    /// PACKDAT members return None so the caller can cache their decoded bytes.
    pub fn read_range(
        &mut self,
        name: &[u8],
        offset: u64,
        dst: &mut [u8],
    ) -> io::Result<Option<usize>> {
        let span = self.index.files.get(name).ok_or(io::ErrorKind::NotFound)?;
        if offset >= span.unpacked {
            return Ok(Some(0));
        }
        if !self.iga && span.flags & 0x00ff_ffff != 0 {
            return Ok(None);
        }
        Self::bank_entry(&mut self.file, *span, self.iga, offset)?
            .read(dst)
            .map(Some)
    }

    fn bank_entry(file: &mut R, span: Span, iga: bool, offset: u64) -> io::Result<Entry<'_, R>> {
        file.seek(SeekFrom::Start(span.pos + offset))?;
        if iga {
            return Ok(Entry::IgaV2 {
                inner: file.take(span.packed - offset),
                offset,
            });
        }
        if span.flags & 0x00ff_ffff != 0 {
            if span.packed > MAX_PACKDAT_DECODE || span.unpacked > MAX_PACKDAT_DECODE {
                return Err(invalid());
            }
            let mut raw = vec![0u8; span.packed as usize];
            file.read_exact(&mut raw)?;
            let decoded = decode_packdat(raw, span.flags, span.unpacked)?;
            return Ok(Entry::Decoded(Cursor::new(decoded)));
        }
        Ok(Entry::Plain(file.take(span.packed - offset)))
    }
}

/// Both native loaders invert the script stream after file I/O. This is not
/// an archive codec: callers must supply file bytes, not a directory or .tx.
pub fn normalize_script(bytes: &mut [u8]) {
    for byte in bytes {
        *byte = !*byte;
    }
}

/// A present but invalid override must not silently select a different script.
pub fn loose_script(root: &Path, name: &[u8]) -> io::Result<Option<std::fs::File>> {
    let name = std::str::from_utf8(name).map_err(|_| io::ErrorKind::InvalidData)?;
    if !name.is_ascii() || name.contains(['/', '\\', ':', '\0']) || !name.ends_with(".s") {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let relative = format!("script/{name}");
    match root.join(&relative).symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        Ok(_) => {}
    }
    let path = shinki_emu_sdk::resolve_game_file(root, &relative)
        .map_err(|_| io::ErrorKind::InvalidData)?;
    std::fs::File::open(path).map(Some)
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
        Archive::open(root, &name)
    };
    read("system")?;
    read(if iga_mode { "bgimage" } else { "bmp" })?;
    let script = read("script")?;
    let result = script.index.layout(script.iga);
    if matches!(
        result,
        Layout::PackDat { tx: 0, s: 0, .. } | Layout::IgaV2 { s: 0, .. }
    ) {
        return Err(invalid());
    }
    Ok(result)
}

/// Read-only checkpoint evidence. The PC is a saved byte offset, not the
/// next instruction after a wait. Only a decoded script can prove its boundary.
#[derive(Debug)]
pub struct SlotCheckpoint<'a> {
    pub script: &'a [u8],
    pub pc: u32,
    pub registers: Box<[i32]>,
}

/// The engine selects the native offsets and checks the outer record size.
pub fn read_checkpoint<'a>(
    file: &mut (impl Read + Seek),
    scripts: &'a Archive,
    pc_offset: u64,
    script_offset: u64,
    register_offset: u64,
    count: usize,
    name_bytes: usize,
) -> io::Result<SlotCheckpoint<'a>> {
    let mut raw = [0u8; 1024];
    file.seek(SeekFrom::Start(pc_offset))?;
    let mut word = [0; 4];
    file.read_exact(&mut word)?;
    let pc = u32::from_le_bytes(word);
    file.seek(SeekFrom::Start(script_offset))?;
    let field = raw.get_mut(..name_bytes).ok_or_else(invalid)?;
    file.read_exact(field)?;
    let script = scripts.script_name(field)?;
    let bank = raw
        .get_mut(..count.checked_mul(4).ok_or_else(invalid)?)
        .ok_or_else(invalid)?;
    file.seek(SeekFrom::Start(register_offset))?;
    file.read_exact(bank)?;
    let registers = bank
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| i32::from_le_bytes(*word))
        .collect();
    Ok(SlotCheckpoint {
        script,
        pc,
        registers,
    })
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
            pack(&b[..], 65).unwrap().layout(false),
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
        assert_eq!(
            iga(&b[..], 23).unwrap().layout(true),
            Layout::IgaV2 {
                entries: 1,
                s: 0,
                has_start: false
            }
        );
    }
    #[test]
    fn iga_v2_streaming_xor_crosses_1024_and_chunk_boundaries() {
        let root = std::env::temp_dir().join(format!("ig-iga-xor-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let plain: Vec<u8> = (0..1300u32).map(|i| ((i * 37) & 0xff) as u8).collect();
        let encoded: Vec<u8> = plain
            .iter()
            .enumerate()
            .map(|(i, &b)| b ^ (i as u8).wrapping_add(2))
            .collect();
        let mut iga = vec![0u8; 16];
        iga[..4].copy_from_slice(b"IGA0");
        iga[8] = 2;
        iga[12] = 2;
        // dir: name=0 (1), off=0 (1), size=1300 = (10<<7)|20 -> [20, 41]
        iga.extend([9, 1, 1, 20, 41]);
        // names: 1 byte ("a")
        iga.extend([3, b'a' * 2 + 1]);
        iga.extend(&encoded);
        std::fs::write(root.join("test.iga"), &iga).unwrap();
        let mut archive = Archive::open(&root, "test.iga").unwrap();
        let mut entry = archive.entry(b"a").unwrap();
        assert_eq!(entry.limit(), plain.len() as u64);
        let mut out = Vec::new();
        let mut chunk = [0u8; 73];
        loop {
            let n = entry.read(&mut chunk).unwrap();
            if n == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..n]);
        }
        assert_eq!(entry.limit(), 0);
        assert_eq!(out, plain);
        drop(archive);
        std::fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn packdat_0x10000_rolling_xor_and_bwt_and_lzss_roundtrip() {
        let root = std::env::temp_dir().join(format!("ig-pack-codec-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        // Rolling XOR 0x10000 roundtrip (including trailing odd bytes < 4).
        let plain = b"BM\x36\x00\x00\x00Hello PACKDAT 0x10000!".to_vec();
        let mut enc = plain.clone();
        let count = (enc.len() >> 2) as u32;
        let mut key = count ^ count.wrapping_shl((count & 7) + 8);
        for chunk in enc.as_chunks_mut::<4>().0 {
            let plain_word = u32::from_le_bytes(*chunk);
            let enc_word = plain_word ^ key;
            *chunk = enc_word.to_le_bytes();
            key = key.rotate_left(plain_word % 24);
        }
        let mut pack = vec![0u8; 64];
        pack[..8].copy_from_slice(b"PACKDAT.");
        pack[8] = 1;
        pack[12] = 1;
        pack[16..21].copy_from_slice(b"a.bmp");
        pack[48..52].copy_from_slice(&64u32.to_le_bytes());
        pack[52..56].copy_from_slice(&0x3001_0000u32.to_le_bytes());
        pack[56..60].copy_from_slice(&(plain.len() as u32).to_le_bytes());
        pack[60..64].copy_from_slice(&(enc.len() as u32).to_le_bytes());
        pack.extend(&enc);
        std::fs::write(root.join("test.dat"), &pack).unwrap();
        let mut archive = Archive::open(&root, "test.dat").unwrap();
        let mut entry = archive.entry(b"a.bmp").unwrap();
        assert_eq!(entry.limit(), plain.len() as u64);
        let mut out = Vec::new();
        entry.read_to_end(&mut out).unwrap();
        assert_eq!(out, plain);
        assert_eq!(entry.limit(), 0);
        // LZSS 0x200 direct test: literal 'A', 'B', 'C', then match at ring 4078 len 3 -> "ABCABC".
        let mut lzss = Vec::new();
        lzss.extend_from_slice(&6u32.to_be_bytes());
        lzss.push(0b0000_0111); // 3 literals, then 1 match
        lzss.extend_from_slice(b"ABC");
        // offset 4078 = 0xFEE -> lo = 0xEE, hi = 0xF0 | (3 - 3) = 0xF0
        lzss.extend_from_slice(&[0xee, 0xf0]);
        assert_eq!(decode_packdat(lzss, 0x200, 6).unwrap(), b"ABCABC");
        // BWT 0x100 inverse test for "BANANA" -> BWT("BANANA") = ("ANNB$A" without $, standard cyclic: "NNBAAA", primary=3).
        let mut bwt = b"NNBAAA".to_vec();
        bwt.extend_from_slice(&3u32.to_be_bytes());
        assert_eq!(decode_packdat(bwt, 0x100, 6).unwrap(), b"BANANA");
        // Reject unknown flag bits.
        assert!(decode_packdat(vec![0; 4], 0x400, 4).is_err());
        drop(archive);
        std::fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn iga_name_cannot_consume_payload() {
        for byte in [0, 1, 254] {
            let mut b = v2();
            b[21] = byte;
            assert!(iga(&b[..], 23).is_err());
        }
    }
    #[test]
    fn iga_two_names() {
        let mut b = v2();
        b.truncate(16);
        b.extend([13, 1, 1, 3, 15, 3, 3, 21]);
        b.extend(b"START.Sa.s".iter().map(|v| v * 2 + 1));
        b.extend([0, 0]);
        assert_eq!(
            iga(&b[..], b.len() as u64).unwrap().layout(true),
            Layout::IgaV2 {
                entries: 2,
                s: 2,
                has_start: true
            }
        );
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
    fn rejects_aliases_and_overlapping_payloads() {
        for (names, offset) in [(b"A.sa.s", 3), (b"a.sb.s", 1), (b"../b.s", 3)] {
            let mut b = v2();
            b.truncate(16);
            b.extend([13, 1, 1, 3, 7, offset, 3, 13]);
            b.extend(names.iter().map(|v| v * 2 + 1));
            b.extend([0, 0]);
            assert!(iga(&b[..], b.len() as u64).is_err());
        }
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
            (
                "FLOWERS 春篇",
                Layout::IgaV2 {
                    entries: 89,
                    s: 89,
                    has_start: true,
                },
            ),
        ] {
            assert_eq!(inspect(&root.join(game)).unwrap(), expected);
            let name = if matches!(expected, Layout::IgaV2 { .. }) {
                "script.iga"
            } else {
                "script.dat"
            };
            let mut archive = Archive::open(&root.join(game), name).unwrap();
            let mut entry = archive.entry(b"START.S").unwrap();
            let size = entry.limit();
            assert_eq!(io::copy(&mut entry, &mut io::sink()).unwrap(), size);
        }
    }
}
