//! What forkd does in the cluster, each in the name of the machine that asks
//! for it.
//!
//! Every copy is made with a key of its own, made with the key of the machine
//! it is a copy of: the tree of machines is the tree of keys. So all that a
//! copy and its copies ever have counts against every machine's key above
//! them, and revoking the one key of a copy stops it and all under it from
//! making anything more, in one change the whole cluster agrees on, however
//! fast they fork. What is there then can be counted, and removed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use tokio::task::JoinSet;
use tonic::{Code, Status};
use virtax_client::Services;
use virtax_cluster_proto::{ApiKey, Placed};
use virtax_control_api::{access, disk, machine, point};
use virtax_machine::proto as model;

/// Whose copy a machine is, or what was made for one: the machine's id.
pub const OF: &str = "fork.of";
/// The call of that machine that made it.
pub const CALL: &str = "fork.call";
/// Which of the call's copies it is, from 0.
pub const NTH: &str = "fork.nth";
/// The key it was made with.
pub const KEY: &str = "fork.key";
/// What it left for the machine it is a copy of.
pub const SAID: &str = "fork.said";
const BOOT: &str = "boot";

const LET_GO: Duration = Duration::from_secs(30);
const STARTED: Duration = Duration::from_secs(60);
const LOOKS: Duration = Duration::from_millis(20);

/// Asked for in one call: how many copies, and the most machines each may
/// come to with its own copies, itself among them; as many as the machine's
/// own key may, unless said.
#[derive(Debug, Clone, Copy)]
pub struct Wanted {
    pub copies: usize,
    pub each: Option<u32>,
}

pub fn label<'a>(machine: &'a Placed, name: &str) -> Option<&'a str> {
    machine.labels.get(name).map(String::as_str)
}

/// Whether `machine` ran and is over; one just made is stopped too, until it
/// first runs.
pub fn over(machine: &Placed) -> bool {
    machine.phase() == model::Phase::Stopped && machine.wanted() == model::Phase::Stopped
}

fn labelled<const N: usize>(labels: [(&str, &str); N]) -> HashMap<String, String> {
    labels
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .into()
}

fn described(labels: HashMap<String, String>) -> Option<model::Described> {
    Some(model::Described {
        labels: Some(model::Labels { labels }),
        ..Default::default()
    })
}

fn devices(machine: &Placed) -> impl Iterator<Item = &model::device::Kind> {
    machine
        .shape
        .iter()
        .flat_map(|shape| &shape.devices)
        .filter_map(|device| device.kind.as_ref())
}

/// The nets a copy is given: the same ones, on addresses of its own.
fn nets(machine: &Placed) -> Vec<model::Device> {
    devices(machine)
        .filter_map(|device| match device {
            model::device::Kind::Net(net) => Some(model::Device {
                kind: Some(model::device::Kind::Net(model::NetDevice {
                    name: net.name.clone(),
                    network: net.network.clone(),
                    ..Default::default()
                })),
            }),
            model::device::Kind::Block(_) => None,
        })
        .collect()
}

fn disks(machine: &Placed) -> impl Iterator<Item = String> {
    devices(machine).filter_map(|device| match device {
        model::device::Kind::Block(block) => Some(block.disk.clone()),
        model::device::Kind::Net(_) => None,
    })
}

/// `machine` and all that was made from it among `all`, the furthest from it
/// first.
fn family<'a>(all: &'a [Placed], machine: &str) -> Vec<&'a Placed> {
    let mut of: HashMap<&str, Vec<&Placed>> = HashMap::new();
    for one in all {
        if let Some(original) = label(one, OF) {
            of.entry(original).or_default().push(one);
        }
    }
    let mut found: Vec<&Placed> = all.iter().filter(|one| one.id == machine).collect();
    let mut looked = 0;
    while let Some(next) = found.get(looked) {
        let copies = of.remove(next.id.as_str());
        found.extend(copies.into_iter().flatten());
        looked += 1;
    }
    found.reverse();
    found
}

