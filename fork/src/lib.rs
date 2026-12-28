//! `fork()` for a whole machine, called by a program inside it.
//!
//! [`fork`] returns once in the machine that asked and once in each copy, as
//! fork(2) does: the copies have the memory, the disk and every process of
//! the machine at that moment, and differ in what this call returns.
//! [`wait`] tells how a copy ended and removes it, [`kill`] ends one and all
//! it made, and [`say`] leaves a word for the machine that made this one.
//!
//! There is no secret in the machine, so none is copied with it: the host
//! service `mforkd` is told by the worker which machine is calling, by the
//! address the call comes from, and asks the cluster in that machine's name.
//! A machine is therefore never taken for the one it is a copy of.

pub mod copied;

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

/// Where mforkd listens unless `MFORKD` says otherwise.
pub const MFORKD: &str = "10.64.0.10:80";

/// A machine held still for a copy, or started as one, has its connections
/// cut without being told: nothing here waits longer than this for an answer.
const SILENT: Duration = Duration::from_millis(300);
/// The same for what the cluster has to agree on first.
const AGREED: Duration = Duration::from_secs(3);
const AGAIN: Duration = Duration::from_millis(10);
const PATIENCE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fork {
    /// This is the machine that asked: the ids of its copies, in order. There
    /// is none for a copy that a limit did not let in.
    Original(Vec<Option<String>>),
    /// This is a copy, and which: from 0.
    Copy(usize),
}

#[derive(Debug)]
pub enum Error {
    /// No copy was made, and why: a limit of the machine's key, mostly.
    Refused(String),
    /// Another process forked this machine meanwhile, and this is the copy:
    /// what this call asked for goes on in the original alone.
    Interrupted,
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(why) => f.write_str(why),
            Self::Interrupted => f.write_str("another process forked this machine meanwhile"),
            Self::Io(error) => write!(f, "mforkd cannot be asked: {error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// How a machine ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exit {
    /// The code its program ended with; none when a signal ended it, or it
    /// went off before the worker heard the code. One given to [`exit`] is
    /// never lost.
    pub code: Option<i32>,
    /// What it left with [`say`].
    pub said: Option<String>,
}

fn ask(method: &str, what: &str, body: &str) -> io::Result<(u16, String)> {
    let at = std::env::var("MFORKD").unwrap_or_else(|_| MFORKD.to_owned());
    let at: SocketAddr = at
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "MFORKD is no address"))?;
    let mut stream = TcpStream::connect_timeout(&at, SILENT)?;
    stream.set_read_timeout(Some(match what.starts_with("/fork") {
        true => SILENT,
        false => AGREED,
    }))?;
    stream.set_write_timeout(Some(SILENT))?;
    write!(
        stream,
        "{method} {what} HTTP/1.1\r\nhost: mforkd\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    let cut = || io::Error::new(io::ErrorKind::UnexpectedEof, "the answer is cut short");
    let (head, body) = answer.split_once("\r\n\r\n").ok_or_else(cut)?;
    let code = head.split(' ').nth(1).and_then(|code| code.parse().ok());
    Ok((code.ok_or_else(cut)?, body.trim_end().to_owned()))
}

/// Asks until there is an answer: every question may be asked again.
fn insist(method: &str, what: &str, body: &str) -> io::Result<(u16, String)> {
    let mut silent = Instant::now();
    let mut last = Instant::now();
    loop {
        match ask(method, what, body) {
            // 503: mforkd is there and the cluster does not answer it yet.
            Ok((429 | 503, _)) if silent.elapsed() < PATIENCE => {}
            Ok(answer) => return Ok(answer),
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => return Err(error),
            Err(error) if silent.elapsed() > PATIENCE => return Err(error),
            Err(_) => {}
        }
        // The clock of a copy goes on from where the original's was; one
        // that hibernated for a day has not waited a day for an answer.
        if last.elapsed() > AGREED * 2 {
            silent = Instant::now();
        }
        last = Instant::now();
        std::thread::sleep(AGAIN);
    }
}

/// How long to wait before asking again for what was begun at `began`: a
/// tenth of the time it has taken by now.
fn a_while(began: Instant) -> Duration {
    (began.elapsed() / 10).clamp(AGAIN, SILENT)
}

fn refused<T>((_, why): (u16, String)) -> Result<T, Error> {
    Err(Error::Refused(why))
}

