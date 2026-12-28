use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::SystemTime;

use sha2::{Digest, Sha256};
use tonic::codegen::http;
use tower::{Layer, Service};
use virtax_cluster::state::{Sessions, State};
use virtax_control_api::access::Unproven;
use virtax_control_api::proof::FOR_MACHINE;

use crate::api::Api;
use crate::failure;

const OPEN: [&str; 6] = [
    "/virtax.control.cluster.Cluster/Leadership",
    "/virtax.control.access.Access/Provider",
    "/virtax.control.access.Access/Begin",
    "/virtax.control.access.Access/Finish",
    "/virtax.control.access.Access/Pair",
    "/virtax.control.access.Access/Paired",
];

pub const OPERATOR: &str = "operator";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum With {
    Session(Vec<u8>),
    Key(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub person: String,
    pub with: With,
    /// Whether it is a key with limits (`crate::limited`).
    pub limited: bool,
}

pub fn hash(proof: &str) -> Vec<u8> {
    Sha256::digest(proof.as_bytes()).to_vec()
}

fn later(time: Option<&prost_types::Timestamp>, now: SystemTime) -> bool {
    time.is_none_or(|time| SystemTime::try_from(*time).is_ok_and(|time| time > now))
}

pub fn caller(state: &State, proof: Option<&str>) -> Option<Caller> {
    let now = SystemTime::now();
    let proof = proof?;
    let hashed = hash(proof);
    if let Some(session) = state
        .table::<Sessions>()
        .get(&hashed)
        .filter(|session| later(session.until.as_ref(), now))
    {
        return Some(Caller {
            person: session
                .person
                .as_ref()
                .map(|person| person.id.clone())
                .unwrap_or_default(),
            with: With::Session(hashed),
            limited: false,
        });
    }
    state
        .in_taken_order::<virtax_cluster::state::Keys>(
            state.table::<virtax_cluster::state::Keys>().hashed(&hashed),
        )
        .into_iter()
        .filter_map(|kept| kept.key.as_ref())
        .find(|key| later(key.expires.as_ref(), now))
        .map(|key| Caller {
            person: key.of.clone(),
            with: With::Key(key.id.clone()),
            limited: key.limits.is_some(),
        })
}

/// `caller` as one that calls for `machine`: with the limited key that
/// machine was made with, so that whoever acts for many machines can do for
/// each what that machine's key may and nothing else. A limited key acts so
/// for the machines it reaches alone, and only the operator for those of
/// other people.
fn for_machine(state: &State, caller: &Caller, machine: &str) -> Option<Caller> {
    use virtax_cluster::apply::limited;
    let own = match self::limited(caller) {
        None => true,
        Some(key) => limited::reach(state, &key).is_some_and(|reach| reach.owns(machine)),
    };
    let key = limited::owner(state, machine)
        .filter(|key| key.of == caller.person || caller.person == OPERATOR)
        .filter(|key| own && later(key.expires.as_ref(), SystemTime::now()))?;
    Some(Caller {
        person: key.of.clone(),
        with: With::Key(key.id.clone()),
        limited: true,
    })
}

fn of_no_key() -> tonic::Status {
    tonic::Status::permission_denied(
        "the machine this is asked for was made with no limited key this caller may act for",
    )
}

pub fn unproven() -> tonic::Status {
    failure::failure(
        tonic::Code::PermissionDenied,
        "the call does not prove who is calling",
        "virtax.control.access.Unproven",
        &Unproven {},
    )
}

pub fn of<T>(request: &tonic::Request<T>) -> Result<Caller, tonic::Status> {
    request
        .extensions()
        .get::<Caller>()
        .cloned()
        .ok_or_else(unproven)
}

type StateOf =
    std::sync::Arc<dyn Fn() -> std::sync::Arc<virtax_cluster::state::State> + Send + Sync>;

#[derive(Clone)]
pub struct Gate {
    state: StateOf,
    watch: crate::limited::Watch,
}

impl Gate {
    pub fn new(api: Api) -> Self {
        Self {
            watch: crate::limited::watch(api.clone()),
            state: std::sync::Arc::new(move || api.state()),
        }
    }
}

impl<S> Layer<S> for Gate {
    type Service = Gated<S>;

    fn layer(&self, inner: S) -> Gated<S> {
        Gated {
            inner,
            gate: self.clone(),
        }
    }
}

#[derive(Clone)]
pub struct Gated<S> {
    inner: S,
    gate: Gate,
}

impl<S: tonic::server::NamedService> tonic::server::NamedService for Gated<S> {
    const NAME: &'static str = S::NAME;
}

type Answer<R, E> = Pin<Box<dyn Future<Output = Result<R, E>> + Send>>;

impl<S, B, ResBody> Service<http::Request<B>> for Gated<S>
where
    S: Service<http::Request<B>, Response = http::Response<ResBody>> + Clone + Send + 'static,
    S::Future: Send + 'static,
    B: From<tonic::body::Body>
        + tonic::codegen::Body<Data = tonic::codegen::Bytes, Error: Into<tonic::codegen::StdError>>
        + Send
        + 'static,
    ResBody: From<tonic::body::Body>
        + tonic::codegen::Body<Data = tonic::codegen::Bytes, Error = tonic::Status>
        + Send
        + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Answer<S::Response, S::Error>;

    fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(context)
    }

    fn call(&mut self, mut request: http::Request<B>) -> Self::Future {
        let open = OPEN.contains(&request.uri().path());
        let proof = request
            .headers()
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .filter(|proof| !proof.is_empty())
            .map(str::to_owned);
        let mut found = caller(&(self.gate.state)(), proof.as_deref());
        if let Some(machine) = request.headers().get(FOR_MACHINE)
            && !open
            && let Some(caller) = &found
        {
            found = machine
                .to_str()
                .ok()
                .and_then(|machine| for_machine(&(self.gate.state)(), caller, machine));
            if found.is_none() {
                let refused = refused(request.uri().path(), &of_no_key());
                return Box::pin(async move { Ok(refused) });
            }
        }
        // What needs no proof does the same for everyone, whatever they show.
        let limited = found.as_ref().filter(|_| !open).and_then(limited);
        if let Some(key) = &limited
            && !crate::limited::LET_IN.contains(&request.uri().path())
        {
            let refused = refused(
                request.uri().path(),
                &crate::limited::not_for(key, request.uri().path()),
            );
            return Box::pin(async move { Ok(refused) });
        }
        match found {
            Some(caller) => {
                request.extensions_mut().insert(caller);
                request
                    .extensions_mut()
                    .insert(virtax_program::telemetry::grpc::TrustedTrace);
            }
            None if open => {}
            None => {
                let refused = refused(request.uri().path(), &unproven());
                return Box::pin(async move { Ok(refused) });
            }
        }
        let mut inner = self.inner.clone();
        std::mem::swap(&mut inner, &mut self.inner);
        match limited {
            None => Box::pin(inner.call(request)),
            Some(key) => {
                let mut ended = (self.gate.watch)(key.clone());
                let asks = (self.gate.watch)(key.clone());
                let path = request.uri().path().to_owned();
                let request = request.map(|body| {
                    B::from(tonic::body::Body::new(crate::limited::Asks::new(
                        body, asks,
                    )))
                });
                Box::pin(crate::limited::with(key, async move {
                    let answer = tokio::select! {
                        answer = inner.call(request) => answer?,
                        () = &mut ended => return Ok(refused(&path, &unproven())),
                    };
                    if let Some(status) = tonic::Status::from_header_map(answer.headers())
                        && status.code() != tonic::Code::Ok
                    {
                        return Ok(crate::limited::told(status).into_http().map(ResBody::from));
                    }
                    Ok(answer.map(|body| {
                        ResBody::from(tonic::body::Body::new(crate::limited::Until::new(
                            body, ended,
                        )))
                    }))
                }))
            }
        }
    }
}

