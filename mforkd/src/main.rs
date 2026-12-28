//! The host service that copies the machine whose program asks for it.
//!
//! On port 80 of the address its worker gives it, mforkd answers the programs
//! in the worker's machines (`virtax_fork` is their side). Which machine
//! calls is told by the worker (`Hosted.WhoIs`) from the address the call
//! comes from, so that a copy is another caller than its original from its
//! first word, though the two hold the same memory.
//!
//! mforkd has one API key and does nothing with it in its own name: every
//! call says which machine it is for, and the control node answers it as if
//! made with the limited key that machine was made with. So a machine gets
//! nothing here its key does not allow.
//!
//! What it must not forget is not here but on the copies, as labels the
//! cluster keeps: whose copy a machine is, by which call, and which one. A
//! mforkd started again in the middle goes on from them.

mod family;

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::Context;
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use tonic::{Code, Status};
use virtax_client::{Api, Proof, Services};
use virtax_cluster_proto::hosted_client::HostedClient;
use virtax_cluster_proto::{Placed, WhoIsRequest, placed};

use family::{CALL, Copies, EXIT, Family, NTH, OF, SAID, Wanted, label, over};

const PORT: u16 = 80;
const MOST_COPIES: usize = 64;
/// 255 characters of at most 4 bytes: the longest value a label may have.
const MOST_SAID: usize = 4 * 255;
/// The longest a call's name or a machine's id may be.
const LONGEST_NAME: usize = 64;
/// mforkd serves machines of many owners: this is how much of it one has.
const MOST_AT_ONCE: usize = 32;
const MOST_CONNECTIONS: usize = 128;
const MOST_SAID_AT_ONCE: usize = 16 * 1024;
const HEAD_WITHIN: Duration = Duration::from_secs(5);
/// How long what came of a thing is kept for a machine that doesn't ask.
const REMEMBERED: Duration = Duration::from_secs(600);

type Said = (StatusCode, String);

enum Came {
    Doing,
    /// Told once and forgotten: who did not hear it asks again, and it is
    /// looked up, or done, again.
    Done(Instant, Said),
}

/// What mforkd knows of one machine that asked it for something.
#[derive(Default)]
struct Asking {
    /// By the name the machine gave each.
    begun: HashMap<String, Came>,
    /// Held while it is copied: its calls are taken one after another. Whether
    /// the last left nothing half made, as one that an earlier mforkd did not
    /// come to the end of may have.
    clean: Arc<tokio::sync::Mutex<bool>>,
}

struct Mforkd {
    services: Services,
    proof: Proof,
    worker: HostedClient<tonic::transport::Channel>,
    asking: Mutex<HashMap<String, Asking>>,
    connected: Mutex<HashMap<IpAddr, usize>>,
}

