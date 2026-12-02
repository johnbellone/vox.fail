//! Block levels as sets: when a level becomes the show's set, read it, mesh it and put it in
//! place, with a sky behind.

use bevy::prelude::*;

use crate::blocks::{Blocks, LevelRoot, Meshes, level_path, load_level_world, mesh_world};

/// A level that just became the set: read it, mesh it, put it in place (with a sky behind).
pub fn build(
    blocks: Res<Blocks>,
    added: Query<(Entity, &LevelRoot), Added<LevelRoot>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
    mut av: ResMut<crate::Avatar>,
    mut commands: Commands,
) {
    for (e, root) in &added {
        let Some(pal) = blocks.palette.as_ref() else {
            av.status = blocks.status.clone();
            continue;
        };
        let cells = level_path(&root.0)
            .ok_or_else(|| format!("no level called {}", root.0))
            .and_then(|p| std::fs::read_to_string(&p).map_err(|e| e.to_string()))
            // held as chunks, not a map of every block: levels are big at quarter-metre blocks
            .and_then(|t| load_level_world(&t, pal, None));
        let cells = match cells {
            Ok(c) => c,
            Err(err) => {
                crate::note!("[blocks] level {}: {err}", root.0);
                av.status = format!("Level {}: {err}", root.0);
                continue;
            }
        };
        let Meshes { opaque, glass: clear, water, flame } = mesh_world(&cells, pal, &blocks.rects, &blocks.materials);
        crate::note!("[blocks] level {}: {} blocks, {} faces", root.0, cells.count(), opaque.faces() + clear.faces() + water.faces());
        commands.entity(e).with_children(|c| {
            // solid blocks are drawn with the material arrays (`world_solid`), so they take the
            // packed form; that copy lives only on the GPU, hence the bounds set by hand
            let aabb = opaque.bounds();
            let mut solid = c.spawn((Mesh3d(meshes.add(opaque.into_packed_mesh())), MeshMaterial3d(blocks.world_solid.clone()), crate::bevel::NoBevel, Name::new("level")));
            if let Some(b) = aabb {
                solid.insert(b);
            }
            if clear.faces() > 0 {
                c.spawn((Mesh3d(meshes.add(clear.into_mesh())), MeshMaterial3d(blocks.glass.clone()), crate::bevel::NoBevel, Name::new("level glass")));
            }
            if water.faces() > 0 {
                c.spawn((Mesh3d(meshes.add(water.into_mesh())), MeshMaterial3d(blocks.water.clone()), crate::bevel::NoBevel, Name::new("level water")));
            }
            if flame.faces() > 0 {
                c.spawn((Mesh3d(meshes.add(flame.into_mesh())), MeshMaterial3d(blocks.flame.clone()), crate::bevel::NoBevel, Name::new("level fire")));
            }
            // a sky: a big gradient far behind, lit by nothing
            c.spawn((
                Mesh3d(meshes.add(crate::blocks::sky_mesh())),
                MeshMaterial3d(mats.add(StandardMaterial { unlit: true, base_color: Color::WHITE, ..default() })),
                Transform::from_xyz(0.0, 4.0, -30.0),
                crate::bevel::NoBevel,
                Name::new("sky"),
            ));
        });
    }
}

