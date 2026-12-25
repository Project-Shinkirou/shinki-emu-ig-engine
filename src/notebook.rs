//! E1 state 0x39 (428DF3 → 43D1C0). Discovery order, not numeric ID,
//! determines list position. The previous state owns the stage behind the book.
use crate::render::{Text, image_asset};
use roukaku_media_core::{
    BlendMode, CpuRendererProvider, HeadlessRenderer, RectI, RenderTargetFormat,
    Renderer2DProvider, RendererCreateRequest, SceneCommand, TextureFrame,
};
use shinki_emu_sdk::runtime::{KeyCode, KeyState, PointerButton, RuntimeEvent};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use system_epsilon::control::{Notebook as Data, State};

type Frame = Arc<Vec<u8>>;
const PAGE: usize = 20;
const FADE: u32 = 300;
const TURN_X: [i32; 4] = [116, 173, 252, 310];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Hit {
    Tab(u8),
    Exit,
    Row(usize),
    Turn(usize),
    MapSwitch,
    Marker(usize),
}

#[derive(Default, Clone, Copy, PartialEq)]
struct View {
    tab: u8,
    pages: [usize; 2],
    selected: Option<usize>,
    hover: Option<Hit>,
    crimes: bool,
    reveal_ms: u32,
}

impl View {
    fn page(&self) -> usize {
        match self.tab {
            1 | 2 => self.pages[usize::from(self.tab - 1)],
            _ => 0,
        }
    }

    fn turn(&mut self, button: usize, count: usize) {
        let last = count.saturating_sub(1) / PAGE;
        let page = &mut self.pages[usize::from(self.tab - 1)];
        *page = match button {
            0 => 0,
            1 if *page == 0 => last,
            1 => *page - 1,
            2 => (*page + 1) % (last + 1),
            _ => last,
        };
    }

    fn hit(&self, x: i32, y: i32, count: usize) -> Option<Hit> {
        let inside = |a, b, w, h| (a..a + w).contains(&x) && (b..b + h).contains(&y);
        if inside(732, 33, 58, 15) {
            return Some(Hit::Exit);
        }
        for tab in 0..5 {
            if tab != self.tab && inside(5, 62 + 100 * i32::from(tab), 30, 85) {
                return Some(Hit::Tab(tab));
            }
        }
        match self.tab {
            0..=2 => {
                if (self.tab == 2 || self.tab == 1 && count > PAGE)
                    && let Some(i) = TURN_X.iter().position(|&a| inside(a, 535, 37, 37))
                {
                    return Some(Hit::Turn(i));
                }
                let first = self.page() * PAGE;
                let rows = if self.tab == 0 { 40 } else { PAGE };
                for i in 0..rows.min(count.saturating_sub(first)) {
                    let (a, b) = row_origin(i);
                    let width = if self.tab == 0 { 132 } else { 250 };
                    if inside(a, b, width, 20) && self.selected != Some(first + i) {
                        return Some(Hit::Row(first + i));
                    }
                }
            }
            3 => {
                if inside(if self.crimes { 226 } else { 154 }, 83, 69, 24) {
                    return Some(Hit::MapSwitch);
                }
                if self.crimes {
                    return CRIMES
                        .iter()
                        .position(|&(a, b)| inside(a, b, 16, 15))
                        .map(Hit::Marker);
                }
                return PLACES
                    .iter()
                    .position(|&(a, b, w)| inside(a + 2, b + 2, w - 4, 13))
                    .map(Hit::Marker);
            }
            _ => {}
        }
        None
    }
}

fn row_origin(i: usize) -> (i32, i32) {
    (94 + 170 * (i / PAGE) as i32, 106 + 21 * (i % PAGE) as i32)
}

pub(crate) struct Notebook {
    data: Data,
    pairs: [[u8; 2]; 50],
    day: u8,
    view: View,
    cursor: (i32, i32),
    canvas: Canvas,
    previous: Option<View>,
    opening: u32,
    closing: Option<u32>,
    stage: bool,
}

impl Notebook {
    pub(crate) fn new(root: &Path, state: &State) -> Result<Self, String> {
        let data = state.notebook().ok_or("notebook requires E1")?;
        if data.tab() > 4 || data.people().len() > 40 || data.order().len() > 100 {
            return Err("invalid E1 notebook table".into());
        }
        Ok(Self {
            data: data.clone(),
            pairs: std::array::from_fn(|i| state.pair(i).unwrap()),
            day: state.section(),
            view: View {
                tab: data.tab(),
                ..View::default()
            },
            cursor: (-1, -1),
            canvas: Canvas::new(root)?,
            previous: None,
            opening: 0,
            closing: None,
            stage: false,
        })
    }

