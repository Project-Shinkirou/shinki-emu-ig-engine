//! E1 state 09h (419F10). Both pages edit live Config.dat fields; only the
//! outer dialog owns a snapshot, even when the voice page is opened twice.
use crate::render::image_asset;
use roukaku_media_core::{
    BlendMode, CpuRendererProvider, HeadlessRenderer, RectI, RenderTargetFormat,
    Renderer2DProvider, RendererCreateRequest, SceneCommand, TextureFrame,
};
use shinki_emu_sdk::runtime::{KeyCode, KeyState, PointerButton, RuntimeEvent};
use std::{io, path::Path, sync::Arc};
use system_epsilon::{
    control::Notebook,
    e1_settings::{PEOPLE, PREVIEWS, Setting, Setting::*, Snapshot},
    save::Config,
};

type Frame = Arc<Vec<u8>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Control {
    Slider(Setting, i32),
    Radio(Setting, u8),
    Preview(usize),
    Voices,
    Reset,
    Ok,
    Cancel,
}

// 4197F1..419B8C, in native PtInRect order. The right-button action has
// three choices and wraps to a second row.
const SLIDERS: [(Setting, i32, i32); 5] = [
    (Se, 131, 171),
    (Bgm, 131, 204),
    (TextSpeed, 131, 295),
    (AutoSpeed, 131, 328),
    (Opacity, 434, 328),
];
const RADIOS: [(Setting, u8, i32, i32); 19] = [
    (SkipAll, 0, 169, 344),
    (SkipAll, 1, 281, 344),
    (CursorFollow, 0, 153, 405),
    (CursorFollow, 1, 265, 405),
    (RightClick, 0, 175, 447),
    (RightClick, 1, 319, 447),
    (RightClick, 2, 175, 466),
    (ScreenEffectOff, 0, 527, 175),
    (ScreenEffectOff, 1, 608, 175),
    (ScreenSwitchOff, 0, 527, 210),
    (ScreenSwitchOff, 1, 608, 210),
    (Fullscreen, 0, 477, 281),
    (Fullscreen, 1, 612, 281),
    (MuteFemale, 0, 417, 420),
    (MuteFemale, 1, 488, 420),
    (MuteMale, 0, 556, 420),
    (MuteMale, 1, 627, 420),
    (CutVoice, 0, 556, 438),
    (CutVoice, 1, 627, 438),
];

fn voice_origin(i: usize) -> (i32, i32) {
    (398 * (i % 2) as i32, 38 * (i / 2) as i32)
}

fn hit(voices: bool, variants: &[u8; 28], (x, y): (i32, i32)) -> Option<Control> {
    use Control::*;
    let inside = |l, t, r, b| (l..r).contains(&x) && (t..b).contains(&y);
    if voices {
        if inside(476, 17, 552, 42) {
            return Some(Ok);
        }
        if inside(564, 17, 640, 42) {
            return Some(Cancel);
        }
        if inside(672, 15, 782, 49) {
            return Some(Reset);
        }
        // 41E0CA, 41E684: the final shared row is always accessible.
        for (i, &variant) in variants.iter().enumerate() {
            if i != 27 && variant == 0 {
                continue;
            }
            let (dx, dy) = voice_origin(i);
            if inside(dx + 302, dy + 62, dx + 382, dy + 74) {
                return Some(Preview(i));
            }
            if inside(dx + 237, dy + 81, dx + 384, dy + 92) {
                return Some(Slider(Voice(i), dx + 237));
            }
        }
    } else {
        if inside(673, 123, 783, 161) {
            return Some(Reset);
        }
        if inside(690, 414, 766, 439) {
            return Some(Ok);
        }
        if inside(690, 448, 766, 473) {
            return Some(Cancel);
        }
        for (key, l, t) in SLIDERS {
            if inside(l, t, l + 147, t + 11) {
                return Some(Slider(key, l));
            }
        }
        for (key, value, l, t) in RADIOS {
            if inside(l, t, l + 10, t + 10) {
                return Some(Radio(key, value));
            }
        }
        if inside(442, 458, 572, 476) {
            return Some(Voices);
        }
    }
    None
}

fn level(x: i32, left: i32) -> u8 {
    ((x - left) / 7 * 5) as u8
}

