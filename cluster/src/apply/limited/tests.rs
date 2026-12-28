//! What a limited key may do and may not: every kind of change by its number
//! on the wire, the limits one by one, keys under keys, their end, and long
//! random runs of several keys at once over one cluster.

use prost::Message;

use super::*;
use crate::apply::{Outcome, apply_to};
use crate::state::Members;

const GIB: u64 = 1 << 30;

fn at(seconds: i64) -> prost_types::Timestamp {
    prost_types::Timestamp { seconds, nanos: 0 }
}

fn plain(change: Change) -> proto::Change {
    proto::Change {
        change: Some(change),
    }
}

fn with_at(key: &str, seconds: i64, change: Change) -> proto::Change {
    plain(Change::ByKey(Box::new(proto::ByKey {
        key: String::from(key),
        at: Some(at(seconds)),
        change: Some(Box::new(plain(change))),
    })))
}

fn with(key: &str, change: Change) -> proto::Change {
    with_at(key, 100, change)
}

fn done(outcome: Outcome) -> Answer {
    match outcome {
        Outcome::Done(answer) => answer,
        Outcome::Refused(refusal) => panic!("refused: {refusal:?}"),
    }
}

fn refused(outcome: Outcome) -> String {
    match outcome {
        Outcome::Refused(refusal) => refusal.detail_type,
        Outcome::Done(answer) => panic!("done: {}", answer.type_name),
    }
}

const NOT_FOR: &str = "virtax.cluster.NotForThisKey";
const OVER: &str = "virtax.cluster.OverKeyLimit";
const NO_MACHINE: &str = "virtax.machine.NoSuchMachine";
const NO_DISK: &str = "virtax.machine.NoSuchDisk";
const NO_POINT: &str = "virtax.machine.NoSuchPoint";
const NO_NETWORK: &str = "virtax.machine.NoSuchNetwork";
const NO_KEY: &str = "virtax.cluster.NoSuchKey";

fn key_limits() -> proto::KeyLimits {
    proto::KeyLimits {
        points: vec![String::from("template")],
        networks: vec![String::from("net-a")],
        machines: 3,
        cpus: 6,
        memory: 6 * GIB,
        storage: 100 * GIB,
    }
}

fn new_key(id: &str, limits: Option<proto::KeyLimits>) -> Change {
    Change::CreateKey(proto::CreateKey {
        id: String::from(id),
        of: String::from("ann"),
        hash: id.as_bytes().to_vec(),
        limits,
        ..Default::default()
    })
}

fn ready(state: &mut State, disk: &str) {
    let _ = state.update::<Disks, _>(&String::from(disk), |disk| disk.ready = true);
}