    pub(crate) fn set_background(&mut self, frame: Frame) -> Result<(), String> {
        self.canvas.upload(
            "stage",
            TextureFrame::from_vec(800, 600, Arc::unwrap_or_clone(frame))
                .map_err(|e| e.to_string())?,
        );
        self.stage = true;
        self.opening = FADE;
        Ok(())
    }

    pub(crate) fn apply(&self, state: &mut State) {
        if let Some(data) = state.notebook_mut() {
            data.set_tab(self.view.tab);
            for (tag, order) in [(0x60, self.data.people()), (0x68, self.data.order())] {
                for &id in order {
                    if self.data.unread(tag, id) == Some(false) {
                        data.mark_read(tag, id);
                    }
                }
            }
        }
    }

    fn count(&self) -> usize {
        match self.view.tab {
            0 => self.data.people().len(),
            1 => self.data.order().len(),
            2 => self.data.records().count(),
            _ => 0,
        }
    }

    fn point(&mut self) {
        let hit = self.view.hit(self.cursor.0, self.cursor.1, self.count());
        if hit != self.view.hover {
            self.view.hover = hit;
            self.view.reveal_ms = 0;
        }
    }

    fn activate(&mut self, hit: Hit) {
        match hit {
            Hit::Exit => self.closing = Some(0),
            Hit::Tab(tab) => {
                self.view.tab = tab;
                self.view.selected = None;
            }
            Hit::Row(i) => {
                self.view.selected = Some(i);
                match self.view.tab {
                    0 => self.data.mark_read(0x60, self.data.people()[i]),
                    1 => self.data.mark_read(0x68, self.data.order()[i]),
                    _ => {}
                }
            }
            Hit::Turn(button) => self.view.turn(button, self.count()),
            Hit::MapSwitch => self.view.crimes = !self.view.crimes,
            Hit::Marker(_) => {}
        }
        self.point();
    }

    pub(crate) fn tick(
        &mut self,
        delta_ms: u32,
        input: &[RuntimeEvent],
    ) -> Result<(Option<Frame>, bool), String> {
        let fading = self.opening > 0 || self.closing.is_some();
        self.opening = self.opening.saturating_sub(delta_ms);
        if let Some(ms) = &mut self.closing {
            *ms = ms.saturating_add(delta_ms);
        }
        if matches!(self.view.hover, Some(Hit::Marker(_))) {
            self.view.reveal_ms = self.view.reveal_ms.saturating_add(delta_ms).min(FADE);
        }
        for event in input {
            let action = match *event {
                RuntimeEvent::PointerMove { x, y } if self.closing.is_none() => {
                    self.cursor = (x as i32, y as i32);
                    self.point();
                    continue;
                }
                RuntimeEvent::PointerButton {
                    button,
                    state: KeyState::Pressed,
                } => button,
                RuntimeEvent::Key {
                    code: KeyCode::Enter | KeyCode::NumpadEnter,
                    state: KeyState::Pressed,
                    ..
                } => PointerButton::Primary,
                RuntimeEvent::Key {
                    code: KeyCode::Escape,
                    state: KeyState::Pressed,
                    ..
                } => PointerButton::Secondary,
                _ => continue,
            };
            if self.closing.is_some() {
                if action == PointerButton::Primary {
                    return Ok((None, true));
                }
                continue;
            }
            if self.opening > 0 {
                if action == PointerButton::Primary {
                    self.opening = 0;
                }
                break;
            }
            match action {
                PointerButton::Primary => {
                    if let Some(hit) = self.view.hover {
                        self.activate(hit);
                    }
                }
                PointerButton::Secondary => self.activate(Hit::Exit),
                PointerButton::Middle => self.activate(Hit::Tab((self.view.tab + 1) % 5)),
                _ => continue,
            }
            break;
        }
        if self.closing.is_some_and(|ms| ms >= FADE || !self.stage) {
            return Ok((None, true));
        }
        if !fading && self.previous == Some(self.view) {
            return Ok((None, false));
        }
        let c = &mut self.canvas;
        let view = self.view;
        c.commands.push(SceneCommand::clear([0, 0, 0, 255]));
        if self.stage {
            c.draw("stage", [0, 0, 800, 600], (0, 0), 1.);
        }
        c.bmp(
            &format!("note_base{:02}", view.tab),
            [0, 0, 800, 600],
            (0, 0),
            1.,
        )?;
        match view.tab {
            0 => people(c, view, &self.data)?,
            1 => evidence(c, view, &self.data)?,
            2 => diary(c, view, &self.data, self.day)?,
            3 => map(c, view, &self.data)?,
            4 => graph(c, &self.data, &self.pairs)?,
            _ => unreachable!(),
        }
        match view.hover {
            Some(Hit::Tab(tab)) => c.bmp(
                "note_p",
                [30 * i32::from(tab), 0, 30, 85],
                (5, 62 + 100 * i32::from(tab)),
                1.,
            )?,
            Some(Hit::Exit) => c.bmp("note_p", [0, 85, 72, 28], (724, 26), 1.)?,
            Some(Hit::Turn(i)) => c.bmp(
                "note_p",
                [150 + 37 * i as i32, 0, 37, 37],
                (TURN_X[i], 535),
                1.,
            )?,
            _ => {}
        }
        let opacity = self.closing.unwrap_or(self.opening);
        if opacity > 0 {
            c.draw(
                "stage",
                [0, 0, 800, 600],
                (0, 0),
                opacity as f32 / FADE as f32,
            );
        }
        let frame = c
            .cpu
            .capture_frame(&c.commands)
            .map_err(|e| e.to_string())?;
        c.commands.clear();
        self.previous = Some(view);
        Ok((Some(Arc::new(frame.bytes)), false))
    }
}

