//! Platzhalter (wird ausgebaut).
use crate::core::{Analysis, Cx, Language};
use crate::text::Doc;

pub struct Inno;

impl Language for Inno {
    fn id(&self) -> &'static str {
        "innosetup"
    }
    fn analyze(&self, _doc: &Doc, _cx: &Cx) -> Analysis {
        Analysis::default()
    }
}
