# Limited keys for virtax

**Share your server without handing over the keys.**

https://github.com/user-attachments/assets/b7ca0370-614a-48a0-b4d9-bd091398509c

## Why this helps virtax grow

Today, trying virtax means having your own server, or getting a key that opens everything on someone else's. With limited keys, anyone who runs virtax can let friends, students or clients in, and they can't touch anything else.

Every key you share is someone new using virtax, and some of them will want it on their own server next.

## What this is

[Virtax](https://github.com/boxd-sh/virtax) runs virtual machines on your own server. Anyone with an API key can do everything you can: see your machines, delete them, fill up the server.

This fork adds keys with a limit. You choose how many machines, processors, memory and storage a key may use, and give it to a friend, a client or an AI agent.

## What a limited key does

- **It only sees its own machines.** Yours stay hidden.
- **It stops at the limit.** One machine too many is refused, also when six are asked for at the same moment.
- **It can be split.** Your friend can give a part to someone else. Everything still counts towards your friend's limit.
- **You can take it back.** The key stops working at once, and so does every key made from it. The machines stay, and they're yours.

## Example

Give a friend room for three machines:

```sh
vx key create --name friend --machines 3 --memory 2G --from-point <point> --network <network>
```

A point is a saved machine that new ones start from. Your friend can use the points and networks you name, and nothing else.

With that key, your friend doesn't see your machines:

```
$ vx machine list
No machines.
```

After three machines, the next one is refused:

```
$ vx machine create … --name four
error: it would take the key, or one it was made with, past its limits
```

When you're done sharing:

```sh
vx key revoke <key>
```

## Try it

No server needed: fork this repository, open **Actions**, choose **try** and click **Run workflow**. It installs virtax on a GitHub machine and runs the example above, plus the demos below.

On your own machine, use one you can throw away, with KVM and Ubuntu 26.04, because the script changes its network settings. [`real.yml`](.github/workflows/real.yml) shows how to build the programs into `ours`. Then:

```sh
MFORKD=ours/mforkd real/up ours   # install virtax with our programs
real/share ours                   # the example above
real/demo ours                    # machines that copy themselves
```

## How it works

A virtax cluster agrees on every change, and all nodes apply the changes in the same order. That is where we check the limit. Two requests can't both take the last place, and nothing gets through after a key is revoked.

[LIMITED_KEYS.md](LIMITED_KEYS.md) explains this in detail, with what it doesn't do and how other systems solve it.

## Also in here: mfork

With a limit in place, it's safe to let a program make machines by itself. `mfork` lets a program copy the whole machine it runs in, with everything that is running:

```
$ mfork 3
original mch_66e47a3512f4ebcb027d mch_29ea2ff83655855a6da8 mch_f5e6d180b5503155dd48
```

Those are three running copies, made in about 0.2 seconds. They count towards the limit too. [MFORK.md](MFORK.md) has the details and two demos.

## Tests

All of this ran on real virtual machines, on GitHub's servers.

| What we tried | What happened |
|---|---|
| The example above, 3 times | Every limit held ([log](real/logs/share.txt)) |
| 1,503 calls using ids that belong to someone else, 10 times | Nothing shown, nothing changed ([log](real/logs/keys.txt)) |
| Revoking a key while its command runs, 10 times | The command stopped within 2 ms ([log](real/logs/keys.txt)) |
| Killing the mfork service 200 times | Every copy was still made exactly once ([log](real/logs/forks.txt)) |

## What is new

This is built on virtax 0.1.25 ([original README](VIRTAX.md)). During the hackathon we made:

- the limited keys: [rules](cluster/src/apply/limited.rs), [access checks](control/bin/src/limited.rs) and [commands](cli/src/account.rs)
- mfork: the [service](mforkd) and the [program](fork) inside the machine
- the [tests on real machines](real)