struct Canvas {
    root: PathBuf,
    cpu: HeadlessRenderer,
    commands: Vec<SceneCommand>,
    sizes: std::collections::HashMap<String, (i32, i32)>,
    text: Option<Text>,
    detail: Option<(String, shinki_emu_sdk::TextSceneLayout)>,
}

impl Canvas {
    fn new(root: &Path) -> Result<Self, String> {
        let cpu = CpuRendererProvider
            .create(RendererCreateRequest {
                width: 800,
                height: 600,
                format: RenderTargetFormat::Rgba8Srgb,
                profile: "epsilon-notebook".into(),
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            root: root.into(),
            cpu,
            commands: Vec::new(),
            sizes: Default::default(),
            text: None,
            detail: None,
        })
    }

    fn upload(&mut self, id: &str, frame: TextureFrame) {
        self.commands.push(SceneCommand::UploadTexture {
            resource_id: id.into(),
            frame,
        });
    }

    fn draw(&mut self, id: &str, [sx, sy, w, h]: [i32; 4], (x, y): (i32, i32), opacity: f32) {
        self.commands.push(SceneCommand::Sprite {
            id: id.into(),
            texture_id: id.into(),
            source: Some(RectI::new(sx, sy, w as u32, h as u32)),
            destination: RectI::new(x, y, w as u32, h as u32),
            opacity,
            blend: BlendMode::Alpha,
        });
    }

    fn bmp(&mut self, id: &str, rect: [i32; 4], at: (i32, i32), alpha: f32) -> Result<(), String> {
        let (width, height) = if let Some(&size) = self.sizes.get(id) {
            size
        } else {
            let path = format!("system/{id}.bmp");
            let frame = image_asset(&self.root, &path, None).map_err(|e| format!("{path}: {e}"))?;
            let (w, h) = (frame.width, frame.height);
            self.upload(id, frame);
            let size = (w as i32, h as i32);
            self.sizes.insert(id.into(), size);
            size
        };
        let [x, y, w, h] = rect;
        if x < 0 || y < 0 || x + w > width || y + h > height {
            return Err(format!("E1 notebook: {id} sprite outside {width}x{height}"));
        }
        self.draw(id, rect, at, alpha);
        Ok(())
    }

    // 43B550: 18-pixel glyphs, 19 double-byte cells, 21-pixel baseline pitch.
    fn description(&mut self, name: String, y: i32) -> Result<(), String> {
        if self.detail.as_ref().is_none_or(|(key, _)| *key != name) {
            let bytes = crate::e1_text(&self.root, &name)?;
            let bytes = bytes.split(|b| *b == 0).next().unwrap();
            if self.text.is_none() {
                self.text = Some(Text::new(false)?);
            }
            let mut layout = self.text.as_ref().unwrap().region(
                bytes,
                encoding_rs::SHIFT_JIS,
                RectI::new(436, y, 342, 600 - y as u32),
            )?;
            layout.request.key = name.clone();
            layout.request.constraint.font_size = 18.;
            layout.request.constraint.line_height = 21.;
            layout.rgba = [0, 0, 0, 255];
            self.detail = Some((name, layout));
        }
        let layout = &self.detail.as_ref().unwrap().1;
        let frame = self
            .text
            .as_mut()
            .unwrap()
            .scene
            .frame_parts(std::slice::from_ref(layout), 1.)
            .map_err(|e| e.to_string())?;
        self.commands.extend(frame.lifecycle);
        for layer in frame.layouts {
            self.commands.extend(layer.commands);
        }
        Ok(())
    }

    fn number(&mut self, i: usize, selected: bool, unread: bool) -> Result<(), String> {
        let (x, y) = row_origin(i % PAGE);
        if selected {
            self.bmp("note_no", [0, 400, 20, 20], (x - 28, y), 1.)?;
        } else {
            self.bmp(
                "note_no",
                [35 * (i / PAGE) as i32, 20 * (i % PAGE) as i32, 35, 20],
                (x - 38, y),
                1.,
            )?;
        }
        if unread {
            self.bmp("note_no", [35, 400, 25, 14], (x - 57, y + 6), 1.)?;
        }
        Ok(())
    }
}

