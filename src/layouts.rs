//! Benannte Layouts (#462, Entscheidung 8): der Flächenbaum eines Fensters mit einem Namen, um ihn später wieder herzustellen.
//!
//! * Ein Layout gehört zu einem Projekt und merkt sich nur Sitzungs-Kennungen und Teilungen – keine Inhalte, Ordner oder
//!   Befehle. Anwenden ordnet **vorhandene** Sitzungen um; was es nicht mehr gibt oder in einem anderen Fenster steht,
//!   bleibt weg. Es startet, schließt und verschiebt nichts zwischen Fenstern.
//! * Gespeichert in `layouts.json` im Datenordner (öffentliches Datenformat, ab 3.18.0).
//! * Agenten: `list_layouts` (Lesen), `save_layout`/`apply_layout` (Steuern). Ein Agent überschreibt nur Layouts, die er
//!   selbst gespeichert hat, nie die des Nutzers oder anderer Agenten; löschen kann nur der Nutzer.

use crate::layout::Node;
use crate::mcp::{Group, McpLevel, ToolDef};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;

pub const LIST: &str = "list_layouts";
pub const SAVE: &str = "save_layout";
pub const APPLY: &str = "apply_layout";
/// Höchstens so viele Layouts insgesamt und je Agent.
pub const MAX: usize = 200;
pub const MAX_PER_AGENT: usize = 20;
/// Längster Name in Zeichen.
pub const MAX_NAME: usize = 60;
const FILE: &str = "layouts.json";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NamedLayout {
    pub id: u64,
    pub name: String,
    /// Projekt des Terminal Hubs.
    pub project: u64,
    /// Flächenbaum; ein unlesbarer lädt als `None` und lässt sich nicht anwenden.
    #[serde(deserialize_with = "crate::layout::lenient")]
    pub layout: Option<Node>,
    pub focused: u64,
    /// Schlüssel des Agenten, der es gespeichert hat (`session:<id>` oder `bridge:<Schlüssel>`); leer = der Nutzer.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub agent: String,
    /// Sekunden seit 1970.
    pub saved_at: i64,
}

impl NamedLayout {
    pub fn by_agent(&self) -> bool {
        !self.agent.is_empty()
    }

    pub fn sessions(&self) -> Vec<u64> {
        self.layout.as_ref().map(Node::leaf_ids).unwrap_or_default()
    }
}

pub fn load(dir: &Path) -> Vec<NamedLayout> {
    crate::state::load_json::<Vec<NamedLayout>>(&dir.join(FILE)).unwrap_or_default()
}

pub fn save(dir: &Path, list: &[NamedLayout]) {
    crate::state::save_json(&dir.join(FILE), &list.to_vec());
}

/// Name bereinigen: eine Zeile, begrenzt; leer = `None`.
pub fn clean_name(s: &str) -> Option<String> {
    let one: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let n: String = one.trim().chars().take(MAX_NAME).collect();
    let n = n.trim().to_string();
    (!n.is_empty()).then_some(n)
}

fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Warum ein Agent nicht speichern darf.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Der Name gehört dem Nutzer oder einem anderen Agenten.
    NotYours,
    Full,
}

/// Unter `name` speichern. Gleicher Name im selben Projekt überschreibt: der Nutzer immer, ein Agent (`agent` nicht leer)
/// nur sein eigenes. Liefert die Kennung und ob ein Layout ersetzt wurde.
pub fn store(list: &mut Vec<NamedLayout>, name: &str, project: u64, layout: Node, focused: u64, agent: &str, now: i64) -> Result<(u64, bool), Refused> {
    if let Some(l) = list.iter_mut().find(|l| l.project == project && same_name(&l.name, name)) {
        if !agent.is_empty() && l.agent != agent {
            return Err(Refused::NotYours);
        }
        *l = NamedLayout { id: l.id, name: name.to_string(), project, layout: Some(layout), focused, agent: agent.to_string(), saved_at: now };
        return Ok((l.id, true));
    }
    if list.len() >= MAX || (!agent.is_empty() && list.iter().filter(|l| l.agent == agent).count() >= MAX_PER_AGENT) {
        return Err(Refused::Full);
    }
    let id = list.iter().map(|l| l.id).max().unwrap_or(0) + 1;
    list.push(NamedLayout { id, name: name.to_string(), project, layout: Some(layout), focused, agent: agent.to_string(), saved_at: now });
    Ok((id, false))
}

/// Was beim Anwenden passiert.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// Neuer Baum; `None` = keine der Sitzungen ist da, dann ändert sich nichts.
    pub tree: Option<Node>,
    /// Sitzungen des Layouts, die nicht da sind.
    pub missing: Vec<u64>,
    /// Bereiche, die gerade zu sehen sind und danach nicht mehr (laufen weiter, minimiert).
    pub displaced: Vec<u64>,
}

/// `present`: Steht die Sitzung in diesem Fenster und Projekt (angedockt, kein Chat)?
pub fn plan(want: &Node, current: Option<&Node>, present: impl Fn(u64) -> bool) -> Plan {
    let missing = want.leaf_ids().into_iter().filter(|id| !present(*id)).collect();
    let tree = want.clone().normalize(&present);
    let displaced = match &tree {
        Some(t) => current.map(Node::leaf_ids).unwrap_or_default().into_iter().filter(|id| !t.contains(*id)).collect(),
        None => Vec::new(),
    };
    Plan { tree, missing, displaced }
}

