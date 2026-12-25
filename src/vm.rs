//! Experimental interpreter for plain, prevalidated instruction streams.
//! No implicit engine selection or fallback for unknown commands.
use std::collections::BTreeMap;
use system_epsilon::{
    Revision,
    control::{Instruction, State},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    E1,
    E2,
    O1,
}

impl Dialect {
    pub const fn epsilon(self) -> Option<Revision> {
        match self {
            Self::E1 => Some(Revision::E1),
            Self::E2 => Some(Revision::E2),
            Self::O1 => None,
        }
    }

    pub(crate) const fn register_count(self) -> usize {
        match self {
            Self::E1 => Revision::E1.register_count(),
            Self::E2 => Revision::E2.register_count(),
            Self::O1 => system_omega::REGISTER_COUNT,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Fault {
    pub dialect: Dialect,
    pub script: usize,
    pub tag: Option<u8>,
    pub pc: usize,
    pub reason: &'static str,
}

#[derive(Debug)]
enum Op<'a> {
    Return,
    Control(Instruction),
    Omega(system_omega::control::Command),
    OmegaDispatch(&'a [u8; 80]),
    OmegaStage(system_omega::scene::Command<'a>),
    OmegaAudio(system_omega::audio::Command<'a>),
    OmegaWaitEffect(u8),
    OmegaPresent(u32),
    OmegaMovie(system_omega::control::Movie),
    OmegaCredits(system_omega::credits::Credits),
    LilyFeedback(u8),
    OmegaMotion(system_omega::motion::Command),
    OmegaOverlay(Option<system_omega::scene::Overlay>),
    OmegaFlash(system_omega::scene::Flash),
    OmegaIcon(u8, system_omega::scene::Icon),
    OmegaWindow(system_omega::scene::Window),
    RemoveOmegaActor(u8),
    Audio(system_epsilon::audio::Command<'a>),
    Layers(system_epsilon::layers::Command<'a>),
    Presentation(Presentation),
    Narration(system_epsilon::narration::Command<'a>),
    Scene(system_epsilon::Scene),
    LineId(u32),
    Unsupported,
    Text(u8, &'a [u8]),
    HistoryOnly(&'a [u8]),
    Music(&'a [u8], bool),
    Effect(u8, &'a [u8], bool),
    StopMusic,
    Wait(u32),
    ClickWait(bool),
    Begin,
    Option(usize, &'a [u8]),
    Present(u16),
    Transfer(u8, &'a [u8]),
    Set(usize, i32),
    Add(usize, i32),
    Branch(usize, i32, usize, fn(i32, i32) -> bool),
    Jump(usize),
}
#[derive(Debug)]
pub struct Program<'a> {
    code: BTreeMap<usize, (usize, Op<'a>)>,
    dialect: Dialect,
    script: usize,
    bytes: &'a [u8],
}
fn string(raw: &[u8]) -> &[u8] {
    raw.split(|&c| c == 0).next().unwrap_or_default()
}
impl<'a> Program<'a> {
    fn fault(&self, pc: usize, reason: &'static str) -> Fault {
        Fault {
            dialect: self.dialect,
            script: self.script,
            pc,
            tag: self.bytes.get(pc).copied(),
            reason,
        }
    }

    pub fn parse(dialect: Dialect, script: usize, bytes: &'a [u8]) -> Result<Self, Fault> {
        let mut pc = 0;
        let mut program = Self {
            code: BTreeMap::new(),
            dialect,
            script,
            bytes,
        };
        if bytes.is_empty() {
            return Err(program.fault(pc, "empty script"));
        }
        while pc < bytes.len() {
            let fail = |reason| program.fault(pc, reason);
            let rest = &bytes[pc..];
            let h = rest.get(..4).ok_or_else(|| fail("short instruction"))?;
            let tag = h[0];
            let arg = u16::from_le_bytes([h[2], h[3]]);
            let fixed = usize::from(h[1]);
            let len = match (tag, fixed) {
                (0x00 | 0x02, 4) => usize::from(h[3]),
                (0x01, 4) if dialect == Dialect::O1 => 0,
                (0x3f, 4) if dialect == Dialect::O1 && h[2] == 0 && h[3] < 255 => usize::from(h[3]),
                (0x04 | 0x05 | 0x0d, 8) | (0x06..=0x0b, 16) => 0,
                (0x1b, 4) if h[3] == 0 => 0,
                (0x1c, 4) if arg == 0 => 0,
                (0x1d, 8) => match dialect {
                    Dialect::O1 => system_omega::choice_length(h[2], h[3]),
                    Dialect::E1 | Dialect::E2 => system_epsilon::choice_length(h[2], h[3]),
                }
                .ok_or_else(|| fail("unsupported choice length or mode"))?,
                (
                    0x1e
                    | 0x21
                    | 0x33
                    | 0x36
                    | 0x40
                    | 0x57
                    | 0x59
                    | 0x5b
                    | 0x5e
                    | 0x61
                    | 0x66..=0x6b
                    | 0x6e
                    | 0x78
                    | 0x79
                    | 0x7b..=0x7d
                    | 0xba
                    | 0xb8
                    | 0xb9,
                    4,
                )
                | (0x3b | 0x5f | 0x64, 8)
                | (0x60, 84)
                | (0x0c, 8)
                    if dialect == Dialect::O1 =>
                {
                    0
                }
                (0xb6 | 0x4c, 4) | (0x4d, 8) if dialect == Dialect::O1 => 0,
                (0xb0, 4) | (0xb1, 20) if dialect == Dialect::O1 && h[2] < 10 => 0,
                (0xb7, 4) if dialect == Dialect::O1 => 0,
                (0x83, 8) if dialect == Dialect::O1 => 0,
                (0x84, 4) if dialect == Dialect::O1 && h[2] < 3 => 0,
                (0x24 | 0x25 | 0x27..=0x2a | 0x2c | 0x2d, _) if dialect == Dialect::O1 => {
                    system_omega::audio::payload(rest)
                        .ok_or_else(|| fail("invalid Omega audio header"))?
                }
                (0x0f | 0x10 | 0x12 | 0x9c | 0xae | 0xb4, 4) if dialect == Dialect::O1 => {
                    usize::from(h[3])
                }
                (0x11 | 0x13 | 0x16, 8) if dialect == Dialect::O1 => 0,
                (0xb2, 8) if dialect == Dialect::O1 => 0,
                (0xb3, 4) if dialect == Dialect::O1 => 0,
                (0x14, 8) if dialect == Dialect::O1 && arg == 0 => 0,
                (0x48, 4) if dialect == Dialect::O1 && h[2] < 10 && h[3] == 0 => 0,
                (0x81, 28) | (0xaf, 4) if dialect == Dialect::O1 => 0,
                (0x50, 12) | (0x51, 5) | (0x72 | 0x73, 20) | (0x74 | 0x75, 4)
                    if dialect == Dialect::O1 =>
                {
                    0
                }
                (0x35, 4) if dialect == Dialect::O1 && h[2] == 0 && h[3] <= 2 => 0,
                (0x54, 4) if dialect == Dialect::O1 && h[2] == 0 => 0,
                (0x0e, 8) if dialect == Dialect::O1 => 0,
                (0x3a | 0xb5, 4) if dialect == Dialect::O1 => 0,
                (0x22, 8) if dialect == Dialect::O1 || h[2] == 0 => {
                    let header = rest
                        .get(..8)
                        .ok_or_else(|| fail("truncated music header"))?;
                    if dialect != Dialect::O1 && header[4..7] != [0; 3] {
                        return Err(fail("unsupported music mode"));
                    }
                    usize::from(header[7])
                }
                (0x23, 4) if dialect == Dialect::O1 || arg == 0 => 0,
                _ => {
                    let revision = dialect
                        .epsilon()
                        .ok_or_else(|| fail("unsupported opcode or mode"))?;
                    revision
                        .payload_length(rest)
                        .ok_or_else(|| fail("unsupported opcode or mode"))?
                }
            };
            let raw = rest
                .get(fixed..fixed + len)
                .ok_or_else(|| fail("truncated operand"))?;
            // The checked operand range above includes the entire fixed header.
            let word = |at: usize| u32::from_le_bytes(rest[at..at + 4].try_into().unwrap());
            let register = |index: u32| {
                let index = index as usize;
                (index < dialect.register_count())
                    .then_some(index)
                    .ok_or_else(|| fail("register index out of range"))
            };
            let op = match tag {
                0x60 if dialect == Dialect::O1 => {
                    Op::OmegaDispatch(rest[4..84].try_into().unwrap())
                }
                0xb6 if dialect == Dialect::O1 && h[2] <= 1 => {
                    Op::OmegaWindow(system_omega::scene::Window::Mode(h[2] != 0))
                }
                0x4c if dialect == Dialect::O1 => {
                    Op::OmegaWindow(system_omega::scene::Window::Clear)
                }
                0x4d if dialect == Dialect::O1 && h[3] <= 1 && word(4) > 0 => {
                    Op::OmegaWindow(system_omega::scene::Window::Fade {
                        show: h[3] != 0,
                        ms: word(4),
                    })
                }
                0xb0 if dialect == Dialect::O1 => Op::OmegaIcon(h[2], Default::default()),
                0xb1 if dialect == Dialect::O1 => Op::OmegaIcon(
                    h[2],
                    system_omega::scene::Icon::decode(&rest[..fixed])
                        .ok_or_else(|| fail("invalid Omega icon"))?,
                ),
                0x83 if dialect == Dialect::O1 => Op::OmegaFlash(
                    system_omega::scene::Flash::new(h[2], h[3], word(4))
                        .ok_or_else(|| fail("invalid Omega flash"))?,
                ),
                0x84 if dialect == Dialect::O1 => Op::OmegaWaitEffect(h[2]),
                0x24 | 0x25 | 0x27..=0x2a | 0x2c | 0x2d if dialect == Dialect::O1 => {
                    Op::OmegaAudio(
                        system_omega::audio::decode(&rest[..fixed + len])
                            .ok_or_else(|| fail("invalid Omega audio operand"))?,
                    )
                }
                0x1e
                | 0x21
                | 0x33
                | 0x36
                | 0x3b
                | 0x40
                | 0x57
                | 0x59
                | 0x5b
                | 0x5e
                | 0x5f
                | 0x61
                | 0x64
                | 0x66..=0x6b
                | 0x6e
                | 0x78
                | 0x79
                | 0x7b..=0x7d
                | 0xba
                | 0xb8
                | 0xb9
                    if dialect == Dialect::O1 =>
                {
                    Op::Omega(
                        system_omega::control::Command::decode(&rest[..fixed])
                            .ok_or_else(|| fail("invalid Omega control operand"))?,
                    )
                }
                0x0c if dialect == Dialect::O1 && (arg != 0 || word(4) > u16::MAX.into()) => {
                    return Err(fail("invalid Omega read index"));
                }
                0xb3 if dialect == Dialect::O1 => {
                    Op::OmegaCredits(system_omega::credits::Credits::new(h[3]))
                }
                0xb2 if dialect == Dialect::O1 => Op::OmegaMovie(
                    system_omega::control::Movie::decode(word(4))
                        .ok_or_else(|| fail("unknown Omega movie"))?,
                ),
                0x14 if dialect == Dialect::O1 => Op::OmegaPresent(word(4)),
                0x0f..=0x13 | 0x16 | 0x9c | 0xae | 0xb4 | 0xb7 if dialect == Dialect::O1 => {
                    Op::OmegaStage(
                        system_omega::scene::Command::decode(&rest[..fixed + len])
                            .ok_or_else(|| fail("invalid Omega layer operand"))?,
                    )
                }
                0x48 if dialect == Dialect::O1 => Op::RemoveOmegaActor(h[2]),
                0x81 if dialect == Dialect::O1 => Op::OmegaOverlay(Some(
                    system_omega::scene::Overlay::decode(&rest[..fixed])
                        .ok_or_else(|| fail("invalid Omega overlay"))?,
                )),
                0xaf if dialect == Dialect::O1 => Op::OmegaOverlay(None),
                0x50 | 0x51 | 0x72..=0x75 if dialect == Dialect::O1 => Op::OmegaMotion(
                    system_omega::motion::Command::decode(&rest[..fixed])
                        .ok_or_else(|| fail("invalid Omega motion"))?,
                ),
                0x35 if dialect == Dialect::O1 => Op::LilyFeedback(h[3]),
                0x54 if dialect == Dialect::O1 => Op::ClickWait(h[3] != 0),
                0x01 if arg == 0 || dialect == Dialect::O1 => Op::Return,
                0x03 if dialect == Dialect::E2 && h[3] == 0 && matches!(h[2], 0x18 | 0x2e) => {
                    Op::Presentation(Presentation::Movie(h[2]))
                }
                0x03 if dialect == Dialect::E2 && arg == 0x1a => {
                    Op::Presentation(Presentation::Prologue)
                }
                0x03 if dialect == Dialect::E2 && arg == 0x1b => {
                    Op::Presentation(Presentation::Staff)
                }
                0x03 if dialect == Dialect::E2 && arg == 0x2d => {
                    Op::Presentation(Presentation::GameOver)
                }
                0x03 if dialect == Dialect::E2 && arg == 0x26 => {
                    Op::Presentation(Presentation::Calendar)
                }
                0x2e if dialect == Dialect::E2 && h[2] == 0 && h[3] <= 1 => {
                    Op::Presentation(Presentation::Eye(h[3]))
                }
                0x47 if dialect == Dialect::E2 && (1..=6).contains(&arg) => {
                    Op::Presentation(Presentation::Chapter(h[2]))
                }
                0x00 => Op::Text(h[2], string(raw)),
                0x3f if dialect == Dialect::O1 => Op::HistoryOnly(string(raw)),
                0x02 if dialect == Dialect::O1
                    && !string(raw).is_empty()
                    && string(raw).len() < 128 =>
                {
                    Op::Transfer(0, string(raw))
                }
                0x02 if dialect == Dialect::O1 => return Err(fail("invalid Omega script name")),
                0x02 if !string(raw).is_empty() => Op::Transfer(h[2], string(raw)),
                0x04 => Op::Set(register(arg.into())?, word(4) as i32),
                0x05 => Op::Add(register(arg.into())?, word(4) as i32),
                0x06..=0x0b if arg == 0 => {
                    let compare: fn(i32, i32) -> bool = match tag {
                        0x06 => |a, b| a == b,
                        0x07 => |a, b| a != b,
                        0x08 => |a, b| a > b,
                        0x09 => |a, b| a < b,
                        0x0a => |a, b| a >= b,
                        0x0b => |a, b| a <= b,
                        _ => unreachable!(),
                    };
                    Op::Branch(
                        register(word(4))?,
                        word(8) as i32,
                        word(12) as usize,
                        compare,
                    )
                }
                0x0d if arg == 0 => Op::Jump(word(4) as usize),
                0x0c if arg == 0 => Op::LineId(word(4)),
                0x0e if dialect != Dialect::O1 && arg == 0 && word(4) <= i32::MAX as u32 => {
                    Op::Wait(word(4))
                }
                0x0e if dialect == Dialect::O1 => Op::Wait(
                    system_omega::wait_duration(arg, word(4))
                        .ok_or_else(|| fail("unsupported wait mode"))?,
                ),
                0x1c => Op::Begin,
                0x1b => Op::Present(arg),
                // 1001BB20 zeroes 128 bytes before copying, with no extra terminator.
                0x1d if dialect == Dialect::O1 && string(raw).len() == 128 => {
                    return Err(fail("unterminated Omega choice"));
                }
                0x1d => Op::Option(word(4) as usize, string(raw)),
                // 1001ADDD and 1001A7F2 restore state 2 and advance by the
                // fixed width. Keep the boundary and charge one VM step.
                0x3a | 0xb5 if dialect == Dialect::O1 => Op::Jump(pc + fixed),
                0x22 | 0x28
                    if tag == 0x22
                        || (dialect == Dialect::E2
                            && h[2] <= 1
                            && h[3] <= 1
                            && rest[4..7] == [0; 3]) =>
                {
                    let stem = if dialect == Dialect::O1 {
                        string(raw)
                    } else {
                        raw.strip_suffix(&[0]).unwrap_or(raw)
                    };
                    if stem.is_empty()
                        || !stem
                            .iter()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                    {
                        return Err(fail("invalid audio stem"));
                    }
                    if tag == 0x28 {
                        Op::Effect(h[2], stem, h[3] == 1)
                    } else {
                        Op::Music(stem, dialect == Dialect::O1 || h[3] == 1)
                    }
                }
                0x23 => Op::StopMusic,
                0x16 if h[3] == 0 && h[2] <= 1 => Op::Scene(system_epsilon::Scene::Fill {
                    layer: h[2],
                    color: word(4),
                }),
                0x14 if h[3] == 0 && matches!(h[2], 0 | 39) => {
                    Op::Scene(system_epsilon::Scene::Present {
                        effect: h[2],
                        duration: word(4),
                    })
                }
                0x03 if dialect == Dialect::E1 && matches!(arg, 0x1e | 0x1f) => {
                    Op::Presentation(Presentation::E1Staff(h[2]))
                }
                0x5a if dialect == Dialect::E1 && (1..=20).contains(&h[2]) && h[3] <= 1 => {
                    Op::Presentation(Presentation::Map(tag, h[2], h[3]))
                }
                0x5c if dialect == Dialect::E1 && (1..=9).contains(&h[2]) && h[3] == 0 => {
                    Op::Presentation(Presentation::Map(tag, h[2], h[3]))
                }
                0x5f | 0x6c if dialect == Dialect::E1 && h[2] < 27 && h[3] == 0 => {
                    Op::Presentation(Presentation::Inference(
                        if tag == 0x6c { 0x3c } else { 0x3b },
                        h[2],
                    ))
                }
                0x35 | 0x59
                    if dialect == Dialect::E1 && h[2] == 0 && (tag == 0x59 || h[3] <= 1) =>
                {
                    Op::Presentation(Presentation::Card(tag, h[2], h[3]))
                }
                0x71 if dialect == Dialect::E1 && arg == 0 => {
                    Op::Layers(system_epsilon::layers::Command::Notify)
                }
                0x4c if dialect == Dialect::E1 && arg == 0 => {
                    Op::Layers(system_epsilon::layers::Command::ClearPage)
                }
                0x4d if dialect == Dialect::E1 && arg == 0 && word(4) > 0 => {
                    Op::Presentation(Presentation::ClosePage(word(4)))
                }
                0x4e if dialect == Dialect::E1 && h[3] == 0 => {
                    Op::Scene(system_epsilon::Scene::Card(h[2]))
                }
                0x40 if dialect == Dialect::E1 && h[3] == 0 => {
                    Op::Scene(system_epsilon::Scene::Window(h[2]))
                }
                0x39 if dialect == Dialect::E2 && h[3] == 0 => {
                    Op::Scene(system_epsilon::Scene::Window(h[2]))
                }
                _ if !matches!(tag, 0x02 | 0x06..=0x0b | 0x0d) => {
                    let revision = dialect
                        .epsilon()
                        .ok_or_else(|| fail("unsupported opcode or mode"))?;
                    let record = &rest[..fixed + len];
                    match (revision, tag) {
                        (Revision::E1, 0x6a | 0x6b) => {
                            system_epsilon::actor_icons::Command::decode(revision, record).map(
                                |cmd| Op::Layers(system_epsilon::layers::Command::ActorIcon(cmd)),
                            )
                        }
                        (Revision::E1, 0x6e | 0x6f) => {
                            system_epsilon::actor_motion::decode(record, revision).map(|cmd| {
                                Op::Layers(system_epsilon::layers::Command::ActorMotion(cmd))
                            })
                        }
                        (_, 0x0f..=0x1a)
                        | (Revision::E2, 0x35 | 0x44..=0x46 | 0x48..=0x4a)
                        | (Revision::E1, 0x3c | 0x41 | 0x50 | 0x51 | 0x7b) => {
                            system_epsilon::layers::decode(record, revision).map(Op::Layers)
                        }
                        (_, 0x24..=0x2b) => {
                            system_epsilon::audio::decode(record, revision).map(Op::Audio)
                        }
                        (Revision::E1, 0x3d | 0x42..=0x48 | 0x55) => {
                            system_epsilon::narration::decode_e1(record).map(Op::Narration)
                        }
                        (Revision::E2, 0x36..=0x37 | 0x3a..=0x41) => {
                            system_epsilon::narration::decode(record).map(Op::Narration)
                        }
                        _ => Instruction::decode(revision, record).map(Op::Control),
                    }
                    .unwrap_or(Op::Unsupported)
                }
                _ => return Err(fail("unsupported opcode or mode")),
            };
            let next = pc + fixed + len;
            program.code.insert(pc, (next, op));
            pc = next;
        }
        for (&pc, (_, op)) in &program.code {
            if let Op::OmegaDispatch(targets) = op
                && targets.as_chunks::<4>().0.iter().any(|&bytes| {
                    let dst = u32::from_le_bytes(bytes) as usize;
                    !program.code.contains_key(&dst)
                })
            {
                return Err(program.fault(pc, "invalid Omega dispatch target"));
            }
            if let Op::Jump(dest)
            | Op::Option(dest, _)
            | Op::Branch(_, _, dest, _)
            | Op::Omega(system_omega::control::Command::Branch(_, dest))
            | Op::Omega(system_omega::control::Command::TestAnswer(_, _, dest))
            | Op::Omega(system_omega::control::Command::TestInput(_, _, dest))
            | Op::Control(Instruction::Branch(_, dest)) = op
                && !program.code.contains_key(dest)
            {
                return Err(program.fault(pc, "invalid branch target"));
            }
        }
        Ok(program)
    }
    #[cfg(test)]
    pub(crate) fn positioned(
        &self,
    ) -> impl Iterator<Item = system_epsilon::narration::Command<'a>> + '_ {
        self.code.values().filter_map(|(_, op)| match op {
            Op::Narration(cmd @ system_epsilon::narration::Command::Text { .. }) => Some(*cmd),
            _ => None,
        })
    }
    #[cfg(test)]
    pub(crate) fn audit(
        &self,
        bytes: &[u8],
        missing: &mut std::collections::BTreeMap<u8, usize>,
    ) -> usize {
        let mut runs = Vec::new();
        let mut vertical = false;
        for (&pc, (_, op)) in &self.code {
            if let Op::Scene(system_epsilon::Scene::Window(mode)) = op {
                vertical = self.dialect == Dialect::E1 && *mode == 1;
            }
            if let Op::Text(_, line) = op
                && self.dialect != Dialect::O1
            {
                let layout = if self.dialect == Dialect::E1 {
                    system_epsilon::backlog::e1_dialogue
                } else {
                    system_epsilon::backlog::dialogue
                };
                let mut check = |prefix: &'a [u8]| {
                    runs.clear();
                    if vertical {
                        if let Err(reason) =
                            system_epsilon::backlog::e1_vertical(prefix, 680, &mut runs)
                        {
                            panic!(
                                "E1 vertical script {} at {pc}, prefix {}: {reason}",
                                self.script,
                                prefix.len()
                            );
                        }
                        runs.clear();
                    }
                    if let Err(reason) = layout(prefix, &mut runs) {
                        panic!(
                            "{:?} script {} at {pc}, prefix {}: {reason}",
                            self.dialect,
                            self.script,
                            prefix.len()
                        );
                    }
                };
                if line.contains(&b'<')
                    || line.contains(&b'#')
                    || line.windows(2).any(|p| p == [0x81, 0xe8])
                {
                    let mut reveal = system_epsilon::reveal::Reveal::new(
                        self.dialect.epsilon().unwrap(),
                        line,
                        0,
                        50,
                    );
                    let mut now = 0;
                    while !reveal.complete() {
                        check(&line[..reveal.visible()]);
                        now += 51;
                        assert!(reveal.tick(now, 50, false));
                    }
                }
                check(line);
            }
            if matches!(op, Op::Unsupported) {
                *missing.entry(bytes[pc]).or_default() += 1;
            }
        }
        self.code.len()
    }
    pub fn is_boundary(&self, pc: u32) -> bool {
        self.code.contains_key(&(pc as usize))
    }
    pub(crate) fn dialogue_before(&self, pc: u32) -> Option<&'a [u8]> {
        let (_, (next, op)) = self.code.range(..pc as usize).next_back()?;
        match op {
            Op::Text(_, bytes) if *next == pc as usize => Some(*bytes),
            _ => None,
        }
    }

    /// A choice can follow graphics, jumps or another selection. A path from
    /// entry with no local dialogue may inherit the previous script's line.
    pub(crate) fn matches_e2_choice(&self, pc: u32, saved: &[u8]) -> bool {
        let pc = pc as usize;
        if !matches!(self.code.get(&pc), Some((_, Op::Begin))) {
            return false;
        }
        let mut work = vec![(0, true)];
        let mut seen = std::collections::BTreeSet::new();
        while let Some((at, mut compatible)) = work.pop() {
            if at == pc && compatible {
                return true;
            }
            if !seen.insert((at, compatible)) {
                continue;
            }
            let Some(&(next, ref op)) = self.code.get(&at) else {
                continue;
            };
            match *op {
                Op::Text(_, line) if !line.starts_with(&[0x81, 0xf2]) => compatible = line == saved,
                Op::Return | Op::Transfer(..) | Op::Present(_) => continue,
                Op::Jump(target) => {
                    work.push((target, compatible));
                    continue;
                }
                Op::Branch(_, _, target, _)
                | Op::Control(Instruction::Branch(_, target))
                | Op::Option(target, _) => work.push((target, compatible)),
                _ => {}
            }
            work.push((next, compatible));
        }
        false
    }

    pub fn start(&self) -> Vm<'_, 'a> {
        self.start_transfer(Machine::new(self.dialect))
    }

    pub(crate) fn start_transfer(&self, mut machine: Machine) -> Vm<'_, 'a> {
        if self.dialect != Dialect::O1 {
            machine.line_id = None;
        }
        debug_assert_eq!(machine.dialect, self.dialect);
        Vm {
            choice_start: None,
            epsilon_replay: false,
            program: self,
            pc: 0,
            machine,
            choices: None,
            blocked_pc: 0,
            blocked: None,
        }
    }
}
#[derive(Debug, PartialEq, Eq, Clone)]
pub enum Event<'a> {
    Return,
    ClearEpsilonCast,
    SaveOmegaConfig,
    OmegaStopSkip,
    OmegaRebuild,
    OmegaGallery(system_omega::scene::GalleryImage),
    OmegaAudio(system_omega::audio::Command<'a>),
    OmegaWaitEffect(u8),
    OmegaPresent(u32),
    OmegaMovie(system_omega::control::Movie),
    OmegaCredits(system_omega::credits::Credits),
    LilyFeedback(u8),
    OmegaMotion(system_omega::motion::Command),
    OmegaOverlay(Option<system_omega::scene::Overlay>),
    OmegaFlash(system_omega::scene::Flash),
    OmegaWindow(system_omega::scene::Window),
    Audio(system_epsilon::audio::Command<'a>),
    Layers(system_epsilon::layers::Command<'a>),
    Presentation(Presentation),
    Narration(system_epsilon::narration::Command<'a>),
    Scene(system_epsilon::Scene),
    Text(u8, &'a [u8]),
    Music(&'a [u8], bool),
    Effect(u8, &'a [u8], bool),
    StopMusic,
    Wait(u32),
    ClickWait(bool),
    Choice(u16, Vec<&'a [u8]>),
    Transfer(u8, &'a [u8]),
    Budget,
    Cancelled,
}
#[derive(Debug, Clone, Copy)]
pub enum Input {
    Advance,
    Elapsed(u32),
    Select(usize),
}
#[derive(Debug, Clone)]
pub(crate) struct Machine {
    pub(crate) history: system_epsilon::history::History,
    pub(crate) speaker: Vec<u8>,
    pub(crate) voice: Vec<u8>,
    line_id: Option<u32>,
    dialect: Dialect,
    values: Box<[i32]>,
    pub(crate) epsilon: Option<State>,
    pub(crate) omega: Option<system_omega::control::State>,
}

impl Machine {
    pub(crate) fn new(dialect: Dialect) -> Self {
        Self {
            history: Default::default(),
            speaker: Vec::new(),
            voice: Vec::new(),
            line_id: None,
            dialect,
            values: vec![0; dialect.register_count()].into_boxed_slice(),
            epsilon: dialect.epsilon().map(State::new),
            omega: (dialect == Dialect::O1).then(system_omega::control::State::default),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Vm<'p, 'a> {
    choice_start: Option<usize>,
    epsilon_replay: bool,
    program: &'p Program<'a>,
    pc: usize,
    machine: Machine,
    choices: Option<Vec<(usize, &'a [u8])>>,
    blocked: Option<Event<'a>>,
    blocked_pc: usize,
}
impl<'p, 'a> Vm<'p, 'a> {
    pub fn cancel(&mut self) {
        if self.blocked.is_none() {
            self.blocked_pc = self.pc;
        }
        self.choices = None;
        self.blocked = Some(Event::Cancelled);
    }

    fn input_fault(&self, reason: &'static str) -> Fault {
        let pc = if self.blocked.is_some() {
            self.blocked_pc
        } else {
            self.pc
        };
        self.program.fault(pc, reason)
    }

    pub fn pc(&self) -> usize {
        self.pc
    }
    pub fn line_id(&self) -> Option<u32> {
        self.machine.line_id
    }
    pub fn value(&self, addr: u16) -> Option<i32> {
        self.machine.values.get(usize::from(addr)).copied()
    }
    pub fn omega_state(&self) -> Option<&system_omega::control::State> {
        self.machine.omega.as_ref()
    }
    pub fn epsilon_state(&self) -> Option<&State> {
        self.machine.epsilon.as_ref()
    }
    pub(crate) fn into_machine(self) -> Machine {
        self.machine
    }
    pub(crate) fn machine_mut(&mut self) -> &mut Machine {
        &mut self.machine
    }
    pub fn speaker(&self) -> &[u8] {
        &self.machine.speaker
    }
    pub fn history(&self) -> &system_epsilon::history::History {
        &self.machine.history
    }
    pub fn checkpoint(&self) -> Option<(u8, u32, &[i32])> {
        let (state, offset) = match self.blocked {
            Some(Event::Text(..)) => (3, self.pc),
            // 1001BAA7: the native save cursor stays on 1C until selection.
            Some(Event::Choice(..)) if self.program.dialect == Dialect::O1 => {
                (7, self.choice_start?)
            }
            Some(Event::Choice(..)) => (17, self.choice_start?),
            _ => return None,
        };
        let pc = u32::try_from(offset).ok()?;
        self.program
            .is_boundary(pc)
            .then_some((state, pc, &self.machine.values))
    }

    pub fn capture_omega(
        &self,
        script: &[u8],
        bgm: &[u8],
        timestamp: [u16; 6],
    ) -> Result<system_omega::save::Record, Fault> {
        let fail = || self.input_fault("invalid Omega save state");
        let state = self.omega_state().ok_or_else(fail)?;
        let (_, pc, registers) = self.checkpoint().ok_or_else(fail)?;
        let (line, choice) = match &self.blocked {
            Some(Event::Text(_, line)) => (*line, None),
            Some(Event::Choice(group, _)) => (
                &[][..],
                Some((*group as u8, self.choices.as_deref().ok_or_else(fail)?)),
            ),
            _ => return Err(fail()),
        };
        system_omega::save::Record::capture(
            system_omega::save::Snapshot {
                script,
                pc,
                registers,
                stage: &state.stage,
                section: state.section(),
                display: state.display,
                chapter: state.chapter,
                rows: state.rows(),
                answers: &state.answers,
                answer_context: &state.answer_context,
                input: state.input,
                lists: &state.lists,
                effects: &state.effects,
                speaker: self.speaker(),
                line,
                bgm,
                choice,
                timestamp,
            },
            self.history().entries(),
        )
        .map_err(|_| fail())
    }

    /// Restore only states whose suspended event can be verified against the
    /// logical script. No references to the slot's storage escape this call.
    pub fn restore_omega(
        &mut self,
        script: &[u8],
        slot: &system_omega::save::Record,
    ) -> Result<(), Fault> {
        let pc = slot.pc() as usize;
        let fail = || self.program.fault(pc, "incompatible Omega checkpoint");
        if self.program.dialect != Dialect::O1
            || !self.program.is_boundary(slot.pc())
            || script.is_empty()
            || !slot.script().eq_ignore_ascii_case(script)
        {
            return Err(fail());
        }
        let stage = slot.stage();
        let page_start = slot
            .history_len()
            .checked_sub(stage.page_rows as usize)
            .ok_or_else(fail)?;
        if stage.vertical && slot.state() == 3 && stage.page_rows == 0 {
            return Err(fail());
        }
        let mut history = system_epsilon::history::History::default();
        for index in 0..slot.history_len() {
            let [line, name, voice] = slot.history(index).map_err(|_| fail())?;
            if stage.vertical && index >= page_start {
                if slot.state() == 3 && index + 1 == slot.history_len() && line != slot.line() {
                    return Err(fail());
                }
                system_omega::scene::vertical_row(line, 1200, |_, _, _, _| Ok(()))
                    .map_err(|_| fail())?;
            }
            history.push(line, name, voice).map_err(|_| fail())?;
        }
        let mut choices = None;
        let blocked = match slot.state() {
            2 => None,
            3 => {
                let (_, (next, Op::Text(mode, line))) =
                    self.program.code.range(..pc).next_back().ok_or_else(fail)?
                else {
                    return Err(fail());
                };
                if *next != pc || *line != slot.line() || line.starts_with(&[0x81, 0x94]) {
                    return Err(fail());
                }
                Some(Event::Text(*mode, line))
            }
            7 => {
                let mut records = self.program.code.range(pc..);
                if !matches!(records.next(), Some((_, (_, Op::Begin)))) || slot.choice_count() == 0
                {
                    return Err(fail());
                }
                let mut list = Vec::with_capacity(slot.choice_count());
                for i in 0..slot.choice_count() {
                    let (_, (_, Op::Option(target, label))) = records.next().ok_or_else(fail)?
                    else {
                        return Err(fail());
                    };
                    let (saved, text) = slot.choice(i).map_err(|_| fail())?;
                    if saved as usize != *target || text != *label {
                        return Err(fail());
                    }
                    list.push((*target, *label));
                }
                let Some((_, (_, Op::Present(group)))) = records.next() else {
                    return Err(fail());
                };
                if *group != u16::from(slot.choice_group()) {
                    return Err(fail());
                }
                let labels = list.iter().map(|(_, label)| *label).collect();
                choices = Some(list);
                Some(Event::Choice(*group, labels))
            }
            _ => return Err(fail()),
        };
        let state = self.machine.omega.as_mut().ok_or_else(fail)?;
        state.restore_progress(slot);
        *state.stage = stage;
        state.visible = Some(state.stage.clone());
        for (dst, value) in self.machine.values.iter_mut().zip(slot.registers()) {
            *dst = value;
        }
        self.machine.history = history;
        self.machine.speaker.clear();
        self.machine.speaker.extend_from_slice(slot.speaker());
        self.machine.voice.clear();
        if let Some([_, _, voice]) = self.machine.history.entries().next_back() {
            self.machine.voice.extend_from_slice(voice);
        }
        self.machine.line_id = self
            .program
            .code
            .range(..pc)
            .rev()
            .find_map(|(_, (_, op))| {
                if let Op::LineId(id) = op {
                    Some(*id)
                } else {
                    None
                }
            });
        self.pc = pc;
        self.blocked_pc = pc;
        self.blocked = blocked;
        self.choice_start = choices.is_some().then_some(pc);
        self.choices = choices;
        Ok(())
    }

    pub(crate) fn restore(&mut self, slot: &system_epsilon::save::Slot) -> Result<(), Fault> {
        let pc = slot.pc() as usize;
        let fail = || self.program.fault(pc, "incompatible saved position");
        if !self.program.is_boundary(slot.pc())
            || self.program.dialect.epsilon() != Some(slot.revision())
        {
            return Err(fail());
        }
        let blocked = match slot.state() {
            17 if matches!(self.program.code.get(&pc), Some((_, Op::Begin))) => None,
            3 => Some(Event::Text(
                0,
                self.program.dialogue_before(slot.pc()).ok_or_else(fail)?,
            )),
            _ => return Err(fail()),
        };
        let history = system_epsilon::history::History::from_slot(slot).map_err(|_| fail())?;
        let state = self.machine.epsilon.as_mut().ok_or_else(fail)?;
        state.restore(slot).map_err(|_| fail())?;
        self.machine
            .values
            .iter_mut()
            .zip(slot.registers())
            .for_each(|(out, v)| *out = v);
        self.machine.speaker.clear();
        self.machine.voice.clear();
        if blocked.is_some()
            && let Some([_, speaker, voice]) = history.entries().next_back()
        {
            self.machine.speaker.extend_from_slice(speaker);
            self.machine.voice.extend_from_slice(voice);
        }
        self.machine.history = history;
        self.machine.line_id =
            self.program
                .code
                .range(..pc)
                .rev()
                .find_map(|(_, (_, op))| match op {
                    Op::LineId(id) => Some(*id),
                    _ => None,
                });
        self.blocked = blocked;
        self.blocked_pc = pc;
        self.pc = pc;
        self.choices = None;
        self.choice_start = None;
        Ok(())
    }

    pub(crate) fn finish_narration(&mut self) -> Result<(), Fault> {
        if let (Some(state), Some(id)) = (&mut self.machine.epsilon, self.machine.line_id) {
            state
                .mark_read(id)
                .map_err(|_| self.input_fault("invalid read flag"))?;
        }
        Ok(())
    }

    pub(crate) fn take_transfer(self) -> Result<Machine, Fault> {
        if !matches!(self.blocked, Some(Event::Transfer(..))) {
            return Err(self.input_fault("unexpected script transfer"));
        }
        Ok(self.machine)
    }

    pub fn transfer(&mut self, program: &'p Program<'a>) -> Result<(), Fault> {
        if self.program.dialect != program.dialect
            || !matches!(self.blocked, Some(Event::Transfer(..)))
        {
            return Err(self.input_fault("unexpected script transfer"));
        }
        self.program = program;
        self.pc = 0;
        if program.dialect != Dialect::O1 {
            self.machine.line_id = None;
        }
        self.blocked = None;
        self.choices = None;
        self.choice_start = None;
        Ok(())
    }
    pub fn resume(&mut self, input: Input) -> Result<(), Fault> {
        self.resume_encoded(input, encoding_rs::SHIFT_JIS)
    }

    pub(crate) fn resume_encoded(
        &mut self,
        input: Input,
        encoding: &'static encoding_rs::Encoding,
    ) -> Result<(), Fault> {
        let err = || self.input_fault("unexpected input");
        match (&self.blocked, input) {
            (Some(Event::ClickWait(_)), Input::Advance) => {}
            (Some(Event::Text(..)), Input::Advance) => {
                self.finish_narration()?;
                if let (Some(omega), Some(id)) = (&mut self.machine.omega, self.machine.line_id) {
                    omega.mark_read(id as u16);
                }
                self.machine.speaker.clear();
                self.machine.voice.clear();
            }
            (Some(Event::Wait(n)), Input::Elapsed(dt)) => {
                if dt < *n {
                    self.blocked = Some(Event::Wait(n - dt));
                    return Ok(());
                }
            }
            (Some(Event::Choice(group, _)), Input::Select(i)) => {
                let &(dest, label) = self
                    .choices
                    .as_ref()
                    .and_then(|v| v.get(i))
                    .ok_or_else(err)?;
                if let Some(state) = &mut self.machine.omega {
                    let (row, len) = state
                        .record_choice(*group as u8, i, label)
                        .map_err(|_| self.input_fault("invalid Omega choice"))?;
                    self.machine
                        .history
                        .push(&row[..len], b"", b"")
                        .map_err(|_| self.input_fault("invalid Omega choice history"))?;
                }
                if let Some(state) = &mut self.machine.epsilon {
                    state.config().choice(usize::from(*group), i).map_err(|_| {
                        self.program.fault(self.blocked_pc, "invalid choice record")
                    })?;
                    self.machine
                        .history
                        .push_choice(label, encoding == encoding_rs::GBK)
                        .map_err(|_| {
                            self.program
                                .fault(self.blocked_pc, "invalid choice history")
                        })?;
                    state
                        .select(usize::from(*group), i)
                        .map_err(|_| self.input_fault("invalid choice record"))?;
                }
                self.pc = dest;
                self.choices = None;
            }
            _ => return Err(err()),
        }
        self.blocked = None;
        Ok(())
    }
    pub fn enter_epsilon_replay(&mut self) -> Result<(), Fault> {
        if self.program.dialect == Dialect::O1 || self.pc != 0 || self.blocked.is_some() {
            return Err(self.input_fault("invalid Epsilon replay entry"));
        }
        self.epsilon_replay = true;
        Ok(())
    }

    pub fn run(&mut self, budget: usize) -> Result<Event<'a>, Fault> {
        self.run_with_skip(budget, false)
    }

    pub(crate) fn run_with_skip(
        &mut self,
        budget: usize,
        omega_skip: bool,
    ) -> Result<Event<'a>, Fault> {
        if let Some(event) = &self.blocked {
            return Ok(event.clone());
        }
        for _ in 0..budget {
            let pc = self.pc;
            let fail = |reason| self.program.fault(pc, reason);
            let &(mut next, ref op) = self
                .program
                .code
                .get(&pc)
                .ok_or_else(|| fail("fell off script"))?;
            let mut event = None;
            match *op {
                Op::OmegaWaitEffect(channel) => {
                    self.pc = next;
                    if omega_skip {
                        continue;
                    }
                    return Ok(Event::OmegaWaitEffect(channel));
                }
                Op::OmegaAudio(command) => {
                    self.machine
                        .omega
                        .as_mut()
                        .ok_or_else(|| fail("wrong engine state"))?
                        .track_effect(command);
                    if let system_omega::audio::Command::Voice(stem) = command {
                        self.machine.voice.clear();
                        self.machine.voice.extend_from_slice(stem);
                    }
                    self.pc = next;
                    return Ok(Event::OmegaAudio(command));
                }
                Op::RemoveOmegaActor(index) => {
                    let state = self
                        .machine
                        .omega
                        .as_mut()
                        .ok_or_else(|| fail("wrong engine state"))?;
                    let slot = usize::from(index);
                    state.stage.actors[slot].name.clear();
                    if let Some(visible) = &mut state.visible
                        && !visible.actors[slot].name.is_empty()
                    {
                        visible.actors[slot].name.clear();
                        self.pc = next;
                        return Ok(Event::OmegaPresent(0));
                    }
                }
                Op::OmegaWindow(command) => {
                    use system_omega::scene::Window;
                    let stage = &mut self.machine.omega.as_mut().unwrap().stage;
                    match command {
                        Window::Mode(vertical) => {
                            stage.vertical = vertical;
                            stage.page_rows = 0;
                        }
                        Window::Clear => stage.page_rows = 0,
                        Window::Fade { .. } => {}
                    }
                    self.pc = next;
                    return Ok(Event::OmegaWindow(command));
                }
                Op::OmegaIcon(index, icon) => {
                    self.pc = next;
                    if omega_skip {
                        continue;
                    }
                    let state = self.machine.omega.as_mut().unwrap();
                    state.stage.set_icon(index as usize, icon);
                    if let Some(stage) = &mut state.visible {
                        stage.set_icon(index as usize, icon);
                        return Ok(Event::OmegaPresent(0));
                    }
                    continue;
                }
                Op::OmegaFlash(flash) => {
                    self.pc = next;
                    if omega_skip || !self.machine.omega.as_ref().unwrap().shake_enabled() {
                        continue;
                    }
                    return Ok(Event::OmegaFlash(flash));
                }
                Op::OmegaOverlay(command) => {
                    self.pc = next;
                    return Ok(Event::OmegaOverlay(command));
                }
                Op::OmegaMotion(command) => {
                    self.pc = next;
                    use system_omega::motion::Command;
                    if matches!(command, Command::Shake { .. } | Command::StopShake) && omega_skip
                        || matches!(command, Command::Shake { .. })
                            && !self.machine.omega.as_ref().unwrap().shake_enabled()
                    {
                        continue;
                    }
                    return Ok(Event::OmegaMotion(command));
                }
                Op::LilyFeedback(mode) => {
                    self.pc = next;
                    return Ok(Event::LilyFeedback(mode));
                }
                Op::OmegaPresent(ms) => {
                    let state = self
                        .machine
                        .omega
                        .as_mut()
                        .ok_or_else(|| fail("wrong engine state"))?;
                    state.present();
                    self.pc = next;
                    return Ok(Event::OmegaPresent(ms));
                }
                Op::OmegaStage(command) => {
                    self.machine
                        .omega
                        .as_mut()
                        .ok_or_else(|| fail("wrong engine state"))?
                        .stage
                        .apply(command);
                    if let Some(image) = command.gallery() {
                        self.pc = next;
                        return Ok(Event::OmegaGallery(image));
                    }
                }
                Op::OmegaCredits(credits) => {
                    self.pc = next;
                    return Ok(Event::OmegaCredits(credits));
                }
                Op::OmegaMovie(movie) => {
                    self.pc = next;
                    return Ok(Event::OmegaMovie(movie));
                }
                Op::OmegaDispatch(targets) => {
                    let index = usize::from(
                        self.machine
                            .omega
                            .as_ref()
                            .ok_or_else(|| fail("wrong engine state"))?
                            .selector(),
                    );
                    let &target = targets
                        .as_chunks::<4>()
                        .0
                        .get(index)
                        .ok_or_else(|| fail("invalid Omega selector"))?;
                    self.pc = u32::from_le_bytes(target) as usize;
                    return Ok(Event::OmegaStopSkip);
                }
                Op::Omega(system_omega::control::Command::StopSkip) => {
                    self.pc = next;
                    return Ok(Event::OmegaStopSkip);
                }
                Op::Omega(command) => {
                    let state = self
                        .machine
                        .omega
                        .as_mut()
                        .ok_or_else(|| fail("wrong engine state"))?;
                    if state
                        .apply(command, &mut next)
                        .map_err(|_| fail("invalid Omega control operand"))?
                    {
                        self.pc = next;
                        return Ok(Event::SaveOmegaConfig);
                    }
                    if matches!(
                        command,
                        system_omega::control::Command::SetAnswer(..)
                            | system_omega::control::Command::ResetAnswers
                    ) {
                        self.pc = next;
                        return Ok(Event::OmegaStopSkip);
                    }
                }
                Op::Control(command) => {
                    let state = self
                        .machine
                        .epsilon
                        .as_mut()
                        .ok_or_else(|| fail("wrong engine state"))?;
                    match command {
                        Instruction::Update(update) => {
                            state
                                .update(update)
                                .map_err(|_| fail("invalid control field"))?;
                            // 46B982 also selects the investigation dialogue layout.
                            if matches!(update, system_epsilon::control::Update::ClearVisits) {
                                self.pc = next;
                                return Ok(Event::Scene(system_epsilon::Scene::Window(5)));
                            }
                        }
                        Instruction::CommitInvestigation => state
                            .commit_investigation(&mut self.machine.values)
                            .map_err(|_| fail("invalid investigation registers"))?,
                        Instruction::Branch(test, dest) => {
                            if state.test(test) {
                                next = dest;
                            }
                        }
                    }
                }
                Op::Audio(command) => {
                    if let system_epsilon::audio::Command::Voice { stem, .. } = command {
                        self.machine.voice.clear();
                        self.machine.voice.extend_from_slice(stem);
                        self.machine.voice.extend_from_slice(b".ogg");
                    }
                    self.pc = next;
                    return Ok(Event::Audio(command));
                }
                // 477140 consumes 71 without starting the notification timer in replay.
                Op::Layers(system_epsilon::layers::Command::Notify) if self.epsilon_replay => {}
                Op::Layers(command) => {
                    self.pc = next;
                    return Ok(Event::Layers(command));
                }
                // E1 46A530 and E2 43D9E6 suppress only 03 in replay. Chapter
                // and eye-catch commands have separate native dispatch paths.
                Op::Presentation(
                    Presentation::Movie(_)
                    | Presentation::Prologue
                    | Presentation::Staff
                    | Presentation::E1Staff(_)
                    | Presentation::GameOver
                    | Presentation::Calendar,
                ) if self.epsilon_replay => {}
                Op::Presentation(kind) => {
                    self.pc = next;
                    return Ok(Event::Presentation(kind));
                }
                Op::Narration(command) => {
                    self.pc = next;
                    return Ok(Event::Narration(command));
                }
                Op::Unsupported => return Err(fail("unimplemented native operation")),
                Op::LineId(id) => {
                    self.machine.line_id = Some(id);
                    // 1001C4E4 rebuilds before the next instruction, not when
                    // the next text event eventually reaches the host.
                    if omega_skip && self.omega_state().is_some_and(|s| !s.can_skip(id as u16)) {
                        self.pc = next;
                        return Ok(Event::OmegaRebuild);
                    }
                }
                Op::Scene(scene) => {
                    self.pc = next;
                    return Ok(Event::Scene(scene));
                }
                Op::Set(k, v) => self.machine.values[k] = v,
                Op::Add(k, v) => self.machine.values[k] = self.machine.values[k].wrapping_add(v),
                Op::Jump(dest) => next = dest,
                Op::Branch(index, rhs, dest, compare) => {
                    if compare(self.machine.values[index], rhs) {
                        next = dest;
                    }
                }
                Op::Return => event = Some(Event::Return),
                Op::HistoryOnly(line) => {
                    self.machine
                        .history
                        .push(line, &self.machine.speaker, &self.machine.voice)
                        .map_err(|_| fail("invalid Omega history row"))?;
                    self.machine.speaker.clear();
                    self.machine.voice.clear();
                }
                Op::Text(mode, t) => {
                    let marker = match self.program.dialect {
                        Dialect::E1 | Dialect::O1 => [0x81, 0x94],
                        Dialect::E2 => [0x81, 0xf2],
                    };
                    if let Some(speaker) = t.strip_prefix(&marker) {
                        self.machine.speaker.clear();
                        self.machine.speaker.extend_from_slice(speaker);
                        self.pc = next;
                        continue;
                    }
                    self.machine
                        .history
                        .push(t, &self.machine.speaker, &self.machine.voice)
                        .map_err(|_| fail("invalid history entry"))?;
                    if let Some(state) = &mut self.machine.omega
                        && state.stage.vertical
                    {
                        state.stage.page_rows = (state.stage.page_rows + 1).min(250);
                    }
                    event = Some(Event::Text(mode, t));
                }
                Op::Transfer(..) if self.epsilon_replay => {
                    self.pc = next;
                    return Ok(Event::ClearEpsilonCast);
                }
                Op::Transfer(mode, t) => event = Some(Event::Transfer(mode, t)),
                Op::Wait(n) => event = Some(Event::Wait(n)),
                Op::ClickWait(indicator) => event = Some(Event::ClickWait(indicator)),
                Op::Effect(channel, stem, repeat) => {
                    self.pc = next;
                    return Ok(Event::Effect(channel, stem, repeat));
                }
                Op::Music(stem, repeat) => {
                    self.pc = next;
                    return Ok(Event::Music(stem, repeat));
                }
                Op::StopMusic => {
                    self.pc = next;
                    return Ok(Event::StopMusic);
                }
                Op::Begin if self.choices.is_none() => {
                    self.choice_start = Some(pc);
                    self.choices = Some(Vec::new());
                }
                Op::Begin => return Err(fail("nested selection")),
                Op::Option(dest, t) => {
                    let list = self
                        .choices
                        .as_mut()
                        .ok_or_else(|| fail("option outside selection"))?;
                    let limit = match self.program.dialect {
                        Dialect::E1 => Revision::E1.choice_limit(),
                        Dialect::E2 => Revision::E2.choice_limit(),
                        Dialect::O1 => system_omega::CHOICE_LIMIT,
                    };
                    if list.len() >= limit {
                        return Err(fail("selection too large"));
                    }
                    list.push((dest, t));
                }
                Op::Present(k) => {
                    let list = self
                        .choices
                        .as_ref()
                        .filter(|v| !v.is_empty())
                        .ok_or_else(|| fail("empty selection"))?;
                    event = Some(Event::Choice(k, list.iter().map(|x| x.1).collect()));
                }
            }
            self.pc = next;
            if let Some(ev) = event {
                self.blocked_pc = pc;
                self.blocked = Some(ev.clone());
                return Ok(ev);
            }
        }
        Ok(Event::Budget)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presentation {
    Movie(u8),
    Calendar,
    GameOver,
    E1Staff(u8),
    Map(u8, u8, u8),
    Inference(u8, u8),
    Card(u8, u8, u8),
    ClosePage(u32),
    Prologue,
    Staff,
    Eye(u8),
    Chapter(u8),
}

#[test]
fn omega_skip_rebuilds_before_unread_lines_audio() {
    let bytes = [
        0x0c, 8, 0, 0, 3, 0, 0, 0, 0x0c, 8, 0, 0, 4, 0, 0, 0, 0x22, 8, 0, 0, 0, 0, 0, 1, b'x',
    ];
    let p = Program::parse(Dialect::O1, 1, &bytes).unwrap();
    let mut vm = p.start();
    vm.machine_mut().omega.as_mut().unwrap().mark_read(3);
    assert_eq!(vm.run_with_skip(3, true), Ok(Event::OmegaRebuild));
    assert_eq!(vm.line_id(), Some(4));
    assert_eq!(vm.pc(), 16);
    assert_eq!(vm.run(1), Ok(Event::Music(b"x", true)));
    assert_eq!(p.start().run(3), Ok(Event::Music(b"x", true)));
}

#[test]
fn e2_choice_context_follows_jumps_without_crossing_other_lines() {
    let script = [
        0, 4, 0, 1, b'a', 13, 8, 0, 0, 18, 0, 0, 0, 0, 4, 0, 1, b'b', 28, 4, 0, 0, 1, 4, 0, 0,
    ];
    let p = Program::parse(Dialect::E2, 1, &script).unwrap();
    assert!(p.matches_e2_choice(18, b"a"));
    assert!(!p.matches_e2_choice(18, b"b"));
    assert!(!p.matches_e2_choice(18, b"c"));
    assert!(!p.matches_e2_choice(13, b"a"));
    let entry = Program::parse(Dialect::E2, 1, &[28, 4, 0, 0, 1, 4, 0, 0]).unwrap();
    assert!(entry.matches_e2_choice(0, b"inherited"));
}

#[test]
fn omega_wait_effect_selects_only_valid_objects_and_skips_during_rebuild() {
    for channel in 0..3 {
        let code = [0x84, 4, channel, 0, 0x54, 4, 0, 1];
        let p = Program::parse(Dialect::O1, 1, &code).unwrap();
        let mut vm = p.start();
        assert_eq!(vm.run(2), Ok(Event::OmegaWaitEffect(channel)));
        assert_eq!(vm.pc(), 4);
        let mut skip = p.start();
        assert_eq!(skip.run_with_skip(1, true), Ok(Event::Budget));
        assert_eq!(skip.pc(), 4);
    }
    assert!(Program::parse(Dialect::O1, 1, &[0x84, 4, 3, 0]).is_err());
}

#[test]
fn omega_flash_repeats_both_halves_and_finishes_clear() {
    for (i, color) in [
        [255, 255, 255, 255],
        [255, 0, 0, 255],
        [0, 0, 255, 255],
        [0, 255, 0, 255],
    ]
    .into_iter()
    .enumerate()
    {
        let code = [0x83, 8, i as u8, 2, 100, 0, 0, 0];
        let p = Program::parse(Dialect::O1, 1, &code).unwrap();
        let Event::OmegaFlash(f) = p.start().run(1).unwrap() else {
            panic!()
        };
        assert_eq!(f.color, color);
        assert_eq!(f.duration_ms(), 400);
        assert_eq!(
            [0, 50, 100, 150, 200, 300, 400].map(|t| f.alpha(t)),
            [0, 127, 255, 128, 0, 255, 0]
        );
        assert_eq!(p.start().run_with_skip(1, true), Ok(Event::Budget));
    }
    for code in [[0x83, 8, 4, 1, 100, 0, 0, 0], [0x83, 8, 0, 1, 0, 0, 0, 0]] {
        assert!(Program::parse(Dialect::O1, 1, &code).is_err());
    }
}

#[test]
fn omega_icon_operands_skip_and_clear() {
    let mut code = [
        0xb1, 20, 9, 1, 0xff, 0xff, 30, 0, 1, 0, 0, 0, 192, 0, 0, 0, 50, 0, 0, 0, 0xb0, 4, 9, 0,
    ];
    let p = Program::parse(Dialect::O1, 1, &code).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(1), Ok(Event::Budget));
    let icon = vm.omega_state().unwrap().stage.icons[9];
    assert_eq!(icon.destination, [-1, 30, 82, 59]);
    assert_eq!((icon.alpha, icon.interval, icon.cycles), (192, 50, 1));
    assert_eq!(vm.run(1), Ok(Event::Budget));
    assert!(!vm.omega_state().unwrap().stage.icons[9].active);
    let mut skip = p.start();
    assert_eq!(skip.run_with_skip(1, true), Ok(Event::Budget));
    assert!(!skip.omega_state().unwrap().stage.icons[9].active);
    code[2] = 10;
    assert!(Program::parse(Dialect::O1, 1, &code).is_err());
    assert!(Program::parse(Dialect::O1, 1, &[0xb0, 4, 10, 0]).is_err());
}

#[test]
fn omega_credits_select_by_fourth_byte_then_resume_script() {
    use system_omega::credits::Credits;
    let code = [0xb3, 4, 3, 0, 0xb3, 4, 0, 3, 0x54, 4, 0, 1];
    let p = Program::parse(Dialect::O1, 1, &code).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(1), Ok(Event::OmegaCredits(Credits::Cards)));
    assert_eq!(vm.run(1), Ok(Event::OmegaCredits(Credits::Scroll)));
    assert_eq!(vm.run(1), Ok(Event::ClickWait(true)));
}
