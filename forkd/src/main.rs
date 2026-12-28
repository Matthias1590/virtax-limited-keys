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
//! nothing here its key does not allow.
//!
//! What it must not forget is not here but on the copies, as labels the
//! cluster keeps: whose copy a machine is, by which call, and which one. A
//! forkd started again in the middle goes on from them.

mod family;

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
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

use family::{CALL, Family, NTH, OF, SAID, Wanted, label, over};

const PORT: u16 = 80;
const MOST_COPIES: usize = 64;
/// 255 characters of at most 4 bytes: the longest value a label may have.
const MOST_SAID: usize = 4 * 255;
/// How long what came of a call is told to who asks again.
const REMEMBERED: Duration = Duration::from_secs(600);

type Said = (StatusCode, String);

/// A thing begun for a machine, by the name the machine gave it.
type Asked = (String, String);

enum Came {
    Doing,
    Told(Instant, Said),
}

struct Forkd {
    services: Services,
    proof: Proof,
    worker: HostedClient<tonic::transport::Channel>,
    begun: Mutex<HashMap<Asked, Came>>,
    /// The machines that have nothing left over from a forkd before this one.
    put_away: tokio::sync::Mutex<HashSet<String>>,
}

fn refusal(status: &Status) -> Said {
    let code = match status.code() {
        Code::Unavailable | Code::DeadlineExceeded => StatusCode::SERVICE_UNAVAILABLE,
        Code::NotFound => StatusCode::NOT_FOUND,
        _ => StatusCode::CONFLICT,
    };
    (code, status.message().to_owned())
}

fn done(done: Result<(), Status>) -> Said {
    match done {
        Ok(()) => (StatusCode::OK, String::new()),
        Err(status) => refusal(&status),
    }
}

impl Forkd {
    /// The API, asked in the name of `machine`.
    fn as_if(&self, machine: &Placed) -> Result<Family, Status> {
        self.services
            .for_machine(self.proof.clone(), &machine.id)
            .map(Family)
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

    fn begun(&self) -> std::sync::MutexGuard<'_, HashMap<Asked, Came>> {
        self.begun.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What there is to say of `asked`, if it was begun.
    fn told(&self, asked: &Asked) -> Option<Said> {
        match self.begun().get(asked)? {
            Came::Doing => Some((StatusCode::ACCEPTED, String::new())),
            Came::Told(_, said) => Some(said.clone()),
        }
    }

    /// Begins `doing`, unless what is named so was begun before: no caller is
    /// kept waiting on a connection that its being copied would cut.
    fn begin<F>(self: &Arc<Self>, asked: Asked, doing: impl FnOnce(Arc<Self>) -> F) -> Said
    where
        F: Future<Output = Said> + Send + 'static,
    {
        {
            let mut begun = self.begun();
            begun.retain(|_, came| match came {
                Came::Doing => true,
                Came::Told(at, _) => at.elapsed() < REMEMBERED,
            });
            match begun.get(&asked) {
                Some(Came::Told(_, said)) => return said.clone(),
                Some(Came::Doing) => return (StatusCode::ACCEPTED, String::new()),
                None => _ = begun.insert(asked.clone(), Came::Doing),
            }
        }
        let doing = tokio::spawn(doing(Arc::clone(self)));
        let forkd = Arc::clone(self);
        tokio::spawn(async move {
            let said = doing
                .await
                .unwrap_or_else(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()));
            forkd.begun().insert(asked, Came::Told(Instant::now(), said));
        });
        (StatusCode::ACCEPTED, String::new())
    }

    async fn fork(&self, of: &Placed, call: &str, wanted: Wanted) -> Result<Vec<String>, Status> {
        let api = self.as_if(of)?;
        {
            let mut put_away = self.put_away.lock().await;
            if !put_away.contains(&of.id) {
                api.put_away(&of.id).await?;
                put_away.insert(of.id.clone());
                // Made by a forkd that ended before it could tell of them.
                let made = api.made(&of.id, call).await?;
                if !made.is_empty() {
                    return Ok(made);
                }
            }
        }
        api.fork(of, call, wanted).await
    }

