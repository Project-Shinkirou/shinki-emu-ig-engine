use shinki_emu_ig_engine::vm::{Dialect::*, Event, Input, Program};

#[test]
fn epsilon_dialogue_and_transfer() {
    let bytes = [
        13, 8, 0, 0, 8, 0, 0, 0, 0, 4, 1, 3, b'A', 0, 0, 2, 4, 0, 4, b'b', b'.', b's', 0,
    ];
    let a = Program::parse(E2, 1, &bytes).unwrap();
    let b = Program::parse(E2, 2, &[0, 4, 0, 1, b'B']).unwrap();
    let mut vm = a.start();
    assert_eq!(vm.run(1), Ok(Event::Budget));
    assert_eq!(vm.pc(), 8);
    assert_eq!(vm.run(1), Ok(Event::Text(1, b"A")));
    assert!(vm.resume(Input::Select(0)).is_err());
    assert_eq!(vm.run(2), Ok(Event::Text(1, b"A")));
    vm.resume(Input::Advance).unwrap();
    assert_eq!(vm.run(1), Ok(Event::Transfer(0, b"b.s")));
    vm.transfer(&b).unwrap();
    assert_eq!(vm.run(1), Ok(Event::Text(0, b"B")));
}
#[test]
fn omega_choice_snapshot_and_wait() {
    let bytes = [
        4, 8, 5, 0, 7, 0, 0, 0, 5, 8, 5, 0, 255, 255, 255, 255, 14, 8, 0, 0, 40, 0, 0, 0, 28, 4, 0,
        0, 29, 8, 1, 0, 50, 0, 0, 0, b'L', 29, 8, 1, 0, 54, 0, 0, 0, b'R', 27, 4, 5, 0, 0, 4, 1, 0,
        0, 4, 2, 0,
    ];
    let p = Program::parse(O1, 1, &bytes).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(100), Ok(Event::Wait(40)));
    assert_eq!(vm.value(5), Some(6));
    vm.resume(Input::Elapsed(11)).unwrap();
    assert_eq!(vm.run(10), Ok(Event::Wait(29)));
    vm.resume(Input::Elapsed(29)).unwrap();
    assert_eq!(vm.run(10), Ok(Event::Choice(5, vec![b"L", b"R"])));
    assert!(vm.resume(Input::Select(2)).is_err());
    assert!(!vm.omega_state().unwrap().selected(5, 2));
    for i in 0..2 {
        let mut fork = vm.clone();
        fork.resume(Input::Select(i)).unwrap();
        assert!(fork.omega_state().unwrap().selected(5, i));
        assert!(!fork.omega_state().unwrap().selected(5, 1 - i));
        assert!(!vm.omega_state().unwrap().selected(5, i));
        let expected = [0x81, 0xa6, 0x81, 0x40, b"LR"[i], 0x81, 0x40, 0x81, 0xa6];
        assert_eq!(
            fork.history().entries().next(),
            Some([expected.as_slice(), b"", b""])
        );
        assert_eq!(fork.run(1), Ok(Event::Text(1 + i as u8, b"")));
        assert_eq!(fork.run(1), Ok(Event::Text(1 + i as u8, b"")));
    }
}
#[test]
fn no_silent_fallback() {
    for bytes in [
        &[13, 8, 0, 0, 2, 0, 0, 0][..],
        &[0, 4, 0, 3, b'x'],
        &[0x2a, 4, 0, 1],
        &[0xff, 4, 0, 0],
        &[0, 4, 0, 0, 1],
    ] {
        assert!(Program::parse(O1, 1, bytes).is_err());
    }
    let p = Program::parse(E2, 1, &[3, 4, 255, 0]).unwrap();
    assert_eq!(
        p.start().run(1).unwrap_err().reason,
        "unimplemented native operation"
    );
    let p = Program::parse(O1, 1, &[13, 8, 0, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(p.start().run(100), Ok(Event::Budget));
}
#[test]
fn native_add_wraps_at_32_bits() {
    for dialect in [E1, E2, O1] {
        let p = Program::parse(
            dialect,
            1,
            &[4, 8, 1, 0, 255, 255, 255, 127, 5, 8, 1, 0, 1, 0, 0, 0],
        )
        .unwrap();
        let mut vm = p.start();
        assert_eq!(vm.run(2), Ok(Event::Budget));
        assert_eq!(vm.value(1), Some(i32::MIN));
    }
}

#[test]
fn unknown_header_does_not_imply_truncation() {
    let err = Program::parse(E2, 1, &[0xff, 255, 0, 0]).unwrap_err();
    assert_eq!(err.reason, "unsupported opcode or mode");
}

#[test]
fn signed_branches_in_all_samples() {
    for dialect in [E1, E2, O1] {
        for (rhs, taken) in [
            (-2i32, [false, true, true, false, true, false]),
            (-1, [true, false, false, false, true, true]),
            (0, [false, true, false, true, false, true]),
        ] {
            for (i, jump) in taken.into_iter().enumerate() {
                let mut bytes = vec![
                    4,
                    8,
                    1,
                    0,
                    0,
                    0,
                    0,
                    0,
                    5,
                    8,
                    1,
                    0,
                    255,
                    255,
                    255,
                    255,
                    6 + i as u8,
                    16,
                    0,
                    0,
                    1,
                    0,
                    0,
                    0,
                ];
                bytes.extend(rhs.to_le_bytes());
                bytes.extend([36, 0, 0, 0, 0, 4, 1, 0, 0, 4, 2, 0]);
                let program = Program::parse(dialect, 3, &bytes).unwrap();
                let mut vm = program.start();
                assert_eq!(vm.run(3), Ok(Event::Budget));
                assert_eq!(vm.pc(), if jump { 36 } else { 32 });
                assert_eq!(vm.run(1), Ok(Event::Text(if jump { 2 } else { 1 }, b"")));
            }
        }
    }
}

#[test]
fn branch_validation_precedes_execution() {
    for dest in [1, 15, 16, 255] {
        let bytes = [6, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, dest, 0, 0, 0];
        let fault = Program::parse(E1, 8, &bytes).unwrap_err();
        assert_eq!(fault.reason, "invalid branch target");
        assert_eq!(
            (fault.script, fault.dialect, fault.pc, fault.tag),
            (8, E1, 0, Some(6))
        );
    }
    for (size, mode) in [(15, 0), (16, 1), (17, 0)] {
        let bytes = [7, size, mode, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            Program::parse(E2, 4, &bytes).unwrap_err().reason,
            "unsupported opcode or mode"
        );
    }
    let bytes = [
        4, 8, 0, 0, 0, 0, 0, 0, 6, 16, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    let err = Program::parse(O1, 9, &bytes).unwrap_err();
    assert_eq!((err.pc, err.reason), (8, "register index out of range"));
}

#[test]
fn native_register_bounds_and_transfer() {
    for (dialect, count) in [(E2, 128u16), (E1, 256), (O1, 256)] {
        let last = (count - 1) as u8;
        let source = [5, 8, last, 0, 7, 0, 0, 0, 2, 4, 0, 3, b'b', b'.', b's'];
        let a = Program::parse(dialect, 1, &source).unwrap();
        let target = [
            6, 16, 0, 0, last, 0, 0, 0, 7, 0, 0, 0, 20, 0, 0, 0, 0, 4, 1, 0, 0, 4, 2, 0,
        ];
        let b = Program::parse(dialect, 2, &target).unwrap();
        let mut vm = a.start();
        assert_eq!(vm.value(count - 1), Some(0));
        assert_eq!(vm.value(count), None);
        assert_eq!(vm.run(2), Ok(Event::Transfer(0, b"b.s")));
        vm.transfer(&b).unwrap();
        assert_eq!(vm.run(2), Ok(Event::Text(2, b"")));
        assert_eq!(b.start().run(2), Ok(Event::Text(1, b"")));
        for opcode in [4, 5] {
            let [lo, hi] = count.to_le_bytes();
            let invalid = [opcode, 8, lo, hi, 1, 0, 0, 0];
            assert_eq!(
                Program::parse(dialect, 3, &invalid).unwrap_err().reason,
                "register index out of range"
            );
        }
    }
}

#[test]
fn cancelled_wait_cannot_resume_or_transfer() {
    let p = Program::parse(O1, 7, &[14, 8, 0, 0, 40, 0, 0, 0, 0, 4, 0, 0]).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(1), Ok(Event::Wait(40)));
    vm.resume(Input::Elapsed(20)).unwrap();
    vm.cancel();
    assert_eq!(vm.run(0), Ok(Event::Cancelled));
    let err = vm.resume(Input::Elapsed(20)).unwrap_err();
    assert_eq!(
        (err.script, err.dialect, err.pc, err.tag),
        (7, O1, 0, Some(14))
    );
    assert!(vm.transfer(&p).is_err());
    assert_eq!(vm.run(1), Ok(Event::Cancelled));
}

#[test]
fn selection_limits_follow_native_tables() {
    for (dialect, limit) in [(E1, 4), (E2, 3), (O1, 4)] {
        let mut bytes = vec![28, 4, 0, 0];
        for _ in 0..limit {
            bytes.extend([29, 8, 1, 0, 0, 0, 0, 0, b'A']);
        }
        bytes.extend([27, 4, 0, 0]);
        let p = Program::parse(dialect, 1, &bytes).unwrap();
        assert_eq!(
            p.start().run(10),
            Ok(Event::Choice(0, vec![b"A".as_slice(); limit]))
        );
        bytes.truncate(bytes.len() - 4);
        bytes.extend([29, 8, 1, 0, 0, 0, 0, 0, b'B']);
        let p = Program::parse(dialect, 1, &bytes).unwrap();
        assert_eq!(p.start().run(10).unwrap_err().reason, "selection too large");
    }
    let mut long = vec![29, 8, 129, 0, 0, 0, 0, 0];
    long.resize(137, b'a');
    assert!(Program::parse(E1, 1, &long).is_ok());
    assert!(Program::parse(O1, 1, &long).is_err());
    let p = Program::parse(O1, 1, &[1, 4, 0, 0]).unwrap();
    assert_eq!(p.start().run(1), Ok(Event::Return));
}

#[test]
fn music_commands_advance_once_and_reject_ambiguous_modes() {
    for dialect in [E1, E2, O1] {
        let mut bytes = [
            0x22, 8, 0, 0, 0, 0, 0, 3, b'a', b'1', 0, 0x23, 4, 0, 0, 0, 4, 0, 0,
        ];
        let p = Program::parse(dialect, 1, &bytes).unwrap();
        let mut vm = p.start();
        assert_eq!(vm.run(1), Ok(Event::Music(b"a1", dialect == O1)));
        assert_eq!(vm.run(1), Ok(Event::StopMusic));
        assert_eq!(vm.run(1), Ok(Event::Text(0, b"")));
        bytes[3] = 1;
        assert_eq!(
            Program::parse(dialect, 1, &bytes).unwrap().start().run(1),
            Ok(Event::Music(b"a1", true))
        );
        for end in 1..11 {
            assert!(Program::parse(dialect, 1, &bytes[..end]).is_err());
        }
        for (index, bad) in [(2, 1), (4, 1), (8, b'/'), (9, 0)] {
            let mut invalid = bytes;
            invalid[index] = bad;
            assert_eq!(
                Program::parse(dialect, 1, &invalid).is_ok(),
                dialect == O1 && matches!(index, 2 | 4 | 9)
            );
        }
    }
}

#[test]
fn omega_music_reads_only_declared_name_and_preserves_control_boundaries() {
    let bytes = [
        0x3a, 4, 1, 2, 0x22, 8, 3, 4, 5, 6, 7, 4, b'a', 0, 0, 0, 0x23, 4, 9, 10, 0xb5, 4, 11, 12,
        0, 4, 0, 1, b'x',
    ];
    let p = Program::parse(O1, 1, &bytes).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(1), Ok(Event::Budget));
    assert_eq!(vm.pc(), 4);
    assert_eq!(vm.run(1), Ok(Event::Music(b"a", true)));
    assert_eq!(vm.run(1), Ok(Event::StopMusic));
    assert_eq!(vm.run(1), Ok(Event::Budget));
    assert_eq!(vm.pc(), 24);
    assert_eq!(vm.run(1), Ok(Event::Text(0, b"x")));
    for tag in [0x3a, 0xb5] {
        assert!(Program::parse(O1, 1, &[tag, 4, 0, 0]).is_err());
        assert!(Program::parse(O1, 1, &[tag, 8, 0, 0, 0, 0, 0, 0]).is_err());
    }
}

#[test]
fn epsilon_effect_wait_and_unimplemented_boundary() {
    let data = [
        0x28, 8, 1, 1, 0, 0, 0, 3, b's', b'e', b'1', 0x0e, 8, 0, 0, 148, 17, 0, 0, 0x2d, 4, 0, 2,
        0x03, 4, 0xff, 0,
    ];
    let p = Program::parse(E2, 2, &data).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(1), Ok(Event::Effect(1, b"se1", true)));
    assert_eq!(vm.run(1), Ok(Event::Wait(4500)));
    vm.resume(Input::Elapsed(4499)).unwrap();
    assert_eq!(vm.run(1), Ok(Event::Wait(1)));
    vm.resume(Input::Elapsed(1)).unwrap();
    let err = vm.run(2).unwrap_err();
    assert_eq!(vm.epsilon_state().unwrap().subsection(), 2);
    assert_eq!((err.pc, err.tag, vm.pc()), (23, Some(0x03), 23));
    assert!(Program::parse(E2, 1, &[0x37, 10, 0, 0, 0, 0, 0, 0, 4, 0]).is_err());
    assert!(Program::parse(E1, 1, &[0x11, 4, 0, 0]).is_err());
    assert!(Program::parse(E2, 1, &[0x11, 8, 0, 0, 0, 0, 0, 0]).is_err());
}

