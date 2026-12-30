//! The accessibility tree the XCTest runner writes, and its one-line-per-
//! element text form.

use serde::{Deserialize, Serialize};

/// One accessibility element, as the XCTest runner writes it
/// (`XCUIElementSnapshot`, public XCTest API).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AXNode {
    #[serde(rename = "type")]
    pub node_type: String,
    /// `[x, y, width, height]` in points.
    pub frame: Vec<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<AXNode>>,
}

impl AXNode {
    /// A node of `node_type` with `frame` and nothing else.
    pub fn new(node_type: impl Into<String>, frame: [f64; 4]) -> Self {
        Self {
            node_type: node_type.into(),
            frame: frame.to_vec(),
            label: None,
            id: None,
            title: None,
            value: None,
            placeholder: None,
            enabled: None,
            selected: None,
            focused: None,
            children: None,
        }
    }

    /// True when the element says nothing on its own: an untitled container.
    pub fn is_bare_container(&self) -> bool {
        (self.node_type == "Other" || self.node_type == "Group")
            && self.label.is_none()
            && self.id.is_none()
            && self.title.is_none()
            && self.value.is_none()
            && self.placeholder.is_none()
    }

    /// This element and all its descendants.
    pub fn count(&self) -> usize {
        1 + self.children().iter().map(AXNode::count).sum::<usize>()
    }

    pub fn children(&self) -> &[AXNode] {
        self.children.as_deref().unwrap_or(&[])
    }

    /// Width and height in points, when the frame has four numbers.
    pub fn size(&self) -> Option<(f64, f64)> {
        if self.frame.len() == 4 { Some((self.frame[2], self.frame[3])) } else { None }
    }
}

/// What the runner writes to its output file.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AXRunnerOutput {
    pub root: AXNode,
    #[serde(default)]
    pub app_state: Option<i64>,
    #[serde(default)]
    pub wait_text_found: Option<bool>,
    #[serde(default)]
    pub wait_seconds: Option<f64>,
    #[serde(default)]
    pub open_prompt_accepted: Option<bool>,
    #[serde(default)]
    pub steps: Vec<RunnerStep>,
}

/// How a tap, swipe or hold went, as the runner writes it: one per step.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunnerStep {
    pub done: bool,
    /// "app", or "system" for a button of a system alert.
    pub place: Option<String>,
    /// Why it was not done, or why a hold has no picture.
    pub note: Option<String>,
    /// The picture of a hold.
    pub screenshot: Option<String>,
}

/// One `--tap`: what was asked for and how it went.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Tap {
    /// The label or identifier asked for.
    pub target: String,
    pub tapped: bool,
    /// "app", or "system" for a button of a system alert. None when not tapped.
    #[serde(default)]
    pub place: Option<String>,
    /// Why it was not tapped.
    #[serde(default)]
    pub note: Option<String>,
}

/// One line per element: `Type "label" id=… value="…" [x,y,w,h]`, indented
/// by depth. Untitled Other/Group containers are dropped and their children
/// moved up a level, so a SwiftUI view does not print as ten nested Others.
pub fn compact(root: &AXNode) -> String {
    let mut lines = Vec::new();
    fn walk(node: &AXNode, depth: usize, lines: &mut Vec<String>) {
        let printed = !node.is_bare_container() || depth == 0;
        if printed {
            lines.push(format!("{}{}", "  ".repeat(depth), line(node)));
        }
        for child in node.children() {
            walk(child, if printed { depth + 1 } else { depth }, lines);
        }
    }
    walk(root, 0, &mut lines);
    lines.join("\n")
}

/// `Type "label" title="…" id=… value="…" placeholder="…" disabled selected focused [x,y,w,h]`
pub fn line(n: &AXNode) -> String {
    let mut parts = vec![n.node_type.clone()];
    if let Some(l) = &n.label {
        parts.push(quote(l));
    }
    if let Some(t) = &n.title
        && Some(t) != n.label.as_ref()
    {
        parts.push(format!("title={}", quote(t)));
    }
    if let Some(i) = &n.id
        && Some(i) != n.label.as_ref()
    {
        parts.push(format!("id={i}"));
    }
    if let Some(v) = &n.value {
        parts.push(format!("value={}", quote(v)));
    }
    if let Some(p) = &n.placeholder {
        parts.push(format!("placeholder={}", quote(p)));
    }
    if n.enabled == Some(false) {
        parts.push("disabled".into());
    }
    if n.selected == Some(true) {
        parts.push("selected".into());
    }
    if n.focused == Some(true) {
        parts.push("focused".into());
    }
    parts.push(format!("[{}]", frame_text(&n.frame)));
    parts.join(" ")
}

