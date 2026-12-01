//! The studio intro's shader effects (docs/design/studio-intro.md, "Shaders"): paper, ink and
//! brushed metal by bump and normal mapping (`paper`), ray-marched liquid ink (`liquid`), a
//! ray-marched nebula (`nebula`) and a toon shader with halftone dots (`toon`). Each is a material
//! with its plugin; the intros and the lab's examples add the plugins they use.

pub mod liquid;
pub mod nebula;
pub mod paper;
pub mod toon;
