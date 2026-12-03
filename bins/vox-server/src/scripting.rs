//! The world's Luau VM (ADR 0003): a sandboxed Luau state with an allow-list of globals, an
//! instruction budget and a memory limit, for triggers that run on the world thread.
//!
//! Stage B7a1: the VM, its freezing and the trigger instances. Stage B7a2: the edited `string`
//! library and the wrapped table functions, with their caps and the point counter they charge.
//! The host table is a fake (a plain table) until the host API lands (B8a). No world calls this
//! yet, so nothing in a world's rules depends on it.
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

use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

use mlua::{FromLua, Function, Lua, MultiValue, Table, Value};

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

// Nothing outside the tests calls this yet, so every item is dead outside the tests.
#[allow(dead_code)]
pub(crate) struct Vm {
    lua: mlua::Lua,
    // the allow-list: every table in it is read-only; an instance's env copies its entries
    allow: Table,
    // compiled scripts by hash, each a function with a plain environment that no instance uses
    scripts: Mutex<HashMap<String, Function>>,
    // interrupt calls since the current run started
    ticks: Arc<AtomicU64>,
    // the most interrupt calls the current run may make
    budget: Arc<AtomicU64>,
    // points the edited string and table functions charge (scripting.md, Budgets and caps);
    // B7b turns them into the budget, and until then tests read them
    points: Arc<AtomicU64>,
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
        let points = Arc::new(AtomicU64::new(0));
        wrap_string_lib(&lua, &globals.raw_get::<Table>("string")?, &points)?;
        wrap_table_lib(&lua, &globals.raw_get::<Table>("table")?, &points)?;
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

        let ticks = Arc::new(AtomicU64::new(0));
        let budget = Arc::new(AtomicU64::new(u64::MAX));
        let (t, b) = (Arc::clone(&ticks), Arc::clone(&budget));
        lua.set_interrupt(move |_| {
            let n = t.fetch_add(1, Ordering::Relaxed) + 1;
            if n > b.load(Ordering::Relaxed) {
                // The error can be caught by pcall, but the budget stays exceeded, so the
                // next interrupt point raises it again and the script cannot run on past it.
                Err(mlua::Error::runtime("instruction budget exceeded"))
            } else {
                Ok(mlua::VmState::Continue)
            }
        });
        Ok(Vm {
            lua,
            allow,
            scripts: Mutex::new(HashMap::new()),
            ticks,
            budget,
            points,
        })
    }

    /// The points the edited string and table functions have charged since the current run
    /// started (see `budgeted`).
    pub(crate) fn points(&self) -> u64 {
        self.points.load(Ordering::Relaxed)
    }

    /// Runs `f` with at most `budget` interrupt calls. Each run starts from zero, so a script
    /// that used its budget earlier does not affect the next one.
    fn budgeted<R>(&self, budget: u64, f: impl FnOnce() -> mlua::Result<R>) -> mlua::Result<R> {
        self.ticks.store(0, Ordering::Relaxed);
        self.points.store(0, Ordering::Relaxed);
        self.budget.store(budget, Ordering::Relaxed);
        f()
    }

    /// The compiled function for `hash`, compiled from `source` on first use. The hash must be
    /// the source's own hash (the loader checks it); this trusts it, and a second source under
    /// the same hash is never compiled.
    fn compiled(&self, hash: &str, source: &str) -> mlua::Result<Function> {
        let mut scripts = self.scripts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(f) = scripts.get(hash) {
            return Ok(f.clone());
        }
        // A plain table that no instance uses: every instance swaps in its own environment.
        // It is not read-only and not safeenv, so nothing about it is shared with a run.
        let plain = self.lua.create_table()?;
        let f = self
            .lua
            .load(source)
            .set_name("=script")
            .set_environment(plain)
            .into_function()?;
        scripts.insert(hash.to_owned(), f.clone());
        Ok(f)
    }
}

/// One trigger's environment, after its top level has run (scripting.md, The VMs, item 8).
#[allow(dead_code)]
pub(crate) struct Instance {
    env: Table,
}

