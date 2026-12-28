//! What a call made with a limited key (`virtax_cluster::apply::limited`)
//! may do here, before anything is agreed. The cluster judges each change by
//! the key's limits as it applies it; this is for the rest: what a call
//! reads, what it reaches inside machines, and how long it goes on.
//!
//! A limited key calls only the methods [`LET_IN`] names, so that a method
//! added later is not for limited keys until it is let in. While such a call
//! is answered its key is known to everything the answer awaits ([`key`]),
//! and every change it proposes is asked for with the key.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime};

use tonic::codegen::{Body, Bytes};
use tonic::{Code, Status};
use virtax_cluster::apply::limited::{Reach, limits, reach, under};
use virtax_cluster::proto::{ByKey, Change, NotForThisKey, change};
use virtax_cluster::state::{Keys, State};

use crate::api::Api;
use crate::failure;

/// The methods a limited key may call. Each keeps to what the key reaches:
/// by what it proposes, by [`Api::reached`], or by listing with [`Reached`].
pub const LET_IN: &[&str] = &[
    "/virtax.control.access.Access/CreateKey",
    "/virtax.control.access.Access/GetKey",
    "/virtax.control.access.Access/ListKeys",
    "/virtax.control.access.Access/Me",
    "/virtax.control.access.Access/RevokeKey",
    "/virtax.control.cluster.Cluster/Version",
    "/virtax.control.disk.Disk/Copy",
    "/virtax.control.disk.Disk/Get",
    "/virtax.control.disk.Disk/List",
    "/virtax.control.disk.Disk/Ready",
    "/virtax.control.disk.Disk/Remove",
    "/virtax.control.disk.Disk/Update",
    "/virtax.control.fs.Fs/List",
    "/virtax.control.fs.Fs/Mkdir",
    "/virtax.control.fs.Fs/Read",
    "/virtax.control.fs.Fs/Realpath",
    "/virtax.control.fs.Fs/Remove",
    "/virtax.control.fs.Fs/Rename",
    "/virtax.control.fs.Fs/Stat",
    "/virtax.control.fs.Fs/Write",
    "/virtax.control.inside.Inside/Call",
    "/virtax.control.inside.Inside/Exec",
    "/virtax.control.inside.Inside/Join",
    "/virtax.control.inside.Inside/Logs",
    "/virtax.control.inside.Inside/Tunnel",
    "/virtax.control.machine.Machine/Capture",
    "/virtax.control.machine.Machine/Console",
    "/virtax.control.machine.Machine/Create",
    "/virtax.control.machine.Machine/Get",
    "/virtax.control.machine.Machine/Hibernate",
    "/virtax.control.machine.Machine/List",
    "/virtax.control.machine.Machine/Pause",
    "/virtax.control.machine.Machine/Plug",
    "/virtax.control.machine.Machine/Remove",
    "/virtax.control.machine.Machine/Resize",
    "/virtax.control.machine.Machine/Resume",
    "/virtax.control.machine.Machine/Start",
    "/virtax.control.machine.Machine/Stop",
    "/virtax.control.machine.Machine/Unplug",
    "/virtax.control.machine.Machine/Update",
    "/virtax.control.machine.Machine/Wake",
    "/virtax.control.point.Point/Get",
    "/virtax.control.point.Point/List",
    "/virtax.control.point.Point/Ready",
    "/virtax.control.point.Point/Remove",
    "/virtax.control.point.Point/Update",
];

tokio::task_local! {
    static KEY: String;
}

/// Answers `call` as asked for with the limited key `key`.
pub fn with<F: Future>(key: String, call: F) -> impl Future<Output = F::Output> {
    KEY.scope(key, call)
}

/// The limited key the call being answered was made with, if it was.
pub fn key() -> Option<String> {
    KEY.try_with(String::clone).ok()
}

/// `change` as the call being answered asks for it: with its limited key, if
/// it was made with one.
pub fn asked(change: change::Change) -> change::Change {
    match key() {
        None => change,
        Some(key) => change::Change::ByKey(Box::new(ByKey {
            key,
            at: Some(crate::api::now()),
            change: Some(Box::new(Change {
                change: Some(change),
            })),
        })),
    }
}

/// What the call being answered may see: everything, unless it was made with
/// a limited key.
pub enum Reached {
    Everything,
    Only(Reach),
}

impl Reached {
    pub fn of(state: &State) -> Self {
        match key() {
            None => Self::Everything,
            // A key revoked while its call is answered reaches nothing.
            Some(key) => Self::Only(reach(state, &key).unwrap_or_default()),
        }
    }

    /// A machine, and what is inside it.
    pub fn machine(&self, id: &str) -> bool {
        match self {
            Self::Everything => true,
            Self::Only(reach) => reach.owns(id),
        }
    }

