//! Script.dll 1000E520, 1000EE90, 1000E790 and 1000E8F0.
#[derive(Debug, Default)]
pub struct Opening {
    phase: u8,
    elapsed: u32,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Frame {
    pub previous: Option<&'static str>,
    pub image: &'static str,
    pub alpha: u8,
}

impl Opening {
    pub fn frame(&self) -> Option<Frame> {
        let images = [
            "system/logo1.bmp",
            "system/logo2.bmp",
            "system/caution01.bmp",
        ];
        if self.phase > 6 {
            return None;
        }
        if self.phase == 6 {
            return Some(Frame {
                previous: None,
                image: images[2],
                alpha: 255 - (255 * self.elapsed / 2000) as u8,
            });
        }
        let index = usize::from(self.phase / 2);
        Some(Frame {
            previous: if self.phase.is_multiple_of(2) && index > 0 {
                Some(images[index - 1])
            } else {
                None
            },
            image: images[index],
            alpha: if !self.phase.is_multiple_of(2) {
                255
            } else {
                (255 * self.elapsed / 3000) as u8
            },
        })
    }
    pub fn advance(&mut self, ms: u32, pressed: bool, transitions_off: bool) {
        if self.phase > 6 {
            return;
        }
        self.elapsed = self.elapsed.saturating_add(ms);
        let blackout = self.phase == 6;
        // An input can finish one phase only. The final black layer ignores
        // the transition preference, but accepts a fresh button press.
        if pressed
            || (!blackout && transitions_off)
            || self.elapsed >= if blackout { 2000 } else { 3000 }
        {
            self.phase += 1;
            self.elapsed = 0;
        }
    }
}

#[test]
fn opening_consumes_one_press_per_phase_and_holds_the_previous_layer() {
    let mut opening = Opening::default();
    opening.advance(1500, false, false);
    assert_eq!(opening.frame().unwrap().alpha, 127);
    opening.advance(0, true, false);
    assert_eq!(opening.frame().unwrap().alpha, 255);
    opening.advance(3000, false, false);
    let second = opening.frame().unwrap();
    assert_eq!(second.previous, Some("system/logo1.bmp"));
    assert_eq!(second.image, "system/logo2.bmp");
    for _ in 0..4 {
        opening.advance(1, false, true);
    }
    opening.advance(1000, false, true);
    assert_eq!(
        opening.frame(),
        Some(Frame {
            previous: None,
            image: "system/caution01.bmp",
            alpha: 128
        })
    );
    opening.advance(1000, false, true);
    assert_eq!(opening.frame(), None);
}
