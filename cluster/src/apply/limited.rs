//! From the fourteenth rules: an API key with limits, and what is judged by
//! them. A key with limits sees and changes only the machines, disks and
//! points made with it or with a key made with it (its family), makes
//! machines only from the points it was given or captured, and never has more
//! than its limits say.
//!
//! It is judged here, as the change is applied, and not where it is asked:
//! two changes asked of two control nodes at once are applied one after the
//! other on every node, so they cannot pass a limit together, and one agreed
//! after the key was revoked is refused whichever node took it in.
//!
//! What is not named here is refused: a change of a kind that is added to
//! the cluster later is not for limited keys until it is let in by name.

use std::collections::{BTreeSet, HashSet};

use virtax_machine::proto as model;

use super::{
    Answer, Applied, Change, Refusal, malformed, no_such_disk, no_such_machine, no_such_point,
};
use crate::proto;
use crate::proto::chain_layer::Is;
use crate::state::{BySegment, Disks, KeyByParent, Keys, Machines, Points, Pools, State};

/// How many keys may be made, one with another, under one limited key.
pub const MOST_KEYS_UNDER: usize = 256;

fn not_for(key: &str, what: &str) -> Refusal {
    proto::NotForThisKey {
        key: key.to_owned(),
        what: what.to_owned(),
    }
    .into()
}

fn kept<'a>(state: &'a State, key: &str) -> Option<&'a proto::KeptKey> {
    state.table::<Keys>().get(&key.to_owned())
}

fn of_kept(kept: &proto::KeptKey) -> Option<&proto::ApiKey> {
    kept.key.as_ref()
}

/// The limits `key` is held to, or none when there is no such key or it has
/// none.
pub fn limits<'a>(state: &'a State, key: &str) -> Option<&'a proto::KeyLimits> {
    of_kept(kept(state, key)?)?.limits.as_ref()
}

/// The keys made with `key`, and with those, one after another, `key` left
/// out.
pub fn under(state: &State, key: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut next = vec![key.to_owned()];
    while let Some(parent) = next.pop() {
        for id in state
            .table::<Keys>()
            .on::<KeyByParent>(&parent)
            .filter_map(of_kept)
            .map(|key| key.id.clone())
        {
            // A key is made after its parent and never given another, so
            // the family is a tree; this only keeps a state that says
            // otherwise from holding a node here for good.
            if id != key && !found.contains(&id) {
                next.push(id.clone());
                found.push(id);
            }
        }
    }
    found
}

/// `key` and the keys it was made with, one after another, itself first.
fn line(state: &State, key: &str) -> Vec<String> {
    let mut line = vec![key.to_owned()];
    while let Some(parent) = line
        .last()
        .and_then(|last| kept(state, last))
        .and_then(of_kept)
        .and_then(|key| key.parent.clone())
        .filter(|parent| !line.contains(parent))
    {
        line.push(parent);
    }
    line
}

/// The limited key the machine, disk or point `id` was made with, if it was
/// made with one that is still there. What was left to a key by one under it
/// that was revoked has no such key any more: a machine whose key is revoked
/// is not to go on with the one above it.
pub fn owner<'a>(state: &'a State, id: &str) -> Option<&'a proto::ApiKey> {
    state
        .table::<Keys>()
        .in_order()
        .find(|kept| kept.owns.iter().any(|own| own == id))
        .and_then(of_kept)
        .filter(|key| key.limits.is_some())
}

/// What a limited key may see and change: the ids made with it and with the
/// keys under it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reach {
    owns: BTreeSet<String>,
    points: BTreeSet<String>,
    networks: BTreeSet<String>,
    /// The disks of the points it may start from: it copies them, and
    /// does nothing else with them.
    sources: BTreeSet<String>,
}

impl Reach {
    /// Whether the machine, disk or point `id` was made with the key.
    pub fn owns(&self, id: &str) -> bool {
        self.owns.contains(id)
    }

