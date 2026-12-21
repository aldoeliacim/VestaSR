#![cfg_attr(windows, windows_subsystem = "windows")]

// Vesta SR Loader: a small window that installs Vesta SR into a game - install.ps1's job without PowerShell - in place
// of its FSR or of its XeSS (libxess.dll, for games whose FSR can't be reached).
//   Pick the game's folder (or one of the Steam games found), and it looks below it for the FidelityFX DLLs games load:
// amd_fidelityfx_dx12.dll (FidelityFX SDK 1.1, FSR 3.1), amd_fidelityfx_loader_dx12.dll (SDK 2.x), amd_fidelityfx_vk.dll
// (FSR 3.1 on Vulkan) and amd_fidelityfx_upscaler_dx12.dll where the folder has neither of the first two (an SDK 2.x game
// with the loader built into its executable: it loads the upscaler by name). Installing does what install.ps1 does:
// AMD's file (checked for AMD's signature) backed up to <folder>\vesta-backup\ with its SHA-256, copied to
// <name>.orig.dll (what Vesta SR hands frame generation and the FSR toggle to) and replaced by Vesta SR; vesta.ini next
// to it (kept if already there). Restoring does what uninstall.ps1 does. The two are interchangeable with the scripts.
//   XeSS: the game's libxess.dll (checked for Intel's signature, and for exports Vesta SR's proxy forwards all of) backed
// up the same way and kept as libxess_orig.dll, which the proxy creates XeSS's contexts with - only its D3D12 execute
// runs Vesta SR.
//   Vesta SR's DLL and the default vesta.ini: next to this executable, else in ..\target\release\ (a build) and ..\.
// Built as a Win32 GUI (no GUI crate: the windows crate's raw Win32 bindings), so it is a windows-subsystem app and a
// no-op on other targets.

#[cfg(not(windows))]
fn main() {
    println!("vesta-loader is the Windows loader app for Vesta SR: build it on Windows with `cargo build --release --bin vesta-loader`.");
}

#[cfg(windows)]
fn main() {
    loader::run();
}

