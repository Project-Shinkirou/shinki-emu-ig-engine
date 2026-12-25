//! E2 Config.dat controls (05B55B40). Offsets are private to this revision.
use crate::{Revision, save::Config};
use std::io;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Setting {
    Fullscreen,
    TextSpeed,
    SkipAll,
    Bgm,
    Se,
    MuteMale,
    MuteFemale,
    Voice(usize),
    ScreenSwitchOff,
    ScreenEffectOff,
    SceneEffectOff,
    MuteBgm,
    MuteSe,
    MuteVoice,
    CursorFollow,
    AutoSpeed,
}

impl Setting {
    fn field(self) -> io::Result<(usize, u8)> {
        use Setting::*;
        Ok(match self {
            Fullscreen => (0, 1),
            TextSpeed => (1, 100),
            SkipAll => (2, 1),
            Bgm => (4, 100),
            Se => (5, 100),
            MuteMale => (6, 1),
            MuteFemale => (7, 1),
            Voice(i) if i < 18 => (8 + i, 100),
            Voice(_) => return Err(io::ErrorKind::InvalidInput.into()),
            ScreenSwitchOff => (0x1b, 1),
            ScreenEffectOff => (0x1c, 1),
            SceneEffectOff => (0x1d, 1),
            MuteBgm => (0x1e, 1),
            MuteSe => (0x1f, 1),
            MuteVoice => (0x20, 1),
            CursorFollow => (0x21, 1),
            AutoSpeed => (0x22, 100),
        })
    }
}

// 410A12 snapshots the settings once, including the otherwise unnamed bytes
// at 03 and 23. Neither 414BF9 nor 416992 restores fullscreen or byte 1A.
pub struct Snapshot([u8; 0x24]);

impl Config {
    fn require_e2(&self) -> io::Result<()> {
        if self.revision() != Revision::E2 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(())
    }