    /// Whether a machine may be started from the point `id`.
    pub fn starts_from(&self, id: &str) -> bool {
        self.points.contains(id) || self.owns(id)
    }

    /// Whether the disk `id` may be copied.
    pub fn copies(&self, id: &str) -> bool {
        self.sources.contains(id) || self.owns(id)
    }

    /// Whether a machine may have a net on the network `id`.
    pub fn joins(&self, id: &str) -> bool {
        self.networks.contains(id)
    }
}

/// What `key` reaches, or none when there is no such key or it has no
/// limits.
pub fn reach(state: &State, key: &str) -> Option<Reach> {
    let limits = limits(state, key)?;
    let owns = std::iter::once(key.to_owned())
        .chain(under(state, key))
        .filter_map(|key| kept(state, &key))
        .flat_map(|kept| kept.owns.iter().chain(&kept.left).cloned())
        .collect();
    let sources = limits
        .points
        .iter()
        .filter_map(|point| state.table::<Points>().get(point))
        .flat_map(|point| point.disks.iter().map(|disk| disk.disk.clone()))
        .collect();
    Some(Reach {
        owns,
        points: limits.points.iter().cloned().collect(),
        networks: limits.networks.iter().cloned().collect(),
        sources,
    })
}

/// What the things of `key` and of the keys under it come to, counted as its
/// limits are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Used {
    pub machines: u64,
    pub cpus: u64,
    pub memory: u64,
    pub storage: u64,
}

fn most_of(shape: &model::Shape) -> (u64, u64) {
    let most = shape.most.unwrap_or_default();
    (
        u64::from(shape.cpus.max(most.cpus)),
        shape.memory.max(most.memory),
    )
}

/// What the pool holds of the frozen layers under the disks in `owns`, but
/// for those the disks in `sources` have too. A disk's size says how much its
/// live layer can come to and nothing of these: every copy of a disk leaves
/// one under it, also once the copy is gone.
fn under_disks(state: &State, owns: &BTreeSet<String>, sources: &BTreeSet<String>) -> u64 {
    let frozen = |disks: &BTreeSet<String>| -> HashSet<proto::StoredLayerName> {
        disks
            .iter()
            .filter_map(|disk| super::volume(state, disk))
            .flat_map(|volume| &volume.chain)
            .filter(|layer| layer.is() == Is::Frozen)
            .map(|layer| super::disk_layer(&layer.layer))
            .collect()
    };
    let given = frozen(sources);
    let mut own = frozen(owns);
    own.retain(|layer| !given.contains(layer));
    let segments: u64 = super::places_of(state, &own)
        .into_values()
        .map(u64::from)
        .sum();
    let segment = state
        .table::<Pools>()
        .highest::<BySegment>()
        .copied()
        .unwrap_or(super::SEGMENT);
    segments.saturating_mul(segment)
}

pub fn used(state: &State, key: &str) -> Used {
    let mut used = Used::default();
    let reach = reach(state, key).unwrap_or_default();
    used.storage = under_disks(state, &reach.owns, &reach.sources);
    for id in reach.owns {
        if let Some(machine) = state.table::<Machines>().get(&id) {
            let (cpus, memory) = machine.shape.as_ref().map(most_of).unwrap_or_default();
            used.machines = used.machines.saturating_add(1);
            used.cpus = used.cpus.saturating_add(cpus);
            used.memory = used.memory.saturating_add(memory);
        } else if let Some(disk) = state.table::<Disks>().get(&id) {
            used.storage = used.storage.saturating_add(disk.size);
        } else if let Some(point) = state.table::<Points>().get(&id) {
            let memory = point.shape.as_ref().map_or(0, |shape| shape.memory);
            used.storage = used.storage.saturating_add(memory);
        }
    }
    used
}

