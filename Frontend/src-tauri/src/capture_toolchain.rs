//! Cadence Capture Tcl 工具链探测（本地离线，与在线建库无关）。
//! 从原 `lcsc::olb_builder` 中抽出，供系统环境检测与 Capture 交互复用。

use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

pub struct CaptureTclToolchain {
    pub cadence_root: PathBuf,
    pub tclsh_exe: PathBuf,
    pub db_dll: PathBuf,
    pub xsd_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PeArch {
    X86,
    X64,
}

fn detect_pe_arch(path: &Path) -> Option<PeArch> {
    let mut file = fs::File::open(path).ok()?;
    let mut dos = [0u8; 64];
    file.read_exact(&mut dos).ok()?;
    if &dos[0..2] != b"MZ" {
        return None;
    }
    let pe_offset = u32::from_le_bytes([dos[60], dos[61], dos[62], dos[63]]) as u64;
    file.seek(SeekFrom::Start(pe_offset)).ok()?;
    let mut pe_hdr = [0u8; 6];
    file.read_exact(&mut pe_hdr).ok()?;
    if &pe_hdr[0..4] != b"PE\0\0" {
        return None;
    }
    match u16::from_le_bytes([pe_hdr[4], pe_hdr[5]]) {
        0x8664 => Some(PeArch::X64),
        0x014c => Some(PeArch::X86),
        _ => None,
    }
}

fn pick_compatible_tcl_pair(
    tclsh_files: &[PathBuf],
    dll_files: &[PathBuf],
) -> Option<(PathBuf, PathBuf)> {
    let tclsh_with_arch: Vec<(&PathBuf, Option<PeArch>)> = tclsh_files
        .iter()
        .map(|p| (p, detect_pe_arch(p)))
        .collect();
    let dll_with_arch: Vec<(&PathBuf, Option<PeArch>)> =
        dll_files.iter().map(|p| (p, detect_pe_arch(p))).collect();

    // Pass 1: strict PE bitness match (x64+x64 for SPB 17.2+, x86+x86 for SPB 16.6)
    for (dll, dll_arch) in &dll_with_arch {
        let Some(da) = dll_arch else {
            continue;
        };
        if let Some((tclsh, _)) = tclsh_with_arch
            .iter()
            .find(|(_, ta)| ta.as_ref() == Some(da))
        {
            return Some(((*tclsh).clone(), (*dll).clone()));
        }
    }

    // Pass 2: fallback when PE headers are absent (e.g. non-PE stubs in unit tests),
    // still avoiding explicit bitness conflicts and preferring filename-consistent pairs.
    for (dll, dll_arch) in &dll_with_arch {
        let dll_is_64 = dll
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.to_ascii_lowercase().contains("64"))
            .unwrap_or(false);
        if let Some((tclsh, _)) = tclsh_with_arch.iter().find(|(tclsh, ta)| {
            if let (Some(da), Some(ta)) = (dll_arch, ta) {
                if da != ta {
                    return false;
                }
            }
            let tcl_is_84 = tclsh
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.to_ascii_lowercase().contains("84"))
                .unwrap_or(false);
            !(dll_is_64 && tcl_is_84)
        }) {
            return Some(((*tclsh).clone(), (*dll).clone()));
        }
    }

    None
}

pub fn locate_capture_tcl_toolchain(cadence_root: &Path) -> Option<CaptureTclToolchain> {
    // Ordered to support both SPB 17.2+ (64-bit Tcl 8.6) and SPB 16.6 (32-bit Tcl 8.4).
    // Deliberately excludes ancient tclsh80.exe bundled in tools/tcltk/tcl/bin.
    let tclsh_candidates = [
        cadence_root.join("tools").join("bin").join("tclsh.exe"),
        cadence_root.join("tools").join("bin").join("tclsh86.exe"),
        cadence_root.join("tools").join("bin").join("tclsh84.exe"),
        cadence_root
            .join("tools")
            .join("tcltk")
            .join("8.4")
            .join("bin")
            .join("tclsh84.exe"),
        cadence_root
            .join("tools")
            .join("tcltk")
            .join("8.4")
            .join("bin")
            .join("tclsh.exe"),
        cadence_root
            .join("tools")
            .join("tcltk")
            .join("bin")
            .join("tclsh84.exe"),
        cadence_root
            .join("tools")
            .join("tcltk")
            .join("bin")
            .join("tclsh.exe"),
        cadence_root
            .join("tools")
            .join("tcltk")
            .join("tcl")
            .join("bin")
            .join("tclsh.exe"),
        cadence_root
            .join("tools")
            .join("tcltk")
            .join("tcl")
            .join("bin")
            .join("tclsh84.exe"),
        cadence_root.join("tcltk").join("bin").join("tclsh.exe"),
        cadence_root.join("tcltk").join("bin").join("tclsh84.exe"),
    ];
    let existing_tclsh: Vec<PathBuf> = tclsh_candidates
        .into_iter()
        .filter(|p| p.is_file())
        .collect();
    if existing_tclsh.is_empty() {
        return None;
    }

    let dll_candidates = [
        cadence_root
            .join("tools")
            .join("bin")
            .join("orDb_Dll_Tcl64.dll"),
        cadence_root
            .join("tools")
            .join("capture")
            .join("orDb_Dll_Tcl64.dll"),
        cadence_root
            .join("tools")
            .join("capture")
            .join("orDb_Dll_Tcl.dll"),
        cadence_root
            .join("tools")
            .join("bin")
            .join("orDb_Dll_Tcl.dll"),
    ];
    let existing_dlls: Vec<PathBuf> = dll_candidates
        .into_iter()
        .filter(|p| p.is_file())
        .collect();
    if existing_dlls.is_empty() {
        return None;
    }

    let (tclsh_exe, db_dll) = pick_compatible_tcl_pair(&existing_tclsh, &existing_dlls)?;

    let xsd_candidates = [
        cadence_root
            .join("tools")
            .join("capture")
            .join("tclscripts")
            .join("capDB")
            .join("olb.xsd"),
        cadence_root.join("tools").join("capture").join("olb.xsd"),
    ];
    let xsd_path = xsd_candidates.into_iter().find(|p| p.is_file());

    Some(CaptureTclToolchain {
        cadence_root: cadence_root.to_path_buf(),
        tclsh_exe,
        db_dll,
        xsd_path,
    })
}
