use crate::{
    Game, Script,
    render::Renderer,
    vm::{Event, Vm},
};
use chrono::{Datelike, Local, Timelike};
use std::{
    io,
    path::{Path, PathBuf},
};
use system_epsilon::{
    Revision,
    save::{self, Config, Slot, SlotTime},
};

pub(crate) fn local_time() -> SlotTime {
    let now = Local::now();
    SlotTime {
        year: now.year() as u16,
        month: now.month() as u16,
        day: now.day() as u16,
        hour: now.hour() as u16,
        minute: now.minute() as u16,
    }
}

fn omega_preview(pixels: &[u8]) -> Result<Vec<u8>, String> {
    if pixels.len() != 1280 * 720 * 4 {
        return Err("invalid Omega frame extent".into());
    }
    let mut preview = Vec::with_capacity(142 * 80 * 4);
    for y in 0..80 {
        let row = ((2 * y + 1) * 720 / 160) * 1280;
        for x in 0..142 {
            let at = (row + (2 * x + 1) * 1280 / 284) * 4;
            preview.extend_from_slice(&pixels[at..at + 4]);
        }
    }
    Ok(preview)
}

pub(crate) struct Storage {
    pub directory: PathBuf,
    pub writable: bool,
}

impl Storage {
    pub fn open(game: &Game, redirected: Option<&Path>) -> Result<Self, String> {
        let directory = game
            .save_directory(redirected)
            .map_err(|_| "invalid or ambiguous save directory")?;
        // The installation is never a write target. Only an explicit host storage root is private.
        let writable = if redirected.is_some() {
            let root = game
                .root
                .canonicalize()
                .map_err(|_| "cannot resolve game root")?;
            !directory.starts_with(&root) && !root.starts_with(&directory)
        } else {
            false
        };
        Ok(Self {
            directory,
            writable,
        })
    }

    pub fn configuration(&self, rev: Revision) -> Result<Config, String> {
        if !self
            .directory
            .join("Config.dat")
            .try_exists()
            .map_err(|_| "cannot inspect native config")?
        {
            return Ok(Config::initial(rev));
        }
        Config::load(&self.directory, rev).map_err(|_| "invalid native config".into())
    }

    pub fn persist_config(&self, config: &Config) -> Result<(), String> {
        if self.writable {
            save::commit(&self.directory, None, Some(config), |_| unreachable!())
                .map_err(|e| format!("native settings commit: {}", e.kind()))?;
        }
        Ok(())
    }

    pub fn load(&self, game: &mut Game, id: u32) -> Result<(Script, Slot), String> {
        let revision = game.dialect.epsilon().ok_or("not an Epsilon game")?;
        let slot =
            Slot::load(&self.directory, revision, id).map_err(|_| "cannot read native slot")?;
        let script = game.validate_slot(&slot)?;
        Ok((script, slot))
    }

