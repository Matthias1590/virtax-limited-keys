//! Proves on a running cluster, with real machines, what a limited key can
//! and cannot do. Asks every method the API has, by name, with a limited key
//! and the ids of what others have, and looks that nothing of theirs
//! changed; asks for more machines at once than the key may have; and
//! revokes the key while a command it started is running.
//!
//!     VIRTAX_API=… VIRTAX_API_KEY=… limited-key-proof [rounds]
//!
//! With `RESTART` a command, it is run in each round between the making of
//! the keys and the asking: to restart the control node, say.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use prost::Message;
use tonic::client::Grpc;
use tonic::codegen::http::uri::PathAndQuery;
use tonic::{Code, Request, Status};
use tonic_prost::ProstCodec;
use virtax_client::{Api, Proof, Services};
use virtax_cluster_proto::{KeyLimits, Placed};
use virtax_control_api::{METHODS, access, cluster, disk, fs, inside, machine, network, point};
use virtax_machine::proto as model;

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;
const IMAGE: &str = "docker.io/library/busybox:1.37";

/// The methods that answer anyone, with no proof at all.
const OPEN: [&str; 6] = [
    "cluster.Cluster/Leadership",
    "access.Access/Provider",
    "access.Access/Begin",
    "access.Access/Finish",
    "access.Access/Pair",
    "access.Access/Paired",
];

struct Caller {
    services: Services,
    id: String,
    secret: String,
}

async fn caller(api: &Api, id: String, secret: &str) -> Result<Caller> {
    let services = api.reach(Some(secret.parse::<Proof>()?)).await?;
    Ok(Caller {
        services,
        id,
        secret: secret.to_owned(),
    })
}

/// A machine with its disk, and the point it was made from, if any.
#[derive(Debug, Clone)]
struct Made {
    machine: String,
    disk: String,
}