/// `12,40,350,44`: each number rounded half away from zero, like Swift's
/// `Int(x.rounded())`.
pub fn frame_text(frame: &[f64]) -> String {
    frame.iter().map(|x| (x.round() as i64).to_string()).collect::<Vec<_>>().join(",")
}

/// `"a \"b\"\n"` with backslashes, quotes and newlines escaped.
pub fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn sample() -> AXNode {
        serde_json::from_str(
            r#"{
              "type": "Application", "label": "Sample", "frame": [0, 0, 402, 874],
              "children": [{
                "type": "Window", "frame": [0, 0, 402, 874],
                "children": [{
                  "type": "Other", "frame": [0, 0, 402, 874],
                  "children": [
                    {"type": "StaticText", "label": "Hello \"you\"\nthere", "frame": [16.4, 100.5, 200, 20.49]},
                    {"type": "Button", "label": "Save", "id": "save", "frame": [16, 200, 80, 44], "enabled": false},
                    {"type": "Button", "label": "Go", "id": "Go", "frame": [100, 200, 80, 44], "selected": true},
                    {"type": "TextField", "id": "name", "value": "Ann", "placeholder": "Name", "focused": true,
                     "frame": [16, 300, 370, 44]},
                    {"type": "Other", "title": "Card", "label": "Card", "frame": [0, 400, 402, 100]},
                    {"type": "Group", "frame": [0, 500, 402, 100],
                     "children": [{"type": "Image", "title": "Logo", "frame": [-0.5, 500, 40, 40]}]}
                  ]
                }]
              }]
            }"#,
        )
        .unwrap()
    }

    #[test]
    fn compact_drops_bare_containers_and_formats_lines() {
        let expected = [
            r#"Application "Sample" [0,0,402,874]"#,
            r#"  Window [0,0,402,874]"#,
            r#"    StaticText "Hello \"you\"\nthere" [16,101,200,20]"#,
            r#"    Button "Save" id=save disabled [16,200,80,44]"#,
            r#"    Button "Go" selected [100,200,80,44]"#,
            r#"    TextField id=name value="Ann" placeholder="Name" focused [16,300,370,44]"#,
            r#"    Other "Card" [0,400,402,100]"#,
            r#"    Image title="Logo" [-1,500,40,40]"#,
        ]
        .join("\n");
        assert_eq!(compact(&sample()), expected);
    }

    #[test]
    fn a_bare_root_is_still_printed() {
        let root = AXNode::new("Other", [0.0, 0.0, 10.0, 10.0]);
        assert_eq!(compact(&root), "Other [0,0,10,10]");
    }

    #[test]
    fn count_and_width() {
        let root = sample();
        assert_eq!(root.count(), 10);
        assert_eq!(root.size().map(|s| s.0), Some(402.0));
        assert_eq!(AXNode { frame: vec![1.0], ..AXNode::new("X", [0.0; 4]) }.size(), None);
    }

    #[test]
    fn runner_output_decodes_and_round_trips() {
        let out: AXRunnerOutput = serde_json::from_str(
            r#"{"appState":4,"openPromptAccepted":true,"root":{"frame":[0,0,1,1],"type":"Application"},"waitSeconds":0.25,"waitTextFound":false}"#,
        )
        .unwrap();
        assert_eq!(out.app_state, Some(4));
        assert_eq!(out.wait_text_found, Some(false));
        assert_eq!(out.open_prompt_accepted, Some(true));
        let minimal: AXRunnerOutput = serde_json::from_str(r#"{"root":{"frame":[],"type":"Other"}}"#).unwrap();
        assert_eq!(minimal.wait_text_found, None);
        assert_eq!(fios_core::json::to_string(&out.root).unwrap(), r#"{"frame":[0,0,1,1],"type":"Application"}"#);
    }
}