#[test]
fn system_flags_and_script_transfer_preserve_progress() {
    let source = [
        0x2c, 4, 0, 8, 0x2c, 4, 0, 255, 0x38, 4, 0, 1, 0x1e, 4, 0, 7, 0x21, 4, 2, 0, 2, 4, 0, 3,
        b'b', b'.', b's',
    ];
    let target = [
        0x34, 8, 2, 0, 12, 0, 0, 0, 0, 4, 0, 0, 0x0c, 8, 0, 0, 5, 0, 0, 0, 0, 4, 0, 1, b'Y',
    ];
    let a = Program::parse(E2, 1, &source).unwrap();
    let b = Program::parse(E2, 2, &target).unwrap();
    let mut vm = a.start();
    assert_eq!(vm.run(6), Ok(Event::Transfer(0, b"b.s")));
    vm.transfer(&b).unwrap();
    assert_eq!(vm.run(3), Ok(Event::Text(0, b"Y")));
    let state = vm.epsilon_state().unwrap();
    assert_eq!((state.section(), state.display_mode()), (8, 1));
    assert!(state.global(0, 7) && state.global(1, 2));
    assert!(!state.is_read(5));
    vm.resume(Input::Advance).unwrap();
    assert!(vm.epsilon_state().unwrap().is_read(5));
    assert_eq!(b.start().run(2), Ok(Event::Text(0, b"")));
    for (rev, op) in [(E2, 0x34), (E1, 0x5b), (E1, 0x5e), (E1, 0x69)] {
        let err = Program::parse(rev, 1, &[op, 8, 0, 0, 1, 0, 0, 0]).unwrap_err();
        assert_eq!(err.reason, "invalid branch target");
    }
}

#[test]
fn choice_progress_is_written_only_after_valid_confirmation() {
    for rev in [E1, E2] {
        let bytes = [
            28, 4, 0, 0, 29, 8, 1, 0, 17, 0, 0, 0, b'x', 27, 4, 4, 0, 0, 4, 0, 1, b'Y',
        ];
        let program = Program::parse(rev, 1, &bytes).unwrap();
        let mut vm = program.start();
        assert!(matches!(vm.run(3), Ok(Event::Choice(4, _))));
        assert!(vm.resume(Input::Select(1)).is_err());
        assert!(!vm.epsilon_state().unwrap().seen(4, 0));
        assert_eq!(vm.history().entries().len(), 0);
        vm.resume(Input::Select(0)).unwrap();
        assert!(vm.epsilon_state().unwrap().seen(4, 0));
        assert_eq!(
            vm.history().entries().next_back().unwrap(),
            [b"\x81\xa6\x81\x40x\x81\x40\x81\xa6".as_slice(), b"", b""]
        );
        assert_eq!(vm.run(1), Ok(Event::Text(0, b"Y")));
    }
}

#[test]
fn e1_page_fade_consumes_the_full_duration_operand() {
    use shinki_emu_ig_engine::vm::Presentation;
    use system_epsilon::layers::Command;
    let code = [
        0x4c, 4, 0, 0, 0x4d, 8, 0, 0, 0xb8, 0x0b, 0, 0, 0, 4, 0, 1, b'x',
    ];
    let p = Program::parse(E1, 1, &code).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(1), Ok(Event::Layers(Command::ClearPage)));
    assert_eq!(
        vm.run(1),
        Ok(Event::Presentation(Presentation::ClosePage(3000)))
    );
    assert_eq!(vm.run(1), Ok(Event::Text(0, b"x")));
    let mut invalid = code;
    invalid[8..12].fill(0);
    let p = Program::parse(E1, 1, &invalid).unwrap();
    let mut vm = p.start();
    vm.run(1).unwrap();
    assert_eq!(vm.run(1).unwrap_err().pc, 4);
}