/// Asks until it is done or was already: what a machine had is let go of a
/// moment after the machine.
async fn gone<F: Future<Output = Result<(), Status>>>(
    what: &str,
    remove: impl Fn() -> F,
) -> Result<(), Status> {
    let began = Instant::now();
    loop {
        match remove().await {
            Err(status) if status.code() != Code::NotFound => {
                if began.elapsed() > LET_GO {
                    eprintln!("{what} is left: {}", status.message());
                    return Err(status);
                }
                tokio::time::sleep(LOOKS).await;
            }
            _ => return Ok(()),
        }
    }
}

/// The API, asked in the name of one machine: with its key, or as it.
#[derive(Clone)]
pub struct Family(pub Services);

impl Family {
    async fn machines(&self, labels: HashMap<String, String>) -> Result<Vec<Placed>, Status> {
        let list = machine::ListRequest {
            matching: Some(model::Matching {
                labels,
                ..Default::default()
            }),
            ..Default::default()
        };
        Ok(self.0.machine.clone().list(list).await?.into_inner().machines)
    }

    pub async fn machine(&self, id: &str) -> Result<Placed, Status> {
        let get = machine::GetRequest {
            machine: id.to_owned(),
        };
        Ok(self.0.machine.clone().get(get).await?.into_inner())
    }

    /// The key it is asked with.
    async fn key(&self) -> Result<ApiKey, Status> {
        let me = self.0.access.clone().me(access::MeRequest {}).await?;
        let Some(access::me_answer::With::Key(key)) = me.into_inner().with else {
            return Err(Status::internal("a machine's key is a key"));
        };
        let get = access::GetKeyRequest { key };
        Ok(self.0.access.clone().get_key(get).await?.into_inner())
    }

    async fn revoked(&self, key: &str) -> Result<(), Status> {
        let revoke = access::RevokeKeyRequest {
            key: key.to_owned(),
        };
        match self.0.access.clone().revoke_key(revoke).await {
            Err(status) if status.code() != Code::NotFound => Err(status),
            _ => Ok(()),
        }
    }

    async fn disk_gone(&self, disk: &str) -> Result<(), Status> {
        gone(disk, || async {
            let remove = disk::RemoveRequest {
                disk: disk.to_owned(),
            };
            self.0.disk.clone().remove(remove).await.map(|_| ())
        })
        .await
    }

    async fn stopped(&self, machine: &str) -> Result<(), Status> {
        let stop = machine::StopRequest {
            machine: machine.to_owned(),
            force: Some(true),
            grace: None,
        };
        self.0.machine.clone().stop(stop).await.map(|_| ())
    }

    async fn machine_gone(&self, machine: &Placed) -> Result<(), Status> {
        gone(&machine.id, || async {
            // Not while it is being captured, or before it ran: so again,
            // until it is stopped. One that is over cannot be, and is removed.
            let _ = self.stopped(&machine.id).await;
            let remove = machine::RemoveRequest {
                machine: machine.id.clone(),
            };
            self.0.machine.clone().remove(remove).await.map(|_| ())
        })
        .await?;
        for disk in disks(machine) {
            self.disk_gone(&disk).await?;
        }
        Ok(())
    }

    /// Removes the point `point`, which copies of `of` were made from, and
    /// its disks.
    async fn point_gone(&self, of: &str, point: &model::Point) -> Result<(), Status> {
        for disk in &point.disks {
            // Once its point is gone this says what the disk was for.
            let update = disk::UpdateRequest {
                disk: disk.disk.clone(),
                described: described(labelled([(OF, of)])),
            };
            let _ = self.0.disk.clone().update(update).await;
        }
        gone(&point.id, || async {
            let remove = point::RemoveRequest {
                point: point.id.clone(),
            };
            self.0.point.clone().remove(remove).await.map(|_| ())
        })
        .await?;
        for disk in &point.disks {
            self.disk_gone(&disk.disk).await?;
        }
        Ok(())
    }

