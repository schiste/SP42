use super::Sidecar;
use std::io::{self, Read};

#[test]
fn confirmed_termination_closes_stdin_before_startup_cleanup() {
    let sidecar = Sidecar::default();
    let (mut reader, stdin) = io::pipe().unwrap();
    let mut monitor = None;
    let generation = sidecar
        .start(|token| {
            monitor = Some(token);
            Ok(stdin)
        })
        .unwrap();
    drop(sidecar.take(&monitor.unwrap()).expect("matching monitor"));
    assert_eq!(reader.read(&mut [0]).unwrap(), 0, "stdin reached EOF");
    assert!(sidecar.take(&generation).is_none());
    assert!(sidecar.take_on_exit(true).is_none());
}

#[test]
fn delayed_termination_cannot_retire_a_replacement_with_the_same_pid() {
    let sidecar = Sidecar::default();
    let first = sidecar.start(|_| Ok(42)).unwrap();
    assert_eq!(sidecar.take(&first), Some(42));
    let replacement = sidecar.start(|_| Ok(42)).unwrap();
    assert_eq!(sidecar.take(&first), None);
    assert_eq!(sidecar.take(&replacement), Some(42));
}

#[test]
fn cancelled_exit_keeps_the_child_and_final_exit_stops_it_once() {
    let sidecar = Sidecar::default();
    let generation = sidecar.start(|_| Ok(42)).unwrap();
    assert_eq!(sidecar.take_on_exit(false), None);
    assert!(sidecar.start(|_| panic!("duplicate spawn")).is_err());
    assert_eq!(sidecar.take_on_exit(true), Some(42));
    assert_eq!(sidecar.take_on_exit(true), None);
    assert_eq!(sidecar.take(&generation), None);
}

#[test]
fn failed_spawn_leaves_the_slot_available() {
    let sidecar = Sidecar::default();
    let result = sidecar.start(|_| Err(io::Error::other("spawn failed").into()));
    assert!(result.is_err());
    let retry = sidecar.start(|_| Ok(42)).unwrap();
    assert_eq!(sidecar.take(&retry), Some(42));
}

#[test]
fn simultaneous_termination_and_stop_have_one_owner() {
    let sidecar = Sidecar::default();
    let generation = sidecar.start(|_| Ok(42)).unwrap();
    std::thread::scope(|scope| {
        let terminated = scope.spawn(|| sidecar.take(&generation));
        let stopped = sidecar.take_on_exit(true);
        assert_eq!(terminated.join().unwrap().xor(stopped), Some(42));
    });
}
