use super::*;
use crate::Revision::{self, E1, E2};
use std::fs;

fn fixture(revision: Revision) -> Vec<u8> {
    let (size, script) = match revision {
        E1 => (0x39a94, 0x8864),
        E2 => (0x205778, 0x1d5185),
    };
    let mut data = vec![0; size];
    data[script..script + 127].fill(b'x');
    data[script + 125..script + 127].copy_from_slice(b".s");
    for (dst, word) in data[size - 12..]
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip([2024u16, 2, 29, 23, 59, 0xfeed])
    {
        *dst = word.to_le_bytes();
    }
    data[size - 64] = 0xa5;
    data
}

#[test]
fn config_tables_do_not_alias() {
    for (revision, size, choice, global, gallery, rows, cols, read) in [
        (E1, 0xf282, 0x34, 0x1c4, 0x1e2, 101, 10, 0x62e),
        (E2, 0xf646, 0x26, 0x152, 0x16e, 200, 12, 0xace),
    ] {
        let mut expected = vec![0; size];
        expected[choice - 1] = 0xee;
        expected[size - 1] = 0xab;
        let mut c = Config::parse(revision, expected.clone()).unwrap();
        c.set_choice(0, 0, true).unwrap();
        c.set_choice(99, revision.choice_limit() - 1, true).unwrap();
        c.set_global(0, 19, true).unwrap();
        c.set_global(1, 0, true).unwrap();
        c.set_gallery(rows - 1, cols - 1, true).unwrap();
        c.set_read(59_999, true).unwrap();
        for offset in [
            choice,
            global - 1,
            global + 19,
            global + 20,
            gallery + rows * cols - 1,
            read + 59_999,
        ] {
            expected[offset] = 1;
        }
        assert!(c.set_choice(100, 0, false).is_err());
        assert!(c.set_choice(0, revision.choice_limit(), false).is_err());
        assert!(c.set_global(1, gallery - global - 20, false).is_err());
        assert!(c.set_global(0, 20, false).is_err());
        assert!(c.set_gallery(rows, 0, false).is_err());
        assert!(c.set_gallery(0, cols, false).is_err());
        assert!(c.set_read(60_000, false).is_err());
        assert!(c.as_bytes() == expected);
        let replay = Config::parse(revision, expected.clone()).unwrap();
        assert!(replay.global(1, 0).unwrap());
        assert!(replay.choice(0, 0).unwrap());
        assert!(replay.gallery(rows - 1, cols - 1).unwrap());
        assert!(replay.read(59_999).unwrap());
        expected[read] = 2;
        assert!(Config::parse(revision, expected).is_err());
        assert!(Config::parse(revision, vec![0; size - 1]).is_err());
    }
}

#[test]
fn native_slot_boundaries_and_preservation() {
    for (revision, script, image, count) in [(E1, 0x8864, 0x7530, 15), (E2, 0x1d5185, 0x1d4c00, 10)]
    {
        let mut raw = fixture(revision);
        let mut s = Slot::parse(revision, raw.clone()).unwrap();
        assert_eq!(s.script().len(), 127);
        assert!(s.set_position(&[b'x'; 128], 4).is_err());
        assert!(s.set_position(b"../x.s", 4).is_err());
        assert!(s.set_position(b"x\0.s", 4).is_err());
        assert!(
            s.set_timestamp(SlotTime {
                year: 1900,
                ..s.timestamp()
            })
            .is_err()
        );
        assert!(s.set_registers(&[1]).is_err());
        assert!(s.set_image(&[0; 8]).is_err());
        assert!(s.as_bytes() == raw);
        s.set_position(b"a.s", 0x12345678).unwrap();
        s.set_state(17);
        let mut registers = vec![0; revision.register_count()];
        *registers.last_mut().unwrap() = -77;
        s.set_registers(&registers).unwrap();
        s.set_image(&vec![0x98; image]).unwrap();
        let time = SlotTime {
            minute: 2,
            ..s.timestamp()
        };
        s.set_timestamp(time).unwrap();
        let layer = Layer {
            name: b"test.bmp",
            attribute: 4,
            words: [0xffff, 600],
        };
        s.set_layer(count - 1, layer).unwrap();
        assert!(s.set_layer(count, layer).is_err());
        let restored = Slot::parse(revision, s.as_bytes().to_vec()).unwrap();
        assert_eq!(restored.script(), b"a.s");
        assert_eq!(restored.pc(), 0x12345678);
        assert_eq!(restored.state(), 17);
        assert_eq!(restored.timestamp(), time);
        assert!(restored.registers().eq(registers));
        assert!(restored.layer(count - 1).unwrap() == layer);
        assert_eq!(restored.image()[image - 1], 0x98);
        assert_eq!(restored.as_bytes()[script + 4], b'x');
        assert_eq!(restored.as_bytes()[raw.len() - 64], 0xa5);
        assert!(restored.as_bytes().ends_with(&[0xed, 0xfe]));
        raw[script + 127] = b'x';
        assert!(Slot::parse(revision, raw.clone()).is_err());
        raw[script + 127] = 0;
        let end = raw.len();
        raw[end - 10] = 13;
        assert!(Slot::parse(revision, raw.clone()).is_err());
        raw[end - 10] = 2;
        raw.pop();
        assert!(Slot::parse(revision, raw).is_err());
    }
}

