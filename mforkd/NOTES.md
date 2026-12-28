# Notes on mfork

- If a limit lets in only some of the copies asked for, those are made, and the original reads `-` in place of each other one. One call makes at most 64 copies.
- A machine is one user here: any program in it may fork it, and end the copies it made. What is to be kept apart belongs in another machine.
- The proof is built with the feature `dies`, which lets a machine make `mforkd` end at a chosen place. A plain build doesn't have it.
- Limited keys are a new version of the cluster's rules, 14 here. A version of virtax with other rules 14 can't take over such a cluster.
- Who a machine belongs to and what a key uses are counted anew from the cluster's state at each change that a limited key asks for. That is quick for hundreds of keys and has not been measured for many thousands.
- At most 256 keys can be under one limited key, so a tree has at most 256 machines under any one of them.
- Random numbers: the kernel of a copy seeds itself anew, so `/dev/urandom` and `getrandom` differ in each. State a program made from them before the fork is in all copies. A hook in `/etc/mfork/copy.d` can renew it, but the copy's other processes run beside the hook: a server that must not repeat a number even in that moment is paused in `before.d` (`kill -STOP`), let go on in `original.d`, and restarted or reseeded in `copy.d`.
- Connections: only TCP connections are ended, and only those of processes the caller may look into, which is all of them for root. The other end isn't told by the copy, as it still talks with the original.
- Each fork freezes what was written to the disk since the last, and virtax keeps those layers as long as something is made on them. That counts for the key's storage, so a machine that forks for ever meets that limit in the end. A pool that is full stops all machines on it.
- A machine that writes much and forks again and again can fill a small host. On one of 8 GB, a machine of 1 GiB with 600 MiB in use got its copies three times in a row; at the fourth or fifth fork the cluster found no room for all of them, and said so.
- Captures take turns with everything else on the host: with 2 processors and 31 machines that all fork at once, one takes seconds.
- Anyone who starts a machine from a capture of a copy gives it the copy's labels, unless they name others. It then looks like one more copy of the same original.
- A code given to `mfork exit` is kept by the cluster. That of a program that is the machine's command is told by virtax's worker, which on a host with far too much to do may miss it; `mfork wait` then reads `-`.
- Tested with one control node and with three, and with a copy that moved to another worker and forked there. A move in the very moment of a fork was not tried.
- A copied program can wait longer than usual while a new leader is chosen. If `mforkd` is killed, its parent process starts it again within about a second; if the parent is killed too, virtax's worker does, which can take up to half a minute.
- One run landed on a kind of GitHub runner whose kernel refused to go on with virtual processors ("entry failed on cpu 0"); all machines there ended, and nothing can be said from it.
