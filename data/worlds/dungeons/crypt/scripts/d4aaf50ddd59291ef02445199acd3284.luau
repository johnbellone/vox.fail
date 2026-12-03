-- The Crypt's altar (docs/design/scripting.md, "The Crypt's altar"): the first player to walk
-- into the altar's box completes the objective, tells the players inside it, and lights the
-- front of the altar in crystal. A second entry does nothing.

function on_enter(ev, ctx)
    if ctx.state.done then
        return
    end
    ctx.state.done = true
    vox.objective.complete("the altar")
    vox.notice(ctx.params.message)
    vox.blocks.fill({x = -4, y = 3, z = -18}, {x = 3, y = 3, z = -17}, "crystal")
end