/// A cluster at `rules` with one worker, two networks, the point `template`
/// of a machine that is gone, the operator's own machine `theirs` with its
/// disk, and the limited keys `a` and `b`.
fn cluster_at(rules: u32) -> State {
    let mut state = State::from(proto::State {
        rules,
        ..Default::default()
    });
    done(apply_to(
        &mut state,
        plain(Change::Join(proto::JoinNode {
            name: String::from("w1"),
            at: String::from("10.0.0.9"),
            kind: proto::NodeKind::Worker as i32,
            applies: Some(crate::APPLIES),
            has: Some(model::Has {
                architecture: model::Architecture::X8664 as i32,
                interrupt_controllers: Vec::new(),
            }),
        })),
    ));
    let _ = state.update::<Members, _>(&String::from("w1"), |member| {
        member.set_health(proto::Health::Alive);
        member.cpus = Some(1000);
        member.memory_total = Some(10_000 * GIB);
        member.memory_in_use = Some(0);
    });
    for network in ["net-a", "net-b"] {
        done(apply_to(
            &mut state,
            plain(Change::CreateNetwork(proto::CreateNetwork {
                id: String::from(network),
                ..Default::default()
            })),
        ));
    }
    for disk in ["template-disk", "their-disk"] {
        done(apply_to(
            &mut state,
            plain(Change::CreateDisk(proto::CreateDisk {
                id: String::from(disk),
                size: 10 * GIB,
                live: format!("{disk}-live"),
                base: format!("{disk}-base"),
                ..Default::default()
            })),
        ));
        ready(&mut state, disk);
    }
    let Ok(_) = state.put::<Points>(model::Point {
        id: String::from("template"),
        of: String::from("gone"),
        shape: Some(model::Shape {
            cpus: 2,
            memory: 2 * GIB,
            devices: vec![model::Device {
                kind: Some(model::device::Kind::Block(model::BlockDevice {
                    name: String::from("boot"),
                    disk: String::from("template-disk"),
                    mount_at: None,
                })),
            }],
            ..Default::default()
        }),
        disks: vec![model::PointDisk {
            name: String::from("boot"),
            disk: String::from("template-disk"),
        }],
        ready: true,
        ..Default::default()
    });
    let Ok(_) = state.put::<Machines>(proto::Placed {
        id: String::from("theirs"),
        on: Some(String::from("w1")),
        phase: model::Phase::Running as i32,
        wanted: model::Phase::Running as i32,
        shape: Some(model::Shape {
            cpus: 1,
            memory: GIB,
            devices: vec![model::Device {
                kind: Some(model::device::Kind::Block(model::BlockDevice {
                    name: String::from("boot"),
                    disk: String::from("their-disk"),
                    mount_at: None,
                })),
            }],
            ..Default::default()
        }),
        ..Default::default()
    });
    state
}

fn cluster() -> State {
    let mut state = cluster_at(crate::rules::FOURTEENTH);
    for key in ["a", "b"] {
        done(apply_to(
            &mut state,
            plain(new_key(key, Some(key_limits()))),
        ));
    }
    state
}

fn copy(disk: &str, of: &str) -> Change {
    Change::CopyDisk(proto::CopyDisk {
        id: String::from(disk),
        disk: String::from(of),
        live: format!("{disk}-live"),
        source_live: format!("{disk}-of-live"),
        ..Default::default()
    })
}

fn create(machine: &str, disk: &str) -> proto::CreateMachine {
    proto::CreateMachine {
        id: String::from(machine),
        start: Some(model::Start {
            from: Some(model::start::From::Point(model::FromPoint {
                point: String::from("template"),
                disk: String::from(disk),
            })),
        }),
        ..Default::default()
    }
}

/// A machine of `key` from the template, over a copy of its disk.
fn fork(state: &mut State, key: &str, machine: &str) -> Outcome {
    let disk = format!("{machine}-disk");
    match apply_to(state, with(key, copy(&disk, "template-disk"))) {
        Outcome::Done(_) => {}
        refused => return refused,
    }
    apply_to(
        state,
        with(key, Change::CreateMachine(create(machine, &disk))),
    )
}

fn of(machine: &str) -> String {
    String::from(machine)
}

