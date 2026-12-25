//! 45FB20 reveals at most one additional segment per display tick.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    pub count: u8,
    pub enlarged: bool,
    pub alpha: u8,
}

#[derive(Default)]
pub struct Cursor {
    frame: Frame,
    last: u64,
    fade: Option<u64>,
}
impl Cursor {
    pub fn tick(&mut self, ms: u64) -> Frame {
        if let Some(start) = self.fade {
            let dt = ms.saturating_sub(start);
            if dt >= 1000 {
                *self = Self {
                    last: ms,
                    ..Self::default()
                };
            } else {
                self.frame.alpha = 255 - (255 * dt / 1000) as u8;
            }
        } else {
            self.frame.enlarged = false;
            if self.frame.count < 8 && ms.saturating_sub(self.last) > 80 {
                self.frame.count += 1;
                self.frame.enlarged = true;
                self.frame.alpha = 254;
                self.last = ms;
            } else if self.frame.count == 8 {
                self.fade = Some(ms);
            }
        }
        self.frame
    }
}

#[test]
fn wait_cursor_only_adds_one_segment_per_tick() {
    let mut cursor = Cursor::default();
    assert_eq!(cursor.tick(80).count, 0);
    assert!(cursor.tick(81).enlarged);
    assert!(!cursor.tick(82).enlarged);
    for i in 2..=8 {
        assert_eq!(cursor.tick(i * 1000).count, i as u8);
    }
    assert!(!cursor.tick(8010).enlarged);
    assert_eq!(cursor.tick(8510).alpha, 128);
    assert_eq!(cursor.tick(9010).count, 0);
    assert_eq!(cursor.tick(9091).count, 1);
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum E1Frame {
    #[default]
    Hidden,
    Page(u8),
    Segments([u16; 8]),
}

#[derive(Default)]
pub struct E1Cursor {
    count: u8,
    last: u64,
    fade: Option<u64>,
    ages: [u16; 8],
}

impl E1Cursor {
    // 490DE0 advances at most one cell after 80 ms. The brightness ramp
    // advances per draw, independently of the cell clock.
    pub fn tick(&mut self, ms: u64, page: bool) -> E1Frame {
        if let Some(start) = self.fade {
            let dt = ms.saturating_sub(start);
            if dt >= 1000 {
                *self = Self {
                    last: ms,
                    ..Default::default()
                };
                return E1Frame::Hidden;
            }
            return E1Frame::Segments([255 - (255 * dt / 1000) as u16; 8]);
        }
        if ms.saturating_sub(self.last) > 80 {
            self.last = ms;
            self.count = if page {
                (self.count + 1) % 5
            } else {
                (self.count + 1).min(8)
            };
        }
        if page {
            return E1Frame::Page(self.count);
        }
        if self.count == 0 {
            return E1Frame::Hidden;
        }
        let mut levels = [0; 8];
        for (gain, age) in levels
            .iter_mut()
            .zip(&mut self.ages)
            .take(self.count.into())
        {
            *gain = 508 - *age;
            *age = (*age + 64).min(254);
        }
        if self.ages[7] == 254 {
            self.fade = Some(ms);
        }
        E1Frame::Segments(levels)
    }
}

#[test]
fn e1_cursor_samples_brightness_per_draw_and_cycles_page_cells() {
    let mut c = E1Cursor::default();
    assert_eq!(c.tick(80, false), E1Frame::Hidden);
    assert_eq!(
        c.tick(81, false),
        E1Frame::Segments([508, 0, 0, 0, 0, 0, 0, 0])
    );
    assert_eq!(
        c.tick(83, false),
        E1Frame::Segments([444, 0, 0, 0, 0, 0, 0, 0])
    );
    for i in 2..=8 {
        c.tick(i * 100, false);
    }
    for ms in 801..=803 {
        c.tick(ms, false);
    }
    assert_eq!(c.tick(1303, false), E1Frame::Segments([128; 8]));
    assert_eq!(c.tick(1803, false), E1Frame::Hidden);
    let mut page = E1Cursor::default();
    for i in 0..=5 {
        assert_eq!(page.tick(i * 1000, true), E1Frame::Page((i % 5) as u8));
    }
}
