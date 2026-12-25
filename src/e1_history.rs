//! E1 JP mode 06h (409A50). The live dialogue remains suspended during replay.
use crate::render::{Text, image_asset};
use encoding_rs::{Encoding, GB18030, GBK};
use roukaku_media_core::{
    BlendMode, CpuRendererProvider, HeadlessRenderer, RectI, RenderTargetFormat,
    Renderer2DProvider, RendererCreateRequest, SceneCommand, TextureFrame,
};
use shinki_emu_sdk::runtime::{KeyCode, KeyState, PointerButton, RuntimeEvent};
use std::{path::Path, sync::Arc};
use system_epsilon::{backlog::Run, history::History};

type Frame = Arc<Vec<u8>>;
const PAGE: usize = 4;
const PITCH: i32 = 150;
const OPEN: u32 = 1000;
const CLOSE: u32 = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Row(usize),
    Button(usize),
}

// 4087BC..40894E: SetRect hit bounds, then independent destination and atlas
// coordinates. Exit uses the second 26-pixel cell on hover (40A597).
struct Button {
    bounds: (i32, i32, i32, i32),
    sprite: (i32, i32, u32, u32),
    at: (i32, i32),
    delta: isize,
}

const BUTTONS: [Button; 5] = [
    Button {
        bounds: (758, 438, 786, 464),
        sprite: (0, 60, 52, 50),
        at: (746, 426),
        delta: -1,
    },
    Button {
        bounds: (758, 482, 786, 506),
        sprite: (0, 110, 52, 54),
        at: (746, 466),
        delta: 1,
    },
    Button {
        bounds: (758, 382, 786, 418),
        sprite: (0, 0, 52, 60),
        at: (746, 370),
        delta: -4,
    },
    Button {
        bounds: (758, 530, 786, 562),
        sprite: (0, 164, 52, 60),
        at: (746, 516),
        delta: 4,
    },
    Button {
        bounds: (746, 578, 793, 593),
        sprite: (52, 26, 58, 26),
        at: (740, 572),
        delta: 0,
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct View {
    first: usize,
    count: usize,
    hover: Option<Hit>,
}

impl View {
    fn new(count: usize) -> Self {
        // 40A076: the last slot is the live line. 40BA10 always draws four
        // consecutive slots, even when the starting offset clamps to zero.
        Self {
            first: count.saturating_sub(PAGE + 1),
            count,
            hover: None,
        }
    }

    fn point(&mut self, x: f32, y: f32) {
        let (x, y) = (x.floor() as i32, y.floor() as i32);
        self.hover = if (2..720).contains(&x) && (2..600).contains(&y) {
            let row = ((y - 2) / PITCH) as usize;
            ((y - 2) % PITCH < 146 && self.first + row < self.count).then_some(Hit::Row(row))
        } else {
            BUTTONS
                .iter()
                .position(|button| {
                    let (l, t, r, b) = button.bounds;
                    (button.delta == 0 || self.count > PAGE)
                        && (l..r).contains(&x)
                        && (t..b).contains(&y)
                })
                .map(Hit::Button)
        };
    }

    fn scroll(&mut self, delta: isize) {
        let last = self.count.saturating_sub(PAGE + 1);
        self.first = self.first.saturating_add_signed(delta).min(last);
    }

    // 40A2AE: arrows move between rows and scroll one entry at either edge.
    fn navigate(&mut self, up: bool) {
        if self.count <= PAGE + 1 {
            return;
        }
        let row = match self.hover {
            Some(Hit::Button(_)) => return,
            None => {
                if up {
                    PAGE - 1
                } else {
                    0
                }
            }
            Some(Hit::Row(0)) if up => {
                self.scroll(-1);
                0
            }
            Some(Hit::Row(3)) if !up => {
                self.scroll(1);
                3
            }
            Some(Hit::Row(i)) => {
                if up {
                    i - 1
                } else {
                    i + 1
                }
            }
        };
        self.hover = Some(Hit::Row(row));
    }
}

// 4771C0: one extra fullwidth punctuation or small kana cell can hang.
fn hanging(bytes: &[u8]) -> bool {
    let [hi, lo, ..] = *bytes else { return false };
    matches!(
        u16::from_be_bytes([hi, lo]),
        0x8141
            | 0x8142
            | 0x8148
            | 0x8149
            | 0x816a
            | 0x8176
            | 0x8178
            | 0x8199
            | 0x81f4
            | 0x829f
            | 0x82a1
            | 0x82a3
            | 0x82a5
            | 0x82a7
            | 0x82c1
            | 0x82e1
            | 0x82e3
            | 0x82e5
            | 0x8340
            | 0x8342
            | 0x8344
            | 0x8346
            | 0x8348
            | 0x8362
            | 0x8383
            | 0x8385
            | 0x8387
    )
}

#[derive(Default)]
struct Page<'a> {
    runs: Vec<Run<'a>>,
    gaiji: Vec<(u32, i32, i32)>,
}

impl<'a> Page<'a> {
    // 40BA10: name and body share a 24px face. Coordinates passed to the
    // glyph blitter subtract eight from the native pen, except ruby (-6).
    fn row(&mut self, row: usize, [line, name, _]: [&'a [u8]; 3]) -> Result<(), &'static str> {
        let top = row as i32 * PITCH;
        if !name.is_empty() {
            self.runs.push(Run {
                bytes: name,
                x: 60 - (name.len() as i32 / 2 - 1) * 10,
                y: top + 10,
                size: 24,
                color: [255; 4],
            });
        }
        if line.starts_with(&[0x81, 0xa6]) {
            self.runs.push(Run {
                bytes: line,
                x: 370 - (line.len() as i32 / 2 - 1) * 13,
                y: top + 66,
                size: 24,
                color: [240, 0, 255, 255],
            });
            return Ok(());
        }
        let (mut x, mut y) = (100, top + 42);
        let mut ruby = None;
        let mut size = 24;
        let mut cells = 0;
        let mut pos = 0;
        while pos < line.len() {
            match line[pos] {
                b'<' => {
                    pos += 1;
                    if let Some((start, baseline)) = ruby.take() {
                        let end = line[pos..]
                            .iter()
                            .position(|&b| b == b'>')
                            .ok_or("unterminated E1 history ruby")?
                            + pos;
                        let bytes = &line[pos..end];
                        self.runs.push(Run {
                            bytes,
                            x: (start + x) / 2 + 2 - (bytes.len() as i32 / 2) * 6,
                            y: baseline - 10,
                            size: 12,
                            color: [255; 4],
                        });
                        size = 24;
                        pos = end + 1;
                    } else {
                        ruby = Some((x, y));
                    }
                }
                b'#' => {
                    // 408BC0: replay strips effect controls; #s reads the
                    // decimal size after the four-byte parameter prefix.
                    let kind = *line.get(pos + 1).ok_or("truncated E1 history control")?;
                    if !matches!(kind, b's' | b'f' | b'b' | b'v' | b'p') {
                        return Err("unsupported E1 history control");
                    }
                    pos += 2;
                    let end = line[pos..]
                        .iter()
                        .position(|&b| b == b'#')
                        .ok_or("unterminated E1 history control")?
                        + pos;
                    if kind == b's' {
                        let digits = line[pos..end]
                            .get(4..)
                            .ok_or("short E1 history font size")?;
                        let len = digits.iter().take_while(|b| b.is_ascii_digit()).count();
                        size = std::str::from_utf8(&digits[..len])
                            .ok()
                            .and_then(|s| s.parse::<u8>().ok())
                            .filter(|&n| n > 0)
                            .ok_or("invalid E1 history font size")?;
                    }
                    pos = end + 1;
                }
                _ if line[pos..].starts_with(&[0x81, 0xab])
                    || line[pos..].starts_with(&[0x81, 0x90]) =>
                {
                    pos += 2
                }
                _ if line[pos..].starts_with(&[0x81, 0xe8]) => {
                    let code = line.get(pos..pos + 4).ok_or("short E1 history gaiji")?;
                    let index =
                        system_epsilon::backlog::gaiji(code).ok_or("invalid E1 history gaiji")?;
                    self.gaiji.push((u32::from(index), x + 2, y));
                    x += 26;
                    pos += 4;
                    cells += 4;
                    if cells >= 46 {
                        (x, y, cells) = (100, y + 34, 0);
                    }
                }
                _ => {
                    let start = pos;
                    let left = x;
                    let mut wrap = false;
                    while pos < line.len() && !matches!(line[pos], b'<' | b'#') {
                        if matches!(line[pos..], [0x81, 0xab | 0x90 | 0xe8, ..]) {
                            break;
                        }
                        let wide = !line[pos].is_ascii();
                        let width = if wide { 2 } else { 1 };
                        pos += width;
                        if pos > line.len() {
                            return Err("truncated E1 history glyph");
                        }
                        cells += width;
                        x += if wide {
                            i32::from(size)
                        } else {
                            i32::from(size) / 2
                        };
                        if cells >= if wide { 46 } else { 52 } {
                            if wide && hanging(&line[pos..]) {
                                pos += 2;
                            }
                            wrap = true;
                            break;
                        }
                    }
                    self.runs.push(Run {
                        bytes: &line[start..pos],
                        x: left,
                        y,
                        size,
                        color: [255; 4],
                    });
                    if wrap {
                        (x, y, cells) = (100, y + 34, 0);
                    }
                }
            }
        }
        if ruby.is_some() {
            return Err("unpaired E1 history ruby");
        }
        Ok(())
    }
}

fn asset(root: &Path, name: &str, w: u32, h: u32) -> Result<TextureFrame, String> {
    let frame = image_asset(root, name, None).map_err(|e| format!("E1 history {name}: {e}"))?;
    if frame.width < w || frame.height < h {
        return Err(format!(
            "undersized E1 history asset {name}: expected at least {w}x{h}"
        ));
    }
    Ok(frame)
}

fn sprite(c: &mut Vec<SceneCommand>, id: &str, src: RectI, x: i32, y: i32, opacity: f32) {
    c.push(SceneCommand::Sprite {
        id: format!("history-{id}-{}", c.len()),
        texture_id: id.into(),
        source: Some(src),
        destination: RectI::new(x, y, src.width, src.height),
        blend: BlendMode::Alpha,
        opacity,
    });
}

pub(crate) struct Menu<'a> {
    root: &'a Path,
    history: &'a History,
    encoding: &'static Encoding,
    text: Text,
    cpu: HeadlessRenderer,
    commands: Vec<SceneCommand>,
    page: Vec<SceneCommand>,
    gaiji_width: Option<u32>,
    view: View,
    drawn: Option<View>,
    opening: u32,
    closing: Option<u32>,
    voice: Option<&'a [u8]>,
}

impl<'a> Menu<'a> {
    pub(crate) fn new(
        root: &'a Path,
        history: &'a History,
        encoding: &'static Encoding,
        previous: Frame,
    ) -> Result<Self, String> {
        let mut commands = Vec::with_capacity(32);
        for (id, frame) in [
            ("base", asset(root, "system/backlog_base.bmp", 800, 600)?),
            ("parts", asset(root, "system/backlog_p.bmp", 110, 224)?),
            ("hover", asset(root, "system/backlog_w.bmp", 718, 146)?),
            (
                "stage",
                TextureFrame::from_vec(800, 600, Arc::unwrap_or_clone(previous))
                    .map_err(|e| e.to_string())?,
            ),
        ] {
            commands.push(SceneCommand::UploadTexture {
                resource_id: id.into(),
                frame,
            });
        }
        let cpu = CpuRendererProvider
            .create(RendererCreateRequest {
                width: 800,
                height: 600,
                format: RenderTargetFormat::Rgba8Srgb,
                profile: "epsilon-e1-history".into(),
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            root,
            history,
            encoding,
            cpu,
            commands,
            text: Text::new(encoding == GBK || encoding == GB18030)?,
            page: Vec::new(),
            gaiji_width: None,
            view: View::new(history.entries().len()),
            drawn: None,
            opening: OPEN,
            closing: None,
            voice: None,
        })
    }

    pub(crate) fn take_voice(&mut self) -> Option<Vec<u8>> {
        self.voice.take().map(<[u8]>::to_vec)
    }

    fn selected_voice(&self) -> Option<&'a [u8]> {
        let Hit::Row(row) = self.view.hover? else {
            return None;
        };
        let [_, _, voice] = self.history.entries().nth(self.view.first + row)?;
        (!voice.is_empty()).then_some(voice)
    }

    fn activate(&mut self) -> Result<(), String> {
        if let Some(Hit::Button(index)) = self.view.hover {
            let delta = BUTTONS[index].delta;
            if delta == 0 {
                self.closing = Some(0);
            } else {
                self.view.scroll(delta);
            }
        } else if let Some(voice) = self.selected_voice() {
            let stem = voice.strip_suffix(b".ogg").unwrap_or(voice);
            if stem.is_empty()
                || !stem
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                return Err("invalid E1 history voice stem".into());
            }
            self.voice = Some(stem);
        }
        Ok(())
    }

    pub(crate) fn tick(
        &mut self,
        delta_ms: u32,
        input: &[RuntimeEvent],
    ) -> Result<(Option<Frame>, bool), String> {
        let transitioning = self.opening != 0 || self.closing.is_some();
        self.opening = self.opening.saturating_sub(delta_ms);
        if let Some(ms) = &mut self.closing {
            *ms = ms.saturating_add(delta_ms);
            if *ms >= CLOSE {
                return Ok((None, true));
            }
        }
        for event in input {
            if self.closing.is_some() {
                break;
            }
            match *event {
                RuntimeEvent::PointerMove { x, y } => self.view.point(x, y),
                RuntimeEvent::Key {
                    state: KeyState::Pressed,
                    ..
                }
                | RuntimeEvent::PointerButton {
                    state: KeyState::Pressed,
                    ..
                } if self.opening != 0 => {
                    self.opening = 0;
                    break;
                }
                _ if self.opening != 0 => continue,
                RuntimeEvent::Key {
                    code: KeyCode::Escape,
                    state: KeyState::Pressed,
                    ..
                }
                | RuntimeEvent::PointerButton {
                    button: PointerButton::Secondary,
                    state: KeyState::Pressed,
                } => {
                    self.closing = Some(0);
                }
                RuntimeEvent::Key {
                    code: KeyCode::Enter | KeyCode::NumpadEnter,
                    state: KeyState::Pressed,
                    ..
                }
                | RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Pressed,
                } => self.activate()?,
                RuntimeEvent::Key {
                    code,
                    state: KeyState::Pressed | KeyState::Repeated,
                    ..
                } => match code {
                    KeyCode::ArrowUp | KeyCode::Numpad8 => self.view.navigate(true),
                    KeyCode::ArrowDown | KeyCode::Numpad2 => self.view.navigate(false),
                    KeyCode::PageUp => self.view.scroll(-4),
                    KeyCode::PageDown => self.view.scroll(4),
                    _ => {}
                },
                RuntimeEvent::Wheel { delta_y, .. } if delta_y != 0. => {
                    self.view.scroll(if delta_y > 0. { -1 } else { 1 });
                }
                _ => {}
            }
        }
        if !transitioning && self.drawn == Some(self.view) {
            return Ok((None, false));
        }
        if self.drawn.map(|v| v.first) != Some(self.view.first) {
            self.layout()?;
        }
        let voiced = self.selected_voice().is_some();
        let c = &mut self.commands;
        c.push(SceneCommand::clear([0, 0, 0, 255]));
        let screen = RectI::new(0, 0, 800, 600);
        sprite(c, "stage", screen, 0, 0, 1.);
        sprite(c, "base", screen, 0, 0, 1.);
        if self.opening == 0 {
            match self.view.hover {
                Some(Hit::Row(row)) if voiced => {
                    sprite(
                        c,
                        "hover",
                        RectI::new(0, 0, 718, 146),
                        2,
                        2 + row as i32 * PITCH,
                        1.,
                    );
                }
                Some(Hit::Button(i)) => {
                    let button = &BUTTONS[i];
                    let (x, y, w, h) = button.sprite;
                    sprite(
                        c,
                        "parts",
                        RectI::new(x, y, w, h),
                        button.at.0,
                        button.at.1,
                        1.,
                    );
                }
                _ => {}
            }
        }
        c.extend_from_slice(&self.page);
        // 40A1C5/40B2AD use a quantized 255-step crossfade.
        let alpha = self
            .closing
            .map_or(255 - (OPEN - self.opening) * 255 / OPEN, |ms| {
                ms * 255 / CLOSE
            });
        if alpha != 0 {
            sprite(c, "stage", screen, 0, 0, alpha as f32 / 255.);
        }
        let frame = self.cpu.capture_frame(c).map_err(|e| e.to_string())?;
        c.clear();
        self.drawn = Some(self.view);
        Ok((Some(Arc::new(frame.bytes)), false))
    }

    fn layout(&mut self) -> Result<(), String> {
        let mut page = Page::default();
        for (row, entry) in self
            .history
            .entries()
            .skip(self.view.first)
            .take(PAGE)
            .enumerate()
        {
            page.row(row, entry)?;
        }
        self.page.clear();
        let mut regions = Vec::with_capacity(page.runs.len());
        for run in page.runs {
            if run
                .bytes
                .chunks(2)
                .all(|c| c == [0x81, 0x40] || c.iter().all(|&b| b == b' '))
            {
                continue;
            }
            let mut region =
                self.text
                    .region(run.bytes, self.encoding, RectI::new(run.x, run.y, 800, 34))?;
            region.request.key = format!("e1-history-{}-{}", self.view.first, regions.len());
            region.request.constraint.font_size = f32::from(run.size);
            region.request.constraint.line_height = f32::from(run.size);
            region.rgba = run.color;
            regions.push(region);
        }
        if regions.is_empty() {
            self.commands.extend(self.text.scene.clear());
        } else {
            let frame = self
                .text
                .scene
                .frame_parts(&regions, 1.)
                .map_err(|e| e.to_string())?;
            self.commands.extend(frame.lifecycle);
            for layer in frame.layouts {
                self.page.extend(layer.commands);
            }
        }
        for (index, x, y) in page.gaiji {
            let width = match self.gaiji_width {
                Some(width) => width,
                None => {
                    let frame = asset(self.root, "system/gaiji.bmp", 24, 24)?;
                    let width = frame.width;
                    self.commands.push(SceneCommand::UploadTexture {
                        resource_id: "gaiji".into(),
                        frame,
                    });
                    self.gaiji_width = Some(width);
                    width
                }
            };
            if index >= width / 24 {
                return Err(format!("E1 history gaiji {index} outside system/gaiji.bmp"));
            }
            sprite(
                &mut self.page,
                "gaiji",
                RectI::new(index as i32 * 24, 0, 24, 24),
                x,
                y,
                1.,
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_line_and_page_edges() {
        let mut view = View::new(11);
        assert_eq!(view.first, 6);
        view.point(758., 382.);
        assert_eq!(view.hover, Some(Hit::Button(2)));
        view.scroll(BUTTONS[2].delta);
        assert_eq!(view.first, 2);
        view.scroll(-4);
        assert_eq!(view.first, 0);
        view.point(719., 597.);
        assert_eq!(view.hover, Some(Hit::Row(3)));
        view.navigate(false);
        assert_eq!(view.first, 1);
        view.scroll(20);
        assert_eq!(view.first, 6);
    }

    #[test]
    fn gaps_and_disabled_buttons_are_not_clickable() {
        let mut view = View::new(3);
        for (x, y) in [
            (2., 148.),
            (720., 2.),
            (2., 452.),
            (758., 438.),
            (793., 578.),
        ] {
            view.point(x, y);
            assert_eq!(view.hover, None);
        }
        view.point(2., 152.);
        assert_eq!(view.hover, Some(Hit::Row(1)));
        view.point(746., 578.);
        assert_eq!(view.hover, Some(Hit::Button(4)));
    }

    #[test]
    fn native_pitch_hanging_punctuation_and_speaker() {
        let mut line = [0x82, 0xa0].repeat(23);
        line.extend([0x81, 0x42, 0x81, 0x90, 0x82, 0xa2]);
        let mut page = Page::default();
        page.row(1, [&line, b"abcd", b""]).unwrap();
        let runs = page.runs;
        assert_eq!((runs[0].x, runs[0].y, runs[0].size), (50, 160, 24));
        assert_eq!((runs[1].x, runs[1].y, runs[1].bytes.len()), (100, 192, 48));
        assert_eq!((runs[2].x, runs[2].y), (100, 226));
    }

    #[test]
    fn ruby_gaiji_and_malformed_controls() {
        let mut page = Page::default();
        page.row(0, [b"<\x82\xa0<\x82\xa2>\x81\xe803", b"", b""])
            .unwrap();
        assert_eq!(
            (page.runs[1].x, page.runs[1].y, page.runs[1].size),
            (108, 32, 12)
        );
        assert_eq!(page.gaiji, [(3, 126, 42)]);
        for line in [b"#v".as_slice(), b"<A<B", b"\x81", b"\x81\xe81"] {
            assert!(Page::default().row(0, [line, b"", b""]).is_err());
        }
    }
}