pub fn defs() -> Vec<ToolDef> {
    let window = json!({"type": "integer", "description": "Paneldeck window: the number in the window title, see list_windows (1 = main window). Default: the window you run in, outside Paneldeck 1"});
    vec![
        ToolDef {
            name: LIST,
            level: McpLevel::Read,
            group: Group::Always,
            description: "List the named layouts of the terminal hub: which panes a window showed and how they were split. Per layout: id, name, project_id, sessions (ids of the panes that still exist and that you may see), missing (number of panes whose session is gone or hidden from you), by (user or agent), yours (you saved it, so save_layout may replace it) and saved_at (seconds since 1970). Layouts of projects you cannot see are left out. A layout holds no terminal content.",
            schema: json!({"type": "object", "properties": {}, "required": [], "additionalProperties": false}),
        },
        ToolDef {
            name: SAVE,
            level: McpLevel::Control,
            group: Group::Always,
            description: "Save how a window's panes are arranged now, under a name, for the project shown there. A layout you saved yourself under the same name is replaced; names used by the user or another agent are refused (forbidden). Nothing on screen changes. Returns layout (id) and replaced.",
            schema: json!({
                "type": "object",
                "properties": {"name": {"type": "string", "description": "Name of the layout (at most 60 characters)"}, "window_id": window.clone()},
                "required": ["name"],
                "additionalProperties": false
            }),
        },
        ToolDef {
            name: APPLY,
            level: McpLevel::Control,
            group: Group::Always,
            description: "Arrange the panes of a window as in a saved layout. Only rearranges sessions that exist in that window: nothing is started, closed or moved to another window. Panes that are not part of the layout are minimized (their sessions keep running). The user's keyboard focus stays where it is while that pane is still shown, and the window does not come to the front. If the window shows another project, the layout is stored for its project and appears when the user switches there (shown = false). Refused while a pane waiting for the user's approval would disappear. Returns applied, sessions, missing, minimized and shown.",
            schema: json!({
                "type": "object",
                "properties": {"layout": {"type": ["integer", "string"], "description": "Id or exact name from list_layouts"}, "window_id": window},
                "required": ["layout"],
                "additionalProperties": false
            }),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Dir;

    fn pair(a: u64, b: u64) -> Node {
        Node::Split { dir: Dir::Horizontal, ratio: 0.3, a: Box::new(Node::Leaf(a)), b: Box::new(Node::Leaf(b)) }
    }

    #[test]
    fn agents_never_replace_layouts_of_the_user_or_others() {
        let mut l = Vec::new();
        assert_eq!(store(&mut l, "Work", 1, pair(1, 2), 1, "", 5), Ok((1, false)));
        assert_eq!(store(&mut l, " work ", 1, Node::Leaf(9), 9, "session:4", 6), Err(Refused::NotYours));
        assert_eq!(l[0].layout, Some(pair(1, 2)));
        // im anderen Projekt ist der Name frei
        assert_eq!(store(&mut l, "Work", 2, Node::Leaf(9), 9, "session:4", 6), Ok((2, false)));
        assert_eq!(store(&mut l, "WORK", 2, Node::Leaf(8), 8, "session:4", 7), Ok((2, true)));
        assert_eq!(store(&mut l, "WORK", 2, Node::Leaf(8), 8, "bridge:x", 7), Err(Refused::NotYours));
        // der Nutzer darf alles ersetzen, danach gehört es ihm
        assert_eq!(store(&mut l, "work", 2, Node::Leaf(7), 7, "", 8), Ok((2, true)));
        assert_eq!(store(&mut l, "work", 2, Node::Leaf(6), 6, "session:4", 9), Err(Refused::NotYours));
        assert_eq!(l.len(), 2);
    }

    #[test]
    fn the_number_of_layouts_is_limited() {
        let mut l = Vec::new();
        for i in 0..MAX_PER_AGENT {
            store(&mut l, &format!("a{i}"), 1, Node::Leaf(1), 1, "session:4", 0).unwrap();
        }
        assert_eq!(store(&mut l, "more", 1, Node::Leaf(1), 1, "session:4", 0), Err(Refused::Full));
        assert!(store(&mut l, "a0", 1, Node::Leaf(1), 1, "session:4", 0).is_ok(), "ersetzen geht weiter");
        assert!(store(&mut l, "mine", 1, Node::Leaf(1), 1, "", 0).is_ok());
    }

    #[test]
    fn applying_only_rearranges_what_is_there() {
        let p = plan(&pair(1, 2), Some(&pair(2, 3)), |id| id != 1);
        assert_eq!(p, Plan { tree: Some(Node::Leaf(2)), missing: vec![1], displaced: vec![3] });
        let p = plan(&pair(1, 2), Some(&pair(2, 1)), |_| true);
        assert_eq!((p.tree, p.missing.len(), p.displaced.len()), (Some(pair(1, 2)), 0, 0));
        // nichts mehr da: nichts ändern, nichts verdrängen
        let p = plan(&pair(1, 2), Some(&Node::Leaf(3)), |id| id == 3);
        assert_eq!(p, Plan { tree: None, missing: vec![1, 2], displaced: vec![] });
    }

    #[test]
    fn files_load_leniently_and_names_are_cleaned() {
        let v: Vec<NamedLayout> = serde_json::from_str(r#"[{"id":1,"name":"A","project":1,"layout":{"Nope":1}},{"id":2,"name":"B","layout":{"Leaf":3},"future":true}]"#).unwrap();
        assert!(v[0].layout.is_none() && v[1].sessions() == [3] && !v[1].by_agent());
        assert_eq!(clean_name("  a\nb "), Some("a b".to_string()));
        assert_eq!(clean_name(" \t "), None);
        assert_eq!(clean_name(&"x".repeat(99)).unwrap().chars().count(), MAX_NAME);
    }
}
