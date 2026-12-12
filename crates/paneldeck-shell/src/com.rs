//! COM-Hülle (nur Windows): `DllGetClassObject` → `IClassFactory` → `IExplorerCommand` (Gruppe „Paneldeck ▸“) mit
//! Unterbefehlen (`IEnumExplorerCommand`). Läuft im COM-Surrogat (`dllhost.exe`, Manifest `com:SurrogateServer`), nicht im
//! Explorer selbst – ein Fehler beendet nur das Surrogat.
//!
//! Achtung: Das Release-Profil des Workspaces hat `panic = "abort"`; hier deshalb kein `unwrap`, kein Indexieren ohne
//! Prüfung. Jeder Fehler wird zu einem HRESULT bzw. zu „verborgen“.

#![allow(non_snake_case)]

use crate::{Node, Spec};
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicUsize, Ordering};
use windows::Win32::Foundation::{CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_NOTIMPL, E_POINTER, S_FALSE, S_OK};
use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx, IClassFactory, IClassFactory_Impl, IServiceProvider};
use windows::Win32::System::Ole::{IObjectWithSite, IObjectWithSite_Impl};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW};
use windows::Win32::UI::Shell::{
    ECF_DEFAULT, ECF_HASSUBCOMMANDS, ECS_ENABLED, ECS_HIDDEN, IEnumExplorerCommand, IFolderView, IShellItem, IEnumExplorerCommand_Impl, IExplorerCommand, IExplorerCommand_Impl, IShellItemArray, SHStrDupW,
    SIGDN_FILESYSPATH,
};
use windows::core::{BOOL, GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR, Ref, Result, implement};

/// Registry-Schlüssel der Einträge (wie `paneldeck::ctxmenu::win11::SPEC_KEY`).
const SPEC_KEY: &str = r"Software\Paneldeck\ShellMenu";

/// [`crate::CLSID`] als GUID (Test: beide stimmen überein).
fn clsid() -> GUID {
    GUID::from_u128(0xB7D3F0A2_5C61_4E8B_A1D9_7F2E64C3B905)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Zeichenkette aus HKCU lesen.
fn reg_str(key: &str, name: &str) -> Option<String> {
    let k = wide(key);
    let n = wide(name);
    let mut buf = vec![0u16; 4096];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: Puffer und Länge (Bytes) passen zusammen; die Zeiger leben bis zum Ende des Aufrufs.
    let rc = unsafe { RegGetValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len)) };
    if rc.is_err() {
        return None;
    }
    let chars = (len as usize / 2).min(buf.len());
    let end = buf.get(..chars)?.iter().position(|&c| c == 0).unwrap_or(chars);
    Some(String::from_utf16_lossy(buf.get(..end)?))
}

/// Unterschlüssel von HKCU\<key> (Namen, sortiert).
fn reg_subkeys(key: &str) -> Vec<String> {
    let k = wide(key);
    let mut h = HKEY::default();
    // SAFETY: gültiger Schlüsselname; `h` wird nur bei Erfolg benutzt und danach geschlossen.
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), None, KEY_READ, &mut h) }.is_err() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut name = vec![0u16; 256];
    for i in 0..512u32 {
        let mut len = name.len() as u32;
        // SAFETY: `name` hat `len` Zeichen Platz.
        let rc = unsafe { RegEnumKeyExW(h, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None) };
        if rc.is_err() {
            break;
        }
        if let Some(n) = name.get(..len as usize) {
            out.push(String::from_utf16_lossy(n));
        }
    }
    // SAFETY: `h` wurde oben erfolgreich geöffnet.
    unsafe {
        let _ = RegCloseKey(h);
    }
    out.sort();
    out
}

/// Einträge aus der Registry (bei jedem Öffnen des Menüs neu).
fn load_spec() -> Option<Spec> {
    let names = reg_subkeys(SPEC_KEY);
    let items: Vec<(String, Box<dyn Fn(&str) -> Option<String>>)> = names
        .into_iter()
        .map(|n| {
            let key = format!(r"{SPEC_KEY}\{n}");
            (n, Box::new(move |v: &str| reg_str(&key, v)) as Box<dyn Fn(&str) -> Option<String>>)
        })
        .collect();
    Spec::read(&|v| reg_str(SPEC_KEY, v), &items)
}

