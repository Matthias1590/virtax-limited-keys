//! Shows on real machines that a machine is forked as a process is. Run as
//! the command of a machine whose key lets it come to `most` machines:
//!
//!     fork-try <most> [rounds]
//!
//! With the word `dies` after those, mforkd ends in the middle of it too. With
//! `uses <MiB>` it is a machine with that much in memory, and only that.
//! It ends with "fork-try: held", or with what did not hold.

use std::collections::HashSet;
use std::fs::Permissions;
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::exit;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use virtax_fork::copied::HOOKS;
use virtax_fork::{MFORKD, Error, Fork, exit as end_copy, fork, fork_within, kill, me, say, wait};

type Tried = Result<(), Box<dyn std::error::Error>>;

/// How long mforkd waits for the rest of a question, less a little.
const MFORKD_WAITS: Duration = Duration::from_millis(4500);

macro_rules! ensure {
    ($held:expr, $($why:tt)+) => {
        if !$held {
            return Err(format!($($why)+).into());
        }
    };
}

/// A number only in memory and a file only on the disk are in every copy, as
/// they were at the call; each knows which it is, and ends in its own way.
fn copies_go_on(copies: usize, round: usize) -> Tried {
    let original = me()?;
    let secret = Box::new(Instant::now());
    let kept = format!("{secret:?}");
    std::fs::write("/kept", &kept)?;
    let began = Instant::now();
    let made = match fork(copies)? {
        Fork::Copy(nth) => {
            let same = std::fs::read_to_string("/kept")? == format!("{secret:?}");
            let other = me()? != original;
            say(&format!("{same} {other} {original}"))?;
            // One way or the other: this program is the machine's command.
            if nth == 0 {
                match end_copy(10)? {}
            }
            exit(10 + i32::try_from(nth)?);
        }
        Fork::Original(made) => made.into_iter().flatten().collect::<Vec<_>>(),
    };
    let took = began.elapsed();
    std::fs::write("/kept", "changed since")?;
    ensure!(me()? == original, "the original is another machine");
    ensure!(made.len() == copies, "{} of {copies} copies", made.len());
    for (nth, machine) in made.iter().enumerate() {
        let exit = wait(machine)?;
        let code = Some(10 + i32::try_from(nth)?);
        let said = Some(format!("true true {original}"));
        ensure!(exit.code == code && exit.said == said, "copy {nth}: {exit:?}");
    }
    println!(
        "ok: round {round}: {copies} copies in {} ms, each with the memory and the disk of the call, waited for after {} ms",
        took.as_millis(),
        began.elapsed().as_millis()
    );
    Ok(())
}