fn preview(
    config: &Config,
    variants: &[u8; 28],
    i: usize,
) -> io::Result<Option<(&'static [u8], f32)>> {
    // 41EACA..41EB0A gates even the shared sample with the male switch.
    if config.e1_setting(if i <= 14 { MuteFemale } else { MuteMale })? == 1 {
        return Ok(None);
    }
    let stem = if i == 27 && variants[i] == 0 {
        b"aok0003".as_slice()
    } else {
        PREVIEWS[i]
    };
    Ok(Some((
        stem,
        f32::from(config.e1_setting(Voice(i))?) / 100.0,
    )))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Transition {
    Enter,
    Press(Control),
    OpenVoices,
    CloseVoices,
    Leave,
}

impl Transition {
    fn duration(self, voices: bool) -> u32 {
        match self {
            Self::Enter => 600,
            Self::Press(_) if voices => 600,
            Self::Press(Control::Reset) => 400,
            Self::Press(_) => 350,
            Self::OpenVoices => 300,
            Self::CloseVoices => 500,
            Self::Leave => 750,
        }
    }
}

pub(crate) struct Menu {
    snapshot: Snapshot,
    variants: [u8; 28],
    cpu: HeadlessRenderer,
    commands: Vec<SceneCommand>,
    voice_parts: bool,
    voices: bool,
    transition: Option<Transition>,
    elapsed: u32,
    point: (i32, i32),
    hover: Option<Control>,
    held: bool,
    dirty: bool,
    sound: Option<&'static str>,
    preview: Option<(&'static [u8], f32)>,
    stop_voice: bool,
}

fn error(e: io::Error) -> String {
    format!("E1 settings: {e}")
}

impl Menu {
    pub(crate) fn new(root: &Path, config: &Config, previous: Frame) -> Result<Self, String> {
        let snapshot = config.e1_settings_snapshot().map_err(error)?;
        let cpu = CpuRendererProvider
            .create(RendererCreateRequest {
                width: 800,
                height: 600,
                format: RenderTargetFormat::Rgba8Srgb,
                profile: "epsilon-settings".into(),
            })
            .map_err(|e| e.to_string())?;
        let mut commands = Vec::with_capacity(104);
        let mut upload = |id: &str, frame| {
            commands.push(SceneCommand::UploadTexture {
                resource_id: id.into(),
                frame,
            })
        };
        upload(
            "previous",
            TextureFrame::from_vec(800, 600, Arc::unwrap_or_clone(previous))
                .map_err(|e| e.to_string())?,
        );
        for (id, name, size) in [
            ("base", "system/config_base.bmp", (800, 600)),
            ("parts", "system/config_p.bmp", (366, 140)),
            ("voices", "system/chara_v_base.bmp", (800, 600)),
            ("portraits", "system/voice_p.bmp", (760, 1064)),
        ] {
            upload(
                id,
                image_asset(root, name, Some(size)).map_err(|e| format!("E1 {name}: {e}"))?,
            );
        }
        // Some overlays supply only the base and portrait sheets. The base
        // already contains VOICE TEST; config_p has the same 21-step meter.
        let voice_parts = match image_asset(root, "system/chara_v_parts.bmp", None) {
            Ok(frame) if frame.width >= 239 && frame.height >= 132 => {
                upload("voice-parts", frame);
                true
            }
            Ok(_) => return Err("undersized E1 chara_v_parts.bmp".into()),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::Unsupported
                        | io::ErrorKind::InvalidData
                ) =>
            {
                false
            }
            Err(e) => return Err(error(e)),
        };
        Ok(Self {
            snapshot,
            variants: [0; 28],
            cpu,
            commands,
            voice_parts,
            voices: false,
            transition: Some(Transition::Enter),
            elapsed: 0,
            point: (-1, -1),
            hover: None,
            held: false,
            dirty: true,
            sound: Some("sys_e002"),
            preview: None,
            stop_voice: false,
        })
    }

    pub(crate) fn set_notebook(&mut self, book: &Notebook) -> Result<(), String> {
        let variants = PEOPLE.map(|index| book.value(0x7a, index).unwrap_or(0));
        if variants[..27].iter().any(|&v| v > 2) {
            return Err("E1 voice portrait outside voice_p.bmp".into());
        }
        self.variants = variants;
        self.dirty = true;
        Ok(())
    }

    pub(crate) fn take_selection_sound(&mut self) -> Option<&'static str> {
        self.sound.take()
    }
    pub(crate) fn take_preview(&mut self) -> Option<(&'static [u8], f32)> {
        self.preview.take()
    }
    pub(crate) fn take_stop_voice(&mut self) -> bool {
        std::mem::take(&mut self.stop_voice)
    }

    fn begin(&mut self, transition: Transition) {
        self.transition = Some(transition);
        self.elapsed = 0;
        self.held = false;
        self.hover = None;
        self.dirty = true;
    }

    fn activate(&mut self, control: Control, config: &mut Config) -> io::Result<()> {
        use Control::*;
        match control {
            Slider(key, left) => {
                let value = level(self.point.0, left);
                if value != config.e1_setting(key)? {
                    config.set_e1_setting(key, value)?;
                    self.dirty = true;
                }
            }
            Radio(key, value) => {
                config.set_e1_setting(key, value)?;
                self.sound = Some("sys_f003");
                self.dirty = true;
            }
            Preview(i) => self.preview = preview(config, &self.variants, i)?,
            Reset | Ok | Cancel | Voices => {
                self.sound = Some(if !self.voices && control == Reset {
                    "sys_010"
                } else {
                    "sys_a002"
                });
                if !self.voices && control != Reset {
                    self.stop_voice = true;
                }
                self.begin(Transition::Press(control));
            }
        }
        Result::Ok(())
    }

    fn advance(&mut self, mut ms: u32, config: &mut Config) -> io::Result<bool> {
        use Transition::*;
        while let Some(t) = self.transition {
            let remaining = t.duration(self.voices) - self.elapsed;
            if config.e1_setting(ScreenSwitchOff)? == 0 {
                if ms < remaining {
                    self.elapsed += ms;
                    self.dirty |= ms != 0;
                    break;
                }
                ms -= remaining;
            }
            self.elapsed = 0;
            self.dirty = true;
            self.transition = None;
            match t {
                Enter => {}
                OpenVoices => self.voices = true,
                CloseVoices => self.voices = false,
                Leave => return Ok(true),
                Press(Control::Reset) => config.reset_e1_settings(self.voices)?,
                Press(Control::Voices) => self.begin(OpenVoices),
                Press(action @ (Control::Ok | Control::Cancel)) => {
                    if action == Control::Cancel {
                        config.restore_e1_settings(&self.snapshot, self.voices)?;
                    }
                    if self.voices {
                        self.stop_voice = true;
                        self.begin(CloseVoices);
                    } else {
                        self.begin(Leave);
                    }
                }
                Press(_) => unreachable!(),
            }
            if self.transition.is_none() {
                self.hover = hit(self.voices, &self.variants, self.point);
            }
        }
        Ok(false)
    }

    pub(crate) fn tick(
        &mut self,
        delta_ms: u32,
        input: &[RuntimeEvent],
        config: &mut Config,
    ) -> Result<(Option<Frame>, bool), String> {
        if self.advance(delta_ms, config).map_err(error)? {
            return Ok((None, true));
        }
        for event in input {
            match *event {
                RuntimeEvent::PointerMove { x, y } => {
                    self.point = (x.floor() as i32, y.floor() as i32);
                    if self.transition.is_some() {
                        continue;
                    }
                    let next = hit(self.voices, &self.variants, self.point);
                    self.dirty |= self.hover != next;
                    self.hover = next;
                    if self.held
                        && let Some(c @ Control::Slider(..)) = next
                    {
                        self.activate(c, config).map_err(error)?;
                    }
                }
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Released,
                }
                | RuntimeEvent::WindowFocused { focused: false }
                | RuntimeEvent::WindowSuspended { suspended: true } => self.held = false,
                _ if self.transition.is_some() => continue,
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Pressed,
                }
                | RuntimeEvent::Key {
                    code: KeyCode::Enter | KeyCode::NumpadEnter,
                    state: KeyState::Pressed,
                    ..
                } => {
                    self.held = matches!(event, RuntimeEvent::PointerButton { .. });
                    if let Some(c) = self.hover {
                        self.activate(c, config).map_err(error)?;
                    }
                }
                RuntimeEvent::PointerButton {
                    button: PointerButton::Secondary,
                    state: KeyState::Pressed,
                }
                | RuntimeEvent::Key {
                    code: KeyCode::Escape,
                    state: KeyState::Pressed,
                    ..
                } => {
                    self.activate(Control::Cancel, config).map_err(error)?;
                }
                _ => {}
            }
        }
        if !self.dirty {
            return Ok((None, false));
        }
        let frame = self.draw(config)?;
        self.dirty = false;
        Ok((Some(frame), false))
    }

    fn draw(&mut self, config: &Config) -> Result<Frame, String> {
        use Transition::*;
        let commands = &mut self.commands;
        let screen = RectI::new(0, 0, 800, 600);
        sprite(commands, "previous", screen, 0, 0, 1.0);
        let (base, title, voice) = match self.transition {
            Some(Enter) => (
                (self.elapsed.min(300) as f32) / 300.0,
                self.elapsed.saturating_sub(300) as f32 / 300.0,
                0.0,
            ),
            Some(Leave) => {
                let k = 1.0 - self.elapsed as f32 / 750.0;
                (k, k, 0.0)
            }
            Some(OpenVoices) => (1.0, 1.0, self.elapsed as f32 / 300.0),
            Some(CloseVoices) => (1.0, 1.0, 1.0 - self.elapsed as f32 / 500.0),
            _ => (1.0, 1.0, if self.voices { 1.0 } else { 0.0 }),
        };
        let (active, alpha) = if let Some(Press(c)) = self.transition {
            let rise = if self.voices {
                300
            } else if c == Control::Reset {
                200
            } else {
                250
            };
            let total = Transition::Press(c).duration(self.voices);
            let k = if self.elapsed < rise {
                self.elapsed as f32 / rise as f32
            } else {
                (total - self.elapsed) as f32 / (total - rise) as f32
            };
            (Some(c), k)
        } else {
            (self.hover, 1.0)
        };
        sprite(commands, "base", screen, 0, 0, base);
        let shift = (title * 16.0) as i32;
        sprite(
            commands,
            "parts",
            RectI::new(0, 0, 180, 50),
            26,
            16 - shift,
            title,
        );
        sprite(
            commands,
            "parts",
            RectI::new(180, 0, 186, 16),
            230 + shift,
            34,
            title,
        );
        for (key, x, y) in SLIDERS {
            let hot = active == Some(Control::Slider(key, x));
            meter(
                commands,
                config.e1_setting(key).map_err(error)?,
                x,
                y,
                hot,
                false,
                base,
            );
        }
        for (key, value, x, y) in RADIOS {
            if config.e1_setting(key).map_err(error)? == value {
                sprite(
                    commands,
                    "parts",
                    RectI::new(180, 114, 22, 10),
                    x - 2,
                    y - 2,
                    base,
                );
            } else if active == Some(Control::Radio(key, value)) {
                sprite(commands, "parts", RectI::new(304, 16, 10, 10), x, y, base);
            }
        }
        if !self.voices {
            let pressed = matches!(self.transition, Some(Press(_)));
            let sx = if pressed { 88 } else { 0 };
            match active {
                Some(Control::Ok) => sprite(
                    commands,
                    "parts",
                    RectI::new(sx, 50, 88, 38),
                    684,
                    408,
                    alpha,
                ),
                Some(Control::Cancel) => sprite(
                    commands,
                    "parts",
                    RectI::new(sx, 88, 88, 38),
                    684,
                    442,
                    alpha,
                ),
                Some(Control::Reset) => sprite(
                    commands,
                    "parts",
                    RectI::new(180, 16, 124, 32),
                    666,
                    116,
                    if pressed { alpha } else { 0.25 },
                ),
                Some(Control::Voices) => sprite(
                    commands,
                    "parts",
                    RectI::new(180, if pressed { 82 } else { 50 }, 142, 32),
                    436,
                    451,
                    alpha,
                ),
                _ => {}
            }
        }
        if voice > 0.0 {
            sprite(commands, "voices", screen, 0, 0, voice);
            for (i, &variant) in self.variants.iter().enumerate() {
                let (dx, dy) = voice_origin(i);
                if i != 27 {
                    if variant == 0 {
                        continue;
                    }
                    let src = RectI::new((i32::from(variant) - 1) * 380, i as i32 * 38, 380, 38);
                    sprite(commands, "portraits", src, dx + 12, dy + 57, voice);
                }
                let hot = active == Some(Control::Slider(Voice(i), dx + 237));
                meter(
                    commands,
                    config.e1_setting(Voice(i)).map_err(error)?,
                    dx + 237,
                    dy + 81,
                    hot,
                    self.voice_parts,
                    voice,
                );
                let test = active == Some(Control::Preview(i));
                if self.voice_parts {
                    let src = RectI::new(0, if test { 38 } else { 112 }, 90, 20);
                    sprite(commands, "voice-parts", src, dx + 296, dy + 58, voice);
                } else {
                    sprite(
                        commands,
                        "voices",
                        RectI::new(296, 58, 90, 20),
                        dx + 296,
                        dy + 58,
                        voice * if test { 1.0 } else { 0.75 },
                    );
                }
            }
            if self.voices {
                match (active, self.voice_parts) {
                    (Some(Control::Ok), true) => sprite(
                        commands,
                        "voice-parts",
                        RectI::new(147, 38, 92, 40),
                        468,
                        10,
                        alpha,
                    ),
                    (Some(Control::Cancel), true) => sprite(
                        commands,
                        "voice-parts",
                        RectI::new(147, 78, 92, 40),
                        556,
                        10,
                        alpha,
                    ),
                    (Some(Control::Reset), true) => sprite(
                        commands,
                        "voice-parts",
                        RectI::new(0, 80, 122, 32),
                        666,
                        8,
                        alpha,
                    ),
                    (Some(Control::Ok), false) => sprite(
                        commands,
                        "parts",
                        RectI::new(88, 50, 88, 38),
                        470,
                        10,
                        alpha,
                    ),
                    (Some(Control::Cancel), false) => sprite(
                        commands,
                        "parts",
                        RectI::new(88, 88, 88, 38),
                        558,
                        10,
                        alpha,
                    ),
                    (Some(Control::Reset), false) => sprite(
                        commands,
                        "parts",
                        RectI::new(180, 16, 124, 32),
                        666,
                        8,
                        alpha,
                    ),
                    _ => {}
                }
            }
        }
        let frame = self
            .cpu
            .capture_frame(commands)
            .map_err(|e| e.to_string())?;
        commands.clear();
        Ok(Arc::new(frame.bytes))
    }
}

