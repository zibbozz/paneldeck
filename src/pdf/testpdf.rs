//! Test-PDFs, mit `lopdf` im Speicher gebaut (keine Dateien im Repository, kein PDFium nötig).

use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};

pub struct Built {
    pub doc: Document,
    pub pages: Vec<ObjectId>,
    pub catalog: ObjectId,
    pub pages_root: ObjectId,
    pub font: ObjectId,
}

fn s(t: &str) -> Object {
    Object::String(t.as_bytes().to_vec(), StringFormat::Literal)
}

fn rect(r: [f32; 4]) -> Object {
    Object::Array(r.iter().map(|v| Object::Real(*v)).collect())
}

/// Dokument mit `n` Seiten (A4 hoch), jede mit dem Text „Seite N MARKER-N“ in Helvetica.
pub fn doc(n: usize) -> Built {
    let mut doc = Document::with_version("1.7");
    let pages_root = doc.new_object_id();
    let mut f = Dictionary::new();
    f.set("Type", Object::Name(b"Font".to_vec()));
    f.set("Subtype", Object::Name(b"Type1".to_vec()));
    f.set("BaseFont", Object::Name(b"Helvetica".to_vec()));
    let font = doc.add_object(f);
    let mut res = Dictionary::new();
    let mut fonts = Dictionary::new();
    fonts.set("F1", Object::Reference(font));
    res.set("Font", Object::Dictionary(fonts));
    let mut pages = Vec::new();
    for i in 0..n {
        let content = format!("BT /F1 24 Tf 72 720 Td (Page {} MARKER-{}) Tj ET", i + 1, i + 1);
        let c = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
        let mut p = Dictionary::new();
        p.set("Type", Object::Name(b"Page".to_vec()));
        p.set("Parent", Object::Reference(pages_root));
        p.set("Contents", Object::Reference(c));
        let id = doc.add_object(p);
        pages.push(id);
    }
    let mut root = Dictionary::new();
    root.set("Type", Object::Name(b"Pages".to_vec()));
    root.set("Kids", Object::Array(pages.iter().map(|p| Object::Reference(*p)).collect()));
    root.set("Count", n as i64);
    // geerbt: MediaBox und Resources am Wurzelknoten
    root.set("MediaBox", rect([0.0, 0.0, 595.0, 842.0]));
    root.set("Resources", Object::Dictionary(res));
    doc.objects.insert(pages_root, Object::Dictionary(root));
    let mut cat = Dictionary::new();
    cat.set("Type", Object::Name(b"Catalog".to_vec()));
    cat.set("Pages", Object::Reference(pages_root));
    let catalog = doc.add_object(cat);
    doc.trailer.set("Root", Object::Reference(catalog));
    Built { doc, pages, catalog, pages_root, font }
}

impl Built {
    pub fn bytes(&mut self) -> Vec<u8> {
        let mut v = Vec::new();
        self.doc.save_to(&mut v).unwrap();
        v
    }

    fn acroform(&mut self) -> ObjectId {
        let cat = self.doc.get_dictionary(self.catalog).unwrap();
        if let Ok(Object::Reference(id)) = cat.get(b"AcroForm") {
            return *id;
        }
        let mut dr = Dictionary::new();
        let mut fonts = Dictionary::new();
        fonts.set("Helv", Object::Reference(self.font));
        dr.set("Font", Object::Dictionary(fonts));
        let mut af = Dictionary::new();
        af.set("Fields", Object::Array(vec![]));
        af.set("DR", Object::Dictionary(dr));
        af.set("DA", s("/Helv 0 Tf 0 g"));
        let id = self.doc.add_object(af);
        self.doc.get_dictionary_mut(self.catalog).unwrap().set("AcroForm", Object::Reference(id));
        id
    }

    fn push_annot(&mut self, page: usize, id: ObjectId) {
        let p = self.doc.get_dictionary_mut(self.pages[page]).unwrap();
        match p.get_mut(b"Annots") {
            Ok(Object::Array(v)) => v.push(Object::Reference(id)),
            _ => p.set("Annots", Object::Array(vec![Object::Reference(id)])),
        }
    }

    fn push_field(&mut self, id: ObjectId) {
        let af = self.acroform();
        if let Ok(Object::Array(v)) = self.doc.get_dictionary_mut(af).unwrap().get_mut(b"Fields") {
            v.push(Object::Reference(id));
        }
    }

