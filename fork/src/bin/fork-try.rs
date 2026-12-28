//! Shows that a copied machine goes on where the original was, knowing
//! which it is: a number only in memory and a file only on the disk are in
//! both, and each ends in its own way.

use std::time::Instant;

use virtax_fork::{Fork, fork, me, say, wait};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let copies = std::env::args().nth(1).map_or(Ok(3), |n| n.parse())?;
    let rounds = std::env::args().nth(2).map_or(Ok(3), |n| n.parse())?;
    println!("machine {} starts", me()?);
    for round in 0..rounds {
        let kept = Box::new(me()?);
        std::fs::write("/before", format!("round {round}"))?;
        let began = Instant::now();
        match fork(copies)? {
            Fork::Copy(nth) => {
                say(&format!(
                    "I am {}, and remember being {kept}; on the disk: {}",
                    me()?,
                    std::fs::read_to_string("/before")?
                ))?;
                std::process::exit(10 + i32::try_from(nth)?);
            }
            Fork::Original(made) => {
                println!("round {round}: {} copies in {} ms", made.len(), began.elapsed().as_millis());
                for machine in made {
                    let exit = wait(&machine)?;
                    println!("  {machine} ended with {:?}: {}", exit.code, exit.said.unwrap_or_default());
                }
                println!("round {round}: all told after {} ms", began.elapsed().as_millis());
            }
        }
    }
    println!("fork-try is done");
    std::thread::park();
    Ok(())
}
