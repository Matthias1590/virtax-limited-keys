//! What mforkd does in the cluster, each in the name of the machine that asks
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

/// Whose copy a machine is: the machine's id.
pub const OF: &str = "fork.of";
/// The call of that machine that made it.
pub const CALL: &str = "fork.call";
/// Which of the call's copies it is, from 0.
pub const NTH: &str = "fork.nth";
/// The key it was made with.
pub const KEY: &str = "fork.key";
/// What it left for the machine it is a copy of.
pub const SAID: &str = "fork.said";
/// The code it ended itself with, whatever its own command is.
pub const EXIT: &str = "fork.exit";
/// On a point: the machine it was captured from for copies of it. No machine
/// has it, so no point captured by others takes it over.
const POINT: &str = "fork.point";
/// On such a point, once every copy was made or refused. Until then the call
/// is not over, and whoever finds the point goes on with it.
const DONE: &str = "fork.done";
/// On a disk made for a copy, or for a point copies are made from: its own
/// id. What is copied or captured takes the labels of what it was made from
/// unless given others, so a disk with the id of another is somebody's own.
const DISK: &str = "fork.disk";
/// What a disk has there until its id is known, in case it never is told.
const NEW: &str = "new";
const BOOT: &str = "boot";

const LET_GO: Duration = Duration::from_secs(30);
const AT_ITS_LIMIT: Duration = Duration::from_secs(1);
const LOOKS: Duration = Duration::from_millis(20);
const LOOKS_LATER: Duration = Duration::from_millis(500);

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

