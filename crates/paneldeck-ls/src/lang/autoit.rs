//! Platzhalter (wird ausgebaut).
use crate::core::{Analysis, Cx, Language};
use crate::text::Doc;

pub struct AutoIt;

impl Language for AutoIt {
    fn id(&self) -> &'static str {
        "autoit"
    }
    fn analyze(&self, _doc: &Doc, _cx: &Cx) -> Analysis {
        Analysis::default()
    }
}

pub fn install_dir(_o: &crate::core::Options) -> Option<std::path::PathBuf> {
    None
}
