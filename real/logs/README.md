# What the proof said

`forks`, `many`, `three`, `demo` and `keys` are of one run, [52389240558](https://github.com/Matthias1590/virtax-limited-keys/actions/runs/52389240558), of commit a0150c4a, on 28 December 2026 on GitHub's `ubuntu-26.04` runners. `two` is of run [52401311829](https://github.com/Matthias1590/virtax-limited-keys/actions/runs/52401311829), of commit dbe4d881, with the same programs. Each file is what one job said, without the setting up.

`two` needs a host that can run virtual machines three deep, which some of GitHub's can't, so it is tried on five at a time. In run 52401311829 two of the five could and both held; the other three say so and test nothing. In two earlier runs the script stopped at the last step for reasons of its own: it took it for an error that the copy that had moved was done and gone before it was answered, and then it asked a machine that had ended what it had said.

Other runs that day, of earlier commits. What differs between them is the proof and the demos, not `mforkd` or virtax:

- 32 copies took 0.3 to 1.8 s, by how busy the host was. On two workers on a slow host, each a virtual machine in a virtual machine, a fork took up to 15 s, longer than the check of the open connection can wait, so that run says nothing of it.
- Once, 1 of 32 copies ended a moment after it was started, because the program that runs a virtual machine had ended with an error. `mfork wait` told that it had ended, the other 31 were whole, and the proof stopped there as it should. Why it ended is not known: its log was not kept. The runs since keep such logs, and it has not happened again.
- A pool of 12 GiB was full after 48 rounds of forks by one machine, and a machine of 1 GiB found no room for its fifth round on a host of 8 GB. [NOTES.md](../../mforkd/NOTES.md) says why the first is so.
- The queens said 12 ways once, and there are 10. A machine that found no room for its copies ended with 1, as one that has a way does, and was counted. It can be seen in runs that said 10 as well, which came to 52 machines and not to the 54 the tree has. Now a machine that has no room waits, and says so when none comes, and 5 queens make 54.
- Once the queens had no number with room for all, because the exit code of 1 of 50 machines never came. Virtax's worker asks a machine for it, and most likely missed it on the busy host. The queens now end with `mfork`'s own exit, whose code is kept.