    /// Captures `of`, for its call `call`.
    async fn captured(&self, of: &Placed, call: &str) -> Result<model::Point, Status> {
        let capture = machine::CaptureRequest {
            machine: of.id.clone(),
            described: described(labelled([(OF, &of.id), (CALL, call)])),
        };
        let point = self.0.machine.clone().capture(capture).await?.into_inner();
        let ready = point::ReadyRequest {
            point: point.id.clone(),
        };
        match self.0.point.clone().ready(ready).await {
            Ok(ready) => Ok(ready.into_inner()),
            Err(status) => {
                self.point_gone(&of.id, &point).await?;
                Err(status)
            }
        }
    }

    /// A key for one copy, under `own`: held to the one point, and to as much
    /// as `own` is or less.
    async fn key_under(
        &self,
        own: &ApiKey,
        of: &str,
        point: &str,
        each: Option<u32>,
    ) -> Result<(String, Self), Status> {
        let mut limits = own.limits.clone().unwrap_or_default();
        limits.points = vec![point.to_owned()];
        if let Some(each) = each {
            limits.machines = limits.machines.min(each);
        }
        let create = access::CreateKeyRequest {
            expires: own.expires,
            described: described(labelled([(OF, of)])),
            limits: Some(limits),
        };
        let made = self.0.access.clone().create_key(create).await?.into_inner();
        let proof = made
            .secret
            .parse()
            .map_err(|_| Status::internal("a key's secret is a proof"))?;
        // The secret goes no further than here.
        Ok((made.key.unwrap_or_default().id, Self(self.0.with(proof))))
    }

    /// One copy of `of` from `point`, made with the key `key` that this asks
    /// with, on disks of its own.
    async fn started(
        &self,
        key: &str,
        of: &Placed,
        call: &str,
        nth: usize,
        point: &model::Point,
    ) -> Result<String, Status> {
        let mut devices = nets(of);
        let mut boot = String::new();
        for from in &point.disks {
            let copy = disk::CopyRequest {
                disk: from.disk.clone(),
                described: described(labelled([(OF, &of.id)])),
            };
            let disk = self.0.disk.clone().copy(copy).await?.into_inner().id;
            let ready = disk::ReadyRequest { disk: disk.clone() };
            self.0.disk.clone().ready(ready).await?;
            if from.name == BOOT {
                boot = disk;
            } else {
                devices.push(model::Device {
                    kind: Some(model::device::Kind::Block(model::BlockDevice {
                        name: from.name.clone(),
                        disk,
                        ..Default::default()
                    })),
                });
            }
        }
        let nth = nth.to_string();
        let create = machine::CreateRequest {
            start: Some(model::Start {
                from: Some(model::start::From::Point(model::FromPoint {
                    point: point.id.clone(),
                    disk: boot,
                })),
            }),
            devices,
            described: described(labelled([
                (OF, &of.id),
                (CALL, call),
                (NTH, &nth),
                (KEY, key),
            ])),
            ..Default::default()
        };
        Ok(self.0.machine.clone().create(create).await?.into_inner().id)
    }

    /// Waits until the copy `machine` first ran, or never will.
    async fn begun(&self, machine: &str) {
        let began = Instant::now();
        while began.elapsed() < STARTED {
            match self.machine(machine).await {
                Ok(found) if over(&found) || found.phase() != model::Phase::Stopped => return,
                Err(status) if status.code() == Code::NotFound => return,
                _ => tokio::time::sleep(LOOKS).await,
            }
        }
    }

    /// The copies `call` of `of` made, in order.
    pub async fn made(&self, of: &str, call: &str) -> Result<Vec<String>, Status> {
        let found = self.machines(labelled([(OF, of), (CALL, call)])).await?;
        let made: BTreeMap<usize, String> = found
            .into_iter()
            .filter_map(|machine| Some((label(&machine, NTH)?.parse().ok()?, machine.id)))
            .collect();
        Ok(made.into_values().collect())
    }