#[test]
fn e1_notebook_keeps_first_discovery_order_and_separate_fields() {
    let code = [
        0x63, 4, 40, 1, 0x64, 4, 40, 9, 0x65, 4, 40, 3, 0x66, 4, 8, 1, 0x68, 4, 0, 1, 0x68, 4, 97,
        2, 0x76, 4, 97, 14, 0x77, 4, 97, 6, 0x78, 4, 97, 5, 0x68, 4, 0, 7, 1, 4, 0, 0,
    ];
    let p = Program::parse(E1, 1, &code).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(20), Ok(Event::Return));
    let notes = vm.epsilon_state().unwrap().notebook().unwrap();
    assert_eq!(notes.order(), [0, 97]);
    assert_eq!(notes.value(0x68, 0), Some(7));
    assert_eq!(notes.unread(0x68, 97), Some(true));
    assert_eq!(notes.unread(0x63, 40), Some(true));
    assert_eq!(notes.unread(0x63, 39), Some(false));
    assert_eq!(
        [0x63, 0x64, 0x65].map(|t| notes.value(t, 40).unwrap()),
        [1, 9, 3]
    );
    assert_eq!(
        [0x76, 0x77, 0x78].map(|t| notes.value(t, 97).unwrap()),
        [14, 6, 5]
    );
    assert_eq!(notes.value(0x66, 8), Some(1));
    for code in [[0x63, 4, 45, 1], [0x66, 4, 9, 1]] {
        assert!(
            Program::parse(E1, 1, &code)
                .unwrap()
                .start()
                .run(1)
                .is_err()
        );
    }
}

#[test]
fn e1_people_are_unique_but_notebook_records_append() {
    let code = [
        0x60, 4, 0, 1, 0x60, 4, 4, 2, 0x60, 4, 4, 3, 0x61, 4, 4, 6, 0x73, 4, 49, 0, 0x75, 4, 49, 2,
        0x79, 4, 52, 2, 0x79, 4, 52, 3, 1, 4, 0, 0,
    ];
    let p = Program::parse(E1, 1, &code).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(20), Ok(Event::Return));
    let notes = vm.epsilon_state().unwrap().notebook().unwrap();
    assert_eq!(notes.people(), [0, 4]);
    assert_eq!(notes.value(0x60, 4), Some(3));
    assert_eq!(notes.value(0x61, 4), Some(6));
    assert_eq!(notes.value(0x73, 49), Some(1));
    assert_eq!(notes.unread(0x75, 49), Some(true));
    assert_eq!(notes.value(0x75, 49), Some(2));
    assert!(notes.records().eq([[52, 2], [52, 3]]));
}

#[test]
fn e1_marks_by_discovery_position_and_preserves_row_zero() {
    let code = [
        0x60, 4, 8, 1, 0x60, 4, 17, 1, 0x6d, 4, 8, 0, 0x6d, 4, 17, 0, 0x7a, 4, 44, 3, 0x70, 4, 0,
        0, 1, 4, 0, 0,
    ];
    let p = Program::parse(E1, 1, &code).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(10), Ok(Event::Return));
    let state = vm.epsilon_state().unwrap();
    assert_eq!(state.display_mode(), 0);
    let notes = state.notebook().unwrap();
    assert_eq!(notes.value(0x6d, 8), Some(0));
    assert_eq!(notes.value(0x6d, 17), Some(1));
    assert_eq!(notes.value(0x6d, 9), None);
    assert_eq!(notes.value(0x7a, 44), Some(3));
}

#[test]
fn omega_progress_branch_and_read_table_are_independent() {
    let code = [
        0x33, 4, 1, 2, 0x1e, 4, 3, 29, 0x21, 4, 11, 0, 0x3b, 8, 11, 0, 24, 0, 0, 0, 0x33, 4, 7, 9,
        0x0c, 8, 0, 0, 255, 255, 0, 0, 0, 4, 0, 1, b'x', 0x57, 4, 0, 0,
    ];
    let program = Program::parse(O1, 1, &code).unwrap();
    let mut vm = program.start();
    assert_eq!(vm.run(10), Ok(Event::SaveOmegaConfig));
    assert!(vm.omega_state().unwrap().unlocked(11));
    assert_eq!(vm.run(10), Ok(Event::Text(0, b"x")));
    let state = vm.omega_state().unwrap();
    assert_eq!(state.section(), [1, 2]);
    assert!(state.collected(3, 29));
    assert!(!state.read(65535));
    vm.resume(Input::Advance).unwrap();
    assert!(vm.omega_state().unwrap().read(65535));
    assert_eq!(vm.run(1), Ok(Event::SaveOmegaConfig));
    for invalid in [
        &[0x1e, 4, 4, 0][..],
        &[0x1e, 4, 0, 30],
        &[0x21, 4, 12, 0],
        &[0x3b, 8, 0, 0, 1, 0, 0, 0],
        &[0x0c, 8, 0, 0, 0, 0, 1, 0],
    ] {
        assert!(Program::parse(O1, 1, invalid).is_err());
    }
}

#[test]
fn omega_audio_advances_past_variable_stems_and_rejects_bad_channels() {
    use system_omega::audio::Command;
    let bytes = [
        0x25, 12, 0, 0, 244, 1, 0, 0, 3, 0, 0, 0, b'b', b'g', b'm', 0x28, 8, 2, 1, 0, 0, 0, 2,
        b'f', b'x', 0x2c, 8, 2, 0, 100, 0, 0, 0,
    ];
    let p = Program::parse(O1, 1, &bytes).unwrap();
    let mut vm = p.start();
    assert_eq!(
        vm.run(1),
        Ok(Event::OmegaAudio(Command::StartMusic(b"bgm", 500)))
    );
    assert_eq!(vm.pc(), 15);
    assert_eq!(
        vm.run(1),
        Ok(Event::OmegaAudio(Command::Effect {
            channel: 2,
            repeat: true,
            stem: b"fx",
            fade: 0
        }))
    );
    assert_eq!(
        vm.run(1),
        Ok(Event::OmegaAudio(Command::StopEffect {
            channel: 2,
            fade: 100
        }))
    );
    assert!(Program::parse(O1, 1, &bytes[..14]).is_err());
    assert!(Program::parse(O1, 1, &[0x29, 4, 3, 0]).is_err());
}

#[test]
fn omega_click_wait_is_not_elapsed_time() {
    use system_omega::audio::Command;
    let p = Program::parse(O1, 1, &[0x54, 4, 0, 1, 0x2a, 4, 0, 0, 0x2a, 4, 1, 0]).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(2), Ok(Event::ClickWait(true)));
    assert!(vm.resume(Input::Elapsed(u32::MAX)).is_err());
    assert_eq!(vm.run(1), Ok(Event::ClickWait(true)));
    vm.resume(Input::Advance).unwrap();
    assert_eq!(
        vm.run(1),
        Ok(Event::OmegaAudio(Command::StopVoice { force: false }))
    );
    assert_eq!(
        vm.run(1),
        Ok(Event::OmegaAudio(Command::StopVoice { force: true }))
    );
}

#[test]
fn omega_history_only_consumes_voice_and_name_without_presenting_a_line() {
    let code = [
        0, 4, 0, 3, 0x81, 0x94, b'A', 0x27, 8, 0, 0, 0, 0, 0, 2, b'v', b'1', 0x3f, 4, 0, 2, b'h',
        b'i', 0, 4, 0, 1, b'x',
    ];
    let program = Program::parse(O1, 2, &code).unwrap();
    let mut vm = program.start();
    assert!(matches!(vm.run(8), Ok(Event::OmegaAudio(_))));
    assert_eq!(vm.speaker(), b"A");
    assert_eq!(vm.run(8), Ok(Event::Text(0, b"x")));
    assert_eq!(vm.speaker(), b"");
    let mut history = vm.history().entries();
    assert_eq!(history.next(), Some([b"hi".as_slice(), b"A", b"v1"]));
    assert_eq!(history.next(), Some([b"x".as_slice(), b"", b""]));
    assert_eq!(history.next(), None);
    assert!(Program::parse(O1, 2, &[0x3f, 4, 0, 3, b'a']).is_err());
}