/// Every change a limited key may ask for of the machine, disk or point
/// `id`, and what it is told when there is none.
fn on(id: &str) -> Vec<(Change, &'static str)> {
    let machine = || of(id);
    vec![
        (
            Change::UpdateMachine(proto::UpdateMachine {
                machine: machine(),
                ..Default::default()
            }),
            NO_MACHINE,
        ),
        (
            Change::RemoveMachine(proto::RemoveMachine { machine: machine() }),
            NO_MACHINE,
        ),
        (
            Change::StartMachine(proto::StartMachine {
                machine: machine(),
                ..Default::default()
            }),
            NO_MACHINE,
        ),
        (
            Change::StopMachine(proto::StopMachine {
                machine: machine(),
                ..Default::default()
            }),
            NO_MACHINE,
        ),
        (
            Change::PauseMachine(proto::PauseMachine { machine: machine() }),
            NO_MACHINE,
        ),
        (
            Change::ResumeMachine(proto::ResumeMachine { machine: machine() }),
            NO_MACHINE,
        ),
        (
            Change::HibernateMachine(proto::HibernateMachine { machine: machine() }),
            NO_MACHINE,
        ),
        (
            Change::WakeMachine(proto::WakeMachine {
                machine: machine(),
                ..Default::default()
            }),
            NO_MACHINE,
        ),
        (
            Change::CaptureMachine(proto::CaptureMachine {
                machine: machine(),
                point: String::from("new-point"),
                ..Default::default()
            }),
            NO_MACHINE,
        ),
        (
            Change::ResizeMachine(proto::ResizeMachine {
                machine: machine(),
                cpus: Some(1),
                memory: None,
            }),
            NO_MACHINE,
        ),
        (
            Change::PlugDevice(proto::PlugDevice {
                machine: machine(),
                device: None,
            }),
            NO_MACHINE,
        ),
        (
            Change::UnplugDevice(proto::UnplugDevice {
                machine: machine(),
                name: String::from("boot"),
            }),
            NO_MACHINE,
        ),
        (copy("new-disk", id), NO_DISK),
        (
            Change::UpdateDisk(proto::UpdateDisk {
                disk: of(id),
                ..Default::default()
            }),
            NO_DISK,
        ),
        (
            Change::RemoveDisk(proto::RemoveDisk { disk: of(id) }),
            NO_DISK,
        ),
        (
            Change::UpdatePoint(proto::UpdatePoint {
                point: of(id),
                ..Default::default()
            }),
            NO_POINT,
        ),
        (
            Change::RemovePoint(proto::RemovePoint { point: of(id) }),
            NO_POINT,
        ),
        (
            Change::RevokeKey(proto::RevokeKey {
                key: of(id),
                of: String::from("ann"),
            }),
            NO_KEY,
        ),
    ]
}

/// Every kind of change the protocol has, read by its number on the wire as
/// an empty one of its kind, so that one added later is asked here too.
fn every_kind() -> Vec<(u32, Change)> {
    (1..=2000)
        .filter_map(|number: u32| {
            let mut bytes = Vec::new();
            prost::encoding::encode_key(
                number,
                prost::encoding::WireType::LengthDelimited,
                &mut bytes,
            );
            bytes.push(0);
            let change = proto::Change::decode(bytes.as_slice()).ok()?.change?;
            Some((number, change))
        })
        .collect()
}

/// The numbers on the wire of the kinds a limited key may ask for.
fn let_in(change: &Change) -> bool {
    matches!(change, Change::CreateMachine(_) | Change::CreateKey(_))
        || on("x")
            .iter()
            .any(|(kind, _)| std::mem::discriminant(kind) == std::mem::discriminant(change))
}

#[test]
fn a_kind_of_change_not_let_in_by_name_is_refused_and_changes_nothing() {
    let before = cluster();
    let kinds = every_kind();
    assert!(kinds.len() > 100, "only {} kinds were read", kinds.len());
    let mut barred = 0;
    for (number, change) in kinds {
        let named = let_in(&change);
        let mut state = before.clone();
        let refusal = refused(apply_to(&mut state, with("a", change)));
        assert!(state == before, "change {number} left something");
        if !named {
            barred += 1;
            assert_eq!(refusal, NOT_FOR, "change {number}");
        }
    }
    assert!(barred > 80, "only {barred} kinds are barred");
}

#[test]
fn what_others_have_is_refused_in_the_words_of_what_is_not_there() {
    let mut before = cluster();
    done(fork(&mut before, "b", "of-b"));
    for foreign in ["theirs", "their-disk", "of-b", "of-b-disk", "template", "b", "a"] {
        for ((change, name), (nothing, _)) in on(foreign).into_iter().zip(on("nothing-at-all")) {
            let mut state = before.clone();
            let told = apply_to(&mut state, with("a", change.clone()));
            assert!(state == before, "{change:?} left something");
            let Outcome::Refused(told) = told else {
                panic!("{change:?} was done");
            };
            assert_eq!(told.detail_type, name, "{change:?}");
            let Outcome::Refused(of_nothing) = apply_to(&mut state, with("a", nothing)) else {
                panic!("a change of nothing was done");
            };
            assert_eq!(
                (told.code, told.reason, told.detail_type),
                (of_nothing.code, of_nothing.reason, of_nothing.detail_type),
                "{change:?} tells that it is there"
            );
        }
    }
}