/// The place where mforkd is to end next, in a build with the feature `dies`.
#[cfg(feature = "dies")]
pub static DIES_AT: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// A place where mforkd may end, as it may anywhere. With the feature `dies` it
/// does, when it was told to.
fn step(name: &str) {
    #[cfg(feature = "dies")]
    if DIES_AT.lock().is_ok_and(|at| *at == name) {
        println!("mforkd dies at {name}");
        std::process::abort();
    }
    #[cfg(not(feature = "dies"))]
    let _ = name;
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

/// Whether what was asked may have been done all the same, and is worth
/// asking again: nobody refused it.
pub fn in_doubt(status: &Status) -> bool {
    matches!(
        status.code(),
        Code::Unavailable
            | Code::DeadlineExceeded
            | Code::Cancelled
            | Code::Aborted
            | Code::Unknown
            | Code::Internal
    )
}

/// Whether `point` was captured for the call `call` of `of`, which still has
/// copies to make from it.
fn goes_on(point: &model::Point, of: &str, call: &str) -> bool {
    let has = |name, value: &str| point.labels.get(name).is_some_and(|had| had == value);
    has(POINT, of) && has(CALL, call) && !point.labels.contains_key(DONE)
}

/// The copies of one call: which of them it is, and its id.
pub type Copies = BTreeMap<usize, String>;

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

    /// The disks mforkd made.
    async fn ours(&self) -> Result<HashMap<String, bool>, Status> {
        let list = disk::ListRequest::default();
        let all = self.0.disk.clone().list(list).await?.into_inner().disks;
        Ok(all
            .into_iter()
            .filter(|disk| {
                let label = disk.labels.get(DISK);
                label.is_some_and(|label| *label == disk.id || label == NEW)
            })
            .map(|disk| (disk.id, disk.frozen))
            .collect())
    }

    async fn is_ours(&self, disk: &str) -> Result<(), Status> {
        let update = disk::UpdateRequest {
            disk: disk.to_owned(),
            described: described(labelled([(DISK, disk)])),
        };
        self.0.disk.clone().update(update).await.map(|_| ())
    }

    /// Removes `machine` and those of its disks that are among `ours`: one
    /// that somebody plugged into it is theirs.
    async fn machine_gone(
        &self,
        machine: &Placed,
        ours: &HashMap<String, bool>,
    ) -> Result<(), Status> {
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
        for disk in disks(machine).filter(|disk| ours.contains_key(disk)) {
            self.disk_gone(&disk).await?;
        }
        Ok(())
    }

    /// Removes the point `point`, which copies were made from, and its disks.
    async fn point_gone(&self, point: &model::Point) -> Result<(), Status> {
        for disk in &point.disks {
            // Once its point is gone this says what the disk was for.
            let _ = self.is_ours(&disk.disk).await;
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

    /// The point `of` was captured in for its call `call`: the one there is
    /// when a mforkd before this one began it, else a new one.
    async fn captured(&self, of: &Placed, call: &str) -> Result<model::Point, Status> {
        let begun = self.points().await?.into_iter().find(|point| goes_on(point, &of.id, call));
        if let Some(point) = begun {
            // Unless it can't be made any more: no copy is of it then.
            if let Ok(point) = self.point_ready(&point).await {
                return Ok(point);
            }
        }
        step("capture");
        let capture = machine::CaptureRequest {
            machine: of.id.clone(),
            described: described(labelled([(POINT, &of.id), (CALL, call)])),
        };
        let point = self.0.machine.clone().capture(capture).await?.into_inner();
        step("captured");
        self.point_ready(&point).await
    }

    /// Says on `point` that nobody has to go on with it.
    async fn point_done(&self, point: &model::Point) -> Result<(), Status> {
        let mut labels = point.labels.clone();
        labels.insert(DONE.to_owned(), String::from("yes"));
        let update = point::UpdateRequest {
            point: point.id.clone(),
            described: described(labels),
        };
        self.0.point.clone().update(update).await.map(|_| ())
    }

    async fn point_ready(&self, point: &model::Point) -> Result<model::Point, Status> {
        let ready = point::ReadyRequest {
            point: point.id.clone(),
        };
        match self.0.point.clone().ready(ready).await {
            Ok(ready) => Ok(ready.into_inner()),
            Err(status) => {
                self.point_gone(point).await?;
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

    /// A copy of `disk`, ready to be written to; it is among `made` as soon as
    /// it is there.
    async fn disk_copied(&self, disk: &str, made: &mut Vec<String>) -> Result<String, Status> {
        let copy = disk::CopyRequest {
            disk: disk.to_owned(),
            described: described(labelled([(DISK, NEW)])),
        };
        let id = self.0.disk.clone().copy(copy).await?.into_inner().id;
        made.push(id.clone());
        step("disk");
        self.is_ours(&id).await?;
        let ready = disk::ReadyRequest { disk: id.clone() };
        self.0.disk.clone().ready(ready).await?;
        Ok(id)
    }

    /// One copy of `of` from `point`, made with the key `key` that this asks
    /// with, on disks of its own, which are among `made` as they are made.
    async fn started(
        &self,
        key: &str,
        of: &Placed,
        call: &str,
        nth: usize,
        point: &model::Point,
        made: &mut Vec<String>,
    ) -> Result<String, Status> {
        let mut devices = nets(of);
        let mut boot = String::new();
        for from in &point.disks {
            let disk = self.disk_copied(&from.disk, made).await?;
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

    /// The copy `nth` of `of` from `point`, made with a key of its own under
    /// `own`. When it can't be made, nothing of it is left.
    async fn copy(
        &self,
        own: &ApiKey,
        of: &Placed,
        call: &str,
        nth: usize,
        point: &model::Point,
        each: Option<u32>,
    ) -> Result<String, Status> {
        let (key, copy) = self.key_under(own, &of.id, &point.id, each).await?;
        step("key");
        let mut disks = Vec::new();
        let status = match copy.started(&key, of, call, nth, point, &mut disks).await {
            Ok(machine) => {
                step("machine");
                return Ok(machine);
            }
            Err(status) => status,
        };
        if in_doubt(&status)
            && let Ok(mut made) = self.made(&of.id, call).await
            && let Some(machine) = made.remove(&nth)
        {
            return Ok(machine);
        }
        // It is there now, or never will be.
        self.revoked(&key).await?;
        if in_doubt(&status)
            && let Some(machine) = self.made(&of.id, call).await?.remove(&nth)
        {
            let ours = self.ours().await?;
            self.machine_gone(&self.machine(&machine).await?, &ours).await?;
        }
        for disk in disks {
            self.disk_gone(&disk).await?;
        }
        Err(status)
    }

    /// Waits until the copy `machine` first ran, or never will.
    async fn begun(&self, machine: &str) {
        let mut looks = LOOKS;
        loop {
            match self.machine(machine).await {
                Ok(found) if over(&found) || found.phase() != model::Phase::Stopped => return,
                Err(status) if !in_doubt(&status) => return,
                _ => tokio::time::sleep(looks).await,
            }
            looks = (looks * 5 / 4).min(LOOKS_LATER);
        }
    }

    /// The copies `call` of `of` made.
    pub async fn made(&self, of: &str, call: &str) -> Result<Copies, Status> {
        let found = self.machines(labelled([(OF, of), (CALL, call)])).await?;
        Ok(found
            .into_iter()
            .filter_map(|machine| Some((label(&machine, NTH)?.parse().ok()?, machine.id)))
            .collect())
    }

    /// Whether the call `call` of `of` still has copies to make: a mforkd
    /// before this one ended before it was through.
    pub async fn goes_on(&self, of: &str, call: &str) -> Result<bool, Status> {
        let points = self.points().await?;
        Ok(points.iter().any(|point| goes_on(point, of, call)))
    }

    /// Copies `of`: captures it once, and starts each copy from that but
    /// those that are `made` already. As many as its key lets in; an error
    /// when that is none. What the copies were made from is put away once
    /// they run.
    pub async fn fork(
        &self,
        of: &Placed,
        call: &str,
        wanted: Wanted,
        mut made: Copies,
    ) -> Result<Copies, Status> {
        let began = Instant::now();
        let own = self.key().await?;
        // The cluster judges each copy as it is made. This only spares a
        // machine at its limit being held still for copies that can't be.
        let room = own.room.map_or(usize::MAX, |room| room as usize);
        if made.is_empty() && room == 0 {
            // The answer is slow, for a program that asks for ever.
            tokio::time::sleep(AT_ITS_LIMIT).await;
            return Err(Status::resource_exhausted(
                "there are as many machines as its key, or one above it, may have",
            ));
        }
        let point = self.captured(of, call).await?;
        let taken = began.elapsed();
        let mut each = JoinSet::new();
        let missing = (0..wanted.copies).filter(|nth| !made.contains_key(nth));
        for nth in missing.take(room) {
            let (family, own, of, call, point) = (
                self.clone(),
                own.clone(),
                of.clone(),
                call.to_owned(),
                point.clone(),
            );
            each.spawn(async move {
                let copy = family.copy(&own, &of, &call, nth, &point, wanted.each);
                copy.await.map(|machine| (nth, machine))
            });
        }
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
        step("made");
        self.point_done(&point).await?;
        step("done");
        let family = self.clone();
        tokio::spawn(async move { family.point_used(&point).await });
        match (made.is_empty(), why) {
            (true, Some(why)) => Err(why),
            _ => Ok(made),
        }
    }

    /// Puts away `point`, which nobody goes on with, once the copies made from
    /// it run: from then on they have what it held.
    async fn point_used(&self, point: &model::Point) -> Result<(), Status> {
        let of = |name| point.labels.get(name).map_or("", String::as_str);
        for copy in self.made(of(POINT), of(CALL)).await?.values() {
            self.begun(copy).await;
        }
        step("used");
        self.point_gone(point).await
    }

    /// Puts away the points that copies of `of` were made from and that a
    /// mforkd before this one left.
    async fn points_used(&self, of: &str) -> Result<(), Status> {
        for point in self.points().await? {
            let was = point.labels.get(POINT).is_some_and(|id| id == of);
            if was && point.labels.contains_key(DONE) {
                self.point_used(&point).await?;
            }
        }
        Ok(())
    }

    /// Puts away what a mforkd that ended in the middle of a fork of `of` left
    /// half made, so that it can be made anew: nothing of `of` is being
    /// copied now. What the copies are made from stays while a call may go on
    /// with it.
    pub async fn put_away(&self, of: &str) -> Result<(), Status> {
        let copies = self.machines(labelled([(OF, of)])).await?;
        let list = access::ListKeysRequest {
            matching: Some(model::Matching {
                labels: labelled([(OF, of)]),
                ..Default::default()
            }),
        };
        let keys = self.0.access.clone().list_keys(list).await?.into_inner();
        let mut without = HashSet::new();
        for key in keys.keys {
            if !copies.iter().any(|copy| label(copy, KEY) == Some(&key.id)) {
                self.revoked(&key.id).await?;
                without.insert(key.id);
            }
        }
        // What the mforkd before asked for last may have come in meanwhile.
        let ours = self.ours().await?;
        for copy in self.machines(labelled([(OF, of)])).await? {
            if label(&copy, KEY).is_some_and(|key| without.contains(key)) {
                self.machine_gone(&copy, &ours).await?;
            }
        }
        self.points_used(of).await?;
        self.strays_gone().await
    }

    /// Removes the points made for copies of the machines `of`.
    async fn points_gone(&self, of: &HashSet<String>) -> Result<(), Status> {
        for point in self.points().await? {
            if point.labels.get(POINT).is_some_and(|id| of.contains(id)) {
                self.point_gone(&point).await?;
            }
        }
        Ok(())
    }

    async fn points(&self) -> Result<Vec<model::Point>, Status> {
        let list = point::ListRequest::default();
        Ok(self.0.point.clone().list(list).await?.into_inner().points)
    }

    /// Removes the disks mforkd made that no key of a copy, no machine and no
    /// point has any more: what a fork that was cut short left.
    async fn strays_gone(&self) -> Result<(), Status> {
        let ours = self.ours().await?;
        let making = self.making().await?;
        let machines = self.machines(HashMap::new()).await?;
        let points = self.points().await?;
        let used: HashSet<String> = machines
            .iter()
            .flat_map(disks)
            .chain(points.iter().flat_map(|point| {
                point.disks.iter().map(|disk| disk.disk.clone())
            }))
            .collect();
        for (disk, frozen) in ours {
            // A copy being made elsewhere in the family has disks before it
            // has a machine; there is a key without a machine then.
            if !used.contains(&disk) && (frozen || !making) {
                self.disk_gone(&disk).await?;
            }
        }
        Ok(())
    }

    /// Whether a copy is being made anywhere under this key: it has its key
    /// already and is no machine yet.
    async fn making(&self) -> Result<bool, Status> {
        let list = access::ListKeysRequest::default();
        let keys = self.0.access.clone().list_keys(list).await?.into_inner();
        let machines = self.machines(HashMap::new()).await?;
        Ok(keys.keys.iter().any(|key| {
            key.labels.contains_key(OF)
                && !machines.iter().any(|copy| label(copy, KEY) == Some(&key.id))
        }))
    }

    /// Ends `copy` and every machine made from it, and removes them and all
    /// they had; tells which they were.
    pub async fn ended(&self, by: &str, copy: &Placed) -> Result<HashSet<String>, Status> {
        let began = Instant::now();
        // From here on none of them makes another, whoever asks and whatever
        // was asked already: what there is now is all there will be.
        if let Some(key) = label(copy, KEY) {
            self.revoked(key).await?;
        }
        step("revoked");
        let all = self.machines(HashMap::new()).await?;
        let family = family(&all, &copy.id);
        let mut stops = JoinSet::new();
        for machine in family.iter().filter(|machine| !over(machine)) {
            let (family, machine) = (self.clone(), machine.id.clone());
            stops.spawn(async move { _ = family.stopped(&machine).await });
        }
        while stops.join_next().await.is_some() {}
        step("stopped");
        let stopped = began.elapsed();
        let ours = self.ours().await?;
        // The nearest last: should this be cut short, the rest is still found
        // from it.
        for machine in &family {
            if machine.id != copy.id {
                self.machine_gone(machine, &ours).await?;
            }
        }
        let removed = began.elapsed();
        let ids: HashSet<String> = family.iter().map(|machine| machine.id.clone()).collect();
        self.points_gone(&ids).await?;
        self.points_used(by).await?;
        self.strays_gone().await?;
        step("emptied");
        let strays = began.elapsed();
        self.machine_gone(copy, &ours).await?;
        println!(
            "{}: ended with {} made from it; stopped after {} ms, those removed after {}, what they left after {}, all after {}",
            copy.id,
            family.len().saturating_sub(1),
            stopped.as_millis(),
            removed.as_millis(),
            strays.as_millis(),
            began.elapsed().as_millis()
        );
        Ok(ids)
    }

    /// `caller` leaves `word` for the machine it is a copy of.
    pub async fn said(&self, caller: &Placed, word: &str) -> Result<(), Status> {
        self.noted(caller, SAID, word).await
    }

    /// `caller` ends with `code`, whatever its own command is.
    pub async fn exited(&self, caller: &Placed, code: u8) -> Result<(), Status> {
        self.noted(caller, EXIT, &code.to_string()).await?;
        self.stopped(&caller.id).await
    }

    async fn noted(&self, caller: &Placed, name: &str, what: &str) -> Result<(), Status> {
        // As they are now: `caller` is what the worker last heard of it.
        let mut labels = self.machine(&caller.id).await?.labels;
        labels.insert(name.to_owned(), what.to_owned());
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