#[test]
fn full_omega_choice_requires_an_in_record_terminator() {
    let mut code = vec![28, 4, 0, 0, 29, 8, 128, 0, 144, 0, 0, 0];
    code.resize(140, b'a');
    code.extend_from_slice(&[27, 4, 1, 0, 0, 4, 0, 1, b'x']);
    assert!(Program::parse(O1, 1, &code).is_err());
    code[139] = 0;
    let program = Program::parse(O1, 1, &code).unwrap();
    let mut vm = program.start();
    assert_eq!(vm.run(3), Ok(Event::Choice(1, vec![&code[12..139]])));
    vm.resume(Input::Select(0)).unwrap();
    assert_eq!(vm.run(1), Ok(Event::Text(0, b"x")));
}

#[test]
fn omega_stage_distinguishes_actor_clear_from_background_reset() {
    let code = [
        0x10, 4, 0, 2, b'b', b'g', 0x12, 4, 9, 1, b'a', 0x13, 8, 9, 75, 254, 255, 3, 0, 0x11, 8, 0,
        0, 0, 0, 0, 0, 0x16, 8, 2, 0, 1, 2, 3, 4,
    ];
    let program = Program::parse(O1, 1, &code).unwrap();
    let mut vm = program.start();
    assert_eq!(vm.run(3), Ok(Event::Budget));
    let actor = &vm.omega_state().unwrap().stage.actors[9];
    assert_eq!(actor.name, b"a");
    assert_eq!((actor.center_x, actor.top, actor.scale), (-2, 3, 75));
    assert_eq!(vm.run(1), Ok(Event::Budget));
    let stage = &vm.omega_state().unwrap().stage;
    assert!(stage.actors[9].name.is_empty());
    assert_eq!(stage.actors[9].scale, 75);
    assert_eq!(stage.background, b"bg");
    assert_eq!(vm.run(1), Ok(Event::Budget));
    let stage = &vm.omega_state().unwrap().stage;
    assert_eq!(stage.actors[9].scale, 0);
    assert_eq!(stage.actors[9].center_x, -2);
    assert!(stage.background.is_empty());
    assert_eq!(stage.fill, Some(0x04030201));
    assert_eq!(stage.mode, 2);
    assert!(Program::parse(O1, 1, &[0x12, 4, 10, 0]).is_err());
    assert!(Program::parse(O1, 1, &[0x13, 8, 255, 0, 0, 0, 0, 0]).is_err());
    assert!(Program::parse(O1, 1, &[0x10, 4, 0, 2, b'b']).is_err());
}

#[test]
fn omega_present_yields_once_then_continues_at_next_instruction() {
    let script = [
        0x16, 8, 1, 0, 3, 2, 1, 0, 0x14, 8, 0, 0, 0xe8, 3, 0, 0, 0x14, 8, 0, 0, 0, 0, 0, 0, 0, 4,
        0, 1, b'x',
    ];
    let p = Program::parse(O1, 1, &script).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(8), Ok(Event::OmegaPresent(1000)));
    assert_eq!(vm.omega_state().unwrap().stage.fill, Some(0x010203));
    assert_eq!(vm.run(8), Ok(Event::OmegaPresent(0)));
    assert_eq!(vm.run(8), Ok(Event::Text(0, b"x")));
    assert!(Program::parse(O1, 1, &[0x14, 8, 0, 0, 0, 0]).is_err());
}

#[test]
fn omega_portrait_is_separate_from_the_ten_actor_slots() {
    let script = [
        0xb4, 4, 0, 2, b'p', b'1', 0x12, 4, 9, 1, b'a', 0x14, 8, 0, 0, 0, 0, 0, 0, 0x11, 8, 0, 0,
        0, 0, 0, 0,
    ];
    let p = Program::parse(O1, 1, &script).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(3), Ok(Event::OmegaPresent(0)));
    let stage = &vm.omega_state().unwrap().stage;
    assert_eq!(stage.portrait, b"p1");
    assert_eq!(stage.actors[9].name, b"a");
    assert_eq!(vm.run(1), Ok(Event::Budget));
    assert!(vm.omega_state().unwrap().stage.portrait.is_empty());
    assert!(Program::parse(O1, 1, &[0xb4, 4, 0, 1]).is_err());
}

#[test]
fn omega_gauge_follows_script_assignment_and_addition() {
    let script = [4, 8, 100, 0, 112, 0, 0, 0, 5, 8, 100, 0, 1, 0, 0, 0];
    let p = Program::parse(O1, 1, &script).unwrap();
    let mut vm = p.start();
    for frame in [3, 4] {
        assert_eq!(vm.run(1), Ok(Event::Budget));
        assert_eq!(
            vm.value(system_omega::LILY_REGISTER)
                .and_then(system_omega::lily_frame),
            Some(frame)
        );
    }
}

#[test]
fn omega_lily_feedback_does_not_block_script() {
    let p = Program::parse(O1, 1, &[0x35, 4, 0, 2, 0, 4, 0, 1, b'a']).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(1), Ok(Event::LilyFeedback(2)));
    assert_eq!(vm.run(1), Ok(Event::Text(0, b"a")));
    assert!(Program::parse(O1, 1, &[0x35, 4, 0, 3]).is_err());
}

#[test]
fn omega_script_flag_waits_for_explicit_config_save() {
    let p = Program::parse(O1, 1, &[0x36, 4, 43, 255, 0x57, 4, 0, 0]).unwrap();
    assert_eq!(p.start().run(2), Ok(Event::SaveOmegaConfig));
    assert!(Program::parse(O1, 1, &[0x36, 4, 44, 1]).is_err());
}

#[test]
fn omega_actor_removal_does_not_commit_pending_changes() {
    let code = [
        0x12, 4, 0, 1, b'a', 0x12, 4, 1, 1, b'b', 0x14, 8, 0, 0, 0, 0, 0, 0, 0x12, 4, 1, 1, b'c',
        0x48, 4, 0, 0, 0x48, 4, 0, 0, 0x14, 8, 0, 0, 1, 0, 0, 0,
    ];
    let p = Program::parse(O1, 1, &code).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(4), Ok(Event::OmegaPresent(0)));
    assert_eq!(vm.run(4), Ok(Event::OmegaPresent(0)));
    let state = vm.omega_state().unwrap();
    let visible = state.visible.as_ref().unwrap();
    assert!(visible.actors[0].name.is_empty());
    assert_eq!(visible.actors[1].name, b"b");
    assert_eq!(state.stage.actors[1].name, b"c");
    assert_eq!(vm.run(2), Ok(Event::OmegaPresent(1)));
    assert_eq!(
        vm.omega_state().unwrap().visible.as_ref().unwrap().actors[1].name,
        b"c"
    );
    assert!(Program::parse(O1, 1, &[0x48, 4, 10, 0]).is_err());
}

#[test]
fn omega_motion_records_have_independent_slot_fields() {
    let mut code = [
        0x72, 20, 0, 9, 50, 0, 0, 0, 100, 0, 100, 0, 255, 0, 0, 0, 1, 0, 90, 0, 0x73, 20, 9, 3,
        150, 0, 20, 0, 50, 0, 200, 0, 0, 0, 0, 0, 100, 0, 0, 0, 0x74, 4, 0, 0, 0x75, 4, 0, 0,
    ];
    let p = Program::parse(O1, 1, &code).unwrap();
    let mut vm = p.start();
    for _ in 0..4 {
        assert!(matches!(vm.run(1), Ok(Event::OmegaMotion(_))));
    }
    code[22] = 10;
    assert!(Program::parse(O1, 1, &code).is_err());
    code[22] = 9;
    code[36] = 0;
    assert!(Program::parse(O1, 1, &code).is_err());
}

#[test]
fn omega_transfer_preserves_read_index_across_script_boundary() {
    let a = Program::parse(
        O1,
        1,
        &[12, 8, 0, 0, 42, 0, 0, 0, 2, 4, 7, 3, b'b', b'.', b's'],
    )
    .unwrap();
    let b = Program::parse(O1, 2, &[0, 4, 0, 1, b'x']).unwrap();
    let mut vm = a.start();
    assert_eq!(vm.run(2), Ok(Event::Transfer(0, b"b.s")));
    vm.transfer(&b).unwrap();
    assert_eq!(vm.line_id(), Some(42));
    assert_eq!(vm.run(1), Ok(Event::Text(0, b"x")));
    vm.resume(Input::Advance).unwrap();
    assert!(vm.omega_state().unwrap().read(42));
    let mut long = vec![2, 4, 0, 128];
    long.resize(132, b'x');
    assert!(Program::parse(O1, 1, &long).is_err());
    long[131] = 0;
    assert!(Program::parse(O1, 1, &long).is_ok());
}

