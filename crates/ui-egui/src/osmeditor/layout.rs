//! Which panels the workspace shows and where. It outlives the working copy and is kept as one
//! preference, so it never travels with a project, a session or an upload.
use super::*;
use serde_json::json;

/// The preference the arrangement is kept under.
pub(crate) const PREF: &str = "osm_layout";
/// What this version writes. A preference it can't read in full is left alone.
const VERSION: u64 = 1;
/// How many named layouts are kept.
const MAX_SAVED: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Which {
    Object,
    Tags,
    Relation,
    Route,
    Transit,
    Validation,
    Changes,
    Background,
    Photos,
    Styles,
}

impl Which {
    pub const ALL: [Self; 10] = [
        Self::Object,
        Self::Tags,
        Self::Relation,
        Self::Route,
        Self::Transit,
        Self::Validation,
        Self::Changes,
        Self::Background,
        Self::Photos,
        Self::Styles,
    ];

    /// The name saved in the preference: never changed.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Object => "object",
            Self::Tags => "tags",
            Self::Relation => "relation",
            Self::Route => "route",
            Self::Transit => "transit",
            Self::Validation => "validation",
            Self::Changes => "changes",
            Self::Background => "background",
            Self::Photos => "photos",
            Self::Styles => "styles",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|w| w.key() == key)
    }

    pub const fn icon(self) -> &'static str {
        match self {
            Self::Object => "table",
            Self::Tags => "label_properties",
            Self::Relation => "link",
            Self::Route => "ways_at_stops",
            Self::Transit => "directions",
            Self::Validation => "message_log",
            Self::Changes => "history",
            Self::Background => "basemap",
            Self::Photos => "picture",
            Self::Styles => "symbology",
        }
    }

    /// The name on its button.
    pub fn title(self) -> &'static str {
        match self {
            Self::Object => tl!("Object inspector"),
            Self::Tags => tl!("Tags and presets"),
            Self::Relation => tl!("Relation members"),
            Self::Route => tl!("Route editor"),
            Self::Transit => tl!("Public transport"),
            Self::Validation => tl!("Validation"),
            Self::Changes => tl!("Working copy changes"),
            Self::Background => tl!("Background and offsets"),
            Self::Photos => tl!("Street imagery"),
            Self::Styles => tl!("MapCSS styles"),
        }
    }

    /// The heading of the open panel.
    pub fn heading(self) -> &'static str {
        match self {
            Self::Object => tl!("OSM object"),
            Self::Background => tl!("OSM imagery"),
            Self::Tags => tl!("Tags"),
            Self::Relation => tl!("Relations"),
            other => other.title(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Place {
    #[default]
    Dock,
    /// Beside each other below the map, for wide lists.
    Below,
    /// A window over the map.
    Float,
}

impl Place {
    const ALL: [(Self, &'static str); 3] = [(Self::Dock, "dock"), (Self::Below, "below"), (Self::Float, "float")];
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Item {
    pub which: Which,
    pub place: Place,
    pub open: bool,
    /// Only the heading is shown.
    pub folded: bool,
    /// The height the mapper dragged it to; unset, the panels share the dock.
    pub height: Option<f32>,
}

/// Every panel once, in dock order.
type Items = Vec<Item>;

fn standard() -> Items {
    let open = |w| matches!(w, Which::Object | Which::Tags | Which::Relation);
    // Two columns and the selection need the width.
    let place = |w| if w == Which::Route { Place::Float } else { Place::Dock };
    Which::ALL.into_iter().map(|which| Item { which, place: place(which), open: open(which), folded: false, height: None }).collect()
}

pub(super) struct Layout {
    pub items: Items,
    pub saved: Vec<(String, Items)>,
    /// The name typed for the next saved layout.
    pub name: String,
    /// The open panels were taken over by the copy now in the workspace.
    pub applied: bool,
    /// The preference is a newer version's: used as far as it goes, and never written over.
    pub foreign: bool,
    kept: String,
}

impl Default for Layout {
    fn default() -> Self {
        let mut layout =
            Self { items: standard(), saved: Vec::new(), name: String::new(), applied: false, foreign: false, kept: String::new() };
        layout.kept = layout.text();
        layout
    }
}

fn write(items: &Items) -> Value {
    let place = |p: Place| Place::ALL.iter().find(|(q, _)| *q == p).map_or("dock", |(_, name)| name);
    items
        .iter()
        .map(|i| json!({"id": i.which.key(), "place": place(i.place), "open": i.open, "folded": i.folded, "height": i.height}))
        .collect()
}

/// The panels of a saved list, with those it lacks after them. `exact` turns false on anything
/// this version doesn't know.
fn read(value: &Value, exact: &mut bool) -> Items {
    let mut items = Items::new();
    let rows = value.as_array().map(Vec::as_slice).unwrap_or_default();
    *exact &= value.is_array() && rows.len() <= 64;
    for row in rows.iter().take(64) {
        let which = row["id"].as_str().and_then(Which::from_key);
        let place = row["place"].as_str().and_then(|name| Place::ALL.iter().find(|(_, n)| *n == name));
        *exact &= which.is_some() && place.is_some();
        let Some(which) = which.filter(|w| !items.iter().any(|i| i.which == *w)) else { continue };
        items.push(Item {
            which,
            place: place.map(|(p, _)| *p).unwrap_or_default(),
            open: row["open"].as_bool().unwrap_or_default(),
            folded: row["folded"].as_bool().unwrap_or_default(),
            height: row["height"].as_f64().map(|h| (h as f32).clamp(MIN_HEIGHT, MAX_HEIGHT)),
        });
    }
    for item in standard() {
        if !items.iter().any(|i| i.which == item.which) {
            items.push(Item { open: items.is_empty() && item.open, ..item });
        }
    }
    items
}

pub(super) const MIN_HEIGHT: f32 = 80.;
pub(super) const MAX_HEIGHT: f32 = 2000.;

impl Layout {
    fn text(&self) -> String {
        let saved: Vec<Value> = self.saved.iter().map(|(name, items)| json!({"name": name, "panels": write(items)})).collect();
        json!({"version": VERSION, "panels": write(&self.items), "saved": saved}).to_string()
    }

    pub fn load(&mut self, text: &str) {
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            // Not ours to throw away: the default arrangement, until the mapper resets it.
            self.foreign = true;
            return;
        };
        let mut exact = value["version"].as_u64() == Some(VERSION);
        self.items = read(&value["panels"], &mut exact);
        let saved = value["saved"].as_array().map(Vec::as_slice).unwrap_or_default();
        exact &= saved.len() <= MAX_SAVED;
        self.saved =
            saved.iter().take(MAX_SAVED).filter_map(|s| Some((s["name"].as_str()?.to_owned(), read(&s["panels"], &mut exact)))).collect();
        exact &= self.saved.len() == saved.len();
        self.foreign = !exact;
        self.kept = self.text();
    }

    /// The preference to write, when the arrangement changed since it was last read or written.
    pub fn changed(&mut self) -> Option<String> {
        if self.foreign {
            return None;
        }
        let text = self.text();
        (text != self.kept).then(|| {
            self.kept.clone_from(&text);
            text
        })
    }

    pub fn item(&mut self, which: Which) -> Option<&mut Item> {
        self.items.iter_mut().find(|i| i.which == which)
    }

    /// Puts `which` before the panel now at `to`, counting it as still in its place.
    pub fn reorder(&mut self, which: Which, to: usize) {
        if let Some(from) = self.items.iter().position(|i| i.which == which) {
            let item = self.items.remove(from);
            let to = if from < to { to - 1 } else { to };
            self.items.insert(to.min(self.items.len()), item);
        }
    }

    /// Moves a panel past the next open one in the same place.
    pub fn step(&mut self, which: Which, up: bool) {
        let Some(from) = self.items.iter().position(|i| i.which == which) else { return };
        let near = |i: &usize| self.items.get(*i).is_some_and(|o| o.open && o.place == self.items[from].place);
        let to = if up { (0..from).rev().find(near) } else { (from + 1..self.items.len()).find(near).map(|i| i + 1) };
        if let Some(to) = to {
            self.reorder(which, to);
        }
    }

    pub fn save_as(&mut self, name: &str) -> Result<(), &'static str> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Enter a name for the layout.");
        }
        let name: String = name.chars().take(60).collect();
        if let Some(own) = self.saved.iter_mut().find(|(n, _)| *n == name) {
            own.1.clone_from(&self.items);
        } else if self.saved.len() < MAX_SAVED {
            self.saved.push((name, self.items.clone()));
        } else {
            return Err("Delete a saved layout first.");
        }
        Ok(())
    }

    /// The arrangement a new installation starts with. The saved layouts stay.
    pub fn reset(&mut self) {
        self.items = standard();
        // Asked for by the mapper, so a preference this version couldn't read may go.
        // A preference this version couldn't read may match these once read, and is still replaced.
        if std::mem::take(&mut self.foreign) {
            self.kept.clear();
        }
        self.applied = false;
    }
}

impl Panel {
    pub(super) fn is_open(&self, which: Which) -> bool {
        match which {
            Which::Object => !self.inspector_hidden,
            Which::Changes => self.changes_open,
            Which::Background => self.imagery.picker.expand,
            Which::Photos => self.imagery.street.open,
            Which::Styles => self.styles.open,
            Which::Tags | Which::Relation | Which::Route | Which::Transit | Which::Validation => {
                self.layout.items.iter().any(|i| i.which == which && i.open)
            }
        }
    }

    pub(super) fn set_open(&mut self, which: Which, open: bool) {
        match which {
            Which::Object => self.inspector_hidden = !open,
            Which::Changes => self.changes_open = open,
            Which::Background => self.imagery.picker.expand = open,
            Which::Photos => self.imagery.street.open = open,
            Which::Styles => self.styles.open = open,
            Which::Tags | Which::Relation | Which::Route | Which::Transit | Which::Validation => {}
        }
        if let Some(item) = self.layout.item(which) {
            item.open = open;
            // Asked for by name, a panel shows its contents.
            item.folded &= !open;
        }
    }

    /// Follows the panels other parts of the editor opened or closed. When a copy comes into the
    /// workspace, the kept arrangement is opened, beside what was asked for before it was drawn.
    pub(super) fn follow_layout(&mut self) {
        let first = !std::mem::replace(&mut self.layout.applied, true);
        for which in Which::ALL {
            let kept = self.layout.items.iter().any(|i| i.which == which && i.open);
            let now = self.is_open(which);
            let open = match which {
                Which::Object if first => now && kept,
                // It is for one route, which a new copy doesn't have.
                Which::Route if first => self.route_editor.route.is_some(),
                _ if first => now || kept,
                _ => now,
            };
            if open != kept || open != now {
                self.set_open(which, open);
            }
        }
    }

    /// Shows a saved arrangement, or the standard one.
    pub(super) fn arrange(&mut self, name: Option<&str>) {
        match name {
            None => self.layout.reset(),
            Some(name) => {
                let Some((_, items)) = self.layout.saved.iter().find(|(n, _)| n == name) else { return };
                self.layout.items = items.clone();
            }
        }
        for item in self.layout.items.clone() {
            self.set_open(item.which, item.open);
            if let Some(own) = self.layout.item(item.which) {
                own.folded = item.folded;
            }
        }
    }

    /// Shows only the panels with these keys, for the test that reaches each control.
    #[cfg(test)]
    pub(crate) fn show_only(&mut self, keys: &[&str]) {
        for which in Which::ALL {
            self.set_open(which, keys.contains(&which.key()));
        }
        self.bar.editing = keys.contains(&"toolbar");
    }

    #[cfg(test)]
    pub(crate) fn shows_only(&self, keys: &[&str]) -> bool {
        self.bar.editing == keys.contains(&"toolbar") && Which::ALL.into_iter().all(|w| self.is_open(w) == keys.contains(&w.key()))
    }

    pub(crate) fn load_workspace(&mut self, load: impl Fn(&str) -> Option<String>) {
        if let Some(text) = load(PREF) {
            self.layout.load(&text);
        }
        if let Some(text) = load(bar::PREF) {
            self.bar.load(&text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(l: &Layout) -> Vec<Which> {
        l.items.iter().map(|i| i.which).collect()
    }

    #[test]
    fn an_arrangement_survives_the_preference() -> Result<(), String> {
        let mut a = Layout::default();
        assert!(a.changed().is_none(), "nothing to save at first");
        a.reorder(Which::Transit, 0);
        let item = a.item(Which::Transit).ok_or("no panel")?;
        (item.open, item.place, item.height) = (true, Place::Below, Some(240.));
        a.save_as(" PT ")?;
        a.step(Which::Object, false);
        let text = a.changed().ok_or("nothing to save")?;
        assert!(a.changed().is_none());
        let mut b = Layout::default();
        b.load(&text);
        assert!(!b.foreign && b.changed().is_none());
        assert_eq!((b.items, b.saved.len(), b.saved[0].0.as_str()), (a.items.clone(), 1, "PT"));
        assert!(a.saved[0].1[0].which == Which::Transit && a.save_as("  ").is_err());
        Ok(())
    }

    #[test]
    fn a_newer_or_broken_preference_is_never_written_over() {
        for text in [
            r#"{"version":2,"panels":[]}"#,
            r#"{"version":1,"panels":[{"id":"hologram","place":"dock","open":true}],"saved":[]}"#,
            r#"{"version":1,"panels":[{"id":"tags","place":"orbit","open":true}],"saved":[]}"#,
            "not json",
        ] {
            let mut l = Layout::default();
            l.load(text);
            l.reorder(Which::Styles, 0);
            assert!(l.foreign && l.changed().is_none(), "{text}");
            assert_eq!(l.items.len(), Which::ALL.len(), "every panel once: {text}");
            l.reset();
            assert!(l.changed().is_some() && l.changed().is_none(), "resetting takes the preference over, once: {text}");
        }
    }

    #[test]
    fn panels_step_past_open_neighbours_and_drop_where_dragged() {
        use Which::*;
        let mut l = Layout::default();
        l.reorder(Object, 2);
        assert_eq!(order(&l)[..3], [Tags, Object, Relation]);
        l.reorder(Relation, 0);
        assert_eq!(order(&l)[..3], [Relation, Tags, Object]);
        // Object is the last open panel: nothing below it to pass.
        l.step(Object, false);
        assert_eq!(order(&l)[..3], [Relation, Tags, Object]);
        l.step(Object, true);
        assert_eq!(order(&l)[..3], [Relation, Object, Tags]);
    }

    #[test]
    fn a_new_copy_opens_the_kept_panels() {
        let mut p = Panel::default();
        p.follow_layout();
        p.set_open(Which::Styles, true);
        p.set_open(Which::Tags, false);
        let mut next = p.fresh();
        assert!(!next.styles.open, "no window over the map without a copy");
        next.changes_open = true;
        next.follow_layout();
        assert!(next.styles.open && next.changes_open && !next.is_open(Which::Tags));
        next.arrange(None);
        assert!(!next.styles.open && next.is_open(Which::Tags) && next.is_open(Which::Object));
    }
}