/// Dateisystempfade der Auswahl (leer bei Hintergrund oder virtuellen Elementen).
fn paths_of(arr: Ref<IShellItemArray>) -> Vec<String> {
    let Some(arr) = arr.as_ref() else { return Vec::new() };
    let mut out = Vec::new();
    // SAFETY: COM-Aufrufe auf einer gültigen Schnittstelle; der von GetDisplayName gelieferte Puffer wird freigegeben.
    unsafe {
        let n = arr.GetCount().unwrap_or(0).min(10_000);
        for i in 0..n {
            let Ok(item) = arr.GetItemAt(i) else { return Vec::new() };
            let s = path_of(&item);
            if s.is_empty() {
                return Vec::new();
            }
            out.push(s);
        }
    }
    out
}

/// Dateisystempfad eines Elements (leer bei virtuellen Elementen).
fn path_of(item: &IShellItem) -> String {
    // SAFETY: gültige Schnittstelle; der Puffer von GetDisplayName wird freigegeben.
    unsafe {
        let Ok(p) = item.GetDisplayName(SIGDN_FILESYSPATH) else { return String::new() };
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const c_void));
        s
    }
}

/// Ordner der Ansicht, in der das Menü geöffnet wurde (Rechtsklick in den leeren Bereich: Explorer übergibt dann keine
/// Auswahl, nur die „Site“ – wie bei „Im Terminal öffnen“ von Windows Terminal: Site → `IServiceProvider` →
/// `IFolderView::GetFolder`).
fn folder_of_site(site: &IUnknown) -> Option<String> {
    // SAFETY: COM-Aufrufe auf gültigen Schnittstellen; Fehler werden zu `None`.
    unsafe {
        let sp: IServiceProvider = site.cast().ok()?;
        let view: IFolderView = sp.QueryService(&IFolderView::IID).ok()?;
        let folder: IShellItem = view.GetFolder().ok()?;
        Some(path_of(&folder)).filter(|p| !p.is_empty())
    }
}

fn is_dir(p: &str) -> bool {
    std::path::Path::new(p).is_dir()
}

fn dup(s: &str) -> Result<PWSTR> {
    let w = wide(s);
    // SAFETY: nullterminierte Zeichenkette; SHStrDupW legt eine Kopie mit CoTaskMemAlloc an (gibt der Aufrufer frei).
    unsafe { SHStrDupW(PCWSTR(w.as_ptr())) }
}

/// Programm und Rest einer Kommandozeile `"<exe>" <argumente…>` trennen.
fn split_program(line: &str) -> Option<(String, String)> {
    let line = line.trim_start();
    let rest = line.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some((rest.get(..end)?.to_string(), rest.get(end + 1..)?.trim_start().to_string()))
}

fn run(line: &str) {
    use std::os::windows::process::CommandExt;
    let Some((exe, args)) = split_program(line) else { return };
    let _ = std::process::Command::new(exe).raw_arg(args).spawn();
}

// ------------------------------------------------------------------------------------------------- Befehle

/// Gemeinsam für die Gruppe und ihre Unterbefehle: die Site (Ordneransicht) und die zuletzt gesehenen Pfade.
#[derive(Default)]
struct Shared {
    site: Mutex<Option<IUnknown>>,
    last: Mutex<Vec<String>>,
}

#[implement(IExplorerCommand, IObjectWithSite)]
struct Command {
    spec: Arc<Spec>,
    node: Option<Node>,
    shared: Arc<Shared>,
}

impl Command {
    /// Pfade der Auswahl; ohne Auswahl (Ordner-Hintergrund) der Ordner der Ansicht; Unterbefehle ohne beides nehmen,
    /// was die Gruppe zuletzt gesehen hat.
    fn paths(&self, a: Ref<IShellItemArray>) -> Vec<String> {
        let mut p = paths_of(a);
        if p.is_empty() {
            let site = self.shared.site.lock().ok().and_then(|s| s.clone());
            if let Some(f) = site.as_ref().and_then(folder_of_site) {
                p = vec![f];
            } else if self.node.is_some() {
                return self.shared.last.lock().map(|l| l.clone()).unwrap_or_default();
            }
        }
        if let Ok(mut l) = self.shared.last.lock() {
            l.clone_from(&p);
        }
        p
    }