#[test]
fn omega_restore_validates_script_and_suspended_choice_before_switching() {
    let code = [
        28, 4, 0, 0, 29, 8, 1, 0, 17, 0, 0, 0, b'A', 27, 4, 5, 0, 0, 4, 0, 1, b'x', 0, 4, 0, 1,
        b'y',
    ];
    let p = Program::parse(O1, 1, &code).unwrap();
    let mut vm = p.start();
    let mut bytes = vec![0u8; 0x32930];
    bytes[4] = 7;
    bytes[0xc05..0xc08].copy_from_slice(b"a.s");
    bytes[0xe08] = 42;
    bytes[0x3291c] = 5;
    bytes[0x3291d] = 1;
    bytes[0x3270a] = b'A';
    bytes[0x3290c] = 17;
    let slot = system_omega::save::Record::parse(bytes.clone().into_boxed_slice()).unwrap();
    assert!(vm.restore_omega(b"b.s", &slot).is_err());
    assert_eq!(vm.pc(), 0);
    vm.restore_omega(b"A.S", &slot).unwrap();
    assert_eq!(vm.run(1), Ok(Event::Choice(5, vec![b"A"])));
    assert_eq!(vm.checkpoint().unwrap().0, 7);
    assert_eq!(vm.checkpoint().unwrap().1, 0);
    bytes[0] = 17;
    let wrong_pc = system_omega::save::Record::parse(bytes.clone().into_boxed_slice()).unwrap();
    assert!(vm.restore_omega(b"a.s", &wrong_pc).is_err());
    bytes[0] = 0;
    assert_eq!(vm.value(0), Some(42));
    bytes[0x3290c] = 18;
    bytes[0xe08] = 9;
    let bad = system_omega::save::Record::parse(bytes.clone().into_boxed_slice()).unwrap();
    assert!(vm.restore_omega(b"a.s", &bad).is_err());
    assert_eq!(vm.value(0), Some(42));
    vm.resume(Input::Select(0)).unwrap();
    assert_eq!(vm.run(1), Ok(Event::Text(0, b"x")));
    bytes[0] = 22;
    bytes[4] = 3;
    bytes[0xc85] = b'x';
    bytes[0xd85] = b'N';
    let line = system_omega::save::Record::parse(bytes.into_boxed_slice()).unwrap();
    vm.restore_omega(b"a.s", &line).unwrap();
    assert_eq!(vm.speaker(), b"N");
    assert_eq!(vm.run(1), Ok(Event::Text(0, b"x")));
    vm.resume(Input::Advance).unwrap();
    assert_eq!(vm.run(1), Ok(Event::Text(0, b"y")));
}

#[test]
fn omega_running_slot_resumes_at_exact_pc_and_rejects_unhandled_states() {
    use system_omega::save::Record;
    let p = Program::parse(O1, 1, &[0, 4, 0, 1, b'a', 0, 4, 0, 1, b'b', 0x54, 4, 0, 1]).unwrap();
    let mut vm = p.start();
    let mut data = vec![0; 0x32930];
    data[0] = 5;
    data[0xc05..0xc08].copy_from_slice(b"a.s");
    for state in [6, 36, 38, 255] {
        data[4] = state;
        let invalid = Record::parse(data.clone().into_boxed_slice()).unwrap();
        assert!(vm.restore_omega(b"a.s", &invalid).is_err());
        assert_eq!(vm.pc(), 0);
    }
    data[4] = 2;
    data[0] = 4;
    assert!(
        vm.restore_omega(
            b"a.s",
            &Record::parse(data.clone().into_boxed_slice()).unwrap()
        )
        .is_err()
    );
    data[0] = 5;
    data[0x13a4] = 9;
    data[0x13ae..0x13b0].copy_from_slice(&(-30i16).to_le_bytes());
    data[0x1450..0x1454].copy_from_slice(&420u32.to_le_bytes());
    data[0x1478] = 217;
    data[0x14c8] = 1;
    vm.restore_omega(b"a.s", &Record::parse(data.into_boxed_slice()).unwrap())
        .unwrap();
    assert_eq!(vm.run(1), Ok(Event::Text(0, b"b")));
    let slot = vm
        .capture_omega(b"a.s", b"", [2026, 5, 1, 0, 0, 0])
        .unwrap();
    assert_eq!(slot.pc(), 10);
    let icon = slot.stage().icons[0];
    assert!(icon.active);
    assert_eq!(
        (icon.kind, icon.destination[0], icon.interval, icon.alpha),
        (9, -30, 420, 217)
    );
}

#[test]
fn omega_native_snapshot_roundtrips_dialogue_and_choice() {
    let script = [
        4, 8, 2, 0, 77, 0, 0, 0, 0, 4, 0, 3, 0x81, 0x94, b'N', 0, 4, 0, 1, b'T', 28, 4, 0, 0, 29,
        8, 1, 0, 37, 0, 0, 0, b'A', 27, 4, 2, 0, 0, 4, 0, 1, b'Z',
    ];
    let p = Program::parse(O1, 1, &script).unwrap();
    let mut vm = p.start();
    let timestamp = [2026, 5, 7, 13, 42, 51];
    assert!(vm.capture_omega(b"a.s", b"", timestamp).is_err());
    assert_eq!(vm.run(5), Ok(Event::Text(0, b"T")));
    let record = vm.capture_omega(b"a.s", b"song", timestamp).unwrap();
    assert_eq!(record.timestamp(), timestamp);
    assert_eq!(record.bgm(), b"song");
    assert_eq!(record.history(0).unwrap(), [b"T".as_slice(), b"N", b""]);
    let mut restored = p.start();
    restored.restore_omega(b"a.s", &record).unwrap();
    assert_eq!(restored.value(2), Some(77));
    assert_eq!(restored.speaker(), b"N");
    restored.resume(Input::Advance).unwrap();
    assert_eq!(restored.run(3), Ok(Event::Choice(2, vec![b"A"])));
    let choice = restored.capture_omega(b"a.s", b"", timestamp).unwrap();
    assert_eq!(choice.pc(), 20);
    let file = choice.encode_with_preview(1, 1, &[0; 4]).unwrap();
    assert_eq!(&file[58 + 0x32708..58 + 0x3270a], &[2, 1]);
    vm.restore_omega(b"a.s", &choice).unwrap();
    assert_eq!(vm.capture_omega(b"a.s", b"", timestamp).unwrap().pc(), 20);
    vm.resume(Input::Select(0)).unwrap();
    assert_eq!(vm.run(1), Ok(Event::Text(0, b"Z")));
    assert!(vm.omega_state().unwrap().selected(2, 0));
}

#[test]
fn omega_chapter_and_date_roundtrip_independently() {
    let p = Program::parse(
        O1,
        1,
        &[
            0x33, 4, 5, 21, 0xb8, 4, 0, 4, 0, 4, 0, 1, b'x', 0, 4, 0, 1, b'y',
        ],
    )
    .unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(3), Ok(Event::Text(0, b"x")));
    let record = vm
        .capture_omega(b"a.s", b"", [2026, 5, 7, 13, 42, 51])
        .unwrap();
    let file = record.encode_with_preview(1, 1, &[0; 4]).unwrap();
    assert_eq!(&file[58 + 0x314dc..58 + 0x314e0], &[5, 21, 0, 4]);
    let mut restored = p.start();
    restored.restore_omega(b"a.s", &record).unwrap();
    let state = restored.omega_state().unwrap();
    assert_eq!(state.section(), [5, 21]);
    assert_eq!(state.chapter, 4);
}

#[test]
fn omega_saves_two_effect_names_and_clears_only_the_stopped_channel() {
    let code = [
        0x28, 8, 0, 0, 0, 0, 0, 1, b'a', 0x28, 8, 1, 1, 0, 0, 0, 1, b'b', 0x28, 8, 2, 0, 0, 0, 0,
        1, b'c', 0, 4, 0, 1, b'x', 0x29, 4, 1, 0, 0, 4, 0, 1, b'y', 0, 4, 0, 1, b'z',
    ];
    let p = Program::parse(O1, 1, &code).unwrap();
    let mut vm = p.start();
    for _ in 0..3 {
        assert!(matches!(vm.run(1), Ok(Event::OmegaAudio(_))));
    }
    assert_eq!(vm.run(1), Ok(Event::Text(0, b"x")));
    let slot = vm
        .capture_omega(b"a.s", b"", [2026, 1, 2, 3, 4, 5])
        .unwrap();
    assert_eq!(slot.effects(), [b"a", b"b"]);
    let mut restored = p.start();
    restored.restore_omega(b"a.s", &slot).unwrap();
    restored.resume(Input::Advance).unwrap();
    assert!(matches!(restored.run(1), Ok(Event::OmegaAudio(_))));
    assert_eq!(restored.run(1), Ok(Event::Text(0, b"y")));
    let second = restored
        .capture_omega(b"a.s", b"", [2026, 1, 2, 3, 4, 6])
        .unwrap();
    assert_eq!(second.effects(), [b"a".as_slice(), b""]);
}

