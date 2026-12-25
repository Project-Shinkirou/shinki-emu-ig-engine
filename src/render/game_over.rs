use super::*;

// E2 467A80: snapshot -> composited card -> hold -> black -> state 2.
pub(crate) struct GameOver {
    previous: TextureFrame,
    card: TextureFrame,
    phase: usize,
    elapsed: u32,
}

impl GameOver {
    pub(crate) fn new(root: &Path, renderer: &Renderer) -> Result<Self, String> {
        let mut archive = Archive::open_images(root, "system.dat").map_err(|e| e.to_string())?;
        let mut card = archive
            .entry(b"g_o_base.bmp")
            .and_then(|input| surface(input, WIDTH, HEIGHT, false))
            .map_err(|e| e.to_string())?;
        let font = archive
            .entry(b"g_o_font.bmp")
            .and_then(|input| surface(input, 72, 26, false))
            .map_err(|e| e.to_string())?;
        blit(
            card.rgba8.make_mut_for_update(),
            WIDTH,
            [688, 538],
            &font,
            rect(&font),
            true,
        );
        Ok(Self {
            previous: renderer.planes.front.clone(),
            card,
            phase: 0,
            elapsed: 0,
        })
    }

    pub(crate) fn tick(&mut self, delta: u32, advance: bool) -> (Option<Arc<Vec<u8>>>, bool) {
        let Some(&duration) = [2500, 3000, 3000].get(self.phase) else {
            return (None, true);
        };
        self.elapsed = self.elapsed.saturating_add(delta);
        let phase = self.phase;
        let end = advance || self.elapsed >= duration;
        let alpha = if end {
            255
        } else {
            (self.elapsed * 255 / duration) as u8
        };
        if end {
            self.elapsed = 0;
            self.phase += 1;
        }
        if phase == 1 {
            return (None, false);
        }
        let mut frame = if phase == 0 {
            &self.previous
        } else {
            &self.card
        }
        .rgba8
        .as_slice()
        .to_vec();
        for (pixel, target) in frame
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(self.card.rgba8.as_slice().as_chunks::<4>().0)
        {
            let next = if phase == 0 { target } else { &BLACK };
            if end {
                pixel.copy_from_slice(next);
            } else {
                transitions::mix(pixel, next, alpha);
            }
        }
        (Some(Arc::new(frame)), false)
    }
}

#[test]
fn hold_does_not_fall_through_into_fade_out() {
    let mut card = GameOver {
        previous: solid(1, 1, BLACK),
        card: solid(1, 1, [255; 4]),
        phase: 0,
        elapsed: 0,
    };
    assert_eq!(card.tick(2500, false).0.unwrap().as_slice(), [255; 4]);
    assert_eq!(card.tick(5000, false), (None, false));
    assert_eq!(card.tick(0, true).0.unwrap().as_slice(), BLACK);
    assert_eq!(card.tick(0, false), (None, true));
}