fn refusal(status: &Status) -> Said {
    let code = match status.code() {
        _ if family::in_doubt(status) => StatusCode::SERVICE_UNAVAILABLE,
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

/// Whether `name` can be a call's name or a machine's id.
fn is_name(name: &str) -> bool {
    (1..=LONGEST_NAME).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// Counts one connection of an address for as long as it lasts.
struct Connected(Arc<Mforkd>, IpAddr);

impl Connected {
    fn new(mforkd: &Arc<Mforkd>, from: IpAddr) -> Option<Self> {
        let mut connected = mforkd.connected.lock().unwrap_or_else(PoisonError::into_inner);
        let count = connected.entry(from).or_default();
        (*count < MOST_CONNECTIONS).then(|| {
            *count += 1;
            Self(Arc::clone(mforkd), from)
        })
    }
}

impl Drop for Connected {
    fn drop(&mut self) {
        let mut connected = self.0.connected.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = connected.get_mut(&self.1) {
            *count -= 1;
            if *count == 0 {
                connected.remove(&self.1);
            }
        }
    }
}

impl Mforkd {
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
        // By itself, so that it is not called off with a caller that is
        // copied while it asks: the worker hangs up on who calls off many.
        let asked = tokio::spawn(async move { worker.who_is(WhoIsRequest { address }).await });
        let told = asked
            .await
            .unwrap_or_else(|error| Err(Status::internal(error.to_string())));
        match told {
            Ok(placed) => Ok(placed.into_inner()),
            // A copy may be heard before the worker has read where it is.
            Err(status) if status.code() == Code::NotFound => {
                Err(Status::unavailable(status.message().to_owned()))
            }
            Err(status) => Err(status),
        }
    }

    fn asking(&self) -> std::sync::MutexGuard<'_, HashMap<String, Asking>> {
        self.asking.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What there is to say of what `machine` named `name`, if it was begun.
    fn told(&self, machine: &str, name: &str) -> Option<Said> {
        let mut asking = self.asking();
        let begun = &mut asking.get_mut(machine)?.begun;
        match begun.get(name)? {
            Came::Doing => Some((StatusCode::ACCEPTED, String::new())),
            Came::Done(..) => match begun.remove(name) {
                Some(Came::Done(_, said)) => Some(said),
                _ => None,
            },
        }
    }

    /// Begins `doing`, unless what `machine` named so was begun before: no
    /// caller is kept waiting on a connection that its being copied would cut.
    fn begin<F>(
        self: &Arc<Self>,
        machine: &str,
        name: String,
        doing: impl FnOnce(Arc<Self>) -> F,
    ) -> Said
    where
        F: Future<Output = Said> + Send + 'static,
    {
        if let Some(said) = self.told(machine, &name) {
            return said;
        }
        {
            let mut asking = self.asking();
            let begun = &mut asking.entry(machine.to_owned()).or_default().begun;
            begun.retain(|_, came| match came {
                Came::Doing => true,
                Came::Done(at, _) => at.elapsed() < REMEMBERED,
            });
            if begun.len() >= MOST_AT_ONCE {
                let why = format!("a machine asks for {MOST_AT_ONCE} things at once at most");
                return (StatusCode::TOO_MANY_REQUESTS, why);
            }
            begun.insert(name.clone(), Came::Doing);
        }
        let doing = tokio::spawn(doing(Arc::clone(self)));
        let (mforkd, machine) = (Arc::clone(self), machine.to_owned());
        tokio::spawn(async move {
            let said = doing
                .await
                .unwrap_or_else(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()));
            // None when the machine was removed meanwhile.
            if let Some(asking) = mforkd.asking().get_mut(&machine) {
                asking.begun.insert(name, Came::Done(Instant::now(), said));
            }
        });
        (StatusCode::ACCEPTED, String::new())
    }

    fn clean(&self, machine: &str) -> Arc<tokio::sync::Mutex<bool>> {
        let mut asking = self.asking();
        Arc::clone(&asking.entry(machine.to_owned()).or_default().clean)
    }

    async fn fork(
        self: &Arc<Self>,
        of: &Placed,
        call: &str,
        wanted: Wanted,
    ) -> Result<Copies, Status> {
        let api = self.as_if(of)?;
        let clean = self.clean(&of.id);
        let mut clean = clean.lock().await;
        if !*clean {
            api.put_away(&of.id).await?;
        }
        *clean = false;
        let came = Self::made_or_make(&api, of, call, wanted).await;
        *clean = !came.as_ref().is_err_and(family::in_doubt);
        came
    }

    async fn made_or_make(
        api: &Family,
        of: &Placed,
        call: &str,
        wanted: Wanted,
    ) -> Result<Copies, Status> {
        // Made already, all or some of them, and the machine didn't hear of
        // it.
        let made = api.made(&of.id, call).await?;
        if !made.is_empty() && !api.goes_on(&of.id, call).await? {
            return Ok(made);
        }
        api.fork(of, call, wanted, made).await
    }

    async fn kill(&self, caller: &Placed, copy: &str) -> Result<(), Status> {
        let copy = self.copy_of(caller, copy).await?;
        let ended = self.as_if(caller)?.ended(&caller.id, &copy).await?;
        self.asking().retain(|machine, _| !ended.contains(machine));
        Ok(())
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
            _ if let Some(code) = label(&copy, EXIT) => code.to_owned(),
            Some(placed::Ended::Code(code)) => code.to_string(),
            Some(placed::Ended::Signal(signal)) => signal.clone(),
            None => String::from("unknown"),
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
        // From a copy made while its program first asked: that is for the
        // machine it was then.
        let of = given("of").is_none_or(|of| of == caller.id);
        let forking = format!("fork {call}");
        match (request.method(), request.uri().path()) {
            (&Method::GET, "/me") => (StatusCode::OK, caller.id),
            // It is what the call it asks about has made: a copy.
            (_, "/fork") if label(&caller, CALL) == Some(&call) => {
                let nth = label(&caller, NTH).unwrap_or_default();
                (StatusCode::OK, format!("copy {nth}"))
            }
            (&Method::GET, "/fork") => self
                .told(&caller.id, &forking)
                .unwrap_or((StatusCode::NOT_FOUND, String::from("no such call"))),
            (&Method::POST, "/fork") if !of => {
                (StatusCode::NOT_FOUND, String::from("no such call"))
            }
            (&Method::POST, "/fork") => {
                let copies = given("copies").and_then(|copies| copies.parse().ok());
                let each = given("each").map(|each| each.parse::<u32>());
                let (Some(copies), Ok(each), false) = (
                    copies.filter(|copies| (1..=MOST_COPIES).contains(copies)),
                    each.transpose(),
                    !is_name(&call),
                ) else {
                    let why = format!("a call has a name, and makes 1 to {MOST_COPIES} copies");
                    return (StatusCode::BAD_REQUEST, why);
                };
                let wanted = Wanted { copies, each };
                self.begin(&caller.id.clone(), forking, |mforkd| async move {
                    match mforkd.fork(&caller, &call, wanted).await {
                        Ok(mut made) => {
                            let each: Vec<String> = (0..copies)
                                .map(|nth| made.remove(&nth).unwrap_or_else(|| "-".to_owned()))
                                .collect();
                            (StatusCode::OK, format!("original {}", each.join(" ")))
                        }
                        Err(status) => refusal(&status),
                    }
                })
            }
            (&Method::GET, "/wait") if is_name(&machine) => self.how(&caller, &machine).await,
            (&Method::POST, "/kill") if is_name(&machine) => {
                let name = format!("kill {machine}");
                self.begin(&caller.id.clone(), name, |mforkd| async move {
                    done(mforkd.kill(&caller, &machine).await)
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
            (&Method::POST, "/exit") => {
                let code = given("code").and_then(|code| code.parse().ok());
                match (code, label(&caller, OF), self.as_if(&caller)) {
                    (Some(code), Some(_), Ok(api)) => done(api.exited(&caller, code).await),
                    (_, _, Err(status)) => refusal(&status),
                    _ => {
                        let why = "a copy ends with a code from 0 to 255; this is none, or no copy";
                        (StatusCode::BAD_REQUEST, String::from(why))
                    }
                }
            }
            #[cfg(feature = "dies")]
            (&Method::POST, "/dies") => {
                let mut at = family::DIES_AT.lock().unwrap_or_else(PoisonError::into_inner);
                *at = given("at").unwrap_or_default();
                (StatusCode::OK, String::new())
            }
            _ => (StatusCode::NOT_FOUND, String::from("mforkd has no such call")),
        }
    }
}

fn flag(name: &str) -> Option<String> {
    std::env::args().find_map(|argument| Some(argument.strip_prefix(name)?.to_owned()))
}

/// The word that makes this the process that serves.
const SERVES: &str = "--serves";
/// A serving process that lasted this long is followed at once by the next.
const STEADY: Duration = Duration::from_secs(1);

/// Runs the serving process, and the next whenever one ends: the worker
/// starts a service that ends again only after up to half a minute, and a
/// machine that is waiting for its copies need not wait for that.
fn main() -> anyhow::Result<()> {
    if std::env::args().any(|word| word == SERVES) {
        return serve();
    }
    loop {
        let began = Instant::now();
        let mut serving = Command::new(std::env::current_exe()?);
        serving.args(std::env::args().skip(1)).arg(SERVES);
        // SAFETY: a single system call, between fork and exec. The port is
        // then free for whoever the worker starts after this one.
        unsafe {
            serving.pre_exec(|| {
                nix::sys::prctl::set_pdeathsig(nix::sys::signal::Signal::SIGKILL)
                    .map_err(std::io::Error::from)
            });
        }
        let ended = serving.status()?;
        eprintln!("mforkd is started again: {ended}");
        std::thread::sleep(STEADY.saturating_sub(began.elapsed()));
    }
}

#[tokio::main]
async fn serve() -> anyhow::Result<()> {
    let listen: IpAddr = flag("--listen=").context("no --listen=")?.parse()?;
    let worker = flag("--worker=").context("no --worker=")?;
    let api: Api = std::env::var("VIRTAX_API")
        .context("VIRTAX_API names the cluster's API")?
        .parse()?;
    let proof: Proof = std::env::var("VIRTAX_API_KEY")
        .context("VIRTAX_API_KEY is the key mforkd asks with")?
        .parse()?;
    let mforkd = Arc::new(Mforkd {
        services: api.reach(Some(proof.clone())).await?,
        proof,
        worker: HostedClient::new(virtax_program::unix_channel(worker)),
        asking: Mutex::default(),
        connected: Mutex::default(),
    });
    let listener = tokio::net::TcpListener::bind(SocketAddr::new(listen, PORT)).await?;
    println!("mforkd listens on {listen}:{PORT}");
    loop {
        let (stream, from) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                eprintln!("a call is not taken: {error}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let Some(connected) = Connected::new(&mforkd, from.ip()) else {
            continue;
        };
        let mforkd = Arc::clone(&mforkd);
        tokio::spawn(async move {
            let _connected = connected;
            let service = hyper::service::service_fn(move |request| {
                let mforkd = Arc::clone(&mforkd);
                async move {
                    let (code, said) = mforkd.answered(request, from.ip()).await;
                    let mut answer = Response::new(Full::new(Bytes::from(said)));
                    *answer.status_mut() = code;
                    Ok::<_, Infallible>(answer)
                }
            });
            // A caller that is copied while it asks never reads the answer.
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEAD_WITHIN)
                .max_buf_size(MOST_SAID_AT_ONCE)
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_short_and_plain() {
        assert!(is_name("mch_00c01a770ffab0fa44ef"));
        assert!(!is_name(""));
        assert!(!is_name("../a"));
        assert!(!is_name(&"a".repeat(LONGEST_NAME + 1)));
    }

    fn mforkd() -> Arc<Mforkd> {
        Arc::new(Mforkd {
            services: virtax_client::reach_addresses(Vec::new(), None),
            proof: "none".parse().expect("a proof"),
            worker: HostedClient::new(virtax_program::unix_channel(String::from("/none"))),
            asking: Mutex::default(),
            connected: Mutex::default(),
        })
    }

    #[tokio::test]
    async fn what_came_of_a_thing_is_told_once_and_a_failure_can_be_tried_again() {
        let mforkd = mforkd();
        let begin = |code| {
            mforkd.begin("m", String::from("kill c"), move |_| async move {
                (code, String::new())
            })
        };
        for code in [StatusCode::CONFLICT, StatusCode::OK] {
            assert_eq!(begin(code).0, StatusCode::ACCEPTED);
            let told = loop {
                tokio::task::yield_now().await;
                match mforkd.told("m", "kill c") {
                    Some((StatusCode::ACCEPTED, _)) => {}
                    told => break told,
                }
            };
            assert_eq!(told, Some((code, String::new())));
            assert_eq!(mforkd.told("m", "kill c"), None);
        }
    }

    #[tokio::test]
    async fn one_machine_has_so_many_things_under_way_and_no_more() {
        let mforkd = mforkd();
        let begin = |machine: &str, name: usize| {
            mforkd.begin(machine, name.to_string(), |_| std::future::pending()).0
        };
        for name in 0..MOST_AT_ONCE {
            assert_eq!(begin("m", name), StatusCode::ACCEPTED);
        }
        assert_eq!(begin("m", MOST_AT_ONCE), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(begin("other", 0), StatusCode::ACCEPTED);
        let from = IpAddr::from([10, 64, 0, 2]);
        let all: Vec<_> = (0..MOST_CONNECTIONS)
            .filter_map(|_| Connected::new(&mforkd, from))
            .collect();
        assert_eq!(all.len(), MOST_CONNECTIONS);
        assert!(Connected::new(&mforkd, from).is_none());
        drop(all);
        assert!(mforkd.connected.lock().expect("not poisoned").is_empty());
    }
}
