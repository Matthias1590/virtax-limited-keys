# mfork

`fork()` for a whole virtual machine, called by a program inside it. A fork of [virtax](https://github.com/boxd-sh/virtax) 0.1.25 ([its own README](VIRTAX.md)).

```sh
$ mfork 3
original mch_41ab0c… mch_6c57fe… mch_3afd32…
```

That line is what the machine that asked reads. There are now three more machines, each a copy of it at that moment: memory, disk, every running process. In each of them the same command prints something else: `copy 0`, `copy 1`, `copy 2`. A shell script can split a running database in one line, and the database need not know.

```sh
set -- $(mfork 4)
if [ "$1" = copy ]; then
    try_plan "$2" && mfork say "it works"   # for real, on a live copy of everything
    mfork exit 0                            # ends the copy, whatever else runs in it
fi
shift
for copy in "$@"; do mfork wait "$copy"; done
```

`mfork wait` tells how a copy ended and what it said, and removes it with whatever it made that still runs. `mfork kill` ends a copy and everything that was made from it. One call makes at most 64 copies, and a word is at most 255 characters.

## The two hard parts

**Who is asking?** After a fork two machines hold the same memory, so any token, key or machine id inside them is in both. So nothing a machine says about itself is believed, and there is no secret in it at all. Virtax's worker can tell a host service which machine a connection comes from (`WhoIs`), and [`mforkd`](mforkd/src/main.rs) is one. A copy has an address of its own and is another caller from its first packet on. The program repeats one question that both may ask, and each gets its own answer.

**Who stops it?** A program that can copy its machine can do so for ever. Every copy is therefore made with an API key of its own, *under* the key of the machine it is a copy of: the tree of machines is a tree of keys. A key has limits on machines, processors, memory and storage, and what is made with a key counts for every key above it too. This is judged where the cluster agrees on a change, on every node, in the one order all nodes apply changes in ([`limited.rs`](cluster/src/apply/limited.rs)). So:

- A fork bomb of machines comes to exactly the number it was given. At its limit it is refused before anything is captured, so it doesn't keep the host busy with captures either.
- `mfork kill` first revokes one key. From that change on nothing in the whole subtree can make another machine, whatever it had already asked for, so what is there can be counted and removed. Forking faster doesn't help. Machines that exist go on running until they are stopped, which is what `kill` does next.
- `mforkd` holds the operator's key of the cluster, and never acts with it in its own name. It says which machine a call is for, and the control node answers as if the call were made with that machine's key ([`gate.rs`](control/bin/src/gate.rs)).

Virtax had no keys with limits: a key could do all its person could. [LIMITED_KEYS.md](LIMITED_KEYS.md) is about them; they are of use without `mfork` too.

**And if mforkd dies halfway?** It keeps nothing it can't lose. Whose copy a machine is, by which call and which of them, stands on the copy in the cluster's state, and what the call captured says whether the call is over. The program inside goes on asking. The next mforkd takes back the keys and disks of copies that were half made, makes the missing ones from the same capture, and gives the answer the first would have given: each copy is made once, all from the same moment. If nobody asks again, what is left is cleared away at that machine's next fork or when it is killed.

## What was there before, and what is new

Copying a machine from the inside is not a new idea. [SnowFlock](https://aosabook.org/en/v1/snowflock.html) (2009) had it on Xen: a program asks for a ticket for a number of clones, the scheduler may grant fewer, and clones know themselves by a number. [Mitos](https://mitos.run/) describes sandboxes that fork themselves, with a budget for the whole tree carried in signed tokens; in the copy of its source we could read, of July 2026, that was designed and not yet switched on. [Mitosis](https://github.com/jackoregankenny/mitosis) has it as a design as well. Many services fork a running machine from the outside, and virtax is one.

New here, as far as we could find:

- **The limit is on the whole tree, and the cluster decides it.** Every machine a copy makes, at any depth, counts for all above it, in the same agreed step that makes the machine. There is no count kept beside it that could lag, and no token that says what is left.
- **One revocation ends a tree that is still growing.** It is one change in the cluster's order, so there is nothing to race.
- **A fork is made once, also if the service that makes it dies in the middle.** That was tried at every step of it.
- **A copy needs nothing new inside.** No agent, no token to replace: the network says who is calling.

## See it

[`real/up`](real/up) installs the cluster on one throwaway machine with KVM and Ubuntu 26.04, a GitHub runner for instance, with these programs in place of the released ones. It changes that machine's network and doesn't undo it.

```sh
# build: see .github/workflows/real.yml, which does all of this
MFORKD=ours/mforkd real/up ours
real/demo ours      # the two demos below
real/forks ours     # the proof
```

- [`what-if.sh`](fork/what-if.sh): a live Redis that is only in memory has grown too large. It makes four copies of its machine, and each tries another way to shrink it on its own copy of the running database, and checks every order. The original, which nothing happened to meanwhile, does the one that worked.
- [`queens.rs`](fork/src/bin/queens.rs): places queens on a chessboard and never takes one back. Where there is a choice, the machine makes a copy for each.
- [`forktop`](mforkd/src/bin/forktop.rs) shows the tree of machines while it grows.

From Rust: `virtax_fork::{fork, wait, kill, say}` ([`fork/src/lib.rs`](fork/src/lib.rs), no dependencies). From anything else: run `mfork`, or speak its few lines of HTTP.

## Proof

On real virtual machines, on GitHub runners with 2 processors and 8 GB of memory, on 28 December 2026. [`fork-try.rs`](fork/src/bin/fork-try.rs) runs in the machine and forks it; the run is in [`real.yml`](.github/workflows/real.yml).

| What | What came of it |
|---|---|
| 4 copies of one machine, 10 rounds | made in 114 to 176 ms. Each had a number that was only in memory and a file that was only on the disk, as they were at the call, and told how it ended |
| 32 copies of one machine, 3 rounds | made in 248 to 260 ms after a first in 288 ms, the same checks |
| `mforkd` ends itself at each of 11 places, from before the capture to before the last removal, once each | every call still made its 4 copies, each once, all from the call's moment; nothing was left behind |
| `mforkd` killed 12 times at random moments | the same |
| A copy that does nothing but fork, given 3 machines | came to 3, left room for exactly one beside it, and was ended whole in 251 ms |
| The same with room for 31 machines | came to 31, left room for exactly one beside it, and was ended whole in 2.7 s |
| One more than the most | refused, each time |
| The key of a running fork bomb revoked | no machine was made after that |
| 5 queens, a machine for every choice, up to 5 deep | 10 ways, 50 machines in all, 44 of them at once, 31 s with the start |

After each run with 4 copies the cluster was looked through: it held the one machine, its disk and what they were made from, and nothing else.

Virtax waits up to half a minute before it starts a service again that keeps ending, and a call that this falls into takes that much longer. One run landed on another kind of runner whose kernel refused to go on with virtual processors ("entry failed on cpu 0"); all machines there ended, and nothing can be said from it.

## What it doesn't do

- Connections don't fork. A copy has another address, so what the original had open to the outside hangs in the copy until it times out. Connections inside the machine go on.
- A copy has the original's random state in memory. A program that must not repeat a random number has to seed again after a fork, as with fork(2).
- Each fork freezes what was written to the disk since the last, and virtax keeps those layers as long as something is made on them. That counts for the key's storage, so a machine that forks for ever meets that limit in the end.
- If a limit lets in only some of the copies asked for, those are made, and the original reads `-` in place of each other one.
- Every copy writes to a layer of its own, and every fork begins a new one: a pool that is full stops all machines on it. A key's storage limit is what keeps a tree of machines from filling the pool.
- At most 256 keys can be under one limited key, so a tree has at most 256 machines under any one of them.
- Anyone who starts a machine from a capture of a copy gives it the copy's labels, unless they name others. It then looks like one more copy of the same original.
- 33 to 44 machines of 128 MB are what the proof ran on one runner. Captures take turns with everything else on its 2 processors: at 31 machines that all fork at once, one takes seconds.
- The proof ran with one control node and one worker. Copies placed on another worker by virtax have not been tried, nor a machine that is moved while it forks.
- Machines on a network reach each other, so copies can talk to the original. Give a key a network of its own.
