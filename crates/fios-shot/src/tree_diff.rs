//! What changed in the accessibility tree since the previous shot, so an
//! agent can receive a few lines instead of the whole tree again.
//!
//! The diff works on the elements [`crate::shot_tree::compact`] prints:
//! untitled Other/Group containers are skipped (their children move up), so
//! a wrapper view appearing or disappearing does not shift every element
//! below it.
//!
//! Elements have no stable identity in XCTest snapshots, so each one gets a
//! path of segments from the root: its type plus its identifier, else its
//! label, else its title, else its placeholder, and `#n` when several
//! siblings share that segment. Two elements with the same path are the
//! same element; when anything else about them differs, it is `changed`.
//! An element whose identity is its label (static text) therefore shows as
//! removed and added when the text changes, which is what it is to a
//! reader. Frames are compared as the tree prints them (whole points), so
//! sub-point jitter is not a change.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Serialize;

use crate::shot_tree::{self, AXNode};

/// An element only in one of the two trees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiffEntry {
    /// Segments from the root, joined by ` > `.
    pub path: String,
    /// The element as the tree prints it.
    pub line: String,
}

/// An element in both trees whose properties differ.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangedEntry {
    pub path: String,
    pub before: String,
    pub after: String,
    /// Which properties differ: label, title, id, value, placeholder,
    /// enabled, selected, focused, frame.
    pub fields: Vec<String>,
}

/// Elements added, removed and changed between two trees.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TreeDiff {
    /// In the new tree only, in its order.
    pub added: Vec<DiffEntry>,
    /// In the old tree only, in its order.
    pub removed: Vec<DiffEntry>,
    /// In both, with different properties, in the new tree's order.
    pub changed: Vec<ChangedEntry>,
    /// In both and the same.
    pub unchanged: usize,
}

impl TreeDiff {
    /// True when the two trees print the same.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }
}

struct Flat<'a> {
    path: String,
    node: &'a AXNode,
}

fn segment(n: &AXNode) -> String {
    if let Some(id) = &n.id {
        format!("{} id={id}", n.node_type)
    } else if let Some(l) = &n.label {
        format!("{} {}", n.node_type, shot_tree::quote(l))
    } else if let Some(t) = &n.title {
        format!("{} title={}", n.node_type, shot_tree::quote(t))
    } else if let Some(p) = &n.placeholder {
        format!("{} placeholder={}", n.node_type, shot_tree::quote(p))
    } else {
        n.node_type.clone()
    }
}

/// The printed elements in preorder, with their paths.
fn flatten(root: &AXNode) -> Vec<Flat<'_>> {
    let mut out = Vec::new();
    // `seen` counts segments among the printed children of one printed parent.
    fn walk<'a>(
        node: &'a AXNode,
        is_root: bool,
        parent: &str,
        seen: &mut BTreeMap<String, usize>,
        out: &mut Vec<Flat<'a>>,
    ) {
        let printed = is_root || !node.is_bare_container();
        if printed {
            let seg = segment(node);
            let n = seen.entry(seg.clone()).or_insert(0);
            *n += 1;
            let seg = if *n > 1 { format!("{seg} #{n}") } else { seg };
            let path = if parent.is_empty() { seg } else { format!("{parent} > {seg}") };
            out.push(Flat { path: path.clone(), node });
            let mut own = BTreeMap::new();
            for child in node.children() {
                walk(child, false, &path, &mut own, out);
            }
        } else {
            for child in node.children() {
                walk(child, false, parent, seen, out);
            }
        }
    }
    walk(root, true, "", &mut BTreeMap::new(), &mut out);
    out
}

fn changed_fields(a: &AXNode, b: &AXNode) -> Vec<String> {
    let mut f = Vec::new();
    let mut check = |name: &str, same: bool| {
        if !same {
            f.push(name.to_string());
        }
    };
    check("type", a.node_type == b.node_type);
    check("label", a.label == b.label);
    check("title", a.title == b.title);
    check("id", a.id == b.id);
    check("value", a.value == b.value);
    check("placeholder", a.placeholder == b.placeholder);
    check("enabled", a.enabled.unwrap_or(true) == b.enabled.unwrap_or(true));
    check("selected", a.selected.unwrap_or(false) == b.selected.unwrap_or(false));
    check("focused", a.focused.unwrap_or(false) == b.focused.unwrap_or(false));
    check("frame", shot_tree::frame_text(&a.frame) == shot_tree::frame_text(&b.frame));
    f
}

