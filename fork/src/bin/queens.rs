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
//! could not make a copy for each place, or had a copy that didn't say, ends
//! with [`UNKNOWN`], and so does every machine above it: there is no number
//! then, rather than a wrong one.

use virtax_fork::{Fork, fork, say, wait};

fn free(board: &[usize], n: usize) -> Vec<usize> {
    let attacked = |place: usize| {
        board.iter().enumerate().any(|(row, &queen)| {
            queen == place || queen.abs_diff(place) == board.len() - row
        })
    };
    (0..n).filter(|&place| !attacked(place)).collect()
}

const UNKNOWN: i32 = 255;

fn main() {
    if let Err(why) = placed() {
        println!("not counted: {why}");
        std::process::exit(UNKNOWN);
    }
}

fn placed() -> Result<(), Box<dyn std::error::Error>> {
    let n = std::env::args().nth(1).and_then(|n| n.parse().ok()).unwrap_or(4);
    let mut board: Vec<usize> = Vec::new();
    loop {
        let places = free(&board, n);
        if board.len() == n || places.is_empty() {
            std::process::exit(i32::from(board.len() == n));
        }
        match fork(places.len())? {
            Fork::Copy(nth) => {
                board.push(places[nth]);
                let queens: Vec<String> = board.iter().map(|at| (at + 1).to_string()).collect();
                say(&queens.join(" "))?;
            }
            Fork::Original(copies) => {
                let mut found = 0;
                for copy in copies {
                    let copy = copy.ok_or("the key's limits are too low")?;
                    match wait(&copy)?.code {
                        Some(code) if code != UNKNOWN => found += code,
                        _ => return Err(format!("{copy} has no number").into()),
                    }
                }
                if board.is_empty() {
                    println!("{n} queens: {found} ways");
                    loop {
                        std::thread::park();
                    }
                }
                if found >= UNKNOWN {
                    return Err("more ways than an exit code can tell".into());
                }
                std::process::exit(found);
            }
        }
    }
}