    /// Textfeld (Feld = Widget) auf einer Seite.
    pub fn text_field(&mut self, page: usize, name: &str, r: [f32; 4], flags: i64) -> ObjectId {
        let mut d = Dictionary::new();
        d.set("Type", Object::Name(b"Annot".to_vec()));
        d.set("Subtype", Object::Name(b"Widget".to_vec()));
        d.set("FT", Object::Name(b"Tx".to_vec()));
        d.set("T", s(name));
        d.set("Rect", rect(r));
        d.set("P", Object::Reference(self.pages[page]));
        d.set("DA", s("/Helv 12 Tf 0 g"));
        if flags != 0 {
            d.set("Ff", flags);
        }
        let id = self.doc.add_object(d);
        self.push_annot(page, id);
        self.push_field(id);
        id
    }

    /// Checkbox mit vorhandenem Erscheinungsbild (`/On`).
    pub fn checkbox(&mut self, page: usize, name: &str, r: [f32; 4]) -> ObjectId {
        let on = self.doc.add_object(Stream::new(Dictionary::new(), b"0 g 0 0 10 10 re f".to_vec()));
        let off = self.doc.add_object(Stream::new(Dictionary::new(), Vec::new()));
        let mut n = Dictionary::new();
        n.set("On", Object::Reference(on));
        n.set("Off", Object::Reference(off));
        let mut ap = Dictionary::new();
        ap.set("N", Object::Dictionary(n));
        let mut d = Dictionary::new();
        d.set("Type", Object::Name(b"Annot".to_vec()));
        d.set("Subtype", Object::Name(b"Widget".to_vec()));
        d.set("FT", Object::Name(b"Btn".to_vec()));
        d.set("T", s(name));
        d.set("Rect", rect(r));
        d.set("AP", Object::Dictionary(ap));
        d.set("V", Object::Name(b"Off".to_vec()));
        d.set("AS", Object::Name(b"Off".to_vec()));
        let id = self.doc.add_object(d);
        self.push_annot(page, id);
        self.push_field(id);
        id
    }

    /// Optionsfeld-Gruppe: Elternfeld mit Widgets je Zustand.
    pub fn radio(&mut self, page: usize, name: &str, states: &[&str]) -> ObjectId {
        let parent = self.doc.new_object_id();
        let mut kids = Vec::new();
        for (i, st) in states.iter().enumerate() {
            let on = self.doc.add_object(Stream::new(Dictionary::new(), b"0 g 2 2 6 6 re f".to_vec()));
            let off = self.doc.add_object(Stream::new(Dictionary::new(), Vec::new()));
            let mut n = Dictionary::new();
            n.set(st.as_bytes().to_vec(), Object::Reference(on));
            n.set("Off", Object::Reference(off));
            let mut ap = Dictionary::new();
            ap.set("N", Object::Dictionary(n));
            let mut w = Dictionary::new();
            w.set("Type", Object::Name(b"Annot".to_vec()));
            w.set("Subtype", Object::Name(b"Widget".to_vec()));
            w.set("Parent", Object::Reference(parent));
            let y = 500.0 - i as f32 * 20.0;
            w.set("Rect", rect([100.0, y, 112.0, y + 12.0]));
            w.set("AP", Object::Dictionary(ap));
            w.set("AS", Object::Name(b"Off".to_vec()));
            let wid = self.doc.add_object(w);
            self.push_annot(page, wid);
            kids.push(Object::Reference(wid));
        }
        let mut d = Dictionary::new();
        d.set("FT", Object::Name(b"Btn".to_vec()));
        d.set("Ff", 1i64 << 15);
        d.set("T", s(name));
        d.set("Kids", Object::Array(kids));
        d.set("V", Object::Name(b"Off".to_vec()));
        self.doc.objects.insert(parent, Object::Dictionary(d));
        self.push_field(parent);
        parent
    }

