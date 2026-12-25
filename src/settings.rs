//! E2 Config Menu (410C70). The two dialogs share the opening Config.dat snapshot.
use crate::{Archive, render::surface};
use roukaku_media_core::{
    BlendMode, CpuRendererProvider, HeadlessRenderer, RectI, RenderTargetFormat,
    Renderer2DProvider, RendererCreateRequest, SceneCommand, TextureFrame,
};
use shinki_emu_sdk::runtime::{KeyCode, KeyState, PointerButton, RuntimeEvent};
use std::{io, path::Path, sync::Arc};
use system_epsilon::{
    save::Config,
    settings::{Setting, Setting::*, Snapshot},
};

type Frame = Arc<Vec<u8>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Control {
    Slider(Setting),
    Radio(Setting, u8),
    Preview(usize),
    Voices,
    Reset,
    Ok,
    Cancel,
}

// 410631..410946: PtInRect excludes right/bottom. Checkmark anchors differ
// from hit origins and pitches (411365..41157D).
const SWITCHES: [(Setting, i32, i32, i32, i32, i32, i32); 8] = [
    (SkipAll, 129, 270, 383, 128, 376, 141),
    (CursorFollow, 115, 257, 510, 114, 504, 141),
    (SceneEffectOff, 535, 622, 138, 533, 135, 88),
    (ScreenEffectOff, 535, 622, 172, 533, 169, 88),
    (ScreenSwitchOff, 535, 622, 206, 533, 203, 88),
    (Fullscreen, 464, 606, 338, 463, 333, 142),
    (MuteFemale, 404, 481, 506, 403, 501, 77),
    (MuteMale, 566, 640, 507, 565, 501, 74),
];
const SLIDERS: [(Setting, i32, i32, i32); 4] = [
    (Se, 87, 290, 149),
    (Bgm, 87, 290, 188),
    (TextSpeed, 70, 283, 312),
    (AutoSpeed, 70, 283, 345),
];
const VOICE_X: [i32; 3] = [71, 274, 477];
const VOICE_Y: [i32; 6] = [176, 246, 313, 380, 448, 517];
const TEST_X: [i32; 3] = [161, 366, 586];

fn hit(voices: bool, x: i32, y: i32) -> Option<Control> {
    use Control::*;
    let inside = |l, t, r, b| (l..r).contains(&x) && (t..b).contains(&y);
    if voices {
        for (i, left) in TEST_X.into_iter().enumerate() {
            for (j, top) in VOICE_Y.into_iter().enumerate() {
                let test = 141 + j as i32 * 68;
                if inside(left, test, left + 80, test + 30) {
                    return Some(Preview(i * 6 + j));
                }
                let knob = VOICE_X[i];
                if inside(knob + 4, top, knob + 134, top + 10) {
                    return Some(Slider(Voice(i * 6 + j)));
                }
            }
        }
        if inside(371, 551, 479, 570) {
            return Some(Reset);
        }
        if inside(492, 550, 564, 570) {
            return Some(Ok);
        }
        if inside(578, 550, 650, 570) {
            return Some(Cancel);
        }
    } else {
        if inside(680, 80, 800, 126) {
            return Some(Reset);
        }
        if inside(700, 506, 776, 534) {
            return Some(Ok);
        }
        if inside(700, 548, 776, 576) {
            return Some(Cancel);
        }
        if inside(455, 545, 570, 565) {
            return Some(Voices);
        }
        for (key, l, r, t) in SLIDERS {
            if inside(l, t, r, t + 15) {
                return Some(Slider(key));
            }
        }
        for (key, a, b, top, ..) in SWITCHES {
            if inside(a, top, a + 20, top + 20) {
                return Some(Radio(key, 0));
            }
            if inside(b, top, b + 20, top + 20) {
                return Some(Radio(key, 1));
            }
        }
    }
    None
}