    /// A disk: the key's own, and those of the points it starts from.
    pub fn disk(&self, id: &str) -> bool {
        match self {
            Self::Everything => true,
            Self::Only(reach) => reach.copies(id),
        }
    }

    /// A point: the key's own, and those it starts from.
    pub fn point(&self, id: &str) -> bool {
        match self {
            Self::Everything => true,
            Self::Only(reach) => reach.starts_from(id),
        }
    }
}

impl Api {
    pub fn reached(&self) -> Reached {
        match key() {
            None => Reached::Everything,
            Some(_) => Reached::of(&self.state()),
        }
    }

    /// Refuses a machine the call being answered does not reach, as one that
    /// is not there.
    pub fn reached_machine(&self, id: &str) -> Result<(), Status> {
        match self.reached().machine(id) {
            true => Ok(()),
            false => Err(crate::machine::no_such_machine(id)),
        }
    }

    pub fn reached_disk(&self, id: &str) -> Result<(), Status> {
        match self.reached().disk(id) {
            true => Ok(()),
            false => Err(crate::disk::no_such_disk(id)),
        }
    }

    pub fn reached_point(&self, id: &str) -> Result<(), Status> {
        match self.reached().point(id) {
            true => Ok(()),
            false => Err(crate::point::no_such_point(id)),
        }
    }
}

pub fn not_for(key: &str, what: &str) -> Status {
    failure::failure(
        Code::PermissionDenied,
        "a key with limits may not do this",
        "virtax.cluster.NotForThisKey",
        &NotForThisKey {
            key: key.to_owned(),
            what: what.to_owned(),
        },
    )
}

/// Whether a caller with the key `with` may see and revoke the key `id`: any
/// of its person's, or, with a limited key, that key's own and those under it.
pub fn sees_key(state: &State, id: &str) -> bool {
    match key() {
        None => true,
        Some(key) => id == key || under(state, &key).iter().any(|under| under == id),
    }
}

/// Whether `key` still has limits to go by and has not ended.
fn lasts(state: &State, key: &str) -> bool {
    limits(state, key).is_some()
        && state
            .table::<Keys>()
            .get(&key.to_owned())
            .and_then(|kept| kept.key.as_ref())
            .and_then(|key| key.expires)
            .is_none_or(|ends| {
                SystemTime::try_from(ends).is_ok_and(|ends| ends > SystemTime::now())
            })
}

/// How often what goes on with a limited key looks whether the key has ended
/// by its own time; a revocation is seen as it is applied here.
const LOOKS: Duration = Duration::from_secs(1);

/// Ends once `key` is revoked or has ended.
pub async fn ended(api: Api, key: String) {
    let revoked = api
        .cluster
        .repository()
        .until(|state| limits(state, &key).is_none().then_some(()));
    let past = async {
        while lasts(&api.state(), &key) {
            tokio::time::sleep(LOOKS).await;
        }
    };
    tokio::select! {
        _ = revoked => {}
        () = past => {}
    }
}

type Ended = Pin<Box<dyn Future<Output = ()> + Send>>;

/// An answer that fails as one whose caller proves nothing, the moment the
/// limited key it is given to ends, so that nothing opened with a key
/// outlives it: a command running in a machine, a log followed, a tunnel.
pub struct Until<B> {
    body: Pin<Box<B>>,
    ended: Option<Ended>,
}

impl<B> Until<B> {
    pub fn new(body: B, ended: Ended) -> Self {
        Self {
            body: Box::pin(body),
            ended: Some(ended),
        }
    }
}

impl<B: Body<Data = Bytes, Error = Status>> Body for Until<B> {
    type Data = Bytes;
    type Error = Status;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, Status>>> {
        match &mut self.ended {
            None => return Poll::Ready(None),
            Some(ended) => {
                if ended.as_mut().poll(context).is_ready() {
                    self.ended = None;
                    let mut trailers = tonic::codegen::http::HeaderMap::new();
                    return Poll::Ready(Some(
                        crate::gate::unproven()
                            .add_header(&mut trailers)
                            .map(|()| http_body::Frame::trailers(trailers)),
                    ));
                }
            }
        }
        self.body.as_mut().poll_frame(context)
    }

    fn is_end_stream(&self) -> bool {
        self.ended.is_none() || self.body.is_end_stream()
    }
}

/// Watches for the end of a key: how [`Until`] is given what it waits for.
pub type Watch = Arc<dyn Fn(String) -> Ended + Send + Sync>;

pub fn watch(api: Api) -> Watch {
    Arc::new(move |key| Box::pin(ended(api.clone(), key)))
}
