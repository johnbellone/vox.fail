//! The world's Luau VM (ADR 0003): a sandboxed Luau state with an instruction budget and a
//! memory limit, for triggers that run on the world thread.
//!
//! Spike stage: the VM is built and tested here. No world calls it yet, so nothing in a
//! world's rules depends on it.
//!
//! The budget counts the interrupt's calls, which Luau makes on function calls and loop
//! back-edges, not single instructions. A script that passes its budget is stopped with an
//! error on its next such point. The memory limit is set on the Lua state; an allocation past
//! it fails with a memory error instead of taking the process down.

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

// Nothing calls this yet (the spike is tests only), so every item is dead outside the tests.
#[allow(dead_code)]
pub(crate) struct Vm {
    lua: mlua::Lua,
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
        // `Lua::new` gives Luau's `require` (it loads files) and `loadstring` (it compiles
        // source at run time). A trigger needs neither, so both go before the sandbox locks
        // the globals.
        lua.globals().raw_remove("require")?;
        lua.globals().raw_remove("loadstring")?;
        // Sandbox mode makes the standard library read-only and puts the state's globals in a
        // local table. That table is shared by every run on this VM: a global one run sets is
        // visible to the next. Per-trigger isolation would need a separate VM per trigger or
        // `Chunk::set_environment`; the spike has neither.
        lua.sandbox(true)?;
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
        Ok(Vm { lua, ticks, budget })
    }

    /// Runs `source` with at most `budget` interrupt calls. Each run starts from zero, so a
    /// script that used its budget earlier does not affect the next one.
    pub(crate) fn run(&self, source: &str, budget: u64) -> mlua::Result<()> {
        self.ticks.store(0, Ordering::Relaxed);
        self.budget.store(budget, Ordering::Relaxed);
        self.lua.load(source).exec()
    }
}

#[cfg(test)]
mod tests {
    use super::Vm;

    const MEMORY: usize = 16 * 1024 * 1024;

    #[test]
    fn scripting_runs_simple() {
        let vm = Vm::new(MEMORY).expect("vm");
        vm.run("local x = 1 + 1", 1_000).expect("simple chunk runs");
    }

    #[test]
    fn scripting_stops_infinite_loop() {
        let vm = Vm::new(MEMORY).expect("vm");
        let err = vm
            .run("while true do end", 10_000)
            .expect_err("an infinite loop must stop");
        assert!(
            err.to_string().contains("instruction budget exceeded"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn scripting_stops_memory_bomb() {
        let vm = Vm::new(MEMORY).expect("vm");
        let err = vm
            .run(
                "local t = {} for i = 1, 1e9 do t[i] = string.rep('x', 1024) .. i end",
                100_000_000,
            )
            .expect_err("a memory bomb must stop");
        assert!(
            matches!(err, mlua::Error::MemoryError(_)),
            "expected a memory error, got: {err}"
        );
    }

    #[test]
    fn scripting_stops_huge_string() {
        let vm = Vm::new(MEMORY).expect("vm");
        let err = vm
            .run("local s = string.rep('x', 1e9)", 1_000_000)
            .expect_err("a string past the memory limit must stop");
        assert!(
            matches!(err, mlua::Error::MemoryError(_)),
            "expected a memory error, got: {err}"
        );
    }

    #[test]
    fn scripting_budget_survives_pcall() {
        let vm = Vm::new(MEMORY).expect("vm");
        vm.run(
            "repeat pcall(function() while true do end end) until false",
            10_000,
        )
        .expect_err("pcall must not let a script run past its budget");
    }

    #[test]
    fn scripting_rejects_zero_memory_limit() {
        assert!(matches!(Vm::new(0), Err(mlua::Error::RuntimeError(_))));
    }

    #[test]
    fn scripting_sandbox_has_no_os_io() {
        let vm = Vm::new(MEMORY).expect("vm");
        // Luau's os library is clock, date, difftime and time only.
        let ok: bool = vm
            .lua
            .load(
                "local names = {} \
                 for k in pairs(os) do names[#names + 1] = k end \
                 table.sort(names) \
                 return os.execute == nil and io == nil and require == nil \
                    and loadstring == nil and load == nil and dofile == nil \
                    and loadfile == nil and table.concat(names, ',') == 'clock,date,difftime,time'",
            )
            .eval()
            .expect("probe runs");
        assert!(ok, "a host capability is reachable from the sandbox");
    }

    #[test]
    fn scripting_recovers_after_error() {
        let vm = Vm::new(MEMORY).expect("vm");
        vm.run("while true do end", 10_000)
            .expect_err("the loop must stop");
        vm.run("local x = 1 + 1", 1_000)
            .expect("a new chunk runs after an error");
    }
}
