//! Platzhalter (wird ausgebaut).
use crate::core::{Analysis, Cx, Language};
use crate::text::Doc;

pub struct Makefile;

impl Language for Makefile {
    fn id(&self) -> &'static str {
        "makefile"
    }
    fn analyze(&self, _doc: &Doc, _cx: &Cx) -> Analysis {
        Analysis::default()
    }
}