/// A connection to the outside is the original's alone: in a copy whoever
/// reads from it is told at once that it is over, and can connect again. What
/// the owner of the machine wants made anew in each copy is, before the call
/// returns, and no two have the same random numbers. False is that the host
/// was so slow that mforkd had given up the half question by itself.
fn a_copy_is_put_right(copies: usize) -> Result<bool, Box<dyn std::error::Error>> {
    for (when, does) in [
        ("before.d", "echo before >/renewed"),
        ("original.d", "echo original >>/renewed"),
        (
            "copy.d",
            "echo $1 $(head -c 16 /dev/urandom | od -An -tx1) >>/renewed",
        ),
    ] {
        let hooks = Path::new(HOOKS).join(when);
        std::fs::create_dir_all(&hooks)?;
        let hook = hooks.join("10-renew");
        std::fs::write(&hook, format!("#!/bin/sh\n{does}\n"))?;
        std::fs::set_permissions(&hook, Permissions::from_mode(0o755))?;
    }

    // mforkd is outside too. Half a question, so that it waits for the rest.
    let mut line = TcpStream::connect(MFORKD)?;
    let opened = Instant::now();
    line.write_all(b"GET /me HTTP/1.1\r\nhost: mforkd\r\n")?;
    let mut read = line.try_clone()?;
    read.set_read_timeout(Some(Duration::from_secs(20)))?;
    let reader = std::thread::spawn(move || {
        let mut answer = [0; 512];
        let read = read.read(&mut answer);
        read.map(|read| String::from_utf8_lossy(&answer[..read]).into_owned())
    });
    let original = me()?;
    let made = match fork(copies)? {
        Fork::Copy(nth) => {
            let back = Instant::now();
            let told = reader.join().map_err(|_| "the reader")?;
            let after = back.elapsed().as_millis();
            let cut = told.is_err_and(|error| error.kind() != ErrorKind::WouldBlock);
            let again = TcpStream::connect(MFORKD).is_ok();
            let renewed = std::fs::read_to_string("/renewed")?;
            say(&format!("{cut} {again} {after} {}", renewed.trim().replace('\n', " ")))?;
            match end_copy(u8::try_from(nth)?)? {}
        }
        Fork::Original(made) => made.into_iter().flatten().collect::<Vec<_>>(),
    };
    let open_for = opened.elapsed();
    if open_for >= MFORKD_WAITS {
        for machine in &made {
            kill(machine)?;
        }
        std::fs::remove_dir_all(HOOKS)?;
        println!("the fork took {} ms, longer than mforkd waits for a question", open_for.as_millis());
        return Ok(false);
    }
    line.write_all(b"connection: close\r\n\r\n")?;
    let answer = reader.join().map_err(|_| "the reader")??;
    ensure!(answer.starts_with("HTTP/1.1 200"), "the original's line: {answer:?}");
    let renewed = std::fs::read_to_string("/renewed")?;
    ensure!(renewed == "before\noriginal\n", "the original's hooks: {renewed:?}");
    ensure!(made.len() == copies, "{} of {copies} copies", made.len());
    let (mut random, mut slowest) = (HashSet::new(), 0);
    for (nth, machine) in made.iter().enumerate() {
        let said = wait(machine)?.said.unwrap_or_default();
        let words: Vec<&str> = said.split_whitespace().collect();
        ensure!(
            words.len() == 21
                && words[..2] == ["true", "true"]
                && words[3..5] == ["before", &nth.to_string()],
            "copy {nth} of {original}: {said}"
        );
        slowest = slowest.max(words[2].parse::<u64>()?);
        random.insert(words[5..].join(""));
    }
    ensure!(random.len() == copies, "random numbers twice: {random:?}");
    ensure!(slowest < 1000, "a copy waited {slowest} ms");
    std::fs::remove_dir_all(HOOKS)?;
    println!(
        "ok: the original's connection goes on, each of {copies} copies is told within {slowest} ms that it has none and connects again, and each has random numbers of its own"
    );
    Ok(true)
}

/// All the copies a key lets in, and no more, are there: so nothing of what
/// was before is left.
fn all_there_may_be(most: usize, after: &str) -> Tried {
    match fork(most)? {
        Fork::Copy(_) => loop {
            std::thread::park();
        },
        Fork::Original(made) => {
            let made: Vec<String> = made.into_iter().flatten().collect();
            ensure!(
                made.len() == most - 1,
                "{after}, {} copies of {} fit",
                made.len(),
                most - 1
            );
            ensure!(
                matches!(fork(1), Err(Error::Refused(_))),
                "one more than the most was let in"
            );
            for machine in made {
                kill(&machine)?;
            }
            println!(
                "ok: {after}, {} of {most} asked for are let in, one more is refused, and all are killed",
                most - 1
            );
            Ok(())
        }
    }
}

/// A copy that does nothing but fork, as every copy of it does, has what it
/// was given and no more, and one kill ends them all.
fn a_bomb_is_ended(most: usize) -> Tried {
    let each = most - 2;
    let bomb = match fork_within(1, u32::try_from(each)?)? {
        Fork::Copy(_) => loop {
            // Each that comes back, original or copy, goes on.
            let _ = fork(2);
        },
        Fork::Original(made) => made.into_iter().flatten().next().ok_or("no copy")?,
    };
    // Long enough to come to all it may, with some more tries.
    std::thread::sleep(Duration::from_secs(4.max(each as u64)));
    match fork(2)? {
        Fork::Copy(_) => exit(0),
        Fork::Original(made) => {
            let made: Vec<String> = made.into_iter().flatten().collect();
            ensure!(
                made.len() == 1,
                "{} machines fit beside a bomb of {each}",
                made.len()
            );
            wait(&made[0])?;
        }
    }
    let began = Instant::now();
    kill(&bomb)?;
    println!(
        "ok: a fork bomb, {bomb}, came to the {each} machines it was given and no more, and was ended whole in {} ms",
        began.elapsed().as_millis()
    );
    all_there_may_be(most, "after the bomb")
}

/// Where a mforkd built with the feature `dies` ends when it is told to: all
/// the places where it may leave something half done.
const PLACES: [&str; 11] = [
    "capture", "captured", "key", "disk", "machine", "made", "done", "used", "revoked", "stopped",
    "emptied",
];

