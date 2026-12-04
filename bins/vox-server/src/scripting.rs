//! The world's Luau VM (ADR 0003): a sandboxed Luau state with an allow-list of globals, an
//! instruction budget and a memory limit, for triggers that run on the world thread.
//!
//! Stage B7a1: the VM, its freezing and the trigger instances. Stage B7a2: the edited `string`
//! library and the wrapped table functions, with their caps and the point counter they charge.
//! Stage B7b: one point counter for the interrupt and every charge, a CPU-time deadline read at
//! each of them, a sticky stop once either limit passes, the memory rule (GC and blame), and
//! `Instance::call`, which reports a `Failure`. The host table is a fake (a plain table) until the
//! host API lands (B8a). No world calls this yet, so nothing in a world's rules depends on it.
//!
//! The budget counts the interrupt's calls, which Luau makes on function calls and loop
//! back-edges, not single instructions. A script that passes its budget is stopped with an
//! error on its next such point. The memory limit is set on the Lua state; an allocation past
//! it fails with a memory error instead of taking the process down.
//!
//! Isolation: each script is compiled once per VM and hash. Each trigger instance runs its top
//! level in its own environment table, which is frozen afterwards, so one instance cannot
//! change a global another instance sees. Every table reachable from the allow-list is read
//! only; `sandbox(true)` alone would freeze just the top level.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
};
use std::time::Duration;

use mlua::{FromLua, Function, IntoLuaMulti, Lua, MultiValue, Table, Value};

/// Globals a trigger may see (scripting.md, The VMs, item 1). `vox` is not here: it is the
/// per-call host table (item 8). `pcall` and `xpcall` are left out on purpose (item 5).
const GLOBALS: &[&str] = &[
    "assert",
    "error",
    "ipairs",
    "next",
    "pairs",
    "select",
    "tonumber",
    "tostring",
    "type",
    "typeof",
    "rawequal",
    "rawget",
    "rawlen",
    "rawset",
    "setmetatable",
    "getmetatable",
];

/// Library tables a trigger may see, each kept in place and trimmed (see `Vm::new`).
const LIBRARIES: &[&str] = &["bit32", "math", "string", "table"];

/// `math` without the random generators.
const MATH_DROPPED: &[&str] = &["random", "randomseed"];

/// `string` without the pattern functions. Defence in depth (item 2): Luau's patterns can be
/// interrupted, but a trigger does not need them.
const STRING_DROPPED: &[&str] = &["match", "gmatch", "gsub", "pack", "unpack", "packsize"];

/// `table`: the functions item 3 wraps (B7a2), and `freeze` and `isfrozen`. `pack` is not in
/// the design's list, so it is left out.
const TABLE_KEPT: &[&str] = &[
    "clear", "clone", "concat", "create", "find", "freeze", "insert", "isfrozen", "maxn", "move",
    "remove", "sort", "unpack",
];

/// The world VM's memory limit in bytes (scripting.md, The VMs).
#[allow(dead_code)]
pub(crate) const WORLD_MEMORY: usize = 8 * 1024 * 1024;

/// A pack VM's memory limit in bytes (scripting.md, The VMs).
#[allow(dead_code)]
pub(crate) const PACK_MEMORY: usize = 4 * 1024 * 1024;

/// How many interrupt points pass between two reads of the CPU clock (see `Meter::charge`).
const CLOCK_STRIDE: u64 = 16;
/// The most wall time that may pass between two reads of the CPU clock (see `Meter::charge`).
const CLOCK_WALL_GATE: Duration = Duration::from_millis(1);

/// The points one call may charge, host and C work included (scripting.md, Budgets and caps).
#[allow(dead_code)]
pub(crate) const CALL_POINTS: u64 = 20_000;

/// The CPU time of the calling thread (scripting.md, Budgets). The script budgets run on it, not on
/// the wall clock: time the thread spends descheduled, or stalled by the host or by a busy machine,
/// is not the script's, so it cannot switch a trigger off.
pub(crate) fn cpu_now() -> Duration {
    #[cfg(unix)]
    {
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: `ts` is a valid, writable `timespec` for the whole call, and the clock id is a
        // constant the platform defines. The call writes only into `ts`.
        let rc = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
        if rc == 0
            && let (Ok(secs), Ok(nanos)) = (u64::try_from(ts.tv_sec), u32::try_from(ts.tv_nsec))
        {
            return Duration::new(secs, nanos);
        }
        // a clock that fails is not expected; the fallback keeps the budgets finite
        since_start()
    }
    #[cfg(not(unix))]
    {
        // no thread clock here: the wall clock since the process started, which is only an
        // upper bound on the thread's own time
        since_start()
    }
}

/// Time since the first call, on the wall clock (the fallback of `cpu_now`).
fn since_start() -> Duration {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed()
}

/// A point on the CPU clock (`cpu_now`) that a run must not pass (scripting.md, Budgets).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Deadline(Duration);

impl Deadline {
    /// The point `budget` of CPU time from now.
    pub(crate) fn after(budget: Duration) -> Deadline {
        Deadline(cpu_now().saturating_add(budget))
    }

    /// Whether the thread's CPU time has reached the deadline.
    pub(crate) fn passed(self) -> bool {
        cpu_now() >= self.0
    }

    /// How far past the deadline the CPU time is now; zero before it.
    pub(crate) fn past(self) -> Duration {
        cpu_now().saturating_sub(self.0)
    }
}

/// How many compile errors the VM keeps. A full cache is cleared, so a script that failed again
/// compiles again; the cap keeps a stream of new bad hashes from growing the map without end.
const FAILED_CAP: usize = 256;

// Nothing outside the tests calls this yet, so every item is dead outside the tests.
#[allow(dead_code)]
pub(crate) struct Vm {
    lua: mlua::Lua,
    // the allow-list: every table in it is read-only; an instance's env copies its entries
    allow: Table,
    // compiled scripts by hash, each a function with a plain environment that no instance uses
    scripts: Mutex<HashMap<String, Function>>,
    // the error of each script that did not compile, by hash, so a trigger that names it again does
    // not compile it again (a memory error is not kept: it says how full the VM was, not the script)
    failed: Mutex<HashMap<String, mlua::Error>>,
    // the points of the current run, its budget and deadline, and the sticky stop
    meter: Arc<Meter>,
    // the memory limit the VM was made with, in bytes
    limit: usize,
    // the next instance id; ids are what blame names instances by
    next_id: AtomicU64,
    // growth since the last full GC, and what that GC charged; shared with each instance, which
    // removes its own entries when it drops (so blame never names a dropped instance)
    ledger: Arc<Mutex<Ledger>>,
    // whether this tick's full GC has run (scripting.md, Memory: once per VM per tick)
    gc_ran: AtomicBool,
}

#[allow(dead_code)]
impl Vm {
    /// A sandboxed Luau state, limited to `memory_limit` bytes. Zero is rejected: mlua reads a
    /// zero limit as no limit at all, and a VM with no limit could take the whole process down.
    pub(crate) fn new(memory_limit: usize) -> mlua::Result<Vm> {
        if memory_limit == 0 {
            return Err(mlua::Error::runtime("memory limit must be above zero"));
        }
        let lua = mlua::Lua::new();
        let globals = lua.globals();

        // The allow-list. The library tables are edited in place, not replaced: the string
        // metatable's `__index` is the original `string` table, so a copy would limit nothing.
        let allow = lua.create_table()?;
        for name in GLOBALS {
            let value: Value = globals.raw_get(*name)?;
            if value.is_nil() {
                return Err(mlua::Error::runtime(format!("Luau has no global `{name}`")));
            }
            allow.raw_set(*name, value)?;
        }
        retain_keys(&globals, "math", |k| !MATH_DROPPED.contains(&k))?;
        retain_keys(&globals, "string", |k| !STRING_DROPPED.contains(&k))?;
        retain_keys(&globals, "table", |k| TABLE_KEPT.contains(&k))?;
        // The wrappers replace functions inside the library tables themselves, so the string
        // metatable's `__index` sees them, and they are in place before anything is frozen.
        let meter = Arc::new(Meter::new());
        wrap_string_lib(&lua, &globals.raw_get::<Table>("string")?, &meter)?;
        wrap_table_lib(&lua, &globals.raw_get::<Table>("table")?, &meter)?;
        for name in LIBRARIES {
            allow.raw_set(*name, globals.raw_get::<Table>(*name)?)?;
        }

        // Nothing else stays in the real globals, so a chunk run without an environment sees
        // the allow-list and nothing more.
        let mut others = Vec::new();
        for pair in globals.pairs::<String, Value>() {
            let (name, _) = pair?;
            if !GLOBALS.contains(&name.as_str()) && !LIBRARIES.contains(&name.as_str()) {
                others.push(name);
            }
        }
        for name in others {
            globals.raw_remove(name)?;
        }

        // Freeze everything reachable before the sandbox, then sandbox. `freeze_deep` reaches
        // the string metatable through `allow`, but the metatable itself is not in `allow`, so
        // it is frozen by name.
        freeze_deep(&allow)?;
        if let Some(string_meta) = lua.type_metatable::<mlua::LuaString>() {
            freeze_deep(&string_meta)?;
        }
        // Sandbox mode makes the library tables and the globals read-only and puts the state's
        // globals in a proxy table. That proxy is empty, and it is not read-only by itself, so
        // it is frozen here too.
        lua.sandbox(true)?;
        freeze_deep(&lua.globals())?;
        lua.set_memory_limit(memory_limit)?;

        // Every interrupt point is one charge on the meter the wrappers charge too (item 7).
        // Once the meter stops a run, every later point errors as well, so a script cannot run on.
        let m = Arc::clone(&meter);
        lua.set_interrupt(move |_| m.charge(1).map(|()| mlua::VmState::Continue));
        let base = lua.used_memory();
        Ok(Vm {
            lua,
            allow,
            scripts: Mutex::new(HashMap::new()),
            failed: Mutex::new(HashMap::new()),
            meter,
            limit: memory_limit,
            next_id: AtomicU64::new(0),
            ledger: Arc::new(Mutex::new(Ledger {
                base,
                ..Ledger::default()
            })),
            gc_ran: AtomicBool::new(false),
        })
    }

    /// The points the current run (or the last one) has charged (scripting.md, Budgets and caps).
    pub(crate) fn points(&self) -> u64 {
        self.meter.points()
    }

    /// The VM's Lua state, for the tests.
    #[cfg(test)]
    pub(crate) fn lua(&self) -> &Lua {
        &self.lua
    }

    /// The bytes the VM uses now.
    fn used(&self) -> usize {
        self.lua.used_memory()
    }

    /// Runs `f` as one run: it starts at zero points and stops at `budget` points or at
    /// `deadline`. A stop is sticky until the run returns. Nothing is timed outside a run.
    fn run<R>(
        &self,
        budget: u64,
        deadline: Option<Deadline>,
        f: impl FnOnce() -> mlua::Result<R>,
    ) -> Ran<R> {
        self.meter.begin(budget, deadline);
        let result = f();
        let (stop, points) = self.meter.end();
        Ran {
            result,
            stop,
            points,
        }
    }

