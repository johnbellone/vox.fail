//! The world's Luau VM (ADR 0003): a sandboxed Luau state with an allow-list of globals, an
//! instruction budget and a memory limit, for triggers that run on the world thread.
//!
//! Stage B7a1: the VM, its freezing and the trigger instances. The host table is a fake (a plain
//! table) until the host API lands (B8a). No world calls this yet, so nothing in a world's
//! rules depends on it.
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

use mlua::{Function, Table, Value};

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
        })
    }

    /// Runs `f` with at most `budget` interrupt calls. Each run starts from zero, so a script
    /// that used its budget earlier does not affect the next one.
    fn budgeted<R>(&self, budget: u64, f: impl FnOnce() -> mlua::Result<R>) -> mlua::Result<R> {
        self.ticks.store(0, Ordering::Relaxed);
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
    let mut out = Vec::new();
    let mut todo = vec![root.clone()];
    while let Some(t) = todo.pop() {
        if !seen.insert(t.to_pointer() as usize) {
            continue;
        }
        // Raw reads only: `pairs` does not run `__pairs`, and no script code runs here.
        for pair in t.pairs::<Value, Value>() {
            let (k, v) = pair?;
            for x in [k, v] {
                if let Value::Table(c) = x {
                    todo.push(c);
                }
            }
        }
        if let Some(m) = t.metatable() {
            todo.push(m);
        }
        out.push(t);
    }
    Ok(out)
}

/// Makes `root` and every table reachable from it read-only. `set_readonly` does not set
/// `safeenv`, which matters for environments (scripting.md, item 8).
fn freeze_deep(root: &Table) -> mlua::Result<()> {
    for t in reachable(root)? {
        t.set_readonly(true);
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
        assert!(
            matches!(err, mlua::Error::MemoryError(_)),
            "expected a memory error, got: {err}"
        );
    }

    #[test]
    fn scripting_stops_huge_string() {
        let vm = Vm::new(MEMORY).expect("vm");
        let err = load(&vm, "local s = string.rep('x', 1e9)", 1_000_000)
            .err()
            .expect("a string past the memory limit must stop");
        assert!(
            matches!(err, mlua::Error::MemoryError(_)),
            "expected a memory error, got: {err}"
        );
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
        assert!(shape.is_readonly(), "a global table the script defined is writable");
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
        assert!(a.is_readonly() && b.is_readonly(), "a cycle's table is writable");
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
}