fn people(c: &mut Canvas, v: View, data: &Data) -> Result<(), String> {
    for (i, &id) in data.people().iter().enumerate() {
        let form = data.value(0x60, id).ok_or("invalid E1 person ID")?;
        let (x, y) = row_origin(i);
        let selected = v.selected == Some(i);
        if selected {
            c.bmp("note_name01", [132, 0, 20, 20], (x - 28, y), 1.)?;
        } else {
            c.bmp(
                "note_no",
                [35 * (i / PAGE) as i32, 20 * (i % PAGE) as i32, 35, 20],
                (x - 38, y),
                1.,
            )?;
        }
        if data.unread(0x60, id) == Some(true) {
            c.bmp("note_no", [35, 400, 25, 14], (x - 57, y + 6), 1.)?;
        }
        let (col, row) = if form == 0 {
            (0, 0)
        } else {
            (i32::from(form - 1), i32::from(id))
        };
        let alpha = if selected || v.hover == Some(Hit::Row(i)) {
            1.
        } else {
            0.5
        };
        let sheet = if selected {
            "note_name04"
        } else {
            "note_name01"
        };
        c.bmp(
            sheet,
            [132 * col, 20 * row, if selected { 106 } else { 132 }, 20],
            (x, y),
            alpha,
        )?;
        if !selected {
            continue;
        }
        if form != 0 {
            c.bmp(
                "note_name02",
                [162 * col, 13 * row, 162, 13],
                (615, 113),
                1.,
            )?;
        }
        c.bmp(
            "note_name03",
            [132 * col, 20 * row, 132, 20],
            (630, if form == 0 { 113 } else { 127 }),
            1.,
        )?;
        let job = i32::from(data.value(0x63, id).unwrap());
        let relation = i32::from(data.value(0x64, id).unwrap());
        c.bmp("job", [3, job * 20, 162, 20], (615, 169), 1.)?;
        c.bmp("relation", [0, relation * 20, 162, 20], (615, 211), 1.)?;
        let version = data.value(0x65, id).unwrap();
        if version != 0 {
            c.description(format!("c{id:02}_{version:02}.tx"), 297)?;
        }
        let portrait = if data.value(0x61, id) == Some(0) {
            0
        } else {
            id
        };
        c.bmp(
            &format!("note_photo{portrait:02}"),
            [0, 0, 135, 168],
            (439, 105),
            1.,
        )?;
    }
    Ok(())
}

// 4443B0: these four photos change when the corresponding evidence is updated.
fn photo(id: u8, version: u8) -> u8 {
    match id {
        11 => 3,
        21 => 4,
        23 => 5,
        12 if version >= 4 => 6,
        28 if version >= 4 => 30,
        29 => 7,
        34 => 9,
        35 => 10,
        38 => 11,
        40 => 13,
        41 => 39,
        54 => 14,
        55 => 42,
        56 => 37,
        66 => 15,
        67 if version < 2 => 16,
        67 => 29,
        71 => 17,
        74 => 18,
        75 => 19,
        76 => 20,
        68 => 21,
        81 => 22,
        83 => 40,
        87 => 23,
        85 if version >= 2 => 24,
        88 => 25,
        89 => 26,
        92 => 27,
        94 => 28,
        96 => 31,
        97 => 32,
        _ => 0,
    }
}

fn evidence(c: &mut Canvas, v: View, data: &Data) -> Result<(), String> {
    let first = v.page() * PAGE;
    for (row, &id) in data.order().iter().skip(first).take(PAGE).enumerate() {
        let i = first + row;
        let selected = v.selected == Some(i);
        c.number(i, selected, data.unread(0x68, id) == Some(true))?;
        let sheet = if selected {
            "proof_name02"
        } else {
            "proof_name01"
        };
        let opacity = if selected || v.hover == Some(Hit::Row(i)) {
            1.
        } else {
            0.5
        };
        let id = i32::from(id);
        c.bmp(
            sheet,
            [250 * (id / 20), 20 * (id % 20), 250, 20],
            row_origin(row),
            opacity,
        )?;
    }
    if let Some(i) = v.selected {
        let id = data.order()[i];
        let version = data.value(0x68, id).unwrap();
        if version != 0 {
            c.bmp(
                &format!("item0{:02}", photo(id, version)),
                [0, 0, 107, 136],
                (439, 105),
                1.,
            )?;
            for (j, y) in [127, 169, 211].into_iter().enumerate() {
                let row = i32::from(data.value(0x76 + j as u8, id).unwrap());
                c.bmp(
                    &format!("proof_name0{}", 3 + j),
                    [0, row * 20, 159, 20],
                    (618, y),
                    1.,
                )?;
            }
            c.description(format!("i{id:02}_{version:02}.tx"), 255)?;
        }
    }
    Ok(())
}