#[cfg(windows)]
mod loader {
    use std::collections::HashSet;
    use std::ffi::c_void;
    use std::fs;
    use std::path::Path;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, OnceLock};

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{
        CloseHandle, COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, Ellipse, EndPaint,
        FillRect, GetStockObject, InvalidateRect, LineTo, MoveToEx, RoundRect, SelectObject, SetBkColor, SetBkMode,
        SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CENTER, DT_END_ELLIPSIS,
        DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, FW_NORMAL, HOLLOW_BRUSH, HBRUSH, HDC, HFONT,
        HGDIOBJ, HPEN, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_NULL, PS_SOLID, TRANSPARENT, DRAW_TEXT_FORMAT, UpdateWindow,
    };
    use windows::Win32::Security::Cryptography::{
        CertCloseStore, CertEnumCertificatesInStore, CertGetNameStringW, CryptMsgClose, CryptMsgGetParam,
        CryptQueryObject, CERT_CONTEXT, CERT_NAME_SIMPLE_DISPLAY_TYPE, CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
        CERT_QUERY_FORMAT_FLAG_BINARY, CERT_QUERY_OBJECT_FILE, CMSG_SIGNER_INFO, CMSG_SIGNER_INFO_PARAM, HCERTSTORE,
    };
    use windows::Win32::Security::WinTrust::{
        WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
        WTD_CHOICE_FILE, WTD_REVOCATION_CHECK_NONE, WTD_REVOKE_NONE, WTD_STATEACTION_IGNORE, WTD_UI_NONE,
    };
    use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows::Win32::Storage::FileSystem::{
        GetFileAttributesW, GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
        FILE_ATTRIBUTE_REPARSE_POINT, INVALID_FILE_ATTRIBUTES,
    };
    use windows::Win32::System::Com::{
        CoInitializeEx, CoTaskMemFree, COINIT, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::Win32::UI::Controls::{
        DRAWITEMSTRUCT, EM_REPLACESEL, EM_SCROLLCARET, EM_SETSEL, MEASUREITEMSTRUCT, ODS_DISABLED, ODS_GRAYED,
        ODS_SELECTED, ODT_BUTTON, ODT_LISTBOX,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        EnableWindow, ReleaseCapture, SetCapture, SetFocus, VK_LEFT, VK_RIGHT,
    };
    use windows::Win32::UI::Shell::{
        SHBrowseForFolderW, SHGetPathFromIDListW, ShellExecuteW, BROWSEINFOW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AdjustWindowRectEx, CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GetClientRect, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetMessageW, IsChild,
        IsDialogMessageW, LoadCursorW, LoadIconW, MessageBoxW, MoveWindow, PostMessageW, PostQuitMessage,
        RegisterClassExW, SendMessageW, SetForegroundWindow, SetProcessDPIAware, SetWindowLongPtrW, SetWindowPos,
        SetWindowTextW, ShowWindow, TranslateMessage, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL,
        CBN_SELCHANGE, CBS_DROPDOWNLIST, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, DLGC_WANTARROWS, ES_AUTOHSCROLL, ES_AUTOVSCROLL,
        ES_MULTILINE, ES_READONLY, GWLP_USERDATA, GWLP_WNDPROC, HMENU, IDC_ARROW, IDI_APPLICATION, IDYES,
        LB_ADDSTRING, LB_GETCURSEL, LB_ITEMFROMPOINT, LB_RESETCONTENT, LB_SETITEMDATA, LB_SETITEMHEIGHT, LBN_SELCHANGE,
        LBS_HASSTRINGS, LBS_NOTIFY,
        LBS_OWNERDRAWFIXED, MB_ICONQUESTION, MB_YESNO, MSG, SW_HIDE, SW_SHOW, SW_SHOWNORMAL, WINDOW_EX_STYLE,
        WINDOW_STYLE, WNDCLASSEXW, WNDCLASS_STYLES, WNDPROC, WS_BORDER, WS_CAPTION, WS_CHILD, WS_OVERLAPPEDWINDOW,
        WS_POPUP, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL, SWP_NOSIZE, SWP_NOZORDER, WM_APP, WM_CLOSE,
        WM_COMMAND, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DRAWITEM, WM_GETDLGCODE,
        WM_GETMINMAXINFO, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MEASUREITEM, WM_MOUSEMOVE,
        WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_SETFOCUS, WM_SETFONT, WM_SIZE, MINMAXINFO,
    };

    // ---------------------------------------------------------------- names, colors, ids

    const DX12: &str = "amd_fidelityfx_dx12.dll";
    const LOADER: &str = "amd_fidelityfx_loader_dx12.dll";
    const VK: &str = "amd_fidelityfx_vk.dll";
    const UPSCALER: &str = "amd_fidelityfx_upscaler_dx12.dll";
    const ALL: [&str; 4] = [DX12, LOADER, VK, UPSCALER];
    const XESS: &str = "libxess.dll";
    const XESS_ORIG: &str = "libxess_orig.dll";
    const RESTORABLE: [&str; 5] = [DX12, LOADER, VK, UPSCALER, XESS];
    const BACKUP: &str = "vesta-backup";
    const INI: &str = "vesta.ini";
    const LOG: &str = "vesta.log";
    const NAME: &str = "Vesta SR";
    const NAME_VERSION: &str = "Vesta SR "; // (the version marker in Vesta SR's DLL: "Vesta SR 0.1.0")
    const CUSTOM_PROVIDER: &str = "Vesta SR"; // (its folder under OptiScaler's custom\)
    const INI_SECTION: &str = "[vesta]";

    const SHARPNESS: [f32; 5] = [0.2, 0.4, 0.6, 0.8, 1.0];
    const FRAME_WEIGHT: [f32; 5] = [1.0, 1.5, 2.0, 2.5, 3.0];

    const fn rgb(r: u8, g: u8, b: u8) -> u32 {
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }
    const C_BACK: u32 = rgb(24, 25, 28);
    const C_SURFACE: u32 = rgb(32, 34, 38);
    const C_HEADER: u32 = rgb(40, 42, 47);
    const C_BORDER: u32 = rgb(56, 59, 66);
    const C_TEXT: u32 = rgb(232, 234, 237);
    const C_MUTED: u32 = rgb(148, 154, 164);
    const C_FAINT: u32 = rgb(100, 105, 114);
    const C_SELECTION: u32 = rgb(36, 54, 88);
    const C_ACCENT: u32 = rgb(37, 99, 235);
    const C_ACCENT_HOVER: u32 = rgb(59, 122, 246);
    const C_ACCENT_DOWN: u32 = rgb(29, 78, 216);
    const C_ACCENT_OFF: u32 = rgb(42, 52, 74);
    const C_OUTPUT: u32 = rgb(20, 21, 24);
    const C_BLUE: u32 = rgb(96, 165, 250);
    const C_WHITE: u32 = rgb(255, 255, 255);

    const ID_GAMES: i32 = 100;
    const ID_FOLDER: i32 = 101;
    const ID_BROWSE: i32 = 102;
    const ID_SCAN: i32 = 103;
    const ID_LIST: i32 = 104;
    const ID_OUTPUT: i32 = 105;
    const ID_INSTALL: i32 = 106;
    const ID_RESTORE: i32 = 107;
    const ID_SETTINGS: i32 = 108;
    const ID_LOGBTN: i32 = 109;
    const ID_OPEN: i32 = 110;
    const ID_OPTI: i32 = 111;
    const ID_FSR: i32 = 112;
    const ID_XESS: i32 = 113;

    const ID_SAVE: i32 = 200;
    const ID_CANCEL: i32 = 201;
    const ID_RAW: i32 = 202;
    const CMD_IDOK: i32 = 1; // (Enter in an edit: WM_COMMAND's IDOK)
    const CMD_IDCANCEL: i32 = 2;

    const WM_SCAN_DONE: u32 = WM_APP + 1;
    const WM_SLIDER_CHANGED: u32 = WM_APP + 2;
    const ROW_H: i32 = 28;
    const XL: i32 = 100; // (the controls' left edge: the captions sit at the window's padding)

    // ---------------------------------------------------------------- small helpers

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    fn pcw(s: &[u16]) -> PCWSTR {
        PCWSTR::from_raw(s.as_ptr())
    }
    fn join(a: &str, b: &str) -> String {
        if a.ends_with('\\') || a.ends_with('/') {
            format!("{}{}", a, b)
        } else if a.is_empty() {
            b.to_string()
        } else {
            format!("{}\\{}", a, b)
        }
    }
    fn file_name(p: &str) -> String {
        Path::new(p)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
    fn parent_dir(p: &str) -> String {
        Path::new(p)
            .parent()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
    fn stem(p: &str) -> String {
        Path::new(p)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
    fn is_file(p: &str) -> bool {
        Path::new(p).is_file()
    }
    fn is_dir(p: &str) -> bool {
        Path::new(p).is_dir()
    }
    fn eq_ci(a: &str, b: &str) -> bool {
        a.eq_ignore_ascii_case(b)
    }
    fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: r, bottom: b }
    }

    fn read_text(path: &str) -> std::io::Result<String> {
        let bytes = fs::read(path)?;
        let body = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) { &bytes[3..] } else { &bytes[..] };
        Ok(String::from_utf8_lossy(body).into_owned())
    }

    fn read_lines(path: &str) -> std::io::Result<Vec<String>> {
        let text = read_text(path)?;
        let mut out: Vec<String> = Vec::new();
        let mut cur = String::new();
        for ch in text.chars() {
            if ch == '\n' {
                if cur.ends_with('\r') {
                    cur.pop();
                }
                out.push(std::mem::take(&mut cur));
            } else {
                cur.push(ch);
            }
        }
        if !cur.is_empty() {
            if cur.ends_with('\r') {
                cur.pop();
            }
            out.push(cur);
        }
        Ok(out)
    }

    fn write_lines(path: &str, lines: &[String]) -> std::io::Result<()> {
        let mut s = String::new();
        for l in lines {
            s.push_str(l);
            s.push_str("\r\n");
        }
        fs::write(path, s.as_bytes())
    }

    // a copy beside the target, then a rename over it: never a half-written library
    fn copy_over(src: &str, dst: &str) -> std::io::Result<()> {
        let tmp = format!("{}.vesta-new.{}", dst, std::process::id());
        let r = fs::copy(src, &tmp).and_then(|_| fs::rename(&tmp, dst));
        if r.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        r
    }

    // ---------------------------------------------------------------- SHA-256

    fn sha256_hex(data: &[u8]) -> String {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
            0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
            0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
            0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
            0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
            0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
            0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
        ];
        let mut h: [u32; 8] = [
            0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
        ];
        let mut msg = data.to_vec();
        let bitlen = (data.len() as u64).wrapping_mul(8);
        msg.push(0x80);
        while msg.len() % 64 != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&bitlen.to_be_bytes());
        let mut wv = [0u32; 64];
        for chunk in msg.chunks(64) {
            for i in 0..16 {
                wv[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
            }
            for i in 16..64 {
                let s0 = wv[i - 15].rotate_right(7) ^ wv[i - 15].rotate_right(18) ^ (wv[i - 15] >> 3);
                let s1 = wv[i - 2].rotate_right(17) ^ wv[i - 2].rotate_right(19) ^ (wv[i - 2] >> 10);
                wv[i] = wv[i - 16].wrapping_add(s0).wrapping_add(wv[i - 7]).wrapping_add(s1);
            }
            let mut a = h[0];
            let (mut b, mut c, mut d, mut e, mut f, mut g, mut hh) = (h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
            for i in 0..64 {
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let ch = (e & f) ^ ((!e) & g);
                let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(wv[i]);
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let maj = (a & b) ^ (a & c) ^ (b & c);
                let t2 = s0.wrapping_add(maj);
                hh = g;
                g = f;
                f = e;
                e = d.wrapping_add(t1);
                d = c;
                c = b;
                b = a;
                a = t1.wrapping_add(t2);
            }
            h[0] = h[0].wrapping_add(a);
            h[1] = h[1].wrapping_add(b);
            h[2] = h[2].wrapping_add(c);
            h[3] = h[3].wrapping_add(d);
            h[4] = h[4].wrapping_add(e);
            h[5] = h[5].wrapping_add(f);
            h[6] = h[6].wrapping_add(g);
            h[7] = h[7].wrapping_add(hh);
        }
        let mut s = String::new();
        for x in h.iter() {
            s.push_str(&format!("{:08X}", x));
        }
        s
    }

    fn sha256_file(path: &str) -> std::io::Result<String> {
        Ok(sha256_hex(&fs::read(path)?))
    }

    // ---------------------------------------------------------------- the DLLs' names and identities

    fn orig_path(folder: &str, name: &str) -> String {
        // (the XeSS proxy's forwarders name libxess_orig.dll)
        if name == XESS {
            join(folder, XESS_ORIG)
        } else {
            join(folder, &format!("{}.orig.dll", stem(name)))
        }
    }

    /// The vendor a DLL of that name is signed by.
    fn vendor(name: &str) -> &'static str {
        if name == XESS {
            "Intel Corporation"
        } else {
            "Advanced Micro Devices"
        }
    }

    #[derive(Clone, Default)]
    struct VerInfo {
        product_name: String,
        product_version: String,
        file_version: String,
        major: i32,
    }

    unsafe fn ver_info(path: &str) -> Option<VerInfo> {
        let p = w(path);
        let size = GetFileVersionInfoSizeW(pcw(&p), None);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        GetFileVersionInfoW(pcw(&p), None, size, buf.as_mut_ptr() as *mut c_void).ok()?;
        let mut trans: *mut c_void = null_mut();
        let mut tlen: u32 = 0;
        let sub = w("\\VarFileInfo\\Translation");
        if !VerQueryValueW(buf.as_ptr() as *const c_void, pcw(&sub), &mut trans, &mut tlen).as_bool()
            || (tlen as usize) < 4
            || trans.is_null()
        {
            return None;
        }
        let lang = *(trans as *const u16);
        let cp = *((trans as *const u16).add(1));
        let get = |key: &str| -> String {
            let q = w(&format!("\\StringFileInfo\\{:04x}{:04x}\\{}", lang, cp, key));
            let mut ptr: *mut c_void = null_mut();
            let mut len: u32 = 0;
            unsafe {
                if VerQueryValueW(buf.as_ptr() as *const c_void, pcw(&q), &mut ptr, &mut len).as_bool()
                    && !ptr.is_null()
                    && len > 0
                {
                    let n = (len as usize).min(4096);
                    let sl = std::slice::from_raw_parts(ptr as *const u16, n);
                    let end = sl.iter().position(|&c| c == 0).unwrap_or(sl.len());
                    return String::from_utf16_lossy(&sl[..end]);
                }
            }
            String::new()
        };
        let product_name = get("ProductName");
        let product_version = get("ProductVersion");
        let file_version = get("FileVersion");
        let major = get("FileMajorPart").trim().parse::<i32>().unwrap_or(0);
        Some(VerInfo { product_name, product_version, file_version, major })
    }

    /// The vendor's name and version of a DLL: "AMD's FSR 3.1.5", "Intel's XeSS 2.0.1".
    fn vendor_version(path: &str) -> String {
        let name = file_name(path);
        let what = if name == XESS {
            "Intel's XeSS"
        } else if name.eq_ignore_ascii_case(LOADER) {
            "AMD's FidelityFX loader"
        } else if name.eq_ignore_ascii_case(UPSCALER) {
            "AMD's FSR upscaler"
        } else {
            "AMD's FSR"
        };
        let v = unsafe { ver_info(path) }.map(|i| i.product_version).unwrap_or_default();
        if v.is_empty() {
            what.to_string()
        } else {
            format!("{} {}", what, v)
        }
    }

    /// "Vesta SR 0.1.0" where the file carries it (Vesta SR's version name), or None.
    fn vesta_version(path: &str) -> Option<String> {
        let md = fs::metadata(path).ok()?;
        if !md.is_file() || md.len() > 16 << 20 {
            return None;
        }
        let data = fs::read(path).ok()?;
        let needle = NAME_VERSION.as_bytes();
        if data.len() < needle.len() {
            return None;
        }
        for i in 0..=(data.len() - needle.len()) {
            if &data[i..i + needle.len()] == needle {
                if let Some(v) = parse_version(&data[i + needle.len()..]) {
                    return Some(format!("{}{}", NAME_VERSION, v));
                }
            }
        }
        None
    }

    /// digits.digits.digits at the start of `b`.
    fn parse_version(b: &[u8]) -> Option<String> {
        let mut i = 0usize;
        for part in 0..3 {
            let start = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            if i == start || i - start > 9 {
                return None;
            }
            if part < 2 {
                if i >= b.len() || b[i] != b'.' {
                    return None;
                }
                i += 1;
            }
        }
        Some(String::from_utf8_lossy(&b[..i]).into_owned())
    }

    /// A PE DLL's exported names.
    fn pe_exports(path: &str) -> Option<HashSet<String>> {
        let d = fs::read(path).ok()?;
        let rd32 = |o: usize| -> Option<u32> {
            if o.checked_add(4)? <= d.len() {
                Some(u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]))
            } else {
                None
            }
        };
        let rd16 = |o: usize| -> Option<u16> {
            if o.checked_add(2)? <= d.len() {
                Some(u16::from_le_bytes([d[o], d[o + 1]]))
            } else {
                None
            }
        };
        if d.len() < 0x40 || &d[0..2] != b"MZ" {
            return None;
        }
        let pe = rd32(0x3c)? as usize;
        let sections = rd16(pe.checked_add(6)?)? as usize;
        let opt = pe.checked_add(24)?;
        let magic = rd16(opt)?;
        let dirs = opt + if magic == 0x20b { 112 } else { 96 };
        let sec = opt + rd16(pe.checked_add(20)?)? as usize;
        let at = |rva: u32| -> Option<usize> {
            for i in 0..sections {
                let h = sec.checked_add(40 * i)?;
                let vs = rd32(h.checked_add(8)?)?;
                let va = rd32(h.checked_add(12)?)?;
                let rs = rd32(h.checked_add(16)?)?;
                let raw = rd32(h.checked_add(20)?)?;
                if rva >= va && (rva as u64) < (va as u64) + vs.max(rs) as u64 {
                    return Some((rva - va + raw) as usize);
                }
            }
            None
        };
        let export_rva = rd32(dirs)?;
        let mut names = HashSet::new();
        if export_rva == 0 {
            return Some(names);
        }
        let e = at(export_rva)?;
        let count = rd32(e.checked_add(24)?)? as usize;
        let table = at(rd32(e.checked_add(32)?)?)?;
        for i in 0..count.min(65536) {
            let p = match at(rd32(table.checked_add(4 * i)?)?) {
                Some(p) if p < d.len() => p,
                _ => return None,
            };
            let end = d[p..].iter().position(|&c| c == 0).map(|k| p + k).unwrap_or(d.len());
            names.insert(String::from_utf8_lossy(&d[p..end]).into_owned());
        }
        Some(names)
    }

    // ---------------------------------------------------------------- the vendor's signature (Authenticode)

    /// True when `path` carries a valid Authenticode signature whose signer's certificate names `vendor`.
    fn signed_by(path: &str, vendor: &str) -> bool {
        unsafe {
            let wp = w(path);
            let mut fi = WINTRUST_FILE_INFO {
                cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
                pcwszFilePath: pcw(&wp),
                ..Default::default()
            };
            let mut d = WINTRUST_DATA {
                cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
                dwUIChoice: WTD_UI_NONE,
                fdwRevocationChecks: WTD_REVOKE_NONE,
                dwUnionChoice: WTD_CHOICE_FILE,
                Anonymous: WINTRUST_DATA_0 { pFile: &mut fi },
                dwStateAction: WTD_STATEACTION_IGNORE,
                dwProvFlags: WTD_REVOCATION_CHECK_NONE,
                ..Default::default()
            };
            let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
            if WinVerifyTrust(HWND::default(), &mut action, &mut d as *mut WINTRUST_DATA as *mut c_void) != 0 {
                return false;
            }
            // (the signer's certificate: its subject names the vendor)
            let mut store = HCERTSTORE::default();
            let mut msg: *mut c_void = null_mut();
            if CryptQueryObject(
                CERT_QUERY_OBJECT_FILE,
                wp.as_ptr() as *const c_void,
                CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
                CERT_QUERY_FORMAT_FLAG_BINARY,
                0,
                None,
                None,
                None,
                Some(&mut store),
                Some(&mut msg),
                None,
            )
            .is_err()
            {
                return false;
            }
            let mut sz: u32 = 0;
            if CryptMsgGetParam(msg, CMSG_SIGNER_INFO_PARAM, 0, None, &mut sz).is_err() || sz == 0 {
                let _ = CryptMsgClose(Some(msg));
                return false;
            }
            let mut buf = vec![0u8; sz as usize];
            if CryptMsgGetParam(msg, CMSG_SIGNER_INFO_PARAM, 0, Some(buf.as_mut_ptr() as *mut c_void), &mut sz)
                .is_err()
            {
                let _ = CryptMsgClose(Some(msg));
                return false;
            }
            let si = &*(buf.as_ptr() as *const CMSG_SIGNER_INFO);
            let mut certs: Vec<(Vec<u8>, String)> = Vec::new();
            let mut prev: *mut CERT_CONTEXT = null_mut();
            loop {
                let cert = CertEnumCertificatesInStore(store, Some(prev));
                if cert.is_null() {
                    break;
                }
                prev = cert;
                let info = &*(*cert).pCertInfo;
                let sn = &info.SerialNumber;
                let serial = if !sn.pbData.is_null() && sn.cbData > 0 {
                    std::slice::from_raw_parts(sn.pbData, sn.cbData as usize).to_vec()
                } else {
                    Vec::new()
                };
                let mut nb = [0u16; 256];
                let n = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, Some(&mut nb));
                let n = (n as usize).saturating_sub(1).min(nb.len());
                certs.push((serial, String::from_utf16_lossy(&nb[..n])));
            }
            let _ = CryptMsgClose(Some(msg));
            let _ = CertCloseStore(Some(store), 0);
            let want = vendor.to_lowercase();
            let si_serial = if !si.SerialNumber.pbData.is_null() && si.SerialNumber.cbData > 0 {
                std::slice::from_raw_parts(si.SerialNumber.pbData, si.SerialNumber.cbData as usize)
            } else {
                &[][..]
            };
            let mut signed: Option<bool> = None;
            for (serial, subject) in &certs {
                if !si_serial.is_empty() && serial.as_slice() == si_serial {
                    signed = Some(subject.to_lowercase().contains(&want));
                }
            }
            match signed {
                Some(v) => v,
                // (no serial match: the store's certificates are the PKCS#7's own)
                None => certs.iter().any(|(_, s)| s.to_lowercase().contains(&want)),
            }
        }
    }

    // ---------------------------------------------------------------- vesta.ini's [vesta] keys

    fn ini_get(ini: &str, key: &str) -> Option<f32> {
        let lines = read_lines(ini).ok()?;
        let mut inside = false;
        for raw in &lines {
            let line = raw.trim();
            if line.starts_with('[') {
                if inside {
                    break;
                }
                inside = line.eq_ignore_ascii_case(INI_SECTION);
                continue;
            }
            if !inside {
                continue;
            }
            if let Some(eq) = line.find('=') {
                if eq > 0 && line[..eq].trim().eq_ignore_ascii_case(key) {
                    if let Ok(v) = line[eq + 1..].trim().parse::<f32>() {
                        return Some(v);
                    }
                }
            }
        }
        None
    }

    fn ini_get_text(ini: &str, key: &str) -> Option<String> {
        let lines = read_lines(ini).ok()?;
        let mut inside = false;
        for raw in &lines {
            let line = raw.trim();
            if line.starts_with('[') {
                if inside {
                    break;
                }
                inside = line.eq_ignore_ascii_case(INI_SECTION);
                continue;
            }
            if !inside {
                continue;
            }
            if let Some(eq) = line.find('=') {
                if eq > 0 && line[..eq].trim().eq_ignore_ascii_case(key) {
                    return Some(line[eq + 1..].trim().to_string());
                }
            }
        }
        None
    }

    /// C# "0.0##": one to three decimals, trailing zeros dropped.
    fn fmt_num3(v: f32) -> String {
        let s = format!("{:.3}", v);
        let s = s.trim_end_matches('0');
        if s.ends_with('.') {
            format!("{}0", s)
        } else {
            s.to_string()
        }
    }

    fn ini_set_float(ini: &str, key: &str, value: f32) -> std::io::Result<()> {
        ini_set_text(ini, key, &fmt_num3(value))
    }

    /// The key's line replaced, or added under [vesta] (at the top if there is no section), every other line kept.
    fn ini_set_text(ini: &str, key: &str, value: &str) -> std::io::Result<()> {
        let mut lines = read_lines(ini)?;
        let text = format!("{}={}", key, value);
        let mut section: Option<usize> = None;
        let mut last: usize = 0;
        let mut found: Option<usize> = None;
        for i in 0..lines.len() {
            let line = lines[i].trim().to_string();
            if line.starts_with('[') {
                if section.is_some() {
                    break;
                }
                if line.eq_ignore_ascii_case(INI_SECTION) {
                    section = Some(i);
                    last = i;
                }
                continue;
            }
            if section.is_none() {
                continue;
            }
            if !line.is_empty() && !line.starts_with(';') {
                last = i;
            }
            if let Some(eq) = line.find('=') {
                if eq > 0 && line[..eq].trim().eq_ignore_ascii_case(key) {
                    found = Some(i);
                    break;
                }
            }
        }
        if let Some(i) = found {
            lines[i] = text;
        } else if section.is_none() {
            lines.insert(0, String::new());
            lines.insert(0, text);
            lines.insert(0, INI_SECTION.to_string());
        } else {
            lines.insert(last + 1, text);
        }
        write_lines(ini, &lines)
    }

    // ---------------------------------------------------------------- Steam's installed games

    #[derive(Clone)]
    struct Game {
        name: String,
        folder: String,
    }

    fn reg_steam_path() -> Option<String> {
        unsafe {
            let sub = w("Software\\Valve\\Steam");
            let val = w("SteamPath");
            let mut size: u32 = 0;
            let r = RegGetValueW(
                HKEY_CURRENT_USER,
                pcw(&sub),
                pcw(&val),
                RRF_RT_REG_SZ,
                None,
                None,
                Some(&mut size),
            );
            if r.0 != 0 || size == 0 {
                return None;
            }
            let mut buf = vec![0u16; (size as usize / 2) + 2];
            let mut size2 = (buf.len() * 2) as u32;
            let r = RegGetValueW(
                HKEY_CURRENT_USER,
                pcw(&sub),
                pcw(&val),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr() as *mut c_void),
                Some(&mut size2),
            );
            if r.0 != 0 {
                return None;
            }
            let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
            if len == 0 {
                return None;
            }
            Some(String::from_utf16_lossy(&buf[..len]))
        }
    }

    /// Every value of "key" in a Valve key-values text ("name"  "Half-Life 2").
    fn all_quoted_after(text: &str, key: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let kb = format!("\"{}\"", key);
        let b = text.as_bytes();
        let mut from = 0usize;
        while from < text.len() {
            let Some(rel) = text[from..].find(&kb) else { break };
            let i = from + rel;
            let mut j = i + kb.len();
            let ws = j;
            while j < b.len() && (b[j] as char).is_ascii_whitespace() {
                j += 1;
            }
            if j > ws && j < b.len() && b[j] == b'"' {
                let vs = j + 1;
                if let Some(r2) = text[vs..].find('"') {
                    out.push(text[vs..vs + r2].to_string());
                    from = vs + r2 + 1;
                    continue;
                }
                break;
            }
            from = i + kb.len();
        }
        out
    }

    /// The first value of "key" in a Valve key-values text.
    fn quoted_after(text: &str, key: &str) -> Option<String> {
        all_quoted_after(text, key).into_iter().next()
    }

    /// Steam's tools and a game's extras: no FidelityFX DLL there (a soundtrack would stand in for its game's folder).
    fn not_a_game(name: &str) -> bool {
        let n = name.to_lowercase();
        n.contains("soundtrack")
            || n.contains("redistributable")
            || n.starts_with("proton")
            || n.contains("steam linux runtime")
            || n.starts_with("steamvr")
            || n.contains("dedicated server")
            || n.ends_with("playtest")
    }

    fn steam_games() -> Vec<Game> {
        let mut games: Vec<Game> = Vec::new();
        let Some(steam) = reg_steam_path() else { return games };
        let mut libs = vec![steam.replace('/', "\\")];
        let vdf = join(&libs[0], "steamapps\\libraryfolders.vdf");
        if let Ok(text) = read_text(&vdf) {
            for p in all_quoted_after(&text, "path") {
                libs.push(p.replace("\\\\", "\\"));
            }
        }
        let mut seen: HashSet<String> = HashSet::new();
        let mut dirs: Vec<String> = Vec::new();
        for l in libs {
            if seen.insert(l.to_lowercase()) {
                dirs.push(l);
            }
        }
        for lib in dirs {
            let apps = join(&lib, "steamapps");
            if !is_dir(&apps) {
                continue;
            }
            let Ok(rd) = fs::read_dir(&apps) else { continue };
            let mut acfs: Vec<String> = Vec::new();
            for e in rd.filter_map(|e| e.ok()) {
                let p = e.path().to_string_lossy().into_owned();
                let n = file_name(&p).to_lowercase();
                if n.starts_with("appmanifest_") && n.ends_with(".acf") {
                    acfs.push(p);
                }
            }
            acfs.sort();
            for acf in acfs {
                let Ok(text) = read_text(&acf) else { continue };
                let (Some(name), Some(dir)) = (quoted_after(&text, "name"), quoted_after(&text, "installdir"))
                else {
                    continue;
                };
                if name.is_empty() || dir.is_empty() || not_a_game(&name) {
                    continue;
                }
                let folder = join(&apps, &format!("common\\{}", dir));
                if is_dir(&folder) && !games.iter().any(|g| g.folder.eq_ignore_ascii_case(&folder)) {
                    games.push(Game { name, folder });
                }
            }
        }
        games.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        games
    }

    // ---------------------------------------------------------------- the scan

    #[derive(Clone)]
    struct Candidate {
        folder: String,
        name: String,
        state: String,
        installable: bool,
        recommended: bool,
        custom: bool,
    }
    impl Candidate {
        fn path(&self) -> String {
            join(&self.folder, &self.name)
        }
        fn xess(&self) -> bool {
            self.name == XESS
        }
        fn new(folder: &str, name: &str) -> Candidate {
            Candidate {
                folder: folder.to_string(),
                name: name.to_string(),
                state: String::new(),
                installable: false,
                recommended: false,
                custom: false,
            }
        }
    }

    /// The exports Vesta SR's libxess.dll has (None: not found next to the loader, or unreadable).
    static XESS_EXPORTS: OnceLock<Option<HashSet<String>>> = OnceLock::new();
    fn xess_proxy_exports() -> Option<&'static HashSet<String>> {
        XESS_EXPORTS.get().and_then(|o| o.as_ref())
    }

    fn is_reparse_point(p: &str) -> bool {
        unsafe {
            let wp = w(p);
            let a = GetFileAttributesW(pcw(&wp));
            a != INVALID_FILE_ATTRIBUTES && (a & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
        }
    }

    fn describe(dir: &str, name: &str) -> Candidate {
        let path = join(dir, name);
        let v = vesta_version(&path);
        let orig = is_file(&orig_path(dir, name));
        let mut c = Candidate::new(dir, name);
        if let Some(v) = v {
            c.state = format!("{}{}", v, if orig { " installed (AMD's kept)" } else { " installed alone" });
            c.installable = true;
            c.recommended = true;
        } else if signed_by(&path, vendor(name)) {
            c.state = format!("{} (the game's)", vendor_version(&path));
            c.installable = true;
            c.recommended = true;
        } else {
            c.state = "not AMD's - verify the game's files first".to_string();
        }
        c
    }

    fn describe_xess(dir: &str) -> Candidate {
        let path = join(dir, XESS);
        let v = vesta_version(&path);
        let orig = is_file(&orig_path(dir, XESS));
        let mut c = Candidate::new(dir, XESS);
        match v {
            Some(v) => {
                if orig {
                    c.state = format!("{} installed (XeSS kept)", v);
                    c.installable = true;
                    c.recommended = true;
                } else {
                    c.state = format!("{}, but {} is missing - verify the game's files", v, XESS_ORIG);
                }
            }
            None => {
                if signed_by(&path, vendor(XESS)) {
                    let ver = vendor_version(&path);
                    c.state = format!("{} (the game's)", ver);
                    c.installable = true;
                    c.recommended = true;
                    if let Some(exports) = xess_proxy_exports() {
                        let missing = pe_exports(&path).map(|set| set.iter().filter(|n| !exports.contains(*n)).count());
                        match missing {
                            Some(0) => {}
                            Some(m) => {
                                c.state = format!("{} - newer than Vesta SR's proxy knows ({} new exports)", ver, m);
                                c.installable = false;
                                c.recommended = false;
                            }
                            None => {
                                c.state = format!("{} - newer than Vesta SR's proxy knows (unreadable)", ver);
                                c.installable = false;
                                c.recommended = false;
                            }
                        }
                    }
                } else {
                    c.state = "not Intel's - verify the game's files first".to_string();
                }
            }
        }
        c
    }

    fn look(dir: &str, found: &mut Vec<Candidate>) {
        // (XeSS: the game's libxess.dll - not OptiScaler's own, its XeSS backend)
        if is_file(&join(dir, XESS)) && !is_file(&join(dir, "OptiScaler.ini")) {
            found.push(describe_xess(dir));
        }
        let present: Vec<&str> = ALL.iter().copied().filter(|n| is_file(&join(dir, n))).collect();
        if present.is_empty() {
            return;
        }
        // (the upscaler alone where the game has no loader DLL: its executable carries it. A Vesta SR installed alone as
        // amd_fidelityfx_dx12.dll - an earlier install there - doesn't count as one)
        let dx12 = present.contains(&DX12)
            && (is_file(&orig_path(dir, DX12)) || vesta_version(&join(dir, DX12)).is_none());
        let upscaler_target = !present.contains(&LOADER) && !dx12;
        for n in present {
            if n == UPSCALER && !upscaler_target {
                continue;
            }
            found.push(describe(dir, n));
        }
    }

    /// Every folder at or below `root` that holds a FidelityFX or XeSS DLL, and the ones OptiScaler is in.
    fn scan(root: &str, stop: &AtomicBool) -> (Vec<Candidate>, Vec<String>) {
        let mut found: Vec<Candidate> = Vec::new();
        let mut opti: Vec<String> = Vec::new();
        let mut stack: Vec<String> = vec![root.to_string()];
        while let Some(dir) = stack.pop() {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            look(&dir, &mut found);
            let opti_ini = is_file(&join(&dir, "OptiScaler.ini"));
            if opti_ini {
                opti.push(dir.clone());
            }
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            let mut subs: Vec<String> = Vec::new();
            for e in rd.filter_map(|e| e.ok()) {
                let p = e.path().to_string_lossy().into_owned();
                if !is_dir(&p) {
                    continue;
                }
                let n = file_name(&p);
                if n.eq_ignore_ascii_case(BACKUP) {
                    continue;
                }
                // (OptiScaler's custom providers - beside its ini, or in its own folder: Vesta SR there is not a game's)
                if n.eq_ignore_ascii_case("custom") && (opti_ini || is_dir(&join(&p, CUSTOM_PROVIDER))) {
                    continue;
                }
                if is_reparse_point(&p) {
                    continue; // (links: not followed)
                }
                subs.push(p);
            }
            for s in subs {
                stack.push(s);
            }
        }
        found.sort_by(|a, b| {
            a.folder
                .to_lowercase()
                .cmp(&b.folder.to_lowercase())
                .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        (found, opti)
    }

    // ---------------------------------------------------------------- OptiScaler

    /// An OptiScaler install: its folder (with OptiScaler.ini) and its version - its DLL's, whatever name it goes by
    /// (dxgi.dll, winmm.dll, OptiScaler.asi...): the one whose version resource names OptiScaler.
    #[derive(Clone)]
    struct OptiScaler {
        folder: String,
        main: String,
        version: Option<String>,
        major: i32,
    }
    impl OptiScaler {
        /// v10 loads FidelityFX providers from custom\<name>\ffx\ (DirectX 12) and custom\<name>\ffx_vk\ (Vulkan).
        fn custom(&self) -> bool {
            self.major >= 10
        }
        fn custom_folder(&self, vk: bool) -> String {
            join(&self.main, &format!("custom\\{}\\{}", CUSTOM_PROVIDER, if vk { "ffx_vk" } else { "ffx" }))
        }
    }

    /// OptiScaler's own rule: [Libraries] OptiDllPath (by default "OptiScaler", relative to the game's folder), else -
    /// not a folder there - the game's folder itself.
    fn opti_main_folder(dir: &str) -> String {
        let mut main = "OptiScaler".to_string();
        if let Ok(text) = read_text(&join(dir, "OptiScaler.ini")) {
            let mut section = String::new();
            for raw in text.lines() {
                let line = raw.trim();
                if line.starts_with('[') {
                    section = line.trim_matches(|c| c == '[' || c == ']').trim().to_string();
                    continue;
                }
                let Some(eq) = line.find('=') else { continue };
                if !section.eq_ignore_ascii_case("Libraries") {
                    continue;
                }
                if !line[..eq].trim().eq_ignore_ascii_case("OptiDllPath") {
                    continue;
                }
                let v = line[eq + 1..].trim().trim_matches('"');
                if !v.is_empty() && !v.eq_ignore_ascii_case("auto") {
                    main = v.to_string();
                }
            }
        }
        let p = if Path::new(&main).is_absolute() { main.clone() } else { join(dir, &main) };
        if is_dir(&p) {
            p
        } else {
            dir.to_string()
        }
    }

    fn optiscaler_at(dir: &str) -> OptiScaler {
        let main = opti_main_folder(dir);
        let mut o = OptiScaler { folder: dir.to_string(), main, version: None, major: 0 };
        let mut dirs = vec![dir.to_string()];
        if !o.main.eq_ignore_ascii_case(dir) {
            dirs.push(o.main.clone());
        }
        for d in dirs {
            let Ok(rd) = fs::read_dir(&d) else { continue };
            for e in rd.filter_map(|e| e.ok()) {
                let p = e.path().to_string_lossy().into_owned();
                let n = file_name(&p).to_lowercase();
                if !(n.ends_with(".dll") || n.ends_with(".asi")) {
                    continue;
                }
                let Some(vi) = (unsafe { ver_info(&p) }) else { continue };
                if !vi.product_name.eq_ignore_ascii_case("OptiScaler") || vi.major < o.major {
                    continue;
                }
                o.major = vi.major;
                let v = if !vi.product_version.is_empty() { vi.product_version } else { vi.file_version };
                o.version = if v.is_empty() { None } else { Some(v) };
            }
        }
        o
    }

    // ---------------------------------------------------------------- install and restore

    #[derive(Clone)]
    struct OpErr {
        permission: bool,
        message: String,
    }
    impl OpErr {
        fn msg(s: String) -> OpErr {
            OpErr { permission: false, message: s }
        }
        fn io(e: std::io::Error) -> OpErr {
            let permission = e.kind() == std::io::ErrorKind::PermissionDenied;
            let mut m = format!("{}", e);
            if e.raw_os_error() == Some(32) {
                m.push_str(" (close the game first)");
            }
            OpErr { permission, message: m }
        }
    }

    fn parse_ver_tuple(t: &str) -> [i32; 4] {
        let mut out = [0i32; 4];
        for (i, part) in t.trim().split('.').take(4).enumerate() {
            match part.trim().parse::<i32>() {
                Ok(v) if v >= 0 => out[i] = v,
                _ => return [0, 0, 0, 0],
            }
        }
        out
    }

    /// An ini kept from an earlier install: the defaults that changed since its version move to the new ones; a value
    /// the user set stays. 0.1.0 is Vesta SR's first version: there is no step yet (and the one kept from the
    /// FidelityFX source, sharpness 0.2 -> 0.6 at 0.2.2, is here for the next default that changes).
    fn migrate(ini: &str, log: &mut dyn FnMut(&str)) -> Result<(), OpErr> {
        let from = match ini_get_text(ini, "version") {
            Some(t) => parse_ver_tuple(&t),
            None => [0, 0, 0, 0],
        };
        if from < [0, 2, 2, 0] {
            if let Some(sh) = ini_get(ini, "sharpness") {
                if (sh - 0.2).abs() < 0.001 {
                    ini_set_float(ini, "sharpness", 0.6).map_err(OpErr::io)?;
                    log(&format!(
                        "settings: sharpness 0.2 (the old default, a soft blur at rest) set to 0.6 (the new default) in {}",
                        ini
                    ));
                }
            }
        }
        Ok(())
    }

    /// install.ps1: back up the vendor's file (with its SHA-256), keep it as <name>.orig.dll, install Vesta SR.
    fn install(
        c: &Candidate,
        dll: Option<&str>,
        ini: Option<&str>,
        log: &mut dyn FnMut(&str),
    ) -> Result<(), OpErr> {
        let target = c.path();
        let orig = orig_path(&c.folder, &c.name);
        let backup = join(&c.folder, BACKUP);
        let Some(dll) = dll else {
            return Err(OpErr::msg(format!(
                "{}'s {} was not found next to the loader",
                NAME,
                if c.xess() { XESS } else { DX12 }
            )));
        };
        if c.custom {
            fs::create_dir_all(&c.folder).map_err(OpErr::io)?;
        }
        if is_file(&target) && !is_file(&orig) && vesta_version(&target).is_none() {
            // the first install: the vendor's file, before anything replaces it
            let v = vendor(&c.name);
            if !signed_by(&target, v) {
                return Err(OpErr::msg(format!(
                    "{} is not signed by {}: restore the game's file first",
                    target, v
                )));
            }
            fs::create_dir_all(&backup).map_err(OpErr::io)?;
            fs::copy(&target, join(&backup, &c.name)).map_err(OpErr::io)?;
            let hash = sha256_file(&target).map_err(OpErr::io)?;
            fs::write(join(&backup, &format!("{}.sha256", c.name)), format!("{}\r\n", hash)).map_err(OpErr::io)?;
            fs::copy(&target, &orig).map_err(OpErr::io)?;
            log(&format!(
                "backed up {} to {}, the game's copy as {}",
                c.name,
                backup,
                file_name(&orig)
            ));
        }
        copy_over(dll, &target).map_err(OpErr::io)?;
        log(&format!("installed Vesta SR as {}", target));
        let ini_target = join(&c.folder, INI);
        if !is_file(&ini_target) && ini.is_some() {
            fs::copy(ini.unwrap_or_default(), &ini_target).map_err(OpErr::io)?;
            log(&format!("settings: {}", ini_target));
        } else if is_file(&ini_target) {
            migrate(&ini_target, log)?;
        }
        // (the version the settings are now for: the next update migrates from it)
        if is_file(&ini_target) {
            if let Some(v) = vesta_version(dll) {
                let ver = v.strip_prefix(NAME_VERSION).unwrap_or("").to_string();
                ini_set_text(&ini_target, "version", &ver).map_err(OpErr::io)?;
            }
        }
        Ok(())
    }

    /// uninstall.ps1: the game's files back (after a hash check), Vesta SR's own files removed.
    fn restore(folder: &str, log: &mut dyn FnMut(&str)) -> Result<(), OpErr> {
        let backup = join(folder, BACKUP);
        for n in RESTORABLE {
            let target = join(folder, n);
            let saved = join(&backup, n);
            let orig = orig_path(folder, n);
            if is_file(&saved) {
                let want = if is_file(&format!("{}.sha256", saved)) {
                    read_text(&format!("{}.sha256", saved)).map(|s| s.trim().to_string()).unwrap_or_default()
                } else {
                    String::new()
                };
                let got = sha256_file(&saved).map_err(OpErr::io)?;
                if !got.eq_ignore_ascii_case(&want) {
                    return Err(OpErr::msg(format!(
                        "the backup of {} in {} does not match its hash: verify the game's files in its launcher instead",
                        n, folder
                    )));
                }
                copy_over(&saved, &target).map_err(OpErr::io)?;
                if is_file(&orig) {
                    fs::remove_file(&orig).map_err(OpErr::io)?;
                }
                log(&format!("restored the game's {}", target));
            } else if is_file(&target) && vesta_version(&target).is_some() {
                if is_file(&orig) {
                    // (no backup - an install from before the loader kept none: the game's copy)
                    copy_over(&orig, &target).map_err(OpErr::io)?;
                    fs::remove_file(&orig).map_err(OpErr::io)?;
                    log(&format!("restored the game's {} from {}", target, file_name(&orig)));
                } else {
                    // (installed alone - no game file was there)
                    fs::remove_file(&target).map_err(OpErr::io)?;
                    log(&format!("removed Vesta SR's {}", target));
                }
            }
        }
        for f in [INI, LOG] {
            let p = join(folder, f);
            if is_file(&p) {
                fs::remove_file(&p).map_err(OpErr::io)?;
            }
        }
        // (an OptiScaler custom provider's folders, custom\Vesta SR\ffx: removed once empty)
        let kind = file_name(folder);
        let parent = parent_dir(folder);
        let name = file_name(&parent);
        if (kind == "ffx" || kind == "ffx_vk") && name == CUSTOM_PROVIDER {
            for d in [folder.to_string(), parent.clone()] {
                if is_dir(&d) {
                    let empty = fs::read_dir(&d).map(|mut it| it.next().is_none()).unwrap_or(false);
                    if empty {
                        let _ = fs::remove_dir(&d);
                    }
                }
            }
            log("done");
            return Ok(());
        }
        log(&format!("done (the backups, if any, stay in {})", backup));
        Ok(())
    }

    // ---------------------------------------------------------------- the window's state

    struct Fonts {
        normal: HFONT,
        small: HFONT,
        semi: HFONT,
        title: HFONT,
    }

    struct Brushes {
        back: HBRUSH,
        surface: HBRUSH,
        header: HBRUSH,
        selection: HBRUSH,
        accent: HBRUSH,
        hover: HBRUSH,
        down: HBRUSH,
        off: HBRUSH,
        output: HBRUSH,
        faint: HBRUSH,
        white: HBRUSH,
    }

    struct Row {
        cand: Candidate,
        checked: bool,
        rel: String,
    }

    struct ScanResult {
        gen: u64,
        root: String,
        found: Vec<Candidate>,
        opti: Vec<String>,
        info: Vec<OptiScaler>,
    }

    struct App {
        hwnd: HWND,
        hinst: HINSTANCE,
        fonts: Fonts,
        br: Brushes,
        dll: Option<String>,
        xess_dll: Option<String>,
        ini: Option<String>,
        version: Option<String>,
        games: HWND,
        folder: HWND,
        list: HWND,
        output: HWND,
        b_browse: HWND,
        b_scan: HWND,
        b_install: HWND,
        b_restore: HWND,
        b_settings: HWND,
        b_log: HWND,
        b_open: HWND,
        b_opti: HWND,
        b_fsr: HWND,
        b_xess: HWND,
        y1: i32,
        y2: i32,
        y3: i32,
        // where Vesta SR goes: in place of the game's FSR (0) or XeSS (1), or as an OptiScaler v10 custom provider (2)
        mode: i32,
        mode_hint: String,
        last_opti_info: Vec<OptiScaler>,
        last_auto_opti: Option<String>,
        last_root: Option<String>,
        last_found: Vec<Candidate>,
        last_opti: Vec<String>,
        rows: Vec<Row>,
        games_list: Vec<Game>,
        scanning: bool,
        gen: u64,
        stops: Vec<Arc<AtomicBool>>,
        old_list_proc: isize,
    }

    impl App {
        fn new(hwnd: HWND, hinst: HINSTANCE, fonts: Fonts, br: Brushes) -> App {
            App {
                hwnd,
                hinst,
                fonts,
                br,
                dll: None,
                xess_dll: None,
                ini: None,
                version: None,
                games: HWND::default(),
                folder: HWND::default(),
                list: HWND::default(),
                output: HWND::default(),
                b_browse: HWND::default(),
                b_scan: HWND::default(),
                b_install: HWND::default(),
                b_restore: HWND::default(),
                b_settings: HWND::default(),
                b_log: HWND::default(),
                b_open: HWND::default(),
                b_opti: HWND::default(),
                b_fsr: HWND::default(),
                b_xess: HWND::default(),
                y1: 74,
                y2: 108,
                y3: 142,
                mode: 0,
                mode_hint: String::new(),
                last_opti_info: Vec::new(),
                last_auto_opti: None,
                last_root: None,
                last_found: Vec::new(),
                last_opti: Vec::new(),
                rows: Vec::new(),
                games_list: Vec::new(),
                scanning: false,
                gen: 0,
                stops: Vec::new(),
                old_list_proc: 0,
            }
        }
    }

    // ---------------------------------------------------------------- Win32 glue

    unsafe fn make_font(px: i32, weight: i32) -> HFONT {
        let face = w("Segoe UI");
        CreateFontW(
            -px,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            DEFAULT_PITCH.0 as u32,
            pcw(&face),
        )
    }

    fn create_fonts() -> Fonts {
        unsafe {
            Fonts {
                normal: make_font(13, FW_NORMAL.0 as i32),
                small: make_font(12, FW_NORMAL.0 as i32),
                semi: make_font(14, 600),
                title: make_font(20, 600),
            }
        }
    }

    fn create_brushes() -> Brushes {
        unsafe {
            let mk = |c: u32| CreateSolidBrush(COLORREF(c));
            Brushes {
                back: mk(C_BACK),
                surface: mk(C_SURFACE),
                header: mk(C_HEADER),
                selection: mk(C_SELECTION),
                accent: mk(C_ACCENT),
                hover: mk(C_ACCENT_HOVER),
                down: mk(C_ACCENT_DOWN),
                off: mk(C_ACCENT_OFF),
                output: mk(C_OUTPUT),
                faint: mk(C_FAINT),
                white: mk(C_WHITE),
            }
        }
    }

    unsafe fn get_text(h: HWND) -> String {
        let n = GetWindowTextLengthW(h).max(0) as usize;
        let mut buf = vec![0u16; n + 2];
        let k = GetWindowTextW(h, &mut buf).max(0) as usize;
        String::from_utf16_lossy(&buf[..k.min(buf.len())])
    }

    unsafe fn set_text(h: HWND, s: &str) {
        let t = w(s);
        let _ = SetWindowTextW(h, pcw(&t));
    }

    unsafe fn show_window(h: HWND, show: bool) {
        let _ = ShowWindow(h, if show { SW_SHOW } else { SW_HIDE });
    }

    unsafe fn enable(h: HWND, on: bool) {
        let _ = EnableWindow(h, on);
    }

    unsafe fn log_to(h: HWND, line: &str) {
        let len = GetWindowTextLengthW(h).max(0) as isize;
        SendMessageW(h, EM_SETSEL, Some(WPARAM(len as usize)), Some(LPARAM(len)));
        let mut t = w(&format!("{}\r\n", line));
        SendMessageW(h, EM_REPLACESEL, Some(WPARAM(0)), Some(LPARAM(t.as_mut_ptr() as isize)));
        SendMessageW(h, EM_SCROLLCARET, None, None);
    }

    unsafe fn log_line(app: &App, line: &str) {
        log_to(app.output, line);
    }

    /// A dark title bar where Windows has one (DWMWA_USE_IMMERSIVE_DARK_MODE: 20, 19 before Windows 10 20H1).
    unsafe fn dark_title(hwnd: HWND) {
        let on: i32 = 1;
        let p = &on as *const i32 as *const c_void;
        if DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, p, 4).is_err() {
            let _ = DwmSetWindowAttribute(
                hwnd,
                windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(19),
                p,
                4,
            );
        }
    }

    unsafe fn ask_yes_no(hwnd: HWND, text: &str, caption: &str) -> bool {
        let t = w(text);
        let c = w(caption);
        let style = windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE(MB_YESNO.0 | MB_ICONQUESTION.0);
        MessageBoxW(Some(hwnd), pcw(&t), pcw(&c), style) == IDYES
    }

    /// A font-selected, transparent-background single-line/multi-line text draw.
    unsafe fn draw_text(hdc: HDC, font: HFONT, text: &str, rc: &RECT, color: u32, flags: u32) {
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        SetTextColor(hdc, COLORREF(color));
        SetBkMode(hdc, TRANSPARENT);
        let mut t = w(text);
        let mut r = *rc;
        DrawTextW(hdc, &mut t, &mut r, DRAW_TEXT_FORMAT(flags));
        SelectObject(hdc, old);
    }

    unsafe fn draw_button_core(
        hdc: HDC,
        rc: &RECT,
        font: HFONT,
        text: &str,
        fill: HBRUSH,
        text_color: u32,
        border: HPEN,
    ) {
        let r = *rc;
        let null_pen = CreatePen(PS_NULL, 0, COLORREF(0));
        let old_b = SelectObject(hdc, HGDIOBJ(fill.0));
        let old_p = SelectObject(hdc, HGDIOBJ(if border.0.is_null() { null_pen.0 } else { border.0 }));
        let rad = ((r.bottom - r.top) * 3 / 10).max(4);
        let _ = RoundRect(hdc, r.left, r.top, r.right, r.bottom, rad, rad);
        SelectObject(hdc, old_p);
        SelectObject(hdc, old_b);
        let _ = DeleteObject(HGDIOBJ(null_pen.0));
        draw_text(hdc, font, text, &r, text_color, DT_CENTER.0 | DT_VCENTER.0 | DT_SINGLELINE.0 | DT_NOPREFIX.0);
    }

    unsafe fn draw_owner_button(app: &App, dis: &DRAWITEMSTRUCT, toggle: bool, selected: bool) {
        let enabled = (dis.itemState.0 & (ODS_DISABLED.0 | ODS_GRAYED.0)) == 0;
        let down = (dis.itemState.0 & ODS_SELECTED.0) != 0;
        let text = get_text(dis.hwndItem);
        let (fill, tc, bordered) = if !enabled {
            (app.br.off, C_FAINT, false)
        } else if toggle && !selected {
            (app.br.header, C_MUTED, true)
        } else if down {
            (app.br.down, C_TEXT, false)
        } else {
            (app.br.accent, C_TEXT, false)
        };
        let pen = if bordered { CreatePen(PS_SOLID, 1, COLORREF(C_BORDER)) } else { HPEN::default() };
        draw_button_core(dis.hDC, &dis.rcItem, app.fonts.normal, &text, fill, tc, pen);
        if !pen.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    unsafe fn draw_row(app: &App, dis: &DRAWITEMSTRUCT) {
        let hdc = dis.hDC;
        let rc = dis.rcItem;
        let selected = (dis.itemState.0 & ODS_SELECTED.0) != 0;
        FillRect(hdc, &rc, if selected { app.br.selection } else { app.br.surface });
        let idx = dis.itemID as usize;
        let Some(row) = app.rows.get(idx) else { return };
        let wd = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        // the check box
        let sz = 15;
        let bx = rc.left + 5;
        let by = rc.top + (h - sz) / 2;
        let boxrc = rect(bx, by, bx + sz, by + sz);
        let border_pen = CreatePen(PS_SOLID, 1, COLORREF(C_BORDER));
        if row.checked {
            let fill = if row.cand.installable { app.br.accent } else { app.br.off };
            let null_pen = CreatePen(PS_NULL, 0, COLORREF(0));
            let ob = SelectObject(hdc, HGDIOBJ(fill.0));
            let op = SelectObject(hdc, HGDIOBJ(null_pen.0));
            let _ = RoundRect(hdc, boxrc.left, boxrc.top, boxrc.right, boxrc.bottom, 4, 4);
            SelectObject(hdc, op);
            SelectObject(hdc, ob);
            let _ = DeleteObject(HGDIOBJ(null_pen.0));
            draw_text(
                hdc,
                app.fonts.small,
                "\u{2713}",
                &boxrc,
                C_WHITE,
                DT_CENTER.0 | DT_VCENTER.0 | DT_SINGLELINE.0 | DT_NOPREFIX.0,
            );
        } else {
            let pen = CreatePen(PS_SOLID, 1, COLORREF(C_FAINT));
            let ob = SelectObject(hdc, GetStockObject(HOLLOW_BRUSH));
            let op = SelectObject(hdc, HGDIOBJ(pen.0));
            let _ = RoundRect(hdc, boxrc.left, boxrc.top, boxrc.right, boxrc.bottom, 4, 4);
            SelectObject(hdc, op);
            SelectObject(hdc, ob);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
        let _ = DeleteObject(HGDIOBJ(border_pen.0));
        // the three columns: 30 / 33 / 37 %
        let w0 = (wd * 30 / 100).max(40);
        let w1 = (wd * 33 / 100).max(40);
        let c0 = rect(rc.left + 24, rc.top, rc.left + w0, rc.bottom);
        let c1 = rect(rc.left + w0 + 6, rc.top, rc.left + w0 + w1, rc.bottom);
        let c2 = rect(rc.left + w0 + w1 + 6, rc.top, rc.right - 4, rc.bottom);
        let flags = DT_LEFT.0 | DT_SINGLELINE.0 | DT_VCENTER.0 | DT_END_ELLIPSIS.0 | DT_NOPREFIX.0;
        let base = if !row.cand.installable { C_FAINT } else { C_TEXT };
        draw_text(hdc, app.fonts.normal, &row.cand.name, &c0, base, flags);
        let mid = if row.cand.installable { C_MUTED } else { C_FAINT };
        draw_text(hdc, app.fonts.normal, &row.rel, &c1, mid, flags);
        let sc = if !row.cand.installable {
            C_FAINT
        } else if row.cand.state.starts_with(NAME) {
            C_BLUE
        } else {
            C_MUTED
        };
        draw_text(hdc, app.fonts.normal, &row.cand.state, &c2, sc, flags);
    }

    // ---------------------------------------------------------------- the main window's layout and paint

    unsafe fn layout(app: &mut App) {
        let mut rc = RECT::default();
        let _ = GetClientRect(app.hwnd, &mut rc);
        let cw = rc.right;
        let ch = rc.bottom;
        let pad = 14;
        let y1 = 74;
        let y2 = y1 + 34;
        let y3 = y2 + 34;
        app.y1 = y1;
        app.y2 = y2;
        app.y3 = y3;
        let top_end = y3 + 36;
        let _ = MoveWindow(app.games, XL, y1, (cw - pad - XL).max(120), 200, true);
        let edit_w = (cw - pad - XL - 2 * 88 - 8).max(80);
        let _ = MoveWindow(app.folder, XL, y2 + 3, edit_w, 24, true);
        let _ = MoveWindow(app.b_browse, cw - pad - 2 * 88 - 4, y2, 88, 28, true);
        let _ = MoveWindow(app.b_scan, cw - pad - 88, y2, 88, 28, true);
        let _ = MoveWindow(app.b_opti, XL, y3, 80, 28, true);
        let _ = MoveWindow(app.b_fsr, XL + 84, y3, 70, 28, true);
        let _ = MoveWindow(app.b_xess, XL + 158, y3, 70, 28, true);
        let avail = (ch - top_end - 56 - 10).max(120);
        let list_h = (avail * 62 / 100).max(90);
        let _ = MoveWindow(app.list, pad, top_end, (cw - 2 * pad).max(100), list_h, true);
        let by = top_end + list_h + 8;
        let _ = MoveWindow(app.b_install, pad, by, 130, 32, true);
        let _ = MoveWindow(app.b_restore, pad + 136, by, 150, 32, true);
        let _ = MoveWindow(app.b_settings, pad + 292, by, 92, 32, true);
        let _ = MoveWindow(app.b_log, pad + 390, by, 76, 32, true);
        let _ = MoveWindow(app.b_open, pad + 472, by, 110, 32, true);
        let oy = by + 42;
        let _ = MoveWindow(app.output, pad, oy, (cw - 2 * pad).max(100), (ch - oy - 10).max(40), true);
        let _ = InvalidateRect(Some(app.hwnd), None, true);
    }

    unsafe fn paint_main(app: &App) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(app.hwnd, &mut ps);
        let mut rc = RECT::default();
        let _ = GetClientRect(app.hwnd, &mut rc);
        FillRect(hdc, &rc, app.br.back);
        let pad = 14;
        let ver = app.version.clone().unwrap_or_default();
        let title = format!("{} Loader{}", NAME, if ver.is_empty() { String::new() } else { format!(" - {}", ver) });
        draw_text(
            hdc,
            app.fonts.title,
            &title,
            &rect(pad - 2, 2, rc.right - pad, 36),
            C_TEXT,
            DT_LEFT.0 | DT_SINGLELINE.0 | DT_END_ELLIPSIS.0 | DT_NOPREFIX.0,
        );
        let sub = format!(
            "Installs {} in place of a game's FSR or XeSS{}",
            NAME,
            if ver.is_empty() { String::new() } else { format!(" - {}", ver) }
        );
        draw_text(
            hdc,
            app.fonts.normal,
            &sub,
            &rect(pad, 38, rc.right - pad, 58),
            C_MUTED,
            DT_LEFT.0 | DT_SINGLELINE.0 | DT_END_ELLIPSIS.0 | DT_NOPREFIX.0,
        );
        let flags = DT_LEFT.0 | DT_SINGLELINE.0 | DT_NOPREFIX.0;
        draw_text(hdc, app.fonts.normal, "Steam game", &rect(pad, app.y1 + 6, XL - 6, app.y1 + 26), C_MUTED, flags);
        draw_text(hdc, app.fonts.normal, "Game folder", &rect(pad, app.y2 + 6, XL - 6, app.y2 + 26), C_MUTED, flags);
        draw_text(hdc, app.fonts.normal, "Replace", &rect(pad, app.y3 + 8, XL - 6, app.y3 + 28), C_MUTED, flags);
        draw_text(
            hdc,
            app.fonts.small,
            &app.mode_hint,
            &rect(XL + 236, app.y3 + 9, rc.right - pad, app.y3 + 27),
            C_MUTED,
            DT_LEFT.0 | DT_SINGLELINE.0 | DT_END_ELLIPSIS.0 | DT_NOPREFIX.0,
        );
        let _ = EndPaint(app.hwnd, &ps);
    }

    // ---------------------------------------------------------------- the scan thread's result

    unsafe fn set_busy(app: &mut App, busy: bool) {
        enable(app.b_scan, !busy);
        enable(app.b_browse, !busy);
        enable(app.games, !busy);
        update_buttons(app);
    }

    unsafe fn update_buttons(app: &mut App) {
        let idle = !app.scanning;
        let chk: Vec<&Row> = app.rows.iter().filter(|r| r.checked).collect();
        let has_dll = if app.mode == 1 { app.xess_dll.is_some() } else { app.dll.is_some() };
        let can_install = idle && has_dll && !chk.is_empty() && chk.iter().all(|r| r.cand.installable);
        let can_restore = idle && !chk.is_empty();
        let others = idle && !app.rows.is_empty();
        enable(app.b_install, can_install);
        enable(app.b_restore, can_restore);
        enable(app.b_settings, others);
        enable(app.b_log, others);
        enable(app.b_open, others);
    }

    unsafe fn stop_scans(app: &mut App) {
        for s in app.stops.drain(..) {
            s.store(true, Ordering::Relaxed);
        }
    }

    unsafe fn start_scan(app: &mut App) {
        let root = get_text(app.folder).trim().trim_matches('"').to_string();
        if !is_dir(&root) {
            log_line(app, &format!("not a folder: {}", root));
            return;
        }
        stop_scans(app);
        app.scanning = true;
        app.gen += 1;
        let gen = app.gen;
        app.rows.clear();
        SendMessageW(app.list, LB_RESETCONTENT, None, None);
        set_busy(app, true);
        log_line(app, &format!("scanning {} ...", root));
        let stop = Arc::new(AtomicBool::new(false));
        app.stops.push(stop.clone());
        let hwnd_val = app.hwnd.0 as usize;
        let root2 = root.clone();
        std::thread::spawn(move || {
            let (found, opti) = scan(&root2, &stop);
            let info: Vec<OptiScaler> = opti.iter().map(|d| optiscaler_at(d)).collect();
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let res = Box::new(ScanResult { gen, root: root2, found, opti, info });
            let ptr = Box::into_raw(res);
            let hwnd = HWND(hwnd_val as *mut c_void);
            if unsafe { PostMessageW(Some(hwnd), WM_SCAN_DONE, WPARAM(0), LPARAM(ptr as isize)) }.is_err() {
                drop(unsafe { Box::from_raw(ptr) });
            }
        });
    }

    unsafe fn on_scan_done(app: &mut App, lp: LPARAM) {
        let ptr = lp.0 as *mut ScanResult;
        if ptr.is_null() {
            return;
        }
        let res = *Box::from_raw(ptr);
        if res.gen != app.gen {
            return; // (a scan the next one replaced)
        }
        app.scanning = false;
        set_busy(app, false);
        app.last_root = Some(res.root.clone());
        app.last_found = res.found.clone();
        app.last_opti = res.opti.clone();
        app.last_opti_info = res.info.clone();
        for o in &res.info {
            let mut line = format!(
                "OptiScaler {} in {}",
                o.version.clone().unwrap_or_else(|| "(version unknown)".to_string()),
                o.folder
            );
            if o.custom() {
                line.push_str(&format!(
                    ": {} can go in as its custom provider, in {}",
                    NAME,
                    join(&o.main, "custom")
                ));
            }
            log_line(app, &line);
        }
        // OptiScaler v10: its button, picked by itself once for this folder (Vesta SR in its list, the game's files
        // untouched)
        let custom = res.info.iter().any(|o| o.custom());
        show_window(app.b_opti, custom);
        if custom && app.last_auto_opti.as_deref() != Some(res.root.as_str()) {
            app.last_auto_opti = Some(res.root.clone());
            app.mode = 2;
        } else if !custom && app.mode == 2 {
            app.mode = 0;
        }
        set_mode(app, app.mode, false);
        let fsr = res.found.iter().filter(|c| !c.xess()).count();
        let xess = res.found.iter().filter(|c| c.xess()).count();
        if fsr > 0 && xess > 0 {
            log_line(
                app,
                &format!(
                    "This game has both FSR and XeSS. If {}'s pink face doesn't show with FSR (some games, as Cyberpunk 2077, build their FSR in), install it on XeSS and pick XeSS in the game.",
                    NAME
                ),
            );
        } else if xess > 0 && app.mode != 1 && res.opti.is_empty() {
            log_line(app, "No FidelityFX DLL, but XeSS: switch to XeSS above.");
        }
        render(app);
    }

    fn rel_path(root: &str, folder: &str) -> String {
        if folder.len() > root.len()
            && folder.is_char_boundary(root.len())
            && folder[..root.len()].eq_ignore_ascii_case(root)
        {
            folder[root.len()..].trim_start_matches('\\').to_string()
        } else {
            ".".to_string()
        }
    }

    unsafe fn fill_list(app: &mut App) {
        SendMessageW(app.list, LB_RESETCONTENT, None, None);
        for i in 0..app.rows.len() {
            let mut t = w(&app.rows[i].cand.name);
            SendMessageW(
                app.list,
                LB_ADDSTRING,
                Some(WPARAM(0)),
                Some(LPARAM(t.as_mut_ptr() as isize)),
            );
            SendMessageW(app.list, LB_SETITEMDATA, Some(WPARAM(i)), Some(LPARAM(i as isize)));
        }
        let _ = InvalidateRect(Some(app.list), None, true);
    }

    unsafe fn render(app: &mut App) {
        if app.mode == 2 {
            render_opti(app);
            return;
        }
        let root = app.last_root.clone().unwrap_or_default();
        let xess_mode = app.mode == 1;
        let found: Vec<Candidate> = app.last_found.iter().filter(|c| c.xess() == xess_mode).cloned().collect();
        let opti_scaler: Vec<String> = if xess_mode { Vec::new() } else { app.last_opti.clone() };
        app.rows.clear();
        for c in &found {
            let chk = c.recommended && c.installable;
            app.rows.push(Row { cand: c.clone(), checked: chk, rel: rel_path(&root, &c.folder) });
        }
        // OptiScaler's folder without amd_fidelityfx_dx12.dll: Vesta SR alone there, checked
        for f in &opti_scaler {
            if found.iter().any(|c| eq_ci(&c.folder, f) && c.name == DX12) {
                continue;
            }
            let mut c = Candidate::new(f, DX12);
            c.state = "not there - Vesta SR alone, for OptiScaler".to_string();
            c.installable = true;
            app.rows.push(Row { cand: c, checked: true, rel: rel_path(&root, f) });
        }
        for f in &opti_scaler {
            log_line(
                app,
                &format!(
                    "OptiScaler in {}: {} goes there as {}. Then pick FSR 3.X as OptiScaler's upscaler (its FSR version list shows {} first).",
                    f, NAME, DX12, NAME
                ),
            );
        }
        if xess_mode {
            if found.is_empty() {
                log_line(
                    app,
                    &format!(
                        "no {} below {}: the game doesn't offer XeSS on DirectX 12, or keeps it elsewhere.",
                        XESS, root
                    ),
                );
            } else if app.xess_dll.is_none() {
                log_line(
                    app,
                    &format!(
                        "{}'s {} was not found next to the loader: extract the whole {} archive",
                        NAME, XESS, NAME
                    ),
                );
            } else {
                log_line(
                    app,
                    &format!(
                        "found {} XeSS DLL{}",
                        found.len(),
                        if found.len() > 1 { "s" } else { "" }
                    ),
                );
            }
        } else if found.is_empty() && opti_scaler.is_empty() {
            // (no FidelityFX DLL: Vesta SR alone, for OptiScaler or a game that loads it optionally)
            let mut c = Candidate::new(&root, DX12);
            c.state = "not there - Vesta SR alone (OptiScaler)".to_string();
            c.installable = true;
            app.rows.push(Row { cand: c, checked: false, rel: ".".to_string() });
            log_line(
                app,
                &format!(
                    "no FidelityFX DLL below {}: the game may not use FSR 3.1 or later, or keeps it elsewhere.",
                    root
                ),
            );
            log_line(
                app,
                &format!(
                    "  For OptiScaler: check the row and install {} alone as {} in this folder.",
                    NAME, DX12
                ),
            );
        } else if !found.is_empty() {
            let mut folders: Vec<String> = Vec::new();
            for c in &found {
                if !folders.iter().any(|f| f.eq_ignore_ascii_case(&c.folder)) {
                    folders.push(c.folder.clone());
                }
            }
            log_line(
                app,
                &format!(
                    "found {} FidelityFX DLL{}{}",
                    found.len(),
                    if found.len() > 1 { "s" } else { "" },
                    if folders.len() > 1 {
                        format!(" in {} folders (installing in a folder the game doesn't load does no harm)", folders.len())
                    } else {
                        String::new()
                    }
                ),
            );
        }
        fill_list(app);
        update_buttons(app);
    }

    // OptiScaler v10's custom provider folders: DirectX 12 and Vulkan, Vesta SR's one DLL in both
    unsafe fn render_opti(app: &mut App) {
        let root = app.last_root.clone().unwrap_or_default();
        let infos: Vec<OptiScaler> = app.last_opti_info.iter().filter(|o| o.custom()).cloned().collect();
        app.rows.clear();
        for o in &infos {
            for vk in [false, true] {
                let folder = o.custom_folder(vk);
                let mut c = Candidate::new(&folder, if vk { VK } else { DX12 });
                c.installable = true;
                c.recommended = true;
                c.custom = true;
                let v = if is_file(&c.path()) { vesta_version(&c.path()) } else { None };
                c.state = format!(
                    "{} - OptiScaler's custom provider ({})",
                    match v {
                        Some(v) => format!("{} installed", v),
                        None => "not there".to_string(),
                    },
                    if vk { "Vulkan" } else { "DirectX 12" }
                );
                app.rows.push(Row { cand: c, checked: true, rel: rel_path(&root, &folder) });
            }
        }
        fill_list(app);
        update_buttons(app);
    }

    unsafe fn set_mode(app: &mut App, m: i32, render_now: bool) {
        app.mode = m;
        app.mode_hint = match m {
            2 => {
                let v = app
                    .last_opti_info
                    .iter()
                    .find(|o| o.custom())
                    .and_then(|o| o.version.clone());
                format!(
                    "a custom provider of OptiScaler {}- then pick {} in OptiScaler's upscalers",
                    v.map(|s| format!("{} ", s)).unwrap_or_default(),
                    NAME
                )
            }
            1 => "the game's libxess.dll (XeSS on DirectX 12) - then pick XeSS in the game".to_string(),
            _ => "the game's FidelityFX DLLs (FSR 3.1 or later) - then pick FSR in the game".to_string(),
        };
        let _ = InvalidateRect(Some(app.hwnd), None, true);
        for b in [app.b_opti, app.b_fsr, app.b_xess] {
            let _ = InvalidateRect(Some(b), None, true);
        }
        if !render_now {
            return;
        }
        if app.last_root.is_some() {
            render(app);
        } else {
            update_buttons(app);
        }
    }

    fn checked_items(app: &App) -> Vec<Candidate> {
        app.rows.iter().filter(|r| r.checked).map(|r| r.cand.clone()).collect()
    }

    fn selected_folder(app: &App) -> Option<String> {
        let sel = unsafe { SendMessageW(app.list, LB_GETCURSEL, None, None).0 };
        let pick = |i: usize| app.rows.get(i).map(|r| r.cand.folder.clone());
        if sel >= 0 {
            if let Some(f) = pick(sel as usize) {
                return Some(f);
            }
        }
        for r in app.rows.iter().filter(|r| r.checked) {
            return Some(r.cand.folder.clone());
        }
        if let Some(f) = pick(0) {
            return Some(f);
        }
        let text = unsafe { get_text(app.folder) };
        let t = text.trim().trim_matches('"');
        if is_dir(t) {
            Some(t.to_string())
        } else {
            None
        }
    }

    // ---------------------------------------------------------------- actions

    unsafe fn browse(app: &mut App) {
        let mut display = [0u16; 260];
        let title = w("The game's folder (its install folder is enough: Vesta SR's DLLs are looked for below it)");
        let bi = BROWSEINFOW {
            hwndOwner: app.hwnd,
            pidlRoot: null_mut(),
            pszDisplayName: windows::core::PWSTR(display.as_mut_ptr()),
            lpszTitle: pcw(&title),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
            lpfn: None,
            lParam: LPARAM(0),
            iImage: 0,
        };
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return;
        }
        let mut path = [0u16; 260];
        let ok = SHGetPathFromIDListW(pidl, &mut path).as_bool();
        CoTaskMemFree(Some(pidl as *const c_void));
        if !ok {
            return;
        }
        let len = path.iter().position(|&c| c == 0).unwrap_or(0);
        if len == 0 {
            return;
        }
        let folder = String::from_utf16_lossy(&path[..len]);
        set_text(app.folder, &folder);
        start_scan(app);
    }

    unsafe fn is_admin() -> bool {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut ret: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elev as *mut TOKEN_ELEVATION as *mut c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elev.TokenIsElevated != 0
    }

    unsafe fn elevate(app: &mut App) {
        let exe = std::env::current_exe()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let folder = get_text(app.folder).trim().trim_matches('"').to_string();
        let args = format!("\"{}\"", folder);
        let op = w("runas");
        let wexe = w(&exe);
        let wargs = w(&args);
        let r = ShellExecuteW(None, pcw(&op), pcw(&wexe), pcw(&wargs), None, SW_SHOWNORMAL);
        if (r.0 as isize) > 32 {
            let _ = DestroyWindow(app.hwnd);
        } else {
            log_line(app, "not restarted as administrator");
        }
    }

    /// Logs a failed install/restore the way the loader's Run does; true when the loader is closing (elevated).
    unsafe fn handle_fail(app: &mut App, what: &str, fail: Option<(OpErr, String)>) -> bool {
        let Some((e, folder)) = fail else { return false };
        if e.permission {
            log_line(app, &format!("{}: no permission to write in {}", what, folder));
            if !is_admin() {
                let msg = format!(
                    "Windows doesn't let the loader write in\n{}\n\nRestart the loader as administrator?",
                    folder
                );
                if ask_yes_no(app.hwnd, &msg, &format!("{} Loader", NAME)) {
                    elevate(app);
                    return true;
                }
            }
            false
        } else {
            log_line(app, &format!("{} failed: {}", what, e.message));
            false
        }
    }

    unsafe fn do_install(app: &mut App) {
        let items = checked_items(app);
        let dll = if app.mode == 1 { app.xess_dll.clone() } else { app.dll.clone() };
        let ini = app.ini.clone();
        let out = app.output;
        let opti_mode = app.mode == 2;
        let xess_mode = app.mode == 1;
        let mut fail: Option<(OpErr, String)> = None;
        for c in &items {
            let mut slog = |l: &str| unsafe { log_to(out, l) };
            if let Err(e) = install(c, dll.as_deref(), ini.as_deref(), &mut slog) {
                fail = Some((e, c.folder.clone()));
                break;
            }
        }
        if handle_fail(app, "install", fail) {
            return;
        }
        if opti_mode {
            log_line(
                app,
                &format!(
                    "Now, in the game, open OptiScaler's menu (Insert) and pick {} as the upscaler. Its Sharpness (Override) and FSR 3's Velocity Factor set {}'s sharpness and frame weight.",
                    NAME, NAME
                ),
            );
        } else {
            log_line(
                app,
                &format!(
                    "Now choose {} in the game's settings. With [debug] indicator=1, a small pink face shows top-left when {} runs.",
                    if xess_mode { "XeSS" } else { "FSR (FSR 3.1 or later)" },
                    NAME
                ),
            );
        }
        start_scan(app);
    }

    unsafe fn do_restore(app: &mut App) {
        let items = checked_items(app);
        let mut folders: Vec<String> = Vec::new();
        for c in &items {
            if !folders.iter().any(|f| f.eq_ignore_ascii_case(&c.folder)) {
                folders.push(c.folder.clone());
            }
        }
        let out = app.output;
        let mut fail: Option<(OpErr, String)> = None;
        for f in &folders {
            let mut slog = |l: &str| unsafe { log_to(out, l) };
            if let Err(e) = restore(f, &mut slog) {
                fail = Some((e, f.clone()));
                break;
            }
        }
        if handle_fail(app, "restore", fail) {
            return;
        }
        start_scan(app);
    }

    unsafe fn open_with_notepad(path: &str) {
        let _ = std::process::Command::new("notepad.exe").arg(path).spawn();
    }

    unsafe fn open_file(app: &mut App, name: &str, missing: &str) {
        let Some(f) = selected_folder(app) else { return };
        let p = join(&f, name);
        if !is_file(&p) {
            log_line(app, &format!("{} ({})", missing, p));
            return;
        }
        open_with_notepad(&p);
    }

    unsafe fn open_folder(app: &mut App) {
        if let Some(f) = selected_folder(app) {
            let _ = std::process::Command::new("explorer.exe").arg(f).spawn();
        }
    }

    // ---------------------------------------------------------------- the settings dialog

    struct Slider {
        dlg: *mut SettingsDlg,
        kind: i32,
        steps: i32,
        index: i32,
        hwnd: HWND,
        drag: bool,
    }

    struct SettingsDlg {
        hwnd: HWND,
        app: *mut App,
        ini: String,
        sharp_idx: i32,
        weight_idx: i32,
        sharp_custom: Option<f32>,
        weight_custom: Option<f32>,
        sharp_moved: bool,
        weight_moved: bool,
        sharp_slider: HWND,
        weight_slider: HWND,
        sharp_data: *mut Slider,
        weight_data: *mut Slider,
        b_save: HWND,
        b_cancel: HWND,
        b_raw: HWND,
        done: bool,
        ok: bool,
        err: Option<OpErr>,
        y_sharp: i32,
        y_weight: i32,
        y_note: i32,
    }

    fn nearest(steps: &[f32], v: f32) -> (i32, bool) {
        let mut at = 0usize;
        let mut best = f32::MAX;
        for (i, s) in steps.iter().enumerate() {
            let d = (s - v).abs();
            if d < best {
                best = d;
                at = i;
            }
        }
        (at as i32, (steps[at] - v).abs() > 0.001)
    }

    // ---------------------------------------------------------------- the slider control

    unsafe fn slider_x(s: &Slider, i: i32) -> i32 {
        let mut rc = RECT::default();
        let _ = GetClientRect(s.hwnd, &mut rc);
        let pad = 11;
        let span = (rc.right - 2 * pad).max(1);
        pad + span * i / (s.steps - 1).max(1)
    }

    unsafe fn set_slider(s: &mut Slider, idx: i32) {
        let idx = idx.max(0).min(s.steps - 1);
        if idx == s.index {
            return;
        }
        s.index = idx;
        let _ = InvalidateRect(Some(s.hwnd), None, true);
        SendMessageW(
            (*s.dlg).hwnd,
            WM_SLIDER_CHANGED,
            Some(WPARAM(s.kind as usize)),
            Some(LPARAM(idx as isize)),
        );
    }

    unsafe fn snap_slider(s: &mut Slider, lp: isize) {
        let x = ((lp & 0xFFFF) as i16) as i32;
        let mut rc = RECT::default();
        let _ = GetClientRect(s.hwnd, &mut rc);
        let pad = 11;
        let span = (rc.right - 2 * pad).max(1) as f32;
        let idx = (((x - pad) as f32 / span) * (s.steps - 1) as f32).round() as i32;
        set_slider(s, idx);
    }

    unsafe fn paint_slider(s: &Slider) {
        let app = &*(*s.dlg).app;
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(s.hwnd, &mut ps);
        let mut rc = RECT::default();
        let _ = GetClientRect(s.hwnd, &mut rc);
        FillRect(hdc, &rc, app.br.back);
        let wd = rc.right;
        let yc = rc.bottom / 2;
        let pad = 11;
        let x = slider_x(s, s.index);
        // the track
        let pen_border = CreatePen(PS_SOLID, 4, COLORREF(C_BORDER));
        let old_p = SelectObject(hdc, HGDIOBJ(pen_border.0));
        let _ = MoveToEx(hdc, pad, yc, None);
        let _ = LineTo(hdc, wd - pad, yc);
        if s.index > 0 {
            let pen_acc = CreatePen(PS_SOLID, 4, COLORREF(C_ACCENT));
            let op = SelectObject(hdc, HGDIOBJ(pen_acc.0));
            let _ = MoveToEx(hdc, pad, yc, None);
            let _ = LineTo(hdc, x, yc);
            SelectObject(hdc, op);
            let _ = DeleteObject(HGDIOBJ(pen_acc.0));
        }
        SelectObject(hdc, old_p);
        let _ = DeleteObject(HGDIOBJ(pen_border.0));
        // a dot per step
        let null_pen = CreatePen(PS_NULL, 0, COLORREF(0));
        for i in 0..s.steps {
            let cx = slider_x(s, i);
            let r = 3;
            let brush = if i <= s.index { app.br.hover } else { app.br.faint };
            let ob = SelectObject(hdc, HGDIOBJ(brush.0));
            let op = SelectObject(hdc, HGDIOBJ(null_pen.0));
            let _ = Ellipse(hdc, cx - r, yc - r, cx + r, yc + r);
            SelectObject(hdc, op);
            SelectObject(hdc, ob);
        }
        // the thumb: white, with an accent ring
        let t = 8;
        let ob = SelectObject(hdc, HGDIOBJ(app.br.white.0));
        let op = SelectObject(hdc, HGDIOBJ(null_pen.0));
        let _ = Ellipse(hdc, x - t, yc - t, x + t, yc + t);
        SelectObject(hdc, op);
        SelectObject(hdc, ob);
        let ring = CreatePen(PS_SOLID, 2, COLORREF(C_ACCENT));
        let ob = SelectObject(hdc, GetStockObject(HOLLOW_BRUSH));
        let op = SelectObject(hdc, HGDIOBJ(ring.0));
        let _ = Ellipse(hdc, x - t + 1, yc - t + 1, x + t - 1, yc + t - 1);
        SelectObject(hdc, op);
        SelectObject(hdc, ob);
        let _ = DeleteObject(HGDIOBJ(ring.0));
        let _ = DeleteObject(HGDIOBJ(null_pen.0));
        let _ = EndPaint(s.hwnd, &ps);
    }

    unsafe extern "system" fn slider_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Slider;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let s = &mut *ptr;
        match msg {
            WM_PAINT => {
                paint_slider(s);
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let _ = SetFocus(Some(hwnd));
                s.drag = true;
                SetCapture(hwnd);
                snap_slider(s, lp.0);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if s.drag {
                    snap_slider(s, lp.0);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                s.drag = false;
                let _ = ReleaseCapture();
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let k = wp.0 as u16;
                if k == VK_LEFT.0 {
                    let i = s.index;
                    set_slider(s, i - 1);
                } else if k == VK_RIGHT.0 {
                    let i = s.index;
                    set_slider(s, i + 1);
                }
                LRESULT(0)
            }
            WM_GETDLGCODE => LRESULT(DLGC_WANTARROWS as isize),
            WM_SETFOCUS | WM_KILLFOCUS => {
                let _ = InvalidateRect(Some(hwnd), None, true);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    // ---------------------------------------------------------------- the settings dialog's paint and actions

    unsafe fn settings_layout(dlg: &mut SettingsDlg) {
        let mut rc = RECT::default();
        let _ = GetClientRect(dlg.hwnd, &mut rc);
        let pad = 20;
        let wd = (rc.right - 2 * pad).max(200);
        let mut y = 16;
        dlg.y_sharp = y;
        y += 108 + 8;
        dlg.y_weight = y;
        y += 108;
        y += 6;
        dlg.y_note = y;
        y += 30;
        let by = y;
        let _ = MoveWindow(dlg.sharp_slider, pad, dlg.y_sharp + 56, wd, 30, true);
        let _ = MoveWindow(dlg.weight_slider, pad, dlg.y_weight + 56, wd, 30, true);
        let _ = MoveWindow(dlg.b_save, pad + wd - 90, by, 90, 32, true);
        let _ = MoveWindow(dlg.b_cancel, pad + wd - 90 - 8 - 90, by, 90, 32, true);
        let _ = MoveWindow(dlg.b_raw, pad, by, 150, 32, true);
    }

    fn value_text(steps: &[f32], idx: i32, custom: Option<f32>) -> String {
        match custom {
            Some(v) => format!("{} (set by hand)", fmt_num3(v)),
            None => format!(
                "{:.1}{}",
                steps[idx.clamp(0, steps.len() as i32 - 1) as usize],
                if idx == 2 { " - default" } else { "" }
            ),
        }
    }

    unsafe fn paint_settings(dlg: &SettingsDlg) {
        let app = &*dlg.app;
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(dlg.hwnd, &mut ps);
        let mut rc = RECT::default();
        let _ = GetClientRect(dlg.hwnd, &mut rc);
        FillRect(hdc, &rc, app.br.back);
        let pad = 20;
        let wd = rc.right - 2 * pad;
        let sharp_about = "How crisp the image looks: Soft smooths fine detail, Sharp adds contrast to it - more at high upscaling ratios and on small screens.";
        let weight_about = "How much each new frame counts: Stable is steadier and smoother, with a little more trailing in motion; Responsive is crisper in motion, with more shimmer.";
        let blocks: [(i32, &str, &str, &str, &str, &[f32], i32, Option<f32>); 2] = [
            (
                dlg.y_sharp,
                "Sharpness",
                sharp_about,
                "Soft",
                "Sharp",
                &SHARPNESS,
                dlg.sharp_idx,
                dlg.sharp_custom,
            ),
            (
                dlg.y_weight,
                "Frame weight",
                weight_about,
                "Stable",
                "Responsive",
                &FRAME_WEIGHT,
                dlg.weight_idx,
                dlg.weight_custom,
            ),
        ];
        for (y, title, about, left, right, steps, idx, custom) in blocks {
            draw_text(
                hdc,
                app.fonts.semi,
                title,
                &rect(pad, y, pad + wd - 230, y + 22),
                C_TEXT,
                DT_LEFT.0 | DT_SINGLELINE.0 | DT_NOPREFIX.0,
            );
            let vt = value_text(steps, idx, custom);
            draw_text(
                hdc,
                app.fonts.normal,
                &vt,
                &rect(pad + wd - 230, y, pad + wd, y + 22),
                C_MUTED,
                DT_RIGHT.0 | DT_SINGLELINE.0 | DT_END_ELLIPSIS.0 | DT_NOPREFIX.0,
            );
            draw_text(
                hdc,
                app.fonts.normal,
                about,
                &rect(pad, y + 22, pad + wd, y + 54),
                C_MUTED,
                DT_LEFT.0 | DT_WORDBREAK.0 | DT_NOPREFIX.0,
            );
            draw_text(
                hdc,
                app.fonts.normal,
                left,
                &rect(pad, y + 88, pad + 160, y + 106),
                C_MUTED,
                DT_LEFT.0 | DT_SINGLELINE.0 | DT_NOPREFIX.0,
            );
            draw_text(
                hdc,
                app.fonts.normal,
                right,
                &rect(pad + wd - 160, y + 88, pad + wd, y + 106),
                C_MUTED,
                DT_RIGHT.0 | DT_SINGLELINE.0 | DT_NOPREFIX.0,
            );
        }
        draw_text(
            hdc,
            app.fonts.small,
            "In the game, F9 applies the change live.",
            &rect(pad, dlg.y_note, pad + wd, dlg.y_note + 20),
            C_FAINT,
            DT_LEFT.0 | DT_SINGLELINE.0 | DT_NOPREFIX.0,
        );
        let _ = EndPaint(dlg.hwnd, &ps);
    }

    unsafe fn save_settings(dlg: &mut SettingsDlg) {
        if dlg.sharp_moved {
            let v = SHARPNESS[dlg.sharp_idx.clamp(0, 4) as usize];
            if let Err(e) = ini_set_float(&dlg.ini, "sharpness", v) {
                dlg.err = Some(OpErr::io(e));
                dlg.ok = false;
                dlg.done = true;
                let _ = DestroyWindow(dlg.hwnd);
                return;
            }
        }
        if dlg.weight_moved {
            let v = FRAME_WEIGHT[dlg.weight_idx.clamp(0, 4) as usize];
            if let Err(e) = ini_set_float(&dlg.ini, "frame_weight", v) {
                dlg.err = Some(OpErr::io(e));
                dlg.ok = false;
                dlg.done = true;
                let _ = DestroyWindow(dlg.hwnd);
                return;
            }
        }
        dlg.ok = true;
        dlg.done = true;
        let _ = DestroyWindow(dlg.hwnd);
    }

    unsafe extern "system" fn settings_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == WM_NCCREATE {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsDlg;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let dlg = &mut *ptr;
        match msg {
            WM_PAINT => {
                paint_settings(dlg);
                LRESULT(0)
            }
            WM_SIZE => {
                settings_layout(dlg);
                LRESULT(0)
            }
            WM_SLIDER_CHANGED => {
                let kind = wp.0 as i32;
                let idx = lp.0 as i32;
                if kind == 0 {
                    dlg.sharp_idx = idx;
                    dlg.sharp_custom = None;
                    dlg.sharp_moved = true;
                } else {
                    dlg.weight_idx = idx;
                    dlg.weight_custom = None;
                    dlg.weight_moved = true;
                }
                let _ = InvalidateRect(Some(hwnd), None, true);
                LRESULT(0)
            }
            WM_DRAWITEM => {
                let dis = &*(lp.0 as *const DRAWITEMSTRUCT);
                if dis.CtlType == ODT_BUTTON {
                    let id = dis.CtlID as i32;
                    let app = &*dlg.app;
                    draw_owner_button(app, dis, id != ID_SAVE, false);
                }
                LRESULT(1)
            }
            WM_COMMAND => {
                let id = (wp.0 & 0xFFFF) as i32;
                match id {
                    ID_SAVE | CMD_IDOK => {
                        save_settings(dlg);
                        LRESULT(0)
                    }
                    ID_CANCEL | CMD_IDCANCEL => {
                        dlg.ok = false;
                        dlg.done = true;
                        let _ = DestroyWindow(hwnd);
                        LRESULT(0)
                    }
                    ID_RAW => {
                        open_with_notepad(&dlg.ini);
                        dlg.ok = false;
                        dlg.done = true;
                        let _ = DestroyWindow(hwnd);
                        LRESULT(0)
                    }
                    _ => DefWindowProcW(hwnd, msg, wp, lp),
                }
            }
            WM_CLOSE => {
                dlg.ok = false;
                dlg.done = true;
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_NCDESTROY => {
                dlg.hwnd = HWND::default();
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    unsafe fn create_slider(
        parent: HWND,
        hinst: HINSTANCE,
        dlg: *mut SettingsDlg,
        kind: i32,
        steps: i32,
        index: i32,
    ) -> (*mut Slider, HWND) {
        let cls = w("VestaSlider");
        let s = Box::new(Slider { dlg, kind, steps, index, hwnd: HWND::default(), drag: false });
        let ptr = Box::into_raw(s);
        let empty = w("");
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            pcw(&cls),
            pcw(&empty),
            WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0),
            0,
            0,
            10,
            10,
            Some(parent),
            None,
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        if !h.0.is_null() {
            SetWindowLongPtrW(h, GWLP_USERDATA, ptr as isize);
            (*ptr).hwnd = h;
        }
        (ptr, h)
    }

    unsafe fn show_settings(app: &mut App) {
        let Some(f) = selected_folder(app) else { return };
        let ini = join(&f, INI);
        if !is_file(&ini) {
            log_line(app, &format!("no vesta.ini there yet: install {} first ({})", NAME, ini));
            return;
        }
        let mut dlg = Box::new(SettingsDlg {
            hwnd: HWND::default(),
            app: app as *mut App,
            ini: ini.clone(),
            sharp_idx: 2,
            weight_idx: 2,
            sharp_custom: None,
            weight_custom: None,
            sharp_moved: false,
            weight_moved: false,
            sharp_slider: HWND::default(),
            weight_slider: HWND::default(),
            sharp_data: null_mut(),
            weight_data: null_mut(),
            b_save: HWND::default(),
            b_cancel: HWND::default(),
            b_raw: HWND::default(),
            done: false,
            ok: false,
            err: None,
            y_sharp: 16,
            y_weight: 132,
            y_note: 246,
        });
        if let Some(v) = ini_get(&ini, "sharpness") {
            let (i, c) = nearest(&SHARPNESS, v);
            dlg.sharp_idx = i;
            if c {
                dlg.sharp_custom = Some(v);
            }
        }
        if let Some(v) = ini_get(&ini, "frame_weight") {
            let (i, c) = nearest(&FRAME_WEIGHT, v);
            dlg.weight_idx = i;
            if c {
                dlg.weight_custom = Some(v);
            }
        }
        let dptr: *mut SettingsDlg = &mut *dlg;
        let style = WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0);
        let mut wr = rect(0, 0, 500, 336);
        let _ = AdjustWindowRectEx(&mut wr, style, false, WINDOW_EX_STYLE(0));
        let cls = w("VestaSettings");
        let title = w(&format!("{} settings", NAME));
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            pcw(&cls),
            pcw(&title),
            style,
            100,
            100,
            wr.right - wr.left,
            wr.bottom - wr.top,
            Some(app.hwnd),
            None,
            Some(app.hinst),
            None,
        )
        .unwrap_or_default();
        if h.0.is_null() {
            return;
        }
        (*dptr).hwnd = h;
        SetWindowLongPtrW(h, GWLP_USERDATA, dptr as isize);
        // the buttons and the sliders
        let btn = WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | (windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32);
        (*dptr).b_save = create_child(h, app.hinst, "BUTTON", "Save", btn, ID_SAVE, app.fonts.normal);
        (*dptr).b_cancel = create_child(h, app.hinst, "BUTTON", "Cancel", btn, ID_CANCEL, app.fonts.normal);
        (*dptr).b_raw = create_child(h, app.hinst, "BUTTON", &format!("Open {}", INI), btn, ID_RAW, app.fonts.normal);
        let (sp, sh) = create_slider(h, app.hinst, dptr, 0, SHARPNESS.len() as i32, (*dptr).sharp_idx);
        (*dptr).sharp_data = sp;
        (*dptr).sharp_slider = sh;
        let (wp_, wh) = create_slider(h, app.hinst, dptr, 1, FRAME_WEIGHT.len() as i32, (*dptr).weight_idx);
        (*dptr).weight_data = wp_;
        (*dptr).weight_slider = wh;
        settings_layout(&mut *dptr);
        // center over the main window
        let mut pr = RECT::default();
        let mut dr = RECT::default();
        let _ = GetWindowRect(app.hwnd, &mut pr);
        let _ = GetWindowRect(h, &mut dr);
        let dw = dr.right - dr.left;
        let dh = dr.bottom - dr.top;
        let px = (pr.left + pr.right) / 2 - dw / 2;
        let py = (pr.top + pr.bottom) / 2 - dh / 2;
        let _ = SetWindowPos(h, None, px, py, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
        dark_title(h);
        let _ = UpdateWindow(h);
        let _ = SetForegroundWindow(h);
        enable(app.hwnd, false);
        let mut msg = MSG::default();
        while !dlg.done {
            let r = GetMessageW(&mut msg, None, 0, 0);
            if r.0 == 0 || r.0 == -1 {
                break;
            }
            let owned = msg.hwnd == h || IsChild(h, msg.hwnd).as_bool();
            if owned && IsDialogMessageW(h, &msg).as_bool() {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        enable(app.hwnd, true);
        let _ = SetForegroundWindow(app.hwnd);
        if !dlg.hwnd.0.is_null() {
            let _ = DestroyWindow(dlg.hwnd);
        }
        let ok = dlg.ok;
        let err = dlg.err.take();
        let sd = dlg.sharp_data;
        let wd = dlg.weight_data;
        drop(dlg);
        if !sd.is_null() {
            drop(Box::from_raw(sd));
        }
        if !wd.is_null() {
            drop(Box::from_raw(wd));
        }
        if ok {
            let sh = ini_get(&ini, "sharpness");
            let fw = ini_get(&ini, "frame_weight");
            log_line(
                app,
                &format!(
                    "settings saved in {}: sharpness {}, frame_weight {} (F9 in the game applies them live)",
                    ini,
                    sh.map(|v| format!("{}", v)).unwrap_or_else(|| "-".to_string()),
                    fw.map(|v| format!("{}", v)).unwrap_or_else(|| "-".to_string())
                ),
            );
        } else if let Some(e) = err {
            if e.kind_permission() {
                log_line(
                    app,
                    &format!("settings: no permission to write {} - restart the loader as administrator", ini),
                );
            } else {
                log_line(app, &format!("settings failed: {}", e.message));
            }
        }
    }

    // ---------------------------------------------------------------- creating controls

    unsafe fn create_child(
        parent: HWND,
        hinst: HINSTANCE,
        class: &str,
        text: &str,
        style: u32,
        id: i32,
        font: HFONT,
    ) -> HWND {
        let cls = w(class);
        let txt = w(text);
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            pcw(&cls),
            pcw(&txt),
            WINDOW_STYLE(style),
            0,
            0,
            10,
            10,
            Some(parent),
            Some(HMENU(id as isize as *mut c_void)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        if !h.0.is_null() {
            SendMessageW(h, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        }
        h
    }

    unsafe fn button(parent: HWND, hinst: HINSTANCE, text: &str, id: i32, font: HFONT) -> HWND {
        let style = WS_CHILD.0
            | WS_VISIBLE.0
            | WS_TABSTOP.0
            | (windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32);
        create_child(parent, hinst, "BUTTON", text, style, id, font)
    }

    unsafe fn combo_add(h: HWND, s: &str) {
        let mut t = w(s);
        SendMessageW(h, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(t.as_mut_ptr() as isize)));
    }

    unsafe extern "system" fn list_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let app = &mut *ptr;
        if msg == WM_LBUTTONDOWN {
            // (a click anywhere on a row checks it, not only on the box)
            let r = SendMessageW(hwnd, LB_ITEMFROMPOINT, Some(WPARAM(0)), Some(LPARAM(lp.0)));
            let idx = (r.0 & 0xFFFF) as i32;
            let outside = (r.0 >> 16) & 0xFFFF;
            if outside == 0 && idx >= 0 {
                if let Some(row) = app.rows.get_mut(idx as usize) {
                    row.checked = !row.checked;
                }
                let _ = InvalidateRect(Some(hwnd), None, true);
                update_buttons(app);
            }
        }
        if app.old_list_proc == 0 {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let old: WNDPROC = std::mem::transmute(app.old_list_proc);
        CallWindowProcW(old, hwnd, msg, wp, lp)
    }

    unsafe fn create_children(app: &mut App) {
        let main = app.hwnd;
        let hi = app.hinst;
        let f = app.fonts.normal;
        app.games = create_child(
            main,
            hi,
            "COMBOBOX",
            "",
            WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32,
            ID_GAMES,
            f,
        );
        app.folder = create_child(
            main,
            hi,
            "EDIT",
            "",
            WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | WS_BORDER.0 | ES_AUTOHSCROLL as u32,
            ID_FOLDER,
            f,
        );
        app.list = create_child(
            main,
            hi,
            "LISTBOX",
            "",
            WS_CHILD.0
                | WS_VISIBLE.0
                | WS_VSCROLL.0
                | WS_BORDER.0
                | WS_TABSTOP.0
                | LBS_OWNERDRAWFIXED as u32
                | LBS_NOTIFY as u32
                | LBS_HASSTRINGS as u32,
            ID_LIST,
            f,
        );
        app.output = create_child(
            main,
            hi,
            "EDIT",
            "",
            WS_CHILD.0 | WS_VISIBLE.0 | WS_VSCROLL.0 | WS_BORDER.0 | ES_MULTILINE as u32 | ES_AUTOVSCROLL as u32
                | ES_READONLY as u32,
            ID_OUTPUT,
            app.fonts.small,
        );
        app.b_browse = button(main, hi, "Browse...", ID_BROWSE, f);
        app.b_scan = button(main, hi, "Scan", ID_SCAN, f);
        app.b_install = button(main, hi, &format!("Install {}", NAME), ID_INSTALL, f);
        app.b_restore = button(main, hi, "Restore game's files", ID_RESTORE, f);
        app.b_settings = button(main, hi, "Settings", ID_SETTINGS, f);
        app.b_log = button(main, hi, "Log", ID_LOGBTN, f);
        app.b_open = button(main, hi, "Open folder", ID_OPEN, f);
        app.b_opti = button(main, hi, "OptiScaler", ID_OPTI, f);
        app.b_fsr = button(main, hi, "FSR", ID_FSR, f);
        app.b_xess = button(main, hi, "XeSS", ID_XESS, f);
        show_window(app.b_opti, false);
        SendMessageW(app.list, LB_SETITEMHEIGHT, Some(WPARAM(0)), Some(LPARAM(ROW_H as isize)));
        // (a click anywhere on a row checks it)
        app.old_list_proc = SetWindowLongPtrW(app.list, GWLP_WNDPROC, list_proc as *const () as usize as isize);
        SetWindowLongPtrW(app.list, GWLP_USERDATA, app as *mut App as isize);
    }

    // ---------------------------------------------------------------- the main window's procedure

    unsafe fn on_command(app: &mut App, wp: WPARAM, lp: LPARAM) {
        let id = (wp.0 & 0xFFFF) as i32;
        let code = ((wp.0 >> 16) & 0xFFFF) as u32;
        let _ = lp;
        match id {
            ID_BROWSE => browse(app),
            ID_SCAN => start_scan(app),
            ID_INSTALL => do_install(app),
            ID_RESTORE => do_restore(app),
            ID_SETTINGS => show_settings(app),
            ID_LOGBTN => open_file(app, LOG, &format!("no log yet: it appears once the game loads {}", NAME)),
            ID_OPEN => open_folder(app),
            ID_FSR => set_mode(app, 0, true),
            ID_XESS => set_mode(app, 1, true),
            ID_OPTI => set_mode(app, 2, true),
            ID_LIST => {
                if code == LBN_SELCHANGE {
                    update_buttons(app);
                }
            }
            ID_GAMES => {
                if code == CBN_SELCHANGE {
                    let sel = SendMessageW(app.games, CB_GETCURSEL, None, None).0 as i32;
                    if sel > 0 {
                        if let Some(g) = app.games_list.get((sel - 1) as usize) {
                            let folder = g.folder.clone();
                            set_text(app.folder, &folder);
                            start_scan(app);
                        }
                    }
                }
            }
            CMD_IDOK => start_scan(app),
            _ => {}
        }
    }

    unsafe fn color_control(app: &App, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let hdc = HDC(wp.0 as *mut c_void);
        let ctl = HWND(lp.0 as *mut c_void);
        if msg == WM_CTLCOLOREDIT {
            SetTextColor(hdc, COLORREF(C_TEXT));
            SetBkColor(hdc, COLORREF(C_SURFACE));
            return LRESULT(app.br.surface.0 as isize);
        }
        if msg == WM_CTLCOLORLISTBOX {
            SetTextColor(hdc, COLORREF(C_TEXT));
            SetBkColor(hdc, COLORREF(C_SURFACE));
            return LRESULT(app.br.surface.0 as isize);
        }
        // WM_CTLCOLORSTATIC: the output (a read-only edit) or the combo's field
        if ctl == app.output {
            SetTextColor(hdc, COLORREF(C_MUTED));
            SetBkColor(hdc, COLORREF(C_OUTPUT));
            return LRESULT(app.br.output.0 as isize);
        }
        SetTextColor(hdc, COLORREF(C_TEXT));
        SetBkColor(hdc, COLORREF(C_SURFACE));
        LRESULT(app.br.surface.0 as isize)
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == WM_NCCREATE {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let app = &mut *ptr;
        match msg {
            WM_SIZE => {
                layout(app);
                LRESULT(0)
            }
            WM_PAINT => {
                paint_main(app);
                LRESULT(0)
            }
            WM_COMMAND => {
                on_command(app, wp, lp);
                LRESULT(0)
            }
            WM_DRAWITEM => {
                let dis = &*(lp.0 as *const DRAWITEMSTRUCT);
                if dis.CtlType == ODT_BUTTON {
                    let id = dis.CtlID as i32;
                    let toggle = matches!(id, ID_FSR | ID_XESS | ID_OPTI);
                    let selected = match id {
                        ID_FSR => app.mode == 0,
                        ID_XESS => app.mode == 1,
                        ID_OPTI => app.mode == 2,
                        _ => false,
                    };
                    draw_owner_button(app, dis, toggle, selected);
                } else if dis.CtlType == ODT_LISTBOX {
                    draw_row(app, dis);
                }
                LRESULT(1)
            }
            WM_MEASUREITEM => {
                let mis = &mut *(lp.0 as *mut MEASUREITEMSTRUCT);
                mis.itemHeight = ROW_H as u32;
                LRESULT(1)
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC | WM_CTLCOLORLISTBOX => color_control(app, msg, wp, lp),
            WM_GETMINMAXINFO => {
                let mmi = &mut *(lp.0 as *mut MINMAXINFO);
                mmi.ptMinTrackSize = POINT { x: 620, y: 440 };
                LRESULT(0)
            }
            WM_SCAN_DONE => {
                on_scan_done(app, lp);
                LRESULT(0)
            }
            WM_CLOSE => {
                stop_scans(app);
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                stop_scans(app);
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    // ---------------------------------------------------------------- startup

    fn exe_dir() -> String {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_string_lossy().into_owned()))
            .unwrap_or_default()
    }

    /// Next to the loader, then a build's target\release (..\target\release\) and ..
    fn find_next(rels: &[&str]) -> Option<String> {
        let dir = exe_dir();
        for r in rels {
            let p = join(&dir, r);
            if is_file(&p) {
                return Some(p);
            }
        }
        None
    }

    unsafe fn init_loader(app: &mut App, start: &str) {
        let dll = find_next(&[VK, "..\\target\\release\\amd_fidelityfx_vk.dll"]);
        let mut xess = find_next(&[XESS, "..\\target\\release\\libxess.dll"]);
        if let Some(x) = &xess {
            if vesta_version(x).is_none() {
                xess = None; // (Intel's, next to a build of the loader)
            }
        }
        let exports = xess.as_ref().and_then(|p| pe_exports(p));
        let _ = XESS_EXPORTS.set(exports);
        let ini = find_next(&[INI, "..\\vesta.ini.example", "..\\vesta.ini"]);
        let version = dll.as_ref().and_then(|d| vesta_version(d));
        app.version = version.clone();
        app.dll = dll.clone();
        app.xess_dll = xess;
        app.ini = ini;
        let title = format!(
            "{} Loader{}",
            NAME,
            version.as_ref().map(|v| format!(" - {}", v)).unwrap_or_default()
        );
        set_text(app.hwnd, &title);
        // the Steam games
        app.games_list = steam_games();
        combo_add(app.games, "(pick a game, or browse to its folder)");
        for g in &app.games_list {
            combo_add(app.games, &g.name);
        }
        SendMessageW(app.games, CB_SETCURSEL, Some(WPARAM(0)), None);
        // the first log lines
        match &app.dll {
            Some(d) => log_line(
                app,
                &format!(
                    "{}: {}{}",
                    NAME,
                    d,
                    version.as_ref().map(|v| format!(" ({})", v)).unwrap_or_default()
                ),
            ),
            None => log_line(
                app,
                &format!(
                    "{}'s DLL was not found next to the loader ({}): extract the whole {} archive next to vesta-loader.exe",
                    NAME, VK, NAME
                ),
            ),
        }
        log_line(
            app,
            "Pick the game's folder (or a Steam game) - the FidelityFX and XeSS DLLs are looked for in every folder below it.",
        );
        set_mode(app, 0, false);
        if !start.is_empty() {
            set_text(app.folder, start);
            start_scan(app);
        }
        update_buttons(app);
    }

    unsafe fn register(name: &str, proc_: WNDPROC, hinst: HINSTANCE, back: HBRUSH) -> bool {
        let cname = w(name);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: WNDCLASS_STYLES(CS_HREDRAW.0 | CS_VREDRAW.0 | CS_DBLCLKS.0),
            lpfnWndProc: proc_,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: back,
            lpszMenuName: PCWSTR::from_raw(std::ptr::null()),
            lpszClassName: pcw(&cname),
            hIconSm: LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
        };
        RegisterClassExW(&wc) != 0
    }

    pub fn run() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT(COINIT_APARTMENTTHREADED.0 | COINIT_DISABLE_OLE1DDE.0));
            let _ = SetProcessDPIAware();
            let hinst = HINSTANCE(GetModuleHandleW(None).map(|m| m.0).unwrap_or(null_mut()));
            let fonts = create_fonts();
            let br = create_brushes();
            if !register("VestaLoader", Some(wndproc), hinst, br.back) {
                return;
            }
            if !register("VestaSlider", Some(slider_proc), hinst, br.back) {
                return;
            }
            if !register("VestaSettings", Some(settings_proc), hinst, br.back) {
                return;
            }
            let style = WINDOW_STYLE(WS_OVERLAPPEDWINDOW.0);
            let mut wr = rect(0, 0, 880, 600);
            let _ = AdjustWindowRectEx(&mut wr, style, false, WINDOW_EX_STYLE(0));
            let cls = w("VestaLoader");
            let title = w(&format!("{} Loader", NAME));
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                pcw(&cls),
                pcw(&title),
                style,
                100,
                100,
                wr.right - wr.left,
                wr.bottom - wr.top,
                None,
                None,
                Some(hinst),
                None,
            )
            .unwrap_or_default();
            if hwnd.0.is_null() {
                return;
            }
            let app_ptr = Box::into_raw(Box::new(App::new(hwnd, hinst, fonts, br)));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
            {
                let app = &mut *app_ptr;
                create_children(app);
            }
            {
                let app = &mut *app_ptr;
                let start = std::env::args().nth(1).unwrap_or_default();
                init_loader(app, &start);
                dark_title(hwnd);
                layout(app);
            }
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = UpdateWindow(hwnd);
            let mut msg = MSG::default();
            loop {
                let r = GetMessageW(&mut msg, None, 0, 0);
                if r.0 == 0 || r.0 == -1 {
                    break; // (WM_QUIT, or no message at all)
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    impl OpErr {
        fn kind_permission(&self) -> bool {
            self.permission
        }
    }
}
