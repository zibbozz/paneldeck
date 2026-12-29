//! File system details that differ between systems.

/// Open the file so that others may only read it while the handle is open (no writing, renaming or deleting).
/// Windows: share mode `FILE_SHARE_READ`. Elsewhere there are no mandatory share modes; nothing changes.
pub fn deny_write_share(o: &mut std::fs::OpenOptions) {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x1;
        o.share_mode(FILE_SHARE_READ);
    }
    #[cfg(not(windows))]
    let _ = o;
}

/// Is the entry a reparse point (junction, mount point, symbolic link of any kind)? Symbolic links in the sense of
/// `FileType::is_symlink` are checked by the caller; this adds the Windows-only kinds. Always `false` elsewhere.
pub fn is_reparse_point(m: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(not(windows))]
    {
        let _ = m;
        false
    }
}

/// Does this platform have drive letters (`C:` …)? Only then `drive_type` answers.
pub const DRIVE_LETTERS: bool = cfg!(windows);

/// Type of the drive with this letter (`GetDriveTypeW` of `<letter>:\\`: 2 = removable, 3 = fixed, 4 = network, 5 = CD,
/// 6 = RAM disk, 0/1 = unknown/no drive). The query itself does not touch the network. `None` without drive letters.
pub fn drive_type(letter: char) -> Option<u32> {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetDriveTypeW(root: *const u16) -> u32;
        }
        let root: Vec<u16> = format!("{letter}:\\").encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: nullterminierter Pfad, der während des Aufrufs lebt.
        Some(unsafe { GetDriveTypeW(root.as_ptr()) })
    }
    #[cfg(not(windows))]
    {
        let _ = letter;
        None
    }
}

/// Free bytes for the current user on the drive of `dir` (`GetDiskFreeSpaceExW`; quota-aware). `None` if unknown (other
/// platforms, error) – callers then go ahead (the write itself still fails cleanly).
pub fn free_space(dir: &std::path::Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetDiskFreeSpaceExW(dir: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32;
        }
        let w: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        // SAFETY: nullterminierter Pfad und drei gültige Ausgabezeiger, die während des Aufrufs leben.
        let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) };
        (ok != 0).then_some(avail)
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        None
    }
}

/// Where a drive letter points (#421): the remote name of a network drive (`WNetGetConnectionW`, e.g.
/// `\\wsl.localhost\Ubuntu` or `\\server\share`, also for a remembered connection that is not connected right now),
/// else the DOS device target (`QueryDosDeviceW`; for a `subst` drive e.g. `\??\C:\x` or `\??\UNC\wsl$\Ubuntu\x`).
/// Both read local tables of Windows only: the network and the drive itself are never touched. `None` without drive
/// letters or when the letter is unknown.
pub fn drive_target(letter: char) -> Option<String> {
    #[cfg(windows)]
    {
        #[link(name = "mpr")]
        unsafe extern "system" {
            fn WNetGetConnectionW(local: *const u16, remote: *mut u16, len: *mut u32) -> u32;
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn QueryDosDeviceW(name: *const u16, target: *mut u16, max: u32) -> u32;
        }
        const NO_ERROR: u32 = 0;
        const ERROR_CONNECTION_UNAVAIL: u32 = 1201;
        if !letter.is_ascii_alphabetic() {
            return None;
        }
        let name: Vec<u16> = format!("{letter}:").encode_utf16().chain(std::iter::once(0)).collect();
        let mut buf = vec![0u16; 2048];
        let first = |b: &[u16]| {
            let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
            Some(String::from_utf16_lossy(&b[..n])).filter(|s| !s.is_empty())
        };
        let mut len = buf.len() as u32;
        // SAFETY: nullterminierter Name; Puffer und Länge (in Zeichen) leben während des Aufrufs.
        let r = unsafe { WNetGetConnectionW(name.as_ptr(), buf.as_mut_ptr(), &mut len) };
        if r == NO_ERROR || r == ERROR_CONNECTION_UNAVAIL {
            if let Some(s) = first(&buf) {
                return Some(s);
            }
        }
        buf.iter_mut().for_each(|c| *c = 0);
        // SAFETY: wie oben; die Länge ist die des Puffers in Zeichen.
        let n = unsafe { QueryDosDeviceW(name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if n == 0 || n > buf.len() {
            return None;
        }
        // Mehrfach-Zeichenkette: der erste Eintrag ist das aktuelle Ziel.
        first(&buf[..n])
    }
    #[cfg(not(windows))]
    {
        let _ = letter;
        None
    }
}

/// Replace `target` by `replacement` (same folder) in one step, for atomic saving. Windows: `ReplaceFileW` when the
/// target exists (keeps attributes such as hidden, the ACL and the creation time of the target), else a move.
/// Elsewhere: `rename` (atomic on the same file system; the caller copies the permissions beforehand).
pub fn replace_file(replacement: &std::path::Path, target: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn ReplaceFileW(
                replaced: *const u16,
                replacement: *const u16,
                backup: *const u16,
                flags: u32,
                exclude: *mut core::ffi::c_void,
                reserved: *mut core::ffi::c_void,
            ) -> i32;
        }
        const REPLACEFILE_IGNORE_MERGE_ERRORS: u32 = 0x2;
        if target.exists() {
            let w = |p: &std::path::Path| -> Vec<u16> { p.as_os_str().encode_wide().chain(std::iter::once(0)).collect() };
            let (t, r) = (w(target), w(replacement));
            // SAFETY: beide Pfade sind nullterminiert und leben während des Aufrufs; keine Sicherung, keine Reserven.
            let ok = unsafe {
                ReplaceFileW(t.as_ptr(), r.as_ptr(), std::ptr::null(), REPLACEFILE_IGNORE_MERGE_ERRORS, std::ptr::null_mut(), std::ptr::null_mut())
            };
            if ok != 0 {
                return Ok(());
            }
            // Fällt z. B. auf FAT-Laufwerken oder bei fehlenden Rechten auf die Attribute aus: normales Umbenennen.
        }
        std::fs::rename(replacement, target)
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(replacement, target)
    }
}