fn date_cell(date: u8) -> Result<(i32, i32), String> {
    let slot = match date {
        8..=25 => date - 2,
        26 => 25,
        27..=34 => date,
        35..=52 => date - 35,
        _ => return Err(format!("invalid notebook date {date}")),
    };
    Ok((
        504 + 30 * i32::from(slot % 7),
        149 + 20 * i32::from(slot / 7),
    ))
}

fn diary(c: &mut Canvas, v: View, data: &Data, day: u8) -> Result<(), String> {
    let first = v.page() * PAGE;
    for (row, [date, entry]) in data.records().skip(first).take(PAGE).enumerate() {
        let i = first + row;
        let selected = v.selected == Some(i);
        c.number(i, selected, false)?;
        let sheet = if selected { "diary_p02" } else { "diary_p01" };
        let opacity = if selected || v.hover == Some(Hit::Row(i)) {
            1.
        } else {
            0.5
        };
        let y = row_origin(row).1;
        c.bmp(sheet, [0, 20 * i32::from(date), 70, 20], (94, y), opacity)?;
        c.bmp(
            sheet,
            [200 * i32::from(entry) - 130, 20 * i32::from(date), 200, 20],
            (164, y),
            opacity,
        )?;
    }
    let selected = v.selected.and_then(|i| data.records().nth(i));
    let april = selected.map_or(day, |r| r[0]) >= 35;
    if day != 0 && (day >= 35) == april {
        c.bmp("note_p02", [0, 140, 30, 19], date_cell(day)?, 1.)?;
    }
    c.bmp(
        "note_p02",
        [if april { 432 } else { 216 }, 0, 216, 140],
        (500, 110),
        1.,
    )?;
    if let Some([date, entry]) = selected {
        c.bmp("note_p02", [30, 140, 32, 20], date_cell(date)?, 1.)?;
        c.description(format!("d{date:02}_{entry:02}.tx"), 297)?;
    }
    Ok(())
}

// 43A903: place rectangles store width and height; their hit boxes are inset.
const PLACES: [(i32, i32, i32); 19] = [
    (189, 247, 90),
    (218, 299, 43),
    (244, 313, 67),
    (428, 249, 104),
    (570, 266, 55),
    (566, 313, 43),
    (536, 335, 91),
    (742, 311, 43),
    (698, 268, 79),
    (680, 288, 91),
    (259, 266, 43),
    (194, 141, 42),
    (558, 240, 51),
    (683, 386, 43),
    (214, 333, 68),
    (286, 211, 43),
    (324, 352, 70),
    (450, 311, 67),
    (171, 326, 42),
];
const CRIMES: [(i32, i32); 9] = [
    (250, 312),
    (107, 343),
    (287, 193),
    (230, 228),
    (226, 210),
    (185, 248),
    (261, 287),
    (349, 244),
    (463, 277),
];

fn map(c: &mut Canvas, v: View, data: &Data) -> Result<(), String> {
    let (sx, x, other) = if v.crimes {
        (69, 154, 226)
    } else {
        (138, 226, 154)
    };
    c.bmp("note_p03", [sx, 0, 69, 24], (x, 83), 1.)?;
    if v.hover == Some(Hit::MapSwitch) {
        c.bmp("note_p03", [0, 0, 69, 24], (other, 83), 1.)?;
    }
    let mut preview = None;
    for (i, &(x, y, w)) in PLACES.iter().enumerate() {
        let version = i32::from(data.map_place(i as u8));
        if version == 0 {
            continue;
        }
        let hovered = !v.crimes && v.hover == Some(Hit::Marker(i));
        let sx = (2 * (version - 1) + i32::from(hovered)) * w;
        c.bmp(
            "note_map_p",
            [sx, i as i32 * 17, w, 17],
            (x, y),
            if v.crimes { 0.5 } else { 1. },
        )?;
        if hovered {
            preview = Some((
                format!("note_area{:02}", i + 1),
                format!("note_map_m{:02}", i + 1),
                version - 1,
            ));
        }
    }
    if v.crimes {
        for (i, &at) in CRIMES.iter().enumerate() {
            if data.value(0x66, i as u8) == Some(0) {
                continue;
            }
            let hovered = v.hover == Some(Hit::Marker(i));
            c.bmp(
                "note_map_p",
                [if hovered { 196 } else { 180 }, 0, 16, 15],
                at,
                1.,
            )?;
            if hovered {
                preview = Some((
                    format!("note_mur{:02}", i + 1),
                    format!("note_mur_m{:02}", i + 1),
                    0,
                ));
            }
        }
    }
    if let Some((photo, caption, version)) = preview {
        let rows = (24 * v.reveal_ms / FADE) as i32;
        let alpha = v.reveal_ms as f32 / FADE as f32;
        let degrees = (90 * v.reveal_ms / FADE) as f32;
        let width = (255. * degrees.to_radians().sin()).round() as i32 + 1;
        c.bmp("note_p03", [0, 24, width, 22], (343, 518), 1.)?;
        if rows != 0 {
            c.bmp(
                &caption,
                [256 * version, 0, 256, rows],
                (343, 542 - rows),
                alpha,
            )?;
            c.bmp(
                &caption,
                [256 * version, 48 - rows, 256, rows],
                (343, 541),
                alpha,
            )?;
        }
        let inset = 24 - rows;
        c.bmp(
            &photo,
            [
                inset,
                151 * version + inset,
                300 - 2 * inset,
                151 - 2 * inset,
            ],
            (41, 442),
            alpha,
        )?;
        if let Some(SceneCommand::Sprite { destination, .. }) = c.commands.last_mut() {
            *destination = RectI::new(41, 442, 300, 151);
        }
    }
    Ok(())
}