    fn fits(&self, paths: &[String]) -> bool {
        match &self.node {
            None => !self.spec.visible(paths, &is_dir).is_empty(),
            Some(Node::Leaf(i)) => i.fits(paths, &is_dir),
            Some(Node::Group(_, items)) => items.iter().any(|i| i.fits(paths, &is_dir)),
        }
    }
}

impl IExplorerCommand_Impl for Command_Impl {
    fn GetTitle(&self, _a: Ref<IShellItemArray>) -> Result<PWSTR> {
        match &self.node {
            None => dup(&self.spec.title),
            Some(Node::Leaf(i)) => dup(&i.label),
            Some(Node::Group(g, _)) => dup(g),
        }
    }

    fn GetIcon(&self, _a: Ref<IShellItemArray>) -> Result<PWSTR> {
        match &self.node {
            None if !self.spec.icon.is_empty() => dup(&format!("{},0", self.spec.icon)),
            _ => Err(E_NOTIMPL.into()),
        }
    }

    fn GetToolTip(&self, _a: Ref<IShellItemArray>) -> Result<PWSTR> {
        Err(E_NOTIMPL.into())
    }

    fn GetCanonicalName(&self) -> Result<GUID> {
        match &self.node {
            None => Ok(clsid()),
            _ => Err(E_NOTIMPL.into()),
        }
    }

    fn GetState(&self, a: Ref<IShellItemArray>, _slow: BOOL) -> Result<u32> {
        let paths = self.paths(a);
        Ok(if self.fits(&paths) { ECS_ENABLED.0 as u32 } else { ECS_HIDDEN.0 as u32 })
    }

    fn Invoke(&self, a: Ref<IShellItemArray>, _ctx: Ref<IBindCtx>) -> Result<()> {
        let paths = self.paths(a);
        if let Some(Node::Leaf(i)) = &self.node
            && i.fits(&paths, &is_dir)
        {
            for line in i.invocations(&self.spec.command, &paths) {
                run(&line);
            }
        }
        Ok(())
    }

    fn GetFlags(&self) -> Result<u32> {
        Ok(match &self.node {
            Some(Node::Leaf(_)) => ECF_DEFAULT.0 as u32,
            _ => ECF_HASSUBCOMMANDS.0 as u32,
        })
    }

    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
        let nodes: Vec<Node> = match &self.node {
            None => self.spec.tree(),
            Some(Node::Group(_, items)) => items.iter().cloned().map(Node::Leaf).collect(),
            Some(Node::Leaf(_)) => return Err(E_NOTIMPL.into()),
        };
        let cmds: Vec<IExplorerCommand> = nodes.into_iter().map(|n| Command { spec: self.spec.clone(), node: Some(n), shared: self.shared.clone() }.into()).collect();
        Ok(Enum { cmds: Arc::new(cmds), pos: AtomicUsize::new(0) }.into())
    }
}

impl IObjectWithSite_Impl for Command_Impl {
    fn SetSite(&self, site: Ref<IUnknown>) -> Result<()> {
        if let Ok(mut s) = self.shared.site.lock() {
            *s = (*site).clone();
        }
        Ok(())
    }

    fn GetSite(&self, riid: *const GUID, ppv: *mut *mut c_void) -> Result<()> {
        if ppv.is_null() || riid.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: vom Aufrufer bereitgestellter Ausgabezeiger.
        unsafe { ppv.write(std::ptr::null_mut()) };
        let site = self.shared.site.lock().ok().and_then(|s| s.clone());
        match site {
            // SAFETY: `riid`/`ppv` vom Aufrufer.
            Some(s) => unsafe { s.query(riid, ppv).ok() },
            None => Err(E_FAIL.into()),
        }
    }
}

#[implement(IEnumExplorerCommand)]
struct Enum {
    cmds: Arc<Vec<IExplorerCommand>>,
    pos: AtomicUsize,
}

