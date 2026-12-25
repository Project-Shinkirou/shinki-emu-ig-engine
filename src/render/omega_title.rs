use super::*;
use system_omega::{
    control::State,
    title::{Menu, Page, Target},
};

struct Screen<'a> {
    renderer: &'a mut Renderer,
    commands: Vec<SceneCommand>,
}
impl Screen<'_> {
    fn image(&mut self, id: &str, x: i32, y: i32, alpha: u8) -> Result<(), String> {
        if alpha == 0 {
            return Ok(());
        }
        let frame = self.renderer.omega_sheet(id)?;
        let destination = RectI::new(x, y, frame.width, frame.height);
        self.commands.push(SceneCommand::UploadTexture {
            resource_id: id.into(),
            frame,
        });
        self.commands.push(SceneCommand::Sprite {
            id: format!("image-{}", self.commands.len()),
            texture_id: id.into(),
            source: None,
            destination,
            opacity: f32::from(alpha) / 255.,
            blend: BlendMode::Alpha,
        });
        Ok(())
    }
    fn upload(&mut self, id: &str) -> Result<(), String> {
        self.commands.push(SceneCommand::UploadTexture {
            resource_id: id.into(),
            frame: self.renderer.omega_sheet(id)?,
        });
        Ok(())
    }
    fn part(&mut self, id: &str, src: [i32; 2], dest: [i32; 2], size: [u32; 2]) {
        sprite(
            &mut self.commands,
            id,
            RectI::new(src[0], src[1], size[0], size[1]),
            dest[0],
            dest[1],
        );
    }
    fn title(&mut self, m: Menu, unlocked: bool, ms: u32) -> Result<(), String> {
        let ramp = |time: u32, len: u32| (255 * time.min(len) / len) as u8;
        self.image(
            if unlocked {
                "system/title_base2.png"
            } else {
                "system/title_base.png"
            },
            0,
            0,
            ramp(ms, 3000),
        )?;
        let t = ms.saturating_sub(3000);
        let slide = if unlocked {
            self.image("system/title_logo2.png", 0, 0, ramp(t, 2000))?;
            t.saturating_sub(2000)
        } else {
            // 1002C510 starts the next layer once the previous reaches 180/255.
            for (id, x, y, order) in [
                ("system/flower02.png", 520, 75, 1),
                ("system/flower03.png", 316, 80, 2),
                ("system/flower01.png", 370, 240, 0),
                ("system/title_logo.png", 234, 240, 3),
            ] {
                self.image(id, x, y, ramp(t.saturating_sub(order * 1271), 1800))?;
            }
            t.saturating_sub(5613)
        };
        if m.hidden || slide == 0 {
            return Ok(());
        }
        let angle = (90 * slide.min(1200) / 1200) as f64;
        let left = 1280 - ((angle.to_radians().sin() * 9. + 1.).log10() * 200.) as i32;
        let [menu, hover, pulse, black] = m.confirmation.unwrap_or_default().layers();
        self.image("system/title_sheet.png", left, 0, menu)?;
        let sheet = "system/title_parts.png";
        self.upload(sheet)?;
        for i in 0..5 {
            let dest = [left + 12, 148 + 102 * i];
            let selected = m.hover == Some(Target::Item(i as usize));
            for (col, alpha) in [(0, menu), (166, hover), (332, pulse)] {
                if alpha == 0 || col != 0 && !selected {
                    continue;
                }
                let row = if col == 0 && i == 3 && unlocked {
                    270
                } else {
                    i * 54
                };
                self.commands.push(SceneCommand::Sprite {
                    id: format!("title-{i}-{col}"),
                    texture_id: sheet.into(),
                    source: Some(RectI::new(col, row, 166, 54)),
                    destination: RectI::new(dest[0], dest[1], 166, 54),
                    opacity: f32::from(alpha) / 255.,
                    blend: BlendMode::Alpha,
                });
            }
        }
        if black != 0 {
            self.commands.push(SceneCommand::UploadTexture {
                resource_id: "title-black".into(),
                frame: TextureFrame::from_vec(1, 1, vec![0, 0, 0, 255])
                    .map_err(|e| e.to_string())?,
            });
            self.commands.push(SceneCommand::Sprite {
                id: "blackout".into(),
                texture_id: "title-black".into(),
                source: None,
                destination: RectI::new(0, 0, 1280, 720),
                opacity: f32::from(black) / 255.,
                blend: BlendMode::Alpha,
            });
        }
        Ok(())
    }
    fn extras(&mut self, m: Menu, state: &State) -> Result<(), String> {
        let (base, sheet, back_x, back_y) = match m.page {
            Page::Extras => ("system/view_menu_base.png", "system/view_menu_p.png", 0, 0),
            Page::Cg => ("system/view_cg.png", "system/cg_p.png", 0, 162),
            Page::Voice => ("system/view_voice.png", "system/view_voice_p.png", 0, 280),
            Page::Music => ("system/view_music.png", "system/view_music_p.png", 0, 300),
            Page::Comic => (
                "system/view_yonkoma.png",
                "system/view_yonkoma_p.png",
                104,
                160,
            ),
            Page::Endings => ("system/view_ending.png", "system/view_ending_p.png", 0, 200),
            Page::Title => unreachable!(),
        };
        self.image(base, 0, 0, 255)?;
        self.upload(sheet)?;
        let item = if let Some(Target::Item(i)) = m.hover {
            Some(i as i32)
        } else {
            None
        };
        match m.page {
            Page::Extras => {
                if let Some(i) = item {
                    self.part(sheet, [218 * i, 0], [69 + 231 * i, 239], [218, 138]);
                }
            }
            Page::Cg => {
                let muted = format!("system/cg_thu_{:02}m.png", m.cg_page + 1);
                let color = format!("system/cg_thu_{:02}c.png", m.cg_page + 1);
                self.upload(&muted)?;
                self.upload(&color)?;
                for i in 0..if m.cg_page == 4 { 5 } else { 10 } {
                    let (x, y) = (78 + 231 * (i % 5), 158 + 180 * (i / 5));
                    self.part(sheet, [0, 0], [x - 8, y - 8], [216, 136]);
                    if state.cg_unlocked(m.cg_page * 10 + i as usize) {
                        self.part(
                            if item == Some(i) { &color } else { &muted },
                            [200 * (i % 5), 120 * (i / 5)],
                            [x, y],
                            [200, 120],
                        );
                    }
                }
                for i in 0..5 {
                    if m.cg_page == i || m.hover == Some(Target::Page(i)) {
                        let x = i as i32 * 25;
                        self.part(sheet, [x, 140], [1110 + x, 599], [20, 20]);
                    }
                }
            }
            Page::Music => {
                for i in 0..19 {
                    if item == Some(i) || m.music == Some(i as usize) {
                        self.part(
                            sheet,
                            [248 * (i % 4), 61 * (i / 4)],
                            [145 + 248 * (i % 4), 132 + 61 * (i / 4)],
                            [246, 48],
                        );
                    }
                }
                for (i, target) in [Target::Previous, Target::Play, Target::Next]
                    .into_iter()
                    .enumerate()
                {
                    let sx = if i == 1 && m.playing {
                        288
                    } else {
                        i as i32 * 96
                    };
                    self.part(
                        sheet,
                        [sx, if m.hover == Some(target) { 412 } else { 376 }],
                        [483 + i as i32 * 110, 470],
                        [95, 35],
                    );
                }
            }
            Page::Voice => {
                if let Some(i) = item {
                    self.part(
                        sheet,
                        [218 * (i % 4), 138 * (i / 4)],
                        [185 + 231 * (i % 4), 149 + 180 * (i / 4)],
                        [218, 138],
                    );
                }
            }
            Page::Comic => {
                if let Some(i) = item {
                    self.part(sheet, [0, 55 * i], [43, 229 + 55 * i], [244, 48]);
                }
                if let Some(comic) = m.comic {
                    let file = format!("system/view_yonkoma{:02}.png", comic + 1);
                    self.upload(&file)?;
                    self.part(&file, [0, 360 * m.panel as i32], [320, 124], [640, 360]);
                    for (i, target) in [Target::Previous, Target::Next].into_iter().enumerate() {
                        if m.hover == Some(target) {
                            self.part(
                                sheet,
                                [52 * i as i32, 160],
                                [546 + 138 * i as i32, 88],
                                [52, 26],
                            );
                        }
                    }
                }
            }
            Page::Endings => {
                for i in 0..7 {
                    if state.unlocked(i + 1) {
                        let i = i32::from(i);
                        self.part(
                            sheet,
                            [244 * (i / 4), 48 * (i % 4)],
                            [365 + 306 * (i / 4), 208 + 61 * (i % 4)],
                            [244, 48],
                        );
                    }
                }
            }
            Page::Title => unreachable!(),
        }
        if m.hover == Some(Target::Back) {
            self.part(sheet, [back_x, back_y], [1041, 650], [117, 35]);
        }
        if m.hover == Some(Target::Home) {
            self.part(
                sheet,
                [
                    if m.page == Page::Extras {
                        1220
                    } else {
                        back_x + 120
                    },
                    back_y,
                ],
                [1194, 650],
                [37, 35],
            );
        }
        Ok(())
    }
}
impl Renderer {
    pub(crate) fn omega_title(
        &mut self,
        menu: Menu,
        state: &State,
        ms: u32,
    ) -> Result<Arc<Vec<u8>>, String> {
        let mut screen = Screen {
            renderer: self,
            commands: vec![SceneCommand::clear([0, 0, 0, 255])],
        };
        if menu.page == Page::Title {
            screen.title(menu, state.unlocked(1), ms)?;
        } else {
            screen.extras(menu, state)?;
        }
        screen.renderer.capture(screen.commands)
    }
    pub(crate) fn omega_cg(
        &mut self,
        folder: &str,
        name: &[u8],
        viewport: &mut system_omega::title::Viewport,
    ) -> Result<Arc<Vec<u8>>, String> {
        let id = Self::image_id(folder, name, encoding_rs::SHIFT_JIS)?;
        let frame = self.omega_sheet(&id)?;
        viewport.resize(frame.width, frame.height);
        let [x, y] = viewport.origin();
        let source = RectI::new(
            (-x).max(0),
            (-y).max(0),
            frame.width.min(1280),
            frame.height.min(720),
        );
        let mut commands = vec![
            SceneCommand::clear([0, 0, 0, 255]),
            SceneCommand::UploadTexture {
                resource_id: id.clone(),
                frame,
            },
        ];
        sprite(&mut commands, &id, source, x.max(0), y.max(0));
        self.capture(commands)
    }
}

#[test]
fn cg_crop_starts_at_the_edge_and_moves_without_scaling() {
    let mut renderer = Renderer::new(Path::new("."), Dialect::O1).unwrap();
    let mut pixels = vec![255; 1300 * 4];
    for (i, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        pixel[0] = i as u8;
    }
    renderer
        .textures
        .insert(
            "bgimage/test.bmp".into(),
            TextureFrame::from_vec(1300, 1, pixels).unwrap(),
        )
        .unwrap();
    let mut view = system_omega::title::Viewport::default();
    let index = 359 * 1280 * 4;
    for offset in [0, 12, 20] {
        let frame = renderer
            .omega_cg("bgimage", b"test.bmp", &mut view)
            .unwrap();
        assert_eq!(frame[index], offset);
        assert_eq!(frame[index + 4], offset + 1);
        assert_eq!(frame[index - 4], 0);
        view.wheel(-1.);
    }
}
