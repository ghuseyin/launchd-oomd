//! Whom to kill: processes are grouped into jobs, one whole job goes.
use crate::GB;
use regex_lite::Regex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    pub pgid: i32,
    pub uid: u32,
    /// Start time in microseconds: tells a process from a later one with the same pid.
    pub start: u64,
    /// The launchd service or app everything in it was started from; 0 if unknown.
    pub coalition: u64,
    /// Has a controlling terminal.
    pub tty: bool,
    pub footprint: u64,
    pub path: Rc<str>,
}

#[derive(Default)]
pub struct Rules {
    pub omit: Vec<Regex>,
    /// For tests: nothing else is ever touched.
    pub only: Option<Regex>,
    pub apps: bool,
    pub min_gb: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Group(i32),
    App(u64),
}

#[derive(Debug)]
pub struct Job {
    pub key: Key,
    pub footprint: u64,
    pub growth_gb: f64,
    pub members: Vec<usize>,
}

impl Job {
    pub fn gb(&self) -> f64 {
        self.footprint as f64 / GB
    }
    /// Size alone hits big bystanders, growth alone hits young ones next to an old hog. The sum handles both.
    pub fn score(&self) -> f64 {
        self.gb() + self.growth_gb.max(0.0)
    }
}

/// The outermost bundle, only for things installed as applications (not Homebrew's Python.app).
fn bundle(path: &str) -> Option<&str> {
    let apps = path.find("/Applications/")?;
    Some(&path[..apps + path[apps..].find(".app/Contents/")? + 4])
}

fn is_system(p: &Proc) -> bool {
    const PREFIXES: [&str; 5] = ["/System/", "/usr/libexec/", "/usr/sbin/", "/sbin/", "/Library/Apple/"];
    p.uid < 500 || p.path.is_empty() || PREFIXES.iter().any(|s| p.path.starts_with(s))
}

pub struct Table {
    pub procs: Vec<Proc>,
    /// Never touched: system, other than `only`, omitted, ourselves.
    kept: Vec<bool>,
    /// Started by an omitted process in its own group: not part of the job above that process.
    apart: Vec<bool>,
    pub jobs: Vec<Job>,
}

impl Table {
    pub fn new(mut procs: Vec<Proc>, rules: &Rules) -> Table {
        procs.sort_by_key(|p| (p.start, p.pid));
        let by_pid = procs.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
        let (kept, omitted) = kept(&procs, &by_pid, rules);
        let apart = apart(&procs, &by_pid, &omitted);
        let jobs = group(&procs, &by_pid, &kept, &apart);
        Table { procs, kept, apart, jobs }
    }

    pub fn victim(&self, rules: &Rules, score: fn(&Job) -> f64) -> Option<&Job> {
        self.jobs
            .iter()
            .filter(|j| j.gb() >= rules.min_gb && (rules.apps || matches!(j.key, Key::Group(_))))
            .max_by(|a, b| score(a).total_cmp(&score(b)))
    }

    /// Everything that dies with a job: its members and their living descendants, even those that opened a
    /// process group on the same terminal. A kept process (runner, Claude, system) also shields what it started.
    /// `escaped` collects such groups, so that a rescan still finds them after their parent is gone.
    fn doomed(&self, key: Key, escaped: &mut HashSet<i32>) -> Vec<&Proc> {
        let mut children: HashMap<i32, Vec<usize>> = HashMap::new();
        for (i, p) in self.procs.iter().enumerate().filter(|(i, _)| !self.kept[*i]) {
            children.entry(p.ppid).or_default().push(i);
        }
        let mut todo: Vec<usize> =
            self.jobs.iter().filter(|j| j.key == key).flat_map(|j| j.members.iter().copied()).collect();
        let is_free = |i: usize| !self.kept[i] && !self.apart[i];
        todo.extend((0..self.procs.len()).filter(|&i| is_free(i) && escaped.contains(&self.procs[i].pgid)));
        let mut seen = HashSet::new();
        while let Some(i) = todo.pop() {
            let p = &self.procs[i];
            if !seen.insert(i) {
                continue;
            }
            if p.pgid == p.pid && key != Key::Group(p.pgid) {
                escaped.insert(p.pgid);
            }
            todo.extend(children.get(&p.pid).into_iter().flatten());
        }
        seen.into_iter().map(|i| &self.procs[i]).collect()
    }