/// What changed from `old` to `new`.
pub fn diff(old: &AXNode, new: &AXNode) -> TreeDiff {
    let before = flatten(old);
    let after = flatten(new);
    let old_by_path: BTreeMap<&str, &AXNode> = before.iter().map(|f| (f.path.as_str(), f.node)).collect();
    let new_by_path: BTreeMap<&str, &AXNode> = after.iter().map(|f| (f.path.as_str(), f.node)).collect();

    let mut out = TreeDiff::default();
    for f in &after {
        match old_by_path.get(f.path.as_str()) {
            None => out.added.push(DiffEntry { path: f.path.clone(), line: shot_tree::line(f.node) }),
            Some(prev) => {
                let fields = changed_fields(prev, f.node);
                if fields.is_empty() {
                    out.unchanged += 1;
                } else {
                    out.changed.push(ChangedEntry {
                        path: f.path.clone(),
                        before: shot_tree::line(prev),
                        after: shot_tree::line(f.node),
                        fields,
                    });
                }
            }
        }
    }
    for f in &before {
        if !new_by_path.contains_key(f.path.as_str()) {
            out.removed.push(DiffEntry { path: f.path.clone(), line: shot_tree::line(f.node) });
        }
    }
    out
}

/// `$TMPDIR/fast-ios-shot-trees/<udid>/<bundleId>.json`: the last tree
/// read for this app on this simulator. Kept apart from the session folder,
/// which a new session empties.
pub fn last_tree_path(udid: &str, bundle_id: &str) -> PathBuf {
    let safe: String = bundle_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' })
        .collect();
    crate::dirs::temp_dir().join("fast-ios-shot-trees").join(udid).join(format!("{safe}.json"))
}

/// The tree the previous shot read for this app on this simulator.
pub fn load_previous(udid: &str, bundle_id: &str) -> Option<AXNode> {
    fios_host::fsx::read_json(&last_tree_path(udid, bundle_id))
}

/// Stores `root` as the latest tree (atomically: parallel shots never read
/// half a file).
pub fn remember(udid: &str, bundle_id: &str, root: &AXNode) -> Result<(), fios_core::FiosError> {
    let text = fios_core::json::to_string(root)?;
    fios_host::fsx::write_atomic(&last_tree_path(udid, bundle_id), text.as_bytes())
}

/// The diff from the previous shot's tree of this app on this simulator
/// (None on the first shot), and stores `root` for the next one. A failure
/// to store is logged, not returned: the diff is a convenience.
pub fn diff_with_previous(udid: &str, bundle_id: &str, root: &AXNode) -> Option<TreeDiff> {
    let previous = load_previous(udid, bundle_id);
    if let Err(e) = remember(udid, bundle_id, root) {
        tracing::debug!("cannot store the tree for the next diff: {e}");
    }
    previous.map(|p| diff(&p, root))
}