#[test]
fn a_key_makes_changes_and_removes_its_own() {
    let mut state = cluster();
    done(fork(&mut state, "a", "m1"));
    assert_eq!(
        kept(&state, "a").unwrap().owns,
        [String::from("m1"), String::from("m1-disk")]
    );
    assert_eq!(
        used(&state, "a"),
        Used {
            machines: 1,
            cpus: 2,
            memory: 2 * GIB,
            storage: 10 * GIB
        }
    );
    let _ = state.update::<Machines, _>(&of("m1"), |machine| {
        machine.phase = model::Phase::Stopped as i32;
        machine.wanted = model::Phase::Stopped as i32;
    });
    done(apply_to(
        &mut state,
        with(
            "a",
            Change::RemoveMachine(proto::RemoveMachine { machine: of("m1") }),
        ),
    ));
    done(apply_to(
        &mut state,
        with(
            "a",
            Change::RemoveDisk(proto::RemoveDisk {
                disk: of("m1-disk"),
            }),
        ),
    ));
    assert_eq!(used(&state, "a"), Used::default());
    assert!(kept(&state, "a").unwrap().owns.is_empty());
    assert!(state.table::<Machines>().get(&of("theirs")).is_some());
}

#[test]
fn a_machine_starts_only_from_a_named_point_over_its_own_disks_and_named_networks() {
    let mut state = cluster();
    done(apply_to(&mut state, with("a", copy("d", "template-disk"))));
    let ask = |change: &dyn Fn(&mut proto::CreateMachine)| {
        let mut asked = create("m", "d");
        change(&mut asked);
        refused(apply_to(
            &mut state.clone(),
            with("a", Change::CreateMachine(asked)),
        ))
    };
    let from = |point: &str, disk: &str| {
        Some(model::Start {
            from: Some(model::start::From::Point(model::FromPoint {
                point: String::from(point),
                disk: String::from(disk),
            })),
        })
    };
    let net = |net: proto::NewNet| {
        vec![proto::NewDevice {
            kind: Some(proto::new_device::Kind::Net(net)),
        }]
    };
    assert_eq!(ask(&|asked| asked.start = from("other", "d")), NO_POINT);
    assert_eq!(
        ask(&|asked| asked.start = from("template", "their-disk")),
        NO_DISK
    );
    assert_eq!(
        ask(&|asked| asked.start = from("template", "template-disk")),
        NO_DISK
    );
    assert_eq!(
        ask(&|asked| {
            asked.start = Some(model::Start {
                from: Some(model::start::From::Oci(Box::new(model::FromOci {
                    disk: String::from("d"),
                    ..Default::default()
                }))),
            });
        }),
        NOT_FOR
    );
    assert_eq!(ask(&|asked| asked.on = String::from("w1")), NOT_FOR);
    assert_eq!(
        ask(&|asked| asked.devices = vec![proto::NewDevice {
            kind: Some(proto::new_device::Kind::Block(model::BlockDevice {
                name: String::from("data"),
                disk: String::from("their-disk"),
                mount_at: None,
            })),
        }]),
        NO_DISK
    );
    assert_eq!(
        ask(&|asked| asked.devices = net(proto::NewNet {
            network: String::from("net-b"),
            ..Default::default()
        })),
        NO_NETWORK
    );
    assert_eq!(
        ask(&|asked| asked.devices = net(proto::NewNet {
            network: String::from("net-a"),
            egress: Some(model::Egress {
                egress: Some(model::egress::Egress::Everything(true)),
            }),
            ..Default::default()
        })),
        NOT_FOR
    );
    assert_eq!(
        ask(&|asked| asked.devices = net(proto::NewNet {
            network: String::from("net-a"),
            names: vec![String::from("db")],
            ..Default::default()
        })),
        NOT_FOR
    );
    done(apply_to(
        &mut state,
        with("a", Change::CreateMachine(create("m", "d"))),
    ));
}

