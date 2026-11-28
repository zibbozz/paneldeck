//! Adapter für externe Formatierer und Linter (#368, Schritt 4) – hier vorerst nur die Schnittstelle.

use crate::i18n::Lang;
use crate::server::Event;
use crate::text::{Doc, Encoding};
use crossbeam_channel::Sender;
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Open,
    Change,
    Save,
}

#[derive(Default)]
pub struct Adapter {}

impl Adapter {
    pub fn from_options(_v: &Value, _root: Option<PathBuf>, _ui: Lang) -> Adapter {
        Adapter {}
    }
    pub fn has_formatter(&self, _lang: &str) -> bool {
        false
    }
    pub fn any_formatter(&self) -> bool {
        false
    }
    pub fn lint(&mut self, _doc: &Doc, _path: &Path, _lang: &str, _t: Trigger, _tx: &Sender<Event>) {}
    pub fn format(&mut self, _id: lsp_server::RequestId, _doc: &Doc, _path: &Path, _lang: &str, _enc: Encoding, _tx: &Sender<Event>) {}
    pub fn cancel(&mut self, _uri: &str) {}
}