    /// `run` without a deadline, for the tests that do not time their calls.
    #[cfg(test)]
    fn budgeted<R>(&self, budget: u64, f: impl FnOnce() -> mlua::Result<R>) -> mlua::Result<R> {
        self.run(budget, None, f).result
    }

    /// Compiles `source` (named by `hash`) into the VM's cache without running it, so an uploaded
    /// script that does not compile is refused before it is kept, and a trigger that names it later
    /// loads from the cache. The error is the root cause's first line, as a failure's message is.
    pub(crate) fn compile(&self, hash: &str, source: &str) -> Result<(), String> {
        self.compiled(hash, source).map(|_| ()).map_err(|e| message(&e).lines().next().unwrap_or_default().to_owned())
    }

    /// Starts a new tick: the next call that takes the VM over half its limit runs the full GC
    /// again (scripting.md, Memory: once per VM per tick).
    pub(crate) fn new_tick(&self) {
        self.gc_ran.store(false, Ordering::Relaxed);
    }

    /// Settles a run of instance `id` that began with `before` bytes in use (scripting.md,
    /// Memory). Its growth is recorded against `id`. A memory error runs a full GC and blames the
    /// instance with the largest charge, or the running one when nothing was charged. Otherwise a
    /// full GC runs once per tick when the VM is over half its limit. The GC time comes back with
    /// the result, success or failure.
    fn settle(&self, id: u64, before: usize, ran: Ran<()>) -> Result<Outcome, Failure> {
        let Ran {
            result,
            stop,
            points,
        } = ran;
        // A stop is what ended the run, so it is reported even if an error came with it.
        let stopped = match stop {
            Stop::None => None,
            Stop::Budget => Some(FailureKind::Overrun),
            Stop::Deadline => Some(FailureKind::Deadline),
        };
        let memory = stopped.is_none() && matches!(&result, Err(e) if is_memory_error(e));
        let now = self.used();
        let mut ledger = self.ledger.lock().unwrap_or_else(|e| e.into_inner());
        ledger.add_growth(id, now.saturating_sub(before));
        let mut gc = Duration::ZERO;
        let mut blamed = id;
        if memory {
            gc = self.collect(&mut ledger);
            blamed = ledger.blame().unwrap_or(id);
        } else if now > self.limit / 2 && !self.gc_ran.swap(true, Ordering::Relaxed) {
            gc = self.collect(&mut ledger);
        }
        drop(ledger);
        let kind = match (stopped, result) {
            (Some(kind), _) => kind,
            (None, Ok(())) => return Ok(Outcome { points, gc }),
            (None, Err(_)) if memory => FailureKind::Memory { blamed },
            (None, Err(e)) => FailureKind::Error(message(&e)),
        };
        Err(Failure::new(kind, gc))
    }

    /// A full GC. The growth since the last one is charged to the instances that grew in that
    /// window, each by its share of what it added. Returns the time the GC took.
    fn collect(&self, ledger: &mut Ledger) -> Duration {
        let start = cpu_now();
        // A collection that fails leaves memory unreclaimed. The reading below still stands for
        // what the VM holds, so the charge is made either way.
        let _ = self.lua.gc_collect();
        let spent = cpu_now().saturating_sub(start);
        let used = self.used();
        let grown = used.saturating_sub(ledger.base) as u128;
        let total: u128 = ledger.grew.values().map(|&g| g as u128).sum();
        ledger.charged.clear();
        if grown > 0 && total > 0 {
            for (&id, &g) in &ledger.grew {
                ledger
                    .charged
                    .insert(id, (grown * g as u128 / total) as usize);
            }
        }
        ledger.grew.clear();
        ledger.base = used;
        spent
    }

    /// The compiled function for `hash`, compiled from `source` on first use. The hash must be
    /// the source's own hash (the loader checks it); this trusts it, and a second source under
    /// the same hash is never compiled.
    fn compiled(&self, hash: &str, source: &str) -> mlua::Result<Function> {
        let mut scripts = self.scripts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(f) = scripts.get(hash) {
            return Ok(f.clone());
        }
        let mut failed = self.failed.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(err) = failed.get(hash) {
            return Err(err.clone());
        }
        // A plain table that no instance uses: every instance swaps in its own environment.
        // It is not read-only and not safeenv, so nothing about it is shared with a run.
        let plain = self.lua.create_table()?;
        // Text only: mlua would load a chunk whose first byte looks like bytecode as bytecode, and
        // Luau's bytecode loader is not memory-safe. The source is checked before it gets here too.
        let compiled = self
            .lua
            .load(source)
            .set_name("=script")
            .set_mode(mlua::chunk::ChunkMode::Text)
            .set_environment(plain)
            .into_function();
        let f = match compiled {
            Ok(f) => f,
            Err(err) => {
                if !is_memory_error(&err) {
                    if failed.len() >= FAILED_CAP {
                        failed.clear();
                    }
                    failed.insert(hash.to_owned(), err.clone());
                }
                return Err(err);
            }
        };
        scripts.insert(hash.to_owned(), f.clone());
        Ok(f)
    }
}

/// Why a run stopped early (scripting.md, Budgets and caps). Set by the meter, and sticky until
/// the run returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
enum Stop {
    None,
    Budget,
    Deadline,
}

/// One run: its result, the stop that ended it (if any) and the points it charged.
#[allow(dead_code)]
struct Ran<R> {
    result: mlua::Result<R>,
    stop: Stop,
    points: u64,
}

/// The points of the current run, its budget and deadline, and its stop. The interrupt and every
/// wrapper's charge go through `charge`, so there is one counter (scripting.md, Budgets and caps).
#[allow(dead_code)]
struct Meter {
    points: AtomicU64,
    budget: AtomicU64,
    deadline: Mutex<Option<Deadline>>,
    /// when the CPU clock was last read (wall time, which is cheap to read): a skipped interrupt
    /// point still reads the CPU clock once a millisecond has passed since, so the stride cannot
    /// stretch one call by much (see `charge`)
    last_read: Mutex<std::time::Instant>,
    // the `Stop` as a number, since an atomic holds no enum: 0 none, 1 budget, 2 deadline
    stop: AtomicU8,
}

#[allow(dead_code)]
impl Meter {
    fn new() -> Meter {
        Meter {
            points: AtomicU64::new(0),
            budget: AtomicU64::new(u64::MAX),
            deadline: Mutex::new(None),
            last_read: Mutex::new(std::time::Instant::now()),
            stop: AtomicU8::new(0),
        }
    }

    fn points(&self) -> u64 {
        self.points.load(Ordering::Relaxed)
    }

    fn stop(&self) -> Stop {
        match self.stop.load(Ordering::Relaxed) {
            1 => Stop::Budget,
            2 => Stop::Deadline,
            _ => Stop::None,
        }
    }

    fn set_stop(&self, stop: Stop) {
        let code = match stop {
            Stop::None => 0,
            Stop::Budget => 1,
            Stop::Deadline => 2,
        };
        self.stop.store(code, Ordering::Relaxed);
    }

    fn begin(&self, budget: u64, deadline: Option<Deadline>) {
        self.points.store(0, Ordering::Relaxed);
        self.set_stop(Stop::None);
        self.budget.store(budget, Ordering::Relaxed);
        *self.deadline.lock().unwrap_or_else(|e| e.into_inner()) = deadline;
        *self.last_read.lock().unwrap_or_else(|e| e.into_inner()) = std::time::Instant::now();
    }

    /// Ends a run: the stop it ended with and the points it charged. The limits are lifted
    /// until the next run, so nothing outside a run is refused.
    fn end(&self) -> (Stop, u64) {
        let stop = self.stop();
        self.set_stop(Stop::None);
        self.budget.store(u64::MAX, Ordering::Relaxed);
        *self.deadline.lock().unwrap_or_else(|e| e.into_inner()) = None;
        (stop, self.points())
    }

    /// Charges `n` points before the work they pay for runs. Refused once the budget or the
    /// deadline has passed, and every later charge is refused too (the stop is sticky).
    fn charge(&self, n: u64) -> mlua::Result<()> {
        match self.stop() {
            Stop::None => {}
            Stop::Budget => return Err(budget_error()),
            Stop::Deadline => return Err(deadline_error()),
        }
        let total = self.points().saturating_add(n);
        self.points.store(total, Ordering::Relaxed);
        if total > self.budget.load(Ordering::Relaxed) {
            self.set_stop(Stop::Budget);
            return Err(budget_error());
        }
        // the thread's CPU clock is a system call on Linux, so a plain interrupt point (one point)
        // reads it only every 16th point; a charge for real work (more than one point) always does
        // and once a millisecond of wall time has passed since the last read, so a script that lines
        // its points up with the stride cannot run many straight-line stretches between two reads
        let mut last = self.last_read.lock().unwrap_or_else(|e| e.into_inner());
        if n == 1 && !total.is_multiple_of(CLOCK_STRIDE) && last.elapsed() < CLOCK_WALL_GATE {
            return Ok(());
        }
        *last = std::time::Instant::now();
        drop(last);
        let due = *self.deadline.lock().unwrap_or_else(|e| e.into_inner());
        if due.is_some_and(|d| d.passed()) {
            self.set_stop(Stop::Deadline);
            return Err(deadline_error());
        }
        Ok(())
    }
}

/// The run's point counter, lent to a host function so that it charges the work it does
/// (scripting.md, Budgets and caps). A charge past the budget or the deadline is an error, and the
/// stop is sticky, as for the interrupt.
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(crate) struct Points<'a>(&'a Meter);

#[allow(dead_code)]
impl Points<'_> {
    /// Charges `n` points before the work they pay for runs.
    pub(crate) fn charge(&self, n: u64) -> mlua::Result<()> {
        self.0.charge(n)
    }
}

fn budget_error() -> mlua::Error {
    mlua::Error::runtime("instruction budget exceeded")
}

fn deadline_error() -> mlua::Error {
    mlua::Error::runtime("deadline passed")
}

/// The growth the VM has seen since its last full GC, per instance, and what that GC charged.
/// Ids are kept in order, so ties in blame are settled the same way every time.
#[derive(Default)]
struct Ledger {
    // bytes in use after the last full GC (or when the VM was made)
    base: usize,
    // bytes each instance's calls added, since that GC
    grew: BTreeMap<u64, usize>,
    // bytes each instance was charged by that GC, from the growth it retained
    charged: BTreeMap<u64, usize>,
}

#[allow(dead_code)]
impl Ledger {
    fn add_growth(&mut self, id: u64, bytes: usize) {
        let total = self.grew.entry(id).or_insert(0);
        *total = total.saturating_add(bytes);
    }

    /// Removes an instance's growth and charge, once it is gone.
    fn forget(&mut self, id: u64) {
        self.grew.remove(&id);
        self.charged.remove(&id);
    }