#[test]
fn each_limit_holds_and_what_it_refuses_leaves_nothing() {
    use proto::over_key_limit::What;
    for (what, tight) in [
        (
            What::Machines,
            proto::KeyLimits {
                machines: 1,
                ..key_limits()
            },
        ),
        (
            What::Cpus,
            proto::KeyLimits {
                cpus: 3,
                ..key_limits()
            },
        ),
        (
            What::Memory,
            proto::KeyLimits {
                memory: 3 * GIB,
                ..key_limits()
            },
        ),
        (
            What::Storage,
            proto::KeyLimits {
                storage: 19 * GIB,
                ..key_limits()
            },
        ),
    ] {
        let mut state = cluster();
        done(apply_to(&mut state, plain(new_key("tight", Some(tight)))));
        done(fork(&mut state, "tight", "m1"));
        let second = match what {
            What::Storage => copy("m2-disk", "template-disk"),
            _ => {
                done(apply_to(
                    &mut state,
                    with("tight", copy("m2-disk", "template-disk")),
                ));
                Change::CreateMachine(create("m2", "m2-disk"))
            }
        };
        let before = state.clone();
        let Outcome::Refused(refusal) = apply_to(&mut state, with("tight", second)) else {
            panic!("{what:?} did not hold");
        };
        assert_eq!(refusal.detail_type, OVER);
        let told = proto::OverKeyLimit::decode(refusal.detail.as_slice()).unwrap();
        assert_eq!((told.key.as_str(), told.what()), ("tight", what));
        assert!(told.asked > told.most);
        assert!(state == before, "{what:?} left something");
        assert!(state.table::<Disks>().get(&of("m2-disk")).is_some() || what == What::Storage);
    }
}

#[test]
fn a_key_under_a_key_is_narrower_counts_for_both_and_goes_with_it() {
    let mut state = cluster();
    let child = |limits: proto::KeyLimits| new_key("child", Some(limits));
    for (wider, told) in [
        (
            proto::KeyLimits {
                machines: 4,
                ..key_limits()
            },
            NOT_FOR,
        ),
        (
            proto::KeyLimits {
                storage: 101 * GIB,
                ..key_limits()
            },
            NOT_FOR,
        ),
        (
            proto::KeyLimits {
                points: vec![String::from("other")],
                ..key_limits()
            },
            NO_POINT,
        ),
        (
            proto::KeyLimits {
                networks: vec![String::from("net-b")],
                ..key_limits()
            },
            NO_NETWORK,
        ),
    ] {
        assert_eq!(refused(apply_to(&mut state, with("a", child(wider)))), told);
    }
    assert_eq!(
        refused(apply_to(&mut state, with("a", new_key("child", None)))),
        NOT_FOR
    );
    done(apply_to(&mut state, with("a", child(key_limits()))));
    done(apply_to(
        &mut state,
        with("child", new_key("grandchild", Some(key_limits()))),
    ));
    assert_eq!(room(&state, "grandchild"), Some(3));
    done(fork(&mut state, "a", "m1"));
    assert_eq!(room(&state, "grandchild"), Some(2));
    assert_eq!(room(&state, "nobody's"), None);
    done(fork(&mut state, "child", "m2"));
    done(fork(&mut state, "grandchild", "m3"));
    assert_eq!(used(&state, "a").machines, 3);
    assert_eq!(used(&state, "child").machines, 2);
    assert_eq!(room(&state, "grandchild"), Some(0), "as the first key has");
    assert_eq!(
        refused(fork(&mut state, "grandchild", "m4")),
        OVER,
        "the first key's limit holds for the last"
    );
    let reached = |state: &State, key: &str, id: &str| reach(state, key).unwrap().owns(id);
    assert!(reached(&state, "a", "m3"));
    assert!(reached(&state, "child", "m3"));
    assert!(!reached(&state, "child", "m1"));
    assert!(!reached(&state, "grandchild", "m2"));
    assert!(!reached(&state, "b", "m3"));
    assert_eq!(
        refused(apply_to(
            &mut state,
            with(
                "grandchild",
                Change::RevokeKey(proto::RevokeKey {
                    key: of("child"),
                    of: of("ann"),
                }),
            ),
        )),
        NO_KEY
    );
    done(apply_to(
        &mut state,
        with(
            "a",
            Change::RevokeKey(proto::RevokeKey {
                key: of("child"),
                of: of("ann"),
            }),
        ),
    ));
    assert_eq!(refused(fork(&mut state, "grandchild", "m5")), NO_KEY);
    assert_eq!(refused(fork(&mut state, "child", "m5")), NO_KEY);
    assert!(reached(&state, "a", "m3"), "what it had is its parent's");
    assert_eq!(used(&state, "a").machines, 3, "and counts for it still");
    let owns = |state: &State, id: &str| owner(state, id).map(|key| key.id.clone());
    assert_eq!(owns(&state, "m1"), Some(of("a")));
    assert_eq!(owns(&state, "m3"), None, "nobody acts for it");
    done(apply_to(
        &mut state,
        plain(Change::RevokeKey(proto::RevokeKey {
            key: of("a"),
            of: of("ann"),
        })),
    ));
    assert_eq!(refused(fork(&mut state, "a", "m6")), NO_KEY);
    assert!(state.table::<Machines>().get(&of("m3")).is_some());
}