    /// Copies `of`: captures it once, and starts each copy from that. As many
    /// as its key lets in; an error when that is none.
    pub async fn fork(
        &self,
        of: &Placed,
        call: &str,
        wanted: Wanted,
    ) -> Result<Vec<String>, Status> {
        let began = Instant::now();
        let own = self.key().await?;
        let point = self.captured(of, call).await?;
        let taken = began.elapsed();
        let mut each = JoinSet::new();
        for nth in 0..wanted.copies {
            let (family, own, of, call, point) = (
                self.clone(),
                own.clone(),
                of.clone(),
                call.to_owned(),
                point.clone(),
            );
            each.spawn(async move {
                let (key, copy) = family
                    .key_under(&own, &of.id, &point.id, wanted.each)
                    .await?;
                match copy.started(&key, &of, &call, nth, &point).await {
                    Ok(machine) => Ok((nth, machine)),
                    Err(status) => {
                        family.revoked(&key).await?;
                        Err(status)
                    }
                }
            });
        }
        let mut made = BTreeMap::new();
        let mut why = None;
        while let Some(copy) = each.join_next().await {
            match copy {
                Ok(Ok((nth, machine))) => _ = made.insert(nth, machine),
                Ok(Err(status)) => why = Some(status),
                Err(error) => why = Some(Status::internal(error.to_string())),
            }
        }
        println!(
            "{}: {} of {} copies; captured in {} ms, made in {} ms{}",
            of.id,
            made.len(),
            wanted.copies,
            taken.as_millis(),
            began.elapsed().as_millis(),
            why.as_ref()
                .map(|why| format!("; {}", why.message()))
                .unwrap_or_default()
        );
        let made: Vec<String> = made.into_values().collect();
        // Once they run the copies have what the point held, and nobody else
        // was told of it.
        let (family, of, copies, short) =
            (self.clone(), of.id.clone(), made.clone(), why.is_some());
        tokio::spawn(async move {
            for copy in &copies {
                family.begun(copy).await;
            }
            let _ = family.point_gone(&of, &point).await;
            if short {
                let _ = family.strays_gone(&HashSet::from([of])).await;
            }
        });
        match (made.is_empty(), why) {
            (true, Some(why)) => Err(why),
            _ => Ok(made),
        }
    }

    /// Removes what was made for copies of the machines `of` and is no
    /// machine's: what a fork that was cut short left.
    async fn strays_gone(&self, of: &HashSet<String>) -> Result<(), Status> {
        let theirs = |labels: &HashMap<String, String>| {
            labels.get(OF).filter(|id| of.contains(*id)).cloned()
        };
        let machines = self.machines(HashMap::new()).await?;
        let used: HashSet<String> = machines.iter().flat_map(disks).collect();
        let list = disk::ListRequest::default();
        let all = self.0.disk.clone().list(list).await?.into_inner().disks;
        for disk in all {
            if !disk.frozen && theirs(&disk.labels).is_some() && !used.contains(&disk.id) {
                self.disk_gone(&disk.id).await?;
            }
        }
        Ok(())
    }

    /// Puts away what a forkd that ended in the middle of a fork of `of` left
    /// behind: nothing else of `of` is being copied now.
    pub async fn put_away(&self, of: &str) -> Result<(), Status> {
        let copies = self.machines(labelled([(OF, of)])).await?;
        for copy in &copies {
            self.begun(&copy.id).await;
        }
        let one = labelled([(OF, of)]);
        let matching = || {
            Some(model::Matching {
                labels: one.clone(),
                ..Default::default()
            })
        };
        let list = access::ListKeysRequest {
            matching: matching(),
        };
        let keys = self.0.access.clone().list_keys(list).await?.into_inner();
        for key in keys.keys {
            if !copies.iter().any(|copy| label(copy, KEY) == Some(&key.id)) {
                self.revoked(&key.id).await?;
            }
        }
        self.points_gone(&HashSet::from([of.to_owned()])).await?;
        self.strays_gone(&HashSet::from([of.to_owned()])).await?;
        // The disks of a point that was removed before them.
        let list = disk::ListRequest {
            matching: matching(),
            ..Default::default()
        };
        for disk in self.0.disk.clone().list(list).await?.into_inner().disks {
            if disk.frozen {
                self.disk_gone(&disk.id).await?;
            }
        }
        Ok(())
    }

