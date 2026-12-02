//! What the server says: the welcome, chunks, edits, other players, poses, the weather.

use super::*;

impl WorldClient {
    /// Sends an editor's entity message (a Put, a Remove) through the same link as the rest.
    pub(crate) fn send_entity(&self, m: &ToServer) {
        self.send(m);
    }

    /// The link is up and the world has finished sending itself: an edit sent now can arrive.
    pub(crate) fn linked(&self) -> bool {
        self.ready && self.link.is_some()
    }
}

/// A planet tile's forcing for its weather, as the server attaches it (`vox-server`'s
/// `planet_forcing`): the planet's sky (the source's, made with the planet) over the grid, the
/// corner at the tile's origin plus the grid's origin (metres, as blocks), and the planet's time now
/// less the keyframe's weather time, so `t0 + time` is now.
fn planet_forcing(
    planet: &std::sync::Arc<vox_core::planet::Planet>,
    sky: &std::sync::Arc<dyn vox_core::planet::PlanetWeather>,
    origin: [i32; 2],
    grid_origin: [f32; 2],
    weather_time: f64,
) -> vox_core::weather::Forcing {
    let grid = |m: f32| (m / vox_core::BLOCK_M).round() as i32;
    let unix_s = crate::outdoors::wall_unix_s();
    vox_core::weather::Forcing {
        sky: sky.clone(),
        corner: [origin[0].saturating_add(grid(grid_origin[0])), origin[1].saturating_add(grid(grid_origin[1]))],
        t0: vox_core::planet::planet_time(&planet.params, unix_s) - weather_time,
        every: 10.0,
    }
}

/// Apply the server's state changes to the confirmed world. A change is kept only when its chunk is
/// held: a state for a chunk this client doesn't hold has nothing to sit on, and the chunk's own
/// states come with the chunk when it arrives. A cell past the world's bounds is kept too: on a
/// planet tile the ground there is the neighbouring tile's, streamed and drawn like the rest (the
/// server refuses edits there, not the states). Returns each kept change as (cell, kind, value
/// before, value after); a kind this build doesn't know is skipped.
fn apply_state_changes(view: &mut View, changes: &[vox_core::state::StateChange]) -> Vec<(vox_core::world::Cell, vox_core::state::Kind, u16, u16)> {
    let mut applied = Vec::new();
    for ch in changes {
        let Some(kind) = vox_core::state::Kind::from_u8(ch.kind) else { continue };
        if view.confirmed.chunk(ChunkKey::of(ch.cell)).is_none() {
            continue;
        }
        let old = view.confirmed.state(ch.cell, kind);
        view.confirmed.apply_state_change(ch);
        applied.push((ch.cell, kind, old, view.confirmed.state(ch.cell, kind)));
    }
    applied
}

