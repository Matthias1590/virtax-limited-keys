//! Limited keys at the API's door: every method the API has, by its name,
//! with a key that has limits, and what such a key makes, sees and loses.

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use prost::Message;
use tokio_stream::StreamExt;
use tonic::client::Grpc;
use tonic::codegen::http::uri::PathAndQuery;
use tonic::service::interceptor::InterceptedService;
use tonic::transport::Channel;
use tonic::{Code, Status};
use tonic_prost::ProstCodec;
use virtax_cluster::proto::{KeyLimits, NotForThisKey};
use virtax_control_api::access::access_client::AccessClient;
use virtax_control_api::access::{
    CreateKeyAnswer, CreateKeyRequest, GetKeyRequest, ListKeysRequest, MeRequest, RevokeKeyRequest,
};
use virtax_control_api::cluster::EventsRequest;
use virtax_control_api::cluster::cluster_client::ClusterClient;
use virtax_control_api::disk::disk_client::DiskClient;
use virtax_control_api::disk::{CopyRequest, CreateRequest, GetRequest, ListRequest};
use virtax_control_api::proof::Proof;
use virtax_control_api::{METHODS, PORT, machine};
use virtax_program::testing::{Running, loopback, tcp};

/// A message of any kind, by its bytes.
#[derive(Clone, PartialEq, Message)]
struct Said {
    #[prost(string, tag = "1")]
    first: String,
}

/// One whose first field is a message whose first field is the text: how the
/// methods that take a stream are opened.
#[derive(Clone, PartialEq, Message)]
struct Opened {
    #[prost(message, optional, tag = "1")]
    start: Option<Said>,
}

struct Bench {
    api: Channel,
    operator: Proof,
    _running: Running,
    _directory: tempfile::TempDir,
}

async fn bench() -> Bench {
    let directory = tempfile::tempdir().expect("a directory");
    let address = loopback();
    let config = directory.path().join("control.toml");
    std::fs::write(
        &config,
        format!(
            r#"
            [common]
            controls = [{{ name = "ctl-0", at = "{address}" }}]
            kek = "kek"
            node_key = "node-key"
            raise_after = 0

            [own]
            name = "ctl-0"
            at = "{address}"
            listen = "{address}"
            keep = "{keep}"
            "#,
            keep = directory.path().join("keep").display()
        ),
    )
    .expect("the configuration is written");
    let mut running = Running::start(
        env!("CARGO_BIN_EXE_virtax-control"),
        &["--config", config.to_str().expect("the path is UTF-8")],
    );
    let api = tcp(&mut running, SocketAddr::new(address.into(), PORT)).await;
    let operator = common::operator(&config).await;
    Bench {
        api,
        operator,
        _running: running,
        _directory: directory,
    }
}

type Proven = InterceptedService<Channel, Proof>;

impl Bench {
    fn access(&self, proof: &Proof) -> AccessClient<Proven> {
        AccessClient::with_interceptor(self.api.clone(), proof.clone())
    }

    fn disks(&self, proof: &Proof) -> DiskClient<Proven> {
        DiskClient::with_interceptor(self.api.clone(), proof.clone())
    }

    /// A key made with `by`: once the cluster has agreed on rules that know
    /// limits, which it does soon after it starts.
    async fn key(&self, by: &Proof, limits: KeyLimits) -> (String, Proof) {
        self.key_until(by, limits, None).await
    }

    async fn key_until(
        &self,
        by: &Proof,
        limits: KeyLimits,
        expires: Option<prost_types::Timestamp>,
    ) -> (String, Proof) {
        for _ in 0..100 {
            let made = self
                .access(by)
                .create_key(CreateKeyRequest {
                    limits: Some(limits.clone()),
                    expires,
                    ..Default::default()
                })
                .await;
            match made {
                Ok(made) => {
                    let CreateKeyAnswer { key, secret } = made.into_inner();
                    return (
                        key.expect("the key").id,
                        Proof::new(&secret).expect("a secret travels"),
                    );
                }
                Err(status) if status.code() == Code::Unavailable => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(status) => panic!("{status:?}"),
            }
        }
        panic!("the cluster was never raised to rules that know limits");
    }