#[test]
fn epsilon_replay_suppresses_transfer_and_system_state_not_following_dialogue() {
    for (dialect, system) in [(E2, 0x18), (E1, 0x1e), (E1, 0x1f)] {
        let code = [
            2, 4, 0, 3, b'b', b'.', b's', 3, 4, system, 0, 0, 4, 0, 1, b'x', 1, 4, 0, 0,
        ];
        let p = Program::parse(dialect, 1, &code).unwrap();
        assert_eq!(p.start().run(1), Ok(Event::Transfer(0, b"b.s")));
        let mut vm = p.start();
        vm.enter_epsilon_replay().unwrap();
        assert_eq!(vm.run(1), Ok(Event::ClearEpsilonCast));
        assert_eq!(vm.run(1), Ok(Event::Budget));
        assert_eq!(vm.run(1), Ok(Event::Text(0, b"x")));
        assert!(vm.enter_epsilon_replay().is_err());
        vm.resume(Input::Advance).unwrap();
        assert_eq!(vm.run(1), Ok(Event::Return));
    }
    assert!(
        Program::parse(O1, 1, &[13, 8, 0, 0, 0, 0, 0, 0])
            .unwrap()
            .start()
            .enter_epsilon_replay()
            .is_err()
    );
}

#[test]
fn e1_replay_does_not_start_notebook_notice() {
    let p = Program::parse(E1, 1, &[0x71, 4, 0, 0, 1, 4, 0, 0]).unwrap();
    assert_eq!(
        p.start().run(1),
        Ok(Event::Layers(system_epsilon::layers::Command::Notify))
    );
    let mut vm = p.start();
    vm.enter_epsilon_replay().unwrap();
    assert_eq!(vm.run(2), Ok(Event::Return));
}

#[test]
fn omega_movies_consume_fixed_record_and_resume_at_dialogue() {
    use system_omega::control::Movie;
    for (id, movie) in [(0, Movie::Opening), (1, Movie::Second)] {
        let bytes = [0xb2, 8, 0, 0, id, 0, 0, 0, 0, 4, 0, 1, b'x'];
        let p = Program::parse(O1, 1, &bytes).unwrap();
        let mut vm = p.start();
        assert_eq!(vm.run(1), Ok(Event::OmegaMovie(movie)));
        assert_eq!(vm.run(1), Ok(Event::Text(0, b"x")));
    }
    for bytes in [
        &[0xb2, 8, 0, 0, 2, 0, 0, 0][..],
        &[0xb2, 8, 0, 0, 0, 0, 0],
        &[0xb2, 4, 0, 0],
    ] {
        assert!(Program::parse(O1, 1, bytes).is_err());
    }
}

#[test]
fn omega_gallery_replaces_staged_cast_without_publishing_early() {
    let p = Program::parse(
        O1,
        1,
        &[
            0x10, 4, 0, 1, b'a', 0x12, 4, 2, 1, b'b', 0xb4, 4, 0, 1, b'c', 0x14, 8, 0, 0, 0, 0, 0,
            0, 0xf, 4, 0, 3, b'd', 0, 0, 0x14, 8, 0, 0, 0, 0, 0, 0,
        ],
    )
    .unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(4), Ok(Event::OmegaPresent(0)));
    assert_eq!(
        vm.run(1),
        Ok(Event::OmegaGallery(
            system_omega::scene::GalleryImage::Background
        ))
    );
    let state = vm.omega_state().unwrap();
    assert_eq!(state.visible.as_ref().unwrap().background, b"a");
    assert_eq!(state.stage.background, b"d");
    assert_eq!(state.stage.mode, 0);
    assert!(state.stage.portrait.is_empty() && state.stage.actors[2].name.is_empty());
    assert_eq!(vm.run(1), Ok(Event::OmegaPresent(0)));
    assert_eq!(
        vm.omega_state()
            .unwrap()
            .visible
            .as_ref()
            .unwrap()
            .background,
        b"d"
    );
    assert!(Program::parse(O1, 1, &[15, 4, 0, 2, b'd']).is_err());
}

#[test]
fn omega_gallery_preloads_preserve_actor_and_portrait() {
    use system_omega::scene::GalleryImage;
    let p = Program::parse(
        O1,
        1,
        &[
            0xb4, 4, 0, 1, b'x', 0x9c, 4, 9, 2, b'f', 0, 0xae, 4, 0, 1, b'b',
        ],
    )
    .unwrap();
    let mut vm = p.start();
    assert_eq!(
        vm.run(2),
        Ok(Event::OmegaGallery(GalleryImage::Foreground(9)))
    );
    assert_eq!(vm.run(1), Ok(Event::OmegaGallery(GalleryImage::Preload)));
    let stage = &vm.omega_state().unwrap().stage;
    assert_eq!(stage.actors[9].name, b"f");
    assert_eq!(stage.background, b"b");
    assert_eq!(stage.portrait, b"x");
    for i in [10, 255] {
        assert!(Program::parse(O1, 1, &[0x9c, 4, i, 1, b'f']).is_err());
    }
    assert!(Program::parse(O1, 1, &[0xae, 4, 0, 2, b'f']).is_err());
}

#[test]
fn omega_b9_rows_preserve_native_columns_and_capacity() {
    let mut code = Vec::new();
    for i in 0..100 {
        code.extend([0xb9, 4, i, 100 - i]);
    }
    code.extend([0, 4, 0, 1, b'x', 0xb9, 4, 100, 1]);
    let p = Program::parse(O1, 1, &code).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(101), Ok(Event::Text(0, b"x")));
    let record = vm
        .capture_omega(b"a.s", b"", [2026, 5, 7, 13, 42, 51])
        .unwrap();
    let file = record.encode_with_preview(1, 1, &[0; 4]).unwrap();
    let mut bytes = file[58..].to_vec().into_boxed_slice();
    assert_eq!(&bytes[0x325e6..0x325e9], &[0, 1, 2]);
    assert_eq!(&bytes[0x32649..0x3264d], &[99, 100, 99, 98]);
    assert_eq!(&bytes[0x326ad..0x326af], &[1, 100]);
    let mut restored = p.start();
    restored.restore_omega(b"a.s", &record).unwrap();
    assert_eq!(restored.omega_state().unwrap().rows()[99], [99, 1]);
    restored.resume(Input::Advance).unwrap();
    assert!(restored.run(1).is_err());
    assert_eq!(restored.omega_state().unwrap().rows().len(), 100);
    bytes[0x326ae] = 101;
    assert!(system_omega::save::Record::parse(bytes).is_err());
}

#[test]
fn omega_answer_branch_uses_signed_operand_after_restore() {
    for (value, expected) in [(127, b"y"), (128, b"x"), (255, b"x")] {
        let code = [
            0x61, 4, 19, value, 0, 4, 0, 1, b'a', 0x5f, 8, 19, value, 22, 0, 0, 0, 0, 4, 0, 1,
            b'x', 0, 4, 0, 1, b'y',
        ];
        let p = Program::parse(O1, 1, &code).unwrap();
        let mut vm = p.start();
        assert_eq!(vm.run(1), Ok(Event::OmegaStopSkip));
        assert_eq!(vm.run(1), Ok(Event::Text(0, b"a")));
        let slot = vm
            .capture_omega(b"a.s", b"", [2026, 5, 7, 13, 42, 51])
            .unwrap();
        assert_eq!(
            slot.encode_with_preview(1, 1, &[0; 4]).unwrap()[58 + 0x326d7 + 19],
            value
        );
        let mut restored = p.start();
        restored.restore_omega(b"a.s", &slot).unwrap();
        restored.resume(Input::Advance).unwrap();
        assert_eq!(restored.run(2), Ok(Event::Text(0, expected)));
    }
    assert!(Program::parse(O1, 1, &[0x61, 4, 20, 0]).is_err());
    assert!(Program::parse(O1, 1, &[0x5f, 8, 255, 0, 0, 0, 0, 0]).is_err());
    assert!(Program::parse(O1, 1, &[0x5f, 8, 0, 0, 4, 0, 0, 0]).is_err());
}

