//! E1 419C58: the outer dialog and its voice subdialog share one snapshot.
use crate::{Revision, control::Notebook, save::Config};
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
    CursorFollow,
    AutoSpeed,
    RightClick,
    CutVoice,
    Opacity,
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
            Voice(i) if i < 28 => (8 + i, 100),
            Voice(_) => return Err(io::ErrorKind::InvalidInput.into()),
            ScreenSwitchOff => (0x25, 1),
            ScreenEffectOff => (0x27, 1),
            CursorFollow => (0x2b, 1),
            AutoSpeed => (0x2c, 100),
            RightClick => (0x2e, 2),
            CutVoice => (0x2f, 1),
            Opacity => (0x30, 100),
        })
    }
}

pub struct Snapshot([u8; 0x31]);

// 4FD324 indexes the notebook's 45-byte portrait variant table (+94C).
pub const PEOPLE: [u8; 28] = [
    6, 2, 7, 11, 10, 9, 12, 5, 18, 21, 30, 29, 26, 27, 25, 13, 14, 16, 4, 17, 22, 19, 15, 20, 24,
    31, 23, 3,
];

// 509FC0, without the extension expected by the native file loader.
pub const PREVIEWS: [&[u8]; 28] = [
    b"kto0802", b"yuk0715", b"mto0273", b"toj0502", b"ori0245", b"ayu0159", b"nen0216", b"kaz0077",
    b"chi0115", b"koh0122", b"mio0052", b"sta0169", b"kyo0437", b"hat0440", b"nat0466", b"kus0066",
    b"sae0169", b"sin0118", b"syu0189", b"yas0072", b"tam0151", b"fum0092", b"zou0040", b"mur0057",
    b"uoz0646", b"yor0086", b"ryo0110", b"myu0077",
];

fn require_e1(config: &Config) -> io::Result<()> {
    if config.revision() != Revision::E1 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}