#[test]
fn a_key_past_its_end_changes_nothing_and_makes_none_that_lasts_longer() {
    let mut state = cluster();
    let Change::CreateKey(mut short) = new_key("short", Some(key_limits())) else {
        unreachable!()
    };
    short.expires = Some(at(100));
    done(apply_to(&mut state, plain(Change::CreateKey(short))));
    let ask = |seconds| with_at("short", seconds, copy("d", "template-disk"));
    done(apply_to(&mut state.clone(), ask(99)));
    assert_eq!(refused(apply_to(&mut state, ask(100))), NO_KEY);
    for (expires, told) in [(None, false), (Some(at(101)), false), (Some(at(100)), true)] {
        let Change::CreateKey(mut under) = new_key("under", Some(key_limits())) else {
            unreachable!()
        };
        under.made = Some(at(50));
        under.expires = expires;
        let outcome = apply_to(
            &mut state.clone(),
            with_at("short", 50, Change::CreateKey(under)),
        );
        assert_eq!(matches!(outcome, Outcome::Done(_)), told, "{expires:?}");
    }
}

#[test]
fn a_key_without_limits_makes_none_that_outlasts_it() {
    let mut state = cluster();
    let Change::CreateKey(mut whole) = new_key("whole", None) else {
        unreachable!()
    };
    whole.expires = Some(at(100));
    done(apply_to(&mut state, plain(Change::CreateKey(whole))));
    for (made, expires, wanted) in [
        (50, None, Some(NOT_FOR)),
        (50, Some(at(101)), Some(NOT_FOR)),
        (50, Some(at(100)), None),
        (100, Some(at(100)), Some(NO_KEY)),
    ] {
        let Change::CreateKey(mut under) = new_key("under", Some(key_limits())) else {
            unreachable!()
        };
        under.parent = Some(of("whole"));
        under.made = Some(at(made));
        under.expires = expires;
        let outcome = apply_to(&mut state.clone(), plain(Change::CreateKey(under)));
        match wanted {
            None => drop(done(outcome)),
            Some(wanted) => assert_eq!(refused(outcome), wanted, "{made} {expires:?}"),
        }
    }
}