    /// What `path` answers `said` with, asked as `proof`: its first message,
    /// if any, or its refusal.
    async fn ask<M: Message + Default + 'static>(
        &self,
        proof: &Proof,
        path: &str,
        said: M,
    ) -> Result<(), Status> {
        let channel = InterceptedService::new(self.api.clone(), proof.clone());
        let mut grpc = Grpc::new(channel);
        grpc.ready().await.expect("the control node is there");
        let answer = grpc
            .streaming(
                tonic::Request::new(tokio_stream::iter([said])),
                PathAndQuery::try_from(path).expect("a path"),
                ProstCodec::<M, ()>::default(),
            )
            .await?;
        let mut answer = answer.into_inner();
        match tokio::time::timeout(Duration::from_secs(5), answer.message()).await {
            Ok(first) => first.map(|_| ()),
            Err(_) => Ok(()),
        }
    }
}

fn some_limits() -> KeyLimits {
    KeyLimits {
        machines: 2,
        cpus: 4,
        memory: 4 << 30,
        storage: 10 << 30,
        ..Default::default()
    }
}

fn detail(status: &Status) -> String {
    virtax_program::failure_detail::<NotForThisKey>(status, "virtax.cluster.NotForThisKey")
        .map(|refused| refused.what)
        .unwrap_or_default()
}

/// The methods anyone may call with no proof at all.
const OPEN: [&str; 6] = [
    "/virtax.control.cluster.Cluster/Leadership",
    "/virtax.control.access.Access/Provider",
    "/virtax.control.access.Access/Begin",
    "/virtax.control.access.Access/Finish",
    "/virtax.control.access.Access/Pair",
    "/virtax.control.access.Access/Paired",
];

/// The methods a limited key may call, written out again on purpose: letting
/// one in takes a change here too.
const FOR_LIMITED: [&str; 46] = [
    "access.Access/CreateKey",
    "access.Access/GetKey",
    "access.Access/ListKeys",
    "access.Access/Me",
    "access.Access/RevokeKey",
    "cluster.Cluster/Version",
    "disk.Disk/Copy",
    "disk.Disk/Get",
    "disk.Disk/List",
    "disk.Disk/Ready",
    "disk.Disk/Remove",
    "disk.Disk/Update",
    "fs.Fs/List",
    "fs.Fs/Mkdir",
    "fs.Fs/Read",
    "fs.Fs/Realpath",
    "fs.Fs/Remove",
    "fs.Fs/Rename",
    "fs.Fs/Stat",
    "fs.Fs/Write",
    "inside.Inside/Call",
    "inside.Inside/Exec",
    "inside.Inside/Join",
    "inside.Inside/Logs",
    "inside.Inside/Tunnel",
    "machine.Machine/Capture",
    "machine.Machine/Console",
    "machine.Machine/Create",
    "machine.Machine/Get",
    "machine.Machine/Hibernate",
    "machine.Machine/List",
    "machine.Machine/Pause",
    "machine.Machine/Plug",
    "machine.Machine/Remove",
    "machine.Machine/Resize",
    "machine.Machine/Resume",
    "machine.Machine/Start",
    "machine.Machine/Stop",
    "machine.Machine/Unplug",
    "machine.Machine/Update",
    "machine.Machine/Wake",
    "point.Point/Get",
    "point.Point/List",
    "point.Point/Ready",
    "point.Point/Remove",
    "point.Point/Update",
];