// 444250 draws discovered nodes, then 442410 draws each enabled edge.
const NODES: [(i32, i32); 45] = [
    (0, 0),
    (731, 118),
    (335, 333),
    (283, 118),
    (48, 247),
    (48, 356),
    (388, 217),
    (481, 217),
    (422, 357),
    (636, 357),
    (702, 337),
    (570, 333),
    (636, 236),
    (702, 236),
    (570, 236),
    (636, 510),
    (255, 510),
    (542, 118),
    (358, 118),
    (448, 118),
    (668, 118),
    (605, 118),
    (731, 118),
    (151, 418),
    (166, 247),
    (225, 356),
    (166, 118),
    (48, 118),
    (151, 510),
    (541, 510),
    (499, 411),
    (335, 421),
    (0, 0),
    (0, 0),
    (0, 0),
    (0, 0),
    (0, 0),
    (731, 510),
    (0, 0),
    (0, 0),
    (48, 510),
    (636, 426),
    (0, 0),
    (0, 0),
    (0, 0),
];

fn graph(c: &mut Canvas, data: &Data, pairs: &[[u8; 2]; 50]) -> Result<(), String> {
    for (i, &[portrait, name]) in pairs.iter().enumerate() {
        if !data.node_visible(i as u8) {
            continue;
        }
        let &(x, y) = NODES.get(i).ok_or("missing notebook node coordinates")?;
        let p = i32::from(portrait);
        c.bmp(
            "correl_p01",
            [58 * (p % 5), 65 * (p / 5), 58, 65],
            (x, y),
            1.,
        )?;
        c.bmp(
            "correl_p02",
            [0, 14 * i32::from(name), 58, 14],
            (x, y + 51),
            1.,
        )?;
    }
    for &(edge, x, y, w, h) in LINES {
        if data.edge(edge)[0] == 0 {
            continue;
        }
        let (id, red) = if edge >= 42 {
            ("red", 212)
        } else {
            ("black", 0)
        };
        if !c.sizes.contains_key(id) {
            c.upload(
                id,
                TextureFrame::from_vec(1, 1, vec![red, 0, 0, 255]).map_err(|e| e.to_string())?,
            );
            c.sizes.insert(id.into(), (1, 1));
        }
        c.commands.push(SceneCommand::Sprite {
            id: id.into(),
            texture_id: id.into(),
            source: None,
            destination: RectI::new(x, y, w as u32, h as u32),
            opacity: 1.,
            blend: BlendMode::Alpha,
        });
    }
    for &(edge, x, y, dir) in ARROWS {
        if data.edge(edge)[0] != 0 {
            c.bmp(
                "correl_yaji",
                [if edge >= 42 { 8 } else { 0 }, dir * 8, 8, 8],
                (x, y),
                1.,
            )?;
        }
    }
    for &(edge, x, y) in LABELS {
        let [enabled, variant] = data.edge(edge);
        if enabled == 0 {
            continue;
        }
        let sx = match (edge, variant) {
            (4 | 31, 2) => 78,
            (4 | 31, 1) => 0,
            (4 | 31, _) => continue,
            _ => 0,
        };
        let row = if edge == 1 { 0 } else { edge.min(42) };
        let width = if edge >= 42 && edge != 46 { 26 } else { 78 };
        c.bmp(
            "correl_p03",
            [sx, 14 * i32::from(row), width, 14],
            (x, y),
            1.,
        )?;
    }
    Ok(())
}

