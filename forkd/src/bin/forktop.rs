//! Shows the machines of the cluster as the tree their forks made, as it
//! grows and shrinks:
//!
//!     VIRTAX_API=… VIRTAX_API_KEY=… forktop [--record]
//!
//! With a limited key it is that key's tree. `--record` writes each change of
//! the tree instead, with the milliseconds since it began, for a program.

use std::collections::BTreeMap;
use std::io::Write;
use std::time::{Duration, Instant};

use anyhow::Context;
use virtax_client::Api;
use virtax_cluster_proto::{Placed, placed};
use virtax_control_api::machine;
use virtax_machine::proto::Phase;

const LOOKS: Duration = Duration::from_millis(50);

type Copies<'a> = BTreeMap<&'a str, Vec<&'a Placed>>;

fn label<'a>(machine: &'a Placed, name: &str) -> &'a str {
    machine.labels.get(name).map_or("", String::as_str)
}

/// `text`, which a program in a machine chose, as it may be shown.
fn plain(text: &str) -> String {
    text.chars()
        .map(|one| if one.is_control() { ' ' } else { one })
        .collect()
}

fn how(machine: &Placed) -> String {
    match (&machine.ended, machine.phase(), machine.wanted()) {
        (Some(placed::Ended::Code(code)), Phase::Stopped, _) => format!("ended with {code}"),
        (_, Phase::Stopped, Phase::Stopped) => String::from("ended"),
        (_, Phase::Stopped, _) => String::from("starting"),
        (_, phase, _) => format!("{phase:?}").to_lowercase(),
    }
}

fn drawn(copies: &Copies, machine: &Placed, before: &str, last: Option<bool>, lines: &mut Vec<String>) {
    let (own, under) = match last {
        None => ("", ""),
        Some(true) => ("└─ ", "   "),
        Some(false) => ("├─ ", "│  "),
    };
    lines.push(format!(
        "{before}{own}{}  {}  {}",
        machine.id,
        how(machine),
        plain(label(machine, "fork.said"))
    ));
    let before = format!("{before}{under}");
    let of = copies.get(machine.id.as_str()).map_or(&[][..], Vec::as_slice);
    for (at, copy) in of.iter().enumerate() {
        drawn(copies, copy, &before, Some(at + 1 == of.len()), lines);
    }
}

fn tree(machines: &[Placed]) -> Vec<String> {
    let mut copies = Copies::new();
    for machine in machines {
        copies.entry(label(machine, "fork.of")).or_default().push(machine);
    }
    for of in copies.values_mut() {
        of.sort_by_key(|machine| {
            let made = machine.made.unwrap_or_default();
            let nth: usize = label(machine, "fork.nth").parse().unwrap_or(0);
            // The copies of one call are made within moments, in any order.
            (label(machine, "fork.call").is_empty(), nth, made.seconds, made.nanos)
        });
    }
    let mut lines = Vec::new();
    for machine in machines {
        let of = label(machine, "fork.of");
        if of.is_empty() || !machines.iter().any(|other| other.id == of) {
            drawn(&copies, machine, "", None, &mut lines);
        }
    }
    lines
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let record = std::env::args().any(|word| word == "--record");
    let api: Api = std::env::var("VIRTAX_API")
        .context("VIRTAX_API names the cluster's API")?
        .parse()?;
    let proof = std::env::var("VIRTAX_API_KEY").context("VIRTAX_API_KEY is a key of it")?;
    let services = api.reach(Some(proof.parse()?)).await?;
    let began = Instant::now();
    let mut shown = Vec::new();
    loop {
        let list = machine::ListRequest::default();
        match services.machine.clone().list(list).await {
            Ok(found) => {
                let machines = found.into_inner().machines;
                let lines = tree(&machines);
                if lines != shown {
                    let mut out = std::io::stdout().lock();
                    if record {
                        writeln!(out, "@{} {}", began.elapsed().as_millis(), lines.len())?;
                    } else {
                        write!(out, "\x1b[H\x1b[2J{} machines\n\n", lines.len())?;
                    }
                    for line in &lines {
                        writeln!(out, "{line}")?;
                    }
                    out.flush()?;
                    shown = lines;
                }
            }
            Err(status) => eprintln!("forktop: {}", status.message()),
        }
        tokio::time::sleep(LOOKS).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_are_drawn_under_what_they_are_copies_of() {
        let machine = |id: &str, of: &str, nth: &str| Placed {
            id: String::from(id),
            labels: [("fork.of", of), ("fork.nth", nth), ("fork.call", "c")]
                .map(|(name, value)| (String::from(name), String::from(value)))
                .into(),
            phase: Phase::Running as i32,
            ..Default::default()
        };
        let lines = tree(&[
            machine("b", "root", "1"),
            machine("root", "", ""),
            machine("a", "root", "0"),
            machine("a0", "a", "0"),
        ]);
        let ids: Vec<&str> = lines.iter().map(|line| line.split("  running").next().unwrap_or("")).collect();
        assert_eq!(ids, ["root", "├─ a", "│  └─ a0", "└─ b"]);
    }
}
