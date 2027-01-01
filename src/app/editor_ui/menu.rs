//! Menüleiste je Teilung (#381, 3.2.0): *Datei · Bearbeiten · Auswahl (#394, 3.3.0) · Ansicht · Format · Werkzeuge (#524)* (wie
//! Notepad++/Sublime Text) über der
//! Reiterleiste jeder Teilung. Die Einträge rufen die vorhandenen Befehle des Editors auf; Kürzel stehen rechtsbündig,
//! nicht passende Einträge sind ausgegraut und sagen beim Überfahren warum. In schmalen Teilungen klappen die vier Menüs
//! zu einem einzigen *Menü ▾* zusammen. Einschaltbar unter *Einstellungen → Editor → Allgemein → Menüleiste* (`menu_bar`, ab 3.4.0 Standard aus;
//! das Tutorial zeigt sie für seine Schritte auch ausgeschaltet).
//!
//! Aufbau: [`menus`] liefert das Modell (rein, testbar: Texte, Kürzel, ausgegraut + Grund, Häkchen, Befehle),
//! [`menu_bar`] zeichnet es.

use super::doc::Op as EdOp;
use super::view::Cmd;
use super::EditorUi;
use crate::editor::format::{Kind, Op as FmtOp};
use crate::editor::syntax::Mode;
use crate::layout::Dir;
use crate::state::Lang;
use crate::style;
use eframe::egui::{self, Rect, Ui};

#[cfg(test)]
thread_local! {
    /// Gezeichnete Menütitel und Einträge (Kennung, Fläche, aktiv) – für die Tests ohne Fenster.
    pub(super) static SEEN: std::cell::RefCell<Vec<(&'static str, Rect, bool)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Höhe der Menüleiste.
pub(super) const MENU_H: f32 = 26.0;

/// Ein Eintrag eines Menüs.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Entry {
    Item(Item),
    Sep,
    /// Untermenü *Sprache* (eingebaute Sprachen, *Automatisch erkennen*).
    Languages { doc: u64, current: Option<String>, chosen: bool },
}

/// Ein Menüpunkt.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Item {
    /// Feste Kennung (Tests, Tutorial).
    pub id: &'static str,
    pub label: String,
    /// Kürzel (rechtsbündig), leer = keins.
    pub shortcut: String,
    pub enabled: bool,
    /// Grund für ausgegraut bzw. Erklärung.
    pub tip: Option<String>,
    /// Schalter: an/aus (`None` = kein Schalter).
    pub checked: Option<bool>,
    /// Befehle beim Klick (vorher wird die Teilung fokussiert).
    pub cmds: Vec<Cmd>,
}

/// Ein Menü der Leiste.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Menu {
    pub id: &'static str,
    pub title: &'static str,
    pub entries: Vec<Entry>,
}

impl Menu {
    /// Eintrag mit Kennung (Tests).
    #[cfg(test)]
    pub fn item(&self, id: &str) -> Option<&Item> {
        self.entries.iter().find_map(|e| match e {
            Entry::Item(i) if i.id == id => Some(i),
            _ => None,
        })
    }
}

/// Kürzel aus den Einstellungen (Anzeigetext in der Sprache der Oberfläche; leer = keins).
pub(super) fn key(prefs: &super::EditorPrefs, lang: Lang, id: &str) -> String {
    prefs.keys.get(id).map(|k| crate::keys::pretty(k, lang == Lang::De)).unwrap_or_default()
}

/// Festes Kürzel des Editors in der Sprache der Oberfläche (Strg/Umschalt).
fn fixed(k: &str, lang: Lang) -> String {
    crate::keys::pretty(k, lang == Lang::De)
}

fn item(id: &'static str, label: impl Into<String>, shortcut: String, cmds: Vec<Cmd>) -> Item {
    Item { id, label: label.into(), shortcut, enabled: true, tip: None, checked: None, cmds }
}

impl Item {
    fn off(mut self, why: Option<String>) -> Self {
        if let Some(w) = why {
            self.enabled = false;
            self.tip = Some(w);
        }
        self
    }

    fn check(mut self, on: bool) -> Self {
        self.checked = Some(on);
        self
    }
}

