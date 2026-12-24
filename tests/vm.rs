use ig_engine::vm::{Dialect::*, Event, Input, Program};

#[test]
fn epsilon_dialogue_and_transfer() {
    let bytes = [
        13, 8, 0, 0, 8, 0, 0, 0, 0, 4, 1, 3, b'A', 0, 0, 2, 4, 0, 4, b'b', b'.', b's', 0,
    ];
    let a = Program::parse(Epsilon, &bytes).unwrap();
    let b = Program::parse(Epsilon, &[0, 4, 0, 1, b'B']).unwrap();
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
        0, 29, 8, 1, 0, 50, 0, 0, 0, b'L', 29, 8, 1, 0, 54, 0, 0, 0, b'R', 27, 4, 5, 0, 1, 4, 1, 0,
        1, 4, 2, 0,
    ];
    let p = Program::parse(Omega, &bytes).unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(100), Ok(Event::Wait(40)));
    assert_eq!(vm.value(5), Some(6));
    vm.resume(Input::Elapsed(11)).unwrap();
    assert_eq!(vm.run(10), Ok(Event::Wait(29)));
    vm.resume(Input::Elapsed(29)).unwrap();
    assert_eq!(vm.run(10), Ok(Event::Choice(5, vec![b"L", b"R"])));
    assert!(vm.resume(Input::Select(2)).is_err());
    for i in 0..2 {
        let mut fork = vm.clone();
        fork.resume(Input::Select(i)).unwrap();
        assert_eq!(fork.run(1), Ok(Event::Exit(1 + i as u16)));
        assert_eq!(fork.run(1), Ok(Event::Exit(1 + i as u16)));
    }
}
#[test]
fn no_silent_fallback() {
    for bytes in [
        &[13, 8, 0, 0, 2, 0, 0, 0][..],
        &[0, 4, 0, 3, b'x'],
        &[42, 4, 0, 0],
        &[0, 4, 0, 0, 1],
    ] {
        assert!(Program::parse(Omega, bytes).is_err());
    }
    assert!(Program::parse(Epsilon, &[4, 8, 0, 0, 1, 0, 0, 0]).is_err());
    let p = Program::parse(Omega, &[13, 8, 0, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(p.start().run(100), Ok(Event::Budget));
}
#[test]
fn invalid_add_is_atomic() {
    let p = Program::parse(
        Omega,
        &[4, 8, 1, 0, 255, 255, 255, 127, 5, 8, 1, 0, 1, 0, 0, 0],
    )
    .unwrap();
    let mut vm = p.start();
    assert_eq!(vm.run(4).unwrap_err().pc, 8);
    assert_eq!(vm.pc(), 8);
    assert_eq!(vm.value(1), Some(i32::MAX));
}

#[test]
fn unknown_header_does_not_imply_truncation() {
    let err = Program::parse(Epsilon, &[0xff, 255, 0, 0]).unwrap_err();
    assert_eq!(err.reason, "unsupported opcode or mode");
}
