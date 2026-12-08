use kvm_handoff::{new_device_id, Seat, SeatTable, DEFAULT_SEAT_LIMIT, LOCAL_SEAT};

#[test]
fn fresh_table_has_only_local_seat() {
    let table = SeatTable::new();
    assert_eq!(table.limit(), DEFAULT_SEAT_LIMIT);
    assert_eq!(table.connected_count(), 0);
    assert_eq!(table.device_at(LOCAL_SEAT).unwrap().0, "本机");
    assert!(table.device_at(LOCAL_SEAT).unwrap().1);
    assert_eq!(table.device_at(1), None);
}

#[test]
fn register_assigns_seats_in_order() {
    let mut table = SeatTable::new();
    assert_eq!(table.register("guid-a", "客厅主机"), Some(Seat::from(1)));
    assert_eq!(table.register("guid-b", "书房笔记本"), Some(Seat::from(2)));
    assert_eq!(table.connected_count(), 2);
}

#[test]
fn register_rejects_when_full() {
    let mut table = SeatTable::with_limit(3);
    table.register("a", "A");
    table.register("b", "B");
    assert_eq!(table.register("c", "C"), None);
    assert_eq!(table.connected_count(), 2);
}

#[test]
fn disconnect_keeps_seat_number_reserved() {
    let mut table = SeatTable::new();
    table.register("guid-a", "客厅主机");
    table.disconnect(1);
    assert_eq!(table.connected_count(), 0);
    let (name, connected) = table.device_at(1).unwrap();
    assert_eq!(name, "客厅主机");
    assert!(!connected);
    assert_eq!(table.seat_of("guid-a"), Some(Seat::from(1)));
}

#[test]
fn reconnect_restores_original_seat() {
    let mut table = SeatTable::new();
    table.register("guid-a", "客厅主机");
    table.register("guid-b", "书房笔记本");
    table.disconnect(1);
    assert_eq!(table.register("guid-a", "客厅主机"), Some(Seat::from(1)));
    // 两个被控已满，第三个新设备无法注册
    assert_eq!(table.register("guid-c", "新设备"), None);
    assert_eq!(table.seat_of("guid-a"), Some(Seat::from(1)));
    assert_eq!(table.seat_of("guid-b"), Some(Seat::from(2)));
    assert_eq!(table.connected_count(), 2);
}

#[test]
fn offline_seat_is_reserved_not_stolen() {
    let mut table = SeatTable::new();
    table.register("guid-a", "客厅主机");
    table.register("guid-b", "书房笔记本");
    table.disconnect(1);
    // 掉线座位保号，新设备不能抢占（否则 A 重连会丢原号）
    assert_eq!(table.register("guid-c", "新设备"), None);
    assert_eq!(table.seat_of("guid-a"), Some(Seat::from(1)));
    assert_eq!(table.device_at(1), Some(("客厅主机", false)));
}

#[test]
fn duplicate_register_is_idempotent() {
    let mut table = SeatTable::new();
    table.register("guid-a", "客厅主机");
    assert_eq!(table.register("guid-a", "客厅主机"), Some(Seat::from(1)));
    assert_eq!(table.connected_count(), 1);
}

#[test]
fn seat_zero_never_assigns_to_device() {
    let mut table = SeatTable::new();
    assert_eq!(table.register("guid-a", "客厅主机"), Some(Seat::from(1)));
    assert_eq!(table.seat_of("guid-a"), Some(Seat::from(1)));
    assert_ne!(table.seat_of("guid-a"), Some(LOCAL_SEAT));
}

#[test]
fn generated_device_ids_are_unique() {
    let a = new_device_id();
    let b = new_device_id();
    assert_ne!(a, b);
    assert!(a.len() >= 16);
}

#[test]
fn limit_is_configurable_and_clamped() {
    let table = SeatTable::with_limit(9);
    assert_eq!(table.limit(), 9);
    let table = SeatTable::with_limit(1);
    assert_eq!(table.limit(), 2);
}

#[test]
fn export_restore_round_trip_preserves_offline_seats() {
    use kvm_handoff::SeatSnapshot;
    let mut table = SeatTable::with_limit(3);
    table.register("guid-a", "客厅主机");
    table.register("guid-b", "书房笔记本");
    table.disconnect(1);
    let snapshot = table.export();
    assert_eq!(snapshot.len(), 2);
    assert_eq!(snapshot[0].seat, 1);
    assert!(!snapshot[0].connected);

    let mut restored = SeatTable::with_limit(3);
    restored.restore(&snapshot);
    assert_eq!(restored.seat_of("guid-a"), Some(Seat::from(1)));
    assert_eq!(restored.device_at(1), Some(("客厅主机", false)));
    assert_eq!(restored.device_at(2), Some(("书房笔记本", true)));
    assert_eq!(restored.connected_count(), 1);
}

#[test]
fn restore_enforces_limit_and_ignores_seat_zero() {
    use kvm_handoff::SeatSnapshot;
    let mut table = SeatTable::with_limit(2);
    table.restore(&[
        SeatSnapshot {
            seat: 0,
            device_id: "fake".into(),
            name: "伪本机".into(),
            connected: true,
        },
        SeatSnapshot {
            seat: 1,
            device_id: "a".into(),
            name: "A".into(),
            connected: true,
        },
        SeatSnapshot {
            seat: 5,
            device_id: "b".into(),
            name: "B".into(),
            connected: true,
        },
    ]);
    assert_eq!(table.device_at(0), Some(("本机", true)));
    assert_eq!(table.seat_of("a"), Some(Seat::from(1)));
    assert_eq!(table.seat_of("b"), None);
}