/// The id of the machine this runs in.
pub fn me() -> Result<String, Error> {
    match insist("GET", "/me", "")? {
        (200, id) => Ok(id),
        other => refused(other),
    }
}

/// Makes `copies` copies of this machine, each going on from here.
pub fn fork(copies: usize) -> Result<Fork, Error> {
    forked(&format!("copies={copies}"))
}

/// Makes `copies` copies of this machine, each of which may come to `each`
/// machines with its own copies and theirs, itself among them.
pub fn fork_within(copies: usize, each: u32) -> Result<Fork, Error> {
    forked(&format!("copies={copies}&each={each}"))
}

fn forked(wanted: &str) -> Result<Fork, Error> {
    copied::hooks("before.d", &[]);
    let forked = split(wanted);
    match &forked {
        Ok(Fork::Copy(nth)) => {
            if let Err(error) = copied::connections_cut() {
                eprintln!("mfork: the original's connections hang here: {error}");
            }
            copied::hooks("copy.d", &[nth.to_string()]);
        }
        _ => copied::hooks("original.d", &[]),
    }
    forked
}

fn split(wanted: &str) -> Result<Fork, Error> {
    let mut random = [0; 8];
    File::open("/dev/urandom")?.read_exact(&mut random)?;
    // Names this call, in this machine and in its copies.
    let call = u64::from_ne_bytes(random);
    let original = me()?;
    let asking = format!("/fork?call={call:x}&of={original}&{wanted}");
    // From before the first word of it reaches mforkd until the answer is
    // read, this may be the original or a copy, so every step is one that
    // both may take.
    let began = Instant::now();
    let mut asked = insist("POST", &asking, "")?;
    loop {
        match asked {
            (200, said) => {
                let mut words = said.split_whitespace();
                return match words.next() {
                    Some("copy") => {
                        let nth = words.next().and_then(|nth| nth.parse().ok()).unwrap_or(0);
                        Ok(Fork::Copy(nth))
                    }
                    _ => Ok(Fork::Original(
                        words
                            .map(|id| (id != "-").then(|| id.to_owned()))
                            .collect(),
                    )),
                };
            }
            (202, _) => {
                std::thread::sleep(a_while(began));
                asked = insist("GET", &format!("/fork?call={call:x}"), "")?;
            }
            // mforkd was started again, and no copy had been made.
            (404, _) if me()? == original => {
                asked = insist("POST", &asking, "")?;
            }
            (404, _) => return Err(Error::Interrupted),
            other => return refused(other),
        }
    }
}

/// Waits until the copy `machine` ended, tells how, and removes it, with
/// whatever it made that still runs.
pub fn wait(machine: &str) -> Result<Exit, Error> {
    let began = Instant::now();
    loop {
        match insist("GET", &format!("/wait?machine={machine}"), "")? {
            (200, told) => {
                let (code, said) = told.split_once('\n').unwrap_or((&told, ""));
                let exit = Exit {
                    code: code.parse().ok(),
                    said: (!said.is_empty()).then(|| said.to_owned()),
                };
                kill(machine)?;
                return Ok(exit);
            }
            (202, _) => std::thread::sleep(a_while(began)),
            other => return refused(other),
        }
    }
}

/// Ends the copy `machine` and every machine made from it, and removes them.
/// One that is gone already is no error: it may be this call that did it, to
/// a mforkd that was started again before it could say so.
pub fn kill(machine: &str) -> Result<(), Error> {
    let began = Instant::now();
    loop {
        match insist("POST", &format!("/kill?machine={machine}"), "")? {
            (200 | 404, _) => return Ok(()),
            (202, _) => std::thread::sleep(a_while(began)),
            other => return refused(other),
        }
    }
}

/// Ends this copy with `code`: the machine, whatever its command is, not only
/// the program that calls this.
pub fn exit(code: u8) -> Result<std::convert::Infallible, Error> {
    match insist("POST", &format!("/exit?code={code}"), "")? {
        // It is held up no longer than it takes to stop it.
        (200, _) => loop {
            std::thread::park();
        },
        other => refused(other),
    }
}

/// Leaves `word`, of at most 255 characters, for the machine that made this
/// one: its [`wait`] tells it.
pub fn say(word: &str) -> Result<(), Error> {
    match insist("POST", "/say", word)? {
        (200, _) => Ok(()),
        other => refused(other),
    }
}