    pub fn largest(&self, n: usize) -> Vec<&Job> {
        let mut jobs: Vec<&Job> = self.jobs.iter().collect();
        jobs.sort_by_key(|job| std::cmp::Reverse(job.footprint));
        jobs.truncate(n);
        jobs
    }

    /// The largest process that is never killed: perhaps the real culprit.
    pub fn largest_kept(&self) -> Option<&Proc> {
        (0..self.procs.len()).filter(|&i| self.kept[i]).map(|i| &self.procs[i]).max_by_key(|p| p.footprint)
    }

    pub fn describe(&self, job: Option<&Job>) -> String {
        let Some(job) = job else { return "-".into() };
        let name = |i: usize| self.procs[i].path.rsplit('/').next().unwrap_or("?").chars().take(40).collect::<String>();
        let first = name(job.members[0]);
        let big = name(job.members.iter().copied().max_by_key(|&i| self.procs[i].footprint).unwrap_or(job.members[0]));
        let name = if first == big { first } else { format!("{first}>{big}") };
        let key = match job.key {
            Key::Group(g) => format!("pgid {g}"),
            Key::App(c) => format!("app {c}"),
        };
        format!("{name}[{key}] {:.1}GB/{}p {:+.1}GB", job.gb(), job.members.len(), job.growth_gb)
    }
}

type Index = HashMap<i32, usize>;

/// Everything that is never touched, and the part of it that `--omit` is the reason for.
fn kept(procs: &[Proc], by_pid: &Index, rules: &Rules) -> (Vec<bool>, Vec<bool>) {
    let me = std::process::id() as i32;
    let foreign = |p: &Proc| rules.only.as_ref().is_some_and(|only| !only.is_match(&p.path));
    let mut omitted = vec![false; procs.len()];
    for (i, p) in procs.iter().enumerate().filter(|(_, p)| rules.omit.iter().any(|omit| omit.is_match(&p.path))) {
        // Keep its ancestors in the group too: a CI runner must survive together with what restarts it.
        let parent = |i: &usize| by_pid.get(&procs[*i].ppid).copied().filter(|&up| procs[up].pgid == p.pgid);
        std::iter::successors(Some(i), parent).take(procs.len()).for_each(|i| omitted[i] = true);
    }
    let kept = procs.iter().zip(&omitted).map(|(p, &o)| o || p.pid == me || is_system(p) || foreign(p)).collect();
    (kept, omitted)
}

/// What an omitted process started in its own group. The ancestors of an omitted process in the group are omitted too,
/// so the outermost ancestor tells. If the parent is gone, the leader of the group is the best guess.
fn apart(procs: &[Proc], by_pid: &Index, omitted: &[bool]) -> Vec<bool> {
    let parent = |i: &usize| by_pid.get(&procs[*i].ppid).copied();
    let in_group = |i: &usize| parent(i).filter(|&up| procs[up].pgid == procs[*i].pgid);
    let is_apart = |i: usize| {
        let outermost = std::iter::successors(Some(i), in_group).take(procs.len()).last().unwrap_or(i);
        let leader_is_omitted = || by_pid.get(&procs[i].pgid).is_some_and(|&leader| omitted[leader]);
        omitted[outermost] || (parent(&outermost).is_none() && leader_is_omitted())
    };
    (0..procs.len()).map(is_apart).collect()
}