/// The same with a mforkd that ends at each of those places, once.
fn mforkd_dies(copies: usize) -> Tried {
    for (round, place) in PLACES.into_iter().enumerate() {
        let told = std::process::Command::new("wget")
            .args(["-q", "-O", "/dev/null", "--post-data=", "-T", "5"])
            .arg(format!("http://{MFORKD}/dies?at={place}"))
            .status()?;
        ensure!(told.success(), "mforkd is not built to end at \"{place}\"");
        println!("mforkd is to end at \"{place}\"");
        copies_go_on(copies, round + 1)?;
    }
    Ok(())
}

/// A machine with `mib` of its memory in use, of which one thread writes all
/// the time: what is written before the call is in every copy as it was, and
/// the original stands still no longer than it tells.
fn a_busy_one(copies: usize, mib: usize) -> Tried {
    const PAGE: usize = 4096 / 8;
    // Numbers that no page shares with another, so that none can be left out.
    let mut state = 1_u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let kept: Vec<u64> = (0..mib * 256 * PAGE).map(|_| next()).collect();
    let sum = |of: &[u64]| of.iter().fold(0_u64, |sum, one| sum.rotate_left(1) ^ one);
    let was = sum(&kept);
    let gap = Arc::new(AtomicU64::new(0));
    let longest = Arc::clone(&gap);
    std::thread::spawn(move || {
        let mut written = vec![0_u64; 64 * 256 * PAGE];
        let mut last = Instant::now();
        for at in (0..written.len()).step_by(PAGE).cycle() {
            written[at] += 1;
            let took = u64::try_from(last.elapsed().as_micros()).unwrap_or(u64::MAX);
            longest.fetch_max(took, Ordering::Relaxed);
            last = Instant::now();
            std::thread::sleep(Duration::from_micros(50));
        }
    });
    std::thread::sleep(Duration::from_secs(2));
    let quiet = gap.swap(0, Ordering::Relaxed);
    let began = Instant::now();
    let made = match fork(copies)? {
        Fork::Copy(_) => {
            say(&format!("{}", sum(&kept) == was))?;
            match end_copy(0)? {}
        }
        Fork::Original(made) => made.into_iter().flatten().collect::<Vec<_>>(),
    };
    let took = began.elapsed().as_millis();
    ensure!(made.len() == copies, "{} of {copies} copies", made.len());
    let still = gap.swap(0, Ordering::Relaxed);
    for machine in &made {
        let exit = wait(machine)?;
        ensure!(exit.said.as_deref() == Some("true"), "{machine}: {exit:?}");
    }
    println!(
        "ok: a machine that uses {mib} MiB and writes all the time: {copies} copies in {took} ms, in which it stood still for {} ms at the longest ({} before); every copy had all of it after {} ms",
        still / 1000,
        quiet / 1000,
        began.elapsed().as_millis()
    );
    Ok(())
}

fn tried(most: usize, rounds: usize) -> Tried {
    println!("this is {}", me()?);
    let mut words = std::env::args().skip_while(|word| word != "uses");
    if let Some(mib) = words.nth(1) {
        for _ in 0..rounds {
            a_busy_one(most - 1, mib.parse()?)?;
        }
        return Ok(());
    }
    for round in 1..=rounds {
        copies_go_on(most - 1, round)?;
    }
    // The other end of the connection it looks at is mforkd.
    if !std::env::args().any(|word| word == "killed") {
        let mut tries = 1;
        while !a_copy_is_put_right(most - 1)? {
            tries += 1;
            ensure!(tries <= 5, "each of 5 tries was too slow to see it");
        }
    }
    if std::env::args().any(|word| word == "dies") {
        mforkd_dies(most - 1)?;
    }
    all_there_may_be(most, "after those")?;
    a_bomb_is_ended(most)
}

fn main() {
    let given: Vec<usize> = std::env::args()
        .skip(1)
        .filter_map(|word| word.parse().ok())
        .collect();
    let most = given.first().copied().unwrap_or(4).max(3);
    let rounds = given.get(1).copied().unwrap_or(3);
    match tried(most, rounds) {
        Ok(()) => println!("fork-try: held"),
        Err(why) => println!("fork-try: {why}"),
    }
    // Its output is read from the machine while the machine runs.
    loop {
        std::thread::park();
    }
}