    /// The instance with the largest charge, if any was charged.
    fn blame(&self) -> Option<u64> {
        let mut best: Option<(u64, usize)> = None;
        for (&id, &c) in &self.charged {
            if c > 0 && best.is_none_or(|(_, b)| c > b) {
                best = Some((id, c));
            }
        }
        best.map(|(id, _)| id)
    }
}

/// What a call that succeeded cost (scripting.md, The call).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct Outcome {
    /// The points the call charged.
    pub(crate) points: u64,
    /// The time its full GC took, if it ran one. The caller adds this to the tick's budget.
    pub(crate) gc: Duration,
}

/// A call that did not finish. `gc` is the GC time the call still cost, as in `Outcome`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct Failure {
    pub(crate) kind: FailureKind,
    pub(crate) gc: Duration,
}

#[allow(dead_code)]
impl Failure {
    fn new(kind: FailureKind, gc: Duration) -> Failure {
        Failure { kind, gc }
    }
}

/// The kinds of failure a call can end with (scripting.md, Failure and switch-off).
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum FailureKind {
    /// A Lua error, or a missing function. At most 200 characters, with no control characters
    /// and no traceback (scripting.md, Failure and switch-off; B11a cuts the switch-off reason
    /// to 160).
    Error(String),
    /// The call charged more points than its budget.
    Overrun,
    /// The CPU-time deadline passed, or had passed when the call began. The design defers
    /// this: nothing is counted unless the call began with the whole tick to itself, which the
    /// caller decides (`counts_as_failure`).
    Deadline,
    /// The VM ran out of memory. `blamed` is the instance to switch off, which may not be the
    /// one that was running; the running call still counts one failure.
    Memory { blamed: u64 },
}

#[allow(dead_code)]
impl FailureKind {
    /// Whether this kind counts toward a trigger's failures (scripting.md, Failure and switch-off).
    /// A deadline defers and does not count by itself.
    pub(crate) fn counts_as_failure(&self) -> bool {
        !matches!(self, FailureKind::Deadline)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            FailureKind::Error(message) => f.write_str(message),
            FailureKind::Overrun => f.write_str("instruction budget exceeded"),
            FailureKind::Deadline => f.write_str("deadline passed"),
            FailureKind::Memory { .. } => f.write_str("out of memory"),
        }
    }
}

/// One trigger's environment, after its top level has run (scripting.md, The VMs, item 8).
#[allow(dead_code)]
pub(crate) struct Instance {
    // the id blame names this instance by
    id: u64,
    env: Table,
    // the VM's ledger, where this instance's entries are removed when it drops
    ledger: Arc<Mutex<Ledger>>,
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.ledger
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .forget(self.id);
    }
}

#[allow(dead_code)]
impl Instance {
    /// The id blame names this instance by (`FailureKind::Memory`).
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// The instance's environment, for the tests that check what a call left in it.
    #[cfg(test)]
    pub(crate) fn env(&self) -> &Table {
        &self.env
    }

    /// Makes a trigger instance from the script `source` (named by `hash`): a copy of the
    /// script's function with its own environment, the top level run under `budget` points and
    /// `deadline`, then the environment frozen. No `vox` is set here: the top level runs before
    /// there is one, and a call sets `vox` for its own length and removes it after (script_host.rs),
    /// so none is left in the environment between calls. It returns the load's `Outcome`, whose GC
    /// time the caller adds to the tick's budget as it does a call's. The memory the load uses
    /// counts to this instance, as a call's does.
    pub(crate) fn load(
        vm: &Vm,
        hash: &str,
        source: &str,
        budget: u64,
        deadline: Deadline,
    ) -> Result<(Instance, Outcome), Failure> {
        let id = vm.next_id.fetch_add(1, Ordering::Relaxed);
        let before = vm.used();
        let (top, env) = prepare(vm, hash, source).map_err(|e| load_failure(id, e))?;
        let ran = vm.run(budget, Some(deadline), || top.call::<()>(()));
        // The instance exists before it is settled, so that a failure below drops it and its
        // ledger entries go with it.
        let inst = Instance {
            id,
            env,
            ledger: Arc::clone(&vm.ledger),
        };
        let outcome = vm.settle(id, before, ran)?;
        freeze_deep(&inst.env).map_err(|e| load_failure(id, e))?;
        Ok((inst, outcome))
    }

    /// Calls the function `name` of this instance with `args` (scripting.md, The call), with at
    /// most `budget` points and until `deadline`. A deadline that has already passed means
    /// nothing runs: the call is deferred.
    pub(crate) fn call<A: IntoLuaMulti>(
        &self,
        vm: &Vm,
        name: &str,
        args: A,
        budget: u64,
        deadline: Deadline,
    ) -> Result<Outcome, Failure> {
        if deadline.passed() {
            return Err(Failure::new(FailureKind::Deadline, Duration::ZERO));
        }
        let func = self.function(name)?;
        let before = vm.used();
        let ran = vm.run(budget, Some(deadline), || func.call::<()>(args));
        vm.settle(self.id, before, ran)
    }

