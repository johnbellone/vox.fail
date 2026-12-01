//! The editor's layer slice: a block layer the editor cuts everything above, so a builder can work
//! on the layer they are looking at. [`EditorSlice`] holds the layer (a block height, None when
//! off). [`slice_keys`] moves it from the keys, [`sync_pick_top`] copies it to the client, where
//! pointer rays ignore the blocks above it (`WorldClient::pick_top`), and [`draw_grid`] draws a
//! grid on the slice's top face. [`apply_slice`] hands the height ([`slice_height_m`]) to the block
//! and fluid materials, whose shaders discard what is above it. The arithmetic is in [`slice_height_m`], [`step`] and
//! [`block_layer`], which are tested on their own.

use bevy::prelude::*;

use super::view::EditorView;
use crate::blocks::BlockMaterial;
use crate::client::WorldClient;
use crate::fluid::FluidMaterial;
use crate::input::UiMode;

/// The grid is drawn this far from the focus, metres, with a line every metre.
const GRID_REACH_M: f32 = 16.0;
/// The faint block lines are drawn only this close to the focus, metres: there are many of them.
const BLOCK_LINES_REACH_M: f32 = 4.0;

/// The layer the slice is at (a block height), or None when the slice is off.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditorSlice {
    pub top: Option<i32>,
}

/// The height of the slice's top face, metres: a layer is one block tall, so the top of layer
/// `top` is `top + 1` blocks up. `f32::INFINITY` when the slice is off, so a shader that discards
/// above this height discards nothing.
pub fn slice_height_m(top: Option<i32>, block_m: f32) -> f32 {
    top.map_or(f32::INFINITY, |t| t.saturating_add(1) as f32 * block_m)
}

/// The slice moved by `delta` layers. Off stays off. Saturates at the ends of the i32 range.
pub fn step(top: Option<i32>, delta: i32) -> Option<i32> {
    top.map(|t| t.saturating_add(delta))
}

/// The block layer a height in metres is in: what `\` sets the slice to, from the focus.
pub fn block_layer(y_m: f32, block_m: f32) -> i32 {
    (y_m / block_m).floor() as i32
}

/// The keys: `\` turns the slice on at the focus's layer, or off; `[` and `]` move it down and up
/// a layer, four with Shift. Only in the editor's view, and not while a menu has the keys.
pub fn slice_keys(
    keys: Res<ButtonInput<KeyCode>>,
    mode: Res<UiMode>,
    view: Res<EditorView>,
    w: Res<WorldClient>,
    mut slice: ResMut<EditorSlice>,
) {
    if !view.active || *mode == UiMode::Menu {
        return;
    }
    if keys.just_pressed(KeyCode::Backslash) {
        slice.top = match slice.top {
            Some(_) => None,
            None => Some(block_layer(view.focus.y, w.block_size())),
        };
    }
    let by = if keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight) { 4 } else { 1 };
    let mut delta = 0;
    if keys.just_pressed(KeyCode::BracketLeft) {
        delta -= by;
    }
    if keys.just_pressed(KeyCode::BracketRight) {
        delta += by;
    }
    if delta != 0 {
        slice.top = step(slice.top, delta);
    }
}

/// Copies the slice to the client's pointer rays. While the editor's view is off there is no
/// slice, so the play mode's pick and the controls are not cut.
pub fn sync_pick_top(slice: Res<EditorSlice>, view: Res<EditorView>, mut w: ResMut<WorldClient>) {
    let want = if view.active { slice.top } else { None };
    // compared first, so the client is not marked changed on every frame
    if w.pick_top != want {
        w.pick_top = want;
    }
}

/// Hands the slice's height to every block and fluid material, so their shaders cut what is above
/// it (`BlockExt::relief.z`, `FluidExt::slice`). With the editor's view inactive the height is
/// infinite, so nothing is cut.
///
/// Each material is read first and written only when its height is wrong: a material is not marked
/// changed (and sent to the GPU again) every frame, and a fluid that spawns while the slice is on
/// is set on the next frame. A handful of materials, so the pass is cheap.
pub fn apply_slice(
    slice: Res<EditorSlice>,
    view: Res<EditorView>,
    w: Res<WorldClient>,
    mut blocks: ResMut<Assets<BlockMaterial>>,
    mut fluids: ResMut<Assets<FluidMaterial>>,
) {
    let want = slice_height_m(if view.active { slice.top } else { None }, w.block_size());
    let stale: Vec<_> = blocks.iter().filter(|(_, m)| m.extension.relief.z != want).map(|(id, _)| id).collect();
    for id in stale {
        if let Some(mut m) = blocks.get_mut(id) {
            m.extension.relief.z = want;
        }
    }
    let stale: Vec<_> = fluids.iter().filter(|(_, m)| m.extension.slice != want).map(|(id, _)| id).collect();
    for id in stale {
        if let Some(mut m) = fluids.get_mut(id) {
            m.extension.slice = want;
        }
    }
}

