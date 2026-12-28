# mfork

`fork()` for a whole virtual machine, called by a program inside it. A fork of [virtax](https://github.com/boxd-sh/virtax) 0.1.25 ([its own README](VIRTAX.md)).

```sh
$ mfork 3
original mch_41ab0c… mch_6c57fe… mch_3afd32…
```

That line is what the machine that asked reads. There are now three more machines, each a copy of it at that moment: memory, disk, every running process. In each of them the same command prints something else: `copy 0`, `copy 1`, `copy 2`. So a shell script, a database and the agent driving both split in one line, and need not know how.

```sh
set -- $(mfork 4)
if [ "$1" = copy ]; then
    try_plan "$2" && mfork say "it works"   # for real, on a live copy of everything
    exit
fi
shift
for copy in "$@"; do mfork wait "$copy"; done
```

`mfork wait` tells how a copy ended and what it said, and removes it. `mfork kill` ends a copy and everything that was made from it.

## The two hard parts

**Who is asking?** After a fork two machines hold the same memory, so any token, key or machine id inside them is in both. Nothing in the memory can tell the copy from the original. So nothing in the memory is asked: there is no secret in the machine at all. [`forkd`](forkd/src/main.rs), a virtax host service, learns from the worker which machine a connection comes from. A copy has an address of its own and is another caller from its first packet on. The program repeats one question that both may ask, and each gets its own answer.

**Who stops it?** A program that can copy its machine can do so for ever. Every copy is therefore made with an API key of its own, *under* the key of the machine it is a copy of: the tree of machines is a tree of keys. A key has limits on machines, processors, memory and storage, and what is made with a key counts for every key above it too. This is judged where the cluster agrees on a change, on every node, in the one order all nodes apply changes in ([`limited.rs`](cluster/src/apply/limited.rs)). So:

- A fork bomb of machines comes to exactly the number it was given, also if it asks several control nodes at once.
- `mfork kill` first revokes one key. From that change on nothing in the whole subtree can make another machine, whatever it had already asked for, so what is there can be counted and removed. It can't be outrun.
- `forkd` holds one key of the cluster and never acts with it in its own name. It says which machine a call is for, and the control node answers as if the call were made with that machine's key ([`gate.rs`](control/bin/src/gate.rs)).

Virtax had no keys with limits: a key could do all its person could. [LIMITED_KEYS.md](LIMITED_KEYS.md) is about them; they are of use without `mfork` too.

**And if forkd dies halfway?** It keeps nothing it can't lose. Whose copy a machine is, and by which call, stands on the copy in the cluster's state. The program inside goes on asking, and the next forkd answers from there and clears away what was half made.

## See it

[`real/up`](real/up) installs the cluster on one throwaway machine with KVM and Ubuntu 26.04, a GitHub runner for instance, with these programs in place of the released ones. It changes that machine's network and doesn't undo it.

```sh
# build: see .github/workflows/real.yml, which does all of this
FORKD=ours/forkd real/up ours
real/demo ours      # the two demos below
real/forks ours     # the proof
```

- [`what-if.sh`](fork/what-if.sh): a live Redis that is only in memory has grown too large. The machine forks into four, each tries another way to shrink it on its own copy of the running database, and checks every order. The original, which nothing happened to meanwhile, does the one that worked.
- [`queens.rs`](fork/src/bin/queens.rs): places queens on a chessboard with no search in the program. At every choice the machine becomes one machine for each.
- [`forktop`](forkd/src/bin/forktop.rs) shows the tree of machines while it grows.

From Rust: `virtax_fork::{fork, wait, kill, say}` ([`fork/src/lib.rs`](fork/src/lib.rs), no dependencies). From anything else: run `mfork`, or speak its few lines of HTTP.

## Proof

@@PROOF@@

## What it doesn't do

- Connections don't fork. A copy has another address, so what the original had open to the outside hangs in the copy until it times out. Connections inside the machine go on.
- A copy has the original's random state in memory. A program that must not repeat a random number has to seed again after a fork, as with fork(2).
- Each fork freezes what was written to the disk since the last, and virtax keeps those layers as long as something is made on them. That counts for the key's storage, so a machine that forks for ever meets that limit in the end.
- If a limit lets in only some of the copies asked for, those are made and the original is told which.
- The proof ran with one control node and one worker. Copies placed on another worker by virtax have not been tried, nor a machine that is moved while it forks.
- Machines on a network reach each other, so copies can talk to the original. Give a key a network of its own.
