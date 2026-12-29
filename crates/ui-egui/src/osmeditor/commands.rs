//! Shared editor actions for the ribbon, keyboard, inspector and context menu.
//! Commands request the same edit preview regardless of the input device.
use super::interaction::Profile;
use egui::{Key, KeyboardShortcut, Modifiers};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Group {
    Geometry,
    Shape,
}

pub(super) struct Command {
    pub name: &'static str,
    pub group: Group,
    pub shortcut: Option<KeyboardShortcut>,
}

pub(super) fn commands(profile: Profile) -> [Command; 16] {
    use Group::{Geometry, Shape};
    use Key::*;
    let key = |k| Some(KeyboardShortcut::new(Modifiers::NONE, k));
    let josm = profile == Profile::Josm;
    let cmd = |group, name, shortcut| Command { group, name, shortcut };
    [
        cmd(Geometry, "Move", if josm { None } else { key(M) }),
        cmd(Geometry, "Continue", if josm { None } else { key(A) }),
        cmd(Geometry, "Split", key(if josm { P } else { X })),
        cmd(Geometry, "Combine", key(C)),
        cmd(Geometry, "Reverse", key(if josm { R } else { V })),
        cmd(Geometry, "Merge", if josm { key(M) } else { None }),
        cmd(Geometry, "Disconnect", key(if josm { G } else { D })),
        cmd(Geometry, "Join node", if josm { key(J) } else { None }),
        cmd(Geometry, "Remove vertex", josm.then_some(KeyboardShortcut::new(Modifiers::ALT, J))),
        cmd(Shape, "Straighten", key(if josm { L } else { S })),
        cmd(Shape, "Distribute", josm.then_some(KeyboardShortcut::new(Modifiers::SHIFT, B))),
        cmd(Shape, "Square", key(Q)),
        cmd(Shape, "Circle", key(O)),
        cmd(Shape, "Reflect", None),
        cmd(Shape, "Rotate", if josm { None } else { key(R) }),
        cmd(Geometry, "Delete", key(Delete)),
    ]
}

/// Opens the dialog for a stop, in either profile.
pub(super) const CUSTOMIZE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::NONE, Key::U);

/// Takes the tool that makes stop positions, in either profile.
pub(super) const STOP: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::K);

/// Takes the tool that selects a run of ways, in either profile. Command Search has it elsewhere.
pub(super) const EDGE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::K);

pub(super) fn pressed(profile: Profile, ctx: &egui::Context) -> Option<&'static str> {
    ctx.input_mut(|input| {
        // egui accepts extra Alt and Shift modifiers, so try Alt+J before J.
        let list = commands(profile);
        for modified in [true, false] {
            for cmd in &list {
                if let Some(shortcut) = &cmd.shortcut
                    && (shortcut.modifiers != Modifiers::NONE) == modified
                    && input.consume_shortcut(shortcut)
                {
                    return Some(cmd.name);
                }
            }
        }
        None
    })
}

pub(super) struct DrawingTool {
    pub action: &'static str,
    pub icon: &'static str,
    pub title: &'static str,
    pub key: Option<Key>,
}

pub(super) fn tools(profile: Profile) -> impl Iterator<Item = DrawingTool> {
    let id = profile == Profile::Id;
    let tool = |action, icon, title, key| DrawingTool { action, icon, title, key };
    [
        tool("select", "select", if id { "Select" } else { "Select (S)" }, (!id).then_some(Key::S)),
        tool("point", "point_tool", "Point (1)", Some(Key::Num1)),
        tool("draw", "line_tool", if id { "Line (2)" } else { "Draw (A)" }, Some(if id { Key::Num2 } else { Key::A })),
        tool("polygon", "polygon_tool", "Area (3)", Some(Key::Num3)),
        tool("snap", "vertices", "Snap", None),
    ]
    .into_iter()
    .filter(move |t| id || !matches!(t.action, "point" | "polygon"))
}

