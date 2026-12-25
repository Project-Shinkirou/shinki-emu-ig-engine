//! 44D9E0 / 47D3E0 case 4: elapsed time must exceed 100 - speed.
pub struct Reveal<'a> {
    line: &'a [u8],
    visible: usize,
    clock: u64,
    revision: crate::Revision,
}
impl<'a> Reveal<'a> {
    pub fn new(revision: crate::Revision, line: &'a [u8], now: u64, speed: u8) -> Self {
        let mut r = Self {
            revision,
            line,
            visible: 0,
            clock: now,
        };
        if speed == 100 {
            r.visible = line.len();
        } else {
            r.step();
        }
        r
    }
    pub fn visible(&self) -> usize {
        self.visible
    }
    pub fn complete(&self) -> bool {
        self.visible == self.line.len()
    }
    pub fn tick(&mut self, now: u64, speed: u8, finish: bool) -> bool {
        if self.complete() {
            return false;
        }
        if finish || speed == 100 {
            self.visible = self.line.len();
        } else if now.saturating_sub(self.clock) > u64::from(100u8.saturating_sub(speed)) {
            self.step();
            self.clock = now;
        } else {
            return false;
        }
        true
    }
    fn step(&mut self) {
        while let Some(&first) = self.line.get(self.visible) {
            let rest = &self.line[self.visible..];
            if first == b'#'
                && let Some(end) = rest[1..].iter().position(|&b| b == b'#')
            {
                self.visible += end + 2;
                continue;
            }
            // A partial ruby record is not a valid display string. Do not
            // mistake a trail byte in a two-byte character for a delimiter.
            if first == b'<' {
                let mut at = 1;
                while let Some(&b) = rest.get(at) {
                    if b == b'>' {
                        self.visible += at + 1;
                        return;
                    }
                    at += if b.is_ascii() { 1 } else { 2 };
                }
                self.visible = self.line.len();
                return;
            }
            self.visible += if first.is_ascii() {
                1
            } else {
                2.min(rest.len())
            };
            if !rest.starts_with(&[0x81, 0x90]) {
                if self.revision == crate::Revision::E1
                    && self.line[self.visible..].starts_with(&[0x81, 0xe8])
                {
                    self.visible = (self.visible + 4).min(self.line.len());
                }
                break;
            }
        }
    }
}

#[test]
fn reveal_uses_strict_threshold_and_never_splits_controls() {
    let line = b"\x82\xa0\x81\x90#s20#<B<r>C";
    let mut r = Reveal::new(crate::Revision::E2, line, 10, 80);
    assert_eq!(r.visible(), 2);
    assert!(!r.tick(30, 80, false));
    assert!(r.tick(31, 80, false));
    assert_eq!(&line[r.visible()..], b"C");
    assert!(r.tick(31, 80, true));
    assert!(r.complete());
    assert!(!r.tick(32, 80, true));
    assert!(Reveal::new(crate::Revision::E2, line, 0, 100).complete());
    assert!(Reveal::new(crate::Revision::E2, b"", 0, 50).complete());
    let marked = b"\x82\xa0\x81\xe827x";
    assert_eq!(Reveal::new(crate::Revision::E1, marked, 0, 50).visible(), 6);
    assert_eq!(Reveal::new(crate::Revision::E2, marked, 0, 50).visible(), 2);
}
