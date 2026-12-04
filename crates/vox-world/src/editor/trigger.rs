//! Trigger volumes in edit mode: every trigger that watches a box is drawn as a wireframe box
//! over the cells it watches, the selected one brighter. The box is the one the trigger's
//! component holds (`Watch::Box`), in whole blocks; a timer, a channel or a prop watch has no
//! volume and draws nothing. Drawn the way node footprints are (`node::outlines`).

use bevy::prelude::*;
use vox_core::entity::Component;
use vox_core::trigger::Watch;

use super::EditorState;
use crate::client::WorldClient;
use crate::entities::WorldEntities;

/// The cells a component's trigger watches, as its inclusive `(min, max)` corners. None for any
/// component that is not a trigger, and for a trigger whose watch is not a box.
pub fn box_of(c: &Component) -> Option<([i32; 3], [i32; 3])> {
    match c {
        Component::Trigger(t) => match t.watch {
            Watch::Box { min, max } => Some((min, max)),
            _ => None,
        },
        _ => None,
    }
}

/// The world-space corners of a box of cells: from the low corner of `min`'s cell to the high
/// corner of `max`'s cell, `size` world units per block. Both corners are whole cells, so a
/// one-cell box is a cube of one block.
pub fn box_corners(min: [i32; 3], max: [i32; 3], size: f32) -> ([f32; 3], [f32; 3]) {
    (min.map(|c| c as f32 * size), max.map(|c| (c as f32 + 1.0) * size))
}

/// Draws every box trigger's volume as a wireframe box, the selected one brighter.
pub fn outlines(w: Res<WorldClient>, entities: Res<WorldEntities>, state: Res<EditorState>, mut gizmos: Gizmos) {
    if !w.active() || !w.ready {
        return;
    }
    let size = w.block_size();
    for (id, (_, c)) in &entities.map {
        let Some((min, max)) = box_of(c) else { continue };
        let on = state.selected == Some(id.0);
        let colour = if on { Color::srgba(1.0, 0.85, 0.3, 0.95) } else { Color::srgba(0.9, 0.5, 1.0, 0.6) };
        let (lo, hi) = box_corners(min, max, size);
        let centre = [0, 1, 2].map(|i| (lo[i] + hi[i]) * 0.5);
        let side = [0, 1, 2].map(|i| hi[i] - lo[i]);
        gizmos.cube(Transform::from_translation(Vec3::from(centre)).with_scale(Vec3::from(side)), colour);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vox_core::entity::EntityId;
    use vox_core::trigger::{On, Trigger};

    fn trigger(watch: Watch) -> Component {
        Component::Trigger(Trigger {
            name: "gate".into(),
            watch,
            on: vec![On::Enter],
            script: [0; 16],
            func: "on_enter".into(),
            params: "{}".into(),
            owner: None,
            enabled: true,
            off: None,
        })
    }

    #[test]
    fn a_box_trigger_gives_its_cells() {
        let c = trigger(Watch::Box { min: [-2, 0, 5], max: [3, 1, 5] });
        assert_eq!(box_of(&c), Some(([-2, 0, 5], [3, 1, 5])));
    }

    #[test]
    fn a_watch_without_a_box_has_no_volume() {
        assert_eq!(box_of(&trigger(Watch::Timer { every_s: 10 })), None);
        assert_eq!(box_of(&trigger(Watch::Channel { channel: 4 })), None);
        assert_eq!(box_of(&trigger(Watch::Prop { prop: EntityId(9) })), None);
        assert_eq!(box_of(&Component::Spawn(vox_core::entity::Spawn { at: [0.0; 3], yaw: 0.0 })), None);
    }

    #[test]
    fn the_corners_cover_whole_cells_in_world_units() {
        // one cell at the origin is a cube of one block
        assert_eq!(box_corners([0, 0, 0], [0, 0, 0], 0.25), ([0.0; 3], [0.25; 3]));
        // two cells along x, one up: the high corner is the far side of the last cell
        let (lo, hi) = box_corners([-1, 2, 0], [0, 2, 3], 2.0);
        assert_eq!(lo, [-2.0, 4.0, 0.0]);
        assert_eq!(hi, [2.0, 6.0, 8.0]);
        // the side of the box is the high minus the low, a whole number of blocks
        let side: Vec<f32> = (0..3).map(|i| hi[i] - lo[i]).collect();
        assert_eq!(side, vec![4.0, 2.0, 8.0]);
    }
}