/// How many machines more `key` may make now, by its own limit and by those
/// of the keys it was made with; none for a key without limits.
pub fn room(state: &State, key: &str) -> Option<u32> {
    line(state, key)
        .iter()
        .filter_map(|key| {
            let most = u64::from(limits(state, key)?.machines);
            let left = most.saturating_sub(used(state, key).machines);
            u32::try_from(left).ok()
        })
        .min()
}

/// The first limit of `key`, or of a key it was made with, that what there
/// is now is past.
fn over(state: &State, key: &str) -> Option<proto::OverKeyLimit> {
    use proto::over_key_limit::What;
    line(state, key).into_iter().find_map(|key| {
        let limits = limits(state, &key)?;
        let used = used(state, &key);
        [
            (What::Machines, u64::from(limits.machines), used.machines),
            (What::Cpus, u64::from(limits.cpus), used.cpus),
            (What::Memory, limits.memory, used.memory),
            (What::Storage, limits.storage, used.storage),
        ]
        .into_iter()
        .find(|(_, most, asked)| asked > most)
        .map(|(what, most, asked)| proto::OverKeyLimit {
            key,
            what: what as i32,
            most,
            asked,
        })
    })
}

/// Whether `change` can take more of what a limit counts, so that the limits
/// are looked at after it.
const fn takes_more(change: &Change) -> bool {
    matches!(
        change,
        Change::CreateMachine(_)
            | Change::CopyDisk(_)
            | Change::CaptureMachine(_)
            | Change::ResizeMachine(_)
    )
}

/// The ids of what `change` makes.
fn made(change: &Change) -> Vec<String> {
    match change {
        Change::CreateMachine(change) => vec![change.id.clone()],
        Change::CopyDisk(change) => vec![change.id.clone()],
        Change::CaptureMachine(change) => std::iter::once(change.point.clone())
            .chain(change.disks.iter().map(|disk| disk.disk.clone()))
            .collect(),
        _ => Vec::new(),
    }
}

/// Refuses `change` unless it is of a kind a limited key may ask for and
/// touches only what `key` reaches. What it does not reach is refused as if
/// it were not there, so that nobody learns with a limited key which ids
/// there are.
fn allowed(state: &State, key: &str, reach: &Reach, change: &Change) -> Result<(), Refusal> {
    let machine = |id: &str| match reach.owns(id) {
        true => Ok(()),
        false => Err(no_such_machine(id)),
    };
    let disk = |id: &str| match reach.owns(id) {
        true => Ok(()),
        false => Err(no_such_disk(id)),
    };
    let point = |id: &str| match reach.owns(id) {
        true => Ok(()),
        false => Err(no_such_point(id)),
    };
    let anywhere = |on: &str| match on.is_empty() {
        true => Ok(()),
        false => Err(not_for(key, "choose the worker a machine is on")),
    };
    match change {
        Change::CreateMachine(change) => {
            anywhere(&change.on)?;
            let Some(model::start::From::Point(from)) =
                change.start.as_ref().and_then(|start| start.from.as_ref())
            else {
                return Err(not_for(key, "start a machine from anything but a point"));
            };
            if !reach.starts_from(&from.point) {
                return Err(no_such_point(&from.point));
            }
            disk(&from.disk)?;
            for device in &change.devices {
                match &device.kind {
                    Some(proto::new_device::Kind::Block(block)) => disk(&block.disk)?,
                    Some(proto::new_device::Kind::Net(net)) => {
                        if !reach.joins(&net.network) {
                            return Err(super::no_such_network(&net.network));
                        }
                        if !net.address.is_empty() {
                            return Err(not_for(key, "choose a net's address"));
                        }
                        if net.egress.is_some() {
                            return Err(not_for(key, "say what a net lets out"));
                        }
                        if !net.names.is_empty() {
                            return Err(not_for(key, "give a net names"));
                        }
                    }
                    None => return Err(malformed("the device's kind")),
                }
            }
            Ok(())
        }
        Change::PlugDevice(change) => {
            machine(&change.machine)?;
            match change.device.as_ref().and_then(|device| device.kind.as_ref()) {
                Some(proto::new_device::Kind::Block(block)) => disk(&block.disk),
                _ => Err(not_for(key, "plug a net")),
            }
        }
        Change::WakeMachine(change) => {
            machine(&change.machine)?;
            anywhere(&change.on)
        }
        Change::StartMachine(change) => {
            machine(&change.machine)?;
            anywhere(&change.on)
        }
        Change::UpdateMachine(change) => machine(&change.machine),
        Change::RemoveMachine(change) => machine(&change.machine),
        Change::StopMachine(change) => machine(&change.machine),
        Change::PauseMachine(change) => machine(&change.machine),
        Change::ResumeMachine(change) => machine(&change.machine),
        Change::HibernateMachine(change) => machine(&change.machine),
        Change::CaptureMachine(change) => machine(&change.machine),
        Change::ResizeMachine(change) => machine(&change.machine),
        Change::UnplugDevice(change) => machine(&change.machine),
        Change::CopyDisk(change) => match reach.copies(&change.disk) {
            true => Ok(()),
            false => Err(no_such_disk(&change.disk)),
        },
        Change::UpdateDisk(change) => disk(&change.disk),
        Change::RemoveDisk(change) => disk(&change.disk),
        Change::UpdatePoint(change) => point(&change.point),
        Change::RemovePoint(change) => point(&change.point),
        Change::CreateKey(change) => narrower(state, key, reach, change),
        Change::RevokeKey(change) => match under(state, key).contains(&change.key) {
            true => Ok(()),
            false => Err(proto::NoSuchKey {
                key: change.key.clone(),
            }
            .into()),
        },
        _ => Err(not_for(key, "do this")),
    }
}