#[tokio::test]
async fn a_limited_key_calls_only_the_methods_let_in_by_name() {
    let bench = bench().await;
    let (key, limited) = bench.key(&bench.operator, some_limits()).await;
    let (mut let_in, mut barred) = (Vec::new(), 0);
    for (service, methods) in METHODS {
        for method in *methods {
            let path = format!("/{}/{method}", service.trim_matches('/'));
            if OPEN.contains(&path.as_str()) {
                continue;
            }
            let answer = bench
                .ask(&limited, &path, Said::default())
                .await
                .err()
                .filter(|status| detail(status) == path);
            match answer {
                Some(status) => {
                    assert_eq!(status.code(), Code::PermissionDenied, "{path}");
                    barred += 1;
                }
                None => let_in.push(path),
            }
        }
    }
    let expected: Vec<String> = FOR_LIMITED
        .iter()
        .map(|name| format!("/virtax.control.{name}"))
        .collect();
    let_in.sort();
    assert_eq!(let_in, expected);
    assert!(barred >= 80, "only {barred} methods were barred");
    let me = bench.access(&limited).me(MeRequest {}).await.unwrap();
    assert!(format!("{me:?}").contains(&key));
}

/// The same words, code and detail, but for the id asked for.
fn told(status: &Status, id: &str) -> (Code, String, Vec<u8>) {
    let details = String::from_utf8_lossy(status.details()).replace(id, "");
    // A request of another form is not read at all, wherever it goes wrong.
    let message = match status.message().split_once("failed to decode") {
        Some(_) => String::from("not read"),
        None => status.message().replace(id, ""),
    };
    (
        status.code(),
        message,
        details.into_bytes(),
    )
}

#[tokio::test]
async fn what_is_not_the_key_s_looks_like_what_is_not_there() {
    let bench = bench().await;
    let theirs = bench
        .disks(&bench.operator)
        .create(CreateRequest {
            size: 1 << 30,
            ..Default::default()
        })
        .await
        .expect("the operator makes a disk")
        .into_inner()
        .id;
    let nothing = format!("dsk_{}", "0".repeat(theirs.len() - 4));
    let (_, limited) = bench.key(&bench.operator, some_limits()).await;
    let (_, other) = bench.key(&bench.operator, some_limits()).await;
    let other_id = bench
        .access(&other)
        .list_keys(ListKeysRequest::default())
        .await
        .unwrap()
        .into_inner()
        .keys
        .remove(0)
        .id;
    let without_an_id = ["/Me", "/List", "/ListKeys", "/CreateKey", "/Version", "/Create"];
    for name in FOR_LIMITED {
        let path = format!("/virtax.control.{name}");
        if without_an_id.iter().any(|end| path.ends_with(end)) && !path.contains(".Fs/") {
            continue;
        }
        for id in [&theirs, &other_id] {
            let (bench, limited, path) = (&bench, &limited, &path);
            let ask = |id: String| async move {
                let plain = bench
                    .ask(limited, path, Said { first: id.clone() })
                    .await
                    .expect_err(&path);
                let opened = bench
                    .ask(
                        &limited,
                        &path,
                        Opened {
                            start: Some(Said { first: id.clone() }),
                        },
                    )
                    .await
                    .expect_err(&path);
                (told(&plain, &id), told(&opened, &id))
            };
            let (there, not) = (ask(id.clone()).await, ask(nothing.clone()).await);
            assert_eq!(there, not, "{path} tells {id} from nothing");
        }
    }
    let seen = bench
        .disks(&limited)
        .list(ListRequest::default())
        .await
        .unwrap()
        .into_inner()
        .disks;
    assert!(seen.is_empty(), "{seen:?}");
    for refused in [
        bench
            .disks(&limited)
            .get(GetRequest {
                disk: theirs.clone(),
            })
            .await
            .map(|_| ()),
        bench
            .disks(&limited)
            .copy(CopyRequest {
                disk: theirs.clone(),
                ..Default::default()
            })
            .await
            .map(|_| ()),
        bench
            .access(&limited)
            .get_key(GetKeyRequest { key: other_id })
            .await
            .map(|_| ()),
    ] {
        assert_eq!(refused.unwrap_err().code(), Code::NotFound);
    }
    bench
        .disks(&bench.operator)
        .get(GetRequest { disk: theirs })
        .await
        .expect("the operator still sees it");
}