#[test]
fn rollback_restores_existing_and_removes_new_slot() -> io::Result<()> {
    let dir = std::env::temp_dir().join(format!("ig-private-save-{}", std::process::id()));
    fs::create_dir(&dir)?;
    let path = dir.join("savefile59.sav");
    let cfg = dir.join("Config.dat");
    let mut slot = Slot::parse(E1, fixture(E1))?;
    slot.set_position(b"a.s", 8)?;
    let mut config = Config::parse(E1, vec![0; 0xf282])?;
    config.set_read(14, true)?;
    let check = |s: &Slot| {
        if s.script() == b"a.s" && s.pc() == 8 {
            Ok(())
        } else {
            Err(invalid())
        }
    };
    assert!(commit(&dir, Some((60, &slot)), Some(&config), check).is_err());
    assert_eq!(dir.read_dir()?.count(), 0);
    for existing in [false, true] {
        if existing {
            commit(&dir, Some((59, &slot)), None, check)?;
        }
        let mut changed = slot.clone();
        changed.set_state(3);
        // A competing file appears after staging. No-clobber must fail and undo the slot.
        let result =
            transaction::commit_inner(&dir, Some((59, &changed)), Some(&config), check, || {
                assert_eq!(Slot::load(&dir, E1, 59)?.state(), 3);
                fs::write(&cfg, b"other")
            });
        assert!(result.is_err());
        assert_eq!(fs::read(&cfg)?, b"other");
        assert_eq!(path.exists(), existing);
        assert!(commit(&dir, Some((59, &changed)), Some(&config), check).is_err());
        if existing {
            assert!(fs::read(&path)? == slot.as_bytes());
        }
        fs::remove_file(&cfg)?;
        assert_eq!(dir.read_dir()?.count(), usize::from(existing));
    }
    commit(&dir, Some((59, &slot)), Some(&config), check)?;
    assert!(Config::load(&dir, E1)?.read(14)?);
    slot.set_position(b"a.s", 9)?;
    assert!(commit(&dir, Some((59, &slot)), None, check).is_err());
    assert_eq!(Slot::load(&dir, E1, 59)?.pc(), 8);
    fs::remove_file(path)?;
    fs::remove_file(cfg)?;
    fs::remove_dir(dir)
}

#[test]
fn e2_speaker_terminator_must_not_overwrite_register_zero() {
    let mut slot = Slot::parse(E2, fixture(E2)).unwrap();
    let state = crate::control::State::new(E2);
    let mut registers = vec![0; E2.register_count()];
    registers[0] = 0x12345678;
    slot.set_registers(&registers).unwrap();
    slot.set_e2_presentation(b"", b"", b"line", &[b'a'; 127], 0, false, 0, &state)
        .unwrap();
    assert!(
        slot.set_e2_presentation(b"", b"", b"line", &[b'b'; 128], 0, false, 0, &state)
            .is_err()
    );
    assert_eq!(slot.registers().next(), Some(0x12345678));
    assert_eq!(slot.as_bytes()[0x1d54c4], b'a');
}

#[test]
fn e2_rejects_unterminated_rows_before_slot_replacement() {
    let mut bytes = fixture(E2);
    bytes[0x1d574c] = 1;
    let slot = Slot::parse(E2, bytes).unwrap();
    assert!(crate::history::History::validate(&slot).is_err());
    assert!(crate::history::History::from_slot(&slot).is_err());
}