fn percent(key: Setting, x: i32) -> u8 {
    let (left, span) = match key {
        Voice(i) => (VOICE_X[i / 6] + 4, 128),
        TextSpeed | AutoSpeed => (78, 201),
        _ => (87, 201),
    };
    ((x.clamp(left, left + span) - left) * 100 / span) as u8
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Transition {
    Enter,
    Press(Control),
    OpenVoices,
    CloseVoices,
    Leave,
}

impl Transition {
    fn duration(self) -> u32 {
        match self {
            Self::Enter => 800,
            // 416052/416A8B use different divisors for the two half-pulses.
            Self::Press(Control::Voices) => 300,
            Self::Press(_) => 400,
            Self::OpenVoices | Self::CloseVoices => 500,
            Self::Leave => 750,
        }
    }
}

pub(crate) struct Menu {
    snapshot: Snapshot,
    cpu: HeadlessRenderer,
    commands: Vec<SceneCommand>,
    backdrop: bool,
    voices: bool,
    transition: Option<Transition>,
    time: u32,
    point: (i32, i32),
    hover: Option<Control>,
    held: bool,
    drag_ms: u32,
    sample_ms: u32,
    sample_x: i32,
    sound: Option<&'static str>,
    preview: Option<usize>,
    dirty: bool,
}

fn error(e: io::Error) -> String {
    format!("E2 Config.dat settings: {e}")
}

impl Menu {
    pub(crate) fn new(root: &Path, config: &Config) -> Result<Self, String> {
        let snapshot = config.settings_snapshot().map_err(error)?;
        let mut archive = Archive::open_images(root, "system.dat")
            .map_err(|e| format!("E2 settings system.dat: {e}"))?;
        let mut commands = Vec::with_capacity(108);
        for (id, name, w, h) in [
            ("base", "config_base.bmp", 800, 600),
            ("panels", "config_p.bmp", 1968, 164),
            ("controls", "config_p2.bmp", 296, 386),
            ("digits", "0123456789_1.bmp", 110, 12),
            ("voices", "VoiceCharBase.bmp", 663, 504),
            ("small", "0123456789_2.bmp", 88, 9),
        ] {
            let frame = archive
                .entry(name.as_bytes())
                .and_then(|input| surface(input, w, h, false))
                .map_err(|e| format!("E2 settings system.dat/{name}: {e}"))?;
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
                profile: "epsilon-settings".into(),
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            snapshot,
            cpu,
            commands,
            backdrop: false,
            voices: false,
            transition: Some(Transition::Enter),
            time: 0,
            point: (-1, -1),
            hover: None,
            held: false,
            drag_ms: 0,
            sample_ms: 0,
            sample_x: 0,
            sound: None,
            preview: None,
            dirty: true,
        })
    }

    pub(crate) fn set_backdrop(&mut self, image: &Frame) -> Result<(), String> {
        let frame =
            TextureFrame::from_vec(800, 600, image.as_ref().clone()).map_err(|e| e.to_string())?;
        self.commands.push(SceneCommand::UploadTexture {
            resource_id: "backdrop".into(),
            frame,
        });
        self.backdrop = true;
        Ok(())
    }

    pub(crate) fn take_preview(&mut self) -> Option<usize> {
        self.preview.take()
    }
    pub(crate) fn take_selection_sound(&mut self) -> Option<&'static str> {
        self.sound.take()
    }

    fn start(&mut self, transition: Transition) {
        self.transition = Some(transition);
        self.time = 0;
        self.held = false;
        self.hover = None;
        self.dirty = true;
    }

    fn advance(&mut self, elapsed: u32, config: &mut Config) -> io::Result<bool> {
        let Some(transition) = self.transition else {
            return Ok(false);
        };
        self.time = self.time.saturating_add(elapsed);
        self.dirty = true;
        // 41A3FC maps Config +1B to the dispatcher's transition inhibit byte.
        if self.time < transition.duration() && config.setting(ScreenSwitchOff)? == 0 {
            return Ok(false);
        }
        self.transition = None;
        match transition {
            Transition::Enter => (),
            Transition::Leave => return Ok(true),
            Transition::OpenVoices => self.voices = true,
            Transition::CloseVoices => self.voices = false,
            Transition::Press(control) => match control {
                Control::Reset => config.reset_settings(self.voices)?,
                Control::Voices => self.start(Transition::OpenVoices),
                Control::Cancel | Control::Ok => {
                    if control == Control::Cancel {
                        config.restore_settings(&self.snapshot, self.voices)?;
                    }
                    self.start(if self.voices {
                        Transition::CloseVoices
                    } else {
                        Transition::Leave
                    });
                }
                _ => unreachable!(),
            },
        }
        if self.transition.is_none() {
            self.hover = hit(self.voices, self.point.0, self.point.1);
        }
        Ok(false)
    }

    fn press(&mut self, config: &mut Config) -> io::Result<()> {
        let Some(control) = self.hover else {
            return Ok(());
        };
        self.dirty = true;
        match control {
            Control::Slider(key) => {
                self.held = true;
                config.set_setting(key, percent(key, self.point.0))?;
            }
            Control::Radio(key, value) => {
                config.set_setting(key, value)?;
                self.sound = Some("sys_f003");
            }
            Control::Preview(i) => {
                let mute = if (12..17).contains(&i) {
                    MuteMale
                } else {
                    MuteFemale
                };
                if config.setting(mute)? == 0 {
                    self.preview = Some(i);
                }
            }
            _ => {
                self.sound = Some(if control == Control::Reset && !self.voices {
                    "sys_010"
                } else {
                    "sys_a002"
                });
                self.start(Transition::Press(control));
            }
        }
        Ok(())
    }

    pub(crate) fn tick(
        &mut self,
        elapsed_ms: u32,
        input: &[RuntimeEvent],
        config: &mut Config,
    ) -> Result<(Option<Frame>, bool), String> {
        if self.advance(elapsed_ms, config).map_err(error)? {
            return Ok((None, true));
        }
        self.drag_ms = self.drag_ms.saturating_add(elapsed_ms);
        for event in input {
            match *event {
                RuntimeEvent::PointerMove { x, y } => {
                    let old_x = self.point.0;
                    self.point = (x as i32, y as i32);
                    if self.transition.is_some() {
                        continue;
                    }
                    let next = hit(self.voices, self.point.0, self.point.1);
                    self.dirty |= self.hover != next;
                    self.hover = next;
                    if self.held
                        && old_x != self.point.0
                        && matches!(next, Some(Control::Slider(_)))
                    {
                        self.press(config).map_err(error)?;
                        if self.drag_ms > 100 {
                            self.drag_ms = 0;
                            self.sound = Some("sys_e002");
                        }
                    }
                }
                RuntimeEvent::WindowFocused { focused: false }
                | RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Released,
                } => self.held = false,
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Pressed,
                }
                | RuntimeEvent::Key {
                    code: KeyCode::Enter | KeyCode::NumpadEnter,
                    state: KeyState::Pressed,
                    ..
                } if self.transition.is_none() => self.press(config).map_err(error)?,
                RuntimeEvent::PointerButton {
                    button: PointerButton::Secondary,
                    state: KeyState::Pressed,
                }
                | RuntimeEvent::Key {
                    code: KeyCode::Escape,
                    state: KeyState::Pressed,
                    ..
                } if self.transition.is_none() => {
                    config
                        .restore_settings(&self.snapshot, self.voices)
                        .map_err(error)?;
                    self.start(if self.voices {
                        Transition::CloseVoices
                    } else {
                        Transition::Leave
                    });
                }
                _ => (),
            }
        }
        while self.transition.is_some() && config.setting(ScreenSwitchOff).map_err(error)? != 0 {
            if self.advance(0, config).map_err(error)? {
                return Ok((None, true));
            }
        }
        if let Some(Control::Slider(key @ (TextSpeed | AutoSpeed))) = self.hover {
            self.sample_ms = self.sample_ms.saturating_add(elapsed_ms);
            if self.sample_ms > 16 {
                self.sample_ms = 0;
                self.sample_x += 1 + i32::from(config.setting(key).map_err(error)? >> 3);
                if self.sample_x > 194 {
                    self.sample_x = 0;
                }
                self.dirty = true;
            }
        }
        if !self.dirty {
            return Ok((None, false));
        }
        let c = &mut self.commands;
        let full = RectI::new(0, 0, 800, 600);
        c.push(SceneCommand::clear([0, 0, 0, 255]));
        if self.backdrop {
            sprite(c, "backdrop", full, 0, 0, 1.0);
        }
        sprite(c, "base", full, 0, 0, 1.0);
        let progress = self
            .transition
            .map_or(0.0, |t| self.time as f32 / t.duration() as f32);
        let pulse = if self.transition == Some(Transition::Press(Control::Voices)) {
            (self.time as f32 / 200.0).min((300 - self.time) as f32 / 100.0) * (128.0 / 255.0)
        } else {
            (progress * 2.0).min(2.0 - progress * 2.0)
        };
        let active = if let Some(Transition::Press(key)) = self.transition {
            Some(key)
        } else {
            self.hover
        };
        let voice_alpha = match self.transition {
            Some(Transition::OpenVoices) => progress,
            Some(Transition::CloseVoices) => 1.0 - progress,
            _ => {
                if self.voices {
                    1.0
                } else {
                    0.0
                }
            }
        };
        if self.transition == Some(Transition::OpenVoices) && self.time == 0 {
            // 416E20 saves the composed outer menu. Blending the individual
            // controls instead would show the old panel through the new one.
            main_controls(c, config, None, 0.0, self.sample_x).map_err(error)?;
            let captured = self.cpu.capture_frame(c).map_err(|e| e.to_string())?;
            let frame =
                TextureFrame::from_vec(800, 600, captured.bytes).map_err(|e| e.to_string())?;
            c.clear();
            c.push(SceneCommand::UploadTexture {
                resource_id: "outer".into(),
                frame,
            });
            sprite(c, "outer", full, 0, 0, 1.0);
        } else if voice_alpha > 0.0 {
            voice_controls(c, config, active, pulse).map_err(error)?;
            if voice_alpha < 1.0 {
                sprite(c, "outer", full, 0, 0, 1.0 - voice_alpha);
            }
        } else {
            main_controls(c, config, active, pulse, self.sample_x).map_err(error)?;
        }
        if self.transition == Some(Transition::Enter) && self.backdrop {
            sprite(c, "backdrop", full, 0, 0, 1.0 - progress);
        } else if self.transition == Some(Transition::Leave) {
            c.push(SceneCommand::rect(
                "out",
                0,
                0,
                800,
                600,
                [0, 0, 0, (progress * 255.0) as u8],
            ));
        }
        let frame = self.cpu.capture_frame(c).map_err(|e| e.to_string())?;
        c.clear();
        self.dirty = false;
        Ok((Some(Arc::new(frame.bytes)), false))
    }
}