    /// The machine `id`, if it is a copy of `caller`.
    async fn copy_of(&self, caller: &Placed, id: &str) -> Result<Placed, Status> {
        let found = self.as_if(caller)?.machine(id).await?;
        match label(&found, OF) == Some(&caller.id) {
            true => Ok(found),
            false => Err(Status::not_found("it is no copy of this machine")),
        }
    }

    /// How the copy `id` of `caller` ended, if it has.
    async fn how(&self, caller: &Placed, id: &str) -> Said {
        let copy = match self.copy_of(caller, id).await {
            Ok(copy) => copy,
            Err(status) => return refusal(&status),
        };
        if !over(&copy) {
            return (StatusCode::ACCEPTED, String::new());
        }
        let how = match &copy.ended {
            Some(placed::Ended::Code(code)) => code.to_string(),
            Some(placed::Ended::Signal(signal)) => signal.clone(),
            None => String::from("never ran"),
        };
        let said = label(&copy, SAID).unwrap_or_default();
        (StatusCode::OK, format!("{how}\n{said}"))
    }

    async fn answered(self: Arc<Self>, request: Request<Incoming>, from: IpAddr) -> Said {
        let query = request.uri().query().unwrap_or_default().to_owned();
        let given = |name: &str| {
            query
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_owned())
        };
        let caller = match self.caller(from).await {
            Ok(caller) => caller,
            Err(status) => return refusal(&status),
        };
        let call = given("call").unwrap_or_default();
        let machine = given("machine").unwrap_or_default();
        let forking = (caller.id.clone(), format!("fork {call}"));
        match (request.method(), request.uri().path()) {
            (&Method::GET, "/me") => (StatusCode::OK, caller.id),
            // It is what the call it asks about has made: a copy.
            (_, "/fork") if label(&caller, CALL) == Some(&call) => {
                let nth = label(&caller, NTH).unwrap_or_default();
                (StatusCode::OK, format!("copy {nth}"))
            }
            (&Method::GET, "/fork") => self
                .told(&forking)
                .unwrap_or((StatusCode::NOT_FOUND, String::from("no such call"))),
            (&Method::POST, "/fork") => {
                let copies = given("copies").and_then(|copies| copies.parse().ok());
                let each = given("each").map(|each| each.parse::<u32>());
                let (Some(copies), Ok(each), false) = (
                    copies.filter(|copies| (1..=MOST_COPIES).contains(copies)),
                    each.transpose(),
                    call.is_empty(),
                ) else {
                    let why = format!("a call has a name, and makes 1 to {MOST_COPIES} copies");
                    return (StatusCode::BAD_REQUEST, why);
                };
                let wanted = Wanted { copies, each };
                self.begin(forking, |forkd| async move {
                    match forkd.fork(&caller, &call, wanted).await {
                        Ok(made) => (StatusCode::OK, format!("original {}", made.join(" "))),
                        Err(status) => refusal(&status),
                    }
                })
            }
            (&Method::GET, "/wait") => self.how(&caller, &machine).await,
            (&Method::POST, "/kill") => {
                let asked = (caller.id.clone(), format!("kill {machine}"));
                self.begin(asked, |forkd| async move {
                    let copy = match forkd.copy_of(&caller, &machine).await {
                        Ok(copy) => copy,
                        Err(status) => return refusal(&status),
                    };
                    match forkd.as_if(&caller) {
                        Ok(api) => done(api.ended(&copy).await),
                        Err(status) => refusal(&status),
                    }
                })
            }
            (&Method::POST, "/say") => {
                let body = Limited::new(request.into_body(), MOST_SAID).collect().await;
                let word = body.map(|body| String::from_utf8(body.to_bytes().to_vec()));
                match (word, self.as_if(&caller)) {
                    (Ok(Ok(word)), Ok(api)) => done(api.said(&caller, &word).await),
                    (Ok(Ok(_)), Err(status)) => refusal(&status),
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
        begun: Mutex::default(),
        put_away: tokio::sync::Mutex::default(),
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
