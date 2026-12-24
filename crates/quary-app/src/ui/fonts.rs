//! The faces Quary draws with: the system's in the app, and faces bundled with the source when a
//! scene renders, so a snapshot does not change with the fonts of the Mac that renders it.

/// The system's faces: SF Pro and SF Mono.
pub const SYSTEM: Faces = Faces {
    files: &[],
    families: ("System Font", "ui-monospace"),
};

#[cfg(debug_assertions)]
const PINNED_FILES: &[&[u8]] = &[
    include_bytes!("../../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../../assets/fonts/IBMPlexMono-Regular.ttf"),
];

/// Inter and IBM Plex Mono, from `assets/fonts`. Scenes only exist in debug builds, so release
/// builds carry none of these bytes.
#[cfg(debug_assertions)]
pub const PINNED: Faces = Faces {
    files: PINNED_FILES,
    families: ("Inter", "IBM Plex Mono"),
};

#[cfg(not(debug_assertions))]
pub const PINNED: Faces = SYSTEM;

/// The Rune flags that render a scene, a snapshot or an element tree.
const SCENE_FLAGS: [&str; 3] = ["--scene", "--snap", "--tree"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Faces {
    pub files: &'static [&'static [u8]],
    pub families: (&'static str, &'static str),
}

/// Whether a run with command line `args` renders a scene instead of opening a window.
pub fn renders_scene<A: AsRef<str>>(args: &[A]) -> bool {
    args.iter().any(|a| SCENE_FLAGS.contains(&a.as_ref()))
}

/// The faces for a run with command line `args`: pinned when it renders a scene.
pub fn for_args<A: AsRef<str>>(args: &[A]) -> Faces {
    if renders_scene(args) { PINNED } else { SYSTEM }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_draws_with_the_system_faces() {
        assert_eq!(for_args(&["quary", "--demo"]), SYSTEM);
        assert_eq!(for_args::<&str>(&[]), SYSTEM);
    }

    #[test]
    fn a_scene_snapshot_or_tree_draws_with_the_pinned_faces() {
        for flag in SCENE_FLAGS {
            assert_eq!(for_args(&["quary", flag, "x"]), PINNED);
        }
        assert_eq!(PINNED.families, ("Inter", "IBM Plex Mono"));
        assert_eq!(PINNED.files.len(), 3);
    }
}
