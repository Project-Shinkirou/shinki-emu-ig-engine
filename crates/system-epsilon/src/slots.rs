//! E2 424D20 (load) and 431A30 (save). File numbers are zero based;
//! only file 00 is CLIP DATA, not the first entry of every page.
use crate::{
    Revision,
    save::{Config, Slot},
};

pub const PAGE_SIZE: usize = 10;
pub const PAGES: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Card(usize),
    Page(usize),
    Exit,
    Ok,
    Cancel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    page: usize,
    hover: Option<Target>,
    dialog: Option<usize>,
    confirmed: Option<u32>,
}

pub fn origin(card: usize) -> (i32, i32) {
    (16 + 391 * (card / 5) as i32, 83 + 103 * (card % 5) as i32)
}

/// 4478C0 returns the first matching button; the normal window's second
/// button overlaps the left edge of button three.
pub fn clip_save_at(full: bool, x: f32, y: f32) -> Option<bool> {
    let (left, mid, right, top, bottom) = if full {
        (544., 600., 659., 514., 552.)
    } else {
        (591., 639., 694., 447., 470.)
    };
    if !(top..bottom).contains(&y) {
        return None;
    }
    if (left..mid).contains(&x) {
        return Some(true);
    }
    if ((if full { 601. } else { 644. })..right).contains(&x) {
        return Some(false);
    }
    None
}