const LINES: &[(u8, i32, i32, i32, i32)] = &[
    (1, 78, 183, 1, 64),
    (2, 224, 150, 59, 1),
    (3, 311, 183, 1, 64),
    (4, 397, 182, 1, 35),
    (5, 416, 150, 32, 1),
    (6, 446, 225, 8, 1),
    (6, 454, 182, 1, 44),
    (7, 506, 150, 36, 1),
    (8, 106, 279, 60, 1),
    (9, 62, 312, 1, 44),
    (10, 95, 312, 1, 39),
    (10, 96, 350, 14, 1),
    (10, 109, 350, 1, 87),
    (10, 109, 437, 43, 1),
    (11, 173, 312, 1, 107),
    (12, 106, 306, 45, 1),
    (12, 150, 307, 1, 44),
    (12, 151, 350, 82, 1),
    (12, 233, 350, 1, 6),
    (13, 202, 312, 1, 86),
    (13, 203, 397, 22, 1),
    (14, 283, 397, 16, 1),
    (14, 299, 312, 1, 86),
    (15, 311, 312, 1, 126),
    (15, 208, 437, 103, 1),
    (16, 672, 183, 1, 54),
    (17, 784, 183, 1, 327),
    (18, 446, 237, 30, 1),
    (18, 476, 208, 1, 30),
    (18, 477, 208, 293, 1),
    (18, 769, 209, 1, 280),
    (18, 748, 488, 21, 1),
    (18, 748, 489, 1, 22),
    (19, 341, 290, 229, 1),
    (20, 446, 262, 35, 1),
    (21, 608, 483, 28, 1),
    (21, 608, 484, 1, 21),
    (21, 535, 504, 73, 1),
    (21, 535, 505, 1, 45),
    (21, 313, 550, 223, 1),
    (22, 306, 489, 1, 21),
    (22, 307, 489, 198, 1),
    (22, 505, 476, 1, 14),
    (23, 484, 282, 1, 232),
    (23, 313, 513, 171, 1),
    (24, 532, 282, 1, 124),
    (25, 461, 322, 1, 35),
    (25, 462, 322, 254, 1),
    (25, 715, 301, 1, 21),
    (26, 715, 330, 1, 7),
    (26, 472, 330, 243, 1),
    (26, 472, 330, 1, 27),
    (27, 393, 339, 177, 1),
    (28, 784, 110, 1, 8),
    (28, 41, 110, 743, 1),
    (28, 41, 110, 1, 454),
    (28, 41, 564, 7, 1),
    (29, 694, 564, 37, 1),
    (30, 480, 404, 156, 1),
    (31, 327, 312, 1, 125),
    (31, 327, 437, 9, 1),
    (32, 106, 564, 45, 1),
    (33, 209, 564, 46, 1),
    (34, 319, 312, 1, 252),
    (34, 319, 564, 222, 1),
    (35, 393, 459, 40, 1),
    (35, 432, 422, 1, 37),
    (36, 670, 491, 1, 19),
    (37, 557, 462, 11, 1),
    (37, 567, 463, 1, 30),
    (37, 567, 493, 86, 1),
    (37, 653, 493, 1, 17),
    (38, 297, 575, 1, 5),
    (38, 670, 575, 1, 5),
    (38, 297, 580, 374, 1),
    (39, 74, 574, 1, 19),
    (39, 568, 574, 1, 19),
    (39, 74, 593, 495, 1),
    (40, 198, 575, 1, 14),
    (40, 559, 575, 1, 14),
    (40, 198, 589, 362, 1),
    (41, 197, 505, 1, 5),
    (41, 198, 505, 220, 1),
    (41, 417, 282, 1, 223),
    (42, 313, 545, 218, 1),
    (42, 530, 500, 1, 45),
    (42, 530, 499, 74, 1),
    (42, 603, 467, 1, 32),
    (42, 604, 467, 32, 1),
    (43, 313, 539, 212, 1),
    (43, 524, 488, 1, 51),
    (43, 525, 488, 51, 1),
    (43, 575, 398, 1, 90),
    (44, 313, 527, 180, 1),
    (44, 492, 282, 1, 245),
    (45, 313, 532, 205, 1),
    (45, 517, 484, 1, 49),
    (45, 518, 484, 44, 1),
    (45, 561, 319, 1, 165),
    (45, 562, 319, 91, 1),
    (45, 652, 301, 1, 18),
    (46, 694, 527, 37, 1),
    (47, 732, 301, 1, 36),
    (48, 311, 100, 1, 18),
    (48, 760, 100, 1, 18),
    (48, 311, 99, 450, 1),
];

const ARROWS: &[(u8, i32, i32, i32)] = &[
    (1, 75, 241, 1),
    (4, 394, 182, 0),
    (6, 451, 182, 0),
    (10, 147, 434, 3),
    (11, 170, 413, 1),
    (15, 208, 434, 2),
    (16, 669, 231, 1),
    (18, 745, 505, 1),
    (19, 341, 287, 2),
    (22, 502, 475, 0),
    (24, 529, 406, 1),
    (26, 469, 351, 1),
    (29, 693, 561, 2),
    (31, 330, 434, 3),
    (33, 208, 561, 2),
    (35, 429, 421, 0),
    (37, 650, 505, 1),
    (41, 414, 281, 0),
    (42, 631, 463, 3),
    (43, 572, 398, 0),
    (44, 489, 282, 0),
    (45, 649, 301, 0),
    (46, 726, 523, 3),
    (47, 729, 331, 1),
    (48, 308, 112, 1),
];