/// The limited key `caller` calls with, if it does.
fn limited(caller: &Caller) -> Option<String> {
    match &caller.with {
        With::Key(key) if caller.limited => Some(key.clone()),
        With::Key(_) | With::Session(_) => None,
    }
}

/// The answer to a call of `path` refused here with `why`, counted as every
/// call answered is.
fn refused<ResBody: From<tonic::body::Body>>(
    path: &str,
    why: &tonic::Status,
) -> http::Response<ResBody> {
    virtax_program::telemetry::grpc::record_server_metrics(
        virtax_program::telemetry::grpc::Rpc::recognise(virtax_control_api::METHODS, path),
        why.code() as i32,
        0.0,
    );
    why.clone().into_http().map(ResBody::from)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use virtax_cluster::proto::KeptSession;

    use super::*;

    fn gate() -> Gate {
        Gate {
            watch: Arc::new(|_| Box::pin(std::future::pending())),
            state: Arc::new(|| {
                let mut state = State::default();
                let Ok(_) = state.put::<Sessions>(KeptSession {
                    hash: hash("signed-in"),
                    ..Default::default()
                });
                Arc::new(state)
            }),
        }
    }

    async fn trusted(path: &str, proof: Option<&str>) -> Option<bool> {
        let seen = Arc::new(Mutex::new(None));
        let saw = Arc::clone(&seen);
        let inner = tower::service_fn(move |request: http::Request<tonic::body::Body>| {
            *saw.lock().unwrap() = Some(
                request
                    .extensions()
                    .get::<virtax_program::telemetry::grpc::TrustedTrace>()
                    .is_some(),
            );
            async {
                Ok::<_, std::convert::Infallible>(http::Response::new(tonic::body::Body::empty()))
            }
        });
        let mut request = http::Request::builder().uri(path).header(
            "traceparent",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        );
        if let Some(proof) = proof {
            request = request.header("authorization", format!("Bearer {proof}"));
        }
        let request = request.body(tonic::body::Body::empty()).unwrap();
        let _ = gate().layer(inner).call(request).await;
        *seen.lock().unwrap()
    }

    /// A state with keys of one secret, made in this order, each with when it
    /// expires in seconds since the epoch (`None`: never).
    fn keyed(keys: &[(&str, &str, Option<i64>)]) -> State {
        let mut state = State::default();
        for (id, of, expires) in keys {
            let Ok(_) = state.put::<virtax_cluster::state::Keys>(virtax_cluster::proto::KeptKey {
                key: Some(virtax_cluster::proto::ApiKey {
                    id: String::from(*id),
                    of: String::from(*of),
                    expires: expires.map(|seconds| prost_types::Timestamp { seconds, nanos: 0 }),
                    ..Default::default()
                }),
                hash: hash("shared"),
                owns: Vec::new(),
                left: Vec::new(),
            });
        }
        state
    }

    fn signed_in_with(state: &State) -> Option<(String, String)> {
        let caller = caller(state, Some("shared"))?;
        match caller.with {
            With::Key(key) => Some((caller.person, key)),
            With::Session(_) => None,
        }
    }

    /// Of keys whose secrets hash alike, a caller is signed in with the
    /// first made that has not expired, whatever their ids.
    #[test]
    fn a_caller_is_signed_in_with_the_first_unexpired_key_of_its_secret() {
        let both = keyed(&[("key-b", "bea", None), ("key-a", "ann", None)]);
        assert_eq!(
            signed_in_with(&both),
            Some((String::from("bea"), String::from("key-b")))
        );
        let first_expired = keyed(&[("key-b", "bea", Some(1)), ("key-a", "ann", None)]);
        assert_eq!(
            signed_in_with(&first_expired),
            Some((String::from("ann"), String::from("key-a")))
        );
        let none = keyed(&[("key-b", "bea", Some(1)), ("key-a", "ann", Some(2))]);
        assert_eq!(signed_in_with(&none), None);
    }

    #[tokio::test]
    async fn only_an_authenticated_call_has_its_trace_context_trusted() {
        const DISK: &str = "/virtax.control.disk.Disk/List";
        const OPEN: &str = "/virtax.control.access.Access/Begin";
        assert_eq!(trusted(DISK, Some("signed-in")).await, Some(true));
        assert_eq!(trusted(DISK, None).await, None, "refused before the API");
        assert_eq!(
            trusted(DISK, Some("forged")).await,
            None,
            "refused before the API"
        );
        assert_eq!(trusted(OPEN, None).await, Some(false));
        assert_eq!(trusted(OPEN, Some("forged")).await, Some(false));
        assert_eq!(trusted(OPEN, Some("signed-in")).await, Some(true));
    }

    /// A gate for the limited key `limited`, whose end is said by the caller.
    fn ending() -> (Gate, Arc<tokio::sync::Semaphore>) {
        let over = Arc::new(tokio::sync::Semaphore::new(0));
        let ends = Arc::clone(&over);
        let gate = Gate {
            watch: Arc::new(move |_| {
                let ends = Arc::clone(&ends);
                Box::pin(async move {
                    let _ = ends.acquire().await;
                })
            }),
            state: Arc::new(|| {
                let mut state = State::default();
                let Ok(_) =
                    state.put::<virtax_cluster::state::Keys>(virtax_cluster::proto::KeptKey {
                        key: Some(virtax_cluster::proto::ApiKey {
                            id: String::from("limited"),
                            limits: Some(virtax_cluster::proto::KeyLimits::default()),
                            ..Default::default()
                        }),
                        hash: hash("limited"),
                        owns: Vec::new(),
                        left: Vec::new(),
                    });
                Arc::new(state)
            }),
        };
        (gate, over)
    }

    fn exec(body: tonic::body::Body) -> http::Request<tonic::body::Body> {
        http::Request::builder()
            .uri("/virtax.control.inside.Inside/Exec")
            .header("authorization", "Bearer limited")
            .body(body)
            .unwrap()
    }

    /// A state with a key without limits, `all`, the limited keys `a` and `b`,
    /// `under` made with `a`, and a machine of each.
    fn owning() -> State {
        let mut state = State::default();
        for (id, parent) in [("all", None), ("a", None), ("b", None), ("under", Some("a"))] {
            let Ok(_) = state.put::<virtax_cluster::state::Keys>(virtax_cluster::proto::KeptKey {
                key: Some(virtax_cluster::proto::ApiKey {
                    id: String::from(id),
                    of: String::from("ann"),
                    limits: (id != "all").then(Default::default),
                    parent: parent.map(String::from),
                    expires: (id == "b").then_some(prost_types::Timestamp {
                        seconds: 1,
                        nanos: 0,
                    }),
                    ..Default::default()
                }),
                hash: hash(id),
                owns: vec![format!("machine-{id}")],
                left: vec![format!("left-to-{id}")],
            });
        }
        state
    }

    #[test]
    fn a_call_for_a_machine_is_made_with_the_key_the_machine_was_made_with() {
        let state = owning();
        let with = |key: &str, machine: &str| {
            let caller = caller(&state, Some(key)).expect("a key");
            for_machine(&state, &caller, machine).map(|caller| {
                assert!(caller.limited);
                caller.with
            })
        };
        let key = |id: &str| Some(With::Key(String::from(id)));
        assert_eq!(with("all", "machine-a"), key("a"));
        assert_eq!(with("all", "machine-under"), key("under"));
        assert_eq!(with("all", "machine-all"), None, "made with no limited key");
        assert_eq!(with("all", "machine-b"), None, "made with one that expired");
        assert_eq!(with("all", "nothing"), None);
        assert_eq!(with("all", "left-to-a"), None, "its own key was revoked");
        let bob = Caller {
            person: String::from("bob"),
            with: With::Session(Vec::new()),
            limited: false,
        };
        assert_eq!(for_machine(&state, &bob, "machine-a"), None, "ann's");
        let operator = Caller {
            person: String::from(OPERATOR),
            ..bob
        };
        assert!(for_machine(&state, &operator, "machine-a").is_some());
        assert_eq!(with("a", "machine-a"), key("a"));
        assert_eq!(with("a", "machine-under"), key("under"));
        assert_eq!(with("under", "machine-a"), None, "its parent's machine");
    }

    #[tokio::test]
    async fn a_call_not_answered_yet_ends_with_its_limited_key() {
        let (gate, over) = ending();
        let inner = tower::service_fn(|_: http::Request<tonic::body::Body>| {
            std::future::pending::<
                Result<http::Response<tonic::body::Body>, std::convert::Infallible>,
            >()
        });
        let answer = tokio::spawn(gate.layer(inner).call(exec(tonic::body::Body::empty())));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!answer.is_finished());
        over.close();
        let answer = answer.await.unwrap().unwrap();
        let status = tonic::Status::from_header_map(answer.headers()).unwrap();
        assert_eq!(status.code(), tonic::Code::PermissionDenied);
    }

    /// A caller that stops reading its answer has it polled no more: what it
    /// still sends must not go on for that.
    #[tokio::test]
    async fn what_a_limited_key_sends_ends_with_it_though_nobody_reads_the_answer() {
        use http_body_util::BodyExt;
        let (gate, over) = ending();
        let (said, mut told) = tokio::sync::mpsc::channel(1);
        let inner = tower::service_fn(move |request: http::Request<tonic::body::Body>| {
            let said = said.clone();
            tokio::spawn(async move {
                let mut asks = request.into_body();
                while let Some(Ok(_)) = asks.frame().await {}
                let _ = said.send(()).await;
            });
            async {
                Ok::<_, std::convert::Infallible>(http::Response::new(tonic::body::Body::empty()))
            }
        });
        let endless = http_body_util::StreamBody::new(tokio_stream::pending::<
            Result<http_body::Frame<tonic::codegen::Bytes>, tonic::Status>,
        >());
        let unread = gate
            .layer(inner)
            .call(exec(tonic::body::Body::new(endless)))
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(told.try_recv().is_err());
        over.close();
        tokio::time::timeout(std::time::Duration::from_secs(5), told.recv())
            .await
            .expect("what is asked ends")
            .unwrap();
        drop(unread);
    }
}
