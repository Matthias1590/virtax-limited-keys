//! A limited key over three control nodes whose leader is killed again and
//! again while the key is used on all of them: it is never past its limits,
//! and once it is said to be revoked nothing more is made with it, whichever
//! node is asked and however far behind that node is.

mod common;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tonic::Code;
use tonic::service::interceptor::InterceptedService;
use tonic::transport::{Channel, Endpoint};
use virtax_cluster::apply::limited::MOST_KEYS_UNDER;
use virtax_cluster::proto::{ApiKey, KeyLimits};
use virtax_control_api::access::access_client::AccessClient;
use virtax_control_api::access::{CreateKeyRequest, ListKeysRequest, RevokeKeyRequest};
use virtax_control_api::cluster::NodesRequest;
use virtax_control_api::cluster::cluster_client::ClusterClient;
use virtax_control_api::proof::Proof;
use virtax_control_api::PORT;
use virtax_program::testing::loopback;

const PATIENCE: Duration = Duration::from_secs(60);
const ROUNDS: usize = 6;
/// How many ask with the key at once on each node, and how many keys each of
/// them tries to have: together more than may be made under one key.
const ASKING: usize = 4;
const EACH: usize = 12;

struct Node(Child);

impl Node {
    fn start(config: &Path) -> Self {
        Self(
            Command::new(env!("CARGO_BIN_EXE_virtax-control"))
                .args(["--config", config.to_str().expect("the path is UTF-8")])
                .env("VIRTAX_LOG", "error")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("the control node starts"),
        )
    }

    fn kill(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.kill();
    }
}

fn configure(directory: &Path, addresses: &[Ipv4Addr], at: usize) -> PathBuf {
    let controls: Vec<String> = addresses
        .iter()
        .enumerate()
        .map(|(index, address)| format!("{{ name = \"ctl-{index}\", at = \"{address}\" }}"))
        .collect();
    let config = directory.join(format!("control-{at}.toml"));
    std::fs::write(
        &config,
        format!(
            r#"
            [common]
            controls = [{controls}]
            kek = "kek"
            node_key = "node-key"
            raise_after = 0

            [own]
            name = "ctl-{at}"
            at = "{address}"
            listen = "{address}"
            keep = "{keep}"
            "#,
            controls = controls.join(", "),
            address = addresses[at],
            keep = directory.join(format!("keep-{at}")).display(),
        ),
    )
    .expect("the configuration is written");
    config
}

type Access = AccessClient<InterceptedService<Channel, Proof>>;

fn access(api: &Channel, proof: &Proof) -> Access {
    AccessClient::with_interceptor(api.clone(), proof.clone())
}