    pub fn setting(&self, key: Setting) -> io::Result<u8> {
        self.require_e2()?;
        let (offset, max) = key.field()?;
        let value = self.as_bytes()[offset];
        if value > max {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(value)
    }

    pub fn set_setting(&mut self, key: Setting, value: u8) -> io::Result<()> {
        self.require_e2()?;
        let (offset, max) = key.field()?;
        if value > max {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.raw_mut()[offset] = value;
        Ok(())
    }

    pub fn settings_snapshot(&self) -> io::Result<Snapshot> {
        self.require_e2()?;
        let mut snapshot = Snapshot([0; 0x24]);
        snapshot.0.copy_from_slice(&self.as_bytes()[..0x24]);
        Ok(snapshot)
    }

    /// The voice dialog shares the outer menu's snapshot (41886C, 419D43).
    pub fn restore_settings(&mut self, snapshot: &Snapshot, voices_only: bool) -> io::Result<()> {
        self.require_e2()?;
        let bytes = self.raw_mut();
        bytes[8..0x1a].copy_from_slice(&snapshot.0[8..0x1a]);
        if !voices_only {
            bytes[1..8].copy_from_slice(&snapshot.0[1..8]);
            bytes[0x1b..0x24].copy_from_slice(&snapshot.0[0x1b..]);
        }
        Ok(())
    }

    /// Setup Default (416372) and Default Volume (41950B).
    pub fn reset_settings(&mut self, voices_only: bool) -> io::Result<()> {
        self.require_e2()?;
        let bytes = self.raw_mut();
        bytes[8..0x1a].fill(50);
        if !voices_only {
            bytes[1..8].copy_from_slice(&[50, 0, 0, 50, 50, 0, 0]);
            bytes[0x1b..0x24].fill(0);
            bytes[0x22] = 50;
        }
        Ok(())
    }

    // 46EAB0: hundredths of a dB = 2000 log10(percent / 100).
    fn gain(&self, volume: usize, mute: usize) -> f32 {
        let data = self.as_bytes();
        if data[mute] != 0 {
            return 0.0;
        }
        f32::from(data[volume].min(100)) / 100.0
    }

    pub fn bgm_gain(&self) -> f32 {
        if self.revision() == Revision::E1 {
            return self.e1_bgm_gain();
        }
        self.gain(4, 0x1e)
    }
    pub fn se_gain(&self) -> f32 {
        if self.revision() == Revision::E1 {
            return self.e1_se_gain();
        }
        self.gain(5, 0x1f)
    }

    pub fn voice_gain(&self, stem: &[u8]) -> f32 {
        if self.revision() != Revision::E2 {
            return self.e1_voice_gain(stem);
        }
        let (slot, mute) = voice_slot(stem);
        if mute.is_some_and(|offset| self.as_bytes()[offset] == 1) {
            return 0.0;
        }
        self.gain(8 + slot, 0x20)
    }
}

// 445230 compares the first three bytes against 4CAE84, then 4CAECC.
// The latter table uses the shared last slider but retains sex-specific mute.
fn voice_slot(stem: &[u8]) -> (usize, Option<usize>) {
    const MAIN: [&[u8; 3]; 17] = [
        b"kad", b"hat", b"nan", b"tok", b"uja", b"tou", b"tak", b"rin", b"oto", b"sis", b"koy",
        b"ser", b"syu", b"ari", b"aka", b"yag", b"kei",
    ];
    const OTHER: [&[u8; 3]; 11] = [
        b"oba", b"yur", b"ryo", b"cod", b"cin", b"kea", b"oya", b"ten", b"ita", b"yaa", b"yab",
    ];
    let Some(prefix) = stem.get(..3) else {
        return (17, None);
    };
    // 48FF60 compares without regard to ASCII letter case.
    let matches = |id: &&[u8; 3]| prefix.eq_ignore_ascii_case(*id);
    // 41809B treats the final preview as female, unlike unknown story stems.
    if prefix.eq_ignore_ascii_case(b"che")
        && let [b'0', a @ b'0'..=b'1', b @ b'0'..=b'9', rest @ ..] = &stem[3..]
        && (rest.is_empty() || rest.eq_ignore_ascii_case(b".ogg"))
    {
        let number = (*a - b'0') * 10 + (*b - b'0');
        if (1..=18).contains(&number) {
            return (
                usize::from(number - 1),
                Some(if (13..=17).contains(&number) { 6 } else { 7 }),
            );
        }
    }
    if let Some(i) = MAIN.iter().position(matches) {
        return (i, Some(if i < 12 { 7 } else { 6 }));
    }
    (
        17,
        OTHER
            .iter()
            .position(matches)
            .map(|i| if i < 3 { 7 } else { 6 }),
    )
}

#[cfg(test)]
mod tests {
    use super::{Config, Revision, Setting::*};

    #[test]
    fn invalid_controls_never_write_neighboring_data() {
        let mut config = Config::initial(Revision::E2);
        let original = config.clone();
        for (key, value) in [
            (Voice(18), 1),
            (Voice(usize::MAX), 0),
            (Bgm, 101),
            (SkipAll, 2),
        ] {
            assert!(config.set_setting(key, value).is_err());
        }
        assert_eq!(config.as_bytes(), original.as_bytes());
        assert!(Config::initial(Revision::E1).reset_settings(false).is_err());
    }

    #[test]
    fn cancel_restores_only_native_fields() {
        let mut c = Config::initial(Revision::E2);
        c.set_setting(Voice(17), 85).unwrap();
        c.set_setting(TextSpeed, 92).unwrap();
        let saved = c.settings_snapshot().unwrap();
        c.set_setting(Fullscreen, 1).unwrap();
        c.raw_mut()[0x1a] = 2;
        c.set_global(0, 1, true).unwrap();
        c.reset_settings(false).unwrap();
        c.restore_settings(&saved, true).unwrap();
        assert_eq!(c.as_bytes()[0x19], 85);
        assert_eq!(c.setting(TextSpeed).unwrap(), 50);
        c.restore_settings(&saved, false).unwrap();
        assert_eq!(c.setting(TextSpeed).unwrap(), 92);
        assert_eq!(c.setting(Fullscreen).unwrap(), 1);
        assert_eq!(c.as_bytes()[0x1a], 2);
        assert!(c.global(0, 1).unwrap());
    }

    #[test]
    fn previews_and_other_voices_share_volume_not_mute_group() {
        let mut c = Config::initial(Revision::E2);
        c.set_setting(Voice(12), 25).unwrap();
        c.set_setting(Voice(17), 75).unwrap();
        c.set_setting(MuteFemale, 1).unwrap();
        assert_eq!(c.voice_gain(b"CHE013.OGG"), 0.25);
        assert_eq!(c.voice_gain(b"Syu100"), 0.25);
        assert_eq!(c.voice_gain(b"RYO100"), 0.0);
        assert_eq!(c.voice_gain(b"che018"), 0.0);
        assert_eq!(c.voice_gain(b"cod001"), 0.75);
        assert_eq!(c.voice_gain(b"unknown"), 0.75);
        c.set_setting(MuteVoice, 1).unwrap();
        assert_eq!(c.voice_gain(b"cod001"), 0.0);
        assert_eq!(c.bgm_gain(), 0.5);
        c.set_setting(MuteSe, 1).unwrap();
        assert_eq!(c.se_gain(), 0.0);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Playback {
    #[default]
    Manual,
    Skip,
    Auto,
}

impl Playback {
    pub fn hit(&mut self, full: bool, x: f32, y: f32) -> bool {
        let inside = |l, r, t, b| (l..r).contains(&x) && (t..b).contains(&y);
        let (skip, auto) = if full {
            (
                inside(461., 499., 514., 552.),
                inside(500., 543., 514., 552.),
            )
        } else {
            (
                inside(500., 542., 443., 472.),
                inside(531., 591., 447., 470.),
            )
        };
        let button = if skip {
            Self::Skip
        } else if auto {
            Self::Auto
        } else {
            return false;
        };
        *self = if *self == button {
            Self::Manual
        } else {
            button
        };
        true
    }
    pub fn advance(
        &mut self,
        config: &Config,
        can_skip: bool,
        elapsed: u64,
        voice: Option<bool>,
    ) -> bool {
        match self {
            Self::Manual => false,
            Self::Skip => {
                if !can_skip {
                    *self = Self::Manual;
                }
                can_skip
            }
            Self::Auto => match voice {
                Some(playing) => !playing,
                None => match config.revision() {
                    Revision::E1 => config.e1_setting(crate::e1_settings::Setting::AutoSpeed),
                    Revision::E2 => config.setting(Setting::AutoSpeed),
                }
                .is_ok_and(|speed| elapsed > 30 * u64::from(100 - speed)),
            },
        }
    }
}

#[test]
fn playback_hit_priority_auto_timer_and_read_boundary() {
    let mut mode = Playback::Manual;
    let mut cfg = Config::initial(Revision::E2);
    cfg.set_setting(Setting::AutoSpeed, 90).unwrap();
    assert!(mode.hit(false, 531., 450.));
    assert_eq!(mode, Playback::Skip);
    assert!(!mode.advance(&cfg, false, 0, None));
    assert_eq!(mode, Playback::Manual);
    assert!(mode.hit(false, 542., 450.));
    assert!(!mode.advance(&cfg, false, 300, None));
    assert!(mode.advance(&cfg, false, 301, None));
    assert!(!mode.advance(&cfg, true, 301, Some(true)));
    assert!(mode.advance(&cfg, false, 0, Some(false)));
    assert!(mode.hit(true, 500., 514.));
    assert_eq!(mode, Playback::Manual);
    assert!(mode.hit(true, 461., 514.));
    assert!(mode.advance(&cfg, true, 0, None));
}
