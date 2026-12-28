//! The host service that copies the machine whose program asks for it.
//!
//! On port 80 of the address its worker gives it, forkd answers the programs
//! in the worker's machines (`virtax_fork` is their side). Which machine
//! calls is told by the worker (`Hosted.WhoIs`) from the address the call
//! comes from, so that a copy is another caller than its original from its
//! first word, though the two hold the same memory.
//!
//! forkd has one API key and does nothing with it in its own name: every
//! call says which machine it is for, and the control node answers it as if
//! made with the limited key that machine was made with. So a machine gets
//! nothing here its key does not allow, copies count against its limits, and
//! they are its key's to see and to end.
//!
//! What it must not forget is not here but on the copies, as labels the
//! cluster keeps: whose copy a machine is, by which call, and which one. A
//! forkd started again in the middle goes on from them.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tonic::{Code, Status};
use virtax_client::{Api, Proof, Services};
use virtax_cluster_proto::hosted_client::HostedClient;
use virtax_cluster_proto::{Placed, WhoIsRequest, placed};
use virtax_control_api::{disk, machine, point};
use virtax_machine::proto as model;

const PORT: u16 = 80;
const OF: &str = "fork.of";
const CALL: &str = "fork.call";
const NTH: &str = "fork.nth";
const SAID: &str = "fork.said";
const MOST_COPIES: usize = 64;
const MOST_SAID: usize = 4 * 255;
/// How long what came of a call is told to who asks again.
const REMEMBERED: Duration = Duration::from_secs(600);
const BOOT: &str = "boot";

type Said = (StatusCode, String);

/// One call of `fork`, by the machine that made it and the name it gave it.
type Asked = (String, String);

enum Came {
    Copying,
    Told(Instant, Said),
}

struct Forkd {
    services: Services,
    proof: Proof,
    worker: HostedClient<tonic::transport::Channel>,
    calls: Mutex<HashMap<Asked, Came>>,
}

fn refusal(status: &Status) -> Said {
    let code = match status.code() {
        Code::Unavailable | Code::DeadlineExceeded => StatusCode::SERVICE_UNAVAILABLE,
        Code::NotFound => StatusCode::NOT_FOUND,
        _ => StatusCode::CONFLICT,
    };
    (code, status.message().to_owned())
}

/// Whether `machine` ran and is over; one just made is stopped too, until it
/// first runs.
fn over(machine: &Placed) -> bool {
    machine.phase() == model::Phase::Stopped && machine.wanted() == model::Phase::Stopped
}

fn label<'a>(machine: &'a Placed, name: &str) -> Option<&'a str> {
    machine.labels.get(name).map(String::as_str)
}

/// The nets a copy is given: the same ones, on addresses of its own.
fn nets(machine: &Placed) -> Vec<model::Device> {
    let devices = machine.shape.iter().flat_map(|shape| &shape.devices);
    devices
        .filter_map(|device| match &device.kind {
            Some(model::device::Kind::Net(net)) => Some(model::Device {
                kind: Some(model::device::Kind::Net(model::NetDevice {
                    name: net.name.clone(),
                    network: net.network.clone(),
                    ..Default::default()
                })),
            }),
            _ => None,
        })
        .collect()
}

fn disks(machine: &Placed) -> Vec<String> {
    let devices = machine.shape.iter().flat_map(|shape| &shape.devices);
    devices
        .filter_map(|device| match &device.kind {
            Some(model::device::Kind::Block(block)) => Some(block.disk.clone()),
            _ => None,
        })
        .collect()
}

impl Forkd {
    /// The API, asked in the name of `machine`.
    fn as_if(&self, machine: &str) -> Result<Services, Status> {
        self.services
            .for_machine(self.proof.clone(), machine)
            .map_err(|_| Status::invalid_argument("a machine's id is visible ASCII"))
    }

    async fn caller(&self, from: IpAddr) -> Result<Placed, Status> {
        let address = from.to_canonical().to_string();
        let mut worker = self.worker.clone();
        match worker.who_is(WhoIsRequest { address }).await {
            Ok(placed) => Ok(placed.into_inner()),
            // A copy may be heard before the worker has read where it is.
            Err(status) if status.code() == Code::NotFound => {
                Err(Status::unavailable(status.message().to_owned()))
            }
            Err(status) => Err(status),
        }
    }