    pub(crate) fn omega_save(
        &self,
        game: &mut Game,
        id: u8,
        script: &Script,
        vm: &mut Vm<'_, '_>,
        bgm: &[u8],
        pixels: &[u8],
    ) -> Result<(), String> {
        if !self.writable {
            return Err("private save directory required".into());
        }
        let now = Local::now();
        let time = [
            now.year() as u16,
            now.month() as u16,
            now.day() as u16,
            now.hour() as u16,
            now.minute() as u16,
            now.second() as u16,
        ];
        let slot = vm
            .capture_omega(&script.name, bgm, time)
            .map_err(|_| "unsupported Omega save state")?;
        let preview = omega_preview(pixels)?;
        let state = vm
            .machine_mut()
            .omega
            .as_mut()
            .ok_or("missing Omega config")?;
        state
            .commit_slot(&self.directory, id, &slot, &preview, |candidate| {
                let saved = game
                    .script(candidate.script())
                    .map_err(|_| io::ErrorKind::InvalidData)?;
                let p =
                    crate::vm::Program::parse(crate::vm::Dialect::O1, saved.ordinal, &saved.bytes)
                        .map_err(|_| io::ErrorKind::InvalidData)?;
                p.start()
                    .restore_omega(&saved.name, candidate)
                    .map_err(|_| io::ErrorKind::InvalidData.into())
            })
            .map_err(|e| format!("Omega slot {id:02}: {}", e.kind()))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save(
        &self,
        game: &mut Game,
        id: u32,
        script: &Script,
        vm: &Vm<'_, '_>,
        event: &Event<'_>,
        scene: &SceneState,
        renderer: &Renderer,
        memo: Option<&[u8]>,
    ) -> Result<(), String> {
        if !self.writable {
            return Err("private save directory required".into());
        }
        let (mode, pc, registers) = vm
            .checkpoint()
            .ok_or("not a resumable Epsilon checkpoint")?;
        let state = vm.epsilon_state().ok_or("not an Epsilon session")?;
        let mut slot = match state.config().revision() {
            Revision::E1 => Slot::new_e1(&script.name, pc, local_time()),
            Revision::E2 => Slot::new_e2(&script.name, pc, local_time()),
        }
        .map_err(|_| "invalid native checkpoint")?;
        slot.set_state(mode);
        if let Some(text) = memo {
            slot.set_e2_memo(text).map_err(|_| "invalid E2 memo")?;
        }
        slot.set_registers(registers)
            .map_err(|_| "invalid Epsilon register bank")?;
        slot.set_history(vm.history());
        let (line, speaker) = match event {
            Event::Text(_, line) => (*line, vm.speaker()),
            Event::Choice(..) => (vm.history().last_dialogue().unwrap_or_default(), &[][..]),
            _ => return Err("not a resumable script event".into()),
        };
        scene
            .store(&mut slot, state, renderer, line, speaker)
            .map_err(|_| "invalid Epsilon presentation record")?;
        save::commit(
            &self.directory,
            Some((id, &slot)),
            Some(state.config()),
            |slot| {
                game.validate_slot(slot)
                    .map(|_| ())
                    .map_err(|_| io::ErrorKind::InvalidData.into())
            },
        )
        .map_err(|e| format!("native slot commit: {}", e.kind()))
    }
}

#[derive(Default)]
struct Layer {
    name: Vec<u8>,
    attribute: u8,
    words: [u16; 2],
}

#[derive(Default)]
pub(crate) struct SceneState {
    layers: [Layer; 15],
    background: Vec<u8>,
    preloads: [Vec<u8>; 10],
    color: u32,
    window: u8,
    curtain: u8,
    framed: bool,
    bgm: Vec<u8>,
    effect: Vec<u8>,
}

fn track(name: &mut Vec<u8>, stem: &[u8]) {
    name.clear();
    name.extend_from_slice(stem);
    name.extend_from_slice(b".ogg");
}

impl SceneState {
    pub fn observe(&mut self, event: &Event<'_>, revision: Revision) {
        use system_epsilon::{Scene, audio::Command as A, layers::Command as L};
        match *event {
            Event::Transfer(..) | Event::ClearEpsilonCast => {
                let count = if revision == Revision::E1 {
                    for name in &mut self.preloads {
                        name.clear();
                    }
                    15
                } else {
                    10
                };
                for layer in &mut self.layers[..count] {
                    layer.name.clear();
                    layer.attribute = 0;
                    layer.words = [0; 2];
                }
            }
            Event::Layers(L::Background {
                layer: 1,
                name,
                framed,
            }) if revision == Revision::E1 => {
                self.background = name.to_vec();
                self.framed = framed;
                self.clear_cast();
            }
            Event::Layers(L::Preload { slot, name }) if revision == Revision::E1 => {
                self.preloads[usize::from(slot)] = name.to_vec();
            }
            Event::Layers(L::Restore { .. }) if revision == Revision::E1 => self.clear_cast(),
            Event::Narration(system_epsilon::narration::Command::Reset)
                if revision == Revision::E1 =>
            {
                for name in &mut self.preloads {
                    name.clear();
                }
            }
            Event::Scene(Scene::Fill { layer: 1, color }) if revision == Revision::E1 => {
                self.background = vec![1];
                self.color = color;
                self.framed = false;
                self.clear_cast();
            }
            Event::Layers(L::Background {
                layer: 1,
                name,
                framed,
            }) => {
                self.layers[1].name = name.to_vec();
                self.framed = framed;
            }
            Event::Layers(L::Character { layer, name }) => {
                self.layers[usize::from(layer)] = Layer {
                    name: name.to_vec(),
                    ..Default::default()
                }
            }
            Event::Layers(L::Place {
                layer,
                cell,
                center,
                top,
            }) => {
                let actor = &mut self.layers[usize::from(layer)];
                actor.attribute = cell;
                actor.words = [
                    center as u16,
                    if revision == Revision::E1 {
                        1
                    } else {
                        top as u16
                    },
                ];
            }
            Event::Scene(Scene::Fill { layer: 1, color }) => {
                self.layers[1].name = vec![1];
                self.color = color;
                self.framed = false;
            }
            Event::Scene(Scene::Card(chapter)) if revision == Revision::E1 => {
                self.curtain = chapter
            }
            Event::Scene(Scene::Window(mode)) => self.window = mode,
            Event::Music(stem, _) | Event::Audio(A::Music { stem, .. }) => {
                track(&mut self.bgm, stem)
            }
            Event::StopMusic | Event::Audio(A::StopMusic | A::FadeMusic(_)) => self.bgm.clear(),
            Event::Effect(1, stem, true)
            | Event::Audio(A::Effect {
                channel: 1,
                stem,
                repeat: true,
                ..
            }) => track(&mut self.effect, stem),
            Event::Audio(
                A::StopEffect(1)
                | A::FadeEffect(_)
                | A::Effect {
                    channel: 1,
                    repeat: false,
                    ..
                },
            )
            | Event::Effect(1, _, false) => self.effect.clear(),
            _ => {}
        }
    }