/// Das Modell der Menüs für die Teilung `g`.
pub(super) fn menus(ed: &mut EditorUi, g: u64, prefs: &super::EditorPrefs, lang: Lang) -> Vec<Menu> {
    let tab = ed.panes.groups.get(&g).and_then(|grp| grp.active_tab()).map(|t| (t.doc, t.view.sels.clone()));
    // Vergleichs-Reiter (#385): *Datei* gilt dem Dokument der fokussierten Seite; Bearbeiten/Format gehen dort nicht.
    let in_diff = ed.panes.groups.get(&g).and_then(|grp| grp.active_tab()).and_then(|t| t.diff);
    let doc_id = match in_diff {
        Some(d) => ed.diffs.get(&d).and_then(|x| x.focused_doc()),
        None => tab.as_ref().map(|t| t.0),
    };
    let running = doc_id.is_some_and(|d| ed.fmt.job_for(d).is_some());
    // #397: im Smart-Modus formatiert der Sprachserver (Formatieren; mit Auswahl nur sie).
    let server_fmt = in_diff.is_none() && ed.format_engine_for_group(g, prefs).is_some_and(|(_, e)| e == crate::lsp::formatting::Engine::Server);
    let server_save = in_diff.is_none() && doc_id.is_some_and(|d| ed.format_engine(d, prefs, false) == crate::lsp::formatting::Engine::Server);
    let syn = doc_id.and_then(|id| ed.docs.get_mut(&id)).filter(|d| d.doc.is_some()).map(|d| d.syntax_status(prefs, lang));
    let comment = doc_id.and_then(|id| ed.docs.get_mut(&id)).filter(|d| d.doc.is_some()).and_then(|d| d.line_comment(prefs));
    let d = doc_id.and_then(|id| ed.docs.get(&id));
    let loaded = d.and_then(|d| d.doc.as_ref());
    let kind = d.and_then(|d| d.format_kind());
    let selection = match (&tab, loaded) {
        (Some((_, Some(s))), Some(doc)) => {
            let mut s = s.clone();
            doc.sync(&mut s);
            !s.is_multi() && !s.primary().is_empty()
        }
        _ => false,
    };
    let any_dirty = ed.docs.values().any(|x| x.dirty() && x.path.is_some());
    let no_doc = || Some(lang.t("Keine Datei offen", "No file open").to_string());
    // Grund, warum ein Befehl für das aktive Dokument nicht geht.
    let need_doc = || -> Option<String> {
        match (doc_id, loaded) {
            (None, _) => no_doc(),
            (Some(_), None) => Some(lang.t("Die Datei wird noch geladen.", "The file is still loading.").to_string()),
            _ => None,
        }
    };
    // Grund für Befehle, die einen Text-Reiter brauchen (nicht im Vergleich).
    let need_text = || -> Option<String> { in_diff.map(|_| lang.t("Nicht im Vergleichs-Reiter", "Not in a comparison tab").to_string()).or_else(need_doc) };
    let f = |c: Cmd| vec![Cmd::FocusGroup(g), c];

    // ---- Datei
    let mut file = vec![
        Entry::Item(item("new", lang.t("Neue Datei", "New file"), fixed("Ctrl+N", lang), f(Cmd::NewFile))),
        Entry::Item(item("open", lang.t("Datei öffnen …", "Open file …"), fixed("Ctrl+O", lang), f(Cmd::OpenFileDialog))),
        Entry::Item(item("open_folder", lang.t("Ordner öffnen …", "Open folder …"), fixed("Ctrl+Shift+O", lang), f(Cmd::OpenFolderDialog))),
        Entry::Sep,
    ];
    match doc_id {
        Some(id) => {
            file.push(Entry::Item(item("save", lang.t("Speichern", "Save"), fixed("Ctrl+S", lang), f(Cmd::Save(id))).off(need_doc())));
            file.push(Entry::Item(item("save_as", lang.t("Speichern unter …", "Save as …"), fixed("Ctrl+Shift+S", lang), f(Cmd::SaveAs(id))).off(need_doc())));
        }
        None => {
            file.push(Entry::Item(item("save", lang.t("Speichern", "Save"), fixed("Ctrl+S", lang), vec![]).off(no_doc())));
            file.push(Entry::Item(item("save_as", lang.t("Speichern unter …", "Save as …"), fixed("Ctrl+Shift+S", lang), vec![]).off(no_doc())));
        }
    }
    file.push(Entry::Item(
        item("save_all", lang.t("Alle speichern", "Save all"), String::new(), f(Cmd::SaveAll)).off((!any_dirty).then(|| lang.t("Keine ungespeicherten Dateien", "No unsaved files").to_string())),
    ));
    file.push(Entry::Sep);
    file.extend(on_save_entries(doc_id, ed.on_save.paused, need_doc(), prefs, lang, f));
    // Vergleichen mit … (#385)
    let saved = doc_id.and_then(|d| ed.docs.get(&d)).is_some_and(|d| d.path.is_some());
    let why_cmp = need_doc().or_else(|| (!saved).then(|| lang.t("Die Datei ist noch nicht gespeichert.", "The file has not been saved yet.").to_string()));
    let cmp = super::diff_menu::file_entries_for(ed, doc_id, lang);
    diff_items(&mut file, &FILE_DIFF_IDS, cmp, |i| if i == 0 || i == 5 { need_doc() } else { why_cmp.clone() }, f);
    file.push(Entry::Sep);
    file.push(Entry::Item(match doc_id {
        Some(id) => item("close", lang.t("Reiter schließen", "Close tab"), fixed("Ctrl+W", lang), f(Cmd::Close(vec![(g, id)]))),
        None => item("close", lang.t("Reiter schließen", "Close tab"), fixed("Ctrl+W", lang), vec![]).off(no_doc()),
    }));

    // ---- Bearbeiten
    let need_smart = (!doc_id.is_some_and(|d| matches!(ed.smart.state_of(d), super::smart::State::Running(_)))).then(|| lang.t("Nur im Smart-Modus (Statusleiste)", "Only in smart mode (status bar)").to_string());
    let op = |id: &'static str, label: &str, k: &str, o: EdOp| Entry::Item(item(id, label.to_string(), fixed(k, lang), f(Cmd::EditOp(g, o))).off(need_text()));
    let can_undo = loaded.is_some_and(|d| d.can_undo());
    let can_redo = loaded.is_some_and(|d| d.can_redo());
    let mut undo = item("undo", lang.t("Rückgängig", "Undo"), fixed("Ctrl+Z", lang), f(Cmd::EditOp(g, EdOp::Undo))).off(need_text());
    if undo.enabled && !can_undo {
        undo = undo.off(Some(lang.t("Nichts rückgängig zu machen", "Nothing to undo").to_string()));
    }
    let mut redo = item("redo", lang.t("Wiederholen", "Redo"), fixed("Ctrl+Y", lang), f(Cmd::EditOp(g, EdOp::Redo))).off(need_text());
    if redo.enabled && !can_redo {
        redo = redo.off(Some(lang.t("Nichts zu wiederholen", "Nothing to redo").to_string()));
    }
    let edit = vec![
        Entry::Item(undo),
        Entry::Item(redo),
        Entry::Sep,
        op("cut", lang.t("Ausschneiden", "Cut"), "Ctrl+X", EdOp::Cut),
        op("copy", lang.t("Kopieren", "Copy"), "Ctrl+C", EdOp::Copy),
        op("paste", lang.t("Einfügen", "Paste"), "Ctrl+V", EdOp::PasteFromClipboard),
        op("select_all", lang.t("Alles markieren", "Select all"), "Ctrl+A", EdOp::SelectAll),
        Entry::Sep,
        Entry::Item(item("find", lang.t("Suchen …", "Find …"), fixed("Ctrl+F", lang), f(Cmd::OpenFind(false))).off(need_text())),
        Entry::Item(item("replace", lang.t("Ersetzen …", "Replace …"), fixed("Ctrl+H", lang), f(Cmd::OpenFind(true))).off(need_text())),
        Entry::Item(item("find_files", lang.t("In Dateien suchen …", "Find in files …"), fixed("Ctrl+Shift+F", lang), f(Cmd::FindInFiles))),
        Entry::Item(item("goto", lang.t("Gehe zu Zeile …", "Go to line …"), fixed("Ctrl+G", lang), f(Cmd::GotoLineAsk)).off(need_text())),
        Entry::Sep,
        Entry::Item(toggle_comment(g, comment, need_text(), prefs, lang)),
        op("delete_line", lang.t("Zeile löschen", "Delete line"), "Ctrl+Shift+K", EdOp::DeleteLine),
        op("line_up", lang.t("Zeile nach oben", "Move line up"), "Alt+Up", EdOp::MoveLines(false)),
        op("line_down", lang.t("Zeile nach unten", "Move line down"), "Alt+Down", EdOp::MoveLines(true)),
        Entry::Sep,
        // Smart-Modus (#397): Umbenennen und Quick-Fixes.
        Entry::Item(item("rename_symbol", lang.t("Symbol umbenennen …", "Rename symbol …"), key(prefs, lang, "ed_rename"), f(Cmd::Rename(g))).off(need_text().or_else(|| need_smart.clone()))),
        Entry::Item(item("quick_fix", lang.t("Quick-Fix …", "Quick fix …"), key(prefs, lang, "ed_quick_fix"), f(Cmd::QuickFix(g, None))).off(need_text().or_else(|| need_smart.clone()))),
        // Gliederung (#397): Sprungliste mit Suche; der Reiter *Gliederung* steht im linken Bereich.
        Entry::Item(item("outline_jump", lang.t("Gehe zu Symbol …", "Go to symbol …"), key(prefs, lang, "ed_outline"), f(Cmd::OutlineJump(g))).off(need_text().or_else(|| need_smart.clone()))),
        // Symbol im ganzen Projekt (#433) und Auswahl erweitern/verkleinern (#435): grau, wenn der Server es nicht kann.
        Entry::Item(item("symbol_search", lang.t("Symbol im Projekt suchen …", "Go to symbol in project …"), key(prefs, lang, "ed_symbol_search"), f(Cmd::SymbolSearch(g))).off(need_text().or_else(|| need_smart.clone()).or_else(|| ed.symbols_why_not(g, lang)))),
        // Aufruf- und Typhierarchie (#439): Reiter *Hierarchie* im linken Bereich.
        Entry::Item(item("call_hierarchy", lang.t("Aufrufhierarchie", "Call hierarchy"), key(prefs, lang, "ed_call_hierarchy"), f(Cmd::Hierarchy(g, false))).off(need_text().or_else(|| need_smart.clone()).or_else(|| doc_id.and_then(|d| ed.hier_unsupported(d, false, lang))))),
        Entry::Item(item("type_hierarchy", lang.t("Typhierarchie", "Type hierarchy"), key(prefs, lang, "ed_type_hierarchy"), f(Cmd::Hierarchy(g, true))).off(need_text().or_else(|| need_smart.clone()).or_else(|| doc_id.and_then(|d| ed.hier_unsupported(d, true, lang))))),
        Entry::Item(item("extend_selection", lang.t("Auswahl erweitern", "Extend selection"), key(prefs, lang, "ed_extend_selection"), f(Cmd::ExtendSelection(g))).off(need_text().or_else(|| need_smart.clone()).or_else(|| ed.select_why_not(g, lang)))),
        Entry::Item(item("shrink_selection", lang.t("Auswahl verkleinern", "Shrink selection"), key(prefs, lang, "ed_shrink_selection"), f(Cmd::ShrinkSelection(g))).off(need_text().or_else(|| need_smart.clone()).or_else(|| ed.select_why_not(g, lang)))),
    ];

    // ---- Auswahl (#394, wie Sublime Text): die Befehle der mehreren Cursor wirken nur mit dem Schalter.
    let multi_off = || need_text().or_else(|| (!prefs.multi.on).then(|| lang.t("Mehrere Cursor sind aus (Einstellungen → Editor → Allgemein → Mehrere Cursor).", "Multiple cursors are off (Settings → Editor → General → Multiple cursors).").to_string()));
    let mop = |id: &'static str, label: &str, k: &str, o: EdOp| Entry::Item(item(id, label.to_string(), key(prefs, lang, k), f(Cmd::EditOp(g, o))).off(multi_off()));
    let selection_menu = vec![
        mop("next_occurrence", lang.t("Nächstes Vorkommen dazu", "Add next occurrence"), "ed_next_occurrence", EdOp::SelectNextOccurrence),
        mop("all_occurrences", lang.t("Alle Vorkommen markieren", "Select all occurrences"), "ed_all_occurrences", EdOp::SelectAllOccurrences),
        mop("soft_undo", lang.t("Cursor/Auswahl zurücknehmen", "Undo cursor/selection change"), "ed_soft_undo", EdOp::SoftUndo),
        op("single_cursor", lang.t("Nur ein Cursor", "Single cursor"), "Escape", EdOp::SingleCursor),
        Entry::Sep,
        op("select_line", lang.t("Zeile markieren", "Select line"), "Ctrl+L", EdOp::SelectLine),
    ];

    // ---- Ansicht
    let mut view = vec![
        Entry::Item(item("wrap", lang.t("Zeilenumbruch", "Word wrap"), fixed("Alt+Z", lang), f(Cmd::ToggleWrap)).check(ed.wrap)),
        Entry::Item(item("minimap", lang.t("Minimap", "Minimap"), String::new(), f(Cmd::ToggleMinimap)).check(ed.minimap)),
        Entry::Item(item("folding", lang.t("Faltung", "Folding"), String::new(), f(Cmd::SetFolding(!prefs.folding))).check(prefs.folding)),
        Entry::Item(item("breadcrumbs", lang.t("Brotkrümel", "Breadcrumbs"), String::new(), f(Cmd::SetBreadcrumbs(!prefs.breadcrumbs))).check(prefs.breadcrumbs)),
        Entry::Item(item("sticky_lines", lang.t("Haftende Zeilen", "Sticky lines"), String::new(), f(Cmd::SetStickyLines(!prefs.sticky_lines))).check(prefs.sticky_lines)),
        Entry::Item(item("focus_breadcrumbs", lang.t("Brotkrümel fokussieren", "Focus breadcrumbs"), key(prefs, lang, "ed_breadcrumbs"), f(Cmd::CrumbFocus(g))).off(need_text().or_else(|| (!prefs.breadcrumbs).then(|| lang.t("Brotkrümel sind aus.", "Breadcrumbs are off.").to_string())))),
        Entry::Item(item("tree", lang.t("Ordnerbaum", "Folder tree"), fixed("Ctrl+B", lang), f(Cmd::ToggleTree)).check(ed.tree_open)),
        Entry::Sep,
        Entry::Item(item("split_right", lang.t("Rechts teilen", "Split right"), key(prefs, lang, "split_r"), f(Cmd::Split(g, Dir::Horizontal)))),
        Entry::Item(item("split_down", lang.t("Unten teilen", "Split down"), key(prefs, lang, "split_d"), f(Cmd::Split(g, Dir::Vertical)))),
        Entry::Sep,
    ];
    // Faltung (#443)
    {
        use super::fold_ui::FoldCmd;
        let off = || need_text().or_else(|| (!prefs.folding).then(|| lang.t("Faltung ist aus.", "Folding is off.").to_string()));
        for (id, c) in [("fold", FoldCmd::Fold), ("unfold", FoldCmd::Unfold), ("fold_all", FoldCmd::FoldAll), ("unfold_all", FoldCmd::UnfoldAll), ("fold_recursive", FoldCmd::FoldRecursive), ("fold_comments", FoldCmd::FoldComments), ("fold_imports", FoldCmd::FoldImports)] {
            view.push(Entry::Item(item(id, c.label(lang), key(prefs, lang, c.key_id()), f(Cmd::Fold(g, c))).off(off())));
        }
        view.push(Entry::Sep);
    }
    match (doc_id, &syn) {
        (Some(id), Some(s)) => {
            view.push(Entry::Item(item("mode_text", lang.t("Modus: Text", "Mode: Text"), String::new(), f(Cmd::SetDocMode(id, Some(Mode::Text)))).check(s.mode == Mode::Text)));
            let large = s.large.then(|| lang.t("Große Datei: Syntaxfarben bleiben aus.", "Large file: syntax colours stay off.").to_string());
            let mut it = item("mode_syntax", lang.t("Modus: Syntax (Farben)", "Mode: Syntax (colours)"), String::new(), f(Cmd::SetDocMode(id, Some(Mode::Syntax)))).check(s.mode == Mode::Syntax);
            it.tip = large;
            view.push(Entry::Item(it));
            view.push(Entry::Languages { doc: id, current: s.lang.clone(), chosen: s.lang_chosen });
        }
        _ => {
            view.push(Entry::Item(item("mode_text", lang.t("Modus: Text", "Mode: Text"), String::new(), vec![]).off(need_doc())));
            view.push(Entry::Item(item("mode_syntax", lang.t("Modus: Syntax (Farben)", "Mode: Syntax (colours)"), String::new(), vec![]).off(need_doc())));
        }
    }
    // Änderungsmarken, nächste/vorige Änderung (#385)
    let marks = super::diff_menu::view_entries(prefs, lang, &key(prefs, lang, "ed_next_change"), &key(prefs, lang, "ed_prev_change"));
    diff_items(&mut view, &VIEW_DIFF_IDS, marks, |_| Some(lang.t("Die Änderungsmarken sind aus.", "Change markers are off.").to_string()), f);
    view.push(Entry::Sep);
    view.push(Entry::Item(item("palette", lang.t("Befehle (Palette) …", "Commands (palette) …"), key(prefs, lang, "palette"), f(Cmd::OpenPalette))));

    // ---- Format
    let why_fmt = need_text()
        .or_else(|| kind.is_none().then(|| lang.t("Weder JSON noch XML (erkannt an Endung, Dateiname oder Inhalt)", "Not JSON or XML (detected by extension, file name or content)").to_string()))
        .or_else(|| running.then(|| lang.t("Das Formatieren läuft – warten oder abbrechen", "Formatting is running – wait or cancel").to_string()));
    let fop = |id: &'static str, o: FmtOp, k: &str| {
        if o == FmtOp::Format && server_fmt {
            let label = if selection { lang.t("Auswahl formatieren (Sprachserver)", "Format selection (language server)") } else { lang.t("Formatieren (Sprachserver)", "Format (language server)") };
            let mut it = item(id, label, key(prefs, lang, k), f(Cmd::Format(g, o)));
            it.tip = Some(lang.t("Der Sprachserver formatiert; die Änderungen erscheinen erst in einer Vorschau.", "The language server formats; the changes appear in a preview first.").to_string());
            return Entry::Item(it);
        }
        let mut it = item(id, super::format::op_label(o, kind, selection && o != FmtOp::Validate, lang), key(prefs, lang, k), f(Cmd::Format(g, o))).off(why_fmt.clone());
        if it.enabled && kind == Some(Kind::Xml) && o == FmtOp::SortKeys {
            it = it.off(Some(lang.t("Nur für JSON", "Only for JSON").to_string()));
        }
        if it.enabled && selection && o != FmtOp::Validate {
            it.tip = Some(lang.t("Nur die Auswahl; sie muss ein vollständiger Wert bzw. ein vollständiges Element sein.", "Only the selection; it must be a complete value or element.").to_string());
        }
        Entry::Item(it)
    };
    let mut format = vec![fop("format", FmtOp::Format, "ed_format"), fop("minify", FmtOp::Minify, "ed_minify"), fop("validate", FmtOp::Validate, "ed_validate"), fop("sort_keys", FmtOp::SortKeys, "ed_sort_keys"), Entry::Sep];
    // Formatieren nie von allein: nur auf Knopfdruck oder über eine Regel mit der Aktion *Formatieren* (#383). Der Eintrag
    // öffnet den Regel-Dialog für diese Datei (Muster und Aktion vorbelegt).
    let mut fos = item("format_on_save", lang.t("Beim Speichern formatieren …", "Format on save …"), String::new(), f(Cmd::OnSaveMenu(super::super::save_actions_dialog::OnSaveMenu::FormatRule(doc_id)))).off(need_text().or_else(|| (kind.is_none() && !server_save).then(|| lang.t("Weder JSON noch XML", "Not JSON or XML").to_string())));
    if fos.enabled {
        fos.tip = Some(lang.t("Legt eine Regel „Aktionen beim Speichern“ mit der Aktion Formatieren für diese Datei an. Ohne Regel wird nie von allein formatiert.", "Creates an “Actions on save” rule with the Format action for this file. Without a rule nothing is ever formatted automatically.").to_string());
    }
    format.push(Entry::Item(fos));

    // ---- Werkzeuge (#524): *PDF-Werkzeuge …* und jedes PDF-Werkzeug einzeln (öffnet das Fenster mit dem Werkzeug).
    let mut tools = Vec::new();
    let mut pdf = item("pdf_tools", lang.t("PDF-Werkzeuge …", "PDF tools …"), String::new(), f(Cmd::OpenPdfTools(None)));
    pdf.tip = Some(lang.t("Umwandeln, Zusammenfügen, Komprimieren, Schützen, Vergleichen, OCR, Schwärzen, digital signieren – auch für viele Dateien", "Convert, merge, compress, protect, compare, OCR, redact, digitally sign – also for many files").to_string());
    tools.push(Entry::Item(pdf));
    tools.push(Entry::Sep);
    for (t, id) in super::super::pdf_tools_ui::ToolKind::ALL.into_iter().zip(PDF_TOOL_IDS) {
        tools.push(Entry::Item(item(id, format!("PDF: {} …", t.label(lang)), String::new(), f(Cmd::OpenPdfTools(Some(t))))));
    }

    vec![
        Menu { id: "file", title: lang.t("Datei", "File"), entries: file },
        Menu { id: "edit", title: lang.t("Bearbeiten", "Edit"), entries: edit },
        Menu { id: "selection", title: lang.t("Auswahl", "Selection"), entries: selection_menu },
        Menu { id: "view", title: lang.t("Ansicht", "View"), entries: view },
        Menu { id: "format", title: lang.t("Format", "Format"), entries: format },
        Menu { id: "tools", title: lang.t("Werkzeuge", "Tools"), entries: tools },
    ]
}

