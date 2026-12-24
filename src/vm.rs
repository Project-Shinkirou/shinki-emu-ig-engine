//! Experimental interpreter for plain, prevalidated instruction streams.
//! No implicit engine selection or fallback for unknown commands.
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Epsilon,
    Omega,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Fault {
    pub pc: usize,
    pub reason: &'static str,
}

#[derive(Debug)]
enum Op<'a> {
    Text(u8, &'a [u8]),
    Exit(u16),
    Transfer(u8, &'a [u8]),
    Set(u16, i32),
    Add(u16, i32),
    Jump(usize),
    Wait(u32),
    Begin,
    Option(usize, &'a [u8]),
    Present(u16),
}
#[derive(Debug)]
pub struct Program<'a> {
    code: BTreeMap<usize, (usize, Op<'a>)>,
    dialect: Dialect,
}
fn string(raw: &[u8]) -> &[u8] {
    raw.split(|&c| c == 0).next().unwrap_or_default()
}
impl<'a> Program<'a> {
    pub fn parse(dialect: Dialect, bytes: &'a [u8]) -> Result<Self, Fault> {
        let mut pc = 0;
        let mut code = BTreeMap::new();
        if bytes.is_empty() {
            return Err(Fault {
                pc,
                reason: "empty script",
            });
        }
        while pc < bytes.len() {
            let fail = |reason| Fault { pc, reason };
            let rest = &bytes[pc..];
            let h = rest.get(..4).ok_or_else(|| fail("short instruction"))?;
            let tag = u16::from_le_bytes([h[0], h[1]]);
            let arg = u16::from_le_bytes([h[2], h[3]]);
            let fixed = usize::from(h[1]);
            let len = match tag {
                0x0400 | 0x0402 => usize::from(h[3]),
                0x081d if dialect == Dialect::Omega => usize::from(arg),
                0x080d | 0x0401 | 0x0804 | 0x0805 | 0x080e | 0x041c | 0x041b => 0,
                _ => return Err(fail("unsupported opcode or mode")),
            };
            let raw = rest
                .get(fixed..fixed + len)
                .ok_or_else(|| fail("truncated operand"))?;
            let value = || {
                rest.get(4..8)
                    .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
                    .ok_or_else(|| fail("short number"))
            };
            let omega = dialect == Dialect::Omega;
            let op = match tag {
                0x0400 => Op::Text(h[2], string(raw)),
                0x0402 if !string(raw).is_empty() => Op::Transfer(h[2], string(raw)),
                0x080d if arg == 0 => Op::Jump(value()? as usize),
                0x081d => Op::Option(value()? as usize, string(raw)),
                0x0401 if omega => Op::Exit(arg),
                0x0804 if omega => Op::Set(arg, value()? as i32),
                0x0805 if omega => Op::Add(arg, value()? as i32),
                0x080e if omega && arg == 0 && value()? <= i32::MAX as u32 => Op::Wait(value()?),
                0x041c if omega && arg == 0 => Op::Begin,
                0x041b if omega => Op::Present(arg),
                _ => return Err(fail("unsupported opcode or mode")),
            };
            let next = pc + fixed + len;
            code.insert(pc, (next, op));
            pc = next;
        }
        for (&pc, (_, op)) in &code {
            if let Op::Jump(dest) | Op::Option(dest, _) = op
                && !code.contains_key(dest)
            {
                return Err(Fault {
                    pc,
                    reason: "invalid branch target",
                });
            }
        }
        Ok(Self { code, dialect })
    }
    pub fn start(&self) -> Vm<'_, 'a> {
        Vm {
            program: self,
            pc: 0,
            values: BTreeMap::new(),
            choices: None,
            blocked: None,
        }
    }
}
#[derive(Debug, PartialEq, Eq, Clone)]
pub enum Event<'a> {
    Text(u8, &'a [u8]),
    Wait(u32),
    Choice(u16, Vec<&'a [u8]>),
    Transfer(u8, &'a [u8]),
    Exit(u16),
    Budget,
}
#[derive(Debug, Clone, Copy)]
pub enum Input {
    Advance,
    Elapsed(u32),
    Select(usize),
}
#[derive(Debug, Clone)]
pub struct Vm<'p, 'a> {
    program: &'p Program<'a>,
    pc: usize,
    values: BTreeMap<u16, i32>,
    choices: Option<Vec<(usize, &'a [u8])>>,
    blocked: Option<Event<'a>>,
}
impl<'p, 'a> Vm<'p, 'a> {
    pub fn pc(&self) -> usize {
        self.pc
    }
    pub fn value(&self, addr: u16) -> Option<i32> {
        self.values.get(&addr).copied()
    }
    pub fn transfer(&mut self, program: &'p Program<'a>) -> Result<(), Fault> {
        if self.program.dialect != program.dialect
            || !matches!(self.blocked, Some(Event::Transfer(..)))
        {
            return Err(Fault {
                pc: self.pc,
                reason: "unexpected script transfer",
            });
        }
        self.program = program;
        self.pc = 0;
        self.blocked = None;
        self.choices = None;
        Ok(())
    }
    pub fn resume(&mut self, input: Input) -> Result<(), Fault> {
        let err = Fault {
            pc: self.pc,
            reason: "unexpected input",
        };
        match (&self.blocked, input) {
            (Some(Event::Text(..)), Input::Advance) => {}
            (Some(Event::Wait(n)), Input::Elapsed(dt)) => {
                if dt < *n {
                    self.blocked = Some(Event::Wait(n - dt));
                    return Ok(());
                }
            }
            (Some(Event::Choice(..)), Input::Select(i)) => {
                self.pc = self.choices.as_ref().and_then(|v| v.get(i)).ok_or(err)?.0;
                self.choices = None;
            }
            _ => return Err(err),
        }
        self.blocked = None;
        Ok(())
    }
    pub fn run(&mut self, budget: usize) -> Result<Event<'a>, Fault> {
        if let Some(event) = &self.blocked {
            return Ok(event.clone());
        }
        for _ in 0..budget {
            let pc = self.pc;
            let fail = |reason| Fault { pc, reason };
            let &(mut next, ref op) = self
                .program
                .code
                .get(&pc)
                .ok_or_else(|| fail("fell off script"))?;
            let mut event = None;
            match *op {
                Op::Set(k, v) => {
                    self.values.insert(k, v);
                }
                Op::Add(k, v) => {
                    let old = self
                        .value(k)
                        .ok_or_else(|| fail("uninitialized variable"))?;
                    self.values
                        .insert(k, old.checked_add(v).ok_or_else(|| fail("overflow"))?);
                }
                Op::Jump(dest) => next = dest,
                Op::Text(mode, t) => event = Some(Event::Text(mode, t)),
                Op::Transfer(mode, t) => event = Some(Event::Transfer(mode, t)),
                Op::Wait(n) => event = Some(Event::Wait(n)),
                Op::Exit(code) => event = Some(Event::Exit(code)),
                Op::Begin if self.choices.is_none() => self.choices = Some(Vec::new()),
                Op::Begin => return Err(fail("nested selection")),
                Op::Option(dest, t) => {
                    let list = self
                        .choices
                        .as_mut()
                        .ok_or_else(|| fail("option outside selection"))?;
                    if list.len() >= 1024 {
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
                self.blocked = Some(ev.clone());
                return Ok(ev);
            }
        }
        Ok(Event::Budget)
    }
}