/// The diff as text, one element per line: `- old element`, `+ new
/// element`, `~ element now (was …)`. Empty when nothing changed.
pub fn render(d: &TreeDiff) -> String {
    let mut lines = Vec::new();
    for r in &d.removed {
        lines.push(format!("- {}", r.line));
    }
    for a in &d.added {
        lines.push(format!("+ {}", a.line));
    }
    for c in &d.changed {
        lines.push(format!("~ {} (was {})", c.after, c.before));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn node(t: &str, label: Option<&str>, id: Option<&str>, frame: [f64; 4]) -> AXNode {
        AXNode { label: label.map(Into::into), id: id.map(Into::into), ..AXNode::new(t, frame) }
    }

    fn with_children(mut n: AXNode, children: Vec<AXNode>) -> AXNode {
        n.children = Some(children);
        n
    }

    fn screen(children: Vec<AXNode>) -> AXNode {
        let window = with_children(
            node("Window", None, None, [0.0, 0.0, 402.0, 874.0]),
            vec![with_children(node("Other", None, None, [0.0, 0.0, 402.0, 874.0]), children)],
        );
        with_children(node("Application", Some("Sample"), None, [0.0, 0.0, 402.0, 874.0]), vec![window])
    }

    #[test]
    fn identical_trees_have_an_empty_diff() {
        let a = screen(vec![node("Button", Some("Save"), Some("save"), [16.0, 200.0, 80.0, 44.0])]);
        let d = diff(&a, &a.clone());
        assert!(d.is_empty());
        assert_eq!(d.unchanged, 3);
        assert_eq!(render(&d), "");
    }

    #[test]
    fn added_removed_and_changed() {
        let mut field = node("TextField", None, Some("name"), [16.0, 300.0, 370.0, 44.0]);
        field.value = Some("Ann".into());
        let old = screen(vec![
            node("StaticText", Some("Loading"), None, [16.0, 100.0, 200.0, 20.0]),
            node("Button", Some("Save"), Some("save"), [16.0, 200.0, 80.0, 44.0]),
            field.clone(),
        ]);
        let mut field2 = field.clone();
        field2.value = Some("Bob".into());
        field2.focused = Some(true);
        let mut save2 = node("Button", Some("Save"), Some("save"), [16.2, 200.4, 80.0, 44.0]);
        save2.enabled = Some(false);
        let new = screen(vec![node("StaticText", Some("Welcome"), None, [16.0, 100.0, 200.0, 20.0]), save2, field2]);

        let d = diff(&old, &new);
        assert_eq!(
            d.removed,
            vec![DiffEntry {
                path: "Application \"Sample\" > Window > StaticText \"Loading\"".into(),
                line: "StaticText \"Loading\" [16,100,200,20]".into()
            }]
        );
        assert_eq!(d.added.len(), 1);
        assert_eq!(d.added[0].line, "StaticText \"Welcome\" [16,100,200,20]");
        assert_eq!(d.changed.len(), 2);
        assert_eq!(d.changed[0].path, "Application \"Sample\" > Window > Button id=save");
        assert_eq!(d.changed[0].fields, vec!["enabled"], "sub-point frame jitter is not a change");
        assert_eq!(d.changed[1].fields, vec!["value", "focused"]);
        assert_eq!(d.unchanged, 2);
        assert_eq!(
            render(&d),
            [
                "- StaticText \"Loading\" [16,100,200,20]",
                "+ StaticText \"Welcome\" [16,100,200,20]",
                "~ Button \"Save\" id=save disabled [16,200,80,44] (was Button \"Save\" id=save [16,200,80,44])",
                "~ TextField id=name value=\"Bob\" focused [16,300,370,44] (was TextField id=name value=\"Ann\" [16,300,370,44])",
            ]
            .join("\n")
        );
    }

    #[test]
    fn repeated_siblings_are_numbered_and_a_new_wrapper_shifts_nothing() {
        let cell = |l: &str, y: f64| node("Cell", None, None, [0.0, y, 402.0, 44.0]).tap_child(l);
        let old = screen(vec![cell("One", 0.0), cell("Two", 44.0)]);
        // The same cells inside an extra untitled Group, plus a third one.
        let wrapped = with_children(
            node("Group", None, None, [0.0, 0.0, 402.0, 200.0]),
            vec![cell("One", 0.0), cell("Two", 44.0), cell("Three", 88.0)],
        );
        let new = screen(vec![wrapped]);
        let d = diff(&old, &new);
        assert!(d.removed.is_empty(), "{:?}", d.removed);
        assert!(d.changed.is_empty(), "{:?}", d.changed);
        assert_eq!(d.added.len(), 2);
        assert_eq!(d.added[0].path, "Application \"Sample\" > Window > Cell #3");
        assert_eq!(d.added[1].path, "Application \"Sample\" > Window > Cell #3 > StaticText \"Three\"");
    }

    #[tokio::test]
    async fn diff_with_previous_remembers_the_last_tree_per_app() {
        let root = tempfile::tempdir().unwrap();
        let dirs = crate::dirs::Dirs { cache: root.path().join("c"), temp: root.path().to_path_buf() };
        crate::dirs::with_dirs(dirs, async {
            let a = screen(vec![node("Button", Some("Save"), Some("save"), [16.0, 200.0, 80.0, 44.0])]);
            let b = screen(vec![node("Button", Some("Saved"), Some("save"), [16.0, 200.0, 80.0, 44.0])]);
            assert_eq!(diff_with_previous("U1", "com.example.app", &a), None, "nothing to compare on the first shot");
            let d = diff_with_previous("U1", "com.example.app", &b).unwrap();
            assert_eq!(d.changed.len(), 1);
            assert_eq!(d.changed[0].fields, vec!["label"]);
            assert_eq!(diff_with_previous("U1", "other/app", &b), None, "per app");
            assert_eq!(diff_with_previous("U2", "com.example.app", &b), None, "per simulator");
            assert!(diff_with_previous("U1", "com.example.app", &b).unwrap().is_empty());
            assert!(last_tree_path("U1", "other/app").ends_with("fast-ios-shot-trees/U1/other_app.json"));
        })
        .await;
    }

    #[test]
    fn diff_serializes_in_camel_case() {
        let d = TreeDiff::default();
        assert_eq!(fios_core::json::to_string(&d).unwrap(), r#"{"added":[],"changed":[],"removed":[],"unchanged":0}"#);
    }

    trait TapChild {
        fn tap_child(self, label: &str) -> AXNode;
    }
    impl TapChild for AXNode {
        fn tap_child(self, label: &str) -> AXNode {
            let f = [self.frame[0], self.frame[1], 100.0, 20.0];
            with_children(self, vec![node("StaticText", Some(label), None, f)])
        }
    }
}