#[test]
fn omega_lists_keep_order_and_independent_dirty_bits() {
    let code = [
        0x66, 4, 7, 10, 0x66, 4, 7, 11, 0x66, 4, 3, 22, 0x67, 4, 7, 21, 0x68, 4, 8, 31, 0x69, 4, 9,
        41, 0x6a, 4, 7, 51, 0x6b, 4, 255, 61, 0x6e, 4, 4, 71, 0x6e, 4, 4, 72, 0, 4, 0, 1, b'a',
        0x6e, 4, 5, 73, 0, 4, 0, 1, b'b', 0x57, 4, 0, 0,
    ];
    let p = Program::parse(O1, 1, &code).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(11), Ok(Event::Text(0, b"a")));
    let capture = |vm: &shinki_emu_ig_engine::vm::Vm<'_, '_>| {
        vm.capture_omega(b"a.s", b"", [2026, 5, 7, 13, 42, 51])
            .unwrap()
    };
    let record = capture(&vm);
    let mut second = p.start();
    second.restore_omega(b"a.s", &record).unwrap();
    second.resume(Input::Advance).unwrap();
    assert_eq!(second.run(2), Ok(Event::Text(0, b"b")));
    let file = capture(&second).encode_with_preview(1, 1, &[0; 4]).unwrap();
    let b = &file[58..];
    assert_eq!(
        [
            b[0x317eb], b[0x318eb], b[0x319ec], b[0x31aed], b[0x31beb], b[0x31de3]
        ],
        [11, 21, 31, 41, 51, 61]
    );
    assert_eq!(&b[0x31de4..0x31de7], &[7, 3, 0]);
    assert_eq!(b[0x31ee4], 2);
    assert_eq!(&b[0x31eec..0x31eef], &[1, 0, 1]);
    assert_eq!(&b[0x31fe9..0x31feb], &[72, 73]);
    assert_eq!(&b[0x320e5..0x320e7], &[4, 5]);
    assert_eq!(b[0x321e5], 2);
    assert_eq!(&b[0x324ea..0x324ec], &[1, 1]);
}

#[test]
fn omega_twenty_way_dispatch_and_unsigned_input_use_restored_fields() {
    let mut code = vec![0, 4, 0, 1, b'a', 0x60, 84, 0, 0];
    for i in 0..20 {
        code.extend_from_slice(&(if i == 19 { 89u32 } else { 97 }).to_le_bytes());
    }
    code.extend([
        0x64, 8, 4, 255, 102, 0, 0, 0, 0, 4, 0, 1, b'n', 0, 4, 0, 1, b'y', 0x57, 4, 0, 0,
    ]);
    let p = Program::parse(O1, 1, &code).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(1), Ok(Event::Text(0, b"a")));
    let record = vm
        .capture_omega(b"a.s", b"", [2026, 5, 7, 13, 42, 51])
        .unwrap();
    let file = record.encode_with_preview(1, 1, &[0; 4]).unwrap();
    for (selector, value, expected) in [
        (0, 255, b"n"),
        (19, 254, b"n"),
        (19, 255, b"y"),
        (20, 255, b"x"),
    ] {
        let mut data = file[58..].to_vec();
        data[0x326d5] = selector;
        data[0x326fb] = value;
        let record = system_omega::save::Record::parse(data.into_boxed_slice()).unwrap();
        let mut vm = p.start();
        vm.restore_omega(b"a.s", &record).unwrap();
        vm.resume(Input::Advance).unwrap();
        if selector == 20 {
            assert!(vm.run(1).is_err());
            continue;
        }
        assert_eq!(vm.run(1), Ok(Event::OmegaStopSkip));
        assert_eq!(vm.run(2), Ok(Event::Text(0, expected)));
    }
    code[85] = 90;
    assert!(Program::parse(O1, 1, &code).is_err());
    assert!(Program::parse(O1, 1, &code[..88]).is_err());
    assert!(Program::parse(O1, 1, &[0x64, 8, 5, 0, 0, 0, 0, 0]).is_err());
}

#[test]
fn omega_reset_keeps_selector_and_unrelated_context_after_reload() {
    let bytes = [
        0, 4, 0, 1, b'x', 0x5e, 4, 0, 0, 0, 4, 0, 1, b'y', 0x57, 4, 0, 0,
    ];
    let p = Program::parse(O1, 1, &bytes).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(1), Ok(Event::Text(0, b"x")));
    let saved = vm
        .capture_omega(b"a.s", b"", [2026, 5, 7, 13, 42, 51])
        .unwrap();
    let file = saved.encode_with_preview(1, 1, &[0; 4]).unwrap();
    let mut data = file[58..].to_vec();
    data[0x326c5..0x326eb].fill(7);
    let slot = system_omega::save::Record::parse(data.into_boxed_slice()).unwrap();
    let mut restored = p.start();
    restored.restore_omega(b"a.s", &slot).unwrap();
    restored.resume(Input::Advance).unwrap();
    assert_eq!(restored.run(1), Ok(Event::OmegaStopSkip));
    assert_eq!(restored.run(1), Ok(Event::Text(0, b"y")));
    let updated = restored
        .capture_omega(b"a.s", b"", [2026, 5, 7, 13, 42, 52])
        .unwrap();
    let file = updated.encode_with_preview(1, 1, &[0; 4]).unwrap();
    let b = &file[58..];
    assert_eq!(
        &b[0x326c5..0x326d7],
        &[0, 0, 7, 7, 7, 7, 7, 0, 0, 0, 0, 7, 7, 7, 7, 0, 7, 0]
    );
    assert_eq!(&b[0x326d7..0x326eb], &[0; 20]);
}

#[test]
fn omega_split_flags_and_secondary_columns_survive_reload() {
    let p = Program::parse(
        O1,
        1,
        &[
            0x59, 4, 99, 3, 0x5b, 4, 0, 4, 0x5b, 4, 20, 5, 0x78, 4, 6, 99, 0x79, 4, 7, 99, 0x7b, 4,
            1, 8, 0x7c, 4, 1, 9, 0x7d, 4, 254, 10, 0x7d, 4, 255, 11, 0xba, 4, 0, 0, 0, 4, 0, 1,
            b'a', 0, 4, 0, 1, b'b', 0x57, 4, 0, 0,
        ],
    )
    .unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(10), Ok(Event::OmegaStopSkip));
    assert_eq!(vm.run(1), Ok(Event::Text(0, b"a")));
    let slot = vm
        .capture_omega(b"a.s", b"", [2026, 5, 7, 13, 42, 51])
        .unwrap();
    let mut restored = p.start();
    restored.restore_omega(b"a.s", &slot).unwrap();
    restored.resume(Input::Advance).unwrap();
    assert_eq!(restored.run(1), Ok(Event::Text(0, b"b")));
    let copy = restored
        .capture_omega(b"a.s", b"", [2026, 5, 7, 13, 42, 52])
        .unwrap();
    let file = copy.encode_with_preview(1, 1, &[0; 4]).unwrap();
    let b = &file[58..];
    assert_eq!(
        [b[0x32922], b[0x317e1], b[0x326c2], b[0x326c3], b[0x326c4]],
        [3, 4, 5, 6, 7]
    );
    assert_eq!(
        [b[0x321e7], b[0x322e7], b[0x324e4], b[0x324e5]],
        [8, 9, 10, 0]
    );
    assert!(Program::parse(O1, 1, &[0x5b, 4, 21, 1]).is_err());
}

#[test]
fn omega_fill_slot_records_only_the_flag_and_rebuilds_black() {
    let code = [
        0x16, 8, 1, 0, 0x56, 0x34, 0x12, 0, 0x12, 4, 3, 1, b'f', 0x14, 8, 0, 0, 0, 0, 0, 0, 0, 4,
        0, 1, b'a', 0x57, 4, 0, 0,
    ];
    let p = Program::parse(O1, 1, &code).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(3), Ok(Event::OmegaPresent(0)));
    assert_eq!(vm.run(1), Ok(Event::Text(0, b"a")));
    assert_eq!(vm.omega_state().unwrap().stage.fill, Some(0x123456));
    let slot = vm
        .capture_omega(b"a.s", b"", [2026, 5, 7, 13, 42, 51])
        .unwrap();
    let file = slot.encode_with_preview(1, 1, &[0; 4]).unwrap();
    assert_eq!(file[58 + 0x314de], 1);
    let slot = system_omega::save::Record::parse(file[58..].to_vec().into_boxed_slice()).unwrap();
    let mut restored = p.start();
    restored.restore_omega(b"a.s", &slot).unwrap();
    let stage = &restored.omega_state().unwrap().stage;
    assert_eq!(stage.fill, Some(0xff000000));
    assert_eq!(stage.actors[3].name, b"f");
    assert_eq!(stage.mode, 1);
}