#[test]
fn e1_roundtrip_keeps_separate_background_character_and_notebook_tables() {
    use crate::control::{State, Test, Update};
    use crate::map::Change;
    let mut state = State::new(E1);
    state.apply_map(Change::Travel {
        group: 20,
        alternate: true,
        flags: 0x202,
    });
    state.apply_map(Change::Search {
        group: 8,
        zoom: true,
        visit: 4,
    });
    state
        .update(Update::Pair {
            index: 49,
            first: 4,
            second: 8,
        })
        .unwrap();
    state
        .update(Update::Notebook {
            tag: 0x68,
            index: 97,
            value: 3,
        })
        .unwrap();
    state.notebook_mut().unwrap().set_tab(3);
    let mut slot = Slot::new_e1(
        b"entry.s",
        300,
        SlotTime {
            year: 2024,
            month: 2,
            day: 29,
            hour: 1,
            minute: 2,
        },
    )
    .unwrap();
    slot.set_state(3);
    slot.set_e1_image_name(1, false, b"room.bmp").unwrap();
    slot.set_e1_image_name(1, true, b"inset.bmp").unwrap();
    slot.set_layer(
        1,
        Layer {
            name: b"actor.bmp",
            attribute: 0,
            words: [400, 1],
        },
    )
    .unwrap();
    let raw = b"#s48#<\x82\xa0<\x82\xa2>\x82\xa4";
    slot.set_e1_presentation(&state, b"", b"", raw, b"", 0, 0)
        .unwrap();
    assert_eq!(&slot.as_bytes()[0x89bc..0x89c1], b"\x82\xa0\x82\xa4\0");
    assert_eq!(&slot.as_bytes()[0x8abc..0x8abc + raw.len()], raw);
    slot.set_e1_curtain(3).unwrap();
    slot.set_e1_presentation(
        &state,
        b"theme.ogg",
        b"rain.ogg",
        b"line",
        b"speaker",
        1,
        0x112233,
    )
    .unwrap();
    slot.set_e1_speaker_index(49).unwrap();
    assert!(slot.set_e1_speaker_index(50).is_err());
    slot.set_text_cursor((-42, 364, 3));
    slot.set_drawing_region([-4, 6, 810, 600]);
    let parsed = Slot::parse(E1, slot.as_bytes().to_vec()).unwrap();
    assert_eq!(parsed.as_bytes()[0x9040], 3);
    assert!(parsed.as_bytes()[0x89bc..0x8abc].iter().all(|&b| b == 0));
    assert!(parsed.as_bytes()[0x8ac0..0x8bbc].iter().all(|&b| b == 0));
    assert_eq!(&parsed.as_bytes()[0x9048..0x904d], &[2, 0, 0, 0, 4]);
    assert_eq!(parsed.text_cursor(), (-42, 364, 3));
    assert_eq!(&parsed.as_bytes()[0x9058..0x905d], &[214, 255, 108, 1, 3]);
    assert_eq!(parsed.drawing_region(), [-4, 6, 810, 600]);
    assert_eq!(&parsed.as_bytes()[0x39a78..0x39a7c], &(-4i32).to_le_bytes());
    assert_eq!(&parsed.as_bytes()[0x75b5..0x75bd], b"room.bmp");
    assert_eq!(&parsed.as_bytes()[0x8235..0x823e], b"inset.bmp");
    assert_eq!(parsed.layer(1).unwrap().name, b"actor.bmp");
    assert_eq!(parsed.bgm(), b"theme.ogg");
    assert_eq!(parsed.loop_effect(), b"rain.ogg");
    assert_eq!(parsed.window(), 1);
    let mut restored = State::new(E1);
    restored.restore(&parsed).unwrap();
    assert!(restored.test(Test::MapAlternate));
    assert_eq!(restored.map_flags(), 0x202);
    assert!(restored.search_zoom());
    assert!(restored.test(Test::Visit(4, 1)));
    assert_eq!(restored.pair(49), Some([4, 8]));
    assert_eq!(restored.notebook().unwrap().order(), [97]);
    assert_eq!(restored.notebook().unwrap().tab(), 3);
    let mut snapshot = parsed.as_bytes().to_vec();
    snapshot[0x905f] = 0;
    snapshot[0x906b] = 0;
    restored.store_e1(&mut snapshot);
    assert_eq!(
        (snapshot[0x905e], snapshot[0x905f], snapshot[0x906b]),
        (49, 20, 8)
    );
    restored.update(Update::ClearVisits).unwrap();
    restored.store_e1(&mut snapshot);
    assert_eq!((snapshot[0x905f], snapshot[0x906b]), (20, 0));
}

#[test]
fn e2_overwrite_keeps_memo_but_replaces_dialogue() -> io::Result<()> {
    let dir = std::env::temp_dir().join(format!("ig-e2-memo-{}", std::process::id()));
    fs::create_dir(&dir)?;
    let mut old = fixture(E2);
    old[0x1d52c4..0x1d52c8].copy_from_slice(b"tag\0");
    let path = dir.join("savefile00.sav");
    fs::write(&path, &old)?;
    let mut new = fixture(E2);
    new[0x1d53c4..0x1d53c8].copy_from_slice(b"new\0");
    let mut slot = Slot::parse(E2, new)?;
    commit(&dir, Some((0, &slot)), None, |_| Ok(()))?;
    let saved = Slot::load(&dir, E2, 0)?;
    assert_eq!(&saved.as_bytes()[0x1d52c4..0x1d52c8], b"tag\0");
    assert_eq!(&saved.as_bytes()[0x1d53c4..0x1d53c8], b"new\0");
    slot.set_e2_memo(&[b'a'; 49])?;
    assert!(slot.set_e2_memo(&[b'b'; 50]).is_err());
    assert!(slot.set_e2_memo(b"a\0b").is_err());
    commit(&dir, Some((0, &slot)), None, |_| Ok(()))?;
    assert_eq!(Slot::load(&dir, E2, 0)?.e2_memo(), Some(&[b'a'; 49][..]));
    slot.set_e2_memo(b"")?;
    commit(&dir, Some((0, &slot)), None, |_| Ok(()))?;
    assert_eq!(Slot::load(&dir, E2, 0)?.e2_memo(), Some(&[][..]));
    old[0x1d52c4..0x1d53c4].fill(1);
    fs::write(&path, &old)?;
    assert!(commit(&dir, Some((0, &slot)), None, |_| Ok(())).is_err());
    assert_eq!(fs::read(path)?, old);
    fs::remove_dir_all(dir)
}