const LABELS: &[(u8, i32, i32)] = &[
    (1, 78, 206),
    (2, 230, 136),
    (3, 312, 202),
    (4, 398, 188),
    (5, 420, 136),
    (6, 454, 188),
    (7, 512, 136),
    (8, 118, 280),
    (9, 60, 342),
    (10, 110, 378),
    (11, 174, 362),
    (12, 128, 306),
    (13, 202, 312),
    (14, 256, 342),
    (15, 236, 438),
    (16, 672, 214),
    (17, 720, 496),
    (18, 720, 496),
    (19, 340, 292),
    (20, 452, 248),
    (21, 612, 470),
    (22, 324, 490),
    (23, 324, 514),
    (24, 533, 364),
    (25, 692, 302),
    (26, 650, 330),
    (27, 428, 326),
    (28, 42, 487),
    (29, 700, 564),
    (30, 614, 404),
    (31, 328, 406),
    (32, 116, 564),
    (33, 212, 564),
    (34, 386, 550),
    (35, 432, 438),
    (36, 670, 496),
    (37, 624, 496),
    (38, 474, 566),
    (39, 50, 574),
    (40, 174, 574),
    (41, 220, 492),
    (42, 611, 449),
    (43, 575, 429),
    (44, 492, 290),
    (45, 624, 302),
    (46, 700, 527),
    (47, 732, 302),
    (48, 512, 85),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_exit_and_person_cells_are_half_open() {
        let view = View::default();
        assert_eq!(view.hit(5, 62, 0), None);
        assert_eq!(view.hit(5, 162, 0), Some(Hit::Tab(1)));
        assert_eq!(view.hit(35, 162, 0), None);
        assert_eq!(view.hit(789, 47, 0), Some(Hit::Exit));
        assert_eq!(view.hit(790, 47, 0), None);
        assert_eq!(view.hit(94, 126, 21), None);
        assert_eq!(view.hit(94, 127, 21), Some(Hit::Row(1)));
        assert_eq!(view.hit(264, 106, 20), None);
        assert_eq!(view.hit(264, 106, 21), Some(Hit::Row(20)));
    }

    #[test]
    fn partial_page_rejects_empty_rows_and_wraps_without_losing_selection() {
        let mut view = View {
            tab: 1,
            selected: Some(0),
            ..View::default()
        };
        assert_eq!(view.hit(173, 535, 20), None);
        assert_eq!(view.hit(173, 535, 41), Some(Hit::Turn(1)));
        view.turn(1, 41);
        assert_eq!(view.hit(94, 106, 41), Some(Hit::Row(40)));
        assert_eq!(view.hit(94, 127, 41), None);
        view.turn(2, 41);
        assert_eq!(view.hit(94, 106, 41), None);
        view.turn(3, 40);
        assert_eq!(view.page(), 1);
        view.tab = 2;
        assert_eq!(view.page(), 0);
        view.turn(3, 0);
        assert_eq!(view.hit(94, 106, 0), None);
    }

    #[test]
    fn map_filter_changes_marker_hit_regions() {
        let mut view = View {
            tab: 3,
            ..View::default()
        };
        assert_eq!(view.hit(154, 83, 0), Some(Hit::MapSwitch));
        assert_eq!(view.hit(189, 247, 0), None);
        assert_eq!(view.hit(191, 249, 0), Some(Hit::Marker(0)));
        view.crimes = true;
        assert_eq!(view.hit(154, 83, 0), None);
        assert_eq!(view.hit(226, 83, 0), Some(Hit::MapSwitch));
        assert_eq!(view.hit(191, 249, 0), Some(Hit::Marker(5)));
    }

    #[test]
    fn evidence_photo_versions_and_calendar_gaps() {
        assert_eq!((photo(12, 3), photo(12, 4)), (0, 6));
        assert_eq!((photo(28, 3), photo(28, 4)), (0, 30));
        assert_eq!((photo(67, 1), photo(67, 2)), (16, 29));
        assert_eq!((photo(85, 1), photo(85, 2)), (0, 24));
        assert_eq!(date_cell(26).unwrap(), (624, 209));
        assert_eq!(date_cell(27).unwrap(), (684, 209));
        assert_eq!(date_cell(34).unwrap(), (684, 229));
        assert_eq!(date_cell(35).unwrap(), (504, 149));
        assert!(date_cell(53).is_err());
    }
}