impl WorldClient {
    /// Take in what the watched far side sends (a second link, see [`WorldClient::prepare`]): its
    /// welcome, chunks, their states and far tiles are kept; everything else is ignored. The
    /// watcher is asked for a view when its link comes up (the world answers a watcher from the
    /// view it sends before its Watch, and may send nothing after). `far_cap` is the far field's
    /// byte budget, None when it is off. Dropped after [`PREPARED_FOR`] without a crossing.
    pub(crate) fn drain_prepared(&mut self, now: f64, far_cap: Option<usize>) {
        let view = self.prepared.as_ref().map(|p| prepared_view(self.body.pos, self.velocity, &p.frame, self.stream_radius, self.far_rings, self.far_budget_kbps));
        let at = self.body.pos;
        let Some(p) = self.prepared.as_mut() else { return };
        if prepared_expired(p.since, now) {
            crate::note!("[world] {} was not crossed to: dropped", p.url);
            self.prepared = None;
            return;
        }
        p.far.set_centre(vox_core::octree::tile_of(p.frame.point(at).map(|v| v.floor() as i32)));
        let mut bye = false;
        for m in p.link.drain() {
            match m {
                Incoming::Status(s) if s == "Connected" => {
                    if let Some(v) = view {
                        p.link.send(wire::encode(&ToServer::View(v)));
                    }
                    p.link.send(wire::encode(&ToServer::Watch { protocol: PROTOCOL }));
                }
                Incoming::Status(_) => {}
                Incoming::Data(b) => {
                    let Ok(msg) = wire::decode::<ToClient>(&b) else { continue };
                    match msg {
                        ToClient::Welcome { palette, bounds, settings, .. } => {
                            p.world = vox_core::World::new(bounds, palette.len() as u16);
                            p.names = palette;
                            p.settings = serde_json::from_str(&settings).unwrap_or(serde_json::Value::Null);
                            p.welcomed = true;
                        }
                        ToClient::Chunk { key, version, data } if p.welcomed && (p.world.chunk_count() < PREPARED_CHUNKS_MOST || p.world.chunk(key).is_some()) => {
                            if let Ok(c) = Chunk::decode(&data, version) {
                                p.world.put_chunk(key, c);
                                p.chunks += 1;
                            }
                        }
                        // only for a chunk the prepared world holds: states for ground it does not have
                        // would wait in the store for a chunk that never comes
                        ToClient::ChunkState { key, data } if p.welcomed && p.world.chunk(key).is_some() => {
                            if let Ok(st) = vox_core::state::ChunkStates::decode(&data) {
                                p.world.put_states(key, st);
                            }
                        }
                        ToClient::FarTile { key, depth, bytes } if p.welcomed => {
                            if let Some(cap) = far_cap {
                                let _ = p.far.ingest(key, depth, &bytes, p.names.len() as u16, cap);
                            }
                        }
                        ToClient::Bye { .. } => bye = true,
                        _ => {}
                    }
                }
            }
        }
        if bye {
            self.prepared = None;
        }
    }

    /// The mesh and the lights follow the confirmed states that changed. A char or snow change
    /// remeshes the cell's chunk (the opaque mesh shows them); burning is the fire overlay's, and
    /// a burning cell is a light while it burns.
    /// Returns whether a burning cell changed (the fire on screen may have too).
    fn states_changed(&mut self, applied: &[(vox_core::world::Cell, vox_core::state::Kind, u16, u16)]) -> bool {
        for &(cell, kind, old, new) in applied {
            if state_marks(old, new, kind) {
                self.dirty.insert(ChunkKey::of(cell));
            }
            if kind == vox_core::state::Kind::Burning {
                let block = self.light_kind(self.view.confirmed.get(cell));
                set_burning_light(&mut self.lights, cell, new > 0, block);
            }
        }
        burns_in(applied)
    }

    /// A chunk's states came, after its chunk: its burning cells are fire lights, and any char or
    /// snow means the chunk's mesh must show them (it may have been meshed before they came).
    /// Returns whether it brought fire (the fire on screen may have changed).
    fn chunk_states_arrived(&mut self, key: ChunkKey) -> bool {
        let Some(s) = self.view.confirmed.states(key) else { return false };
        let (fire, remesh) = arrival_marks(s, key);
        let burns = !fire.is_empty();
        for cell in fire {
            self.lights.insert(cell, LightKind::Fire);
        }
        if remesh {
            self.dirty.insert(key);
        }
        burns
    }
}

/// A cell's light for its burning state: a fire light while it burns; put out, the light its block
/// is (`block_light`, none for a plain block), so a lamp stays one.
fn set_burning_light(lights: &mut HashMap<[i32; 3], LightKind>, cell: vox_core::world::Cell, burning: bool, block_light: Option<LightKind>) {
    lights.remove(&cell);
    if burning {
        lights.insert(cell, LightKind::Fire);
    } else if let Some(k) = block_light {
        lights.insert(cell, k);
    }
}

/// Whether any of these applied changes is a burning state.
fn burns_in(applied: &[(vox_core::world::Cell, vox_core::state::Kind, u16, u16)]) -> bool {
    applied.iter().any(|&(_, kind, _, _)| kind == vox_core::state::Kind::Burning)
}

