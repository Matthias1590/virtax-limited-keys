# Limited keys

For [virtax](https://github.com/boxd-sh/virtax) 0.1.25 ([start here](README.md)): an API key that can be handed to someone, or to a program you don't trust, such as an AI agent. In virtax a key can do everything its person can. A limited key can

- start machines only from the points you name, on the networks you name;
- have at most so many machines, processors, memory and storage at once;
- see, change and reach into only what was made with it.

Everything else looks as if it weren't there.

```sh
vx key create --from-point agent-template --machines 5 --cpus 10 --memory 20GiB --storage 100GiB
```

With that key an agent forks the template, runs commands in its forks, captures them, forks those, and hands a narrower key to an agent of its own. When you revoke the key, its open commands and tunnels end as soon as the control node they go through applies the revocation, and every key made under it goes too. Its machines stay, and are yours.

## Elsewhere

Sharing a host by limits is well known. [Incus](https://linuxcontainers.org/incus/docs/main/reference/projects/) has projects with a limit on instances, processors, memory and disk, and can hold a user to some of them. [OpenStack](https://docs.openstack.org/keystone/latest/admin/unified-limits.html) has limits for each project, and for a parent with its children, two levels deep. Virtax 0.1.25 has neither. Here the limits are on the key itself, whoever holds a key can make narrower ones without asking the operator, at any depth, and all count for each key above.

## Where it is decided

Not at the door. A virtax cluster agrees on every change and each node applies the changes in the same order. A change asked for with a limited key travels as `ByKey { key, at, change }` and is judged at that moment, on every node, against the state it is applied to ([`limited.rs`](cluster/src/apply/limited.rs)). Two things follow:

- **No race past a limit.** Requests sent to several control nodes at once are applied one after another. The first that would pass a limit is undone, on every node alike.
- **No use after revocation.** A change that was already under way when the key was revoked is refused, also when the leader dies in between and also through a node that hasn't heard of the revocation.

What changes nothing (lists, files, commands, consoles, tunnels) is checked at the control node ([`limited.rs`](control/bin/src/limited.rs)).

Both sides refuse by default. A kind of change or an API method that virtax adds later is closed to limited keys until someone lets it in by name, and a test fails until they do.

## What it doesn't do

- Reads and commands are judged by the state of the control node that is asked. One cut off from the others goes on serving them until it hears of the revocation. Changes can't slip through that way.
- Machines on one network reach each other, whoever made them. Name a network of the key's own.
- A key's own end is looked at once a second. At most 256 keys can be made under one limited key.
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
| Three control nodes, the leader killed as the key is revoked, with keys made and revoked on all three meanwhile (no machines) | [`limited_leaders.rs`](control/bin/tests/limited_leaders.rs) |
| One real host with one control node: every method with others' ids, a crowd at the limit, revocation under a running command and an open write, the control node restarted in between | [`real/`](real/src/main.rs) |

The last one runs on a GitHub runner, which has KVM: [`real/up`](real/up) installs virtax there and puts these programs in place of the released ones.

### What it said

On 28 December 2026 all of ten rounds in a row held. In each round 1,503 calls with others' ids told and changed nothing of theirs, one of six machines asked for at once was let in where the limit left room for one, and a running command was cut 2 to 4 ms after its key was revoked. Most of the 1,503 name a method and an id and nothing more; about 160 are whole requests.

On 30 December 2026 a server was shared with a friend by such a key ([`real/share`](real/share)), three times over: the friend saw no machine but their own, made three where the key allowed three and was refused the fourth, and of six asked for at once for one place one was let in. They could pass on a part and no more than they had, and what the other made counted for both. The limits on memory, processors and storage each refused the first thing past them. When the key was revoked neither key worked any more, and their machines were still there.

Not tried on real machines: a key's own end, and starting from a key's own point. The tests above cover those without machines.
