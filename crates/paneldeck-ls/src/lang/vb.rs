//! Platzhalter (wird ausgebaut).
use crate::core::{Analysis, Cx, Language};
use crate::text::Doc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Script,
    Net,
}

pub struct Vb {
    pub dialect: Option<Dialect>,
}

impl Language for Vb {
    fn id(&self) -> &'static str {
        "vb"
    }
    fn analyze(&self, _doc: &Doc, _cx: &Cx) -> Analysis {
        Analysis::default()
    }
}