/// Kennungen der Einträge *PDF: …* im Menü *Werkzeuge*, in der Reihenfolge von `ToolKind::ALL` (Tests, Tutorial).
const PDF_TOOL_IDS: [&str; 16] = [
    "pdf_images_to_pdf",
    "pdf_text_to_pdf",
    "pdf_to_text",
    "pdf_to_markdown",
    "pdf_to_images",
    "pdf_extract_images",
    "pdf_merge",
    "pdf_compress",
    "pdf_protect",
    "pdf_unlock",
    "pdf_compare",
    "pdf_ocr",
    "pdf_chain",
    "pdf_redact",
    "pdf_sign",
    "pdf_verify",
];

/// *Kommentar umschalten* (#394) mit dem Zeilenkommentar der Sprache; ohne einen ausgegraut.
fn toggle_comment(g: u64, prefix: Option<&'static str>, need_text: Option<String>, prefs: &super::EditorPrefs, lang: Lang) -> Item {
    let it = item("toggle_comment", lang.t("Kommentar umschalten", "Toggle comment"), key(prefs, lang, "ed_toggle_comment"), prefix.map(|p| vec![Cmd::FocusGroup(g), Cmd::EditOp(g, EdOp::ToggleComment(p))]).unwrap_or_default());
    it.off(need_text.or_else(|| prefix.is_none().then(|| lang.t("Die Sprache hat keinen Zeilenkommentar (Sprache in der Statusleiste wählen).", "The language has no line comment (choose the language in the status bar).").to_string())))
}