    fn clear_cast(&mut self) {
        for actor in &mut self.layers {
            actor.words[1] = 0;
        }
        for name in &mut self.preloads {
            name.clear();
        }
    }

    pub fn from_slot(slot: &Slot) -> Result<Self, String> {
        let e1 = slot.revision() == Revision::E1;
        let color = if e1 { 0x89b0 } else { 0x1d52b8 };
        let mut state = Self {
            color: u32::from_le_bytes(slot.as_bytes()[color..color + 4].try_into().unwrap()),
            window: slot.window(),
            framed: !e1 && slot.as_bytes()[0x1d5750] != 0,
            bgm: slot.bgm().to_vec(),
            effect: slot.loop_effect().to_vec(),
            ..Default::default()
        };
        if e1 {
            state.curtain = slot.as_bytes()[0x9040];
            state.background = slot
                .e1_image_name(1, false)
                .map_err(|_| "invalid saved E1 background")?
                .to_vec();
            for (i, name) in state.preloads.iter_mut().enumerate() {
                *name = slot
                    .e1_image_name(i, true)
                    .map_err(|_| "invalid E1 preload")?
                    .to_vec();
            }
        }
        for (i, dest) in state.layers.iter_mut().take(slot.layer_count()).enumerate() {
            let layer = slot.layer(i).map_err(|_| "invalid saved actor layer")?;
            *dest = Layer {
                name: layer.name.to_vec(),
                attribute: layer.attribute,
                words: layer.words,
            };
        }
        Ok(state)
    }