    async fn points_gone(&self, of: &HashSet<String>) -> Result<(), Status> {
        let list = point::ListRequest::default();
        let points = self.0.point.clone().list(list).await?.into_inner().points;
        for point in points {
            if let Some(of) = point.labels.get(OF).filter(|id| of.contains(*id)).cloned() {
                self.point_gone(&of, &point).await?;
            }
        }
        Ok(())
    }

    /// Ends `copy` and every machine made from it, and removes them and all
    /// they had.
    pub async fn ended(&self, copy: &Placed) -> Result<(), Status> {
        let began = Instant::now();
        // From here on none of them makes another, whoever asks and whatever
        // was asked already: what there is now is all there will be.
        if let Some(key) = label(copy, KEY) {
            self.revoked(key).await?;
        }
        let all = self.machines(HashMap::new()).await?;
        let family = family(&all, &copy.id);
        let mut stops = JoinSet::new();
        for machine in family.iter().filter(|machine| !over(machine)) {
            let (family, machine) = (self.clone(), machine.id.clone());
            stops.spawn(async move { _ = family.stopped(&machine).await });
        }
        while stops.join_next().await.is_some() {}
        let stopped = began.elapsed();
        // The nearest last: should this be cut short, the rest is still found
        // from it.
        for machine in &family {
            if machine.id != copy.id {
                self.machine_gone(machine).await?;
            }
        }
        let removed = began.elapsed();
        let ids: HashSet<String> = family.iter().map(|machine| machine.id.clone()).collect();
        self.points_gone(&ids).await?;
        self.strays_gone(&ids).await?;
        let strays = began.elapsed();
        self.machine_gone(copy).await?;
        println!(
            "{}: ended with {} made from it; stopped after {} ms, those removed after {}, what they left after {}, all after {}",
            copy.id,
            family.len().saturating_sub(1),
            stopped.as_millis(),
            removed.as_millis(),
            strays.as_millis(),
            began.elapsed().as_millis()
        );
        Ok(())
    }

    /// `caller` leaves `word` for the machine it is a copy of.
    pub async fn said(&self, caller: &Placed, word: &str) -> Result<(), Status> {
        let mut labels = caller.labels.clone();
        labels.insert(SAID.to_owned(), word.to_owned());
        let update = machine::UpdateRequest {
            machine: caller.id.clone(),
            described: described(labels),
        };
        self.0.machine.clone().update(update).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(id: &str, of: &str) -> Placed {
        Placed {
            id: String::from(id),
            labels: labelled([(OF, of)]),
            ..Default::default()
        }
    }

    #[test]
    fn a_family_is_all_that_was_made_from_a_machine_the_furthest_first() {
        let all = [
            machine("a", "root"),
            machine("a1", "a"),
            machine("b", "root"),
            machine("a11", "a1"),
            machine("a2", "a"),
            machine("b1", "b"),
        ];
        let ids = |of: &str| -> Vec<&str> {
            family(&all, of).iter().map(|one| one.id.as_str()).collect()
        };
        assert_eq!(ids("a"), ["a11", "a2", "a1", "a"]);
        assert_eq!(ids("b"), ["b1", "b"]);
        assert_eq!(ids("root"), [""; 0]);
    }

    #[test]
    fn a_machine_just_made_is_not_over() {
        let mut made = machine("a", "root");
        made.set_phase(model::Phase::Stopped);
        made.set_wanted(model::Phase::Running);
        assert!(!over(&made));
        made.set_wanted(model::Phase::Stopped);
        assert!(over(&made));
    }
}
