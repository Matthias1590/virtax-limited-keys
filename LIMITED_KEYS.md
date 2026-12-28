# Limited keys

A fork of [virtax](https://github.com/boxd-sh/virtax) 0.1.25 with one thing added: an API key that can be handed to a program you don't trust, such as an AI agent. In virtax a key can do everything its person can. A limited key can

- start machines only from the points you name, on the networks you name;
- have at most so many machines, processors, memory and storage at once;
- see, change and reach into only what was made with it.

Everything else looks as if it weren't there.

```sh
vx key create --from-point agent-template --machines 5 --cpus 10 --memory 20GiB --storage 100GiB
```

With that key an agent forks the template, runs commands in its forks, captures them, forks those, and hands a narrower key to an agent of its own. When you revoke the key, its open commands and tunnels end, and every key made under it goes too. Its machines stay, and are yours.

## Where it is decided

Not at the door. A virtax cluster agrees on every change and each node applies the changes in the same order. A change asked for with a limited key travels as `ByKey { key, at, change }` and is judged at that moment, on every node, against the state it is applied to ([`limited.rs`](cluster/src/apply/limited.rs)). Two things follow:

- **No race past a limit.** Requests sent to several control nodes at once are applied one after another. The first that would pass a limit is undone, on every node alike.
- **No use after revocation.** A change that was already under way when the key was revoked is refused, also when the leader dies in between and also through a node that hasn't heard of the revocation.

What changes nothing (lists, files, commands, consoles, tunnels) is checked at the control node ([`limited.rs`](control/bin/src/limited.rs)).

Both sides refuse by default. A kind of change or an API method that virtax adds later is closed to limited keys until someone lets it in by name, and a test fails until they do.

## What it doesn't do

- What runs inside a machine goes on after the key is revoked. Stop or remove the machine to end it.
- Whoever can run commands in a machine can read the environment and secrets of the point it was started from. Name points that hold nothing you wouldn't give the agent.
- A net keeps the egress rules of the point. A limited key can't change them.
- Storage is counted by the size a disk may grow to, plus what copies and captures have left under it, so a key can be refused before its data fills the pool.

## Proof

| What | Where |
|---|---|
| Every kind of change there is, by its number on the wire | [`apply/limited/tests.rs`](cluster/src/apply/limited/tests.rs) |
| 60 random runs of 150 changes by keys under keys: no limit passed, nothing foreign touched | same |
| Every API method there is, by name; what is foreign answers exactly as what doesn't exist | [`control/bin/tests/limited.rs`](control/bin/tests/limited.rs) |
| Three control nodes, the leader killed as the key is revoked | [`limited_leaders.rs`](control/bin/tests/limited_leaders.rs) |
| All of it on a running cluster with real machines | [`real/`](real/src/main.rs) |

The last one runs on a GitHub runner, which has KVM: [`real/up`](real/up) installs virtax there and puts these programs in place of the released ones.