    /// Calls the function `name` as one budgeted run, like `call`, but `body` makes the call and
    /// has the run's points (scripting.md, The call). `body` gets the VM's Lua state, this
    /// instance's environment, the function and `Points`, so the host can set `vox` inside
    /// `Lua::scope` and read `ctx.state` while the budget is still armed. Its value comes back
    /// with the outcome; an error from it is the call's failure, as a Lua error is.
    #[allow(dead_code)]
    pub(crate) fn call_with<R>(
        &self,
        vm: &Vm,
        name: &str,
        budget: u64,
        deadline: Deadline,
        body: impl FnOnce(&Lua, &Table, &Function, Points<'_>) -> mlua::Result<R>,
    ) -> Result<(R, Outcome), Failure> {
        if deadline.passed() {
            return Err(Failure::new(FailureKind::Deadline, Duration::ZERO));
        }
        let func = self.function(name)?;
        let before = vm.used();
        let mut value = None;
        let ran = vm.run(budget, Some(deadline), || {
            value = Some(body(&vm.lua, &self.env, &func, Points(&vm.meter))?);
            Ok(())
        });
        let outcome = vm.settle(self.id, before, ran)?;
        match value {
            Some(v) => Ok((v, outcome)),
            None => Err(Failure::new(
                FailureKind::Error("the call gave no result".to_owned()),
                outcome.gc,
            )),
        }
    }

    /// The instance's function `name`, or a failure when there is none.
    fn function(&self, name: &str) -> Result<Function, Failure> {
        match self.env.raw_get::<Value>(name) {
            Ok(Value::Function(f)) => Ok(f),
            _ => Err(Failure::new(
                FailureKind::Error(format!("no function `{name}`")),
                Duration::ZERO,
            )),
        }
    }
}

/// The instance's environment and its top-level function, before anything runs.
#[allow(dead_code)]
fn prepare(vm: &Vm, hash: &str, source: &str) -> mlua::Result<(Function, Table)> {
    let proto = vm.compiled(hash, source)?;
    // Shares the bytecode, so the script is held once per VM however many instances run it.
    let top = proto.deep_clone()?;
    let env = vm.lua.create_table()?;
    for pair in vm.allow.pairs::<Value, Value>() {
        let (k, v) = pair?;
        env.raw_set(k, v)?;
    }
    if !top.set_environment(env.clone())? {
        return Err(mlua::Error::runtime(
            "the script's top level takes no environment",
        ));
    }
    Ok((top, env))
}

/// A load's failure that did not run Lua: a memory error blames the loading instance.
#[allow(dead_code)]
fn load_failure(id: u64, err: mlua::Error) -> Failure {
    let kind = if is_memory_error(&err) {
        FailureKind::Memory { blamed: id }
    } else {
        FailureKind::Error(message(&err))
    };
    Failure::new(kind, Duration::ZERO)
}

/// Whether `err` is a memory error. An error raised inside a Rust callback reaches Lua's caller
/// as `CallbackError` around the cause, and mlua adds context as `WithContext`; both are looked
/// into.
#[allow(dead_code)]
fn is_memory_error(err: &mlua::Error) -> bool {
    match err {
        mlua::Error::MemoryError(_) => true,
        mlua::Error::CallbackError { cause, .. } | mlua::Error::WithContext { cause, .. } => {
            is_memory_error(cause)
        }
        _ => false,
    }
}

/// The text of a Lua error as a script's failure: the root cause's message, without the
/// traceback, with control characters removed and at most 200 characters (scripting.md,
/// Failure and switch-off).
#[allow(dead_code)]
fn message(err: &mlua::Error) -> String {
    let mut root = err;
    while let mlua::Error::CallbackError { cause, .. } | mlua::Error::WithContext { cause, .. } =
        root
    {
        root = cause.as_ref();
    }
    // `RuntimeError` displays as "runtime error: ...", a prefix the failure does not keep.
    let text = match root {
        mlua::Error::RuntimeError(msg) => msg.clone(),
        other => other.to_string(),
    };
    // Luau's error handler appends the stack traceback after this line (mlua's `error_traceback`).
    // The design keeps no traceback, and the traceback would use up the character budget.
    let head = text.split("\nstack traceback:").next().unwrap_or("");
    head.chars()
        .filter(|c| !c.is_control())
        .take(MESSAGE_CHARS)
        .collect()
}

/// The most characters of a failure's message. The design keeps 200 in `last_error` and the
/// log (scripting.md, The call); the switch-off reason, which holds the last error, is cut to
/// 160 by B11a.
const MESSAGE_CHARS: usize = 200;

/// Removes from the library `name` every key that `keep` refuses.
fn retain_keys(globals: &Table, name: &str, keep: impl Fn(&str) -> bool) -> mlua::Result<()> {
    let lib: Table = globals.raw_get(name)?;
    let mut drop = Vec::new();
    for pair in lib.pairs::<String, Value>() {
        let (key, _) = pair?;
        if !keep(&key) {
            drop.push(key);
        }
    }
    for key in drop {
        lib.raw_remove(key)?;
    }
    Ok(())
}

/// Every table reachable from `root` through values, keys and metatables, each once. The
/// visited set is by pointer, so a cycle ends.
fn reachable(root: &Table) -> mlua::Result<Vec<Table>> {
    let mut seen = HashSet::new();
    seen.insert(root.to_pointer() as usize);
    let mut out = Vec::new();
    let mut todo = vec![root.clone()];
    while let Some(t) = todo.pop() {
        // Raw reads only: `pairs` does not run `__pairs`, and no script code runs here.
        for pair in t.pairs::<Value, Value>() {
            let (k, v) = pair?;
            for x in [k, v] {
                if let Value::Table(c) = x {
                    push_new(&mut seen, &mut todo, c);
                }
            }
        }
        if let Some(m) = t.metatable() {
            push_new(&mut seen, &mut todo, m);
        }
        out.push(t);
    }
    Ok(out)
}

/// Puts `t` on the walk unless it is already there, so each table is pushed once.
fn push_new(seen: &mut HashSet<usize>, todo: &mut Vec<Table>, t: Table) {
    if seen.insert(t.to_pointer() as usize) {
        todo.push(t);
    }
}

/// Makes `root` and every table reachable from it read-only. `set_readonly` does not set
/// `safeenv`, which matters for environments (scripting.md, item 8).
pub(crate) fn freeze_deep(root: &Table) -> mlua::Result<()> {
    for t in reachable(root)? {
        t.set_readonly(true);
    }
    Ok(())
}

/// The most bytes a string argument, a string result or a `table.concat` result may be
/// (scripting.md, Budgets and caps).
const CAP_BYTES: usize = 64 * 1024;

/// The most elements one table call may touch (scripting.md, Budgets and caps).
const CAP_ELEMENTS: usize = 4096;

/// Bytes per point: a wrapper charges one point for the call and one per 256 bytes or elements
/// it touches (scripting.md, Budgets and caps).
const PER_POINT: u64 = 256;

/// A string wrapper's check before the original runs. It may refuse the call, or answer it
/// itself with `Some` (its values are returned and the original is not called). It charges any
/// work the original does that the input length does not show (a search).
type Pre = fn(&Lua, &MultiValue, &Meter) -> mlua::Result<Option<MultiValue>>;

/// A table wrapper's count of the elements the call touches. It refuses past the cap.
type Count = fn(&Lua, &MultiValue, &str) -> mlua::Result<u64>;

/// A refusal: the message names the function, so a script's error says which call failed.
fn refused(full: &str, why: &str) -> mlua::Error {
    mlua::Error::runtime(format!("{full}: {why}"))
}

/// Charges a call before it runs, so a refused call still counts. The call itself is one point;
/// the bytes or elements it touches add one per 256. Refused once the budget or the deadline has
/// passed, so the work it pays for does not run.
fn charge(meter: &Meter, touched: u64) -> mlua::Result<()> {
    meter.charge(1 + touched / PER_POINT)
}

/// Charges bytes a string function read or wrote: one point per 256, as for the input.
fn charge_bytes(meter: &Meter, bytes: u64) -> mlua::Result<()> {
    meter.charge(bytes / PER_POINT)
}

/// The bytes of the string arguments of a call, refused past the cap. Numbers are not counted:
/// they are a few bytes each and `string.rep` checks its own subject.
fn string_input(full: &str, args: &MultiValue) -> mlua::Result<u64> {
    let mut total = 0usize;
    for v in args.iter() {
        if let Value::String(s) = v {
            total = total.saturating_add(s.as_bytes().len());
        }
    }
    if total > CAP_BYTES {
        return Err(refused(full, "the string arguments are over 64 KiB"));
    }
    Ok(total as u64)
}

/// The bytes of the string results of a call, refused past the cap. The original has already
/// run by then; its result is dropped by the error. Only strings are counted: `split` returns a
/// table, and its piece count is capped before it runs (`split_pre`).
fn string_output(full: &str, results: &MultiValue) -> mlua::Result<u64> {
    let mut total = 0usize;
    for v in results.iter() {
        if let Value::String(s) = v {
            total = total.saturating_add(s.as_bytes().len());
        }
    }
    if total > CAP_BYTES {
        return Err(refused(full, "the result is over 64 KiB"));
    }
    Ok(total as u64)
}

/// The length a string or number argument has once Luau has coerced it, or `None` for any
/// other type (the original then reports the bad argument).
fn arg_len(lua: &Lua, v: &Value) -> mlua::Result<Option<usize>> {
    Ok(match v {
        Value::String(s) => Some(s.as_bytes().len()),
        Value::Number(_) | Value::Integer(_) => Some(
            lua.coerce_string(v.clone())?
                .map_or(0, |s| s.as_bytes().len()),
        ),
        _ => None,
    })
}

/// The argument at `i` as a number, coerced as Luau would (`None` when it is absent or nil). A
/// number outside the `i32` range, or NaN and the infinities, is refused: Luau turns a number into
/// an integer for its counts and positions, and that conversion is undefined in C out of range.
fn num_at(lua: &Lua, args: &MultiValue, i: usize) -> mlua::Result<Option<f64>> {
    match args.get(i) {
        None | Some(Value::Nil) => Ok(None),
        Some(v) => {
            let n = f64::from_lua(v.clone(), lua)?;
            if !n.is_finite() || n < f64::from(i32::MIN) || n > f64::from(i32::MAX) {
                return Err(mlua::Error::runtime("a number argument must be finite and within the 32-bit range"));
            }
            Ok(Some(n))
        }
    }
}

/// The bytes of a string or number argument as Luau reads them (a number is coerced), or `None`
/// for any other type, which the original then rejects. The copy is at most the input cap.
fn bytes_at(lua: &Lua, v: Option<&Value>) -> mlua::Result<Option<Vec<u8>>> {
    Ok(match v {
        Some(Value::String(s)) => Some(s.as_bytes().to_vec()),
        Some(v @ (Value::Number(_) | Value::Integer(_))) => Some(
            lua.coerce_string(v.clone())?
                .map_or_else(Vec::new, |s| s.as_bytes().to_vec()),
        ),
        _ => None,
    })
}

/// The argument at `i` as a table, or `None` when it is not one.
fn table_at(args: &MultiValue, i: usize) -> Option<Table> {
    match args.get(i) {
        Some(Value::Table(t)) => Some(t.clone()),
        _ => None,
    }
}

/// An element count from the arguments, refused past the cap. A count below one touches nothing:
/// the original reports the bad argument. NaN is refused first (`num_at` keeps it from here too):
/// both comparisons below are false for it, so it would pass the cap.
fn elements(full: &str, n: f64) -> mlua::Result<u64> {
    if !n.is_finite() {
        return Err(refused(full, "a count that is not a number"));
    }
    if n > CAP_ELEMENTS as f64 {
        return Err(refused(full, "more than 4,096 elements"));
    }
    Ok(if n >= 1.0 { n as u64 } else { 0 })
}

/// Wraps `string.<name>`: the input cap and its charge, then `pre`, then the original, then
/// the result's cap and charge. The original is kept as a Rust `Function`, so the wrapper calls
/// it directly and the table the wrapper replaces is the one the string metatable indexes.
fn wrap_string(
    lua: &Lua,
    lib: &Table,
    name: &'static str,
    points: &Arc<Meter>,
    pre: Pre,
) -> mlua::Result<()> {
    let orig: Function = lib.raw_get(name)?;
    let points = Arc::clone(points);
    let full = format!("string.{name}");
    let f = lua.create_function(move |lua, args: MultiValue| {
        let input = string_input(&full, &args)?;
        charge(&points, input)?;
        if let Some(answer) = pre(lua, &args, &points)? {
            return Ok(answer);
        }
        // An error from the original reaches the caller wrapped in `CallbackError`; anything
        // that reads these errors (B7b's blame) must look at the `cause`, as `is_memory_error` does.
        let out: MultiValue = orig.call(args)?;
        charge_bytes(&points, string_output(&full, &out)?)?;
        Ok(out)
    })?;
    lib.raw_set(name, f)
}

fn no_pre(_: &Lua, _: &MultiValue, _: &Meter) -> mlua::Result<Option<MultiValue>> {
    Ok(None)
}

/// The length of the argument at `i` as Luau sees it. It is 0 when the argument is absent or is
/// not a string or number: the original then reports the bad argument.
fn len_at(lua: &Lua, args: &MultiValue, i: usize) -> mlua::Result<usize> {
    match args.get(i) {
        Some(v) => Ok(arg_len(lua, v)?.unwrap_or(0)),
        None => Ok(0),
    }
}

/// The work a plain search does in the worst case: at each place the needle could start, it
/// compares the whole needle (Luau's `lmemfind`). An empty needle does no search.
fn search_work(hay: usize, needle: usize) -> u64 {
    if needle == 0 || needle > hay {
        return 0;
    }
    ((hay - needle + 1) as u64).saturating_mul(needle as u64)
}

/// `string.find` searches for plain text only: a pattern is what the removed functions were
/// for. The fourth argument must be true. The search is charged for its worst case.
fn find_pre(lua: &Lua, args: &MultiValue, points: &Meter) -> mlua::Result<Option<MultiValue>> {
    let plain = matches!(args.get(3), Some(v) if !matches!(v, Value::Nil | Value::Boolean(false)));
    if !plain {
        return Err(refused(
            "string.find",
            "only plain search (the fourth argument true) is allowed",
        ));
    }
    let hay = len_at(lua, args, 0)?;
    let needle = len_at(lua, args, 1)?;
    charge_bytes(points, search_work(hay, needle))?;
    Ok(None)
}

/// The pieces `string.split` makes of `hay` by a non-empty `sep`: one more than the separators
/// it finds, scanning from the left and moving past each one, as Luau's search does. The count
/// stops one past the cap, so a split with many separators is not scanned to its end.
fn split_pieces(hay: &[u8], sep: &[u8]) -> usize {
    // The scan runs in Rust, outside the interrupt, so its comparisons are bounded too: a
    // separator that almost matches everywhere would otherwise cost hay.len() * sep.len().
    // Past SPLIT_WORK bytes compared the split is refused as if it had too many pieces.
    let mut work = 0usize;
    let mut pieces = 1;
    let mut i = 0;
    while i + sep.len() <= hay.len() {
        work = work.saturating_add(sep.len());
        if work > SPLIT_WORK {
            return usize::MAX;
        }
        if hay[i..i + sep.len()] == *sep {
            pieces += 1;
            if pieces > CAP_ELEMENTS {
                break;
            }
            i += sep.len();
        } else {
            i += 1;
        }
    }
    pieces
}

/// The most bytes `split_pieces` compares before refusing: a few milliseconds of `memcmp`,
/// far above any split a script needs (the reviewer's worst case was about 475 million).
const SPLIT_WORK: usize = 8 * 1024 * 1024;

/// `string.split` builds a table with one piece per byte when the separator is empty, so that
/// case is refused before the table is built. Other separators are charged for their search,
/// and their piece count is worked out here, before the original builds the table. The
/// separator defaults to a comma, as Luau's does.
fn split_pre(lua: &Lua, args: &MultiValue, points: &Meter) -> mlua::Result<Option<MultiValue>> {
    let sep = match args.get(1) {
        None | Some(Value::Nil) => Some(b",".to_vec()),
        v => bytes_at(lua, v)?,
    };
    let (Some(hay), Some(sep)) = (bytes_at(lua, args.front())?, sep) else {
        // Not a string or number: the original reports the bad argument.
        return Ok(None);
    };
    if sep.is_empty() {
        if hay.len() > CAP_ELEMENTS {
            return Err(refused("string.split", "more than 4,096 pieces"));
        }
        return Ok(None);
    }
    charge_bytes(points, search_work(hay.len(), sep.len()))?;
    if split_pieces(&hay, &sep) > CAP_ELEMENTS {
        return Err(refused("string.split", "more than 4,096 pieces"));
    }
    Ok(None)
}

/// `string.rep` checks the result before it is built. An empty result needs no copies, so it is
/// answered here: the original converts the count to a C `int` (`luai_num2int`), which C does not
/// define for a count this large.
fn rep_pre(lua: &Lua, args: &MultiValue, _: &Meter) -> mlua::Result<Option<MultiValue>> {
    let (Some(subject), Some(count)) = (args.front(), args.get(1)) else {
        return Ok(None);
    };
    let Some(s_len) = arg_len(lua, subject)? else {
        return Ok(None);
    };
    let n = f64::from_lua(count.clone(), lua)?;
    // Luau 748's `rep` reads only the subject and the count: a third argument is ignored, so it
    // adds nothing to the result (`string_input` still counts its bytes).
    let total = if n >= 1.0 { s_len as f64 * n } else { 0.0 };
    if total > CAP_BYTES as f64 {
        return Err(refused("string.rep", "the result is over 64 KiB"));
    }
    if total == 0.0 && n.fract() == 0.0 {
        let empty = lua.create_string("")?;
        return Ok(Some(MultiValue::from_vec(vec![Value::String(empty)])));
    }
    Ok(None)
}

/// Wraps the string functions: the pattern functions are gone (`retain_keys`), `find` takes
/// plain text only, `rep` and `split` are checked before they run, the rest are capped and
/// charged. `format` builds its result before the cap is checked; the values it formats are
/// already in memory, so the memory limit bounds that step.
fn wrap_string_lib(lua: &Lua, lib: &Table, points: &Arc<Meter>) -> mlua::Result<()> {
    for name in ["byte", "char", "format", "lower", "reverse", "sub", "upper"] {
        wrap_string(lua, lib, name, points, no_pre)?;
    }
    wrap_string(lua, lib, "find", points, find_pre)?;
    wrap_string(lua, lib, "split", points, split_pre)?;
    wrap_string(lua, lib, "rep", points, rep_pre)
}

/// The elements of a table, counted up to one past the cap (`pairs` reads raw, lua_next).
/// Known limit: Luau's `clone`, `maxn` and `clear` scan every array and hash slot, and a script
/// can leave slots behind after setting them to nil, so this count can be far below the work
/// done. Luau exposes no slot count through mlua; the deadline bounds that work (B7b).
fn count_entries(_: &Lua, args: &MultiValue, full: &str) -> mlua::Result<u64> {
    let Some(t) = table_at(args, 0) else {
        return Ok(0);
    };
    let mut n = 0usize;
    for pair in t.pairs::<Value, Value>() {
        pair?;
        n += 1;
        if n > CAP_ELEMENTS {
            break;
        }
    }
    elements(full, n as f64)
}

/// `table.create(n, v)` builds `n` slots.
fn count_create(lua: &Lua, args: &MultiValue, full: &str) -> mlua::Result<u64> {
    match num_at(lua, args, 0)? {
        Some(n) => elements(full, n),
        None => Ok(0),
    }
}

/// The raw length of the table argument: what `sort` walks. `maxn` is counted by its entries
/// instead (`count_entries`), since it scans the hash part too.
fn count_length(_: &Lua, args: &MultiValue, full: &str) -> mlua::Result<u64> {
    match table_at(args, 0) {
        Some(t) => elements(full, t.raw_len() as f64),
        None => Ok(0),
    }
}

/// `table.find(t, v, init)` scans from `init` to the end of the sequence.
fn count_find(lua: &Lua, args: &MultiValue, full: &str) -> mlua::Result<u64> {
    let Some(t) = table_at(args, 0) else {
        return Ok(0);
    };
    let init = num_at(lua, args, 2)?.unwrap_or(1.0);
    elements(full, t.raw_len() as f64 - init + 1.0)
}

/// `table.move(a1, f, e, t, a2)` moves the elements from `f` to `e`.
fn count_move(lua: &Lua, args: &MultiValue, full: &str) -> mlua::Result<u64> {
    let (Some(first), Some(last)) = (num_at(lua, args, 1)?, num_at(lua, args, 2)?) else {
        return Ok(0);
    };
    elements(full, last - first + 1.0)
}

/// `table.unpack(t, i, j)` returns the elements from `i` to `j`; `j` defaults to the length.
fn count_unpack(lua: &Lua, args: &MultiValue, full: &str) -> mlua::Result<u64> {
    let Some(t) = table_at(args, 0) else {
        return Ok(0);
    };
    let first = num_at(lua, args, 1)?.unwrap_or(1.0);
    let last = num_at(lua, args, 2)?.unwrap_or(t.raw_len() as f64);
    elements(full, last - first + 1.0)
}

/// `table.concat(t, sep, i, j)` joins the elements from `i` to `j`. Its result is refused
/// before it is built: each string element counts its length, and a number counts 32 (no
/// number Luau prints is longer than that).
fn count_concat(lua: &Lua, args: &MultiValue, full: &str) -> mlua::Result<u64> {
    let Some(t) = table_at(args, 0) else {
        return Ok(0);
    };
    let first = num_at(lua, args, 2)?.unwrap_or(1.0);
    let last = num_at(lua, args, 3)?.unwrap_or(t.raw_len() as f64);
    let count = elements(full, last - first + 1.0)?;
    let sep = match args.get(1) {
        Some(v) => arg_len(lua, v)?.unwrap_or(0) as u64,
        None => 0,
    };
    let mut bytes = sep.saturating_mul(count.saturating_sub(1));
    let start = first as i64;
    for k in 0..count {
        let v: Value = t.raw_get(start.wrapping_add(k as i64))?;
        bytes = bytes.saturating_add(match v {
            Value::String(s) => s.as_bytes().len() as u64,
            Value::Number(_) | Value::Integer(_) => 32,
            _ => 0,
        });
    }
    if bytes > CAP_BYTES as u64 {
        return Err(refused(full, "the result is over 64 KiB"));
    }
    Ok(count)
}

/// `table.insert(t, pos, v)` moves the elements from `pos` to the end. Appending (two
/// arguments, or a position just past the end) touches one element.
fn count_insert(lua: &Lua, args: &MultiValue, full: &str) -> mlua::Result<u64> {
    let Some(t) = table_at(args, 0) else {
        return Ok(0);
    };
    // Two arguments append; any other count is Luau's error to report.
    if args.len() != 3 {
        return Ok(1);
    }
    let Some(pos) = num_at(lua, args, 1)? else {
        return Ok(1);
    };
    let n = t.raw_len() as f64;
    let touched = if pos >= 1.0 && pos <= n {
        n - pos + 1.0
    } else {
        1.0
    };
    elements(full, touched)
}

/// `table.remove(t, pos)` moves the elements after `pos` down. Removing the last one touches
/// one element.
fn count_remove(lua: &Lua, args: &MultiValue, full: &str) -> mlua::Result<u64> {
    let Some(t) = table_at(args, 0) else {
        return Ok(0);
    };
    let Some(pos) = num_at(lua, args, 1)? else {
        return Ok(1);
    };
    let n = t.raw_len() as f64;
    let touched = if pos >= 1.0 && pos <= n {
        n - pos + 1.0
    } else {
        1.0
    };
    elements(full, touched)
}

/// Wraps `table.<name>`: the count is refused past the cap, charged, then the original runs.
/// The original reads tables raw (Luau's `lua_rawgeti` and `lua_objlen`), so no metamethod
/// runs inside it either.
fn wrap_table(
    lua: &Lua,
    lib: &Table,
    name: &'static str,
    points: &Arc<Meter>,
    count: Count,
) -> mlua::Result<()> {
    let orig: Function = lib.raw_get(name)?;
    let points = Arc::clone(points);
    let full = format!("table.{name}");
    let f = lua.create_function(move |lua, args: MultiValue| {
        let touched = count(lua, &args, &full)?;
        charge(&points, touched)?;
        // As in `wrap_string`, an error from the original comes back wrapped in `CallbackError`.
        orig.call::<MultiValue>(args)
    })?;
    lib.raw_set(name, f)
}

/// Wraps the table functions Luau runs in one C call and that walk their elements.
fn wrap_table_lib(lua: &Lua, lib: &Table, points: &Arc<Meter>) -> mlua::Result<()> {
    let wrapped: [(&'static str, Count); 11] = [
        ("create", count_create),
        ("sort", count_length),
        ("concat", count_concat),
        ("move", count_move),
        ("unpack", count_unpack),
        ("clone", count_entries),
        ("find", count_find),
        ("maxn", count_entries),
        ("clear", count_entries),
        ("insert", count_insert),
        ("remove", count_remove),
    ];
    for (name, count) in wrapped {
        wrap_table(lua, lib, name, points, count)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        CALL_POINTS, Deadline, FAILED_CAP, Failure, FailureKind, Instance, PACK_MEMORY, Stop, Vm,
        cpu_now, reachable,
    };
    use mlua::{Function, Table, Value};
    use std::time::Duration;

    const MEMORY: usize = 16 * 1024 * 1024;
    const BUDGET: u64 = 1_000_000;

    /// A stand-in `vox` for the tests that read one: a plain table with `blocks.get`.
    fn fake_host(vm: &Vm) -> mlua::Result<Table> {
        let get = vm.lua.create_function(|_, ()| Ok(()))?;
        let blocks = vm.lua.create_table()?;
        blocks.set("get", get)?;
        let host = vm.lua.create_table()?;
        host.set("blocks", blocks)?;
        Ok(host)
    }

    /// A deadline an hour away, for the calls that must not time out.
    fn far() -> Deadline {
        Deadline::after(Duration::from_secs(3600))
    }

    /// Loads `source` as its own instance, named by its own text (a distinct hash each time).
    fn load(vm: &Vm, source: &str, budget: u64) -> Result<Instance, Failure> {
        Instance::load(vm, source, source, budget, far()).map(|(inst, _)| inst)
    }

    /// Puts a stand-in `vox` in an instance's environment and freezes it, as a call would, for the
    /// tests that reach `vox` outside a call.
    fn install_vox(vm: &Vm, inst: &Instance) {
        let host = fake_host(vm).expect("the fake host");
        inst.env.set_readonly(false);
        inst.env.raw_set("vox", host).expect("set vox");
        super::freeze_deep(&inst.env).expect("freeze");
    }

    fn func(inst: &Instance, name: &str) -> Function {
        inst.env
            .get(name)
            .expect("the instance defines the function")
    }

    #[test]
    fn scripting_split_scan_is_bounded() {
        let hay = vec![b'a'; 43_700];
        let mut sep = vec![b'a'; 21_800];
        sep.push(b'b');
        assert_eq!(crate::scripting::split_pieces(&hay, &sep), usize::MAX);
        assert_eq!(crate::scripting::split_pieces(b"a,b,c", b","), 3);
    }

    #[test]
    fn scripting_runs_simple() {
        let vm = Vm::new(MEMORY).expect("vm");
        load(&vm, "local x = 1 + 1", 1_000).expect("simple chunk runs");
    }

    #[test]
    fn scripting_stops_infinite_loop() {
        let vm = Vm::new(MEMORY).expect("vm");
        let err = load(&vm, "while true do end", 10_000)
            .err()
            .expect("an infinite loop must stop");
        assert!(
            err.to_string().contains("instruction budget exceeded"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn scripting_stops_memory_bomb() {
        let vm = Vm::new(MEMORY).expect("vm");
        let err = load(
            &vm,
            "local t = {} for i = 1, 1e9 do t[i] = string.rep('x', 1024) .. i end",
            100_000_000,
        )
        .err()
        .expect("a memory bomb must stop");
        assert!(is_memory(&err), "expected a memory error, got: {err}");
    }

    #[test]
    fn scripting_stops_huge_string() {
        // string.rep refuses past 64 KiB before it allocates (scripting.md, Budgets and caps).
        refuses("return string.rep('x', 1e9)", "64 KiB");
        // Concatenation is not a wrapper: the memory limit stops a doubling loop.
        let vm = Vm::new(MEMORY).expect("vm");
        let err = load(
            &vm,
            "local s = string.rep('x', 65536) for i = 1, 20 do s = s .. s end",
            1_000_000,
        )
        .err()
        .expect("a doubling string must stop at the memory limit");
        assert!(is_memory(&err), "expected a memory error, got: {err}");
    }

    #[test]
    fn scripting_no_pcall() {
        let vm = Vm::new(MEMORY).expect("vm");
        // pcall is not in the allow-list, so the call is to a nil global and fails before the
        // loop runs. The message is checked so the failure cannot be some other error.
        let err = load(&vm, "pcall(function() while true do end end)", BUDGET)
            .err()
            .expect("a script that calls pcall must fail");
        assert!(
            err.to_string().contains("attempt to call a nil value"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn scripting_rejects_zero_memory_limit() {
        assert!(matches!(Vm::new(0), Err(mlua::Error::RuntimeError(_))));
    }

    #[test]
    fn scripting_sandbox_has_no_os_io() {
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(
            &vm,
            "no_host = os == nil and io == nil and require == nil \
                and loadstring == nil and load == nil and dofile == nil \
                and loadfile == nil and debug == nil and package == nil \
                and coroutine == nil and print == nil and getfenv == nil \
                and setfenv == nil and collectgarbage == nil and _G == nil \
                and utf8 == nil and buffer == nil and vector == nil",
            BUDGET,
        )
        .expect("probe runs");
        assert!(inst.env.get::<bool>("no_host").expect("probe result"));
        let globals = vm.lua.globals();
        for name in ["os", "io", "require", "loadstring", "load", "debug", "_G"] {
            let v: Value = globals.raw_get(name).expect("a global");
            assert!(v.is_nil(), "{name} is reachable from the VM's globals");
        }
    }

    #[test]
    fn scripting_allow_list_is_exact() {
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(&vm, "local x = 1", BUDGET).expect("instance");
        let expected = [
            "assert",
            "bit32",
            "error",
            "getmetatable",
            "ipairs",
            "math",
            "next",
            "pairs",
            "rawequal",
            "rawget",
            "rawlen",
            "rawset",
            "select",
            "setmetatable",
            "string",
            "table",
            "tonumber",
            "tostring",
            "type",
            "typeof",
        ];
        let names = |t: &Table| -> Vec<String> {
            let mut v: Vec<String> = t
                .pairs::<String, Value>()
                .map(|p| p.expect("a string key").0)
                .collect();
            v.sort();
            v
        };
        let mut want: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
        want.sort();
        let env_names = names(&inst.env);
        assert_eq!(env_names, want, "the names reachable from env");
        assert_eq!(names(&vm.lua.globals()), Vec::<String>::new());
        // Library keys: the dropped ones are gone, the kept ones are there.
        let probe = load(
            &vm,
            "dropped = math.random == nil and math.randomseed == nil \
                and string.match == nil and string.gmatch == nil and string.gsub == nil \
                and string.pack == nil and string.unpack == nil and string.packsize == nil \
                and table.pack == nil \
                and getmetatable('').__index.gsub == nil; \
                kept = math.abs ~= nil and string.rep ~= nil and string.sub ~= nil \
                and table.freeze ~= nil and table.isfrozen ~= nil and table.clone ~= nil",
            BUDGET,
        )
        .expect("probe runs");
        assert!(probe.env.get::<bool>("dropped").expect("dropped"));
        assert!(probe.env.get::<bool>("kept").expect("kept"));
    }

    #[test]
    fn scripting_tables_are_readonly() {
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(&vm, "function f() return math.abs(-1) end", BUDGET).expect("instance");
        let string_meta = vm
            .lua
            .type_metatable::<mlua::LuaString>()
            .expect("the string metatable");
        let mut roots = vec![
            inst.env.clone(),
            vm.lua.globals(),
            vm.allow.clone(),
            string_meta,
        ];
        // A table that the instance's environment reaches only through a value.
        install_vox(&vm, &inst);
        roots.push(inst.env.get::<Table>("vox").expect("the fake host"));
        let mut total = 0;
        for root in &roots {
            for t in reachable(root).expect("walk") {
                total += 1;
                assert!(t.is_readonly(), "a reachable table is writable");
            }
        }
        assert!(total > 10, "the walk reached only {total} tables");
    }

    #[test]
    fn scripting_global_table_in_instance() {
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(
            &vm,
            "shape = { sides = 4 }\nfunction sides() return shape.sides end",
            BUDGET,
        )
        .expect("a script that defines a global table loads");
        let n: i64 = vm
            .budgeted(BUDGET, || func(&inst, "sides").call(()))
            .expect("the function runs");
        assert_eq!(n, 4);
        // The table the top level made is frozen with the rest of env, and the walk reaches it.
        let shape: Table = inst.env.get("shape").expect("shape");
        assert!(
            shape.is_readonly(),
            "a global table the script defined is writable"
        );
        let walked = reachable(&inst.env).expect("walk");
        assert!(
            walked.iter().any(|t| t.to_pointer() == shape.to_pointer()),
            "the walk does not reach the script's global table"
        );
        for t in &walked {
            assert!(t.is_readonly(), "a reachable table is writable");
        }
    }

    #[test]
    fn scripting_cycles_are_frozen() {
        // A table that refers to itself, and a metatable that refers back to it. The walk must
        // end on the cycle and freeze every table in it.
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(
            &vm,
            "a = {}\na.self = a\nb = setmetatable({}, { __index = a })\nb.a = a",
            BUDGET,
        )
        .expect("a cycle loads");
        let a: Table = inst.env.get("a").expect("a");
        let b: Table = inst.env.get("b").expect("b");
        let walked = reachable(&inst.env).expect("walk");
        assert!(
            a.is_readonly() && b.is_readonly(),
            "a cycle's table is writable"
        );
        for t in &walked {
            assert!(t.is_readonly(), "a reachable table is writable");
        }
    }

    #[test]
    fn scripting_instances_share_no_globals() {
        let vm = Vm::new(MEMORY).expect("vm");
        let src = "if seen == nil then seen = 'first' else seen = 'second' end\n\
                   function read() return seen end";
        let (a, _) = Instance::load(&vm, "same", src, BUDGET, far()).expect("instance a");
        let (b, _) = Instance::load(&vm, "same", src, BUDGET, far()).expect("instance b");
        let read = |i: &Instance| -> String {
            vm.budgeted(BUDGET, || func(i, "read").call(()))
                .expect("read runs")
        };
        assert_eq!(read(&a), "first");
        assert_eq!(read(&b), "first", "instance b saw a's global");
        let scripts = vm.scripts.lock().expect("scripts");
        assert_eq!(scripts.len(), 1, "one hash compiles once");
    }

    #[test]
    fn scripting_a_script_that_does_not_compile_is_compiled_once() {
        let vm = Vm::new(MEMORY).expect("vm");
        let bad = "function on_event( end";
        assert!(Instance::load(&vm, "bad", bad, BUDGET, far()).is_err());
        assert!(Instance::load(&vm, "bad", bad, BUDGET, far()).is_err());
        assert_eq!(vm.failed.lock().expect("failed").len(), 1, "the compile error is kept once");
        assert!(vm.scripts.lock().expect("scripts").is_empty(), "nothing compiled");
    }

    #[test]
    fn scripting_tamper_is_contained() {
        let vm = Vm::new(MEMORY).expect("vm");
        let src = "function tamper() vox.blocks.get = nil end\n\
                   function still_there() return type(vox.blocks.get) == 'function' end";
        let (a, _) = Instance::load(&vm, "tamper", src, BUDGET, far()).expect("instance a");
        let (b, _) = Instance::load(&vm, "tamper", src, BUDGET, far()).expect("instance b");
        install_vox(&vm, &a);
        install_vox(&vm, &b);
        let Err(err) = vm.budgeted(BUDGET, || func(&a, "tamper").call::<()>(())) else {
            panic!("assigning vox.blocks.get must fail");
        };
        assert!(
            err.to_string().contains("readonly"),
            "unexpected error: {err}"
        );
        let still_a: bool = vm
            .budgeted(BUDGET, || func(&a, "still_there").call(()))
            .expect("a still runs");
        let still_b: bool = vm
            .budgeted(BUDGET, || func(&b, "still_there").call(()))
            .expect("b still runs");
        assert!(still_a, "the failed write changed a's host");
        assert!(still_b, "a's write reached b");
    }

    #[test]
    fn scripting_env_is_not_safeenv() {
        // mlua has no getter for `safeenv`. This checks its effect instead. With safeenv set,
        // Luau runs `string.sub` as a builtin fast path and skips the lookup of `string` in
        // env (lvmexecute.cpp:3193), so a replaced `string` would be ignored. The compiler
        // only emits that fast call in a chunk that never writes `string`, so the replacement
        // is made by the instance's top level, and the probe is a second chunk on the same env.
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(
            &vm,
            "string = { sub = function() return 'wrapped' end }",
            BUDGET,
        )
        .expect("instance");
        let probe = vm
            .lua
            .load("return string.sub('abc', 1, 1)")
            .set_environment(inst.env.clone())
            .into_function()
            .expect("probe compiles");
        let got: String = vm.budgeted(BUDGET, || probe.call(())).expect("probe runs");
        assert_eq!(got, "wrapped", "the builtin fast path ran: env is safeenv");
    }

    #[test]
    fn scripting_recovers_after_error() {
        let vm = Vm::new(MEMORY).expect("vm");
        load(&vm, "while true do end", 10_000)
            .err()
            .expect("the loop must stop");
        load(&vm, "local x = 1 + 1", 1_000).expect("a new chunk runs after an error");
    }

    /// Whether a failure is the memory rule's (a memory error, whatever the cause chain).
    fn is_memory(err: &Failure) -> bool {
        matches!(err.kind, FailureKind::Memory { .. })
    }

    /// Runs `function f() <body> end` in a fresh VM and checks that the call fails with a
    /// message containing `needle`.
    fn refuses(body: &str, needle: &str) {
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(&vm, &format!("function f() {body} end"), BUDGET).expect("loads");
        let err = vm
            .budgeted(BUDGET, || func(&inst, "f").call::<()>(()))
            .err()
            .unwrap_or_else(|| panic!("`{body}` must be refused"));
        assert!(
            err.to_string().contains(needle),
            "`{body}`: unexpected error: {err}"
        );
    }

    /// The points a call of `function f() <body> end` charges, from a fresh VM.
    fn points_of(body: &str) -> u64 {
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(&vm, &format!("function f() {body} end"), BUDGET).expect("loads");
        vm.budgeted(BUDGET, || func(&inst, "f").call::<()>(()))
            .expect("runs");
        vm.points()
    }

    #[test]
    fn scripting_string_meta_is_edited_table() {
        let vm = Vm::new(MEMORY).expect("vm");
        let meta = vm
            .lua
            .type_metatable::<mlua::LuaString>()
            .expect("the string metatable");
        let index: Table = meta.raw_get("__index").expect("__index");
        let lib: Table = vm.allow.raw_get("string").expect("string");
        assert_eq!(
            index.to_pointer(),
            lib.to_pointer(),
            "__index is a copy of string"
        );
        let inst = load(
            &vm,
            "function f() local i = getmetatable('').__index \
                return i == string and i.gsub == nil and i.rep == string.rep end",
            BUDGET,
        )
        .expect("loads");
        let same: bool = vm
            .budgeted(BUDGET, || func(&inst, "f").call(()))
            .expect("runs");
        assert!(
            same,
            "the string metatable does not index the edited string table"
        );
    }

    #[test]
    fn scripting_method_gsub_fails() {
        refuses("return ('a'):gsub('a', 'b')", "missing method 'gsub'");
    }

    #[test]
    fn scripting_string_sub_is_charged() {
        let vm = Vm::new(MEMORY).expect("vm");
        let inst =
            load(&vm, "function f(s) return string.sub(s, 1, 1) end", BUDGET).expect("loads");
        let got: String = vm
            .budgeted(BUDGET, || func(&inst, "f").call(("abc",)))
            .expect("sub runs");
        assert_eq!(got, "a");
        assert_eq!(vm.points(), 3, "the call, its CALL, and one charge");
    }

    #[test]
    fn scripting_string_caps_refuse() {
        refuses("return string.rep('x', 65537)", "64 KiB");
        refuses("return string.rep('ab', 40000, ',')", "64 KiB");
        refuses(
            "return string.upper(string.rep('x', 65536) .. 'y')",
            "64 KiB",
        );
        refuses(
            "return string.format('%s%s', string.rep('x', 65536), 'x')",
            "64 KiB",
        );
        refuses("return string.find('abc', 'b')", "plain");
        refuses("return string.find('a.c', '.')", "plain");
    }

    #[test]
    fn scripting_string_caps_allow_the_limit() {
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(
            &vm,
            "function f() return #string.rep('x', 65536), string.find('a.c', '.', 1, true), \
                #string.rep('', 1e18) end",
            BUDGET,
        )
        .expect("loads");
        let got: (i64, i64, i64) = vm
            .budgeted(BUDGET, || func(&inst, "f").call(()))
            .expect("runs");
        assert_eq!(got, (65536, 2, 0));
    }

    #[test]
    fn scripting_rep_ignores_a_third_argument() {
        // Luau 748's `rep` reads two arguments, so a separator adds nothing to the result.
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(
            &vm,
            "function f() return string.rep('x', 2, string.rep('y', 40000)) end",
            BUDGET,
        )
        .expect("loads");
        let got: String = vm
            .budgeted(BUDGET, || func(&inst, "f").call(()))
            .expect("runs");
        assert_eq!(got, "xx");
    }

    #[test]
    fn scripting_table_caps_refuse() {
        let big = "local t = {} for i = 1, 5000 do t[i] = i end";
        refuses("return table.create(4097)", "4,096");
        refuses("return table.unpack({}, 1, 4097)", "4,096");
        refuses("return table.move({}, 1, 4097, 1)", "4,096");
        // NaN passed both comparisons of the cap as 0, and Luau then converted it (undefined in C)
        refuses("return table.move({}, 0/0, 1e9, 1)", "32-bit range");
        refuses("return table.create(-1e10)", "32-bit range");
        refuses("return table.unpack({}, 1, 1/0)", "32-bit range");
        refuses(&format!("{big} return table.sort(t)"), "4,096");
        refuses(&format!("{big} return table.clone(t)"), "4,096");
        refuses(&format!("{big} table.clear(t)"), "4,096");
        refuses(&format!("{big} return table.find(t, 0)"), "4,096");
        refuses(&format!("{big} return table.maxn(t)"), "4,096");
        refuses(
            "local t = {} for i = 1, 5000 do t['k' .. i] = i end return table.maxn(t)",
            "4,096",
        );
        refuses(&format!("{big} table.insert(t, 1, 0)"), "4,096");
        refuses(&format!("{big} table.remove(t, 1)"), "4,096");
        refuses(
            "local t = {} for i = 1, 5000 do t[i] = 'a' end return table.concat(t)",
            "4,096",
        );
        refuses(
            "local t = {string.rep('x', 40000), string.rep('x', 40000)} \
                return table.concat(t)",
            "64 KiB",
        );
    }

    #[test]
    fn scripting_table_caps_allow_the_limit() {
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(
            &vm,
            "function f() local u = {} for i = 1, 4096 do u[i] = i end \
                table.insert(u, 0) table.remove(u) \
                return select('#', table.unpack(u, 1, 4096)), table.create(4096) ~= nil, \
                #table.concat({string.rep('x', 32768), string.rep('y', 32768)}) end",
            BUDGET,
        )
        .expect("loads");
        let got: (i64, bool, i64) = vm
            .budgeted(BUDGET, || func(&inst, "f").call(()))
            .expect("runs");
        assert_eq!(got, (4096, true, 65536));
    }

    #[test]
    fn scripting_each_charge_counts() {
        // The points of a run are the interrupt points and the charges, which share one counter
        // (B7b). The function's own call is one point, and each C function it calls is one more
        // (the CALL interrupt), plus what the wrapper charges.
        assert_eq!(points_of("return 1 + 1"), 1, "plain Luau: the call alone");
        assert_eq!(
            points_of("return string.upper('a')"),
            3,
            "call, CALL, one charge"
        );
        assert_eq!(points_of("return ('x'):byte()"), 3);
        assert_eq!(
            points_of("return string.rep('x', 512)"),
            5,
            "call, CALL, and 512 bytes out"
        );
        assert_eq!(
            points_of("return string.find('abc', 'b', 1, true)"),
            3,
            "call, CALL, one charge"
        );
        assert_eq!(
            points_of("return table.create(1024)"),
            7,
            "call, CALL, and 1,024 elements"
        );
        assert_eq!(
            points_of("return table.concat({'a', 'b'}, ',')"),
            3,
            "call, CALL, one charge"
        );
        assert_eq!(
            points_of("local t = {} table.insert(t, 1)"),
            3,
            "call, CALL, an append"
        );
        // The loops are the same in both runs, so their back-edge points cancel out.
        let fill = "local t = {} for i = 1, 1000 do t[i] = i end ";
        let base = points_of(fill);
        assert_eq!(
            points_of(&format!("{fill} table.insert(t, 1, 0)")) - base,
            5,
            "CALL, and a shift of 1,000 elements"
        );
        assert_eq!(
            points_of(&format!("{fill} table.remove(t)")) - base,
            2,
            "CALL, and a removal at the end"
        );
    }

    #[test]
    fn scripting_table_wrappers_read_raw() {
        // A metatable's __len and __index must not run inside a wrapper (scripting.md, the
        // wrappers read tables raw): the table is empty, so the result is empty and no error.
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(
            &vm,
            "function f() return table.concat(setmetatable({}, { \
                __len = function() return 5000 end, \
                __index = function() error('ran') end })) end",
            BUDGET,
        )
        .expect("loads");
        let got: String = vm
            .budgeted(BUDGET, || func(&inst, "f").call(()))
            .expect("runs");
        assert_eq!(got, "");
    }

    #[test]
    fn scripting_search_work_is_charged() {
        // A plain search compares the needle at each place it could start, so a 4,000-byte
        // haystack and a 2,001-byte needle cost about 2,000 * 2,001 bytes: about 15,600 points.
        // The input length alone would charge about 24.
        let body = "local s = string.rep('a', 4000) \
            return string.find(s, string.rep('a', 2000) .. 'b', 1, true)";
        assert!(points_of(body) >= 15_000, "the search is not charged");
        assert_eq!(
            points_of("return string.find('abc', 'b', 1, true)"),
            3,
            "the call, its CALL, and one charge; a short search is not charged"
        );
    }

    #[test]
    fn scripting_split_is_capped_and_charged() {
        refuses("return string.split(string.rep('a', 4097), 'a')", "4,096");
        refuses("return string.split(string.rep('a', 4097), '')", "4,096");
        refuses("return string.split(string.rep('a,', 4096))", "4,096");
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(
            &vm,
            "function f() return #string.split(string.rep('a', 4095), 'a') end",
            BUDGET,
        )
        .expect("loads");
        let n: i64 = vm
            .budgeted(BUDGET, || func(&inst, "f").call(()))
            .expect("runs");
        assert_eq!(n, 4096, "4,096 pieces are allowed");
        let body = "return string.split(string.rep('a', 4000), string.rep('a', 2000) .. 'b')";
        assert!(
            points_of(body) >= 15_000,
            "the split's search is not charged"
        );
    }

    #[test]
    fn scripting_reachable_lists_each_table_once() {
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(
            &vm,
            "shape = { sides = { 4 } } shape.again = shape.sides",
            BUDGET,
        )
        .expect("loads");
        let walked = reachable(&inst.env).expect("walk");
        let mut ptrs: Vec<usize> = walked.iter().map(|t| t.to_pointer() as usize).collect();
        let n = ptrs.len();
        ptrs.sort_unstable();
        ptrs.dedup();
        assert_eq!(ptrs.len(), n, "a table is listed twice");
        assert!(n >= 6, "the walk reached only {n} tables");
    }

    #[test]
    fn scripting_points_stop_a_loop_in_a_call() {
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(&vm, "function spin() while true do end end", BUDGET).expect("loads");
        let err = inst
            .call(&vm, "spin", (), CALL_POINTS, far())
            .expect_err("the loop must stop");
        assert_eq!(err.kind, FailureKind::Overrun);
        assert!(err.kind.counts_as_failure(), "an overrun is a failure");
        assert!(vm.points() > CALL_POINTS, "the stop came before the budget");
    }

    #[test]
    fn scripting_a_call_within_budget_reports_its_points() {
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(&vm, "function two() return string.upper('a') end", BUDGET).expect("loads");
        let out = inst
            .call(&vm, "two", (), CALL_POINTS, far())
            .expect("the call runs");
        assert_eq!(out.points, 3, "the call, its CALL, and one charge");
        assert_eq!(out.gc, Duration::ZERO, "a small VM does not GC");
    }

    #[test]
    fn scripting_deadline_stops_a_loop_and_defers_it() {
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(&vm, "function spin() while true do end end", BUDGET).expect("loads");
        let deadline = Deadline::after(Duration::from_millis(5));
        let err = inst
            .call(&vm, "spin", (), u64::MAX, deadline)
            .expect_err("the loop must stop");
        assert_eq!(err.kind, FailureKind::Deadline);
        assert!(
            !err.kind.counts_as_failure(),
            "a deadline defers, it does not count"
        );
    }

    #[test]
    fn scripting_deadline_in_the_past_defers_the_call() {
        let vm = Vm::new(MEMORY).expect("vm");
        // Had the body run, its error would be a Lua error, not a deferral.
        let inst = load(&vm, "function go() error('ran') end", BUDGET).expect("loads");
        let err = inst
            .call(&vm, "go", (), CALL_POINTS, Deadline::after(Duration::ZERO))
            .expect_err("the call is deferred");
        assert_eq!(err.kind, FailureKind::Deadline);
    }

    #[test]
    fn scripting_abort_is_sticky_within_a_run() {
        // Rust swallows the first refusal. The stop must still hold for every later charge and
        // every later point, as it would for a script that found a way to catch the error.
        let vm = Vm::new(MEMORY).expect("vm");
        let probe = vm
            .lua
            .load("local n = 0 while n < 3 do n = n + 1 end return n")
            .into_function()
            .expect("probe");
        let ran = vm.run(10, None, || {
            assert!(
                vm.meter.charge(1_000).is_err(),
                "over the budget is refused"
            );
            assert!(
                vm.meter.charge(1).is_err(),
                "a charge after the stop is refused"
            );
            probe.call::<i64>(())?;
            Ok(())
        });
        assert_eq!(ran.stop, Stop::Budget);
        assert!(ran.result.is_err(), "a point after the stop is refused");
    }

    #[test]
    #[cfg(unix)]
    fn scripting_the_clock_counts_cpu_not_sleep() {
        // a thread that sleeps uses no CPU time, so the budgets do not run while it does
        let before = cpu_now();
        std::thread::sleep(Duration::from_millis(50));
        let slept = cpu_now().saturating_sub(before);
        assert!(slept < Duration::from_millis(25), "a sleep counted as CPU time: {slept:?}");
    }

    #[test]
    fn scripting_the_compile_failure_cache_is_capped() {
        let vm = Vm::new(MEMORY).expect("vm");
        for i in 0..(FAILED_CAP + 10) {
            assert!(vm.compiled(&format!("h{i}"), "local x = = 1").is_err());
        }
        assert!(vm.failed.lock().unwrap().len() <= FAILED_CAP, "the cache grew past its cap");
    }

    #[test]
    fn scripting_a_skipped_point_still_reads_the_clock_after_a_millisecond() {
        // a plain interrupt point off the stride is skipped, but not once a millisecond has passed
        // since the last read: the deadline (already passed) is then seen
        let vm = Vm::new(MEMORY).expect("vm");
        let ran = vm.run(u64::MAX, Some(Deadline::after(Duration::ZERO)), || {
            std::thread::sleep(Duration::from_millis(3));
            assert!(vm.meter.charge(1).is_err(), "a point a while after the last read is checked");
            Ok(())
        });
        assert_eq!(ran.stop, Stop::Deadline);
    }

    #[test]
    fn scripting_a_charge_checks_the_deadline() {
        let vm = Vm::new(MEMORY).expect("vm");
        let ran = vm.run(u64::MAX, Some(Deadline::after(Duration::ZERO)), || {
            assert!(
                vm.meter.charge(2).is_err(),
                "a charge for work past the deadline is refused"
            );
            Ok(())
        });
        assert_eq!(ran.stop, Stop::Deadline);
    }

    #[test]
    fn scripting_deep_recursion_is_an_error_not_an_abort() {
        // Each level is a C call (Luau's C-call limit), so the recursion ends in Luau's error
        // and the process is not taken down.
        let vm = Vm::new(MEMORY).expect("vm");
        let src = "function go()\n  local t = setmetatable({}, { __tostring = function(s) return tostring(s) end })\n  return tostring(t)\nend";
        let inst = load(&vm, src, BUDGET).expect("loads");
        let err = inst
            .call(&vm, "go", (), CALL_POINTS, far())
            .expect_err("the recursion must stop");
        match &err.kind {
            FailureKind::Error(msg) => {
                assert!(msg.contains("stack overflow"), "unexpected error: {msg}");
            }
            other => panic!("expected the C-call limit's error, got {other:?}"),
        }
        // Plain recursion stops too: by its points, or by Luau's stack limit.
        let inst = load(&vm, "function down(n) return down(n + 1) + 1 end", BUDGET).expect("loads");
        let err = inst
            .call(&vm, "down", (0,), CALL_POINTS, far())
            .expect_err("the recursion must stop");
        assert!(
            matches!(
                err.kind,
                FailureKind::Overrun | FailureKind::Error(_) | FailureKind::Memory { .. }
            ),
            "unexpected failure: {err}"
        );
    }

    #[test]
    fn scripting_error_message_is_cut_to_200_characters() {
        let vm = Vm::new(MEMORY).expect("vm");
        let inst =
            load(&vm, "function go() error(string.rep('y', 300)) end", BUDGET).expect("loads");
        let err = inst
            .call(&vm, "go", (), CALL_POINTS, far())
            .expect_err("the error fails the call");
        match &err.kind {
            FailureKind::Error(msg) => {
                assert!(
                    msg.chars().count() <= 200,
                    "{} characters",
                    msg.chars().count()
                );
                assert!(msg.contains("yyy"), "the message is kept: {msg}");
            }
            other => panic!("expected an error, got {other:?}"),
        }
    }

    #[test]
    fn scripting_error_message_has_no_traceback() {
        // Luau's handler appends a traceback to a string error. The failure keeps the message
        // alone, with no `runtime error:` prefix from mlua's Display.
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(&vm, "function go() error('boom') end", BUDGET).expect("loads");
        let err = inst
            .call(&vm, "go", (), CALL_POINTS, far())
            .expect_err("the error fails the call");
        assert_eq!(
            err.kind,
            FailureKind::Error("script:1: boom".to_string()),
            "the message is not the bare error"
        );
    }

    #[test]
    fn scripting_error_from_a_wrapper_has_no_traceback() {
        // An error raised inside a wrapper reaches the caller as a CallbackError around the
        // cause. The message is the cause's text, not the wrapper's.
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(
            &vm,
            "function go() return table.create(5000) end",
            BUDGET,
        )
        .expect("loads");
        let err = inst
            .call(&vm, "go", (), CALL_POINTS, far())
            .expect_err("the wrapper refuses");
        match &err.kind {
            FailureKind::Error(msg) => {
                assert!(msg.contains("table.create: more than 4,096 elements"), "{msg}");
                assert!(!msg.contains("traceback"), "{msg}");
            }
            other => panic!("expected an error, got {other:?}"),
        }
    }

    #[test]
    fn scripting_retained_strings_stop_at_the_limit() {
        // Large strings kept in a table are memory too: 4 MiB holds about 64 of these 64 KiB
        // strings. The budget is far above what the loop needs, so the memory limit stops it.
        let vm = Vm::new(PACK_MEMORY).expect("vm");
        let err = load(
            &vm,
            "local t = {} for i = 1, 1e9 do t[i] = string.rep('x', 65536) .. i end",
            100_000_000,
        )
        .err()
        .expect("retained strings must stop");
        assert!(is_memory(&err), "expected a memory error, got: {err}");
    }

    #[test]
    fn scripting_dropped_instance_leaves_no_ledger_entry() {
        // Growth is recorded per instance and kept until a GC. A dropped instance's entries go
        // with it, so blame never names an instance that is gone.
        let vm = Vm::new(MEMORY).expect("vm");
        let inst = load(
            &vm,
            "function f() local t = {} for i = 1, 100 do t[i] = i end end",
            BUDGET,
        )
        .expect("loads");
        let id = inst.id();
        inst.call(&vm, "f", (), CALL_POINTS, far()).expect("runs");
        assert!(vm.ledger.lock().expect("ledger").grew.contains_key(&id));
        drop(inst);
        let ledger = vm.ledger.lock().expect("ledger");
        assert!(!ledger.grew.contains_key(&id), "growth outlived the instance");
        assert!(!ledger.charged.contains_key(&id), "a charge outlived the instance");
    }

    #[test]
    fn scripting_stops_table_bomb() {
        // Each table is a few dozen bytes, so the memory limit stops the loop, not the budget.
        let vm = Vm::new(PACK_MEMORY).expect("vm");
        let err = load(
            &vm,
            "local t = {} for i = 1, 1e9 do t[i] = { i } end",
            100_000_000,
        )
        .err()
        .expect("a table bomb must stop");
        assert!(is_memory(&err), "expected a memory error, got: {err}");
    }

    #[test]
    fn scripting_cache_growth_blames_only_its_instance() {
        let vm = Vm::new(PACK_MEMORY).expect("vm");
        // `cache` is a top-level local: hidden state the instance keeps (scripting.md, The VMs,
        // item 8). A global would be frozen with the environment.
        let grower = load(
            &vm,
            "local cache = {}\nfunction grow()\n  for i = 1, 1000 do\n    cache[#cache + 1] = string.rep('x', 1000) .. i\n  end\nend",
            CALL_POINTS,
        )
        .expect("loads");
        let other = load(&vm, "function ping() return 1 end", CALL_POINTS).expect("loads");
        let grower_id = grower.id();
        let mut failure = None;
        for _ in 0..200 {
            other
                .call(&vm, "ping", (), CALL_POINTS, far())
                .expect("the other instance runs");
            if let Err(f) = grower.call(&vm, "grow", (), CALL_POINTS, far()) {
                failure = Some(f);
                break;
            }
        }
        let f = failure.expect("the cache must reach the limit");
        assert_eq!(
            f.kind,
            FailureKind::Memory { blamed: grower_id },
            "the wrong instance was blamed"
        );
        // The blamed instance is switched off by dropping it. The other one is untouched.
        drop(grower);
        vm.lua.gc_collect().expect("gc");
        other
            .call(&vm, "ping", (), CALL_POINTS, far())
            .expect("the other instance still runs");
    }

    #[test]
    fn scripting_gc_runs_once_per_tick_and_is_timed() {
        let vm = Vm::new(PACK_MEMORY).expect("vm");
        // The growth is one numeric array, so the VM's reading after the call holds all of it.
        let inst = load(
            &vm,
            "local keep = {}\nfunction fill()\n  for i = 1, 100000 do keep[i] = i end\nend\nfunction more() keep[1] = 0 end",
            CALL_POINTS,
        )
        .expect("loads");
        // 100,000 slots take the VM over half its 4 MiB, so this call runs the GC.
        let first = inst
            .call(&vm, "fill", (), 1_000_000, far())
            .expect("fill runs");
        assert!(first.gc > Duration::ZERO, "the GC time was not measured");
        let again = inst
            .call(&vm, "more", (), CALL_POINTS, far())
            .expect("more runs");
        assert_eq!(again.gc, Duration::ZERO, "a second GC in one tick");
        vm.new_tick();
        let next = inst
            .call(&vm, "more", (), CALL_POINTS, far())
            .expect("more runs");
        assert!(next.gc > Duration::ZERO, "a new tick allows one more GC");
    }
}
