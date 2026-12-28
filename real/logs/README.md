# What the proof said

| Log | Run | Programs |
|---|---|---|
| `forks`, `many` | 52360371101 | commit b81f011f |
| `three`, `two`, `demo`, `keys` | 52357077175 | commit ee0d8b3c, which differs from the other in the proof alone |

All of 28 December 2026, on GitHub's `ubuntu-26.04` runners. The virtax programs in all of them were built in run 52348835152.

Other runs that day, with the same programs:

- 32 copies took 0.3 to 1.8 s, by how busy the host was. On two workers on a slow host, each a virtual machine in a virtual machine, a fork took up to 15 s, longer than the check of the open connection can wait, so that run says nothing of it.
- Once, 1 of 32 copies ended a moment after it was started, because the program that runs a virtual machine had ended with an error. `mfork wait` told that it had ended, the other 31 were whole, and the proof stopped there as it should. Why it ended is not known: its log was not kept. The next run keeps such logs, and it did not happen again.
- A pool of 12 GiB was full after 48 rounds of forks by one machine, and a machine of 1 GiB found no room for its fifth round on a host of 8 GB. [NOTES.md](../../mforkd/NOTES.md) says why the first is so.
- The queens said 12 ways once, and there are 10. A machine that found no room for its copies ended with 1, as one that has a way does, and was counted. It can be seen in runs that said 10 as well, which came to 52 machines and not to the 54 the tree has. Now a machine that has no room waits, and says so when none comes, and 5 queens make 54.
