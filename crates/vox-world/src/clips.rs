//! Animation graphs from a glTF's clips: one builder for the avatar, the puppets and the game's
//! own character. Each kept clip is added at full weight under the graph's root, in the file's
//! order, so every caller gets the same graph it used to build by hand.

use bevy::{gltf::Gltf, prelude::*};

/// A clip added to a graph, with what the caller needs to find it again.
pub struct ClipNode {
    pub name: String,
    /// Position in the glTF's `animations`. Unnamed clips count here too, so this can be larger
    /// than the clip's position in the returned list.
    pub index: usize,
    pub node: AnimationNodeIndex,
    pub clip: Handle<AnimationClip>,
}

/// Add the named clips of `gltf` that `keep` accepts to `graph`, in the file's order. Unnamed
/// clips are skipped: nothing can play them by name.
pub fn add_clips(
    graph: &mut AnimationGraph,
    gltf: &Gltf,
    keep: impl Fn(&str) -> bool,
) -> Vec<ClipNode> {
    // `named_animations` maps names to handles, not to file positions, so find each handle's
    // position in the file.
    let named: Vec<(String, usize)> = gltf
        .named_animations
        .iter()
        .filter_map(|(name, h)| {
            gltf.animations
                .iter()
                .position(|a| a.id() == h.id())
                .map(|i| (name.to_string(), i))
        })
        .collect();
    order(&named, gltf.animations.len())
        .into_iter()
        .filter(|(name, _)| keep(name))
        .map(|(name, index)| {
            let clip = gltf.animations[index].clone();
            let node = graph.add_clip(clip.clone(), 1.0, graph.root);
            ClipNode {
                name,
                index,
                node,
                clip,
            }
        })
        .collect()
}

/// Each name with its file index, in file order. Indices at or past `count` (the file's clip
/// count) are dropped. Split out of [`add_clips`] so the order can be tested without a glTF.
fn order(named: &[(String, usize)], count: usize) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = named.iter().filter(|(_, i)| *i < count).cloned().collect();
    out.sort_by_key(|(_, i)| *i);
    out
}

#[cfg(test)]
mod tests {
    use super::order;

    #[test]
    fn order_is_file_order_and_keeps_file_indices() {
        // File: 0 "Idle", 1 unnamed (skipped), 2 "Walk", 3 "Face: smile".
        // "Walk" is second in the result but its file index is 2.
        let named = vec![
            ("Walk".to_string(), 2),
            ("Idle".to_string(), 0),
            ("Face: smile".to_string(), 3),
        ];
        assert_eq!(
            order(&named, 4),
            vec![
                ("Idle".to_string(), 0),
                ("Walk".to_string(), 2),
                ("Face: smile".to_string(), 3),
            ]
        );
    }

    #[test]
    fn order_drops_indices_past_the_file() {
        let named = vec![("Idle".to_string(), 0), ("Ghost".to_string(), 5)];
        assert_eq!(order(&named, 2), vec![("Idle".to_string(), 0)]);
    }
}