/// An app is what shares the bundle of its coalition's leader. Everything else is a job by process group, together
/// with the groups it detached: those without a terminal. Groups with one were opened by a shell, one per command.
/// What an omitted process started stays apart from the job above: neither dies for the memory of the other.
fn group(procs: &[Proc], by_pid: &Index, kept: &[bool], apart: &[bool]) -> Vec<Job> {
    let leaders: HashSet<(u64, &str)> = procs
        .iter()
        .filter(|p| p.ppid == 1 && p.coalition != 0)
        .filter_map(|p| Some((p.coalition, bundle(&p.path)?)))
        .collect();
    let is_app = |p: &Proc| bundle(&p.path).is_some_and(|b| leaders.contains(&(p.coalition, b)));
    let detached_from = |i: &usize| {
        let leader = by_pid.get(&procs[*i].pgid).map(|&i| &procs[i]).filter(|p| !p.tty && !apart[*i])?;
        by_pid.get(&leader.ppid).copied().filter(|&i| !kept[i] && !is_app(&procs[i]))
    };
    let origin = |i| procs[std::iter::successors(Some(i), detached_from).take(32).last().unwrap_or(i)].pgid;

    let (mut jobs, mut index) = (Vec::<Job>::new(), HashMap::new());
    for (i, p) in procs.iter().enumerate().filter(|(i, _)| !kept[*i]) {
        let key = if is_app(p) { Key::App(p.coalition) } else { Key::Group(origin(i)) };
        let job = *index.entry(key).or_insert_with(|| {
            jobs.push(Job { key, footprint: 0, growth_gb: 0.0, members: vec![] });
            jobs.len() - 1
        });
        jobs[job].footprint += p.footprint;
        jobs[job].members.push(i);
    }
    jobs
}

/// Kill a whole job. macOS has no atomic group kill, so rescan until nothing of it is left.
/// What the first scan saw and did not doom is spared for good: later its parents may be gone, and with them the reason.
/// `scan` returns the current processes, `kill` reports whether the signal was delivered.
pub fn kill_job(
    key: Key,
    first: &Table,
    mut scan: impl FnMut() -> Table,
    mut kill: impl FnMut(&Proc) -> bool,
) -> usize {
    let id = |p: &Proc| (p.pid, p.start);
    let at_first: HashSet<_> = first.doomed(key, &mut HashSet::new()).into_iter().map(id).collect();
    let spared: HashSet<_> = first.procs.iter().map(id).filter(|p| !at_first.contains(p)).collect();
    let (mut escaped, mut dead) = (HashSet::new(), HashSet::new());
    let mut next: Option<Table> = None;
    for _ in 0..5 {
        let mut doomed = next.as_ref().unwrap_or(first).doomed(key, &mut escaped);
        doomed.retain(|p| !spared.contains(&id(p)));
        if doomed.is_empty() {
            break;
        }
        for p in doomed {
            if kill(p) {
                dead.insert(id(p));
            }
        }
        next = Some(scan());
    }
    dead.len()
}

/// Job sizes of the last two minutes, to tell who grew.
#[derive(Default)]
pub struct History(VecDeque<(f64, HashMap<Key, u64>)>);

impl History {
    pub fn remember(&mut self, t: f64, table: &Table) {
        if self.0.len() == 128 {
            self.0.pop_front();
        }
        self.0.push_back((t, table.jobs.iter().filter(|j| j.gb() > 0.05).map(|j| (j.key, j.footprint)).collect()));
    }

    /// Growth against the newest entry that is as old as `since`, else the oldest one. Unknown then = grew from zero.
    pub fn fill_growth(&self, since: f64, table: &mut Table) {
        let Some((_, was)) = self.0.iter().rev().find(|e| e.0 <= since).or(self.0.front()) else {
            return;
        };
        for job in &mut table.jobs {
            job.growth_gb = job.gb() - was.get(&job.key).copied().unwrap_or(0) as f64 / GB;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: i32, ppid: i32, pgid: i32, path: &str) -> Proc {
        Proc {
            pid,
            ppid,
            pgid,
            uid: 501,
            start: pid as u64,
            coalition: 7,
            footprint: 1_000_000_000,
            path: path.into(),
            tty: false,
        }
    }
    fn omit(re: &str) -> Rules {
        Rules { omit: vec![Regex::new(re).unwrap()], ..Default::default() }
    }
    fn pids<'a>(procs: impl IntoIterator<Item = &'a Proc>) -> Vec<i32> {
        let mut v: Vec<i32> = procs.into_iter().map(|p| p.pid).collect();
        v.sort();
        v
    }
    fn doomed(t: &Table, group: i32) -> Vec<i32> {
        pids(t.doomed(Key::Group(group), &mut HashSet::new()))
    }

