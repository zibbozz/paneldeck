//! Platzhalter (wird ausgebaut).
use crate::core::{Analysis, Cx, Language};
use crate::text::Doc;

pub struct Pascal;

impl Language for Pascal {
    fn id(&self) -> &'static str {
        "pascal"
    }
    fn analyze(&self, _doc: &Doc, _cx: &Cx) -> Analysis {
        Analysis::default()
    }
}