fn sprite(c: &mut Vec<SceneCommand>, id: &str, src: RectI, x: i32, y: i32, opacity: f32) {
    if opacity <= 0.0 {
        return;
    }
    c.push(SceneCommand::Sprite {
        id: format!("{id}-{x}-{y}-{}", src.y),
        texture_id: id.into(),
        source: Some(src),
        destination: RectI::new(x, y, src.width, src.height),
        opacity,
        blend: BlendMode::Alpha,
    });
}

fn number(c: &mut Vec<SceneCommand>, value: u8, x: i32, y: i32, small: bool) {
    let (id, w, h, spacing) = if small {
        ("small", 8, 9, 6)
    } else {
        ("digits", 10, 12, 7)
    };
    for (div, offset) in [(100, 2), (10, 1), (1, 0)] {
        if value < div && div > 1 {
            continue;
        }
        let digit = i32::from(value / div % 10);
        sprite(
            c,
            id,
            RectI::new(digit * w, 0, w as u32, h),
            x - offset * spacing,
            y,
            1.0,
        );
    }
}

fn main_controls(
    c: &mut Vec<SceneCommand>,
    config: &Config,
    active: Option<Control>,
    pulse: f32,
    sample: i32,
) -> io::Result<()> {
    for i in 0..6 {
        sprite(
            c,
            "panels",
            RectI::new(i * 328, 0, 328, 163),
            10 + i / 3 * 336,
            82 + i % 3 * 172,
            1.0,
        );
    }
    let reset = active == Some(Control::Reset);
    let (sx, x, width) = if reset {
        (134, 674, 126)
    } else {
        (0, 670, 130)
    };
    sprite(c, "controls", RectI::new(sx, 0, width, 80), x, 60, 1.0);
    for (button, sx, y) in [(Control::Ok, 0, 494), (Control::Cancel, 104, 534)] {
        let on = active == Some(button);
        sprite(
            c,
            "controls",
            RectI::new(sx, if on { 132 } else { 80 }, 104, 52),
            686,
            y,
            1.0,
        );
        if on {
            sprite(c, "controls", RectI::new(sx, 184, 104, 52), 686, y, pulse);
        }
    }
    for (key, _, _, y) in SLIDERS {
        let value = config.setting(key)?;
        let audio = matches!(key, Se | Bgm);
        let on = active == Some(Control::Slider(key));
        if on && !audio {
            let angle = (sample * 180 / 194) as f32;
            let opacity = (angle.to_radians().sin() * 640.0 / 255.0).min(1.0);
            sprite(
                c,
                "controls",
                RectI::new(208, 130, 13, 7),
                80 + sample,
                y + 4,
                opacity,
            );
        }
        let x = if audio { 80 } else { 71 } + i32::from(value) * 201 / 100;
        sprite(
            c,
            "controls",
            RectI::new(
                if on { 223 } else { 208 },
                if !audio && !on { 115 } else { 100 },
                15,
                15,
            ),
            x,
            y,
            1.0,
        );
        if audio {
            number(c, value, 309, if key == Se { 151 } else { 191 }, false);
        }
    }
    for (key, a, b, top, x, y, pitch) in SWITCHES {
        let value = config.setting(key)?;
        sprite(
            c,
            "controls",
            RectI::new(208, 80, 30, 20),
            x + pitch * i32::from(value),
            y,
            1.0,
        );
        if let Some(Control::Radio(k, v)) = active
            && key == k
            && v != value
        {
            sprite(
                c,
                "controls",
                RectI::new(238, 80, 20, 20),
                if v == 0 { a } else { b },
                if key == SkipAll { 381 } else { top },
                1.0,
            );
        }
    }
    if active == Some(Control::Voices) {
        sprite(c, "controls", RectI::new(0, 236, 130, 48), 446, 531, 1.0);
        sprite(
            c,
            "controls",
            RectI::new(130, 236, 130, 48),
            446,
            531,
            pulse,
        );
    }
    Ok(())
}