/// What a chunk's arriving states mean: its burning cells (the fire lights) and whether its mesh
/// must show them (any char, snow or wet).
fn arrival_marks(s: &vox_core::state::ChunkStates, key: ChunkKey) -> (Vec<vox_core::world::Cell>, bool) {
    let mut fire = Vec::new();
    let mut remesh = false;
    for (idx, kind, value) in s.iter() {
        match kind {
            vox_core::state::Kind::Burning if value > 0 => fire.push(crate::fire_draw::cell_of(key, idx)),
            vox_core::state::Kind::Char | vox_core::state::Kind::Snow | vox_core::state::Kind::Wet if value > 0 => remesh = true,
            _ => {}
        }
    }
    (fire, remesh)
}

/// Connect, and take in what the server sends.
#[allow(clippy::too_many_arguments)]
pub fn receive(
    mut w: ResMut<WorldClient>,
    av: Res<crate::LocalAvatar>,
    blocks: Res<crate::blocks::Blocks>,
    assets: Res<AssetServer>,
    mut entities: ResMut<crate::entities::WorldEntities>,
    mut editor: Option<ResMut<crate::editor::EditorOutbox>>,
    mut editing: Option<ResMut<crate::editor::EditorState>>,
    mut commands: Commands,
    detail: Option<Res<crate::detail::Detail>>,
    mut far_note_at: Local<f64>,
    mut state_note_at: Local<f64>,
    mut fire_dirty: ResMut<crate::fire_draw::FireDirty>,
    mut chunk_t: Query<&mut Transform, With<ChunkMesh>>,
) {
    // how far this device sees (its profile can change: the page picks one for a phone)
    let d = crate::detail::Detail::of(detail.as_deref());
    let radius = super::stream_radius(d.view_m);
    if w.stream_radius != radius {
        w.stream_radius = radius;
        w.forget_view();
    }
    // the far field: coarser rings and a quarter of the budget (the rest is for chunks); nothing
    // when it is off, and then what was kept goes too (vox-cti.13)
    let (rings, kbps) = if d.far { (d.lod_rings, d.far_kbps * 4) } else { (0, 0) };
    if w.far_rings != rings || w.far_budget_kbps != kbps {
        w.far_rings = rings;
        w.far_budget_kbps = kbps;
        w.forget_view();
    }
    if !d.far {
        w.far.clear();
    }
    if !w.active() {
        w.prepared = None;
        return;
    }
    // the far store keeps what is nearest the player when it runs out of room
    let here = vox_core::octree::tile_of(w.body.pos.map(|v| v.floor() as i32));
    w.far.set_centre(here);
    let Some(local) = blocks.palette.as_ref() else { return };
    if w.link.is_none() && w.status.is_empty() {
        w.connect();
    }
    #[cfg(target_arch = "wasm32")]
    web_link::pump();
    let far_cap = d.far.then_some(d.far_mb as usize * 1024 * 1024);
    let at = w.now();
    w.drain_prepared(at, far_cap);
    let msgs: Vec<Incoming> = match &w.link {
        Some(l) => l.drain(),
        None => return,
    };
    let now = w.now();
    for m in msgs {
        match m {
            Incoming::Status(s) => {
                // streaming by view: say how far you see before saying hello, so joining sends
                // only what's near (docs/design/chunk-streaming.md §3)
                if s == "Connected" {
                    w.granted_radius = None;
                    w.granted_rings = None;
                    // the rights are the last connection's until the server says them again
                    w.rights = None;
                    w.forget_view();
                    // a new connection may be another world: its far tiles are not these (a
                    // crossing's were prepared in its own frame, and stay)
                    if !w.crossing_scene() {
                        w.far.clear();
                    }
                    if let Some(v) = w.stream() {
                        w.send(&ToServer::View(v));
                    }
                }
                if s == "Connected" && w.watch {
                    w.send(&ToServer::Watch { protocol: PROTOCOL });
                } else if s == "Connected" {
                    // say hello with what you look like
                    let hello = proto::Hello {
                        version: proto::VERSION,
                        name: w.name.clone(),
                        model: av.model.clone(),
                        nodes: w.rig.as_ref().map_or(0, |r| r.1.hash),
                    };
                    let avatar = postcard::to_stdvec(&hello).unwrap_or_default();
                    let name = w.name.clone();
                    // a portal can lead to any host: the sign-in token only goes where you signed
                    // in; a ticket goes to the world it's for (it's good nowhere else), once
                    let here = w.url.as_deref().map(url_host);
                    let token = match w.ticket.take() {
                        Some(t) => Some(t),
                        None if here == w.token_host => w.token.clone(),
                        None => None,
                    };
                    w.send(&ToServer::Hello { protocol: PROTOCOL, name, avatar, token });
                } else if !w.crossing_scene() {
                    // (a crossing walks on while its link connects: `travel_check` ends that)
                    w.ready = false;
                }
                w.status = s;
            }
            Incoming::Data(b) => {
                let Ok(msg) = wire::decode::<ToClient>(&b) else { continue };
                match msg {
                    ToClient::Welcome { you, world, palette, block_size, bounds, spawn, settings, name } => {
                        w.name = name;
                        // the editor (edit mode only) hears the world it is in, and its palette
                        // and what it told the page of the last world no longer holds. A rejoin of
                        // the same world keeps the author's build undo (the server restores it)
                        if let Some(st) = editing.as_mut() {
                            st.reset(&world);
                        }
                        if let Some(out) = editor.as_mut() {
                            out.0.push(crate::editor::bridge::Event::Ready { world: world.clone(), palette: palette.clone() });
                        }
                        // a crossing keeps its chunks and their meshes (moved through its frame
                        // when it came); anything else starts with none
                        let crossing = w.take_crossing();
                        if crossing.is_none() {
                            for (_, e) in w.meshes.drain() {
                                commands.entity(e).try_despawn();
                            }
                            // (the world left behind is not one to cross to)
                            w.prepared = None;
                        }
                        let others: Vec<_> = w.others.drain().filter_map(|(_, o)| o.entity).collect();
                        for e in others {
                            commands.entity(e).try_despawn();
                        }
                        // the camera a crossing carries is not the world's starting one
                        let carried = (w.yaw, w.cam_yaw, w.zoom, w.zoom_now, w.move_yaw);
                        w.welcome(you, world, palette, block_size, bounds, spawn, local, crossing);
                        w.settings = Some(serde_json::from_str(&settings).unwrap_or(serde_json::json!({})));
                        let set = w.settings.clone().unwrap_or_default();
                        w.biomes.source = vox_core::biome::Source::from_settings(&set);
                        // the endless floor, fixed cameras, the camera's starting angle and the block bar
                        w.apply_settings(&set, true);
                        if crossing == Some(true) {
                            (w.yaw, w.cam_yaw, w.zoom, w.zoom_now, w.move_yaw) = carried;
                        }
                        w.settings_seen = Some(settings_key(&set));
                        w.focus = None;
                        // the last world's entities are gone; this world's come in Entities
                        entities.clear();
                        // Welcome carries the settings itself, so the flag clear() just set
                        // does not need a second apply
                        entities.settings_changed = false;
                        // its portals (from the settings, until its entities say otherwise);
                        // and if you came through one, where you come out
                        w.portals = crate::portals::parse(&set);
                        // how far this world sends round you: drop chunks where it forgets them
                        w.grant(&set);
                        // the last world's far tiles hold its palette's ids, not this one's (a
                        // crossing's hold this one's: they were prepared from it)
                        if crossing.is_none() {
                            w.far.clear();
                        }
                        w.edges = set["atlas"]["edges"]
                            .as_array()
                            .map(|a| a.iter().filter_map(|e| e.as_str()).take(4).map(String::from).collect())
                            .unwrap_or_default();
                        // a world whose settings name a way down (orbit's descent) asks at its bottom too
                        if set.get("down").is_some() {
                            w.edges.push("down".into());
                        }
                        w.portals_gen = w.portals_gen.wrapping_add(1);
                        w.travel = None;
                        if let Some(a) = w.arrival.take()
                            && crossing != Some(true)
                        {
                            w.arrive(a);
                        }
                        w.status = format!("Loading {}", w.world);
                    }
                    ToClient::Chunk { key, version, data } => match Chunk::decode(&data, version) {
                        Ok(c) => {
                            // note its lamps and fires
                            w.note_chunk_lights(key, &c);
                            w.view.chunk(key, c);
                            w.dirty.insert(key);
                            for d in [[1, 0, 0], [-1, 0, 0], [0, 1, 0], [0, -1, 0], [0, 0, 1], [0, 0, -1]] {
                                w.dirty.insert(ChunkKey([key.0[0] + d[0], key.0[1] + d[1], key.0[2] + d[2]]));
                            }
                        }
                        Err(e) => crate::note!("[world] bad chunk {key:?}: {e}"),
                    },
                    ToClient::Ready => {
                        // every entity has arrived (they come before Ready): the editor's page gets them all as
                        // its first Entities event, and hears of nothing before it
                        if let Some(st) = editing.as_mut() {
                            st.ready();
                        }
                        // a new world has nothing selected yet: tell the page so its selection is cleared
                        if let Some(out) = editor.as_mut() {
                            out.0.push(crate::editor::bridge::Event::Selected { entity: None });
                        }
                        w.ready = true;
                        w.status = format!("In {}", w.world);
                        crate::note!("[world] in {}: {} blocks", w.world, w.view.confirmed.count());
                    }
                    ToClient::Edits(list) => {
                        let me = w.you.unwrap_or(u32::MAX);
                        for a in list {
                            match w.light_kind(a.block) {
                                Some(k) => {
                                    w.lights.insert(a.cell, k);
                                }
                                None => {
                                    w.lights.remove(&a.cell);
                                }
                            }
                            if let Some(c) = w.view.applied(&a, me) {
                                w.mark(c);
                                // a top's sky bit reads the 24 blocks above it, so the tops up to 24
                                // blocks below this edit are in the chunks at its own y - 1 and y - 24
                                w.dirty.insert(ChunkKey::of([c[0], c[1] - 1, c[2]]));
                                w.dirty.insert(ChunkKey::of([c[0], c[1] - 24, c[2]]));
                                fire_dirty.bump();
                            }
                        }
                    }
                    ToClient::Refused { id, why } => {
                        if let Some(c) = w.view.refused(id) {
                            w.mark(c);
                        }
                        w.refused += 1;
                        w.notice(why.to_string());
                    }
                    ToClient::Joined { player, name, avatar } => {
                        let model = postcard::from_bytes::<proto::Hello>(&avatar)
                            .ok()
                            .map(|h| h.model)
                            .filter(|m| m.ends_with(".glb") && !m.contains("..") && !m.starts_with('/'))
                            .unwrap_or_else(|| av.fallback.clone());
                        let e = commands
                            .spawn((
                                Remote::world_player(model.clone(), assets.load::<Gltf>(model)),
                                Transform::from_translation(Vec3::new(0.0, -1000.0, 0.0)),
                                Visibility::default(),
                                Name::new(format!("player {name}")),
                            ))
                            .id();
                        w.notice(format!("{name} is here"));
                        let old = w.others.insert(
                            player,
                            Other { name, entity: Some(e), stream: Stream::default(), places: VecDeque::new() },
                        );
                        if let Some(e) = old.and_then(|o| o.entity) {
                            commands.entity(e).try_despawn();
                        }
                    }
                    ToClient::Left { player } => {
                        if let Some(o) = w.others.remove(&player) {
                            if let Some(e) = o.entity {
                                commands.entity(e).try_despawn();
                            }
                            w.notice(format!("{} left", o.name));
                        }
                    }
                    ToClient::Pose { player, blob } => {
                        let Ok(p) = postcard::from_bytes::<Placed>(&blob) else { continue };
                        if !p.at.iter().all(|v| v.is_finite()) || !p.yaw.is_finite() {
                            continue;
                        }
                        if let Some(o) = w.others.get_mut(&player) {
                            let tick = p.pose.tick;
                            o.stream.push(p.pose, now);
                            let i = o.places.partition_point(|q| q.0 < tick);
                            o.places.insert(i, (tick, Vec3::from(p.at), p.yaw));
                            while o.places.len() > 120 {
                                o.places.pop_front();
                            }
                        }
                    }
                    ToClient::Weather(k) => match Weather::from_keyframe(&k) {
                        Ok(mut wx) => {
                            // a planet's tile steps with the planet's forcing, as the server does. The
                            // field is set directly: `set_forcing` would put the air back to the
                            // planet's targets and lose the keyframe's state.
                            // A grid over the forcing's cap is kept without forcing: a keyframe from a bad
                            // server must not make this client work out a million columns.
                            if let Some(vox_core::biome::Source::Planet { planet, origin, sky }) = &w.biomes.source {
                                if wx.forcing_fits() {
                                    wx.forcing = Some(planet_forcing(planet, sky, *origin, k.origin, k.time));
                                } else {
                                    crate::note!(
                                        "[world] weather grid {}x{} is over {}x{} columns: not forced by the planet's air",
                                        wx.nx,
                                        wx.nz,
                                        vox_core::weather::MAX_FORCED_SIDE,
                                        vox_core::weather::MAX_FORCED_SIDE
                                    );
                                }
                            }
                            w.set_weather(Some(wx));
                        }
                        Err(e) => crate::note!("[world] bad weather: {e}"),
                    },
                    ToClient::Bye { why } => {
                        // refused on the far side of a portal: go back at once, not after a wait
                        w.status = if w.travel.is_some() { format!("Can't reach the world: {why}") } else { why };
                        w.ready = false;
                    }
                    ToClient::Travel { url, ticket, arrive, motion, frame } => {
                        for act in w.travelled(local, &url, ticket, arrive, motion, frame) {
                            match act {
                                MeshAct::Shift(e, by) => {
                                    if let Ok(mut t) = chunk_t.get_mut(e) {
                                        t.translation += by;
                                    }
                                }
                                MeshAct::Despawn(e) => commands.entity(e).try_despawn(),
                            }
                        }
                    }
                    // what a doorway shows about where it leads: kept by name for its look and for
                    // whether it lets you through (a name from the network: short, plain, and
                    // only so many)
                    ToClient::DoorState { portal, state } => w.door_state(portal, state),
                    // a crossing is near: watch the far side now, so it is here when you cross
                    ToClient::Prepare { url, frame, .. } => w.prepare(&url, frame),
                    // the far field (vox-cti.13): kept for the coarser rings, which the renderer
                    // draws from the store. Off, they are heard and left.
                    ToClient::FarTile { key, depth, bytes } => {
                        let d = crate::detail::Detail::of(detail.as_deref());
                        if d.far {
                            let kinds = w.names.len() as u16;
                            let cap = d.far_mb as usize * 1024 * 1024;
                            if let Err(e) = w.far.ingest(key, depth, &bytes, kinds, cap) {
                                // one bad tile is the server's doing; say so now and then, not per tile
                                if now - *far_note_at >= 5.0 {
                                    *far_note_at = now;
                                    crate::note!("[world] far tile {key:?} refused: {e}");
                                }
                            }
                        }
                    }
                    // per-block state (protocol 13): the chunk's states come right after its chunk
                    // (which clears them); changes apply to the confirmed world. A blob that doesn't
                    // read is logged and left out, as a bad chunk is.
                    ToClient::ChunkState { key, data } => match vox_core::state::ChunkStates::decode(&data) {
                        Ok(s) => {
                            w.view.chunk_state(key, s);
                            if w.chunk_states_arrived(key) {
                                fire_dirty.bump();
                            }
                        }
                        // a bad blob from the server is the server's doing: said once in a while, as
                        // a bad far tile is (the same five seconds)
                        Err(e) => {
                            if now - *state_note_at >= 5.0 {
                                *state_note_at = now;
                                crate::note!("[world] bad chunk state {key:?}: {e}");
                            }
                        }
                    },
                    ToClient::State(changes) => {
                        if vox_core::wire::sane_changes(&changes) {
                            let applied = apply_state_changes(&mut w.view, &changes);
                            if w.states_changed(&applied) {
                                fire_dirty.bump();
                            }
                        } else {
                            crate::note!("[world] {} state changes refused: over the cap", changes.len());
                        }
                    }
                    // world entities (protocol 9); the portals are drawn from them in portals.rs
                    ToClient::Entities(changes) => {
                        entities.apply(&changes);
                        // a Settings entity that changed while you are here applies live
                        if entities.settings_changed {
                            entities.settings_changed = false;
                            if let Some(s) = entities.settings_json() {
                                w.apply_live_settings(s);
                            }
                        }
                    }
                    // a refused Put, Remove or Build: a prop from your hand says why; otherwise
                    // the editor (edit mode only) hears it
                    ToClient::EntityRefused { id, why } => {
                        if !w.hand_refused(id, &why)
                            && let (Some(out), Some(st)) = (editor.as_mut(), editing.as_mut())
                        {
                            out.0.push(st.refused(id, why));
                        }
                    }
                    // an applied Put or Remove: the editor (edit mode only) tells the page
                    ToClient::EntityDone { id, entity, seq } => {
                        if let (Some(out), Some(st)) = (editor.as_mut(), editing.as_mut()) {
                            // the entity's state as the server now has it, before its echo: a new
                            // portal's key (the directory's) is learned for the undo steps
                            if let Some((_, now)) = entities.map.get(&entity) {
                                st.applied_as(id, now);
                            }
                            if let Some(ev) = st.done(id, entity, seq) {
                                out.0.push(ev);
                            }
                        }
                    }
                    ToClient::Notice { text } => {
                        // from the server, so plain text only, and short
                        let text: String = text.chars().filter(|c| !c.is_control()).take(120).collect();
                        if !text.trim().is_empty() {
                            w.notice(text);
                        }
                    }
                    ToClient::Correct { at } => {
                        // the server says we can't have got here: back to where it last saw us
                        if at.iter().all(|v| v.is_finite()) {
                            w.body.pos = at;
                            w.vy = 0.0;
                            w.goal = None;
                        }
                    }
                    ToClient::Voice { player, packet } => w.push_voice(player, packet),
                    // a box fill's answer (protocol 14): the editor (edit mode only) keeps it as an
                    // undo step, or as the redo of its undo, and tells the page under the fill's ref
                    ToClient::FillDone { id, changed, left, .. } => {
                        if let (Some(out), Some(st)) = (editor.as_mut(), editing.as_mut())
                            && let Some(ev) = st.fill_done(id, changed, left)
                        {
                            out.0.push(ev);
                        }
                    }
                    // the player's rights (protocol 14): a list over the cap or with an inverted plot is
                    // refused whole. Otherwise the editor's previews judge with it from now on, and the
                    // page hears the answer (edit mode only): whether they may edit any box, and how many
                    // plots they build in (vox-6iq.4.10)
                    ToClient::Rights { editor: may_edit, plots } => {
                        if !vox_core::wire::sane_rights(&plots) {
                            crate::note!("[world] {} plots of rights refused: over the cap or inverted", plots.len());
                        } else {
                            let mine = plots.iter().filter(|p| p.mine).count() as u32;
                            w.rights = Some(Rights { editor: may_edit, plots });
                            if let Some(out) = editor.as_mut() {
                                out.0.push(crate::editor::bridge::Event::Rights { editor: may_edit, plots: mine });
                            }
                        }
                    }
                }
            }
        }
    }
    // in a new chunk: tell the world how far you see from here; what's well behind is dropped.
    // (Not while watching: a watcher may send nothing after its Watch.)
    if w.ready
        && !w.watch
        && w.link.is_some()
        && let Some(v) = w.stream()
    {
        w.send(&ToServer::View(v));
    }
}