impl Caller {
    async fn key(&self, api: &Api, limits: KeyLimits) -> Result<Caller> {
        // The cluster is raised to rules that know limits once every node
        // has said its build knows them.
        let began = Instant::now();
        loop {
            let made = self
                .services
                .access
                .clone()
                .create_key(access::CreateKeyRequest {
                    limits: Some(limits.clone()),
                    ..Default::default()
                })
                .await;
            match made {
                Ok(made) => {
                    let made = made.into_inner();
                    let id = made.key.context("the key")?.id;
                    return caller(api, id, &made.secret).await;
                }
                Err(status)
                    if status.code() == Code::Unavailable
                        && began.elapsed() < Duration::from_secs(120) =>
                {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                Err(status) => return Err(status.into()),
            }
        }
    }

    async fn copy(&self, of: &str) -> Result<String, Status> {
        let id = self
            .services
            .disk
            .clone()
            .copy(disk::CopyRequest {
                disk: of.to_owned(),
                described: None,
            })
            .await?
            .into_inner()
            .id;
        self.services
            .disk
            .clone()
            .ready(disk::ReadyRequest { disk: id.clone() })
            .await?;
        Ok(id)
    }

    async fn start(&self, start: model::start::From) -> Result<String, Status> {
        Ok(self
            .services
            .machine
            .clone()
            .create(machine::CreateRequest {
                start: Some(model::Start { from: Some(start) }),
                ..Default::default()
            })
            .await?
            .into_inner()
            .id)
    }

    /// A machine from `point`, over a copy of `source`, running.
    async fn fork(&self, point: &str, source: &str) -> Result<Made> {
        let disk = self.copy(source).await?;
        let machine = self.start(from(point, &disk)).await?;
        self.running(&machine).await?;
        Ok(Made { machine, disk })
    }

    async fn machine(&self, id: &str) -> Result<Placed, Status> {
        let asked = machine::GetRequest {
            machine: id.to_owned(),
        };
        Ok(self
            .services
            .machine
            .clone()
            .get(asked)
            .await?
            .into_inner())
    }

    async fn running(&self, id: &str) -> Result<()> {
        let began = Instant::now();
        loop {
            let machine = match self.machine(id).await {
                Ok(machine) => machine,
                Err(status)
                    if status.code() == Code::Unavailable
                        && began.elapsed() < Duration::from_secs(60) =>
                {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
                Err(status) => return Err(status.into()),
            };
            if machine.phase() == model::Phase::Running && self.exec(id, "true").await.is_ok() {
                return Ok(());
            }
            ensure!(
                began.elapsed() < Duration::from_secs(90),
                "{id} never ran: {machine:?}"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    async fn opened(&self, id: &str, script: &str) -> Result<tonic::Streaming<inside::Written>, Status> {
        let start = inside::ExecRequest {
            request: Some(inside::exec_request::Request::Start(inside::ExecStart {
                machine: id.to_owned(),
                exec: Some(inside::Exec {
                    command: ["sh", "-c", script].map(str::to_owned).to_vec(),
                    ..Default::default()
                }),
            })),
        };
        Ok(self
            .services
            .inside
            .clone()
            .exec(tokio_stream::iter([start]))
            .await?
            .into_inner())
    }

    /// What `script` wrote in the machine `id`.
    async fn exec(&self, id: &str, script: &str) -> Result<String, Status> {
        let mut written = self.opened(id, script).await?;
        let mut output = Vec::new();
        while let Some(piece) = written.message().await? {
            match piece.written {
                Some(inside::written::Written::Output(bytes)) => output.extend(bytes),
                Some(inside::written::Written::Exited(_)) => break,
                _ => {}
            }
        }
        Ok(String::from_utf8_lossy(&output).trim().to_owned())
    }

    async fn stopped(&self, id: &str) -> Result<()> {
        self.services
            .machine
            .clone()
            .stop(machine::StopRequest {
                machine: id.to_owned(),
                force: Some(true),
                grace: None,
            })
            .await?;
        let began = Instant::now();
        while self.machine(id).await?.phase() != model::Phase::Stopped {
            ensure!(began.elapsed() < Duration::from_secs(60), "{id} never stopped");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    }

    async fn removed(&self, made: &Made) -> Result<()> {
        self.stopped(&made.machine).await?;
        self.services
            .machine
            .clone()
            .remove(machine::RemoveRequest {
                machine: made.machine.clone(),
            })
            .await?;
        self.disk_removed(&made.disk).await
    }

    async fn disk_removed(&self, disk: &str) -> Result<()> {
        let began = Instant::now();
        loop {
            let removed = self
                .services
                .disk
                .clone()
                .remove(disk::RemoveRequest {
                    disk: disk.to_owned(),
                })
                .await;
            match removed {
                Ok(_) => return Ok(()),
                // The worker lets a disk go a moment after its machine.
                Err(_) if began.elapsed() < Duration::from_secs(30) => {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                Err(status) => return Err(status.into()),
            }
        }
    }

    async fn captured(&self, id: &str) -> Result<model::Point, Status> {
        let point = self
            .services
            .machine
            .clone()
            .capture(machine::CaptureRequest {
                machine: id.to_owned(),
                described: None,
            })
            .await?
            .into_inner();
        Ok(self
            .services
            .point
            .clone()
            .ready(point::ReadyRequest { point: point.id })
            .await?
            .into_inner())
    }

    /// Asks `path` with `said`, as a caller that goes by the API's names
    /// alone: whether it answers, or its refusal.
    async fn ask<M: Message + Default + 'static>(&self, path: &str, said: M) -> Result<(), Status> {
        let bearer = format!("Bearer {}", self.secret)
            .parse()
            .map_err(|_| Status::internal("the secret does not travel"))?;
        let mut request = Request::new(tokio_stream::iter([said]));
        request
            .metadata_mut()
            .insert(virtax_control_api::proof::METADATA, bearer);
        let mut grpc = Grpc::new(self.services.route());
        grpc.ready()
            .await
            .map_err(|error| Status::unavailable(error.to_string()))?;
        let path = PathAndQuery::try_from(path).map_err(|_| Status::internal("no path"))?;
        let mut answer = grpc
            .streaming(request, path, ProstCodec::<M, ()>::default())
            .await?
            .into_inner();
        match tokio::time::timeout(Duration::from_secs(5), answer.message()).await {
            Ok(first) => first.map(|_| ()),
            Err(_) => Ok(()),
        }
    }
}

/// A message whose first field is a text: how nearly every request names
/// what it is about.
#[derive(Clone, PartialEq, Message)]
struct Named {
    #[prost(string, tag = "1")]
    id: String,
}

fn from(point: &str, disk: &str) -> model::start::From {
    model::start::From::Point(model::FromPoint {
        point: point.to_owned(),
        disk: disk.to_owned(),
    })
}

fn barred(status: &Status) -> bool {
    status.code() == Code::PermissionDenied
        && String::from_utf8_lossy(status.details()).contains("virtax.cluster.NotForThisKey")
}

/// What there is of others, as the operator sees it: to be the same after a
/// limited key asked all it could of it.
#[derive(Debug, PartialEq)]
struct Theirs {
    machines: Vec<String>,
    disks: BTreeSet<String>,
    points: BTreeSet<String>,
    networks: BTreeSet<String>,
    written: Vec<String>,
}

async fn theirs(operator: &Caller, machines: &[&str], not: &BTreeSet<String>) -> Result<Theirs> {
    let mut seen = Theirs {
        machines: Vec::new(),
        disks: BTreeSet::new(),
        points: BTreeSet::new(),
        networks: BTreeSet::new(),
        written: Vec::new(),
    };
    for id in machines {
        let machine = operator.machine(id).await?;
        seen.machines.push(format!(
            "{} {:?} {:?} {:?} {:?} {:?}",
            machine.id,
            machine.phase(),
            machine.wanted(),
            machine.name,
            machine.shape,
            machine.inside,
        ));
        seen.written.push(
            operator
                .exec(id, "cat /kept; ls / | sort")
                .await?,
        );
    }
    let mut services = operator.services.clone();
    let disks = services.disk.list(disk::ListRequest::default());
    seen.disks = disks
        .await?
        .into_inner()
        .disks
        .into_iter()
        .filter(|disk| !not.contains(&disk.id))
        .map(|disk| format!("{} {} {}", disk.id, disk.size, disk.name))
        .collect();
    let points = services.point.list(point::ListRequest::default());
    seen.points = points
        .await?
        .into_inner()
        .points
        .into_iter()
        .filter(|point| !not.contains(&point.id))
        .map(|point| format!("{} {}", point.id, point.name))
        .collect();
    let networks = services.network.list(network::ListRequest::default());
    seen.networks = networks
        .await?
        .into_inner()
        .networks
        .into_iter()
        .map(|network| format!("{} {}", network.id, network.name))
        .collect();
    Ok(seen)
}

/// The requests of the methods a limited key may call that say more than an
/// id, whole, so that each is refused for what it names and not for what it
/// leaves out.
async fn asked_whole(key: &Caller, id: &str, own: &Made, template: &str) -> Result<usize> {
    let machine = || id.to_owned();
    let path = || b"/kept".to_vec();
    let services = key.services.clone();
    let refused = |what: &str, answer: Result<(), Status>| -> Result<()> {
        let Err(status) = answer else {
            bail!("{what} of {id} was done");
        };
        ensure!(
            matches!(status.code(), Code::NotFound | Code::PermissionDenied),
            "{what} of {id}: {status:?}"
        );
        Ok(())
    };
    let mut asked = 0;
    macro_rules! no {
        ($what:literal, $call:expr) => {
            refused($what, $call.await.map(|_| ()))?;
            asked += 1;
        };
    }
    no!("exec", key.exec(id, "echo taken > /kept"));
    let mut files = services.fs.clone();
    let write = [
        fs::WriteRequest {
            request: Some(fs::write_request::Request::Start(fs::WriteStart {
                machine: machine(),
                path: path(),
                ..Default::default()
            })),
        },
        fs::WriteRequest {
            request: Some(fs::write_request::Request::Chunk(fs::Chunk {
                bytes: b"taken".to_vec(),
            })),
        },
    ];
    no!("write", files.write(tokio_stream::iter(write)));
    no!(
        "read",
        files.read(fs::ReadRequest {
            machine: machine(),
            path: path(),
            ..Default::default()
        })
    );
    no!(
        "stat",
        files.stat(fs::StatRequest {
            machine: machine(),
            path: path(),
            user: None
        })
    );
    no!(
        "list files",
        files.list(fs::ListRequest {
            machine: machine(),
            path: b"/".to_vec(),
            user: None
        })
    );
    no!(
        "mkdir",
        files.mkdir(fs::MkdirRequest {
            machine: machine(),
            path: b"/taken".to_vec(),
            ..Default::default()
        })
    );
    no!(
        "remove a file",
        files.remove(fs::RemoveRequest {
            machine: machine(),
            path: path(),
            ..Default::default()
        })
    );
    no!(
        "rename",
        files.rename(fs::RenameRequest {
            machine: machine(),
            from: path(),
            to: b"/taken".to_vec(),
            ..Default::default()
        })
    );
    no!(
        "realpath",
        files.realpath(fs::RealpathRequest {
            machine: machine(),
            path: path(),
            user: None
        })
    );
    let mut inside = services.inside.clone();
    no!(
        "tunnel",
        inside.tunnel(tokio_stream::iter([inside::TunnelRequest {
            request: Some(inside::tunnel_request::Request::Start(
                inside::TunnelStart {
                    machine: machine(),
                    to: Some(inside::tunnel_start::To::Port(inside::Port {
                        port: 22,
                        address: None,
                    })),
                    halves: None,
                }
            )),
        }]))
    );
    no!(
        "join",
        inside.join(tokio_stream::iter([inside::JoinRequest {
            request: Some(inside::join_request::Request::Start(inside::JoinStart {
                machine: machine(),
                exec: String::from("kept"),
                ..Default::default()
            })),
        }]))
    );
    no!(
        "call a service",
        inside.call(tokio_stream::iter([inside::CallRequest {
            request: Some(inside::call_request::Request::Start(inside::CallStart {
                machine: machine(),
                service: String::from("s"),
                method: String::from("/s/m"),
            })),
        }]))
    );
    let mut machines = services.machine.clone();
    no!(
        "resize",
        machines.resize(machine::ResizeRequest {
            machine: machine(),
            cpus: Some(1),
            memory: None
        })
    );
    no!(
        "plug into",
        machines.plug(machine::PlugRequest {
            machine: machine(),
            device: block(&own.disk)
        })
    );
    no!(
        "unplug from",
        machines.unplug(machine::UnplugRequest {
            machine: machine(),
            name: String::from("boot")
        })
    );
    // What is theirs given to a machine of the key's own.
    no!(
        "plug as a disk",
        machines.plug(machine::PlugRequest {
            machine: own.machine.clone(),
            device: block(id)
        })
    );
    no!("start from", key.start(from(id, &own.disk)));
    no!("start over", key.start(from(template, id)));
    Ok(asked)
}

fn block(disk: &str) -> Option<model::Device> {
    Some(model::Device {
        kind: Some(model::device::Kind::Block(model::BlockDevice {
            name: String::from("data"),
            disk: disk.to_owned(),
            mount_at: None,
        })),
    })
}

struct Bench {
    api: Api,
    operator: Caller,
    network: String,
    theirs: Made,
    template: String,
    source: String,
}

async fn bench(api: Api, operator: Caller) -> Result<Bench> {
    let services = operator.services.clone();
    let network = services
        .network
        .clone()
        .create(network::CreateRequest::default())
        .await?
        .into_inner()
        .id;
    let image = services
        .disk
        .clone()
        .from_image(disk::FromImageRequest {
            image: String::from(IMAGE),
            ..Default::default()
        })
        .await?
        .into_inner()
        .id;
    services
        .disk
        .clone()
        .ready(disk::ReadyRequest {
            disk: image.clone(),
        })
        .await?;
    let machine = operator
        .start(model::start::From::Oci(Box::new(model::FromOci {
            disk: image.clone(),
            size: Some(model::Size {
                cpus: 1,
                memory: 256 * MIB,
                most: None,
            }),
            inside: Some(model::Inside {
                run: Some(model::Run {
                    command: vec![String::from("sleep"), String::from("infinity")],
                    ..Default::default()
                }),
                ..Default::default()
            }),
            interrupt_controller: None,
        })))
        .await?;
    operator.running(&machine).await?;
    operator.exec(&machine, "echo mine > /kept; sync").await?;
    let point = operator.captured(&machine).await?;
    let source = point.disks.first().context("the point's disk")?.disk.clone();
    Ok(Bench {
        api,
        operator,
        network,
        theirs: Made {
            machine,
            disk: image,
        },
        template: point.id,
        source,
    })
}

impl Bench {
    fn limits(&self, machines: u32) -> KeyLimits {
        KeyLimits {
            points: vec![self.template.clone()],
            networks: Vec::new(),
            machines,
            cpus: machines,
            memory: 256 * MIB * u64::from(machines),
            storage: 200 * GIB,
        }
    }

    async fn round(&self, round: u32) -> Result<()> {
        let began = Instant::now();
        let operator = &self.operator;
        let (a, b) = (
            operator.key(&self.api, self.limits(2)).await?,
            operator.key(&self.api, self.limits(1)).await?,
        );

        // 1. Each works with its own.
        let began_fork = Instant::now();
        let own = a.fork(&self.template, &self.source).await?;
        let forked = began_fork.elapsed();
        ensure!(
            a.exec(&own.machine, "cat /kept").await? == "mine",
            "the machine is not one of the point"
        );
        a.exec(&own.machine, "echo a > /kept").await?;
        let others = b.fork(&self.template, &self.source).await?;
        b.exec(&others.machine, "echo b > /kept").await?;
        let of_b = b.captured(&others.machine).await?;
        if let Ok(restart) = std::env::var("RESTART") {
            // What the keys may do is in the cluster's state and not in the
            // program that took them in.
            let status = std::process::Command::new("sh")
                .args(["-c", &restart])
                .status()?;
            ensure!(status.success(), "{restart}: {status}");
            operator.running(&own.machine).await?;
        }

        // 2. Every method of the API, with the ids of all that is not a's.
        let machines = [self.theirs.machine.as_str(), others.machine.as_str()];
        let mut foreign = vec![
            self.theirs.machine.clone(),
            self.theirs.disk.clone(),
            self.network.clone(),
            others.machine.clone(),
            others.disk.clone(),
            of_b.id.clone(),
            operator.id.clone(),
            b.id.clone(),
        ];
        foreign.extend(of_b.disks.iter().map(|disk| disk.disk.clone()));
        let own_ids = BTreeSet::from([own.disk.clone()]);
        let before = theirs(operator, &machines, &own_ids).await?;
        let (mut calls, mut closed, mut answered) = (0, BTreeSet::new(), BTreeSet::new());
        for (service, methods) in METHODS {
            for method in *methods {
                let path = format!("/{}/{method}", service.trim_matches('/'));
                if OPEN.iter().any(|open| path.ends_with(open)) {
                    continue;
                }
                for id in &foreign {
                    calls += 1;
                    match a.ask(&path, Named { id: id.clone() }).await {
                        Err(status) if barred(&status) => {
                            closed.insert(path.clone());
                        }
                        Err(_) => {}
                        Ok(()) => {
                            answered.insert(path.clone());
                        }
                    }
                }
            }
        }
        // These name nothing: they answer with what is the key's own.
        let own_alone: BTreeSet<String> = [
            "access.Access/Me",
            "cluster.Cluster/Version",
            // By a machine, a worker or a disk that is not its own: none.
            "machine.Machine/List",
            "point.Point/List",
        ]
        .map(|name| format!("/virtax.control.{name}"))
        .into();
        ensure!(
            answered.is_subset(&own_alone),
            "answered with what is not its own: {answered:?}"
        );
        for id in &foreign {
            calls += asked_whole(&a, id, &own, &self.template).await?;
        }
        let after = theirs(operator, &machines, &own_ids).await?;
        ensure!(before == after, "changed: {before:#?}\n{after:#?}");

        // The same requests work for a key that has the machine: what was
        // refused above was refused for whose it is.
        let id = &others.machine;
        b.exec(id, "mkdir -p /own && echo b > /own/file").await?;
        let mut files = b.services.fs.clone();
        let path = || b"/own/file".to_vec();
        files
            .stat(fs::StatRequest {
                machine: id.clone(),
                path: path(),
                user: None,
            })
            .await
            .context("stat of its own")?;
        files
            .rename(fs::RenameRequest {
                machine: id.clone(),
                from: path(),
                to: b"/own/other".to_vec(),
                ..Default::default()
            })
            .await
            .context("rename of its own")?;
        files
            .mkdir(fs::MkdirRequest {
                machine: id.clone(),
                path: b"/own/more".to_vec(),
                ..Default::default()
            })
            .await
            .context("mkdir of its own")?;
        ensure!(
            b.exec(id, "ls /own | sort | xargs").await? == "more other",
            "its own files are not as it left them"
        );
        let extra = b.copy(&others.disk).await?;
        let mut own_machines = b.services.machine.clone();
        own_machines
            .plug(machine::PlugRequest {
                machine: id.clone(),
                device: block(&extra),
            })
            .await
            .context("plug of its own")?;
        own_machines
            .unplug(machine::UnplugRequest {
                machine: id.clone(),
                name: String::from("data"),
            })
            .await
            .context("unplug of its own")?;
        b.disk_removed(&extra).await?;

        // 3. What it lists is its own.
        let listed = a
            .services
            .machine
            .clone()
            .list(machine::ListRequest::default())
            .await?
            .into_inner()
            .machines;
        ensure!(
            listed.len() == 1 && listed[0].id == own.machine,
            "listed {listed:?}"
        );
        let disks: BTreeSet<String> = a
            .services
            .disk
            .clone()
            .list(disk::ListRequest::default())
            .await?
            .into_inner()
            .disks
            .into_iter()
            .map(|disk| disk.id)
            .collect();
        ensure!(
            disks == BTreeSet::from([own.disk.clone(), self.source.clone()]),
            "listed {disks:?}"
        );

        // Nothing it is answered names what is another's, or who runs it.
        let services = a.services.clone();
        let mut answers = format!("{listed:?}");
        let points = services.point.clone();
        let asked = point::GetRequest {
            point: self.template.clone(),
        };
        answers += &format!("{:?}", points.clone().get(asked).await?);
        answers += &format!("{:?}", points.clone().list(point::ListRequest::default()).await?);
        for of in [&self.theirs.machine, &others.machine] {
            let asked = point::ListRequest {
                of: Some(of.clone()),
                ..Default::default()
            };
            let of = points.clone().list(asked).await?.into_inner().points;
            ensure!(of.is_empty(), "a point is told of another's machine: {of:?}");
        }
        let asked = machine::ListRequest {
            on: Some(String::from("worker-0")),
            ..Default::default()
        };
        let on = services.machine.clone().list(asked).await?.into_inner();
        ensure!(on.machines.is_empty(), "a worker is told: {on:?}");
        let mut access = services.access.clone();
        answers += &format!("{:?}", access.me(access::MeRequest {}).await?);
        answers += &format!("{:?}", access.list_keys(access::ListKeysRequest::default()).await?);
        let mut cluster = services.cluster.clone();
        answers += &format!("{:?}", cluster.version(cluster::VersionRequest {}).await?);
        for told in foreign.iter().map(String::as_str).chain(["worker-0", "ctl-0"]) {
            ensure!(!answers.contains(told), "{told} is told: {answers}");
        }

        // 4. A crowd at once: one more machine is all it gets.
        let mut copies = Vec::new();
        for _ in 0..6 {
            copies.push(a.copy(&self.source).await?);
        }
        let mut crowd = tokio::task::JoinSet::new();
        for disk in copies.clone() {
            let (services, start) = (a.services.clone(), from(&self.template, &disk));
            crowd.spawn(async move {
                services
                    .machine
                    .clone()
                    .create(machine::CreateRequest {
                        start: Some(model::Start { from: Some(start) }),
                        ..Default::default()
                    })
                    .await
                    .map(|made| (made.into_inner().id, disk))
            });
        }
        let mut got = Vec::new();
        while let Some(one) = crowd.join_next().await {
            match one? {
                Ok(made) => got.push(made),
                Err(status) => ensure!(
                    status.code() == Code::ResourceExhausted
                        && String::from_utf8_lossy(status.details())
                            .contains("virtax.cluster.OverKeyLimit"),
                    "{status:?}"
                ),
            }
        }
        ensure!(got.len() == 1, "{} machines past a limit of one", got.len());

        // 5. Revoked while its command runs: the command's stream ends, and
        // the secret is nobody's.
        let mut running = a
            .opened(&own.machine, "while true; do echo tick; sleep 0.1; done")
            .await?;
        ensure!(running.message().await?.is_some(), "the command never spoke");
        let (pieces, sent) = tokio::sync::mpsc::channel(4);
        let write = fs::WriteStart {
            machine: own.machine.clone(),
            path: b"/late".to_vec(),
            ..Default::default()
        };
        pieces
            .send(fs::WriteRequest {
                request: Some(fs::write_request::Request::Start(write)),
            })
            .await?;
        let mut files = a.services.fs.clone();
        let writing = tokio::spawn(async move {
            files
                .write(tokio_stream::wrappers::ReceiverStream::new(sent))
                .await
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        ensure!(!writing.is_finished(), "the write ended before its end");
        let revoked = Instant::now();
        operator
            .services
            .access
            .clone()
            .revoke_key(access::RevokeKeyRequest { key: a.id.clone() })
            .await?;
        let ended = loop {
            match tokio::time::timeout(Duration::from_secs(10), running.message()).await {
                Err(_) => bail!("the command goes on with a key that is revoked"),
                Ok(Ok(Some(_))) => {}
                Ok(Ok(None)) => bail!("the command ended by itself"),
                Ok(Err(status)) => break status,
            }
        };
        let cut = revoked.elapsed();
        ensure!(ended.code() == Code::PermissionDenied, "{ended:?}");
        let late = tokio::time::timeout(Duration::from_secs(10), writing)
            .await
            .context("a write goes on with a key that is revoked")??;
        ensure!(
            late.is_err_and(|status| status.code() == Code::PermissionDenied),
            "the write was not cut"
        );
        drop(pieces);
        let refused = a.machine(&own.machine).await;
        ensure!(
            refused.is_err_and(|status| status.code() == Code::PermissionDenied),
            "the revoked key still sees"
        );
        ensure!(
            operator.exec(&own.machine, "cat /kept").await? == "a",
            "the operator does not reach what the key left"
        );

        // Away with it, for the next round.
        operator.removed(&own).await?;
        for (machine, disk) in &got {
            operator.running(machine).await?;
            operator
                .removed(&Made {
                    machine: machine.clone(),
                    disk: disk.clone(),
                })
                .await?;
            copies.retain(|copy| copy != disk);
        }
        for disk in &copies {
            operator.disk_removed(disk).await?;
        }
        b.services
            .point
            .clone()
            .remove(point::RemoveRequest { point: of_b.id })
            .await?;
        b.removed(&others).await?;
        operator
            .services
            .access
            .clone()
            .revoke_key(access::RevokeKeyRequest { key: b.id.clone() })
            .await?;
        println!(
            "round {round}: {calls} calls with others' ids told and changed nothing of theirs, {} methods closed by name; the same calls work on its own; 1 of 6 at once let in; a running command cut {} ms after its key was revoked; a machine forked and answering in {} ms; {} s in all",
            closed.len(),
            cut.as_millis(),
            forked.as_millis(),
            began.elapsed().as_secs(),
        );
        Ok(())
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let api: Api = std::env::var("VIRTAX_API")
        .context("VIRTAX_API names the cluster's API")?
        .parse()?;
    let secret = std::env::var("VIRTAX_API_KEY").context("VIRTAX_API_KEY is the operator's key")?;
    let rounds = std::env::args()
        .nth(1)
        .map_or(Ok(1), |rounds| rounds.parse::<u32>())?;
    let mut operator = caller(&api, String::new(), &secret).await?;
    let me = operator
        .services
        .access
        .clone()
        .me(access::MeRequest {})
        .await?
        .into_inner();
    if let Some(access::me_answer::With::Key(key)) = me.with {
        operator.id = key;
    }
    let bench = bench(api, operator).await.context("setting up")?;
    println!("the operator's machine runs, and its point is ready");
    for round in 1..=rounds {
        bench
            .round(round)
            .await
            .with_context(|| format!("round {round}"))?;
    }
    println!("held in each of {rounds} rounds");
    Ok(())
}