// Ribbon button metadata. Keep the stable ui.osmAction id independent of its translated text.
pub(super) struct Action {
    pub icon: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub id: &'static str,
}
const fn action(icon: &'static str, label: &'static str, description: &'static str, id: &'static str) -> Action {
    Action { icon, label, description, id }
}
pub(super) const OPEN: &[Action] = &[
    action("add_data", "Open OSM file…", "Open an .osm XML file as a separate working copy.", "open"),
    action("history", "Open OSM session…", "Reopen a saved session with its edit history.", "session"),
    action("web_data", "Download OSM data…", "Fetch an object or an area from api.openstreetmap.org for local editing.", "download"),
    action(
        "zoom_box",
        "Open area of file…",
        "Open a part of an .osm or .osm.pbf file of any size: pick the file, then drag a box on a map of where its data is.",
        "area",
    ),
];
pub(super) const HISTORY: &[Action] = &[
    action("undo", "Undo", "Undo the last change to the working copy.", "undo"),
    action("redo", "Redo", "Redo the change you undid.", "redo"),
    action("history", "Changes", "Review the changes since the copy was opened or saved, and restore that copy.", "changes"),
];
pub(super) const SAVE: &[Action] = &[
    action("save_as", "Save new copy…", "Write the working copy to a new .osm file, checked by reading it back.", "save"),
    action("save", "Save session…", "Includes the working copy, original metadata and edit history.", "saveSession"),
    action("export_layer", "Export changes…", "Includes pending OSM actions and temporary objects, even after saving XML.", "export"),
];

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn command_names_and_shortcuts_are_unique_in_each_profile() {
        for profile in [Profile::Josm, Profile::Id] {
            let list = commands(profile);
            assert!(list.iter().all(|c| ![CUSTOMIZE, STOP, EDGE].map(Some).contains(&c.shortcut)));
            for group in [Group::Geometry, Group::Shape] {
                let count = list.iter().filter(|cmd| cmd.group == group).count();
                assert!((1..=12).contains(&count), "keep ribbon menus short enough for a laptop");
            }
            for (i, c) in list.iter().enumerate() {
                for other in &list[..i] {
                    assert_ne!(c.name, other.name);
                    if c.shortcut.is_some() {
                        assert_ne!(c.shortcut, other.shortcut);
                    }
                }
            }
        }
    }

    #[test]
    fn file_and_history_actions_have_unique_ids() {
        let mut ids = std::collections::BTreeSet::new();
        for cmd in OPEN.iter().chain(HISTORY).chain(SAVE) {
            assert!(ids.insert(cmd.id));
            assert!(!cmd.icon.is_empty() && !cmd.label.is_empty() && !cmd.description.is_empty());
        }
    }

    #[test]
    fn drawing_shortcuts_do_not_shadow_geometry() {
        for profile in [Profile::Josm, Profile::Id] {
            let mut keys = Vec::new();
            for tool in tools(profile) {
                assert!(!tool.title.is_empty() && !tool.icon.is_empty());
                if let Some(key) = tool.key {
                    assert!(!keys.contains(&key));
                    keys.push(key);
                    assert!(!commands(profile).iter().any(|c| c.shortcut == Some(KeyboardShortcut::new(Modifiers::NONE, key))));
                }
            }
            assert_eq!(keys.len(), if profile == Profile::Id { 3 } else { 2 });
        }
    }

    #[test]
    fn shortcuts_follow_the_profile_and_prioritize_modifiers() {
        for (profile, key, modifiers, expected) in [
            (Profile::Josm, Key::J, Modifiers::ALT, "Remove vertex"),
            (Profile::Josm, Key::J, Modifiers::NONE, "Join node"),
            (Profile::Josm, Key::M, Modifiers::NONE, "Merge"),
            (Profile::Id, Key::M, Modifiers::NONE, "Move"),
            (Profile::Josm, Key::R, Modifiers::NONE, "Reverse"),
            (Profile::Id, Key::R, Modifiers::NONE, "Rotate"),
        ] {
            let ctx = egui::Context::default();
            let input = egui::RawInput {
                events: vec![egui::Event::Key { key, modifiers, physical_key: None, pressed: true, repeat: false }],
                ..Default::default()
            };
            ctx.begin_pass(input);
            assert_eq!(pressed(profile, &ctx), Some(expected));
            assert_eq!(pressed(profile, &ctx), None);
            ctx.end_pass().textures_delta.clear();
        }
    }
}
