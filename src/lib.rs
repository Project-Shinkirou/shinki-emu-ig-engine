//! One native library for both IG engine families.
mod audio;
mod backlog;
mod chapter;
mod core;
mod e1_cards;
mod e1_exit;
mod e1_extras;
mod e1_history;
mod e1_menu;
mod e1_settings;
mod e1_slots;
mod e1_staff;
mod e1_title;
mod e2_menu;
mod extras;
mod eyecatch;
mod inference;
mod map;
mod movie;
mod notebook;
mod persistence;
mod prologue;
mod render;
mod session;
mod settings;
mod slots;
mod staff;
mod text_output;
mod title;
mod vfs;
pub mod vm;

pub use ig_resources::{Archive, Layout, inspect};
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
};
use vm::Dialect;

struct Script {
    name: Vec<u8>,
    ordinal: usize,
    bytes: Vec<u8>,
    encoding: &'static encoding_rs::Encoding,
}

// 43B2D0 and 4AC5B0 load text, not VM bytecode. Never invert these bytes.
fn e1_text(root: &Path, name: &str) -> Result<Vec<u8>, String> {
    let leaf = name
        .strip_suffix(".tx")
        .ok_or("invalid E1 text extension")?;
    if leaf.is_empty() || !leaf.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err("invalid E1 text name".into());
    }
    let relative = format!("script/{name}");
    match root.join(&relative).symlink_metadata() {
        Ok(_) => {
            let path = shinki_emu_sdk::resolve_game_file(root, &relative)
                .map_err(|_| "invalid E1 text path")?;
            let file = std::fs::File::open(path).map_err(|_| "cannot open loose E1 text")?;
            let size = file.metadata().map_err(|_| "cannot stat E1 text")?.len();
            read_script(file, size)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let mut bank =
                Archive::open(root, "script.dat").map_err(|_| "cannot open E1 script bank")?;
            let input = bank.entry(name.as_bytes()).map_err(|_| "missing E1 text")?;
            let size = input.limit();
            read_script(input, size)
        }
        Err(_) => Err("cannot inspect E1 text path".into()),
    }
}

fn read_script(mut input: impl Read, size: u64) -> Result<Vec<u8>, String> {
    if size == 0 || size > 16 * 1024 * 1024 {
        return Err("invalid script size".into());
    }
    let mut bytes = vec![0; size as usize];
    input
        .read_exact(&mut bytes)
        .map_err(|_| "truncated script")?;
    Ok(bytes)
}

struct Game {
    dialect: Dialect,
    scripts: Archive,
    root: PathBuf,
}

impl Game {
    fn identify(root: &Path) -> io::Result<Self> {
        let (scripts, dialect) = match (
            root.join("script.dat").try_exists()?,
            root.join("script.iga").try_exists()?,
        ) {
            (true, false) => {
                let scripts = Archive::open(root, "script.dat")?;
                let dialect = match system_epsilon::identify(root, &scripts)? {
                    system_epsilon::Revision::E1 => Dialect::E1,
                    system_epsilon::Revision::E2 => Dialect::E2,
                };
                (scripts, dialect)
            }
            (false, true) => {
                let scripts = Archive::open(root, "script.iga")?;
                system_omega::identify(root, &scripts)?;
                (scripts, Dialect::O1)
            }
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        Ok(Self {
            dialect,
            scripts,
            root: root.to_owned(),
        })
    }

    fn save_directory(&self, redirected: Option<&Path>) -> io::Result<PathBuf> {
        if let Some(path) = redirected {
            if !path.is_absolute() || !path.symlink_metadata()?.is_dir() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            return path.canonicalize();
        }
        let standard = self.root.join("save");
        let translated = self.root.join("savecn");
        let dir = if self.dialect == Dialect::E1 && translated.try_exists()? {
            if standard.try_exists()? {
                return Err(io::ErrorKind::InvalidData.into());
            }
            translated
        } else {
            standard
        };
        if dir.try_exists()?
            && (!dir.symlink_metadata()?.is_dir()
                || !dir.canonicalize()?.starts_with(self.root.canonicalize()?))
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(dir)
    }

    fn validate_slot(&mut self, slot: &system_epsilon::save::Slot) -> Result<Script, String> {
        if self.dialect.epsilon() != Some(slot.revision()) {
            return Err("slot belongs to a different Epsilon revision".into());
        }
        let script = self.script(slot.script())?;
        let program = vm::Program::parse(self.dialect, script.ordinal, &script.bytes)
            .map_err(|fault| format!("{fault:?}"))?;
        if !program.is_boundary(slot.pc()) {
            return Err("saved PC does not match selected script source".into());
        }
        if !matches!(slot.state(), 3 | 17) {
            return Err("unsupported native checkpoint".into());
        }
        system_epsilon::history::History::validate(slot).map_err(|_| "invalid history data")?;
        if self.dialect == Dialect::E1
            && (slot.as_bytes()[0x91bc] > 45 || slot.as_bytes()[0x97eb] > 100)
        {
            return Err("invalid E1 notebook counts".into());
        }
        if slot.state() == 0x11 && script.bytes[slot.pc() as usize] != 0x1c {
            return Err("saved selection does not begin at a choice group".into());
        }
        if slot.state() == 3 || self.dialect == Dialect::E2 {
            let start = if self.dialect == Dialect::E1 {
                0x8abc
            } else {
                0x1d53c4
            };
            let saved = &slot.as_bytes()[start..start + 256];
            let saved = saved.split(|&b| b == 0).next().unwrap();
            let compatible = if slot.state() == 3 {
                program.dialogue_before(slot.pc()) == Some(saved)
            } else {
                program.matches_e2_choice(slot.pc(), saved)
            };
            if !compatible {
                return Err("saved line does not match selected script source".into());
            }
        }
        Ok(script)
    }

    // E2's translated edition can keep start.s in the original archive.
    fn e2_menu_encoding(&self) -> io::Result<&'static encoding_rs::Encoding> {
        if self.root.join("script").try_exists()? {
            for key in self.scripts.names().filter(|key| key.ends_with(b".s")) {
                if ig_resources::loose_script(&self.root, key)?.is_some() {
                    return Ok(encoding_rs::GBK);
                }
            }
        }
        Ok(encoding_rs::SHIFT_JIS)
    }

