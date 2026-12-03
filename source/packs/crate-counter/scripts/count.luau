-- Counts the uses of one counter and tells the player who used it.
-- The saved state is per counter: ctx.state.uses starts at 0 (nil before the first use).
function on_use(ev, ctx)
  ctx.state.uses = (ctx.state.uses or 0) + 1
  vox.notice("Opened " .. ctx.state.uses .. " times.", ev.player.id)
end