impl Config {
    pub fn e1_setting(&self, key: Setting) -> io::Result<u8> {
        require_e1(self)?;
        let (offset, max) = key.field()?;
        let value = self.as_bytes()[offset];
        if value > max {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(value)
    }

    pub fn set_e1_setting(&mut self, key: Setting, value: u8) -> io::Result<()> {
        require_e1(self)?;
        let (offset, max) = key.field()?;
        if value > max {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.raw_mut()[offset] = value;
        Ok(())
    }

    pub fn e1_settings_snapshot(&self) -> io::Result<Snapshot> {
        require_e1(self)?;
        let mut snapshot = Snapshot([0; 0x31]);
        snapshot.0.copy_from_slice(&self.as_bytes()[..0x31]);
        Ok(snapshot)
    }

    // 41DA20 / 41FA47: fullscreen is immediate and byte 24 is progress.
    pub fn restore_e1_settings(
        &mut self,
        snapshot: &Snapshot,
        voices_only: bool,
    ) -> io::Result<()> {
        require_e1(self)?;
        let bytes = self.raw_mut();
        bytes[8..0x24].copy_from_slice(&snapshot.0[8..0x24]);
        if !voices_only {
            bytes[1..8].copy_from_slice(&snapshot.0[1..8]);
            bytes[0x25..0x31].copy_from_slice(&snapshot.0[0x25..]);
        }
        Ok(())
    }

    // 41D5DD / 41F699.
    pub fn reset_e1_settings(&mut self, voices_only: bool) -> io::Result<()> {
        require_e1(self)?;
        let bytes = self.raw_mut();
        bytes[8..0x24].fill(50);
        if !voices_only {
            bytes[1..8].copy_from_slice(&[50, 0, 0, 50, 50, 0, 0]);
            bytes[0x25..0x2c].fill(0);
            bytes[0x2c..0x31].copy_from_slice(&[50, 0, 1, 1, 40]);
        }
        Ok(())
    }

    fn e1_gain(&self, offset: usize) -> f32 {
        f32::from(self.as_bytes()[offset].min(100)) / 100.0
    }

    pub fn e1_bgm_gain(&self) -> f32 {
        self.e1_gain(4)
    }

    pub fn e1_se_gain(&self) -> f32 {
        self.e1_gain(5)
    }

    pub fn e1_voice_gain(&self, stem: &[u8]) -> f32 {
        self.e1_voice_gain_for(stem, None)
    }

    // 475872..475929: the first 27 speakers have their own sliders. For
    // in-story voices the slider stays shared until the portrait is known.
    pub fn e1_voice_gain_for(&self, stem: &[u8], notebook: Option<&Notebook>) -> f32 {
        let prefix = stem.get(..3).unwrap_or(stem);
        let (slot, mute) = if let Some(i) = PREVIEWS[..27]
            .iter()
            .position(|name| name[..3].eq_ignore_ascii_case(prefix))
        {
            let hidden = notebook.is_some_and(|n| n.value(0x7a, PEOPLE[i]) == Some(0));
            (
                if hidden { 27 } else { i },
                Some(if i <= 14 { 7 } else { 6 }),
            )
        } else {
            const OTHERS: [&[u8]; 24] = [
                b"myu", b"mot", b"tea", b"joa", b"job", b"syo", b"ten", b"eki", b"kan", b"dka",
                b"dkb", b"kea", b"keb", b"zaa", b"zab", b"zac", b"kod", b"pos", b"aok", b"kig",
                b"ben", b"dai", b"roa", b"rob",
            ];
            let mute = OTHERS
                .iter()
                .position(|s| s.eq_ignore_ascii_case(prefix))
                .map(|i| if i <= 6 { 7 } else { 6 });
            (27, mute)
        };
        if mute.is_some_and(|i| self.as_bytes()[i] == 1) {
            return 0.0;
        }
        self.e1_gain(8 + slot)
    }
}

#[cfg(test)]
mod tests {
    use super::{Setting::*, *};

    #[test]
    fn nested_cancel_reverts_to_outer_snapshot_but_keeps_window_and_progress() {
        let mut c = Config::initial(Revision::E1);
        c.set_e1_setting(Voice(27), 80).unwrap();
        let entry = c.e1_settings_snapshot().unwrap();
        c.set_e1_setting(Fullscreen, 1).unwrap();
        c.set_e1_setting(RightClick, 2).unwrap();
        c.raw_mut()[0x24] = 3;
        c.set_read(33, true).unwrap();
        c.reset_e1_settings(true).unwrap();
        assert_eq!(c.e1_setting(Voice(27)).unwrap(), 50);
        c.restore_e1_settings(&entry, true).unwrap();
        assert_eq!(c.e1_setting(Voice(27)).unwrap(), 80);
        assert_eq!(c.e1_setting(RightClick).unwrap(), 2);
        c.restore_e1_settings(&entry, false).unwrap();
        assert_eq!(c.e1_setting(RightClick).unwrap(), 1);
        assert_eq!(c.as_bytes()[0], 1);
        assert_eq!(c.as_bytes()[0x24], 3);
        assert!(c.read(33).unwrap());
        assert!(c.set_e1_setting(Voice(28), 0).is_err());
        assert!(
            Config::initial(Revision::E2)
                .reset_e1_settings(false)
                .is_err()
        );
    }

    #[test]
    fn undiscovered_speaker_uses_shared_volume_but_keeps_gender_mute() {
        let mut c = Config::initial(Revision::E1);
        c.set_e1_setting(Voice(0), 25).unwrap();
        let n = Notebook::default();
        assert_eq!(c.e1_voice_gain_for(b"kto0802", Some(&n)), 0.5);
        assert_eq!(c.e1_voice_gain(b"kto0802"), 0.25);
        c.set_e1_setting(MuteFemale, 1).unwrap();
        assert_eq!(c.e1_voice_gain_for(b"kto0802", Some(&n)), 0.0);
        assert_eq!(c.e1_voice_gain(b"myu0077"), 0.0);
        assert_eq!(c.e1_voice_gain(b"aok0003"), 0.5);
    }
}