/// File version of a Windows program/library from its version resource (`GetFileVersionInfoW`, `VS_FIXEDFILEINFO`), e.g.
/// `[32, 0, 15, 6094]` for an NVIDIA driver DLL (#482: `nvcuda.dll`). Only reads the resource: the file is not loaded as code,
/// no admin rights needed. `None` on other platforms, without a version resource or on errors.
pub fn file_version(path: &std::path::Path) -> Option<[u16; 4]> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "version")]
        unsafe extern "system" {
            fn GetFileVersionInfoSizeW(name: *const u16, handle: *mut u32) -> u32;
            fn GetFileVersionInfoW(name: *const u16, handle: u32, len: u32, data: *mut std::ffi::c_void) -> i32;
            fn VerQueryValueW(block: *const std::ffi::c_void, sub: *const u16, buf: *mut *mut std::ffi::c_void, len: *mut u32) -> i32;
        }
        let w: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let mut handle = 0u32;
        // SAFETY: nullterminierter Pfad, gültiger Ausgabezeiger.
        let size = unsafe { GetFileVersionInfoSizeW(w.as_ptr(), &mut handle) };
        if size == 0 || size > (16 << 20) {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        // SAFETY: Puffer mit genau `size` Bytes, lebt während des Aufrufs.
        if unsafe { GetFileVersionInfoW(w.as_ptr(), 0, size, data.as_mut_ptr().cast()) } == 0 {
            return None;
        }
        let root: Vec<u16> = "\\".encode_utf16().chain(std::iter::once(0)).collect();
        let mut p: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        // SAFETY: `data` ist der eben gelesene Versionsblock; `p` zeigt danach in diesen Block (oder bleibt null).
        if unsafe { VerQueryValueW(data.as_ptr().cast(), root.as_ptr(), &mut p, &mut len) } == 0 || p.is_null() || (len as usize) < 16 {
            return None;
        }
        let base = data.as_ptr() as usize;
        let off = (p as usize).checked_sub(base)?;
        let fixed = data.get(off..off + 16)?;
        let u = |i: usize| u32::from_le_bytes([fixed[i], fixed[i + 1], fixed[i + 2], fixed[i + 3]]);
        // VS_FIXEDFILEINFO: dwSignature 0xFEEF04BD, dwStrucVersion, dwFileVersionMS, dwFileVersionLS
        if u(0) != 0xFEEF_04BD {
            return None;
        }
        let (ms, ls) = (u(8), u(12));
        Some([(ms >> 16) as u16, ms as u16, (ls >> 16) as u16, ls as u16])
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}