#[test]
fn omega_pending_section_and_display_are_not_committed_by_saving() {
    let code = [
        0x33, 4, 2, 3, 0x40, 4, 7, 0, 0x10, 4, 0, 1, b'a', 0x14, 8, 0, 0, 0, 0, 0, 0, 0x33, 4, 4,
        5, 0, 4, 0, 1, b'x', 0x40, 4, 2, 0, 0x14, 8, 0, 0, 0, 0, 0, 0, 0, 4, 0, 1, b'y', 0x57, 4,
        0, 0,
    ];
    let p = Program::parse(O1, 1, &code).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(4), Ok(Event::OmegaPresent(0)));
    assert_eq!(vm.run(2), Ok(Event::Text(0, b"x")));
    let slot = vm
        .capture_omega(b"a.s", b"", [2026, 5, 7, 13, 42, 51])
        .unwrap();
    let file = slot.encode_with_preview(1, 1, &[0; 4]).unwrap();
    let b = &file[58..];
    assert_eq!(&b[0x314da..0x314de], &[2, 3, 4, 5]);
    assert_eq!(&b[0x3291e..0x32922], &[1, 1, 7, 1]);
    let mut restored = p.start();
    restored.restore_omega(b"a.s", &slot).unwrap();
    let state = restored.omega_state().unwrap();
    assert_eq!(state.display.section, [2, 3]);
    assert_eq!(state.section(), [4, 5]);
    restored.resume(Input::Advance).unwrap();
    assert_eq!(restored.run(2), Ok(Event::OmegaPresent(0)));
    let state = restored.omega_state().unwrap();
    assert_eq!(state.display.section, [4, 5]);
    assert_eq!(
        (
            state.display.current,
            state.display.background,
            state.display.pending,
            state.stage.mode
        ),
        (1, 0, 7, 0)
    );
}

#[test]
fn e1_search_reset_selects_the_investigation_window_before_text() {
    let p = Program::parse(E1, 1, &[0x5d, 4, 0, 0, 0, 4, 0, 1, b'x']).unwrap();
    let mut vm = p.start();
    assert_eq!(
        vm.run(1),
        Ok(Event::Scene(system_epsilon::Scene::Window(5)))
    );
    assert_eq!(vm.run(1), Ok(Event::Text(0, b"x")));
}

#[test]
fn positioned_dialogue_uses_c_string_but_advances_by_declared_length() {
    use system_epsilon::narration::Command;
    for padding in [[0, 0], [0, 0xff]] {
        let code = [
            0x37, 10, 0, 0, 12, 0, 34, 0, 4, 0, 0x82, 0xa0, padding[0], padding[1], 1, 4, 0, 0,
        ];
        let p = Program::parse(E2, 1, &code).unwrap();
        let mut vm = p.start();
        assert_eq!(
            vm.run(1),
            Ok(Event::Narration(Command::Text {
                x: 12,
                y: 34,
                bytes: b"\x82\xa0"
            }))
        );
        assert_eq!(vm.pc(), 14);
        assert_eq!(vm.run(1), Ok(Event::Return));
        assert!(Program::parse(E2, 1, &code[..13]).is_err());
    }
}

#[test]
fn omega_shake_uses_twelve_byte_start_and_five_byte_stop() {
    use system_omega::motion::Command;
    let mut code = [
        0x50, 12, 5, 1, 0xfe, 0xff, 0, 0, 100, 0, 0, 0, 0x51, 5, 0, 0, 0,
    ];
    let p = Program::parse(O1, 1, &code).unwrap();
    let mut vm = p.start();
    assert_eq!(
        vm.run(1),
        Ok(Event::OmegaMotion(Command::Shake {
            mode: 5,
            repeat: true,
            amplitude: -2,
            period: 100
        }))
    );
    assert_eq!(vm.run(1), Ok(Event::OmegaMotion(Command::StopShake)));
    assert!(Program::parse(O1, 1, &code[..16]).is_err());
    code[8] = 0;
    assert!(Program::parse(O1, 1, &code).is_err());
}

#[test]
fn omega_overlay_interpolates_signed_source_and_releases_independently() {
    let mut code = [0u8; 32];
    code[..2].copy_from_slice(&[0x81, 28]);
    code[8..12].copy_from_slice(&[30, 0, 2, 0]);
    code[16..20].copy_from_slice(&[1, 0, 10, 0]);
    code[24] = 100;
    code[28..].copy_from_slice(&[0xaf, 4, 0, 0]);
    let p = Program::parse(O1, 1, &code).unwrap();
    let mut vm = p.start();
    let Event::OmegaOverlay(Some(cmd)) = vm.run(1).unwrap() else {
        panic!()
    };
    assert_eq!(cmd.sample(0), (30, 2, 0));
    assert_eq!(cmd.sample(50), (16, 6, 127));
    assert_eq!(cmd.sample(101), (1, 10, 255));
    assert_eq!(vm.run(1), Ok(Event::OmegaOverlay(None)));
    code[24] = 0;
    assert!(Program::parse(O1, 1, &code).is_err());
}

#[test]
fn omega_vertical_page_count_survives_slot_until_clear() {
    use system_omega::scene::Window;
    let code = [
        0xb6, 4, 1, 0, 0, 4, 0, 2, 0x82, 0xa0, 0, 4, 0, 2, 0x82, 0xa2, 0x4c, 4, 0, 0, 0x4d, 8, 0,
        0, 100, 0, 0, 0, 0xb6, 4, 0, 0,
    ];
    let p = Program::parse(O1, 1, &code).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(1), Ok(Event::OmegaWindow(Window::Mode(true))));
    for _ in 0..2 {
        assert!(matches!(vm.run(1), Ok(Event::Text(..))));
        if vm.pc() == 10 {
            vm.resume(Input::Advance).unwrap();
        }
    }
    let slot = vm
        .capture_omega(b"a.s", b"", [2026, 5, 1, 0, 0, 0])
        .unwrap();
    let mut loaded = p.start();
    loaded.restore_omega(b"a.s", &slot).unwrap();
    let stage = &loaded.omega_state().unwrap().stage;
    assert!(stage.vertical);
    assert_eq!(stage.page_rows, 2);
    let bytes = slot.encode_with_preview(1, 1, &[0; 4]).unwrap();
    for (at, value) in [(0x32704, 0), (0x14d8 + 1, 0), (0x14d8 + 256 + 1, 0xa4)] {
        let mut data = bytes[58..].to_vec();
        data[at] = value;
        let invalid = system_omega::save::Record::parse(data.into_boxed_slice()).unwrap();
        assert!(loaded.restore_omega(b"a.s", &invalid).is_err());
        assert_eq!(loaded.run(0), Ok(Event::Text(0, b"\x82\xa2")));
        assert_eq!(loaded.omega_state().unwrap().stage.page_rows, 2);
    }
    loaded.resume(Input::Advance).unwrap();
    assert_eq!(loaded.run(1), Ok(Event::OmegaWindow(Window::Clear)));
    assert_eq!(loaded.omega_state().unwrap().stage.page_rows, 0);
    assert_eq!(loaded.history().entries().len(), 2);
    let Event::OmegaWindow(fade) = loaded.run(1).unwrap() else {
        panic!()
    };
    assert_eq!([100, 50, 0].map(|n| fade.alpha(255, n)), [255, 128, 0]);
    assert_eq!(loaded.run(1), Ok(Event::OmegaWindow(Window::Mode(false))));
    assert!(Program::parse(O1, 1, &[0xb6, 4, 2, 0]).is_err());
    assert!(Program::parse(O1, 1, &[0x4d, 8, 0, 1, 0, 0, 0, 0]).is_err());
}

#[test]
fn omega_b7_updates_only_the_low_byte_of_the_saved_pair() {
    use system_omega::save::Record;
    let mut bytes = vec![0; 0x32930];
    bytes[4] = 2;
    bytes[0xc05..0xc08].copy_from_slice(b"a.s");
    bytes[0x317e2..0x317e4].copy_from_slice(&[12, 91]);
    let p = Program::parse(O1, 1, &[0xb7, 4, 3, 77, 0, 4, 0, 1, b'a', 0x54, 4, 0, 1]).unwrap();
    let mut vm = p.start();
    vm.restore_omega(b"a.s", &Record::parse(bytes.into_boxed_slice()).unwrap())
        .unwrap();
    assert_eq!(vm.run(2), Ok(Event::Text(0, b"a")));
    let record = vm
        .capture_omega(b"a.s", b"", [2026, 5, 1, 0, 0, 0])
        .unwrap();
    assert_eq!(record.stage().script_flags, [77, 91]);
    let file = record.encode_with_preview(1, 1, &[0; 4]).unwrap();
    assert_eq!(&file[58 + 0x317e2..58 + 0x317e4], &[77, 91]);
}