/// A disk filled, copied and the copy removed again keeps what it held under
/// it each time: the pool's room it takes is counted, and not the size it
/// says alone.
#[test]
fn what_lies_under_a_disk_counts_for_storage() {
    let mut state = cluster();
    done(apply_to(&mut state, with("a", copy("d", "template-disk"))));
    ready(&mut state, "d");
    let _ = state.update::<crate::state::Volumes, _>(&of("d"), |volume| {
        volume.open = Some(of("w1"));
    });
    let before = used(&state, "a").storage;
    let mut rounds = 0;
    loop {
        let live = super::super::volume(&state, "d")
            .and_then(|volume| volume.chain.last())
            .map(|top| top.layer.clone())
            .unwrap();
        let places: Vec<proto::Segment> = (0..10 * GIB / super::super::SEGMENT)
            .map(|place| proto::Segment {
                on: of("pool"),
                at: (rounds * 1000 + place) * super::super::SEGMENT,
                r#use: None,
            })
            .collect();
        done(apply_to(
            &mut state,
            plain(Change::Reported(proto::Reported {
                by: of("w1"),
                reported: Some(proto::reported::Reported::Granted(
                    proto::reported::Granted {
                        granted: places.first().cloned(),
                        also: places[1..].to_vec(),
                        to: Some(super::super::disk_layer(&live)),
                        by: of("w1"),
                        runs: Vec::new(),
                    },
                )),
                incarnation: 1,
                sequence: rounds + 1,
                ..Default::default()
            })),
        ));
        let new = format!("copy-{rounds}");
        match apply_to(&mut state, with("a", copy(&new, "d"))) {
            Outcome::Refused(refusal) => {
                assert_eq!(refusal.detail_type, OVER);
                break;
            }
            Outcome::Done(_) => rounds += 1,
        }
        done(apply_to(
            &mut state,
            with("a", Change::RemoveDisk(proto::RemoveDisk { disk: new })),
        ));
        assert_eq!(used(&state, "a").storage, before + rounds * 10 * GIB);
    }
    assert_eq!(rounds, 8, "ten times the disk's size is all the key may have");
}

#[test]
fn a_key_has_no_more_keys_under_it_than_there_may_be() {
    let mut state = cluster();
    let mut made = 0;
    while let Outcome::Done(_) = apply_to(
        &mut state,
        with("a", new_key(&format!("child-{made}"), Some(key_limits()))),
    ) {
        made += 1;
    }
    assert_eq!(made, MOST_KEYS_UNDER);
    assert_eq!(under(&state, "a").len(), MOST_KEYS_UNDER);
    // A key without limits is held to no number of them, nor are those made
    // with it for what the others made.
    done(apply_to(&mut state, plain(new_key("whole", None))));
    for id in 0..=MOST_KEYS_UNDER {
        let Change::CreateKey(mut one) = new_key(&format!("one-{id}"), Some(key_limits())) else {
            unreachable!()
        };
        one.parent = Some(of("whole"));
        done(apply_to(&mut state, plain(Change::CreateKey(one))));
    }
    done(apply_to(
        &mut state,
        with("one-0", new_key("under-one", Some(key_limits()))),
    ));
}

#[test]
fn how_much_others_have_under_a_key_is_not_told_to_one_under_it() {
    let mut state = cluster();
    done(apply_to(
        &mut state,
        with("a", new_key("child", Some(key_limits()))),
    ));
    for machine in ["m1", "m2", "m3"] {
        done(fork(&mut state, "a", machine));
    }
    let Outcome::Refused(refusal) = fork(&mut state, "child", "m4") else {
        panic!("past the first key's limit");
    };
    assert_eq!(refusal.detail_type, OVER);
    let told = proto::OverKeyLimit::decode(refusal.detail.as_slice()).unwrap();
    assert_eq!((told.key.as_str(), told.most, told.asked), ("child", 0, 0));
}

#[test]
fn below_the_fourteenth_rules_there_are_no_limits_to_have() {
    let mut state = cluster_at(crate::rules::THIRTEENTH);
    assert_eq!(
        refused(apply_to(
            &mut state,
            plain(new_key("a", Some(key_limits())))
        )),
        "virtax.cluster.Malformed"
    );
    done(apply_to(&mut state, plain(new_key("a", None))));
    assert_eq!(
        refused(apply_to(&mut state, with("a", copy("d", "template-disk")))),
        "virtax.cluster.Malformed"
    );
    let mut state = cluster();
    done(apply_to(&mut state, plain(new_key("whole", None))));
    assert_eq!(
        refused(apply_to(
            &mut state,
            with("whole", copy("d", "template-disk"))
        )),
        "virtax.cluster.Malformed",
        "a key without limits is not wrapped"
    );
}

