//! E2 startup (42b440) and title (475340). Times are native timeGetTime deltas.
use crate::{Revision, save::Config};
use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Action {
    Start = 1,
    Load,
    Config,
    Extra,
    Exit,
}

impl Action {
    pub const ALL: [Self; 5] = [
        Self::Start,
        Self::Load,
        Self::Config,
        Self::Extra,
        Self::Exit,
    ];

    /// SetRect at 475230; PtInRect excludes the right and bottom edges.
    pub fn rect(self) -> [i32; 4] {
        let top = 380 + 40 * (self as i32 - 1);
        [
            330,
            top,
            470,
            if self == Self::Exit { 600 } else { top + 40 },
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Logo,
    Dissolve,
    WarningIn,
    Warning,
    WarningOut,
    TitleIn,
    Menu,
    Select(Action),
    TitleOut(Action),
    White(Action),
    Dispatched,
}

impl Phase {
    fn duration(self) -> Option<u32> {
        Some(match self {
            Self::Logo => 10_000,
            Self::Dissolve => 5_000,
            Self::WarningIn => 2_000,
            Self::Warning => 3_001, // 42c22f compares strictly greater than 3000.
            Self::WarningOut | Self::TitleIn => 1_000,
            Self::Select(_) => 500,
            Self::TitleOut(_) => 1_500,
            Self::White(_) => 2_500,
            Self::Menu | Self::Dispatched => return None,
        })
    }

    pub fn startup(self) -> bool {
        matches!(
            self,
            Self::Logo | Self::Dissolve | Self::WarningIn | Self::Warning | Self::WarningOut
        )
    }
}

#[derive(Debug)]
pub struct Menu {
    phase: Phase,
    time: u32,
    hover: Option<Action>,
    extra: bool,
    ending: bool,
    music: bool,
}

impl Menu {
    pub fn new(config: Option<&Config>) -> io::Result<Self> {
        let mut extra = false;
        let mut ending = false;
        let mut music = true;
        if let Some(config) = config {
            if config.revision() != Revision::E2 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            // 4758c6 sums eight bytes from 5b55ca6. Only 5b55ca8 selects ED art.
            for i in 0..8 {
                extra |= config.global(1, i)?;
            }
            ending = config.global(1, 2)?;
            music = config.as_bytes()[0x1e] != 1;
        }
        Ok(Self {
            phase: Phase::Logo,
            time: 0,
            hover: None,
            extra,
            ending,
            music,
        })
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn time(&self) -> u32 {
        self.time
    }
    pub fn hover(&self) -> Option<Action> {
        self.hover
    }
    pub fn ending(&self) -> bool {
        self.ending
    }

    pub fn bgm(&self) -> Option<&'static str> {
        if !self.music
            || self.phase.startup()
            || matches!(
                self.phase,
                Phase::TitleOut(_) | Phase::White(_) | Phase::Dispatched
            )
        {
            return None;
        }
        Some(if self.ending { "ama21" } else { "ama12" })
    }

    pub fn enabled(&self, action: Action) -> bool {
        self.extra || action != Action::Extra
    }

    pub fn point(&mut self, x: f32, y: f32) {
        let next = Action::ALL.into_iter().find(|&a| {
            let [l, t, r, b] = a.rect();
            self.enabled(a)
                && (l as f32..r as f32).contains(&x)
                && (t as f32..b as f32).contains(&y)
        });
        if self.hover != next {
            self.hover = next;
            if self.phase == Phase::Menu {
                self.time = 0;
            }
        }
    }

    pub fn navigate(&mut self, up: bool) {
        if self.phase != Phase::Menu {
            return;
        }
        let mut next = match self.hover {
            None if up => Action::Start,
            None => Action::Exit,
            Some(a) => Action::ALL[(a as usize + if up { 3 } else { 0 }) % 5],
        };
        if !self.enabled(next) {
            next = if up { Action::Config } else { Action::Exit };
        }
        self.hover = Some(next);
        self.time = 0;
    }

    /// Re-read progress after a script return or a settings change. Only
    /// the ending flag changes which bitmaps the renderer needs.
    pub fn reenter(&mut self, config: &Config) -> io::Result<bool> {
        let mut next = Self::new(Some(config))?;
        let changed = next.ending != self.ending;
        next.resume();
        *self = next;
        Ok(changed)
    }

    pub fn resume(&mut self) {
        self.time = 0;
        self.phase = Phase::TitleIn;
    }

    /// Returns true only on the native TitleD_001 sound edge (4763dc).
    pub fn confirm(&mut self) -> bool {
        if self.phase.startup() {
            self.resume();
        } else if self.phase == Phase::Menu {
            if let Some(action) = self.hover {
                self.time = 0;
                self.phase = Phase::Select(action);
                return true;
            }
        } else if matches!(
            self.phase,
            Phase::TitleIn | Phase::TitleOut(_) | Phase::White(_)
        ) {
            self.time = self.phase.duration().unwrap();
        }
        false
    }

    pub fn advance(&mut self, elapsed_ms: u32) -> Option<Action> {
        self.time = self.time.saturating_add(elapsed_ms);
        while let Some(duration) = self.phase.duration() {
            if self.time < duration {
                break;
            }
            self.time -= duration;
            self.phase = match self.phase {
                Phase::Logo => Phase::Dissolve,
                Phase::Dissolve => Phase::WarningIn,
                Phase::WarningIn => Phase::Warning,
                Phase::Warning => Phase::WarningOut,
                Phase::WarningOut => Phase::TitleIn,
                Phase::TitleIn => Phase::Menu,
                Phase::Select(a @ (Action::Start | Action::Exit)) => Phase::TitleOut(a),
                Phase::TitleOut(a) => Phase::White(a),
                Phase::Select(a) | Phase::White(a) => {
                    self.phase = Phase::Dispatched;
                    return Some(a);
                }
                Phase::Menu | Phase::Dispatched => unreachable!(),
            };
        }
        None
    }

    pub fn fast_forward(&mut self) {
        if self.phase.startup() {
            self.resume();
        } else if let Some(duration) = self.phase.duration() {
            self.time = duration;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_skip_does_not_activate_the_button_under_the_cursor() {
        let mut menu = Menu::new(None).unwrap();
        menu.point(330.0, 380.0);
        assert!(!menu.confirm());
        assert_eq!(menu.advance(1000), None);
        assert_eq!(menu.phase(), Phase::Menu);
        assert!(menu.confirm());
        assert_eq!(menu.advance(4499), None);
        assert_eq!(menu.advance(1), Some(Action::Start));
        assert_eq!(menu.advance(5000), None);
    }

    #[test]
    fn locked_extra_is_skipped_in_both_directions_and_rejects_clicks() {
        let mut menu = Menu::new(None).unwrap();
        menu.advance(22_001);
        menu.point(400.0, 500.0);
        assert!(!menu.confirm());
        menu.point(469.0, 599.0);
        assert_eq!(menu.hover(), Some(Action::Exit));
        menu.navigate(true);
        assert_eq!(menu.hover(), Some(Action::Config));
        menu.navigate(false);
        assert_eq!(menu.hover(), Some(Action::Exit));
        menu.point(470.0, 599.0);
        assert_eq!(menu.hover(), None);
    }

    #[test]
    fn returning_from_a_route_refreshes_unlocks_art_and_music() {
        let mut config = Config::initial(Revision::E2);
        let mut menu = Menu::new(Some(&config)).unwrap();
        assert!(!menu.enabled(Action::Extra));
        config.set_global(1, 0, true).unwrap();
        assert!(!menu.reenter(&config).unwrap());
        assert!(menu.enabled(Action::Extra));
        assert_eq!(menu.bgm(), Some("ama12"));
        config.set_global(1, 2, true).unwrap();
        assert!(menu.reenter(&config).unwrap());
        assert!(menu.ending());
        assert_eq!(menu.bgm(), Some("ama21"));
        config.raw_mut()[0x1e] = 1;
        assert!(!menu.reenter(&config).unwrap());
        assert_eq!(menu.bgm(), None);
    }
}