/// Refuses a key asked for with the key `parent` that would outlast it, or
/// that is asked for past its end: with limits or without.
pub(super) fn outlasts(
    parent: &proto::KeptKey,
    made: Option<&prost_types::Timestamp>,
    expires: Option<&prost_types::Timestamp>,
) -> Result<(), Refusal> {
    let Some(parent) = of_kept(parent) else {
        return Err(malformed("the key a key is made with"));
    };
    let Some(ends) = &parent.expires else {
        return Ok(());
    };
    if made.is_none_or(|made| !after(Some(ends), made)) {
        return Err(no_such_key(&parent.id));
    }
    match after(expires, ends) {
        true => Err(not_for(
            &parent.id,
            "make a key that lasts longer than itself",
        )),
        false => Ok(()),
    }
}

/// Whether `one`, or never, is later than `other`.
fn after(one: Option<&prost_types::Timestamp>, other: &prost_types::Timestamp) -> bool {
    one.is_none_or(|one| (one.seconds, one.nanos) > (other.seconds, other.nanos))
}

/// Refuses a key asked for with `key` that would be held to less than `key`
/// is.
fn narrower(
    state: &State,
    key: &str,
    reach: &Reach,
    change: &proto::CreateKey,
) -> Result<(), Refusal> {
    let Some(parent) = kept(state, key).and_then(of_kept) else {
        return Err(no_such_key(key));
    };
    let (Some(own), Some(asked)) = (&parent.limits, &change.limits) else {
        return Err(not_for(key, "make a key without limits"));
    };
    if change.of != parent.of {
        return Err(not_for(key, "make a key for another person"));
    }
    if let Some(point) = asked.points.iter().find(|point| !reach.starts_from(point)) {
        return Err(no_such_point(point));
    }
    if let Some(network) = asked.networks.iter().find(|network| !reach.joins(network)) {
        return Err(super::no_such_network(network));
    }
    let more = asked.machines > own.machines
        || asked.cpus > own.cpus
        || asked.memory > own.memory
        || asked.storage > own.storage;
    if more {
        return Err(not_for(key, "make a key with higher limits than its own"));
    }
    let crowded = line(state, key)
        .iter()
        .filter(|key| limits(state, key).is_some())
        .any(|key| under(state, key).len() >= MOST_KEYS_UNDER);
    if crowded {
        return Err(not_for(key, "have more keys under it"));
    }
    Ok(())
}