/// The grid on the slice's top face: a line every metre (brighter) within [`GRID_REACH_M`] of the
/// focus, and a faint line every block within [`BLOCK_LINES_REACH_M`] of it.
pub fn draw_grid(slice: Res<EditorSlice>, view: Res<EditorView>, w: Res<WorldClient>, mut draw: Gizmos) {
    let Some(top) = slice.top.filter(|_| view.active) else { return };
    let block = w.block_size();
    let y = slice_height_m(Some(top), block);
    grid_lines(&mut draw, view.focus, y, 1.0, GRID_REACH_M, Color::srgba(1.0, 1.0, 1.0, 0.35));
    grid_lines(&mut draw, view.focus, y, block, BLOCK_LINES_REACH_M, Color::srgba(1.0, 1.0, 1.0, 0.12));
}

/// Lines across the plane at height `y` (metres), every `step` metres, in x and in z, each within
/// `reach` of `at` (metres).
fn grid_lines(draw: &mut Gizmos, at: Vec3, y: f32, step: f32, reach: f32, colour: Color) {
    let first = ((at.x - reach) / step).ceil() as i64;
    let last = ((at.x + reach) / step).floor() as i64;
    for i in first..=last {
        let x = i as f32 * step;
        draw.line(Vec3::new(x, y, at.z - reach), Vec3::new(x, y, at.z + reach), colour);
    }
    let first = ((at.z - reach) / step).ceil() as i64;
    let last = ((at.z + reach) / step).floor() as i64;
    for i in first..=last {
        let z = i as f32 * step;
        draw.line(Vec3::new(at.x - reach, y, z), Vec3::new(at.x + reach, y, z), colour);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vox_core::predict::View;

    #[test]
    fn slice_height_is_the_top_of_its_layer_and_infinite_when_off() {
        assert_eq!(slice_height_m(None, 0.25), f32::INFINITY);
        assert_eq!(slice_height_m(Some(0), 0.25), 0.25);
        assert_eq!(slice_height_m(Some(3), 0.25), 1.0);
        assert_eq!(slice_height_m(Some(-1), 0.25), 0.0);
        // at the top of the range it does not wrap round
        assert!(slice_height_m(Some(i32::MAX), 0.25).is_finite());
        assert!(slice_height_m(Some(i32::MAX), 0.25) > 0.0);
    }

    #[test]
    fn slice_step_moves_the_layer_keeps_off_off_and_saturates() {
        assert_eq!(step(None, 4), None);
        assert_eq!(step(None, -4), None);
        assert_eq!(step(Some(2), 1), Some(3));
        assert_eq!(step(Some(2), -4), Some(-2));
        assert_eq!(step(Some(i32::MAX), 1), Some(i32::MAX));
        assert_eq!(step(Some(i32::MAX), 4), Some(i32::MAX));
        assert_eq!(step(Some(i32::MIN), -1), Some(i32::MIN));
        assert_eq!(step(Some(i32::MIN + 1), -4), Some(i32::MIN));
    }

    #[test]
    fn slice_backslash_layer_is_the_focus_block_row() {
        assert_eq!(block_layer(0.0, 0.25), 0);
        assert_eq!(block_layer(0.24, 0.25), 0);
        assert_eq!(block_layer(0.25, 0.25), 1);
        assert_eq!(block_layer(-0.01, 0.25), -1);
    }

    #[test]
    fn slice_pick_solid_at_ignores_cells_above_pick_top_only() {
        let mut w = WorldClient::default();
        w.view = View::new(vox_core::World::new(vox_core::Bounds::default(), 2));
        w.view.confirmed.set([0, 2, 0], 1);
        w.view.confirmed.set([0, 3, 0], 1);
        w.view.confirmed.set([0, 5, 0], 1);
        w.floor = Some(0);
        assert!(w.pick_solid_at([0, 5, 0]), "no slice: a block above is solid to a pick");
        w.pick_top = Some(3);
        assert!(w.pick_solid_at([0, 3, 0]), "the layer at the slice is kept");
        assert!(w.pick_solid_at([0, 2, 0]));
        assert!(!w.pick_solid_at([0, 5, 0]), "above the slice is not solid to a pick");
        assert!(w.pick_solid_at([0, -1, 0]), "the floor is below the slice, so it still stops a pick");
        // physics is not cut: you still stand on the block above the slice
        assert!(w.stands_on([0, 5, 0]));
    }
}