/// Befehle der Auswahl und *Kommentar umschalten* für die Befehlspalette (#394): (Text, Kürzel, Befehl), nur in einem
/// Text-Reiter und nur, was gerade geht (wie im Menü).
pub(super) fn palette_entries(ed: &EditorUi, prefs: &super::EditorPrefs, lang: Lang) -> Vec<(String, String, Cmd)> {
    let g = ed.panes.focused;
    let Some(t) = ed.panes.groups.get(&g).and_then(|grp| grp.active_tab()) else { return Vec::new() };
    if t.diff.is_some() || ed.docs.get(&t.doc).is_none_or(|d| d.doc.is_none()) {
        return Vec::new();
    }
    let mut v = Vec::new();
    let e = |label: &str, k: String, o: EdOp| (label.to_string(), k, Cmd::EditOp(g, o));
    if prefs.multi.on {
        v.push(e(lang.t("Auswahl: nächstes Vorkommen dazu", "Selection: add next occurrence"), key(prefs, lang, "ed_next_occurrence"), EdOp::SelectNextOccurrence));
        v.push(e(lang.t("Auswahl: alle Vorkommen markieren", "Selection: select all occurrences"), key(prefs, lang, "ed_all_occurrences"), EdOp::SelectAllOccurrences));
        v.push(e(lang.t("Auswahl: Cursor/Auswahl zurücknehmen", "Selection: undo cursor/selection change"), key(prefs, lang, "ed_soft_undo"), EdOp::SoftUndo));
    }
    v.push(e(lang.t("Auswahl: nur ein Cursor", "Selection: single cursor"), fixed("Escape", lang), EdOp::SingleCursor));
    // Brotkrümel (#440)
    if prefs.breadcrumbs {
        v.push((lang.t("Brotkrümel fokussieren", "Focus breadcrumbs").to_string(), key(prefs, lang, "ed_breadcrumbs"), Cmd::CrumbFocus(g)));
    }
    // Faltung (#443)
    if prefs.folding {
        for c in super::fold_ui::FoldCmd::ALL {
            v.push((format!("{}: {}", lang.t("Faltung", "Folding"), c.label(lang)), key(prefs, lang, c.key_id()), Cmd::Fold(g, c)));
        }
    }
    // Aufruf- und Typhierarchie (#439), nur im Smart-Modus und wenn der Server sie kann
    if matches!(ed.smart.state_of(t.doc), super::smart::State::Running(_)) {
        if ed.hier_unsupported(t.doc, false, lang).is_none() {
            v.push((lang.t("Aufrufhierarchie", "Call hierarchy").to_string(), key(prefs, lang, "ed_call_hierarchy"), Cmd::Hierarchy(g, false)));
        }
        if ed.hier_unsupported(t.doc, true, lang).is_none() {
            v.push((lang.t("Typhierarchie", "Type hierarchy").to_string(), key(prefs, lang, "ed_type_hierarchy"), Cmd::Hierarchy(g, true)));
        }
    }
    v.push(e(lang.t("Auswahl: Zeile markieren", "Selection: select line"), fixed("Ctrl+L", lang), EdOp::SelectLine));
    if let Some(p) = ed.docs.get(&t.doc).and_then(|d| d.line_comment_cached()) {
        v.push(e(lang.t("Kommentar umschalten", "Toggle comment"), key(prefs, lang, "ed_toggle_comment"), EdOp::ToggleComment(p)));
    }
    v
}