fn no_such_key(key: &str) -> Refusal {
    proto::NoSuchKey {
        key: key.to_owned(),
    }
    .into()
}

fn there(state: &State, id: &String) -> bool {
    state.table::<Machines>().get(id).is_some()
        || state.table::<Disks>().get(id).is_some()
        || state.table::<Points>().get(id).is_some()
}

/// `key` has `made` and what was `left` to it too, and no longer what is not
/// there any more: whoever removed it.
fn now_has(state: &mut State, key: &String, made: Vec<String>, left: Vec<String>) {
    let Some(had) = kept(state, key) else {
        return;
    };
    let with = |had: &[String], more: Vec<String>| -> Vec<String> {
        let all: BTreeSet<String> = had
            .iter()
            .cloned()
            .chain(more)
            .filter(|id| there(state, id))
            .collect();
        all.into_iter().collect()
    };
    let (owns, left) = (with(&had.owns, made), with(&had.left, left));
    if owns != had.owns || left != had.left {
        state.update::<Keys, _>(key, |kept| {
            kept.owns = owns;
            kept.left = left;
        });
    }
}

/// Applies a change asked for with a limited key.
pub(super) fn by_key(state: &mut State, by: proto::ByKey) -> Applied {
    let Some(change) = by.change.and_then(|change| change.change) else {
        return Err(malformed("the change asked for with the key"));
    };
    let Some(at) = by.at else {
        return Err(malformed("when the key was used"));
    };
    let key = by.key;
    // Keys are revoked with the key they were made with, but each ends by
    // itself: a key made with one that has ended has ended too, as it never
    // lasts longer.
    let ended = kept(state, &key)
        .and_then(of_kept)
        .is_none_or(|key| !after(key.expires.as_ref(), &at));
    if ended {
        return Err(no_such_key(&key));
    }
    let Some(reach) = reach(state, &key) else {
        return Err(malformed("a key with limits"));
    };
    allowed(state, &key, &reach, &change)?;
    let made = made(&change);
    let before = takes_more(&change).then(|| state.copy_noting());
    let parent = matches!(change, Change::CreateKey(_));
    let answer = match change {
        Change::CreateKey(mut change) => {
            change.parent = Some(key.clone());
            super::applied(state, Change::CreateKey(change))
        }
        change => super::applied(state, change),
    }?;
    if parent {
        return Ok(answer);
    }
    now_has(state, &key, made, Vec::new());
    if let Some(before) = before
        && let Some(mut over) = over(state, &key)
    {
        *state = before;
        // How much others have under the key this one was made with is not
        // for this one to know.
        if over.key != key {
            over = proto::OverKeyLimit {
                key,
                what: over.what,
                ..Default::default()
            };
        }
        return Err(over.into());
    }
    Ok(answer)
}

/// Revokes `key` and every key made under it, and leaves what they had to the
/// key it was made with, if any: a person's own keys and sessions still
/// reach it all.
pub(super) fn revoked(state: &mut State, key: &String) -> Answer {
    let parent = kept(state, key)
        .and_then(of_kept)
        .and_then(|key| key.parent.clone());
    let mut owned = Vec::new();
    for id in under(state, key).into_iter().chain([key.clone()]) {
        if let Some(gone) = state.delete::<Keys>(&id) {
            owned.extend(gone.owns);
            owned.extend(gone.left);
        }
    }
    if let Some(parent) = parent
        && !owned.is_empty()
    {
        now_has(state, &parent, Vec::new(), owned);
    }
    Answer::of(&proto::Revoked {
        revoked: key.clone(),
    })
}

#[cfg(test)]
mod tests;