    #[test]
    fn a_job_takes_its_escaped_descendants_along_but_not_its_neighbours() {
        let t = Table::new(
            [
                p(10, 1, 10, "/bin/zsh"),
                p(20, 10, 20, "/x/node"),
                p(21, 20, 20, "/x/worker"),
                p(30, 21, 30, "/x/chromium"),
                p(31, 30, 30, "/x/renderer"),
                p(40, 10, 40, "/x/other-tab"),
            ]
            .map(|p| Proc { tty: true, ..p })
            .to_vec(),
            &Rules::default(),
        );
        assert_eq!(doomed(&t, 20), [20, 21, 30, 31]);
    }

    /// Weigh what will be killed: a hog must not look small because it spread its memory over detached children.
    #[test]
    fn detached_children_count_for_the_job_but_terminal_commands_do_not() {
        let tty = |p| Proc { tty: true, ..p };
        let t = Table::new(
            vec![
                tty(p(10, 1, 10, "/bin/zsh")),
                tty(p(20, 10, 20, "/x/node")),
                p(30, 20, 30, "/x/a"),
                p(31, 30, 31, "/x/b"),
                tty(p(40, 10, 40, "/x/other-tab")),
                p(50, 1, 50, "/x/daemon"),
            ],
            &Rules::default(),
        );
        let sizes: Vec<_> = t.jobs.iter().map(|j| (j.key, j.members.len())).collect();
        assert_eq!(sizes, [(Key::Group(10), 1), (Key::Group(20), 3), (Key::Group(40), 1), (Key::Group(50), 1)]);
    }

    /// Snapshots are not atomic: parents may be gone, pids reused, even cycles are possible.
    #[test]
    fn any_process_table_is_split_completely_and_never_dooms_what_must_be_kept() {
        let mut seed = 1u64;
        let mut random = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        const PATHS: [&str; 5] = ["/x", "/omitted", "/System/x", "", "/Applications/A.app/Contents/A"];
        for _ in 0..20_000 {
            let procs: Vec<Proc> = (2..12)
                .map(|pid| Proc {
                    tty: random(2) == 0,
                    uid: if random(8) == 0 { 0 } else { 501 },
                    start: random(5),
                    ..p(pid, random(13) as i32, 2 + random(10) as i32, PATHS[random(5) as usize])
                })
                .collect();
            let t = Table::new(procs, &omit("^/omitted$"));
            let forbidden = |p: &Proc| p.uid == 0 || ["/omitted", "/System/x", ""].contains(&&*p.path);
            let mut all: Vec<usize> = t.jobs.iter().flat_map(|j| j.members.clone()).collect();
            all.sort();
            assert_eq!(all, (0..t.procs.len()).filter(|&i| !t.kept[i]).collect::<Vec<_>>(), "each process in one job");
            for job in &t.jobs {
                let doomed = t.doomed(job.key, &mut HashSet::new());
                assert!(doomed.len() >= job.members.len() && !doomed.iter().any(|p| forbidden(p)), "{:?}", t.procs);
            }
        }
    }

    #[test]
    fn an_omitted_process_shields_its_ancestors_in_the_group_and_what_it_started() {
        let runner = [p(10, 1, 10, "/r/run.sh"), p(11, 10, 10, "/r/Runner.Worker"), p(12, 11, 10, "/x/pytest")];
        assert_eq!(doomed(&Table::new(runner.to_vec(), &omit("/Runner")), 10), [12]);
        let shell = [p(20, 1, 20, "/bin/zsh"), p(21, 20, 21, "/x/claude"), p(22, 21, 22, "/x/cargo")];
        assert_eq!(doomed(&Table::new(shell.to_vec(), &omit("/claude$")), 20), [20]);
    }