/// Kennungen der Einträge aus [`super::diff_menu::file_entries`] bzw. [`super::diff_menu::view_entries`] (Tests, Tutorial).
const FILE_DIFF_IDS: [&str; 6] = ["compare_file", "compare_disk", "compare_head", "compare_index", "compare_revision", "compare_clipboard"];
const VIEW_DIFF_IDS: [&str; 5] = ["change_markers", "markers_git", "markers_disk", "next_change", "prev_change"];

/// Einträge des Vergleichs (#385, [`super::diff_menu`]) ins Modell übernehmen: Trennlinien, Häkchen, Kürzel; ausgegraute
/// sagen mit `why(index)` warum.
fn diff_items(out: &mut Vec<Entry>, ids: &[&'static str], entries: Vec<super::diff_menu::MenuEntry>, why: impl Fn(usize) -> Option<String>, f: impl Fn(Cmd) -> Vec<Cmd>) {
    for (i, e) in entries.into_iter().enumerate() {
        if e.separator && !matches!(out.last(), None | Some(Entry::Sep)) {
            out.push(Entry::Sep);
        }
        let mut it = item(ids.get(i).copied().unwrap_or("diff"), e.label, e.shortcut, f(e.cmd));
        it.checked = e.checked;
        if !e.enabled {
            it = it.off(why(i).or_else(|| Some(String::new())));
        }
        out.push(Entry::Item(it));
    }
}

/// Aktionen beim Speichern (#383) im Menü *Datei*: *Aktionen beim Speichern …*, *Ohne Aktionen speichern* (eigenes
/// Kürzel aus den Einstellungen), *Pausieren*/*Fortsetzen*. Ausgeführt von [`crate::app::App::on_save_menu_items`].
fn on_save_entries(doc: Option<u64>, paused: bool, need_doc: Option<String>, prefs: &super::EditorPrefs, lang: Lang, f: impl Fn(Cmd) -> Vec<Cmd>) -> Vec<Entry> {
    use super::super::save_actions_dialog::OnSaveMenu;
    let rules = item("on_save_rules", lang.t("Aktionen beim Speichern …", "Actions on save …"), String::new(), f(Cmd::OnSaveMenu(OnSaveMenu::Rules(doc))));
    let without = match doc {
        Some(d) => item("save_no_actions", lang.t("Ohne Aktionen speichern", "Save without actions"), key(prefs, lang, "save_no_actions"), f(Cmd::OnSaveMenu(OnSaveMenu::SaveWithout(d)))).off(need_doc),
        None => item("save_no_actions", lang.t("Ohne Aktionen speichern", "Save without actions"), key(prefs, lang, "save_no_actions"), vec![]).off(need_doc),
    };
    let pause = if paused { lang.t("Aktionen beim Speichern fortsetzen", "Resume actions on save") } else { lang.t("Aktionen beim Speichern pausieren (bis zum Neustart)", "Pause actions on save (until restart)") };
    vec![Entry::Item(rules), Entry::Item(without), Entry::Item(item("on_save_pause", pause, String::new(), f(Cmd::OnSaveMenu(OnSaveMenu::TogglePause))))]
}

impl EditorUi {
    /// Befehl des Textfelds aus dem Menü *Bearbeiten* auf den aktiven Reiter der Teilung `g` (wie Tastatur bzw.
    /// Kontextmenü); danach hat das Textfeld wieder die Tastatur.
    pub(super) fn menu_edit_op(&mut self, ctx: &egui::Context, g: u64, op: EdOp) {
        let Some(idx) = self.panes.groups.get(&g).map(|grp| grp.active) else { return };
        self.panes.focused = g;
        self.want_focus = true;
        let (Some(view), Some(d)) = self.view_doc_mut(g, idx) else { return };
        let Some(doc) = d.doc.as_mut() else { return };
        view.sync(doc);
        // Trifft der Befehl eingeklappten Text (#443), klappt die Stelle vorher auf – wie bei der Tastatur.
        if let Some(s) = view.sels.as_ref() {
            super::fold_ui::unfold_for(&mut d.folds, doc, s, &op);
        }
        // Cursor/Auswahl zurücknehmen (#394): ohne den Text zu ändern.
        if op == EdOp::SoftUndo {
            view.soft_undo(doc);
            view.reveal = true;
            return;
        }
        let before = view.sels.clone();
        let Some(sels) = view.sels.as_mut() else { return };
        let tab = doc.tab_width().max(1);
        let before_len = sels.len();
        let next = op == EdOp::SelectNextOccurrence;
        let mut cut = false;
        let edited = match op {
            EdOp::Copy | EdOp::Cut => {
                let (text, edited) = super::doc::clip(doc, sels, op == EdOp::Cut);
                if !text.is_empty() {
                    // Unter Windows mit CRLF, damit andere Programme die Zeilen erkennen (wie im Textfeld).
                    ctx.copy_text(if cfg!(windows) { text.replace('\n', "\r\n") } else { text });
                }
                edited
            }
            EdOp::PasteFromClipboard => match crate::platform::clipboard::get_text() {
                Some(t) => super::doc::run(doc, sels, EdOp::Paste(t), tab),
                None => false,
            },
            // Hinweis nur, wenn wirklich gekürzt wurde (nicht schon bei genau 10 000 Vorkommen).
            EdOp::SelectAllOccurrences => {
                cut = super::doc::select_all_occurrences(doc, sels);
                false
            }
            o => super::doc::run(doc, sels, o, tab),
        };
        let full = cut || (next && before_len >= crate::editor::MAX_CURSORS);
        if !edited && let Some(b) = before {
            view.note_selection_change(b);
        }
        view.reveal = true;
        if edited {
            d.on_user_edit();
        }
        if full {
            self.set_hint(crate::state::t("Nur die ersten 10 000 Cursor.", "Only the first 10 000 cursors.").to_string());
        }
    }
}

/// Schrift der Menütitel.
fn title_font() -> egui::FontId {
    egui::FontId::proportional(12.5)
}

/// Passen die vier Menütitel in `width`? Sonst ein einziges *Menü ▾*.
pub(super) fn collapsed(ui: &Ui, width: f32, menus: &[Menu]) -> bool {
    let pad = ui.spacing().button_padding.x * 2.0 + ui.spacing().item_spacing.x;
    let need: f32 = menus.iter().map(|m| ui.painter().layout_no_wrap(m.title.to_string(), title_font(), egui::Color32::PLACEHOLDER).size().x + pad).sum::<f32>() + 16.0;
    width < need
}

/// Menüleiste der Teilung `g` in `rect` zeichnen. Liefert, ob sie zusammengeklappt ist (Tests).
pub(super) fn menu_bar(ui: &mut Ui, rect: Rect, g: u64, ed: &mut EditorUi, prefs: &super::EditorPrefs, lang: Lang, cmds: &mut Vec<Cmd>) -> bool {
    let u = style::ui();
    ui.painter().rect_filled(rect, 0.0, ui.visuals().panel_fill);
    ui.painter().line_segment([rect.left_bottom() - egui::vec2(0.0, 0.5), rect.right_bottom() - egui::vec2(0.0, 0.5)], egui::Stroke::new(1.0_f32, u.border.gamma_multiply(0.7)));
    let menus = menus(ed, g, prefs, lang);
    let narrow = collapsed(ui, rect.width(), &menus);
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("ed_menu_bar", g)).max_rect(rect.shrink2(egui::vec2(4.0, 1.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let ui = &mut child;
    ui.spacing_mut().item_spacing.x = 2.0;
    let mut out: Vec<Cmd> = Vec::new();
    egui::MenuBar::new().ui(ui, |ui| {
        if narrow {
            ui.menu_button(egui::RichText::new(lang.t("Menü ▾", "Menu ▾")).font(title_font()), |ui| {
                for m in &menus {
                    ui.menu_button(m.title, |ui| entries_ui(ui, &m.entries, lang, &mut out));
                }
            });
        } else {
            for m in &menus {
                let _r = ui.menu_button(egui::RichText::new(m.title).font(title_font()), |ui| entries_ui(ui, &m.entries, lang, &mut out)).response;
                #[cfg(test)]
                SEEN.with(|s| s.borrow_mut().push((m.id, _r.rect, true)));
            }
        }
    });
    cmds.extend(out);
    narrow
}

/// Einträge eines Menüs zeichnen.
fn entries_ui(ui: &mut Ui, entries: &[Entry], lang: Lang, out: &mut Vec<Cmd>) {
    ui.set_min_width(240.0);
    for e in entries {
        match e {
            Entry::Sep => {
                ui.separator();
            }
            Entry::Item(it) => {
                let mut b = match it.checked {
                    Some(on) => egui::Button::selectable(on, it.label.as_str()),
                    None => egui::Button::new(it.label.as_str()),
                };
                if !it.shortcut.is_empty() {
                    b = b.shortcut_text(it.shortcut.as_str());
                }
                let r = ui.add_enabled(it.enabled, b);
                #[cfg(test)]
                SEEN.with(|s| s.borrow_mut().push((it.id, r.rect, it.enabled)));
                let r = match (&it.tip, it.enabled) {
                    (Some(t), false) => r.on_disabled_hover_text(t.as_str()),
                    (Some(t), true) => r.on_hover_text(t.as_str()),
                    (None, _) => r,
                };
                if r.clicked() {
                    out.extend(it.cmds.iter().cloned());
                    ui.close();
                }
            }
            Entry::Languages { doc, current, chosen } => {
                ui.menu_button(lang.t("Sprache", "Language"), |ui| {
                    ui.set_min_width(220.0);
                    if ui.selectable_label(!*chosen, lang.t("Automatisch erkennen", "Detect automatically")).clicked() {
                        out.push(Cmd::SetLanguage(*doc, None));
                        ui.close();
                    }
                    ui.separator();
                    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        for l in crate::editor::syntax::languages::LANGUAGES {
                            let sel = current.as_deref() == Some(l.id);
                            if ui.selectable_label(sel, super::view::lang_label(l.id, l.name, lang)).clicked() {
                                out.push(Cmd::SetLanguage(*doc, Some(l.id.to_string())));
                                ui.close();
                            }
                        }
                    });
                    ui.label(egui::RichText::new(lang.t("Alle Sprachen: Statusleiste", "All languages: status bar")).small().color(style::dim(ui)));
                });
            }
        }
    }
}