/// What `ask` gives of one of the nodes, tried one after another until one
/// that leads answers.
async fn of_any<T, F: Future<Output = Option<T>>>(
    what: &str,
    apis: &[Channel],
    ask: impl Fn(Channel) -> F,
) -> T {
    let started = Instant::now();
    loop {
        for api in apis {
            let asked = tokio::time::timeout(Duration::from_secs(5), ask(api.clone())).await;
            if let Ok(Some(answer)) = asked {
                return answer;
            }
        }
        assert!(started.elapsed() < PATIENCE, "{what}: not in time");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn keys(apis: &[Channel], operator: &Proof) -> Vec<ApiKey> {
    of_any("the keys are listed", apis, |api| async move {
        let listed = access(&api, operator)
            .list_keys(ListKeysRequest::default())
            .await;
        Some(listed.ok()?.into_inner().keys)
    })
    .await
}

fn limits() -> Option<KeyLimits> {
    Some(KeyLimits {
        machines: 1,
        cpus: 1,
        memory: 1 << 30,
        storage: 1 << 30,
        ..Default::default()
    })
}

async fn leader(apis: &[Channel], operator: &Proof, not: Option<usize>) -> usize {
    of_any("a leader is elected", apis, |api| async move {
        let mut cluster = ClusterClient::with_interceptor(api, operator.clone());
        let nodes = cluster.nodes(NodesRequest {}).await.ok()?.into_inner();
        let at: usize = nodes.leader?.strip_prefix("ctl-")?.parse().ok()?;
        (Some(at) != not).then_some(at)
    })
    .await
}

/// What those that ask with the key know in common.
#[derive(Default)]
struct Seen {
    revoked: AtomicBool,
    over: AtomicBool,
    made: AtomicUsize,
    full: AtomicUsize,
    refused_after: AtomicUsize,
}

/// Makes keys under the limited key and revokes them again, as fast as the
/// node answers.
async fn asks(api: Channel, limited: Proof, seen: Arc<Seen>) {
    let mut access = access(&api, &limited);
    let mut own: Vec<String> = Vec::new();
    while !seen.over.load(Ordering::SeqCst) {
        let after = seen.revoked.load(Ordering::SeqCst);
        if own.len() >= EACH {
            let key = own.swap_remove(0);
            let _ = access.revoke_key(RevokeKeyRequest { key }).await;
            continue;
        }
        let asked = access.create_key(CreateKeyRequest {
            limits: limits(),
            ..Default::default()
        });
        match tokio::time::timeout(Duration::from_secs(5), asked).await {
            Ok(Ok(made)) => {
                assert!(!after, "a key was made with one that was revoked");
                seen.made.fetch_add(1, Ordering::SeqCst);
                own.extend(made.into_inner().key.map(|key| key.id));
            }
            Ok(Err(status)) if status.code() == Code::PermissionDenied => {
                let count = match after {
                    true => &seen.refused_after,
                    false => &seen.full,
                };
                count.fetch_add(1, Ordering::SeqCst);
                // Room for another, so that keys are being made all the time.
                match own.pop() {
                    Some(key) => drop(access.revoke_key(RevokeKeyRequest { key }).await),
                    None => tokio::time::sleep(Duration::from_millis(2)).await,
                }
            }
            _ => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_key_makes_nothing_more_while_leaders_come_and_go() {
    let directory = tempfile::tempdir().expect("a directory");
    let [_, b, c, _] = loopback().octets();
    let addresses: Vec<Ipv4Addr> = (10..13).map(|d| Ipv4Addr::new(127, b, c, d)).collect();
    let configs: Vec<PathBuf> = (0..addresses.len())
        .map(|at| configure(directory.path(), &addresses, at))
        .collect();
    let mut nodes: Vec<Node> = configs.iter().map(|config| Node::start(config)).collect();
    let apis: Vec<Channel> = addresses
        .iter()
        .map(|address| {
            let at = SocketAddr::new((*address).into(), PORT);
            Endpoint::from_shared(format!("http://{at}"))
                .expect("an address")
                .connect_timeout(Duration::from_secs(1))
                .connect_lazy()
        })
        .collect();
    let operator = &common::operator(&configs[0]).await;
    for round in 0..ROUNDS {
        let (key, limited) = of_any("a limited key is made", &apis, |api| async move {
            let made = access(&api, operator)
                .create_key(CreateKeyRequest {
                    limits: limits(),
                    ..Default::default()
                })
                .await;
            let made = made.ok()?.into_inner();
            Some((made.key?.id, Proof::new(&made.secret).ok()?))
        })
        .await;
        let seen = Arc::new(Seen::default());
        let mut asking = tokio::task::JoinSet::new();
        for api in &apis {
            for _ in 0..ASKING {
                asking.spawn(asks(api.clone(), limited.clone(), seen.clone()));
            }
        }
        let first = leader(&apis, operator, None).await;
        let started = Instant::now();
        let mut most = 0;
        // Until keys have been made, refused for their number, and made again
        // in the place of others for a while, however busy this machine is.
        while started.elapsed() < Duration::from_millis(1500)
            || (seen.made.load(Ordering::SeqCst) <= MOST_KEYS_UNDER
                && started.elapsed() < PATIENCE)
        {
            let all = keys(&apis, operator).await;
            let under = all.iter().filter(|one| one.parent.as_ref() == Some(&key));
            most = most.max(under.count());
            assert!(most <= MOST_KEYS_UNDER, "round {round}: {most}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // The leader goes a different while before the key is revoked each
        // time, and in half of the rounds just after it was asked to.
        let revoked = async {
            of_any("the key is revoked", &apis, |api| {
                let key = key.clone();
                async move {
                    let asked = access(&api, operator)
                        .revoke_key(RevokeKeyRequest { key })
                        .await;
                    match asked {
                        Ok(_) => Some(()),
                        // The answer was lost with the leader that agreed it.
                        Err(status) if status.code() == Code::NotFound => Some(()),
                        Err(_) => None,
                    }
                }
            })
            .await;
            seen.revoked.store(true, Ordering::SeqCst);
        };
        let killed = async {
            tokio::time::sleep(Duration::from_millis([0, 1, 2, 4, 8, 16][round % 6])).await;
            nodes[first].kill();
        };
        tokio::join!(killed, revoked);
        let second = leader(&apis, operator, Some(first)).await;
        nodes[first] = Node::start(&configs[first]);
        tokio::time::sleep(Duration::from_secs(1)).await;
        seen.over.store(true, Ordering::SeqCst);
        while let Some(asked) = asking.join_next().await {
            asked.expect("nothing was made with a revoked key");
        }
        let left = keys(&apis, operator).await;
        assert!(
            left.iter().all(|one| one.id != key && one.parent.is_none()),
            "round {round}: {left:?}"
        );
        let count = |count: &AtomicUsize| count.load(Ordering::SeqCst);
        eprintln!(
            "round {round}: ctl-{first} killed, ctl-{second} leads; {} keys made and {most} at most at once, {} refused before the key was revoked, {} after",
            count(&seen.made),
            count(&seen.full),
            count(&seen.refused_after)
        );
        assert!(count(&seen.made) > MOST_KEYS_UNDER);
        assert!(most > MOST_KEYS_UNDER / 2 && count(&seen.full) > 0);
        assert!(count(&seen.refused_after) > 0);
    }
}