#[cfg(test)]
mod tests {
    use super::{apply_state_changes, arrival_marks, burns_in, set_burning_light};
    use vox_core::predict::View;
    use vox_core::state::{ChunkStates, Kind, StateChange};
    use vox_core::world::{Bounds, ChunkKey, World};

    fn change(cell: [i32; 3], value: u16) -> StateChange {
        StateChange { cell, kind: Kind::Char as u8, value }
    }

    #[test]
    fn a_state_past_the_bounds_is_kept_when_its_chunk_is_held() {
        let mut view = View::new(World::new(Bounds::default(), 4));
        // a block in a held chunk, a cell in a chunk this client doesn't hold, and a held chunk's
        // cell past the world's bounds (borrowed ground on a planet tile: its states are kept)
        let held = [1, 1, 1];
        let unheld = [100, 1, 1];
        let outside = [600, 1, 1];
        view.confirmed.set(held, 2);
        view.confirmed.set(outside, 2);
        assert!(Bounds::default().contains(held) && !Bounds::default().contains(outside));
        apply_state_changes(&mut view, &[change(held, 5), change(unheld, 5), change(outside, 5)]);
        assert_eq!(view.confirmed.state(held, Kind::Char), 5);
        assert!(view.confirmed.states(ChunkKey::of(unheld)).is_none(), "nothing kept for an unheld chunk");
        assert_eq!(view.confirmed.state(outside, Kind::Char), 5, "a held chunk's state past the bounds is kept");
    }