fn voice_controls(
    c: &mut Vec<SceneCommand>,
    config: &Config,
    active: Option<Control>,
    pulse: f32,
) -> io::Result<()> {
    sprite(c, "voices", RectI::new(0, 0, 663, 504), 10, 82, 1.0);
    for i in 0..18 {
        let (col, row) = (i / 6, i % 6);
        let value = config.setting(Voice(i))?;
        let x = VOICE_X[col];
        let y = row as i32 * 68;
        let knob = if active == Some(Control::Slider(Voice(i))) {
            243
        } else {
            232
        };
        sprite(
            c,
            "controls",
            RectI::new(knob, 130, 11, 10),
            x + i32::from(value) * 128 / 100,
            VOICE_Y[row],
            1.0,
        );
        let test = if active == Some(Control::Preview(i)) {
            170
        } else {
            140
        };
        sprite(
            c,
            "controls",
            RectI::new(208, test, 80, 30),
            TEST_X[col],
            141 + y,
            1.0,
        );
        number(c, value, x + 153, 177 + y, true);
    }
    sprite(c, "controls", RectI::new(0, 284, 296, 30), 362, 544, 1.0);
    for (button, sx, width) in [
        (Control::Reset, 0, 123),
        (Control::Ok, 123, 86),
        (Control::Cancel, 209, 86),
    ] {
        if active == Some(button) {
            sprite(
                c,
                "controls",
                RectI::new(sx, 318, width, 34),
                362 + sx,
                544,
                1.0,
            );
            sprite(
                c,
                "controls",
                RectI::new(sx, 352, width, 34),
                362 + sx,
                544,
                pulse,
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_rectangles_are_half_open_and_column_major() {
        assert_eq!(hit(false, 129, 383), Some(Control::Radio(SkipAll, 0)));
        assert_eq!(hit(false, 149, 383), None);
        assert_eq!(hit(false, 640, 507), Some(Control::Radio(MuteMale, 1)));
        assert_eq!(hit(false, 776, 506), None);
        assert_eq!(hit(true, 366, 141), Some(Control::Preview(6)));
        assert_eq!(hit(true, 481, 517), Some(Control::Slider(Voice(17))));
        assert_eq!(hit(true, 481, 527), None);
    }

    #[test]
    fn endpoint_padding_and_floor_quantization() {
        assert_eq!(percent(TextSpeed, 70), 0);
        assert_eq!(percent(TextSpeed, 282), 100);
        assert_eq!(percent(Bgm, 187), 49);
        assert_eq!(percent(Bgm, 188), 50);
        assert_eq!(percent(Voice(11), 342), 50);
        assert_eq!(percent(Voice(17), 609), 100);
    }
}