    /// The copies `call` of `machine` made, in order.
    async fn made(&self, api: &Services, of: &str, call: &str) -> Result<Vec<String>, Status> {
        let labels = [(OF, of), (CALL, call)];
        let found = api
            .machine
            .clone()
            .list(machine::ListRequest {
                matching: Some(model::Matching {
                    labels: labels
                        .map(|(name, value)| (name.to_owned(), value.to_owned()))
                        .into(),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .await?
            .into_inner()
            .machines;
        let made: BTreeMap<usize, String> = found
            .into_iter()
            .filter_map(|machine| Some((label(&machine, NTH)?.parse().ok()?, machine.id)))
            .collect();
        Ok(made.into_values().collect())
    }

    async fn copied(&self, api: &Services, disk: &str) -> Result<String, Status> {
        let copied = disk::CopyRequest {
            disk: disk.to_owned(),
            described: None,
        };
        let id = api.disk.clone().copy(copied).await?.into_inner().id;
        let ready = disk::ReadyRequest { disk: id.clone() };
        match api.disk.clone().ready(ready).await {
            Ok(_) => Ok(id),
            Err(status) => {
                self.disk_removed(api, &id).await;
                Err(status)
            }
        }
    }

    /// One copy, from `point`, on disks of its own.
    async fn copy(
        &self,
        api: &Services,
        of: &Placed,
        call: &str,
        nth: usize,
        point: &model::Point,
    ) -> Result<String, Status> {
        let mut made = Vec::new();
        let mut devices = nets(of);
        let mut boot = String::new();
        let mut copied = Ok(());
        for of in &point.disks {
            let disk = match self.copied(api, &of.disk).await {
                Ok(disk) => disk,
                Err(status) => {
                    copied = Err(status);
                    break;
                }
            };
            made.push(disk.clone());
            if of.name == BOOT {
                boot = disk;
            } else {
                devices.push(model::Device {
                    kind: Some(model::device::Kind::Block(model::BlockDevice {
                        name: of.name.clone(),
                        disk,
                        ..Default::default()
                    })),
                });
            }
        }
        let labels = [
            (OF, of.id.clone()),
            (CALL, call.to_owned()),
            (NTH, nth.to_string()),
        ];
        let started = match copied {
            Err(status) => Err(status),
            Ok(()) => {
                let create = machine::CreateRequest {
                    start: Some(model::Start {
                        from: Some(model::start::From::Point(model::FromPoint {
                            point: point.id.clone(),
                            disk: boot,
                        })),
                    }),
                    devices,
                    described: Some(model::Described {
                        labels: Some(model::Labels {
                            labels: labels
                                .map(|(name, value)| (name.to_owned(), value))
                                .into(),
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                api.machine.clone().create(create).await
            }
        };
        match started {
            Ok(machine) => Ok(machine.into_inner().id),
            Err(status) => {
                for disk in made {
                    self.disk_removed(api, &disk).await;
                }
                Err(status)
            }
        }
    }

    async fn disk_removed(&self, api: &Services, disk: &str) {
        let began = Instant::now();
        loop {
            let removed = disk::RemoveRequest {
                disk: disk.to_owned(),
            };
            match api.disk.clone().remove(removed).await {
                Ok(_) => return,
                Err(status) if status.code() == Code::NotFound => return,
                // The worker lets a disk go a moment after its machine.
                Err(_) if began.elapsed() < Duration::from_secs(30) => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(status) => {
                    eprintln!("the disk {disk} is left: {status}");
                    return;
                }
            }
        }
    }

    async fn point_removed(&self, api: &Services, point: &str) {
        let began = Instant::now();
        loop {
            let removed = point::RemoveRequest {
                point: point.to_owned(),
            };
            match api.point.clone().remove(removed).await {
                Ok(_) => return,
                Err(status) if status.code() == Code::NotFound => return,
                Err(_) if began.elapsed() < Duration::from_secs(30) => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(status) => {
                    eprintln!("the point {point} is left: {status}");
                    return;
                }
            }
        }
    }

    /// Waits until the copy `machine` first ran, or never will.
    async fn begun(&self, api: &Services, machine: &str) {
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(60) {
            let get = machine::GetRequest {
                machine: machine.to_owned(),
            };
            match api.machine.clone().get(get).await {
                Ok(found) => {
                    let found = found.into_inner();
                    if over(&found) || found.phase() != model::Phase::Stopped {
                        return;
                    }
                }
                Err(status) if status.code() == Code::NotFound => return,
                Err(_) => {}
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Copies `of`: captures it once, and starts each copy from that.
    async fn fork(
        self: &Arc<Self>,
        of: &Placed,
        call: &str,
        copies: usize,
    ) -> Result<Vec<String>, Status> {
        let api = self.as_if(&of.id)?;
        // Made by a forkd that ended before it could tell of them.
        let made = self.made(&api, &of.id, call).await?;
        if !made.is_empty() {
            return Ok(made);
        }
        let began = Instant::now();
        let captured = machine::CaptureRequest {
            machine: of.id.clone(),
            described: None,
        };
        let point = api.machine.clone().capture(captured).await?.into_inner();
        let ready = point::ReadyRequest {
            point: point.id.clone(),
        };
        let captured = match api.point.clone().ready(ready).await {
            Ok(point) => point.into_inner(),
            Err(status) => {
                self.point_removed(&api, &point.id).await;
                return Err(status);
            }
        };
        let taken = began.elapsed();
        let captured = Arc::new(captured);
        let mut each = Vec::new();
        for nth in 0..copies {
            let (forkd, api, of, call, point) = (
                Arc::clone(self),
                api.clone(),
                of.clone(),
                call.to_owned(),
                Arc::clone(&captured),
            );
            each.push(tokio::spawn(async move {
                forkd.copy(&api, &of, &call, nth, &point).await
            }));
        }
        let mut made = Vec::new();
        let mut why = None;
        for copy in each {
            match copy.await {
                Ok(Ok(machine)) => made.push(machine),
                Ok(Err(status)) => why = Some(status),
                Err(error) => why = Some(Status::internal(error.to_string())),
            }
        }
        println!(
            "{}: {} of {copies} copies; captured in {} ms, made in {} ms{}",
            of.id,
            made.len(),
            taken.as_millis(),
            began.elapsed().as_millis(),
            why.as_ref()
                .map(|why| format!("; {}", why.message()))
                .unwrap_or_default()
        );
        // Once they run the copies have what it held, and nobody else was
        // told of it.
        let forkd = Arc::clone(self);
        let copies = made.clone();
        let (id, frozen) = (captured.id.clone(), captured.disks.clone());
        tokio::spawn(async move {
            for copy in &copies {
                forkd.begun(&api, copy).await;
            }
            forkd.point_removed(&api, &id).await;
            for disk in frozen {
                forkd.disk_removed(&api, &disk.disk).await;
            }
        });
        match (made.is_empty(), why) {
            (true, Some(why)) => Err(why),
            _ => Ok(made),
        }
    }

    /// What there is to say of `call` to the machine that asks about it,
    /// without beginning anything.
    fn told(&self, caller: &Placed, call: &str) -> Option<Said> {
        if label(caller, CALL) == Some(call) {
            let nth = label(caller, NTH).unwrap_or_default();
            return Some((StatusCode::OK, format!("copy {nth}")));
        }
        let asked = (caller.id.clone(), call.to_owned());
        match self.calls().get(&asked)? {
            Came::Copying => Some((StatusCode::ACCEPTED, String::new())),
            Came::Told(_, said) => Some(said.clone()),
        }
    }

    fn calls(&self) -> std::sync::MutexGuard<'_, HashMap<Asked, Came>> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn begin(self: &Arc<Self>, caller: Placed, call: String, copies: usize) -> Said {
        let asked = (caller.id.clone(), call.clone());
        {
            let mut calls = self.calls();
            calls.retain(|_, came| match came {
                Came::Copying => true,
                Came::Told(at, _) => at.elapsed() < REMEMBERED,
            });
            if calls.contains_key(&asked) {
                drop(calls);
                return self
                    .told(&caller, &call)
                    .unwrap_or((StatusCode::ACCEPTED, String::new()));
            }
            calls.insert(asked.clone(), Came::Copying);
        }
        let forkd = Arc::clone(self);
        tokio::spawn(async move {
            let said = match forkd.fork(&caller, &call, copies).await {
                Ok(made) => (StatusCode::OK, format!("original {}", made.join(" "))),
                Err(status) => refusal(&status),
            };
            forkd.calls().insert(asked, Came::Told(Instant::now(), said));
        });
        (StatusCode::ACCEPTED, String::new())
    }

    /// The machine `id`, if it is a copy `caller` made.
    async fn copy_of(&self, caller: &Placed, id: &str) -> Result<Placed, Status> {
        let api = self.as_if(&caller.id)?;
        let get = machine::GetRequest {
            machine: id.to_owned(),
        };
        let found = api.machine.clone().get(get).await?.into_inner();
        match label(&found, OF) == Some(&caller.id) {
            true => Ok(found),
            false => Err(Status::not_found("it is no copy of this machine")),
        }
    }

    async fn removed(&self, api: &Services, machine: &Placed) -> Result<(), Status> {
        let id = &machine.id;
        let began = Instant::now();
        loop {
            let remove = machine::RemoveRequest {
                machine: id.clone(),
            };
            match api.machine.clone().remove(remove).await {
                Ok(_) => break,
                Err(status) if status.code() == Code::NotFound => break,
                Err(status) if began.elapsed() > Duration::from_secs(30) => return Err(status),
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
        for disk in disks(machine) {
            self.disk_removed(api, &disk).await;
        }
        Ok(())
    }

    /// Ends `id` and all that was made from it, until there is none: one
    /// that forks meanwhile is found the next time round.
    async fn kill(&self, caller: &Placed, id: &str) -> Result<(), Status> {
        let first = self.copy_of(caller, id).await?;
        let api = self.as_if(&caller.id)?;
        let mut family = HashSet::from([first.id.clone()]);
        loop {
            let all = api
                .machine
                .clone()
                .list(machine::ListRequest::default())
                .await?
                .into_inner()
                .machines;
            loop {
                let before = family.len();
                for machine in &all {
                    if label(machine, OF).is_some_and(|of| family.contains(of)) {
                        family.insert(machine.id.clone());
                    }
                }
                if family.len() == before {
                    break;
                }
            }
            let there: Vec<&Placed> = all
                .iter()
                .filter(|machine| family.contains(&machine.id))
                .collect();
            if there.is_empty() {
                return Ok(());
            }
            for machine in &there {
                let stop = machine::StopRequest {
                    machine: machine.id.clone(),
                    force: Some(true),
                    grace: None,
                };
                // One that ended of itself is removed all the same.
                let _ = api.machine.clone().stop(stop).await;
            }
            for machine in there {
                self.removed(&api, machine).await?;
            }
        }
    }

    async fn say(&self, caller: &Placed, word: &str) -> Result<(), Status> {
        let mut labels = caller.labels.clone();
        labels.insert(SAID.to_owned(), word.to_owned());
        let update = machine::UpdateRequest {
            machine: caller.id.clone(),
            described: Some(model::Described {
                labels: Some(model::Labels { labels }),
                ..Default::default()
            }),
        };
        let api = self.as_if(&caller.id)?;
        api.machine.clone().update(update).await.map(|_| ())
    }

    async fn answered(self: Arc<Self>, request: Request<Incoming>, from: IpAddr) -> Said {
        let query = request.uri().query().unwrap_or_default().to_owned();
        let given = |name: &str| {
            query
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_owned())
                .unwrap_or_default()
        };
        let caller = match self.caller(from).await {
            Ok(caller) => caller,
            Err(status) => return refusal(&status),
        };
        let done = |done: Result<(), Status>| match done {
            Ok(()) => (StatusCode::OK, String::new()),
            Err(status) => refusal(&status),
        };
        match (request.method(), request.uri().path()) {
            (&Method::GET, "/me") => (StatusCode::OK, caller.id),
            (&Method::POST, "/fork") => {
                let call = given("call");
                let copies = given("copies").parse().unwrap_or(1);
                if call.is_empty() || !(1..=MOST_COPIES).contains(&copies) {
                    let why = format!("a call has a name, and makes 1 to {MOST_COPIES} copies");
                    return (StatusCode::BAD_REQUEST, why);
                }
                match self.told(&caller, &call) {
                    Some(said) => said,
                    None => self.begin(caller, call, copies),
                }
            }
            (&Method::GET, "/fork") => self
                .told(&caller, &given("call"))
                .unwrap_or((StatusCode::NOT_FOUND, String::from("no such call"))),
            (&Method::GET, "/wait") => match self.copy_of(&caller, &given("machine")).await {
                Err(status) => refusal(&status),
                Ok(copy) if !over(&copy) => (StatusCode::ACCEPTED, String::new()),
                Ok(copy) => match &copy.ended {
                    Some(ended) => {
                        let how = match ended {
                            placed::Ended::Code(code) => code.to_string(),
                            placed::Ended::Signal(signal) => signal.clone(),
                        };
                        let said = label(&copy, SAID).unwrap_or_default();
                        (StatusCode::OK, format!("{how}\n{said}"))
                    }
                    None => {
                        let why = copy.called_off.map(|off| off.why).unwrap_or_default();
                        (StatusCode::OK, format!("never ran\n{why}"))
                    }
                },
            },
            (&Method::POST, "/reap") => {
                let reaped = async {
                    let copy = match self.copy_of(&caller, &given("machine")).await {
                        Ok(copy) => copy,
                        Err(status) if status.code() == Code::NotFound => return Ok(()),
                        Err(status) => return Err(status),
                    };
                    if !over(&copy) {
                        return Err(Status::failed_precondition("it still runs"));
                    }
                    let api = self.as_if(&caller.id)?;
                    let forkd = Arc::clone(&self);
                    tokio::spawn(async move {
                        if let Err(status) = forkd.removed(&api, &copy).await {
                            eprintln!("{} is left: {status}", copy.id);
                        }
                    });
                    Ok(())
                };
                done(reaped.await)
            }
            (&Method::POST, "/kill") => done(self.kill(&caller, &given("machine")).await),
            (&Method::POST, "/say") => {
                let body = Limited::new(request.into_body(), MOST_SAID).collect().await;
                match body.map(|body| String::from_utf8(body.to_bytes().to_vec())) {
                    Ok(Ok(word)) => done(self.say(&caller, &word).await),
                    _ => (StatusCode::BAD_REQUEST, String::from("a word is short text")),
                }
            }
            _ => (StatusCode::NOT_FOUND, String::from("forkd has no such call")),
        }
    }
}

fn flag(name: &str) -> Option<String> {
    std::env::args().find_map(|argument| Some(argument.strip_prefix(name)?.to_owned()))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let listen: IpAddr = flag("--listen=").context("no --listen=")?.parse()?;
    let worker = flag("--worker=").context("no --worker=")?;
    let api: Api = std::env::var("VIRTAX_API")
        .context("VIRTAX_API names the cluster's API")?
        .parse()?;
    let proof: Proof = std::env::var("VIRTAX_API_KEY")
        .context("VIRTAX_API_KEY is the key forkd asks with")?
        .parse()?;
    let forkd = Arc::new(Forkd {
        services: api.reach(Some(proof.clone())).await?,
        proof,
        worker: HostedClient::new(virtax_program::unix_channel(worker)),
        calls: Mutex::default(),
    });
    let listener = tokio::net::TcpListener::bind(SocketAddr::new(listen, PORT)).await?;
    println!("forkd listens on {listen}:{PORT}");
    loop {
        let (stream, from) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                eprintln!("a call is not taken: {error}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let forkd = Arc::clone(&forkd);
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |request| {
                let forkd = Arc::clone(&forkd);
                async move {
                    let (code, said) = forkd.answered(request, from.ip()).await;
                    let mut answer = Response::new(Full::new(Bytes::from(said)));
                    *answer.status_mut() = code;
                    Ok::<_, Infallible>(answer)
                }
            });
            // A caller that is copied while it asks never reads the answer.
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}