    pub fn restore_layers(&self, renderer: &mut Renderer, slot: &Slot) -> Result<(), String> {
        use system_epsilon::layers::Command;
        let e1 = slot.revision() == Revision::E1;
        renderer.set_day(slot.as_bytes()[if e1 { 0x903f } else { 0x1d5747 }]);
        let background = if e1 {
            &self.background
        } else {
            &self.layers[1].name
        };
        match background.as_slice() {
            [] => {}
            [1] => {
                renderer.layers(Command::Fill {
                    layer: 1,
                    color: self.color,
                })?;
            }
            name => {
                renderer.layers(Command::Background {
                    layer: 1,
                    framed: self.framed,
                    name,
                })?;
            }
        }
        if e1 {
            for (i, actor) in self.layers.iter().enumerate() {
                if actor.name.is_empty() {
                    continue;
                }
                renderer.layers(Command::Character {
                    layer: i as u8,
                    name: &actor.name,
                })?;
                if actor.words[1] != 0 {
                    renderer.layers(Command::Place {
                        layer: i as u8,
                        cell: actor.attribute,
                        center: actor.words[0] as i16,
                        top: 0,
                    })?;
                }
            }
            if !background.is_empty() {
                renderer.layers(Command::Present {
                    effect: 0,
                    duration: 0,
                })?;
            }
            for (i, name) in self.preloads.iter().enumerate() {
                if !name.is_empty() {
                    renderer.layers(Command::Preload {
                        slot: i as u8,
                        name,
                    })?;
                }
            }
            renderer.scene(1.0, system_epsilon::Scene::Window(self.window))?;
            renderer.restore_text_cursor(slot);
            return Ok(());
        }
        for (i, layer) in self
            .layers
            .iter()
            .enumerate()
            .take(slot.layer_count())
            .skip(2)
        {
            if !layer.name.is_empty() {
                renderer.layers(Command::Character {
                    layer: i as u8,
                    name: &layer.name,
                })?;
            }
        }
        renderer.restore_front(slot)
    }

    fn store(
        &self,
        slot: &mut Slot,
        state: &system_epsilon::control::State,
        renderer: &Renderer,
        line: &[u8],
        speaker: &[u8],
    ) -> io::Result<()> {
        for (i, layer) in self.layers.iter().enumerate().take(slot.layer_count()) {
            slot.set_layer(
                i,
                save::Layer {
                    name: &layer.name,
                    attribute: layer.attribute,
                    words: layer.words,
                },
            )?;
        }
        slot.set_text_cursor(
            renderer
                .text_cursor(line)
                .map_err(|_| io::ErrorKind::InvalidData)?,
        );
        slot.set_drawing_region(renderer.drawing_region);
        if slot.revision() == Revision::E1 {
            slot.set_e1_image_name(1, false, &self.background)?;
            for (i, name) in self.preloads.iter().enumerate() {
                slot.set_e1_image_name(i, true, name)?;
            }
            slot.set_e1_presentation(
                state,
                &self.bgm,
                &self.effect,
                line,
                speaker,
                self.window,
                self.color,
            )?;
            slot.set_e1_curtain(self.curtain)?;
            slot.set_e1_speaker_index(renderer.e1_speaker_index(speaker)?)?;
            let preview = crate::e1_slots::native_thumbnail(renderer.front_pixels())
                .map_err(|_| io::ErrorKind::InvalidData)?;
            return slot.set_image(&preview);
        }
        slot.set_e2_presentation(
            &self.bgm,
            &self.effect,
            line,
            speaker,
            self.window,
            self.framed,
            self.color,
            state,
        )?;
        slot.set_rgba_image(renderer.front_pixels())
    }
}

#[test]
fn omega_quick_preview_samples_pixel_centers_and_keeps_rgba() {
    let mut pixels = vec![0; 1280 * 720 * 4];
    let first = (4 * 1280 + 4) * 4;
    let last = (715 * 1280 + 1275) * 4;
    pixels[first..first + 4].copy_from_slice(&[1, 2, 3, 4]);
    pixels[last..last + 4].copy_from_slice(&[5, 6, 7, 8]);
    let result = omega_preview(&pixels).unwrap();
    assert_eq!(&result[..4], &[1, 2, 3, 4]);
    assert_eq!(&result[142 * 80 * 4 - 4..], &[5, 6, 7, 8]);
    assert!(omega_preview(&pixels[4..]).is_err());
}