fn meter(
    commands: &mut Vec<SceneCommand>,
    value: u8,
    x: i32,
    y: i32,
    hot: bool,
    voice: bool,
    alpha: f32,
) {
    let width = (u32::from(value) / 5 + 1) * 7;
    let (sheet, sx, sy) = if voice {
        ("voice-parts", 0, if hot { 69 } else { 58 })
    } else {
        ("parts", if hot { 147 } else { 0 }, 126)
    };
    sprite(commands, sheet, RectI::new(sx, sy, width, 11), x, y, alpha);
}

fn sprite(commands: &mut Vec<SceneCommand>, id: &str, src: RectI, x: i32, y: i32, opacity: f32) {
    if opacity <= 0.0 {
        return;
    }
    commands.push(SceneCommand::Sprite {
        id: format!("settings-{}", commands.len()),
        texture_id: id.into(),
        source: Some(src),
        destination: RectI::new(x, y, src.width, src.height),
        opacity,
        blend: BlendMode::Alpha,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use system_epsilon::Revision;

    #[test]
    fn half_open_slider_and_wrapped_right_click_choice() {
        let hit = |x, y| hit(false, &[0; 28], (x, y));
        assert_eq!(hit(277, 181), Some(Control::Slider(Se, 131)));
        assert_eq!(level(277, 131), 100);
        assert_eq!(level(137, 131), 0);
        assert_eq!(level(138, 131), 5);
        assert_eq!(hit(278, 181), None);
        assert_eq!(hit(277, 182), None);
        assert_eq!(hit(175, 466), Some(Control::Radio(RightClick, 2)));
    }

    #[test]
    fn voice_page_hides_unknown_rows_and_switches_shared_sample() {
        let mut config = Config::initial(Revision::E1);
        let mut variants = [0; 28];
        assert_eq!(hit(true, &variants, (302, 62)), None);
        assert_eq!(hit(true, &variants, (635, 81)), None);
        assert_eq!(
            hit(true, &variants, (635, 575)),
            Some(Control::Slider(Voice(27), 635))
        );
        assert_eq!(
            preview(&config, &variants, 27).unwrap().unwrap().0,
            b"aok0003"
        );
        variants[27] = 1;
        variants[1] = 2;
        assert_eq!(hit(true, &variants, (700, 62)), Some(Control::Preview(1)));
        assert_eq!(
            preview(&config, &variants, 27).unwrap().unwrap().0,
            b"myu0077"
        );
        config.set_e1_setting(MuteMale, 1).unwrap();
        assert!(preview(&config, &variants, 27).unwrap().is_none());
        assert!(preview(&config, &variants, 1).unwrap().is_some());
    }
}