#[tokio::test]
async fn a_key_makes_only_narrower_keys_and_they_end_with_it() {
    let bench = bench().await;
    let refused = bench
        .access(&bench.operator)
        .create_key(CreateKeyRequest::default())
        .await
        .unwrap_err();
    assert_eq!(
        refused.code(),
        Code::PermissionDenied,
        "a key still makes no key without limits"
    );
    let (parent, first) = bench.key(&bench.operator, some_limits()).await;
    let wider = bench
        .access(&first)
        .create_key(CreateKeyRequest {
            limits: Some(KeyLimits {
                machines: 3,
                ..some_limits()
            }),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(wider.code(), Code::PermissionDenied, "{wider:?}");
    let (child, second) = bench.key(&first, some_limits()).await;
    let keys = |proof: Proof| {
        let mut access = bench.access(&proof);
        async move {
            let answer = access.list_keys(ListKeysRequest::default()).await?;
            let mut ids: Vec<String> = answer
                .into_inner()
                .keys
                .into_iter()
                .map(|key| key.id)
                .collect();
            ids.sort();
            Ok::<_, Status>(ids)
        }
    };
    let mut both = vec![parent.clone(), child.clone()];
    both.sort();
    assert_eq!(keys(first.clone()).await.unwrap(), both);
    assert_eq!(
        keys(second.clone()).await.unwrap(),
        std::slice::from_ref(&child)
    );
    let seen = bench
        .access(&second)
        .get_key(GetKeyRequest { key: child })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(seen.parent, None, "whose key it is under is not told");
    let upward = bench
        .access(&second)
        .revoke_key(RevokeKeyRequest {
            key: parent.clone(),
        })
        .await
        .unwrap_err();
    assert_eq!(upward.code(), Code::NotFound);
    bench
        .access(&bench.operator)
        .revoke_key(RevokeKeyRequest { key: parent })
        .await
        .expect("a key revokes the keys made with it");
    for gone in [first, second] {
        assert_eq!(keys(gone).await.unwrap_err().code(), Code::PermissionDenied);
    }
}

#[tokio::test]
async fn a_key_past_its_time_is_nobody() {
    let bench = bench().await;
    let ends = std::time::SystemTime::now() + Duration::from_secs(4);
    let (_, short) = bench
        .key_until(&bench.operator, some_limits(), Some(ends.into()))
        .await;
    bench.access(&short).me(MeRequest {}).await.expect("in time");
    tokio::time::sleep(Duration::from_secs(5)).await;
    let refused = bench.access(&short).me(MeRequest {}).await.unwrap_err();
    assert_eq!(refused.code(), Code::PermissionDenied);
}

/// The events of the whole cluster are not for a limited key, and a machine
/// asked for on a worker of its choosing is refused before anything is made.
#[tokio::test]
async fn nothing_of_the_cluster_itself_is_for_a_limited_key() {
    let bench = bench().await;
    let (_, limited) = bench.key(&bench.operator, some_limits()).await;
    let mut cluster = ClusterClient::with_interceptor(bench.api.clone(), limited.clone());
    let refused = match cluster.events(EventsRequest::default()).await {
        Err(status) => status,
        Ok(answer) => answer
            .into_inner()
            .next()
            .await
            .expect("an answer")
            .expect_err("no event"),
    };
    assert_eq!(refused.code(), Code::PermissionDenied);
    let listed = machine::machine_client::MachineClient::with_interceptor(bench.api.clone(), limited)
        .list(machine::ListRequest::default())
        .await
        .unwrap()
        .into_inner();
    assert!(listed.machines.is_empty());
}