    #[test]
    fn a_burning_cell_is_a_fire_light_until_it_is_put_out() {
        use crate::client::LightKind;
        use std::collections::HashMap;
        let c = [2, 3, 4];
        let mut lights = HashMap::new();
        set_burning_light(&mut lights, c, true, None);
        assert_eq!(lights.get(&c), Some(&LightKind::Fire));
        // put out over a lamp: the lamp is its light again
        set_burning_light(&mut lights, c, false, Some(LightKind::Lamp));
        assert_eq!(lights.get(&c), Some(&LightKind::Lamp));
        // put out over a plain block: no light
        set_burning_light(&mut lights, c, true, None);
        set_burning_light(&mut lights, c, false, None);
        assert!(!lights.contains_key(&c));
    }

    #[test]
    fn a_chunk_with_fire_is_lit_and_one_with_char_or_snow_is_remeshed() {
        let key = ChunkKey([1, 0, 0]);
        // cell 40 of this chunk is (40, 0, 1): fire is the overlay's, so no remesh
        let mut fire = ChunkStates::new();
        fire.set(40, Kind::Burning, 500).unwrap();
        assert_eq!(arrival_marks(&fire, key), (vec![[40, 0, 1]], false));
        let mut char = ChunkStates::new();
        char.set(7, Kind::Char, 200).unwrap();
        assert_eq!(arrival_marks(&char, key), (Vec::new(), true));
        let mut snow = ChunkStates::new();
        snow.set(7, Kind::Snow, 3).unwrap();
        assert_eq!(arrival_marks(&snow, key), (Vec::new(), true));
        let mut wet = ChunkStates::new();
        wet.set(7, Kind::Wet, 2).unwrap();
        assert_eq!(arrival_marks(&wet, key), (Vec::new(), true), "a wet top is drawn by the mesh");
        // a burnt plant is drawn by the plant: neither a fire nor a remesh
        let mut plant = ChunkStates::new();
        plant.set(7, Kind::PlantChar, 200).unwrap();
        assert_eq!(arrival_marks(&plant, key), (Vec::new(), false));
    }

    #[test]
    fn only_a_burning_change_is_reported_to_the_fire() {
        let c = [1, 1, 1];
        assert!(burns_in(&[(c, Kind::Burning, 0, 500)]));
        assert!(!burns_in(&[(c, Kind::Char, 0, 200)]));
        assert!(!burns_in(&[]));
    }

    #[test]
    fn a_zero_clears_a_held_state() {
        let mut view = View::new(World::new(Bounds::default(), 4));
        let c = [1, 1, 1];
        view.confirmed.set(c, 2);
        apply_state_changes(&mut view, &[change(c, 5)]);
        apply_state_changes(&mut view, &[change(c, 0)]);
        assert_eq!(view.confirmed.state(c, Kind::Char), 0);
    }
}
