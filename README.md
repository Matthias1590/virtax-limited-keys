# Limited keys for virtax

Share your server without handing over the keys.

[![Watch the video, 48 seconds](limited-keys.png)](limited-keys.mp4)

In [virtax](https://github.com/boxd-sh/virtax) an API key can do everything its person can, in 0.1.27 too. This fork of 0.1.25 ([its own README](VIRTAX.md)) adds keys that can't: you say how many machines, how many processors, how much memory and storage, and give the key to a friend, a student, a client or a program.

```sh
you $    vx key create --name friend --machines 3 --memory 2G …

friend $ vx machine list
No machines.                                    # yours are there, and don't show
friend $ vx machine create … --name one         # and two
friend $ vx key create --name cousin --machines 1 …
cousin $ vx machine create … --name theirs      # counts for the friend too
friend $ vx machine create … --name four
error: it would take the key, or one it was made with, past its limits

you $    vx key revoke key_6d179ece8471a3c9ff94 # the friend's key ends, and the cousin's with it
```

- **It sees only its own.** Your machines, disks and networks look to it as if they didn't exist, also when it names them by id.
- **It can be passed on.** Whoever holds a key makes narrower ones without asking you, at any depth. All that is made under a key counts for every key above it.
- **It holds under pressure.** Of six machines asked for at once for one free place, one is let in. The limit is judged where the cluster agrees on a change, on every node, in the one order all nodes apply changes in, so there is no count beside it that could lag.
- **It ends at once.** A running command was cut 2 to 4 ms after its key was revoked. The machines stay, and are yours.

[LIMITED_KEYS.md](LIMITED_KEYS.md) has how it is decided, what it doesn't do, what other systems have, and every test. The session above is [`real/share`](real/share), run on a real host, three times over each time: [its log](real/logs/share.txt).

## What it makes possible: a machine that copies itself

A program that may start machines is a risk, because it can go on for ever. With a limited key it can't. So a program in a machine can be allowed to copy the whole machine it runs in, with memory, disk and every running process:

```sh
$ mfork 3
original mch_66e47a3512f4ebcb027d mch_29ea2ff83655855a6da8 mch_f5e6d180b5503155dd48
$ mfork 1
mfork: there are as many machines as its key, or one above it, may have
```

Four copies are there in about 0.2 s. A program that does nothing but copy itself comes to exactly the number its key allows, and one revocation stops the whole tree from growing. No secret is in the machine, and each copy is made once, also when the service that makes them is killed in the middle, which was tried 200 times at random moments. [MFORK.md](MFORK.md) is about it, with its demos, proof and what was there before.

## What is new here

Everything above was built during the hackathon, on virtax 0.1.25, whose own code is the rest of this repository:

- limited keys: [`cluster/src/apply/limited.rs`](cluster/src/apply/limited.rs) (the rules every node agrees on), [`control/bin/src/limited.rs`](control/bin/src/limited.rs) (what a key may read), and the flags of `vx key create` in [`cli/src/account.rs`](cli/src/account.rs);
- machines that copy themselves: [`mforkd`](mforkd) (the service on the host) and [`fork`](fork) (the program inside);
- the tests on real machines: [`real`](real).

## Try it

In your own fork of this repository: Actions, `try`, Run workflow. It runs on real virtual machines and needs nothing of yours. Or by hand on a throwaway machine with KVM and Ubuntu 26.04, whose network it changes:

```sh
# build: see .github/workflows/real.yml
MFORKD=ours/mforkd real/up ours   # installs the cluster, with these programs in place of the released ones
real/share ours                   # the friend and the cousin
real/demo ours                    # machines that copy themselves
```