impl Selection {
    pub fn clip() -> Self {
        Self {
            dialog: Some(0),
            ..Self::default()
        }
    }
    pub fn restore_page(config: &Config, saving: bool) -> std::io::Result<Self> {
        if config.revision() != Revision::E2 {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let page = usize::from(config.as_bytes()[if saving { 0x24 } else { 0x25 }]);
        if page >= PAGES {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        Ok(Self {
            page,
            ..Self::default()
        })
    }
    pub fn remember_page(&self, config: &mut Config, saving: bool) -> std::io::Result<()> {
        if config.revision() != Revision::E2 {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        config.raw_mut()[if saving { 0x24 } else { 0x25 }] = self.page as u8;
        Ok(())
    }
    pub fn page(&self) -> usize {
        self.page
    }
    pub fn hover(&self) -> Option<Target> {
        self.hover
    }
    pub fn dialog(&self) -> Option<usize> {
        self.dialog
    }
    pub fn id(&self, card: usize) -> u32 {
        (self.page * PAGE_SIZE + card) as u32
    }
    pub fn take_slot(&mut self) -> Option<u32> {
        self.confirmed.take()
    }

    // SetRect at 424BD0 / 4318B5; PtInRect excludes right and bottom.
    pub fn point(&mut self, x: f32, y: f32) {
        let hit = |l: i32, t: i32, w, h| {
            (l as f32..(l + w) as f32).contains(&x) && (t as f32..(t + h) as f32).contains(&y)
        };
        self.hover = if self.dialog.is_some() {
            if hit(303, 356, 79, 28) {
                Some(Target::Ok)
            } else if hit(418, 356, 79, 28) {
                Some(Target::Cancel)
            } else {
                None
            }
        } else if hit(730, 60, 50, 22) {
            Some(Target::Exit)
        } else if let Some(i) = (0..PAGES).find(|&i| hit(576 + 24 * i as i32, 34, 20, 20)) {
            Some(Target::Page(i))
        } else {
            (0..PAGE_SIZE)
                .find(|&i| {
                    let (l, t) = origin(i);
                    hit(l, t, 376, 93)
                })
                .map(Target::Card)
        };
    }

    pub fn navigate(&mut self, horizontal: bool, backwards: bool) {
        self.hover = Some(if self.dialog.is_some() {
            if backwards {
                Target::Ok
            } else {
                Target::Cancel
            }
        } else {
            let card = match self.hover {
                Some(Target::Card(i)) if horizontal => (i + 5) % PAGE_SIZE,
                Some(Target::Card(i)) => (i + if backwards { 9 } else { 1 }) % PAGE_SIZE,
                _ if backwards => 0,
                _ if horizontal => 9,
                _ => 4,
            };
            Target::Card(card)
        });
    }

    /// Returns true only for leaving the browser, never for closing a dialog.
    pub fn cancel(&mut self) -> bool {
        self.hover = self.dialog.take().map(Target::Card);
        self.hover.is_none()
    }

    pub fn activate(&mut self, enabled: impl FnOnce(usize) -> bool) -> bool {
        match self.hover {
            Some(Target::Page(page)) => self.page = page,
            Some(Target::Card(i)) if enabled(i) => {
                self.dialog = Some(i);
                self.hover = None;
            }
            Some(Target::Exit | Target::Cancel) => return self.cancel(),
            Some(Target::Ok) => {
                self.confirmed = self.dialog.take().map(|i| self.id(i));
                self.hover = None;
            }
            _ => {}
        }
        false
    }
}

pub fn thumbnail(slot: &Slot) -> Option<Vec<u8>> {
    (slot.revision() == Revision::E2).then(|| reduce::<true>(slot.image()))
}

pub fn current_thumbnail(image: &[u8]) -> Option<Vec<u8>> {
    (image.len() == 800 * 600 * 4).then(|| reduce::<false>(image))
}

// 43721E copies the DIB unchanged, then averages eight adjacent BGR pixels
// on one scanline. 437328 resets both row pointers before incrementing y:
// row zero is written twice and the last row remains cleared.
fn reduce<const BGRA: bool>(image: &[u8]) -> Vec<u8> {
    let mut rgba = vec![0; 100 * 75 * 4];
    for (src, dst) in image
        .as_chunks::<{ 800 * 4 }>()
        .0
        .iter()
        .step_by(8)
        .take(74)
        .zip(rgba.as_chunks_mut::<{ 100 * 4 }>().0.iter_mut())
    {
        for (pixels, pixel) in src
            .as_chunks::<32>()
            .0
            .iter()
            .zip(dst.as_chunks_mut::<4>().0.iter_mut())
        {
            let mut sum = [0u16; 3];
            for p in pixels.as_chunks::<4>().0 {
                sum[0] += u16::from(p[if BGRA { 2 } else { 0 }]);
                sum[1] += u16::from(p[1]);
                sum[2] += u16::from(p[if BGRA { 0 } else { 2 }]);
            }
            pixel[..3].copy_from_slice(&sum.map(|v| (v >> 3) as u8));
            pixel[3] = 255;
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_and_load_remember_separate_pages() {
        let mut config = Config::initial(Revision::E2);
        for (saving, x) in [(true, 676.), (false, 700.)] {
            let mut selection = Selection::restore_page(&config, saving).unwrap();
            selection.point(x, 40.);
            selection.activate(|_| false);
            selection.remember_page(&mut config, saving).unwrap();
        }
        assert_eq!(Selection::restore_page(&config, true).unwrap().id(9), 49);
        assert_eq!(Selection::restore_page(&config, false).unwrap().id(9), 59);
        config.raw_mut()[0x25] = 6;
        assert!(Selection::restore_page(&config, false).is_err());
        assert_eq!(Selection::restore_page(&config, true).unwrap().page(), 4);
        assert!(Selection::restore_page(&Config::initial(Revision::E1), true).is_err());
    }

    #[test]
    fn last_page_is_column_major_and_dialog_is_modal() {
        let mut s = Selection::default();
        s.point(710., 40.);
        s.activate(|_| false);
        s.point(407., 495.);
        s.activate(|_| true);
        assert_eq!(s.dialog(), Some(9));
        s.point(580., 40.);
        s.activate(|_| true);
        assert_eq!(s.take_slot(), None);
        s.point(303., 356.);
        s.activate(|_| false);
        assert_eq!(s.take_slot(), Some(59));
        assert_eq!(s.take_slot(), None);
    }

    #[test]
    fn missing_load_is_inert_and_cancel_unwinds_one_level() {
        let mut s = Selection::default();
        s.point(392., 83.);
        assert_eq!(s.hover(), None);
        s.point(16., 83.);
        s.activate(|_| false);
        assert_eq!(s.dialog(), None);
        s.activate(|_| true);
        assert_eq!(s.dialog(), Some(0));
        assert!(!s.cancel());
        assert_eq!(s.take_slot(), None);
        assert!(s.cancel());
    }

    #[test]
    fn thumbnail_uses_top_down_bgr_and_horizontal_truncation() {
        let mut image = vec![0; 800 * 600 * 4];
        image[..4].copy_from_slice(&[255, 16, 8, 0]);
        image[8 * 3200 + 32] = 80;
        let out = reduce::<true>(&image);
        assert_eq!(out[..4], [1, 2, 31, 255]);
        assert_eq!(out[404..408], [0, 0, 10, 255]);
    }
}

#[test]
fn clip_hits_exclude_overlap_and_confirmation_requires_a_second_action() {
    assert_eq!(clip_save_at(false, 590., 450.), None);
    assert_eq!(clip_save_at(false, 591., 450.), Some(true));
    assert_eq!(clip_save_at(false, 640., 450.), None);
    assert_eq!(clip_save_at(false, 644., 450.), Some(false));
    assert_eq!(clip_save_at(true, 544., 514.), Some(true));
    assert_eq!(clip_save_at(true, 601., 551.), Some(false));
    assert_eq!(clip_save_at(true, 601., 552.), None);
    let mut s = Selection::clip();
    s.activate(|_| true);
    assert_eq!(s.take_slot(), None);
    s.point(303., 356.);
    s.activate(|_| true);
    assert_eq!(s.take_slot(), Some(0));
    let mut s = Selection::clip();
    s.point(418., 356.);
    s.activate(|_| true);
    assert_eq!(s.take_slot(), None);
    assert_eq!(s.dialog(), None);
}
