use super::*;
use system_omega::save::Record;
use system_omega::slots::{Browser, Target, origin};

pub(crate) enum Card {
    Empty,
    Invalid,
    Saved {
        preview: TextureFrame,
        date: [u16; 6],
        chapter: u8,
        line: Vec<u8>,
    },
}
impl Card {
    pub(crate) fn available(&self, saving: bool) -> bool {
        match self {
            Self::Empty => saving,
            Self::Saved { .. } => true,
            Self::Invalid => false,
        }
    }
    pub(crate) fn page(dir: &Path, page: u8) -> Result<Vec<Self>, String> {
        let mut cards = Vec::with_capacity(10);
        for i in 0..10 {
            let id = page * 10 + i;
            let path = dir.join(format!("savedata{id:02}.dat"));
            match path.symlink_metadata() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    cards.push(Self::Empty);
                    continue;
                }
                Err(e) => return Err(e.to_string()),
                Ok(meta) if !meta.is_file() => {
                    cards.push(Self::Invalid);
                    continue;
                }
                _ => {}
            }
            cards.push(match Record::load_card(dir, u32::from(id)) {
                Ok((record, w, h, pixels)) if matches!(record.state(), 3 | 7) => Self::Saved {
                    preview: TextureFrame::from_vec(w, h, pixels).map_err(|e| e.to_string())?,
                    date: record.timestamp(),
                    chapter: record.chapter(),
                    line: record.line().to_vec(),
                },
                _ => Self::Invalid,
            });
        }
        Ok(cards)
    }
}

impl Renderer {
    pub(crate) fn omega_slots(
        &mut self,
        b: &Browser,
        cards: &[Card],
        marker: Option<u8>,
        encoding: &'static Encoding,
    ) -> Result<Arc<Vec<u8>>, String> {
        let base = if b.saving {
            "system/save_base.png"
        } else {
            "system/load_base.png"
        };
        let parts = "system/s_l_p.png";
        let file = "system/file.png";
        let day = "system/day.png";
        let chapter = "system/chapter.png";
        let panel = "system/s_l_panel.png";
        let mut c = vec![SceneCommand::clear(BLACK)];
        let mut chapter_rows = 0;
        for (id, w, h) in [
            (base, 1280, 720),
            (parts, 566, 243),
            (file, 72, 500),
            (day, 120, 19),
            (chapter, 290, 20),
            (panel, 520, 516),
        ] {
            let frame = self.omega_sheet(id)?;
            if frame.width < w || frame.height < h {
                return Err(format!("invalid Omega slot asset {id}"));
            }
            if id == chapter {
                chapter_rows = frame.height / 20;
            }
            c.push(SceneCommand::UploadTexture {
                resource_id: id.into(),
                frame,
            });
        }
        sprite(&mut c, base, RectI::new(0, 0, 1280, 720), 0, 0);
        let mut lines = Vec::new();
        for (i, card) in cards.iter().enumerate() {
            let i = i as u8;
            let id = b.page * 10 + i;
            let (x, y) = origin(i);
            let alpha = if b.hover == Some(Target::Card(i)) || b.dialog == Some(id) {
                1.
            } else {
                155. / 255.
            };
            let start = c.len();
            sprite(
                &mut c,
                parts,
                RectI::new(0, if id == 0 { 0 } else { 104 }, 553, 103),
                x,
                y,
            );
            sprite(
                &mut c,
                file,
                RectI::new(36 * i32::from(id / 50), 10 * i32::from(id % 50), 36, 10),
                x + 18,
                y + 1,
            );
            if let Card::Saved {
                preview,
                date,
                chapter: section,
                line,
            } = card
            {
                let key = format!("o-slot-{i}.bmp");
                c.push(SceneCommand::UploadTexture {
                    resource_id: key.clone(),
                    frame: preview.clone(),
                });
                c.push(SceneCommand::Sprite {
                    id: format!("preview-{i}"),
                    texture_id: key,
                    source: None,
                    destination: RectI::new(x + 17, y + 12, 142, 80),
                    opacity: 1.,
                    blend: BlendMode::Alpha,
                });
                if u32::from(*section) < chapter_rows {
                    sprite(
                        &mut c,
                        chapter,
                        RectI::new(0, i32::from(*section) * 20, 290, 20),
                        x + 252,
                        y + 12,
                    );
                }
                for (part, offset) in date.iter().zip([276, 321, 348, 382, 409, 436]) {
                    let mut value = *part;
                    let count = if offset == 276 { 4 } else { 2 };
                    for digit in (0..count).rev() {
                        sprite(
                            &mut c,
                            day,
                            RectI::new(10 * i32::from(value % 10), 0, 10, 19),
                            x + offset + 9 * digit,
                            y + 41,
                        );
                        value /= 10;
                    }
                }
                for (offset, sx) in [(312, 100), (339, 100), (400, 110), (427, 110)] {
                    sprite(&mut c, day, RectI::new(sx, 0, 10, 19), x + offset, y + 41);
                }
                if !blank_line(line, encoding) {
                    if self.text.is_none() {
                        self.text = Some(Text::new(false)?);
                    }
                    let mut region = self.text.as_ref().unwrap().region(
                        line,
                        encoding,
                        RectI::new(x + 210, y + 74, 330, 22),
                    )?;
                    region.request.key = format!("slot-{id}");
                    region.request.constraint.font_size = 18.;
                    region.request.constraint.line_height = 22.;
                    region.request.constraint.max_lines = Some(1);
                    region.rgba = [56, 124, 112, 255];
                    lines.push(region);
                }
            }
            for cmd in &mut c[start..] {
                if let SceneCommand::Sprite { opacity, .. } = cmd {
                    *opacity = alpha;
                }
            }
            if marker == Some(id) {
                sprite(&mut c, parts, RectI::new(554, 0, 12, 80), x, y + 12);
            }
        }
        let mut managed = 0..0;
        if let Some(text) = &mut self.text {
            if lines.is_empty() {
                let start = c.len();
                c.extend(text.scene.clear());
                managed = start..c.len();
            } else {
                let frame = text
                    .scene
                    .frame_parts(&lines, 1.)
                    .map_err(|e| e.to_string())?;
                let start = c.len();
                c.extend(frame.lifecycle);
                managed = start..c.len();
                for layout in frame.layouts {
                    c.extend(layout.commands);
                }
            }
        }
        for i in 0..10u8 {
            if b.page == i || b.hover == Some(Target::Page(i)) {
                let dx = 25 * i32::from(i);
                sprite(&mut c, parts, RectI::new(dx, 208, 20, 20), 945 + dx, 581);
            }
        }
        if b.hover == Some(Target::Exit) {
            sprite(&mut c, parts, RectI::new(260, 208, 37, 35), 1205, 649);
        }
        if b.dialog.is_some() {
            c.push(SceneCommand::Sprite {
                id: "slot-shade".into(),
                texture_id: panel.into(),
                source: Some(RectI::new(301, 421, 62, 62)),
                destination: RectI::new(0, 0, 1280, 720),
                opacity: 1.,
                blend: BlendMode::Alpha,
            });
            sprite(
                &mut c,
                panel,
                RectI::new(0, if b.saving { 0 } else { 208 }, 520, 208),
                380,
                260,
            );
            if let Some(button @ (Target::Yes | Target::No)) = b.hover {
                let no = button == Target::No;
                sprite(
                    &mut c,
                    panel,
                    RectI::new(0, if no { 468 } else { 420 }, 85, 48),
                    if no { 675 } else { 520 },
                    372,
                );
            }
        }
        self.capture_with_text(c, managed)
    }
}