impl IEnumExplorerCommand_Impl for Enum_Impl {
    fn Next(&self, celt: u32, out: *mut Option<IExplorerCommand>, fetched: *mut u32) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let mut n = 0u32;
        while n < celt {
            let i = self.pos.fetch_add(1, Ordering::SeqCst);
            let Some(c) = self.cmds.get(i) else { break };
            // SAFETY: der Aufrufer stellt Platz für `celt` Einträge bereit.
            unsafe { out.add(n as usize).write(Some(c.clone())) };
            n += 1;
        }
        if !fetched.is_null() {
            // SAFETY: vom Aufrufer bereitgestellter Zähler.
            unsafe { fetched.write(n) };
        }
        if n == celt { S_OK } else { S_FALSE }
    }

    fn Skip(&self, celt: u32) -> Result<()> {
        self.pos.fetch_add(celt as usize, Ordering::SeqCst);
        Ok(())
    }

    fn Reset(&self) -> Result<()> {
        self.pos.store(0, Ordering::SeqCst);
        Ok(())
    }

    fn Clone(&self) -> Result<IEnumExplorerCommand> {
        Ok(Enum { cmds: self.cmds.clone(), pos: AtomicUsize::new(self.pos.load(Ordering::SeqCst)) }.into())
    }
}

// ------------------------------------------------------------------------------------------------- Fabrik

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, riid: *const GUID, ppv: *mut *mut c_void) -> Result<()> {
        if ppv.is_null() || riid.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: vom Aufrufer bereitgestellter Ausgabezeiger.
        unsafe { ppv.write(std::ptr::null_mut()) };
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        // Ohne lesbare Einträge gibt es eine leere Gruppe (immer verborgen).
        let spec = load_spec().unwrap_or(Spec { command: String::new(), title: "Paneldeck".into(), icon: String::new(), items: Vec::new() });
        let cmd: IExplorerCommand = Command { spec: Arc::new(spec), node: None, shared: Arc::default() }.into();
        // SAFETY: `riid`/`ppv` vom Aufrufer, QueryInterface setzt `ppv` nur bei Erfolg.
        unsafe { cmd.query(riid, ppv).ok() }
    }

    fn LockServer(&self, _lock: BOOL) -> Result<()> {
        Ok(())
    }
}

/// COM-Einstieg: Fabrik für [`crate::CLSID`].
///
/// # Safety
/// Aufruf nur durch COM mit gültigen Zeigern.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(rclsid: *const GUID, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    // SAFETY: Zeiger oben geprüft.
    unsafe {
        ppv.write(std::ptr::null_mut());
        if *rclsid != clsid() {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let f: IClassFactory = Factory.into();
        f.query(riid, ppv)
    }
}

/// Die DLL bleibt geladen, solange das Surrogat läuft (einfach und sicher).
#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_and_arguments() {
        assert_eq!(split_program(r#""C:\P q\paneldeck.exe" --ctx compare "a""#), Some((r"C:\P q\paneldeck.exe".into(), r#"--ctx compare "a""#.into())));
        assert_eq!(split_program("paneldeck.exe x"), None);
        assert_eq!(format!("{:?}", clsid()), crate::CLSID);
    }

    #[test]
    fn factory_hands_out_the_command_for_our_clsid_only() {
        let mut p: *mut c_void = std::ptr::null_mut();
        let other = GUID::from_u128(1);
        // SAFETY: gültige Zeiger.
        assert_eq!(unsafe { DllGetClassObject(&other, &IClassFactory::IID, &mut p) }, CLASS_E_CLASSNOTAVAILABLE);
        let c = clsid();
        // SAFETY: gültige Zeiger; das Ergebnis wird als IClassFactory übernommen und wieder freigegeben.
        assert_eq!(unsafe { DllGetClassObject(&c, &IClassFactory::IID, &mut p) }, S_OK);
        let f = unsafe { IClassFactory::from_raw(p) };
        // Ein Befehl ohne Einträge (oder mit fremden in HKCU) ist für eine leere Auswahl verborgen.
        let cmd = Command { spec: Arc::new(Spec { command: String::new(), title: "Paneldeck".into(), icon: String::new(), items: Vec::new() }), node: None, shared: Arc::default() };
        assert!(!cmd.fits(&[]));
        drop(f);
    }
}
