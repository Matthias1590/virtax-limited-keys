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
- `mforkd` holds a key of the cluster, the operator's or a limited one, and never acts with it in its own name. It says which machine a call is for, and the control node answers as if the call were made with that machine's key ([`gate.rs`](control/bin/src/gate.rs)).

Virtax had no keys with limits: a key could do all its person could. [LIMITED_KEYS.md](LIMITED_KEYS.md) is about them; they are of use without `mfork` too.

**And if mforkd dies halfway?** It keeps nothing it can't lose. Whose copy a machine is, by which call and which of them, stands on the copy in the cluster's state, and what the call captured says whether the call is over. The program inside goes on asking. The next mforkd takes back the keys and disks of copies that were half made, makes the missing ones from the same capture, and gives the answer the first would have given: each copy is made once, all from the same moment. If nobody asks again, what is left is cleared away at that machine's next fork or when it is killed.

## What was there before, and what is new

Copying a machine from the inside is not a new idea. [SnowFlock](https://aosabook.org/en/v1/snowflock.html) (2009) had it on Xen: a program asks for a ticket for a number of clones, the scheduler may grant fewer, and clones know themselves by a number. [Mitos](https://mitos.run/) describes sandboxes that fork themselves, with a budget for the whole tree carried in signed tokens; in the copy of its source we could read, of July 2026, that was designed and not yet switched on. [Mitosis](https://github.com/jackoregankenny/mitosis) has it as a design as well. Many services fork a running machine from the outside, and virtax is one.

New here, as far as we could find:

- **The limit is on the whole tree, and the cluster decides it.** Every machine a copy makes, at any depth, counts for all above it, in the same agreed step that makes the machine. There is no count kept beside it that could lag, and no token that says what is left.
- **One revocation stops a tree from growing.** It is one change in the cluster's order, so there is nothing to race, and what is there can then be ended in peace.
- **A fork is made once, also if the service that makes it dies in the middle.** That was tried at 11 chosen places in it, and at 200 random moments.
- **No secret is copied, and none has to be replaced.** What is inside the machine is one small program that asks. The network says who is asking.

## See it

In your own fork of this repository: Actions, `try`, Run workflow. It runs both demos below on real virtual machines and needs nothing of yours.

Or by hand: [`real/up`](real/up) installs the cluster on one throwaway machine with KVM and Ubuntu 26.04, a GitHub runner for instance, with these programs in place of the released ones. It changes that machine's network and doesn't undo it.

```sh
# build: see .github/workflows/real.yml, which does all of this
MFORKD=ours/mforkd real/up ours
real/demo ours      # the two demos below
real/forks ours     # the proof
```

- [`what-if.sh`](fork/what-if.sh): a live Redis that is only in memory has grown too large. It makes four copies of its machine, and each tries another way to shrink it on its own copy of the running database, and checks every order. The original, which nothing happened to meanwhile, does the one that worked.
- [`queens.rs`](fork/src/bin/queens.rs): places queens on a chessboard and never takes one back. Where there is a choice, the machine makes a copy for each. Where there is no room for all of them, it waits for those it made and goes on with the rest.
- [`forktop`](mforkd/src/bin/forktop.rs) shows the tree of machines while it grows.

From Rust: `virtax_fork::{fork, wait, kill, say}` ([`fork/src/lib.rs`](fork/src/lib.rs), no dependencies). From anything else: run `mfork`, or speak its few lines of HTTP.

## Proof

On real virtual machines, on GitHub runners with 2 processors and 8 GB of memory, on 28 December 2026. [`fork-try.rs`](fork/src/bin/fork-try.rs) runs in the machine and forks it; the run is in [`real.yml`](.github/workflows/real.yml).

| What | What came of it | Log |
|---|---|---|
| 4 copies of one machine, 10 rounds | made in 174 to 232 ms, and in 67 to 330 ms on other hosts. Each had a number that was only in memory and a file that was only on the disk, as they were at the call, and told how it ended | [forks](real/logs/forks.txt) |
| 32 copies of one machine, 3 rounds | the call is answered after 241 to 364 ms. The host has 2 processors, so it takes about 8 s until all 32 have run, said what they found and are removed | [many](real/logs/many.txt) |
| A connection open to the outside while 32 copies are made | the original gets its answer over it. Each copy is told within 22 ms (106 at the most in other runs) that it has none, and connects again | [many](real/logs/many.txt) |
| 16 bytes from `/dev/urandom` in each of the 32, drawn by a hook before the call returns | all different | [many](real/logs/many.txt) |
| `mforkd` killed 200 times at random moments, during 120 rounds of 4 copies and 6 fork bombs | every call still made its 4 copies, each once, all from the call's moment, and nothing was left behind. Half of the calls took under 0.2 s, the longest 1.8 s, and 6 s in another run | [forks](real/logs/forks.txt) |
| `mforkd` ends itself at each of 11 places, from before the capture to before the last removal, once each | the same; at most 0.7 s for a call | [forks](real/logs/forks.txt) |
| Three control nodes, the one that leads killed 17 times during 40 rounds | the same; most calls took under 0.6 s, and six waited 2.9 to 4.5 s for a new leader | [three](real/logs/three.txt) |
| A copy that does nothing but fork, given 3 machines | came to 3, left room for exactly one beside it, and was ended whole in 201 ms | [forks](real/logs/forks.txt) |
| The same with room for 31 machines | came to 31, left room for exactly one beside it, and was ended whole in 1.9 s | [many](real/logs/many.txt) |
| One more than the most | refused, each time | [forks](real/logs/forks.txt) |
| The key of a running fork bomb revoked | no machine was made after that | [forks](real/logs/forks.txt) |
| Two workers, each a virtual machine with a kernel of its own | the copies came to both, 18 on each. `wait`, the limit and `kill` made no difference between them | [two](real/logs/two.txt) |
| A copy moved to the other worker while it lives | it forked there, told how it ended, and the original could make 4 again | [two](real/logs/two.txt) |
| A machine that uses 600 MiB and writes all the time, 2 copies, 3 rounds | 6.7 to 8.7 s for the call, in which the machine stood still for at most 24 ms (96 in another run). Every copy had all of the memory | [many](real/logs/many.txt) |
| `mforkd` with a limited key in place of the operator's | the same as with the operator's, and for a machine not made under that key it can do nothing | [forks](real/logs/forks.txt) |
| 5 queens, a machine for every choice, up to 5 deep | 10 ways, five times of five. 54 machines in all, 46 of them at once, 22 s with the start | [many](real/logs/many.txt) |
| The same with room for 20 or for 3 machines | too few, and it says so: "not counted" | [many](real/logs/many.txt) |

After each run with 4 copies the cluster was looked through: it held the one machine, its disk and what they were made from, and nothing else. [`real/logs`](real/logs/README.md) says which runs these are from, and what other runs showed.

If `mforkd` ends, it is started again within about a second, and a call that this falls into takes that much longer.

## Options

- **Make things anew in every copy.** Programs in `/etc/mfork/before.d`, `original.d` and `copy.d` run before a fork and after it on either side, before `mfork` returns there; those of a copy are told its number. This is the place to give a program new random numbers, a new node name or a new connection pool. The kernel's own random numbers are new in each copy without it. A program that keeps random state in its own memory (an OpenSSL inside a server, say) has it twice until it seeds again, as after fork(2), so pause it before the fork and reseed or restart it in the copy if it makes keys.
- **Connections to the outside** stay with the original. In a copy they are ended at once, without a word to the other end, so that programs see it and connect again instead of waiting for minutes. Connections inside the machine go on.
- **Hold a branch to less.** `mfork 3 5` gives each of the three copies room for 5 machines, itself and all below it. A key's storage limit does the same for disks, and keeps a tree of machines from filling the pool.
- **Hold `mforkd` itself to less.** Give it a limited key in place of the operator's, and it can act only for machines made under that key. What someone who breaks into it can do then has the same hard limit.
- **Keep copies apart.** Machines on a network reach each other, so give a key a network of its own.

[NOTES.md](mforkd/NOTES.md) has the finer print: sizes, labels, what virtax keeps of old disks.

## Next

- Sockets that go on in the copy through a proxy on the host, for clients that can't connect again.