/// A small generator of its own, so that a run is told by its seed.
struct Dice(u64);

impl Dice {
    fn below(&mut self, most: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % most as u64).unwrap()
    }

    fn of<'a>(&mut self, among: &'a [String]) -> &'a String {
        &among[self.below(among.len())]
    }
}

/// Several keys, one under another, ask at random for things of their own
/// and of others, and are made and revoked meanwhile: no limit is ever
/// passed, nothing a key does not reach ever changes by it, and what is
/// owned is owned by one key alone.
#[test]
fn over_long_random_runs_no_key_passes_a_limit_or_touches_what_it_does_not_reach() {
    let (mut changed, mut refusals) = (0, 0);
    for seed in 1..=60_u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut state = cluster();
        let mut keys = vec![of("a"), of("b")];
        let mut ids: Vec<String> = ["theirs", "their-disk", "template", "template-disk"]
            .map(of)
            .to_vec();
        for step in 0..150 {
            let key = dice.of(&keys).clone();
            let id = dice.of(&ids).clone();
            let new = format!("s{step}");
            let change = match dice.below(12) {
                0..=2 => copy(&new, &id),
                3..=5 => {
                    let mut asked = create(&new, &id);
                    if dice.below(6) == 0 {
                        asked.start = Some(model::Start {
                            from: Some(model::start::From::Point(model::FromPoint {
                                point: dice.of(&ids).clone(),
                                disk: id.clone(),
                            })),
                        });
                    }
                    Change::CreateMachine(asked)
                }
                6 => {
                    let mut limits = key_limits();
                    limits.machines = u32::try_from(dice.below(5)).unwrap();
                    new_key(&new, Some(limits))
                }
                7 => Change::RevokeKey(proto::RevokeKey {
                    key: dice.of(&keys).clone(),
                    of: of("ann"),
                }),
                _ => {
                    let mut all = on(&id);
                    all.swap_remove(dice.below(all.len())).0
                }
            };
            let makes_key = matches!(change, Change::CreateKey(_));
            // What another took away is let go of at a key's next change.
            let mut lets_go = false;
            let reached = reach(&state, &key).unwrap_or_default();
            let before = state.clone();
            match apply_to(&mut state, with(&key, change)) {
                Outcome::Refused(_) => {
                    refusals += 1;
                    assert!(state == before, "seed {seed}, step {step}");
                }
                Outcome::Done(_) => {
                    changed += 1;
                    lets_go = !makes_key;
                    match makes_key {
                        true => keys.push(new.clone()),
                        false => ids.push(new.clone()),
                    }
                }
            }
            ready(&mut state, &new);
            for id in ids.iter().filter(|id| !reached.owns(id) && **id != new) {
                assert!(
                    before.table::<Machines>().get(id) == state.table::<Machines>().get(id)
                        && before.table::<Points>().get(id) == state.table::<Points>().get(id),
                    "seed {seed}, step {step}: {key} changed {id}"
                );
                assert_eq!(
                    before.table::<Disks>().get(id),
                    state.table::<Disks>().get(id),
                    "seed {seed}, step {step}: {key} changed {id}"
                );
            }
            let mut owned = BTreeSet::new();
            for one in &keys {
                assert_eq!(over(&state, one), None, "seed {seed}, step {step}");
                for id in kept(&state, one).iter().flat_map(|kept| kept.owns.iter().chain(&kept.left)) {
                    assert!(
                        there(&state, id) || !(lets_go && *one == key),
                        "seed {seed}, step {step}: {id} is gone"
                    );
                    assert!(owned.insert(id.clone()), "{id} is owned twice");
                }
            }
            if dice.below(8) == 0 {
                let _ = state.update::<Machines, _>(&id, |machine| {
                    machine.phase = machine.wanted;
                });
            }
        }
    }
    assert!(changed > 1000, "only {changed} changes were done");
    assert!(refusals > 1000, "only {refusals} were refused");
}
