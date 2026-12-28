//! Places N queens on a board so that none attacks another, all ways there
//! are, by forking the machine at every choice:
//!
//!     queens <N>
//!
//! There is no search here: nothing is tried and taken back, and no list of
//! boards is kept. Wherever the next queen can stand in more than one place
//! the machine becomes one machine for each, and each goes on as if its
//! place had been the only one.
//!
//! A machine ends with the number of ways it and its copies found. One that
//! found no room for any copy for a minute, or had a copy that didn't say, ends
//! with [`UNKNOWN`], and so does every machine above it: there is no number
//! then, rather than a wrong one.

use std::time::{Duration, Instant};

use virtax_fork::{Error, Fork, exit, fork, say, wait};

fn free(board: &[usize], n: usize) -> Vec<usize> {
    let attacked = |place: usize| {
        board
            .iter()
            .enumerate()
            .any(|(row, &queen)| queen == place || queen.abs_diff(place) == board.len() - row)
    };
    (0..n).filter(|&place| !attacked(place)).collect()
}

const UNKNOWN: i32 = 255;

/// How long a machine goes on asking while there is no room for any copy.
const NO_ROOM_AT_MOST: Duration = Duration::from_secs(60);

type Counted = Result<i32, Box<dyn std::error::Error>>;

/// The ways found by those of `copies` that were made, once all have ended.
fn found_by(copies: Vec<Option<String>>) -> Counted {
    let mut found = 0;
    for copy in copies.into_iter().flatten() {
        match wait(&copy)?.code {
            Some(code) if code != UNKNOWN => found += code,
            _ => return Err(format!("{copy} has no number").into()),
        }
    }
    Ok(found)
}

/// Goes on for one row: a copy comes back with one more queen, and the
/// machine that made it with what its copies found. Places there is no room
/// for are tried again once the copies that were made have ended.
fn next_row(
    board: &mut Vec<usize>,
    mut places: Vec<usize>,
) -> Result<Option<i32>, Box<dyn std::error::Error>> {
    let mut found = 0;
    let mut since = Instant::now();
    while !places.is_empty() {
        let copies = match fork(places.len()) {
            Ok(Fork::Copy(nth)) => {
                board.push(places[nth]);
                let queens: Vec<String> = board.iter().map(|at| (at + 1).to_string()).collect();
                say(&queens.join(" "))?;
                return Ok(None);
            }
            Ok(Fork::Original(copies)) => copies,
            Err(Error::Refused(_)) if since.elapsed() < NO_ROOM_AT_MOST => {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            Err(why) => return Err(why.into()),
        };
        let mut made = copies.iter().map(Option::is_some);
        places.retain(|_| !made.next().unwrap_or(false));
        found += found_by(copies)?;
        since = Instant::now();
    }
    if found >= UNKNOWN {
        return Err("more ways than an exit code can tell".into());
    }
    Ok(Some(found))
}

/// Ends this copy with `code`, which mforkd keeps for the machine it is a copy
/// of. An exit code of the program alone is told by virtax's worker, which on
/// a busy host may miss it.
fn end(code: i32) -> ! {
    if let Ok(code) = u8::try_from(code) {
        let _ = exit(code);
    }
    std::process::exit(UNKNOWN)
}

fn main() {
    let n = std::env::args()
        .nth(1)
        .and_then(|n| n.parse().ok())
        .unwrap_or(4);
    let mut board: Vec<usize> = Vec::new();
    loop {
        let places = free(&board, n);
        if board.len() == n || places.is_empty() {
            end(i32::from(board.len() == n));
        }
        let first = board.is_empty();
        let told = next_row(&mut board, places);
        if first && board.is_empty() {
            match told {
                Ok(found) => println!("{n} queens: {} ways", found.unwrap_or(0)),
                Err(why) => println!("not counted: {why}"),
            }
            // Its output is read from the machine while the machine runs.
            loop {
                std::thread::park();
            }
        }
        match told {
            Ok(None) => {}
            Ok(Some(found)) => end(found),
            Err(why) => {
                eprintln!("{why}");
                end(UNKNOWN);
            }
        }
    }
}