    /// Dropdown oder Liste mit Optionen.
    pub fn choice(&mut self, page: usize, name: &str, opts: &[&str], combo: bool, multi: bool) -> ObjectId {
        let mut d = Dictionary::new();
        d.set("Type", Object::Name(b"Annot".to_vec()));
        d.set("Subtype", Object::Name(b"Widget".to_vec()));
        d.set("FT", Object::Name(b"Ch".to_vec()));
        d.set("T", s(name));
        d.set("Rect", rect([100.0, 300.0, 250.0, 360.0]));
        d.set("DA", s("/Helv 10 Tf 0 g"));
        d.set("Opt", Object::Array(opts.iter().map(|o| s(o)).collect()));
        let mut ff = 0i64;
        if combo {
            ff |= 1 << 17;
        }
        if multi {
            ff |= 1 << 21;
        }
        d.set("Ff", ff);
        let id = self.doc.add_object(d);
        self.push_annot(page, id);
        self.push_field(id);
        id
    }

    /// Link-Anmerkung mit Aktion bzw. Ziel.
    pub fn link(&mut self, page: usize, r: [f32; 4], action: Option<Dictionary>, dest: Option<Object>) -> ObjectId {
        let mut d = Dictionary::new();
        d.set("Type", Object::Name(b"Annot".to_vec()));
        d.set("Subtype", Object::Name(b"Link".to_vec()));
        d.set("Rect", rect(r));
        if let Some(a) = action {
            d.set("A", Object::Dictionary(a));
        }
        if let Some(dd) = dest {
            d.set("Dest", dd);
        }
        let id = self.doc.add_object(d);
        self.push_annot(page, id);
        id
    }

    /// Inhaltsverzeichnis: (Titel, Tiefe, Seite).
    pub fn outline(&mut self, items: &[(&str, usize, usize)]) {
        let root = self.doc.new_object_id();
        let ids: Vec<ObjectId> = items.iter().map(|_| self.doc.new_object_id()).collect();
        let mut dicts: Vec<Dictionary> = Vec::new();
        for (i, (t, depth, page)) in items.iter().enumerate() {
            let mut d = Dictionary::new();
            d.set("Title", s(t));
            d.set("Dest", Object::Array(vec![Object::Reference(self.pages[*page]), Object::Name(b"Fit".to_vec())]));
            // Eltern: letzter Eintrag mit Tiefe - 1
            let parent = (0..i).rev().find(|j| items[*j].1 + 1 == *depth).map(|j| ids[j]).unwrap_or(root);
            d.set("Parent", Object::Reference(parent));
            dicts.push(d);
        }
        // Geschwister und Kinder verketten
        for i in 0..items.len() {
            let depth = items[i].1;
            if let Some(next) = (i + 1..items.len()).take_while(|j| items[*j].1 >= depth).find(|j| items[*j].1 == depth) {
                dicts[i].set("Next", Object::Reference(ids[next]));
            }
            if i + 1 < items.len() && items[i + 1].1 == depth + 1 {
                dicts[i].set("First", Object::Reference(ids[i + 1]));
            }
        }
        for (i, d) in dicts.into_iter().enumerate() {
            self.doc.objects.insert(ids[i], Object::Dictionary(d));
        }
        let mut r = Dictionary::new();
        r.set("Type", Object::Name(b"Outlines".to_vec()));
        if let Some(f) = ids.first() {
            r.set("First", Object::Reference(*f));
        }
        self.doc.objects.insert(root, Object::Dictionary(r));
        self.doc.get_dictionary_mut(self.catalog).unwrap().set("Outlines", Object::Reference(root));
    }
}

/// Inkrementelle Aktualisierung von Hand anhängen: ersetzt `obj` (alter Inhalt bleibt in der Datei davor stehen).
pub fn append_increment(base: &[u8], id: ObjectId, new_obj: &str, root: ObjectId, size: u32) -> Vec<u8> {
    let prev = {
        let t = String::from_utf8_lossy(base);
        let p = t.rfind("startxref").unwrap();
        t[p + 9..].trim().split_whitespace().next().unwrap().parse::<usize>().unwrap()
    };
    let mut out = base.to_vec();
    out.extend_from_slice(b"\n");
    let off = out.len();
    out.extend_from_slice(format!("{} {} obj\n{}\nendobj\n", id.0, id.1, new_obj).as_bytes());
    let xref = out.len();
    out.extend_from_slice(format!("xref\n{} 1\n{:010} {:05} n \ntrailer\n<< /Size {} /Root {} {} R /Prev {} >>\nstartxref\n{}\n%%EOF\n", id.0, off, id.1, size, root.0, root.1, prev, xref).as_bytes());
    out
}
