use kvm_handoff::{Handoff, HandoffEvent, Key, Owner, Seat, DEFAULT_SEAT_LIMIT, LOCAL_SEAT};

#[test]
fn seat_zero_is_local_and_default_limit_is_three() {
    let h = Handoff::new();
    assert_eq!(h.seat(), LOCAL_SEAT);
    assert_eq!(h.seat_limit(), DEFAULT_SEAT_LIMIT);
    assert_eq!(h.owner, Owner::Local);
}

#[test]
fn switch_to_moves_to_named_seat() {
    let mut h = Handoff::new();
    assert_eq!(h.switch_to(1, 2), Some(Seat::from(2)));
    assert_eq!(h.seat(), Seat::from(2));
}

#[test]
fn switch_to_updates_owner_coarsely() {
    let mut h = Handoff::new();
    h.switch_to(1, 1);
    assert_eq!(h.owner, Owner::Remote);
    h.switch_to(2, LOCAL_SEAT);
    assert_eq!(h.owner, Owner::Local);
}

#[test]
fn switch_to_rejects_out_of_range_seat() {
    let mut h = Handoff::new();
    assert_eq!(h.switch_to(1, 3), None);
    assert_eq!(h.seat(), LOCAL_SEAT);
    assert_eq!(h.switch_to(2, 9), None);
}

#[test]
fn switch_to_honors_seq_idempotency() {
    let mut h = Handoff::new();
    assert_eq!(h.switch_to(5, 1), Some(Seat::from(1)));
    assert_eq!(h.switch_to(5, 2), None);
    assert_eq!(h.seat(), Seat::from(1));
}

#[test]
fn seat_limit_is_configurable() {
    let mut h = Handoff::with_seat_limit(9);
    assert_eq!(h.seat_limit(), 9);
    assert_eq!(h.switch_to(1, 8), Some(Seat::from(8)));
    assert_eq!(h.switch_to(2, 9), None);
}

#[test]
fn seat_limit_never_below_two() {
    let h = Handoff::with_seat_limit(1);
    assert_eq!(h.seat_limit(), 2);
}

#[test]
fn legacy_switch_flips_between_local_and_first_remote() {
    let mut h = Handoff::new();
    assert_eq!(h.switch(1), Some(Owner::Remote));
    assert_eq!(h.seat(), Seat::from(1));
    assert_eq!(h.switch(2), Some(Owner::Local));
    assert_eq!(h.seat(), LOCAL_SEAT);
}

#[test]
fn switch_to_with_modifiers_releases_keys_and_moves() {
    let mut h = Handoff::new();
    h.modifiers.ctrl = true;
    h.modifiers.mouse_left = true;
    let events = h.on_switch_to_with_modifiers(1, 2);
    assert!(events.contains(&HandoffEvent::InjectKeyUp(Key::Ctrl)));
    assert!(events.contains(&HandoffEvent::ReleaseMouseButtons));
    assert!(events.contains(&HandoffEvent::RestoreFocus));
    assert_eq!(h.seat(), Seat::from(2));
    assert!(!h.modifiers.ctrl);
}

#[test]
fn duplicate_switch_to_keeps_modifiers_untouched() {
    let mut h = Handoff::new();
    h.switch_to(1, 1);
    h.modifiers.alt = true;
    let events = h.on_switch_to_with_modifiers(1, 2);
    assert!(events.is_empty());
    assert_eq!(h.seat(), Seat::from(1));
    assert!(h.modifiers.alt);
}
