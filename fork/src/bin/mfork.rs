//! `fork()` for a whole machine, for a program in any language: it runs this
//! and reads one line. The program that runs it is copied with the machine,
//! so the line is read once in each, and is another one in each.
//!
//!     $ mfork 3
//!     original mch_1 mch_2 mch_3      in the machine that asked
//!     copy 0                          in the first copy, and so on
//!
//! A copy that a limit did not let in is a `-` in its place.

use std::process::ExitCode;

use virtax_fork::{Error, Fork, exit, fork, fork_within, kill, me, say, wait};

const USAGE: &str = "mfork COPIES [EACH]    copy this machine; each copy may come to EACH machines
mfork wait MACHINE     wait until a copy ended, remove it, tell its code and what it said
mfork kill MACHINE     end a copy and all that was made from it
mfork say WORD         leave a word for the machine this is a copy of
mfork exit CODE        end this copy with CODE, whatever runs in it
mfork me               this machine's id";

fn run(words: &[&str]) -> Result<String, Error> {
    let told = |fork| match fork {
        Fork::Original(copies) => {
            let ids: Vec<String> = copies
                .into_iter()
                .map(|id| id.unwrap_or_else(|| "-".to_owned()))
                .collect();
            format!("original {}", ids.join(" "))
        }
        Fork::Copy(nth) => format!("copy {nth}"),
    };
    Ok(match words {
        ["wait", machine] => {
            let exit = wait(machine)?;
            let code = exit.code.map_or_else(|| "-".to_owned(), |code| code.to_string());
            format!("{code} {}", exit.said.unwrap_or_default())
        }
        ["kill", machine] => {
            kill(machine)?;
            String::new()
        }
        ["say", word] => {
            say(word)?;
            String::new()
        }
        ["exit", code] if code.parse::<u8>().is_ok() => {
            match exit(code.parse().unwrap_or(1))? {}
        }
        ["me"] => me()?,
        [copies] if copies.parse::<usize>().is_ok() => told(fork(copies.parse().unwrap_or(1))?),
        [copies, each] if copies.parse::<usize>().is_ok() && each.parse::<u32>().is_ok() => told(
            fork_within(copies.parse().unwrap_or(1), each.parse().unwrap_or(1))?,
        ),
        _ => USAGE.to_owned(),
    })
}

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    match run(&words.iter().map(String::as_str).collect::<Vec<_>>()) {
        Ok(said) => {
            if !said.is_empty() {
                println!("{said}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("mfork: {error}");
            ExitCode::FAILURE
        }
    }
}