#[allow(dead_code)]
impl Instance {
    /// Makes a trigger instance from the script `source` (named by `hash`): a copy of the
    /// script's function with its own environment, the top level run under `budget`, then
    /// `host` set as `vox` and the environment frozen. `host` is a stand-in until B8a; the top
    /// level runs without it, so it cannot act or read the world while it loads.
    pub(crate) fn load(
        vm: &Vm,
        hash: &str,
        source: &str,
        budget: u64,
        host: &Table,
    ) -> mlua::Result<Instance> {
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
        vm.budgeted(budget, || top.call::<()>(()))?;
        env.raw_set("vox", host)?;
        freeze_deep(&env)?;
        Ok(Instance { env })
    }
}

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
fn freeze_deep(root: &Table) -> mlua::Result<()> {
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
type Pre = fn(&Lua, &MultiValue, &AtomicU64) -> mlua::Result<Option<MultiValue>>;

/// A table wrapper's count of the elements the call touches. It refuses past the cap.
type Count = fn(&Lua, &MultiValue, &str) -> mlua::Result<u64>;

/// A refusal: the message names the function, so a script's error says which call failed.
fn refused(full: &str, why: &str) -> mlua::Error {
    mlua::Error::runtime(format!("{full}: {why}"))
}

/// Charges a call before it runs, so a refused call still counts. The call itself is one point;
/// the bytes or elements it touches add one per 256.
fn charge(points: &AtomicU64, touched: u64) {
    points.fetch_add(1 + touched / PER_POINT, Ordering::Relaxed);
}

/// Charges bytes a string function read or wrote: one point per 256, as for the input.
fn charge_bytes(points: &AtomicU64, bytes: u64) {
    points.fetch_add(bytes / PER_POINT, Ordering::Relaxed);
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

/// The argument at `i` as a number, coerced as Luau would (`None` when it is absent or nil).
fn num_at(lua: &Lua, args: &MultiValue, i: usize) -> mlua::Result<Option<f64>> {
    match args.get(i) {
        None | Some(Value::Nil) => Ok(None),
        Some(v) => f64::from_lua(v.clone(), lua).map(Some),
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

/// An element count from the arguments, refused past the cap. A count below one (or NaN)
/// touches nothing: the original reports the bad argument.
fn elements(full: &str, n: f64) -> mlua::Result<u64> {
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
    points: &Arc<AtomicU64>,
    pre: Pre,
) -> mlua::Result<()> {
    let orig: Function = lib.raw_get(name)?;
    let points = Arc::clone(points);
    let full = format!("string.{name}");
    let f = lua.create_function(move |lua, args: MultiValue| {
        let input = string_input(&full, &args)?;
        charge(&points, input);
        if let Some(answer) = pre(lua, &args, &points)? {
            return Ok(answer);
        }
        // An error from the original reaches the caller wrapped in `CallbackError`; anything
        // that reads these errors (B7b's blame) must look at the `cause`, as `is_memory_error` does.
        let out: MultiValue = orig.call(args)?;
        charge_bytes(&points, string_output(&full, &out)?);
        Ok(out)
    })?;
    lib.raw_set(name, f)
}

fn no_pre(_: &Lua, _: &MultiValue, _: &AtomicU64) -> mlua::Result<Option<MultiValue>> {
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
fn find_pre(lua: &Lua, args: &MultiValue, points: &AtomicU64) -> mlua::Result<Option<MultiValue>> {
    let plain = matches!(args.get(3), Some(v) if !matches!(v, Value::Nil | Value::Boolean(false)));
    if !plain {
        return Err(refused(
            "string.find",
            "only plain search (the fourth argument true) is allowed",
        ));
    }
    let hay = len_at(lua, args, 0)?;
    let needle = len_at(lua, args, 1)?;
    charge_bytes(points, search_work(hay, needle));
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
fn split_pre(lua: &Lua, args: &MultiValue, points: &AtomicU64) -> mlua::Result<Option<MultiValue>> {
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
    charge_bytes(points, search_work(hay.len(), sep.len()));
    if split_pieces(&hay, &sep) > CAP_ELEMENTS {
        return Err(refused("string.split", "more than 4,096 pieces"));
    }
    Ok(None)
}

/// `string.rep` checks the result before it is built. An empty result needs no copies, so it is
/// answered here: the original converts the count to a C `int` (`luai_num2int`), which C does not
/// define for a count this large.
fn rep_pre(lua: &Lua, args: &MultiValue, _: &AtomicU64) -> mlua::Result<Option<MultiValue>> {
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
fn wrap_string_lib(lua: &Lua, lib: &Table, points: &Arc<AtomicU64>) -> mlua::Result<()> {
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
    points: &Arc<AtomicU64>,
    count: Count,
) -> mlua::Result<()> {
    let orig: Function = lib.raw_get(name)?;
    let points = Arc::clone(points);
    let full = format!("table.{name}");
    let f = lua.create_function(move |lua, args: MultiValue| {
        let touched = count(lua, &args, &full)?;
        charge(&points, touched);
        // As in `wrap_string`, an error from the original comes back wrapped in `CallbackError`.
        orig.call::<MultiValue>(args)
    })?;
    lib.raw_set(name, f)
}

/// Wraps the table functions Luau runs in one C call and that walk their elements.
fn wrap_table_lib(lua: &Lua, lib: &Table, points: &Arc<AtomicU64>) -> mlua::Result<()> {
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
    use super::{Instance, Vm, reachable};
    use mlua::{Function, Table, Value};

    const MEMORY: usize = 16 * 1024 * 1024;
    const BUDGET: u64 = 1_000_000;

    /// The stand-in host until B8a: a plain table with `blocks.get`.
    fn fake_host(vm: &Vm) -> mlua::Result<Table> {
        let get = vm.lua.create_function(|_, ()| Ok(()))?;
        let blocks = vm.lua.create_table()?;
        blocks.set("get", get)?;
        let host = vm.lua.create_table()?;
        host.set("blocks", blocks)?;
        Ok(host)
    }

    /// Loads `source` as its own instance, named by its own text (a distinct hash each time).
    fn load(vm: &Vm, source: &str, budget: u64) -> mlua::Result<Instance> {
        let host = fake_host(vm)?;
        Instance::load(vm, source, source, budget, &host)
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
        assert!(is_memory_error(&err), "expected a memory error, got: {err}");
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
        assert!(is_memory_error(&err), "expected a memory error, got: {err}");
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
        // `vox` is the fake host, the one name that is not on the list.
        let mut env_names = names(&inst.env);
        env_names.retain(|n| n != "vox");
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
        let host = fake_host(&vm).expect("host");
        let a = Instance::load(&vm, "same", src, BUDGET, &host).expect("instance a");
        let b = Instance::load(&vm, "same", src, BUDGET, &host).expect("instance b");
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
    fn scripting_tamper_is_contained() {
        let vm = Vm::new(MEMORY).expect("vm");
        let src = "function tamper() vox.blocks.get = nil end\n\
                   function still_there() return type(vox.blocks.get) == 'function' end";
        let host_a = fake_host(&vm).expect("host a");
        let host_b = fake_host(&vm).expect("host b");
        let a = Instance::load(&vm, "tamper", src, BUDGET, &host_a).expect("instance a");
        let b = Instance::load(&vm, "tamper", src, BUDGET, &host_b).expect("instance b");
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

    /// Whether `err` is a memory error. An error raised inside a Rust callback, such as a
    /// wrapper's nested call, reaches Lua's caller as `CallbackError` around the cause (mlua
    /// wraps every error a callback returns), so the cause is looked into.
    fn is_memory_error(err: &mlua::Error) -> bool {
        match err {
            mlua::Error::MemoryError(_) => true,
            mlua::Error::CallbackError { cause, .. } => is_memory_error(cause),
            _ => false,
        }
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
        assert_eq!(vm.points(), 1, "a wrapper call is one point");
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
        assert_eq!(points_of("return 1 + 1"), 0, "plain Luau is not charged");
        assert_eq!(points_of("return string.upper('a')"), 1);
        assert_eq!(points_of("return ('x'):byte()"), 1);
        assert_eq!(
            points_of("return string.rep('x', 512)"),
            3,
            "one call, 512 bytes out"
        );
        assert_eq!(points_of("return string.find('abc', 'b', 1, true)"), 1);
        assert_eq!(
            points_of("return table.create(1024)"),
            5,
            "one call, 1,024 elements"
        );
        assert_eq!(points_of("return table.concat({'a', 'b'}, ',')"), 1);
        assert_eq!(points_of("local t = {} table.insert(t, 1)"), 1, "an append");
        assert_eq!(
            points_of("local t = {} for i = 1, 1000 do t[i] = i end table.insert(t, 1, 0)"),
            4,
            "a shift of 1,000 elements"
        );
        assert_eq!(
            points_of("local t = {} for i = 1, 1000 do t[i] = i end table.remove(t)"),
            1,
            "a removal at the end"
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
            1,
            "a short search is not charged"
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
}
