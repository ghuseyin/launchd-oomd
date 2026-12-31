# launchd-oomd (prototype)

A small userspace OOM killer for macOS that behaves like systemd-oomd: it acts when the machine *stalls*, not when memory merely looks full.
The name follows systemd-oomd: launchd is what systemd is on Linux, and it runs this service. Not part of macOS or launchd,
and not affiliated with Apple or systemd. MIT licensed, see [LICENSE](LICENSE).

- **When:** for 10 of the last 15 seconds, at least 80 MB/s is read back from swap while at least 80 MB/s is still written to it (stall);
  or swap reaches 85 % of RAM while memory is low and swap is still being written (ceiling);
  or, under the same two conditions, less than 1 GB of room is left for swap, in its files and on the disk together (room).
- **Whom:** one whole job of a normal user, never system processes or `--omit REGEX`. The job with the highest
  *size + growth since the trouble began* goes; jobs under 10 % of RAM are left alone.
- **After:** one job per round; 15 s of waiting after a stall, after the other two only until the memory is back (10 s at most).
  The next such kill needs a write rate measured after that wait.

Without `--kill` it only logs what it would do. A decision is logged with the minute before it and the largest jobs, so that
it can be judged later; `--log FILE` keeps at most 10 MB. Nothing ever leaves the machine. `--status` shows the current jobs.

    cargo build --release
    sudo ./install.sh --omit 'REGEX'     # start log-only; add --kill to act
    sudo ./install.sh start|stop|remove  # never starts at boot, restarts after a crash

## What is a job?

A process group, together with the groups it detached (children in a session of their own, without a terminal).
Commands typed into a shell stay separate jobs, so one tab dies, not the terminal. When a job is killed, all its living
descendants go too. An application counts as one job and is only a victim with `--apps`.
An omitted process also protects what it started: omit a CI runner and only its current job can be killed.

## Tests

    cargo test                                                            # rules, recordings, real processes
    cargo build --release --examples                                      # the load program for the next line
    cargo test --release --test live -- --ignored --test-threads=1        # real memory pressure (~20 GB on a 16 GB Mac), 4 minutes

An installed launchd-oomd with `--kill` sees the last line as a stall and can kill it: stop it first.
The `full_disk` tests fill the disk, so they are skipped unless `LIVE_ON_CI` is set: only for a throwaway Mac.

## Known limits

- A young job over half the size of an old hog goes first; a leak below half of a bystander is missed.
- If two jobs both grew since the trouble began, the bigger one goes, even if the other is the leak.
- Many unrelated jobs, each under the minimum size: nobody is killed (`NO-VICTIM` in the log).
- Processes of root and of the system are never killed, so a `sudo` command or a virtual machine run by
  Apple's Virtualization framework can still exhaust memory.
- A process that has left the group *and* lost its parent is a job of its own.
- Slowdown from compression alone is ignored on purpose.
- A disk that is full from the start: swap is never written, so neither the ceiling nor the room rule acts.
- Space that macOS could free by itself (purgeable) does not count as room. On a nearly full disk a job can be killed although
  macOS might have made room, or although the job would just have fitted.
- **Stalls are missed on slow virtual Macs.** On GitHub's hosted Macs (7 GB) jobs nearly stood still while the system wrote to
  swap for 10 seconds and more and read back only a few MB/s. The live tests that expect a kill can fail there.
  Counting the writes as well found most of these stalls, but then a healthy job could be killed instead of the leak.
- Tuned on one machine only: macOS 27.3.1, 16 GB, fast internal SSD.