    fn script(&mut self, name: &[u8]) -> Result<Script, String> {
        let key = name.to_ascii_lowercase();
        let ordinal = self
            .scripts
            .names()
            .filter(|n| n.ends_with(b".s"))
            .position(|n| n == key)
            .ok_or("unknown script target")?
            + 1;
        let (mut bytes, encoding) = if self.dialect == Dialect::O1 {
            // Himorogi.dll 1000ADD0: mode 1 checks mounted /data/<archive>/ before /boot/.
            match self.scripts.entry(&key) {
                Ok(input) => {
                    let size = input.limit();
                    (read_script(input, size)?, encoding_rs::SHIFT_JIS)
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    let file = ig_resources::loose_script(&self.root, &key)
                        .map_err(|_| "invalid script override")?
                        .ok_or("cannot open script")?;
                    let size = file
                        .metadata()
                        .map_err(|_| "cannot stat loose script")?
                        .len();
                    (read_script(file, size)?, encoding_rs::SHIFT_JIS)
                }
                Err(_) => return Err("cannot open script".into()),
            }
        } else if let Some(file) =
            ig_resources::loose_script(&self.root, &key).map_err(|_| "invalid script override")?
        {
            let size = file
                .metadata()
                .map_err(|_| "cannot stat loose script")?
                .len();
            let encoding = if self.dialect == Dialect::E2 {
                encoding_rs::GBK
            } else {
                encoding_rs::SHIFT_JIS
            };
            (read_script(file, size)?, encoding)
        } else {
            let input = self.scripts.entry(&key).map_err(|_| "cannot open script")?;
            let size = input.limit();
            (read_script(input, size)?, encoding_rs::SHIFT_JIS)
        };
        ig_resources::normalize_script(&mut bytes);
        Ok(Script {
            name: key,
            ordinal,
            bytes,
            encoding,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vm::{Event, Program};

    #[test]
    fn script_overlay_is_selected_before_the_archive_and_normalized_once() {
        let root = std::env::temp_dir().join(format!("ig-script-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let mut pack = vec![0; 64];
        pack[..8].copy_from_slice(b"PACKDAT.");
        pack[8] = 1;
        pack[12] = 1;
        pack[16..23].copy_from_slice(b"start.s");
        pack[48] = 64;
        pack[56] = 5;
        pack[60] = 5;
        pack.extend([0xff, 0xfb, 0xff, 0xfe, !b'A']);
        std::fs::write(root.join("script.dat"), pack).unwrap();
        let mut game = Game {
            scripts: Archive::open(&root, "script.dat").unwrap(),
            dialect: Dialect::E2,
            root: root.clone(),
        };
        assert_eq!(game.script(b"START.S").unwrap().bytes, [0, 4, 0, 1, b'A']);
        assert_eq!(game.e2_menu_encoding().unwrap(), encoding_rs::SHIFT_JIS);
        let dir = root.join("script");
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("start.s");
        std::fs::write(&path, [0xff, 0xfb, 0xff, 0xfe, !b'B']).unwrap();
        assert_eq!(game.script(b"start.s").unwrap().bytes, [0, 4, 0, 1, b'B']);
        assert_eq!(game.e2_menu_encoding().unwrap(), encoding_rs::GBK);
        std::fs::write(&path, []).unwrap();
        assert!(game.script(b"start.s").is_err());
        assert!(ig_resources::loose_script(&root, b"../start.s").is_err());
        drop(game);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
        std::fs::remove_file(root.join("script.dat")).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    #[ignore = "requires the two local Epsilon installations"]
    fn local_samples_epsilon_script_boundaries() {
        let root = PathBuf::from(std::env::var_os("IG_GAME_ROOT").unwrap());
        for (name, dialect) in [("恋狱 ～月狂病～", Dialect::E2), ("壳之少女", Dialect::E1)]
        {
            let mut game = Game::identify(&root.join(name)).unwrap();
            let names: Vec<_> = game
                .scripts
                .names()
                .filter(|n| n.ends_with(b".s"))
                .map(<[u8]>::to_vec)
                .collect();
            if dialect == Dialect::E1 {
                let mut renderer = render::Renderer::new(&game.root, dialect).unwrap();
                let line = Event::Text(0, &[0x82, 0xa0]);
                let frame = renderer
                    .draw(&line, encoding_rs::SHIFT_JIS, None, b"")
                    .unwrap();
                let speakers = system_epsilon::map::Speakers::load(&game.root).unwrap();
                assert_eq!(
                    speakers.source(speakers.key(0).unwrap()).unwrap(),
                    Some((0, 0))
                );
                assert_eq!(
                    speakers.source(speakers.key(48).unwrap()).unwrap(),
                    Some((512, 208))
                );
                assert_eq!(speakers.source(b"unknown-speaker").unwrap(), None);
                assert_eq!(
                    speakers.atlas_index(speakers.key(0).unwrap()).unwrap(),
                    Some(1)
                );
                assert_eq!(
                    speakers.atlas_index(speakers.key(48).unwrap()).unwrap(),
                    Some(49)
                );
                let named = renderer
                    .draw(
                        &line,
                        encoding_rs::SHIFT_JIS,
                        None,
                        speakers.key(0).unwrap(),
                    )
                    .unwrap();
                assert!(frame[..442 * 3200] == named[..442 * 3200]);
                assert!(frame[442 * 3200..480 * 3200] != named[442 * 3200..480 * 3200]);
                let search = renderer
                    .scene(1., system_epsilon::Scene::Window(5))
                    .unwrap();
                assert!(search.is_none());
                assert!(
                    renderer
                        .draw(&line, encoding_rs::SHIFT_JIS, None, b"")
                        .unwrap()
                        == frame
                );
                renderer.e1_window_alpha = 0;
                let faded = renderer
                    .draw(&line, encoding_rs::SHIFT_JIS, None, b"")
                    .unwrap();
                assert!(frame[480 * 3200..] != faded[480 * 3200..]);
                let page = system_epsilon::Scene::Window(1);
                let first = renderer.scene(0., page).unwrap().unwrap();
                let mid = renderer.scene(0.5, page).unwrap().unwrap();
                let last = renderer.scene(1., page).unwrap().unwrap();
                assert!(first != mid && mid != last);
                let vertical = renderer
                    .draw(&line, encoding_rs::SHIFT_JIS, None, b"")
                    .unwrap();
                let repeat = renderer
                    .draw(&line, encoding_rs::SHIFT_JIS, None, b"A")
                    .unwrap();
                assert!(vertical == repeat);
                renderer.commit_vertical();
                assert!(
                    renderer
                        .draw(&line, encoding_rs::SHIFT_JIS, None, b"")
                        .unwrap()
                        != vertical
                );
                let window = render::image_asset(&game.root, "system/window2_w.bmp", None).unwrap();
                assert_eq!((window.width, window.height), (800, 600));
                assert!(
                    render::image_asset(&game.root, "system/window2_w.bmp", Some((720, 120)))
                        .is_err()
                );
                let state = system_epsilon::control::State::new(system_epsilon::Revision::E1);
                for (tag, count) in [(0x5a, 20), (0x5c, 9)] {
                    for i in 1..=count {
                        let mut map =
                            system_epsilon::map::Map::new(&game.root, &state, tag, i, 0).unwrap();
                        let selection = map.selection(0).unwrap();
                        assert!(game.scripts.lookup(&selection.target).is_some());
                    }
                }
                let key = game.scripts.names().find(|n| n.ends_with(b".tx")).unwrap();
                let text = e1_text(&game.root, std::str::from_utf8(key).unwrap()).unwrap();
                assert!(
                    encoding_rs::SHIFT_JIS
                        .decode_without_bom_handling_and_without_replacement(&text)
                        .is_some()
                );
                assert!(e1_text(&game.root, "../outside.tx").is_err());
            }
            let mut missing = std::collections::BTreeMap::new();
            let mut records = 0;
            let mut placed = [0; 2];
            let mut check = |bytes: &[u8], ordinal: usize, loose: bool| {
                let program = Program::parse(dialect, ordinal, bytes).unwrap();
                let mut surface = None;
                let mut narration = render::narration::Narration::default();
                for cmd in program.positioned() {
                    let renderer = surface
                        .get_or_insert_with(|| render::Renderer::new(&game.root, dialect).unwrap());
                    let encoding = if loose {
                        encoding_rs::GBK
                    } else {
                        encoding_rs::SHIFT_JIS
                    };
                    narration.apply(cmd, 0, encoding, renderer).unwrap();
                    narration.tick(0, false, renderer).unwrap();
                    let panel = narration.tick(1, false, renderer).unwrap().unwrap();
                    let text = narration.tick(2, true, renderer).unwrap().unwrap();
                    assert!(panel != text, "positioned line missing in script {ordinal}");
                    narration.tick(3, true, renderer).unwrap();
                    assert!(!narration.waiting());
                    placed[usize::from(loose)] += 1;
                }
                program.audit(bytes, &mut missing)
            };
            for (index, key) in names.iter().enumerate() {
                let entry = game.scripts.entry(key).unwrap();
                let size = entry.limit();
                let mut bytes = read_script(entry, size).unwrap();
                ig_resources::normalize_script(&mut bytes);
                records += check(&bytes, index + 1, false);
                if let Some(file) = ig_resources::loose_script(&game.root, key).unwrap() {
                    let size = file.metadata().unwrap().len();
                    let mut bytes = read_script(file, size).unwrap();
                    ig_resources::normalize_script(&mut bytes);
                    records += check(&bytes, index + 1, true);
                }
            }
            if dialect == Dialect::E2 {
                assert_eq!(placed, [17, 17]);
            }
            eprintln!(
                "{dialect:?} records={records} unsupported={} by_tag={missing:02X?}",
                missing.values().sum::<usize>()
            );
            assert!(
                missing.is_empty(),
                "{dialect:?} scripts contain unsupported modes: {missing:02X?}"
            );
            if dialect == Dialect::E2 {
                assert_eq!(
                    game.script(b"start.s").unwrap().encoding,
                    encoding_rs::SHIFT_JIS
                );
                assert_eq!(game.e2_menu_encoding().unwrap(), encoding_rs::GBK);
                let mut menu = e2_menu::Menu::new(&game.root).unwrap();
                let base = menu.frame().unwrap().unwrap();
                menu.input(&[shinki_emu_sdk::runtime::RuntimeEvent::PointerMove {
                    x: 750.,
                    y: 200.,
                }]);
                let hovered = menu.frame().unwrap().unwrap();
                menu.advance_hover(300);
                let settled = menu.frame().unwrap().unwrap();
                menu.advance_hover(10);
                assert!(menu.frame().unwrap().is_none());
                assert!((190..233).any(|y| {
                    let row = y * 800 * 4;
                    hovered[row + 480 * 4..row + 630 * 4] != settled[row + 480 * 4..row + 630 * 4]
                }));
                let row = 210 * 800 * 4;
                assert_ne!(
                    &base[row + 480 * 4..row + 798 * 4],
                    &hovered[row + 480 * 4..row + 798 * 4]
                );
                let mut renderer = render::Renderer::new(&game.root, dialect).unwrap();
                let mut positioned = render::narration::Narration::default();
                positioned
                    .apply(
                        system_epsilon::narration::Command::Text {
                            x: 10,
                            y: 10,
                            bytes: &[0x82, 0xa0],
                        },
                        0,
                        encoding_rs::SHIFT_JIS,
                        &mut renderer,
                    )
                    .unwrap();
                let translated = positioned
                    .replace_text("AB\nCD".into(), 10, &mut renderer)
                    .unwrap()
                    .unwrap();
                assert!(translated != renderer.current_frame());
                assert!(positioned.waiting());
                positioned.tick(11, true, &mut renderer).unwrap();
                assert!(!positioned.waiting());
                assert!(
                    positioned
                        .replace_text("late".into(), 12, &mut renderer)
                        .is_err()
                );
                let open = system_epsilon::Scene::Window(1);
                let clean = renderer.current_frame();
                let first = renderer.scene(0., open).unwrap().unwrap();
                let middle = renderer.scene(127. / 255., open).unwrap().unwrap();
                let last = renderer.scene(1., open).unwrap().unwrap();
                assert!(first == clean);
                assert!(middle != first && middle != last);
                assert!(renderer.current_frame() == clean);
                let line = Event::Text(0, &[0x82, 0xa0, 0x81, 0x42]);
                let first_column = renderer
                    .draw(&line, encoding_rs::SHIFT_JIS, None, b"")
                    .unwrap();
                assert!(first_column != last);
                let redraw = renderer
                    .draw(&line, encoding_rs::SHIFT_JIS, None, b"")
                    .unwrap();
                assert!(redraw == first_column);
                renderer.commit_vertical();
                let second = renderer
                    .draw(&line, encoding_rs::SHIFT_JIS, None, b"")
                    .unwrap();
                assert!(second != first_column);
                let cleared = renderer
                    .layers(system_epsilon::layers::Command::ClearPage)
                    .unwrap()
                    .unwrap();
                assert!(cleared == last);
                assert!(
                    renderer
                        .scene(1., system_epsilon::Scene::Window(0))
                        .unwrap()
                        .is_none()
                );
                let page = render::image_asset(&game.root, "system/window3.bmp", None).unwrap();
                assert_eq!((page.width, page.height), (760, 553));
                let catalog = system_epsilon::extras::Catalog::load(&game.root).unwrap();
                assert_eq!(catalog.icon(b"rin200a.bmp", 6), Some([194, 126]));
                assert_eq!(catalog.icon(b"kad100a.bmp", 0), Some([256, 128]));
                assert_eq!(catalog.face_grid(b"RIN200A.BMP"), Some([224, 160, 120, 84]));
                assert_eq!(catalog.face_grid(b"kad100a.bmp"), Some([190, 160, 118, 98]));
                assert_eq!(catalog.face_grid(b"missing.bmp"), None);
                let mut images = Archive::open_images(&game.root, "system.dat").unwrap();
                let mut selected = Vec::new();
                images
                    .entry(b"config_base.bmp")
                    .unwrap()
                    .read_to_end(&mut selected)
                    .unwrap();
                assert!(
                    selected == std::fs::read(game.root.join("system/config_base.bmp")).unwrap()
                );
                assert!(images.entry(b"../bmp/f0001_1.bmp").is_err());
                let mut packed = images.entry(b"window3.bmp").unwrap();
                let mut signature = [0; 2];
                packed.read_exact(&mut signature).unwrap();
                assert_eq!(&signature, b"BM");
            }
        }
    }

    #[test]
    #[ignore = "requires the two local Epsilon installations"]
    fn local_samples_epsilon_entry_to_interaction() {
        let root = PathBuf::from(std::env::var_os("IG_GAME_ROOT").unwrap());
        for (name, dialect) in [("恋狱 ～月狂病～", Dialect::E2), ("壳之少女", Dialect::E1)]
        {
            let mut game = Game::identify(&root.join(name)).unwrap();
            let start = game.script(b"start.s").unwrap();
            let entry = Program::parse(dialect, start.ordinal, &start.bytes).unwrap();
            let mut vm = entry.start();
            let Event::Transfer(0, target) = vm.run(1).unwrap() else {
                panic!("invalid entry")
            };
            let script = game.script(target).unwrap();
            let p = Program::parse(dialect, script.ordinal, &script.bytes).unwrap();
            let mut vm = p.start_transfer(vm.take_transfer().unwrap());
            let mut reached = false;
            for _ in 0..16 {
                match vm.run(100).unwrap() {
                    Event::Scene(_) | Event::Music(..) => continue,
                    Event::Choice(_, options) if dialect == Dialect::E2 => {
                        assert_eq!(options.len(), 2);
                        for i in 0..2 {
                            let mut branch = vm.clone();
                            branch.resume(vm::Input::Select(i)).unwrap();
                            assert!(matches!(
                                (i, branch.run(1).unwrap()),
                                (0, Event::Scene(_)) | (1, Event::Transfer(..))
                            ));
                        }
                    }
                    Event::Text(_, line) if dialect == Dialect::E1 => {
                        assert!(!line.is_empty());
                        assert!(vm.line_id().is_some());
                    }
                    _ => panic!("unexpected startup event"),
                }
                reached = true;
                break;
            }
            assert!(reached);
        }
    }

    #[test]
    #[ignore = "requires read-only E2 historical saves"]
    fn local_samples_e2_saved_pc_matches_selected_script() {
        use system_epsilon::{Revision, save::Slot};
        let root = PathBuf::from(std::env::var_os("IG_GAME_ROOT").unwrap()).join("恋狱 ～月狂病～");
        let mut game = Game::identify(&root).unwrap();
        let mut count = 0;
        for id in (0..40).chain(50..60) {
            let mut slot = Slot::load(&root.join("save"), Revision::E2, id).unwrap();
            let script = game.validate_slot(&slot).unwrap();
            let program = Program::parse(Dialect::E2, script.ordinal, &script.bytes).unwrap();
            let mut vm = program.start();
            vm.restore(&slot).unwrap();
            assert_eq!(vm.pc(), slot.pc() as usize);
            for (i, value) in slot.registers().enumerate() {
                assert_eq!(vm.value(i as u16), Some(value));
            }
            // Exercise the same image and cast reconstruction as prepare_load,
            // without opening a session or advancing the saved script.
            let scene = persistence::SceneState::from_slot(&slot).unwrap();
            let mut renderer = render::Renderer::new(&root, Dialect::E2).unwrap();
            scene
                .restore_layers(&mut renderer, &slot)
                .unwrap_or_else(|reason| panic!("slot {id}: {reason}"));
            let text = &slot.as_bytes()[0x1d53c4..0x1d54c4];
            let line = text.split(|&b| b == 0).next().unwrap();
            let cursor = renderer.text_cursor(line).unwrap();
            assert_eq!(cursor, slot.text_cursor(), "slot {id}: saved cursor");
            let before: [u8; 5] = slot.as_bytes()[0x1d5754..0x1d5759].try_into().unwrap();
            if slot.window() == 0 {
                renderer.saved_line_count = None;
                let (x, y, wraps) = renderer.text_cursor(line).unwrap();
                assert_eq!((x, y), (cursor.0, cursor.1));
                // Immediate completion can advance Y without incrementing +6442.
                assert!(cursor.2 <= wraps);
            }
            slot.set_text_cursor(cursor);
            assert_eq!(slot.as_bytes()[0x1d5754..0x1d5759], before);
            let region = renderer.drawing_region;
            let rect: [u8; 16] = slot.as_bytes()[0x20575c..0x20576c].try_into().unwrap();
            slot.set_drawing_region(region);
            assert_eq!(slot.as_bytes()[0x20575c..0x20576c], rect);
            let pixels = renderer.front_pixels();
            assert_eq!(pixels.len(), 800 * 600 * 4);
            assert!(
                pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(slot.image().as_chunks::<4>().0)
                    .all(|(&pixel, &source)| pixel == [source[2], source[1], source[0], 255]),
                "slot {id}: saved surface differs"
            );
            if slot.state() == 3 {
                assert_eq!(vm.checkpoint().unwrap().1, slot.pc());
            }
            let original = slot.state();
            slot.set_state(0xff);
            assert!(game.validate_slot(&slot).is_err());
            slot.set_state(original);
            if slot.state() == 0x11 {
                count += 1;
                let mut bytes = slot.as_bytes().to_vec();
                bytes[0x1d53c4..0x1d53c6].copy_from_slice(b"X\0");
                let mismatch = Slot::parse(Revision::E2, bytes).unwrap();
                assert!(
                    game.validate_slot(&mismatch).is_err(),
                    "slot {id}: accepted unrelated choice context"
                );
            }
            let name = slot.script().to_vec();
            slot.set_position(&name, script.bytes.len() as u32).unwrap();
            assert!(game.validate_slot(&slot).is_err());
        }
        assert_eq!(count, 27);
    }
}

#[cfg(test)]
mod omega_stream_tests {
    use super::*;
    use crate::vm::{Event, Program};
    #[test]
    fn iga_v2_stream_decodes_before_loose_boot_fallback() {
        let root = std::env::temp_dir().join(format!("ig-omega-stream-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let mut iga = vec![0; 16];
        iga[..4].copy_from_slice(b"IGA0");
        iga[8] = 2;
        iga[12] = 2;
        iga.extend([7, 1, 1, 11, 15]);
        iga.extend(b"start.s".iter().map(|b| b * 2 + 1));
        // Inverted [0, 4, 0, 1, b'A'] XORed with (i + 2) per Himorogi.dll 1001C4B0.
        let payload = [0xffu8, 0xfb, 0xff, 0xfe, !b'A'];
        iga.extend(
            payload
                .iter()
                .enumerate()
                .map(|(i, &b)| b ^ (i as u8).wrapping_add(2)),
        );
        std::fs::write(root.join("script.iga"), iga).unwrap();
        let mut game = Game {
            scripts: Archive::open(&root, "script.iga").unwrap(),
            dialect: Dialect::O1,
            root: root.clone(),
        };
        assert_eq!(game.script(b"start.s").unwrap().bytes, [0, 4, 0, 1, b'A']);
        // Mounted /data/script takes precedence over /boot/script/start.s in Himorogi OpenStream mode 1.
        std::fs::create_dir(root.join("script")).unwrap();
        std::fs::write(root.join("script/start.s"), [0xff, 0xfb, 0xff, 0xfe, !b'B']).unwrap();
        assert_eq!(game.script(b"start.s").unwrap().bytes, [0, 4, 0, 1, b'A']);
        drop(game);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "requires local FLOWERS 春篇 installation under IG_GAME_ROOT"]
    fn local_samples_omega_scripts_and_assets() {
        let root = PathBuf::from(std::env::var_os("IG_GAME_ROOT").unwrap()).join("FLOWERS 春篇");
        let mut game = Game::identify(&root).unwrap();
        assert_eq!(game.dialect, Dialect::O1);
        let names: Vec<_> = game
            .scripts
            .names()
            .filter(|n| n.ends_with(b".s"))
            .map(<[u8]>::to_vec)
            .collect();
        assert_eq!(names.len(), 89);
        let mut records = 0usize;
        let mut missing = std::collections::BTreeMap::new();
        for (i, key) in names.iter().enumerate() {
            let script = game.script(key).unwrap();
            let program = Program::parse(Dialect::O1, i + 1, &script.bytes).unwrap();
            records += program.audit(&script.bytes, &mut missing);
        }
        assert!(missing.is_empty(), "O1 unsupported opcodes: {missing:02X?}");
        assert!(records > 80_000);
        // Verify start.s transfers to a real scenario script and reaches interaction.
        let start = game.script(b"start.s").unwrap();
        let entry = Program::parse(Dialect::O1, start.ordinal, &start.bytes).unwrap();
        let mut vm = entry.start();
        let Event::Transfer(0, target) = vm.run(16).unwrap() else {
            panic!("O1 start.s did not transfer");
        };
        let first = game.script(target).unwrap();
        let prog = Program::parse(Dialect::O1, first.ordinal, &first.bytes).unwrap();
        let mut vm = prog.start_transfer(vm.take_transfer().unwrap());
        let mut saw_present = false;
        for _ in 0..64 {
            match vm.run(100).unwrap() {
                Event::OmegaPresent(_) => {
                    saw_present = true;
                    break;
                }
                Event::Text(..) | Event::Choice(..) => break,
                _ => {}
            }
        }
        assert!(saw_present);
        // Verify real IGA v2 assets decode and render across opening, title, settings, slots, credits.
        let mut renderer = render::Renderer::new(&root, Dialect::O1).unwrap();
        let state = system_omega::control::State::default();
        let opening = system_omega::opening::Opening::default();
        let frame = renderer.omega_opening(opening.frame().unwrap()).unwrap();
        assert_eq!(frame.len(), 1280 * 720 * 4);
        let title = renderer
            .omega_title(system_omega::title::Menu::default(), &state, 9813)
            .unwrap();
        assert_eq!(title.len(), 1280 * 720 * 4);
        let settings = renderer
            .omega_settings(&state, system_omega::control::settings::Panel::default())
            .unwrap();
        assert_eq!(settings.len(), 1280 * 720 * 4);
        let credits = system_omega::credits::Credits::new(1);
        let credit_frame = renderer.omega_credits(credits.frame(1000).unwrap()).unwrap();
        assert_eq!(credit_frame.len(), 1280 * 720 * 4);
    }

    #[test]
    #[ignore = "requires local 壳之少女 installation under IG_GAME_ROOT"]
    fn local_samples_e1_native_assets_and_chapter_card() {
        let root = PathBuf::from(std::env::var_os("IG_GAME_ROOT").unwrap()).join("壳之少女");
        // Verify PACKDAT 0x10000 decodes all previously inaccessible E1 system/bmp/chara assets.
        for (path, dims) in [
            ("system/maku_base.bmp", (800, 600)),
            ("system/maku_w.bmp", (800, 160)),
            ("system/noise.bmp", (1200, 1800)),
            ("system/maku_t_00.bmp", (230, 440)),
            ("system/window2.bmp", (800, 600)),
            ("system/win_menu.bmp", (80, 158)),
            ("system/window_p.bmp", (610, 64)),
            ("system/window2_p.bmp", (80, 314)),
            ("system/gaiji.bmp", (936, 24)),
            ("system/C_WAIT.bmp", (480, 60)),
            ("system/click_wait03.bmp", (140, 20)),
            ("system/logo01.bmp", (800, 600)),
            ("system/title_bg.bmp", (800, 600)),
        ] {
            let img = render::image_asset(&root, path, Some(dims)).unwrap();
            assert_eq!((img.width, img.height), dims, "{path}");
        }
        // Drive real E1 title startup and 49A250 chapter card on real decoded assets.
        let cfg = system_epsilon::save::Config::initial(system_epsilon::Revision::E1);
        let mut title = e1_title::Title::new(&root, &cfg).unwrap();
        let (title_frame, _) = title.tick(1000, &[]).unwrap();
        assert_eq!(title_frame.unwrap().len(), 800 * 600 * 4);
        let prev = std::sync::Arc::new(vec![128u8; 800 * 600 * 4]);
        let mut card = e1_cards::ChapterCard::new(&root, 0, prev).unwrap();
        let (f1, a1, d1) = card.tick(400, &[], false);
        assert!(f1.is_some() && a1.is_none() && !d1);
        card.tick(400, &[], false); // In -> Title
        card.tick(800, &[], false); // Title -> Hold
        let (_, a2, _) = card.tick(2000, &[], false); // Hold -> Out
        assert_eq!(a2, Some(e1_cards::ChapterAudio::FadeOut(800)));
        card.tick(800, &[], false); // Out -> Exit
        let (_, a3, done) = card.tick(0, &[], false);
        assert!(done && a3 == Some(e1_cards::ChapterAudio::Stop));
    }

    #[test]
    #[ignore = "requires local E1, E2, and O1 installations under IG_GAME_ROOT"]
    fn local_samples_full_static_archive_coverage() {
        use std::io::Read;
        let base = PathBuf::from(std::env::var_os("IG_GAME_ROOT").unwrap());
        let check_headers = |root: &Path, archive_name: &str, kind: &str| -> usize {
            let mut archive = Archive::open(root, archive_name).unwrap();
            let names: Vec<_> = archive.names().map(<[u8]>::to_vec).collect();
            let mut count = 0usize;
            for name in &names {
                let mut reader = archive.entry(name).unwrap();
                let mut head = [0u8; 4];
                reader.read_exact(&mut head).unwrap();
                match kind {
                    "bmp" => assert_eq!(&head[..2], b"BM", "{archive_name}/{name:?}"),
                    "img" => assert!(
                        &head[..2] == b"BM" || head == *b"\x89PNG",
                        "{archive_name}/{name:?}: {head:02X?}"
                    ),
                    "ogg" => assert_eq!(&head, b"OggS", "{archive_name}/{name:?}"),
                    "mpg" => assert_eq!(&head, b"\x00\x00\x01\xba", "{archive_name}/{name:?}"),
                    _ => unreachable!(),
                }
                count += 1;
            }
            count
        };

        // O1 (FLOWERS 春篇): all 7 media/asset IGA v2 archives (script.iga covered in omega test).
        let o1 = base.join("FLOWERS 春篇");
        assert_eq!(check_headers(&o1, "system.iga", "img"), 91);
        assert_eq!(check_headers(&o1, "bgimage.iga", "img"), 160);
        assert_eq!(check_headers(&o1, "fgimage.iga", "img"), 1605);
        assert_eq!(check_headers(&o1, "bgm.iga", "ogg"), 20);
        assert_eq!(check_headers(&o1, "se.iga", "ogg"), 95);
        assert!(check_headers(&o1, "voice.iga", "ogg") > 5_000);
        assert_eq!(check_headers(&o1, "video.iga", "mpg"), 1);

        // E1 (壳之少女): all 3 PACKDAT 0x10000 bitmap archives + 3 OggS audio archives.
        let e1 = base.join("壳之少女");
        assert_eq!(check_headers(&e1, "bmp.dat", "bmp"), 528);
        assert_eq!(check_headers(&e1, "chara.dat", "bmp"), 972);
        assert_eq!(check_headers(&e1, "system.dat", "bmp"), 347);
        assert_eq!(check_headers(&e1, "bgm.dat", "ogg"), 29);
        assert_eq!(check_headers(&e1, "se.dat", "ogg"), 84);
        assert_eq!(check_headers(&e1, "voice.dat", "ogg"), 6374);

        // E2 (恋狱 ～月狂病～): all 3 bitmap archives + 3 OggS audio archives.
        let e2 = base.join("恋狱 ～月狂病～");
        assert!(check_headers(&e2, "bmp.dat", "bmp") > 400);
        assert!(check_headers(&e2, "chara.dat", "bmp") > 400);
        assert!(check_headers(&e2, "system.dat", "bmp") > 200);
        assert_eq!(check_headers(&e2, "bgm.dat", "ogg"), 25);
        assert_eq!(check_headers(&e2, "se.dat", "ogg"), 210);
        assert_eq!(check_headers(&e2, "voice.dat", "ogg"), 5626);
    }
}