    /// 20 detached the group 21, in which something is omitted. Which jobs are there, and what dies with them?
    #[test]
    fn what_an_omitted_process_started_is_apart_from_the_job_above_it() {
        type Case = (&'static str, Vec<Proc>, Vec<(i32, Vec<i32>)>);
        let cases: [Case; 5] = [
            (
                "a child of the omitted leader",
                vec![p(21, 20, 21, "/x/omitted"), p(22, 21, 21, "/x/build")],
                vec![(20, vec![20]), (21, vec![22])],
            ),
            (
                "its parent is gone",
                vec![p(21, 20, 21, "/x/omitted"), p(23, 22, 21, "/x/build")],
                vec![(20, vec![20]), (21, vec![23])],
            ),
            (
                "started by 20, next to the omitted leader",
                vec![p(21, 20, 21, "/x/omitted"), p(22, 20, 21, "/x/hog")],
                vec![(20, vec![20, 22])],
            ),
            (
                "the omitted process does not lead the group",
                vec![p(21, 20, 21, "/x/hog"), p(22, 20, 21, "/x/omitted"), p(23, 22, 21, "/x/build")],
                vec![(20, vec![20, 21]), (21, vec![23])],
            ),
            (
                "a leader of the system is not an omitted one",
                vec![p(21, 20, 21, "/usr/sbin/x"), p(22, 21, 21, "/x/worker")],
                vec![(20, vec![20, 22])],
            ),
        ];
        for (what, mut procs, expected) in cases {
            procs.push(p(20, 1, 20, "/x/daemon"));
            let all = Table::new(procs.clone(), &omit("/omitted$"));
            let dies = |key: Key| {
                let left = std::cell::RefCell::new(procs.clone());
                let scan = || Table::new(left.borrow().clone(), &omit("/omitted$"));
                kill_job(key, &all, scan, |dead| {
                    left.borrow_mut().retain(|p| p.pid != dead.pid);
                    true
                });
                let left = pids(left.borrow().iter());
                pids(&procs).into_iter().filter(|pid| !left.contains(pid)).collect::<Vec<_>>()
            };
            let got: Vec<_> = expected.iter().map(|&(group, _)| (group, dies(Key::Group(group)))).collect();
            assert_eq!(got, expected, "{what}");
            let weighed: Vec<_> = all.jobs.iter().map(|j| (j.key, j.members.len())).collect();
            let expected: Vec<_> = expected.iter().map(|(group, dead)| (Key::Group(*group), dead.len())).collect();
            assert_eq!(weighed, expected, "{what}: a job weighs what will be killed");
        }
    }

    #[test]
    fn system_and_foreign_service_users_are_never_in_a_job() {
        let service = Proc { uid: 88, ..p(12, 1, 12, "/opt/x") };
        let t = Table::new(
            vec![p(10, 1, 10, "/System/x"), p(11, 1, 11, ""), service, p(13, 1, 13, "/opt/y")],
            &Rules::default(),
        );
        assert_eq!(pids(t.jobs.iter().flat_map(|j| &j.members).map(|&i| &t.procs[i])), [13]);
    }

    #[test]
    fn an_app_is_one_job_and_only_a_victim_on_request() {
        let t = Table::new(
            vec![
                p(10, 1, 10, "/Applications/A.app/Contents/MacOS/A"),
                p(11, 1, 11, "/Applications/A.app/Contents/Helper.app/Contents/MacOS/H"),
                p(12, 10, 12, "/opt/homebrew/Python.app/Contents/MacOS/Python"),
            ],
            &Rules::default(),
        );
        assert_eq!(
            t.jobs.iter().map(|j| (j.key, j.members.len())).collect::<Vec<_>>(),
            [(Key::App(7), 2), (Key::Group(12), 1)]
        );
        assert_eq!(t.victim(&Rules::default(), Job::score).unwrap().key, Key::Group(12));
        assert_eq!(t.victim(&Rules { apps: true, ..Default::default() }, Job::score).unwrap().key, Key::App(7));
    }

    #[test]
    fn ranking_adds_growth_since_the_trouble_to_size() {
        let table = |gb: [u64; 3]| {
            let procs = (11..)
                .zip(gb)
                .filter(|x| x.1 > 0)
                .map(|(i, g)| Proc { footprint: g * 1_000_000_000, ..p(i, 1, i, "/x") });
            Table::new(procs.collect(), &Rules::default())
        };
        let victim = |before, now| {
            let (mut h, mut t) = (History::default(), table(now));
            h.remember(0.0, &table(before));
            h.remember(9.0, &t); // too young to compare with
            h.fill_growth(5.0, &mut t);
            t.victim(&Rules { min_gb: 1.5, ..Default::default() }, Job::score).map(|j| j.key)
        };
        type Case = (&'static str, [u64; 3], [u64; 3], Option<i32>);
        let cases: [Case; 10] = [
            ("leak next to bigger bystanders", [7, 8, 1], [7, 8, 6], Some(13)),
            ("old hog next to a young job", [12, 0, 0], [12, 3, 0], Some(11)),
            ("a job that shrinks is not blamed for having been big", [9, 4, 0], [5, 6, 0], Some(12)),
            ("two leaks: the bigger first", [1, 1, 5], [5, 7, 5], Some(12)),
            ("nobody grew: size decides", [4, 6, 5], [4, 6, 5], Some(12)),
            ("nothing big enough to matter", [0, 0, 0], [1, 1, 1], None),
            // Limits of the score, kept here so that a change to them is noticed:
            ("a young job over half the size of the old hog goes first", [10, 0, 0], [10, 6, 0], Some(12)),
            ("a leak below half of a bystander is missed", [9, 0, 0], [9, 4, 0], Some(11)),
            ("two jobs that both grew in the trouble: the bigger goes, leak or not", [7, 1, 0], [7, 8, 6], Some(12)),
            ("a leak that grew slowly long ago is only as visible as its size", [8, 7, 0], [8, 7, 0], Some(11)),
        ];
        for (what, before, now, expected) in cases {
            assert_eq!(victim(before, now), expected.map(Key::Group), "{what}");
        }
    }

    #[test]
    fn killing_rescans_for_processes_born_meanwhile() {
        let first = Table::new(vec![p(20, 1, 20, "/x"), p(30, 20, 30, "/x")], &Rules::default());
        // Both parents are gone; each left a child behind, one of them in the escaped group.
        let mut later =
            vec![vec![p(25, 1, 20, "/x"), p(35, 1, 30, "/x"), p(40, 1, 40, "/x")], vec![p(40, 1, 40, "/x")]]
                .into_iter();
        let mut killed = vec![];
        let n = kill_job(
            Key::Group(20),
            &first,
            || Table::new(later.next().unwrap(), &Rules::default()),
            |p| {
                killed.push(p.pid);
                true
            },
        );
        killed.sort();
        assert_eq!((n, killed), (4, vec![20, 25, 30, 35]));
    }

    /// While 20 is killed, the omitted process ends too, and nothing tells any more who started the build.
    #[test]
    fn a_rescan_only_adds_what_was_born_meanwhile() {
        let first = [
            p(20, 1, 20, "/x/daemon"),
            p(21, 20, 21, "/x/hog"),
            p(22, 20, 21, "/x/omitted"),
            p(23, 22, 21, "/x/build"),
        ];
        let later = [p(23, 1, 21, "/x/build"), p(24, 1, 21, "/x/born-meanwhile")];
        let table = |procs: &[Proc]| Table::new(procs.to_vec(), &omit("/omitted$"));
        let mut killed = HashSet::new();
        kill_job(Key::Group(20), &table(&first), || table(&later), |p| killed.insert(p.pid));
        assert_eq!(killed, HashSet::from([20, 21, 24]));
    }
}
