//! The in-game menu: F7 (menu_key) opens a side panel on the left of the game — the upscale's
//! settings changed live, the frame time and Vesta SR's own GPU time as a graph.
//!   D3D12: drawn into the game's frame, as below. Vulkan: a Vulkan game's present cannot be
//! hooked once its device exists (this DLL loads with the FidelityFX context, long after) — the
//! same panel is drawn on the CPU into a layered window of its own, topmost over the game's
//! client area while the game is in front (the window section at the end). D3D11 uses the same
//! window.
//!   DXGI's Present is hooked in the swap chain's vtable (shared by every swap chain of its
//! class: a dummy one on the game's device finds it), once per process, and
//! ID3D12CommandQueue::ExecuteCommandLists likewise: a D3D12 swap chain does not tell its queue,
//! so the menu draws on the direct queue the presenting thread last executed on — the game's
//! frame, just before its Present. One instanced draw of quads (`shaders/overlay.hlsl`): rounded
//! boxes and glyphs from a font atlas GDI draws (Segoe UI) at the screen's scale.
//!   The keys are read with GetAsyncKeyState (the game's window in front); while the menu shows,
//! the arrows and Enter are kept from the game (its window procedure subclassed: messages and
//! raw input), and the mouse too where its cursor is over the panel.
//!
//! The code is a close port of the reference C++ menu: the same pages, rows, ranges, defaults,
//! curve editor, perf graph, and the same `vesta.ini` save semantics (see `save_settings`).
#![allow(clippy::missing_safety_doc)]

use std::cell::{Cell, UnsafeCell};
use std::ffi::{c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicIsize, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::core::{Interface, BOOL, PCSTR, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT,
    POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_TYPELESS,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R10G10B10A2_TYPELESS, DXGI_FORMAT_R10G10B10A2_UNORM,
    DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R16G16B16A16_TYPELESS, DXGI_FORMAT_R8G8B8A8_TYPELESS,
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8_UNORM,
};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN, GetModuleHandleExW,
    GetModuleHandleW, GetProcAddress,
};
use windows::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS, VirtualProtect};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexA, CreateThread, GetCurrentProcessId, Sleep, THREAD_CREATION_FLAGS,
    WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_BACK, VK_DOWN, VK_LEFT, VK_LBUTTON, VK_RETURN, VK_RIGHT, VK_UP,
};
use windows::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTHEADER, RID_INPUT, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::log::vesta_log;
use crate::platform;
use crate::settings::VestaSettings;
use crate::shaders_dx12::{OV_PS, OV_VS};

/// The menu's requests, for the next upscale: the other upscaler (the toggle), the comparison
/// (the original's `g_reqToggle`, `g_reqCompare`). The upscaler takes them (a swap).
pub static REQ_TOGGLE: AtomicI32 = AtomicI32::new(0);
pub static REQ_COMPARE: AtomicI32 = AtomicI32::new(0);

// ---- a process-wide cell for the menu's state (the original's globals) ----

struct Global<T>(UnsafeCell<Option<T>>);
// SAFETY: the cell is the original's global: single-threaded per role, the menu's mutex (`mu`)
// guards the draws and the window thread.
unsafe impl<T> Sync for Global<T> {
    // (empty)
}

impl<T> Global<T> {
    const fn new() -> Self {
        Global(UnsafeCell::new(None))
    }
    unsafe fn get_or_default(&self) -> &mut T
    where
        T: Default,
    {
        unsafe {
            let p = &mut *self.0.get();
            if p.is_none() {
                *p = Some(T::default());
            }
            p.as_mut().unwrap()
        }
    }
    unsafe fn set(&self, v: T) {
        unsafe { *self.0.get() = Some(v); }
    }
}

// ---- the draw list ----

#[repr(C)]
#[derive(Clone, Copy)]
struct Quad {
    rect: [f32; 4],
    uv: [f32; 4],
    c0: [f32; 4],
    c1: [f32; 4],
    p: [f32; 4],
}

#[derive(Clone, Copy, Default, PartialEq)]
struct C4 {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

const fn rgba(hex: u32, a: f32) -> C4 {
    C4 {
        r: ((hex >> 16) & 255) as f32 / 255.0,
        g: ((hex >> 8) & 255) as f32 / 255.0,
        b: (hex & 255) as f32 / 255.0,
        a,
    }
}
const fn with_a(c: C4, a: f32) -> C4 {
    C4 { r: c.r, g: c.g, b: c.b, a: c.a * a }
}

// the theme
const K_TEXT: C4 = rgba(0xECEEF2, 1.0);
const K_TEXT2: C4 = rgba(0x9AA1AD, 1.0);
const K_TEXT3: C4 = rgba(0x666C78, 1.0);
const K_ACCENT: C4 = rgba(0x2DD4BF, 1.0);
const K_ACCENT_HOT: C4 = rgba(0x5EEAD4, 1.0);
const K_ACCENT_INK: C4 = rgba(0x062320, 1.0);
const K_ACCENT2: C4 = rgba(0xA78BFA, 1.0);
const K_WARN: C4 = rgba(0xF59E0B, 1.0);
const K_PANEL_TOP: C4 = rgba(0x181A20, 0.97);
const K_PANEL_BOTTOM: C4 = rgba(0x0E1013, 0.97);
const K_CARD: C4 = rgba(0xFFFFFF, 0.045);
const K_LINE: C4 = rgba(0xFFFFFF, 0.07);
const K_SEL: C4 = rgba(0xFFFFFF, 0.07);

// ---- the font ----

const F_BODY: usize = 0;
const F_VALUE: usize = 1;
const F_SMALL: usize = 2;
const F_CAPS: usize = 3;
const F_TITLE: usize = 4;
const F_BIG: usize = 5;
const F_COUNT: usize = 6;
const K_EXTRA: [u32; 11] = [0x00D7, 0x00B7, 0x2190, 0x2191, 0x2192, 0x2193, 0x2039, 0x203A, 0x2014, 0x2022, 0x2026];
const K_ASCII: usize = 95;
const K_GLYPHS: usize = K_ASCII + 11;

#[derive(Clone, Copy, Default)]
struct Glyph {
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
    w: f32,
    h: f32,
    adv: f32,
}

#[derive(Clone, Copy)]
struct FontData {
    g: [Glyph; K_GLYPHS],
    height: f32,
}

impl Default for FontData {
    fn default() -> Self {
        FontData { g: [Glyph::default(); K_GLYPHS], height: 0.0 }
    }
}

fn glyph_index(cp: u32) -> usize {
    if (32..127).contains(&cp) {
        return (cp - 32) as usize;
    }
    for i in 0..K_GLYPHS - K_ASCII {
        if K_EXTRA[i] == cp {
            return K_ASCII + i;
        }
    }
    (b'?' as u32 - 32) as usize
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// The atlas: every font's glyphs drawn by GDI (grayscale antialiasing) into one R8 image
unsafe fn build_atlas(scale: f32, fonts: &mut [FontData; F_COUNT], pix: &mut Vec<u8>, aw: &mut i32, ah: &mut i32) -> bool {
    struct Spec {
        px: f32,
        weight: u32,
    }
    let spec: [Spec; F_COUNT] = [
        Spec { px: 15.0, weight: FW_NORMAL.0 },
        Spec { px: 15.0, weight: FW_SEMIBOLD.0 },
        Spec { px: 12.5, weight: FW_NORMAL.0 },
        Spec { px: 11.5, weight: FW_BOLD.0 },
        Spec { px: 23.0, weight: FW_BOLD.0 },
        Spec { px: 25.0, weight: FW_SEMIBOLD.0 },
    ];
    let face = wide("Segoe UI");
    let dc = CreateCompatibleDC(None);
    if dc.is_invalid() {
        return false;
    }
    let mut hf: [HFONT; F_COUNT] = std::array::from_fn(|_| HFONT::default());
    for f in 0..F_COUNT {
        hf[f] = CreateFontW(
            -(spec[f].px * scale).round() as i32,
            0,
            0,
            0,
            spec[f].weight as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_TT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            DEFAULT_PITCH.0 as u32,
            PCWSTR(face.as_ptr()),
        );
    }
    // the layout first: rows of cells, 2 px of room on each side
    *aw = 1024;
    #[derive(Clone, Copy, Default)]
    struct CellPos {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    }
    let mut cells = [[CellPos::default(); K_GLYPHS]; F_COUNT];
    let mut x = 0i32;
    let mut y = 0i32;
    let mut row_h = 0i32;
    for f in 0..F_COUNT {
        SelectObject(dc, HGDIOBJ(hf[f].0));
        let mut tm: TEXTMETRICW = std::mem::zeroed();
        let _ = GetTextMetricsW(dc, &mut tm);
        fonts[f].height = tm.tmHeight as f32;
        for i in 0..K_GLYPHS {
            let wc: u16 = if i < K_ASCII { (32 + i) as u16 } else { K_EXTRA[i - K_ASCII] as u16 };
            let mut sz = SIZE::default();
            let _ = GetTextExtentPoint32W(dc, &[wc], &mut sz);
            let w = sz.cx + 4;
            let h = tm.tmHeight + 2;
            if x + w > *aw {
                x = 0;
                y += row_h;
                row_h = 0;
            }
            cells[f][i] = CellPos { x, y, w, h };
            fonts[f].g[i].adv = sz.cx as f32;
            fonts[f].g[i].w = w as f32;
            fonts[f].g[i].h = h as f32;
            x += w;
            row_h = if h > row_h { h } else { row_h };
        }
    }
    *ah = 64;
    while *ah < y + row_h {
        *ah *= 2;
    }
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = *aw;
    bi.bmiHeader.biHeight = -*ah;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    bi.bmiHeader.biCompression = BI_RGB.0;
    let mut bits: *mut c_void = std::ptr::null_mut();
    let bmp = match CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
        Ok(b) => b,
        Err(_) => {
            for h in hf.iter() {
                let _ = DeleteObject(HGDIOBJ(h.0));
            }
            let _ = DeleteDC(dc);
            return false;
        }
    };
    let old = SelectObject(dc, HGDIOBJ(bmp.0));
    std::ptr::write_bytes(bits as *mut u8, 0, (*aw as usize) * (*ah as usize) * 4);
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, COLORREF(0x00FF_FFFF));
    for f in 0..F_COUNT {
        SelectObject(dc, HGDIOBJ(hf[f].0));
        for i in 0..K_GLYPHS {
            let wc: u16 = if i < K_ASCII { (32 + i) as u16 } else { K_EXTRA[i - K_ASCII] as u16 };
            let c = cells[f][i];
            let _ = TextOutW(dc, c.x + 2, c.y + 1, &[wc]);
            let g = &mut fonts[f].g[i];
            g.u0 = c.x as f32 / *aw as f32;
            g.v0 = c.y as f32 / *ah as f32;
            g.u1 = (c.x + c.w) as f32 / *aw as f32;
            g.v1 = (c.y + c.h) as f32 / *ah as f32;
        }
    }
    let _ = GdiFlush();
    pix.clear();
    pix.resize((*aw as usize) * (*ah as usize), 0);
    let b = bits as *const u8;
    for i in 0..pix.len() {
        pix[i] = *b.add(i * 4 + 1);
    }
    SelectObject(dc, old);
    let _ = DeleteObject(HGDIOBJ(bmp.0));
    for h in hf.iter() {
        let _ = DeleteObject(HGDIOBJ(h.0));
    }
    let _ = DeleteDC(dc);
    true
}

// the atlas the menu measures and draws with (D3D12: copied into a texture; the window: sampled on the CPU)
#[derive(Clone)]
struct FontAtlas {
    f: [FontData; F_COUNT],
    pix: Vec<u8>,
    w: i32,
    h: i32,
    scale: f32,
}

impl Default for FontAtlas {
    fn default() -> Self {
        FontAtlas { f: [FontData::default(); F_COUNT], pix: Vec::new(), w: 0, h: 0, scale: 0.0 }
    }
}

static G_FONT: Global<FontAtlas> = Global::new();

fn g_font_ref() -> *const FontAtlas {
    // (read-only view: the window's bands sample it; the atlas is rebuilt on the window's thread)
    unsafe { G_FONT.get_or_default() as *const FontAtlas }
}

// ---- the renderer ----

const K_SLOTS: usize = 3;
const K_MAX_QUADS: usize = 8192;

struct Slot {
    alloc: Option<ID3D12CommandAllocator>,
    buf: Option<ID3D12Resource>,
    map: *mut Quad,
    fence: u64,
}

struct PsoEntry {
    f: DXGI_FORMAT,
    p: Option<ID3D12PipelineState>,
}

struct Gfx {
    dev: Option<ID3D12Device>,
    rs: Option<ID3D12RootSignature>,
    pso: [PsoEntry; 6],
    rtv: Option<ID3D12DescriptorHeap>,
    srv: Option<ID3D12DescriptorHeap>,
    rtv_inc: u32,
    font: Option<ID3D12Resource>,
    font_up: Option<ID3D12Resource>,
    font_pending: bool,
    font_up_fence: u64,
    font_scale: f32,
    slot: [Slot; K_SLOTS],
    cl: Option<ID3D12GraphicsCommandList>,
    fence: Option<ID3D12Fence>,
    fence_val: u64,
    ev: HANDLE,
    cur: usize,
    ok: bool,
}

impl Default for Gfx {
    fn default() -> Self {
        Gfx {
            dev: None,
            rs: None,
            pso: std::array::from_fn(|_| PsoEntry { f: DXGI_FORMAT(0), p: None }),
            rtv: None,
            srv: None,
            rtv_inc: 0,
            font: None,
            font_up: None,
            font_pending: false,
            font_up_fence: 0,
            font_scale: 0.0,
            slot: std::array::from_fn(|_| Slot { alloc: None, buf: None, map: std::ptr::null_mut(), fence: 0 }),
            cl: None,
            fence: None,
            fence_val: 0,
            ev: HANDLE::default(),
            cur: 0,
            ok: false,
        }
    }
}

static G_GFX: Global<Gfx> = Global::new();

unsafe fn wait_fence(v: u64) {
    let g = G_GFX.get_or_default();
    let Some(f) = g.fence.as_ref() else { return };
    if f.GetCompletedValue() >= v {
        return;
    }
    let _ = f.SetEventOnCompletion(v, g.ev);
    let _ = WaitForSingleObject(g.ev, 2000);
}

unsafe fn gfx_release() {
    wait_fence(G_GFX.get_or_default().fence_val);
    let g = G_GFX.get_or_default();
    for s in g.slot.iter_mut() {
        s.alloc = None;
        s.buf = None;
        s.map = std::ptr::null_mut();
        s.fence = 0;
    }
    for p in g.pso.iter_mut() {
        p.p = None;
        p.f = DXGI_FORMAT(0);
    }
    g.cl = None;
    g.fence = None;
    g.rs = None;
    g.rtv = None;
    g.srv = None;
    g.font = None;
    g.font_up = None;
    g.dev = None;
    if !g.ev.is_invalid() {
        let _ = CloseHandle(g.ev);
        g.ev = HANDLE::default();
    }
    g.ok = false;
    g.font_scale = 0.0;
    g.fence_val = 0;
}

unsafe fn buffer(d: &ID3D12Device, size: u64, heap: D3D12_HEAP_TYPE) -> Option<ID3D12Resource> {
    let mut hp: D3D12_HEAP_PROPERTIES = std::mem::zeroed();
    hp.Type = heap;
    let mut bd: D3D12_RESOURCE_DESC = std::mem::zeroed();
    bd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    bd.Width = size;
    bd.Height = 1;
    bd.DepthOrArraySize = 1;
    bd.MipLevels = 1;
    bd.SampleDesc.Count = 1;
    bd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    let mut r: Option<ID3D12Resource> = None;
    match d.CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &bd, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut r) {
        Ok(()) => r,
        Err(_) => None,
    }
}

unsafe fn gfx_init(d: &ID3D12Device) -> bool {
    {
        let g = G_GFX.get_or_default();
        g.dev = Some(d.clone());
    }
    let mut range: D3D12_DESCRIPTOR_RANGE = std::mem::zeroed();
    range.RangeType = D3D12_DESCRIPTOR_RANGE_TYPE_SRV;
    range.NumDescriptors = 1;
    range.BaseShaderRegister = 1;
    let mut rp: [D3D12_ROOT_PARAMETER; 3] = std::mem::zeroed();
    {
        let mut c: D3D12_ROOT_CONSTANTS = std::mem::zeroed();
        c.Num32BitValues = 4;
        rp[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
        rp[0].Anonymous.Constants = c;
        let mut desc: D3D12_ROOT_DESCRIPTOR = std::mem::zeroed();
        desc.ShaderRegister = 0;
        rp[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV;
        rp[1].Anonymous.Descriptor = desc;
        rp[2].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        rp[2].Anonymous.DescriptorTable.NumDescriptorRanges = 1;
        rp[2].Anonymous.DescriptorTable.pDescriptorRanges = &range;
    }
    let mut samp: D3D12_STATIC_SAMPLER_DESC = std::mem::zeroed();
    samp.Filter = D3D12_FILTER_MIN_MAG_MIP_LINEAR;
    samp.AddressU = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
    samp.AddressV = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
    samp.AddressW = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
    samp.MaxLOD = D3D12_FLOAT32_MAX;
    let rd = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: 3,
        pParameters: rp.as_ptr(),
        NumStaticSamplers: 1,
        pStaticSamplers: &samp,
        Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
    };
    let mut blob: Option<ID3DBlob> = None;
    if D3D12SerializeRootSignature(&rd, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None).is_err() {
        return false;
    }
    let Some(blob) = blob else { return false };
    let data = std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize());
    let rs: ID3D12RootSignature = match d.CreateRootSignature(0, data) {
        Ok(r) => r,
        Err(_) => return false,
    };
    G_GFX.get_or_default().rs = Some(rs);
    let mut hd: D3D12_DESCRIPTOR_HEAP_DESC = std::mem::zeroed();
    hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_RTV;
    hd.NumDescriptors = K_SLOTS as u32;
    hd.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_NONE;
    let rtv: ID3D12DescriptorHeap = match d.CreateDescriptorHeap(&hd) {
        Ok(h) => h,
        Err(_) => return false,
    };
    {
        let g = G_GFX.get_or_default();
        g.rtv = Some(rtv);
        g.rtv_inc = d.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV);
    }
    let mut hd2: D3D12_DESCRIPTOR_HEAP_DESC = std::mem::zeroed();
    hd2.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
    hd2.NumDescriptors = 1;
    hd2.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
    let srv: ID3D12DescriptorHeap = match d.CreateDescriptorHeap(&hd2) {
        Ok(h) => h,
        Err(_) => return false,
    };
    G_GFX.get_or_default().srv = Some(srv);
    for i in 0..K_SLOTS {
        let alloc: ID3D12CommandAllocator = match d.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) {
            Ok(a) => a,
            Err(_) => return false,
        };
        let b = buffer(d, (std::mem::size_of::<Quad>() * K_MAX_QUADS) as u64, D3D12_HEAP_TYPE_UPLOAD);
        let mut p: *mut c_void = std::ptr::null_mut();
        let none = D3D12_RANGE { Begin: 0, End: 0 };
        {
            let g = G_GFX.get_or_default();
            g.slot[i].alloc = Some(alloc);
        }
        let Some(b) = b else { return false };
        if b.Map(0, Some(&none), Some(&mut p)).is_err() {
            return false;
        }
        let g = G_GFX.get_or_default();
        g.slot[i].buf = Some(b);
        g.slot[i].map = p as *mut Quad;
    }
    let (alloc0, cl) = {
        let g = G_GFX.get_or_default();
        (g.slot[0].alloc.clone(), None::<ID3D12GraphicsCommandList>)
    };
    let _ = cl;
    let cl: ID3D12GraphicsCommandList =
        match d.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, alloc0.as_ref().unwrap(), None::<&ID3D12PipelineState>) {
        Ok(c) => c,
        Err(_) => return false,
    };
    let _ = cl.Close();
    let fence: ID3D12Fence = match d.CreateFence(0, D3D12_FENCE_FLAG_NONE) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let ev = match CreateEventW(None, false, false, PCWSTR::null()) {
        Ok(e) => e,
        Err(_) => return false,
    };
    let g = G_GFX.get_or_default();
    g.cl = Some(cl);
    g.fence = Some(fence);
    g.ev = ev;
    g.ok = true;
    !g.ev.is_invalid()
}

unsafe fn pso_for(f: DXGI_FORMAT) -> Option<ID3D12PipelineState> {
    {
        let g = G_GFX.get_or_default();
        for p in g.pso.iter() {
            if let (Some(pso), pf) = (p.p.as_ref(), p.f) {
                if pf == f {
                    return Some(pso.clone());
                }
            }
        }
    }
    let rs = G_GFX.get_or_default().rs.clone()?;
    let mut pd: D3D12_GRAPHICS_PIPELINE_STATE_DESC = std::mem::zeroed();
    // (a non-owning copy of the root signature's pointer: the descriptor is not dropped)
    pd.pRootSignature = std::mem::ManuallyDrop::new(Some(ID3D12RootSignature::from_raw(rs.as_raw())));
    pd.VS.pShaderBytecode = OV_VS.as_ptr() as *const c_void;
    pd.VS.BytecodeLength = OV_VS.len();
    pd.PS.pShaderBytecode = OV_PS.as_ptr() as *const c_void;
    pd.PS.BytecodeLength = OV_PS.len();
    {
        let b = &mut pd.BlendState.RenderTarget[0];
        b.BlendEnable = BOOL(1);
        b.SrcBlend = D3D12_BLEND_SRC_ALPHA;
        b.DestBlend = D3D12_BLEND_INV_SRC_ALPHA;
        b.BlendOp = D3D12_BLEND_OP_ADD;
        b.SrcBlendAlpha = D3D12_BLEND_ZERO;
        b.DestBlendAlpha = D3D12_BLEND_ONE;
        b.BlendOpAlpha = D3D12_BLEND_OP_ADD;
        b.RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
    }
    pd.SampleMask = u32::MAX;
    pd.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
    pd.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
    pd.RasterizerState.DepthClipEnable = BOOL(1);
    pd.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    pd.NumRenderTargets = 1;
    pd.RTVFormats[0] = f;
    pd.SampleDesc.Count = 1;
    let dev = G_GFX.get_or_default().dev.clone()?;
    let p: ID3D12PipelineState = match dev.CreateGraphicsPipelineState(&pd) {
        Ok(p) => p,
        Err(_) => return None,
    };
    let g = G_GFX.get_or_default();
    for e in g.pso.iter_mut() {
        if e.p.is_none() {
            e.f = f;
            e.p = Some(p.clone());
            return Some(p);
        }
    }
    None
}

// the atlas at this scale: drawn by GDI, its texture made (copied on the next command list)
unsafe fn ensure_font(scale: f32) -> bool {
    let (have, fence_val) = {
        let g = G_GFX.get_or_default();
        (g.font.is_some() && (g.font_scale - scale).abs() < 0.01, g.fence_val)
    };
    if have {
        return true;
    }
    wait_fence(fence_val);
    {
        let g = G_GFX.get_or_default();
        g.font = None;
        g.font_up = None;
    }
    {
        let fa = G_FONT.get_or_default();
        if (fa.scale - scale).abs() >= 0.01 || fa.pix.is_empty() {
            if !build_atlas(scale, &mut fa.f, &mut fa.pix, &mut fa.w, &mut fa.h) {
                return false;
            }
            fa.scale = scale;
        }
    }
    let (fw, fh) = {
        let fa = G_FONT.get_or_default();
        (fa.w, fa.h)
    };
    let dev = match G_GFX.get_or_default().dev.clone() {
        Some(d) => d,
        None => return false,
    };
    let mut hp: D3D12_HEAP_PROPERTIES = std::mem::zeroed();
    hp.Type = D3D12_HEAP_TYPE_DEFAULT;
    let mut td: D3D12_RESOURCE_DESC = std::mem::zeroed();
    td.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    td.Width = fw as u64;
    td.Height = fh as u32;
    td.DepthOrArraySize = 1;
    td.MipLevels = 1;
    td.Format = DXGI_FORMAT_R8_UNORM;
    td.SampleDesc.Count = 1;
    let mut font: Option<ID3D12Resource> = None;
    if dev.CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &td, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut font).is_err() {
        return false;
    }
    let Some(font) = font else { return false };
    G_GFX.get_or_default().font = Some(font.clone());
    let up = buffer(&dev, (fw as u64) * (fh as u64), D3D12_HEAP_TYPE_UPLOAD); // (1024 wide: rows 256-aligned)
    let Some(up) = up else { return false };
    let mut m: *mut c_void = std::ptr::null_mut();
    if up.Map(0, None, Some(&mut m)).is_err() {
        return false;
    }
    {
        let fa = G_FONT.get_or_default();
        std::ptr::copy_nonoverlapping(fa.pix.as_ptr(), m as *mut u8, fa.pix.len());
    }
    let _ = up.Unmap(0, None);
    G_GFX.get_or_default().font_up = Some(up);
    let mut sd: D3D12_SHADER_RESOURCE_VIEW_DESC = std::mem::zeroed();
    sd.Format = DXGI_FORMAT_R8_UNORM;
    sd.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
    sd.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
    sd.Anonymous.Texture2D.MipLevels = 1;
    let srv = G_GFX.get_or_default().srv.clone().unwrap();
    dev.CreateShaderResourceView(&font, Some(&sd), srv.GetCPUDescriptorHandleForHeapStart());
    let g = G_GFX.get_or_default();
    g.font_pending = true;
    g.font_scale = scale;
    true
}

// ---- the UI: an immediate-mode draw list ----

struct Ui {
    q: Vec<Quad>,
    alpha: f32,                  // (the panel's fade)
    dx: f32,                     // (the slide)
    dy: f32,                     // (the scroll)
    s: f32,                      // (pixels per unit: the screen's height / 1080)
    clip0: f32,                  // (the rows kept within the panel's top and bottom)
    clip1: f32,
}

impl Ui {
    fn new() -> Self {
        Ui { q: Vec::new(), alpha: 1.0, dx: 0.0, dy: 0.0, s: 1.0, clip0: -1e9, clip1: 1e9 }
    }
    fn bxx(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, c0: C4, c1: C4, radius: f32, mode: i32, width: f32) {
        if self.q.len() >= K_MAX_QUADS {
            return;
        }
        let mut y0 = y0 + self.dy;
        let mut y1 = y1 + self.dy;
        if y1 <= self.clip0 || y0 >= self.clip1 {
            return;
        }
        y0 = y0.max(self.clip0);
        y1 = y1.min(self.clip1);
        self.q.push(Quad {
            rect: [x0 + self.dx, y0, x1 + self.dx, y1],
            uv: [0.0, 0.0, 0.0, 0.0],
            c0: [c0.r, c0.g, c0.b, c0.a * self.alpha],
            c1: [c1.r, c1.g, c1.b, c1.a * self.alpha],
            p: [radius, mode as f32, width, 0.0],
        });
    }
    fn bx(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, c: C4, radius: f32) {
        self.bxx(x0, y0, x1, y1, c, c, radius, 0, 0.0);
    }
    fn measure(&self, f: usize, t: &str, track: f32) -> f32 {
        let fa = unsafe { &*g_font_ref() };
        let mut w = 0.0f32;
        for ch in t.chars() {
            w += fa.f[f].g[glyph_index(ch as u32)].adv + track;
        }
        w
    }
    // text with its top at y; returns the pen's end
    fn text(&mut self, f: usize, x: f32, y: f32, t: &str, c: C4, track: f32) -> f32 {
        let fa = unsafe { &*g_font_ref() };
        let fd = &fa.f[f];
        let mut x = (x + self.dx + 0.5).floor() - self.dx;
        let y = (y + self.dy + 0.5).floor() - self.dy;
        for ch in t.chars() {
            let g = fd.g[glyph_index(ch as u32)];
            if self.q.len() < K_MAX_QUADS && g.adv > 0.0 && y - 1.0 + self.dy >= self.clip0 && y - 1.0 + g.h + self.dy <= self.clip1 {
                let a = c.a * self.alpha;
                self.q.push(Quad {
                    rect: [x - 2.0 + self.dx, y - 1.0 + self.dy, x - 2.0 + g.w + self.dx, y - 1.0 + g.h + self.dy],
                    uv: [g.u0, g.v0, g.u1, g.v1],
                    c0: [c.r, c.g, c.b, a],
                    c1: [c.r, c.g, c.b, a],
                    p: [0.0, 1.0, 0.0, 0.0],
                });
            }
            x += g.adv + track;
        }
        x
    }
    fn h(&self, f: usize) -> f32 {
        unsafe { (*g_font_ref()).f[f].height }
    }
}

// ---- the menu's state ----

const I_UPSCALER: usize = 0;
const I_COMPARE: usize = 1;
const I_SHMODE: usize = 2;
const I_SHARP: usize = 3;
const I_WEIGHT: usize = 4;
const I_SHIMMER: usize = 5;
const I_FGEN: usize = 6;
const I_RELIGHT: usize = 7;
const I_RAO: usize = 8;
const I_RGI: usize = 9;
const I_RGIDARK: usize = 10;
const I_RGICEIL: usize = 11;
const I_RRADIUS: usize = 12;
const I_RSCREEN: usize = 13;
const I_RCONTACT: usize = 14;
const I_RSPATIAL: usize = 15;
const I_RTEMP: usize = 16;
const I_TMIPS: usize = 17;
const I_TBACK: usize = 18;
const I_RSAMPLES: usize = 19;
const I_THALF: usize = 20;
const I_TCACAO: usize = 21;
const I_QCOS: usize = 22;
const I_QNRM: usize = 23;
const I_GWIDE: usize = 24;
const I_QFALL: usize = 25;
const I_RFADE: usize = 26;
const I_QBLUE: usize = 27;
const I_XEDGE: usize = 28;
const I_XATROUS: usize = 29;
const I_TUNI: usize = 30;
const I_CKGI: usize = 31;
const I_CKFUSE: usize = 32;
const I_FULL2: usize = 33;
const I_XINTER: usize = 34;
const I_XFAR: usize = 35;
const I_RLEXP: usize = 36;
const I_RCURVE: usize = 37;
const I_DEBUG: usize = 38;
const I_INDICATOR: usize = 39;
const I_BUTTONS: usize = 40;
const I_COUNT: usize = 41;

#[derive(Clone, Copy)]
struct Key {
    vk: i32,
    down: bool,
    next: f64,
}

impl Key {
    const fn new(vk: i32) -> Self {
        Key { vk, down: false, next: 0.0 }
    }
    const fn default_key() -> Self {
        Key { vk: 0, down: false, next: 0.0 }
    }
}

// the frame times (ms) and Vesta SR's GPU time, a ring; their averages over half a second
const K_RING: usize = 256;

#[derive(Clone)]
struct Perf {
    frameMs: [f32; K_RING],
    upMs: [f32; K_RING],
    head: usize,
    count: usize,
    fpsAcc: f64,
    fpsN: i32,
    fps: f32,
    avgFrame: f32,
    avgUp: f32,
    fpsT: f64,
}

impl Default for Perf {
    fn default() -> Self {
        Perf {
            frameMs: [0.0; K_RING],
            upMs: [0.0; K_RING],
            head: 0,
            count: 0,
            fpsAcc: 0.0,
            fpsN: 0,
            fps: 0.0,
            avgFrame: 0.0,
            avgUp: 0.0,
            fpsT: 0.0,
        }
    }
}

#[allow(dead_code)]
#[derive(Clone)]
struct Menu {
    // (its Perf: a copy of the registry, taken before each draw)
    frameMs: [f32; K_RING],
    upMs: [f32; K_RING],
    head: usize,
    count: usize,
    fpsAcc: f64,
    fpsN: i32,
    fps: f32,
    avgFrame: f32,
    avgUp: f32,
    fpsT: f64,

    open: bool,
    anim: f32, // (0 hidden - 1 shown)
    sel: usize,
    btn: usize,
    scroll: f32,
    toastUntil: f64,
    toast: String,
    toastOk: bool,
    kMenu: Key,
    kUp: Key,
    kDown: Key,
    kLeft: Key,
    kRight: Key,
    kEnter: Key,
    kBack: Key,
    lmb: bool,
    drag: i32, // (the slider the mouse holds)
    relight: bool,  // (Vesta Relight on: its sliders shown)
    sharpOff: bool, // (the sharpening off: its slider hidden)
    unified: bool,  // (the unified filter on: CACAO's and the a-trous filter's toggles hidden)
    checker: bool,  // (the resolution checkerboard: its toggles shown)
    // the curves editor: its graph (gx0, gy0, gx1, gy1, in the rows' coordinates), the point selected, the point the
    // mouse holds (-1 none), the keyboard's editing, the last click (a double click resets), the UI's scale
    cg: [f32; 4],
    curveSel: i32,
    curveDrag: i32,
    curveEdit: bool,
    lastClick: f64,
    lastClickX: f32,
    lastClickY: f32,
    uiS: f32,
    rowY: [f32; I_COUNT],
    rowH: [f32; I_COUNT],
    btnX: [[f32; 2]; 3],
    trackX0: f32,
    trackX1: f32,
    panel: [f32; 4], // (on screen)
    hwnd: HWND,
    main: usize, // (the swap chain drawn on: the largest seen - compared, never used)
    mainArea: u32,
    bbW: u32,
    bbH: u32,
    mainT: f64, // (its last Present)
    colorSpaceHdr10: i32, // (SetColorSpace1's: -1 unknown)

    lastT: f64,
    hasLastT: bool,
}

impl Default for Menu {
    fn default() -> Self {
        Menu {
            frameMs: [0.0; K_RING],
            upMs: [0.0; K_RING],
            head: 0,
            count: 0,
            fpsAcc: 0.0,
            fpsN: 0,
            fps: 0.0,
            avgFrame: 0.0,
            avgUp: 0.0,
            fpsT: 0.0,
            open: false,
            anim: 0.0,
            sel: I_SHARP,
            btn: 0,
            scroll: 0.0,
            toastUntil: 0.0,
            toast: String::new(),
            toastOk: true,
            kMenu: Key::default_key(),
            kUp: Key::new(VK_UP.0 as i32),
            kDown: Key::new(VK_DOWN.0 as i32),
            kLeft: Key::new(VK_LEFT.0 as i32),
            kRight: Key::new(VK_RIGHT.0 as i32),
            kEnter: Key::new(VK_RETURN.0 as i32),
            kBack: Key::new(VK_BACK.0 as i32),
            lmb: false,
            drag: -1,
            relight: false,
            sharpOff: false,
            unified: true,
            checker: false,
            cg: [0.0; 4],
            curveSel: 0,
            curveDrag: -1,
            curveEdit: false,
            lastClick: 0.0,
            lastClickX: 0.0,
            lastClickY: 0.0,
            uiS: 1.0,
            rowY: [0.0; I_COUNT],
            rowH: [0.0; I_COUNT],
            btnX: [[0.0; 2]; 3],
            trackX0: 0.0,
            trackX1: 0.0,
            panel: [0.0; 4],
            hwnd: HWND::default(),
            main: 0,
            mainArea: 0,
            bbW: 0,
            bbH: 0,
            mainT: 0.0,
            colorSpaceHdr10: -1,
            lastT: 0.0,
            hasLastT: false,
        }
    }
}

static G_M: Global<Menu> = Global::new();

fn qpc() -> i64 {
    let mut t = 0i64;
    unsafe {
        let _ = QueryPerformanceCounter(&mut t);
    }
    t
}

static G_QPC_MS: AtomicU64 = AtomicU64::new(0);

fn qpc_ms() -> f64 {
    f64::from_bits(G_QPC_MS.load(Ordering::Relaxed))
}

fn set_qpc_ms(v: f64) {
    G_QPC_MS.store(v.to_bits(), Ordering::Relaxed);
}

fn now_ms() -> f64 {
    qpc() as f64 * qpc_ms()
}

static G_MENU_SHOWN: AtomicBool = AtomicBool::new(false); // (the window procedure's: keep the arrows from the game)
static G_MENU_KEY: AtomicI32 = AtomicI32::new(0);

static PERF: OnceLock<Mutex<Perf>> = OnceLock::new();
fn perf() -> &'static Mutex<Perf> {
    PERF.get_or_init(|| Mutex::new(Perf::default()))
}

static MU: OnceLock<Mutex<()>> = OnceLock::new();
fn mu() -> &'static Mutex<()> {
    MU.get_or_init(|| Mutex::new(()))
}

static LAST_FRAME_QPC: AtomicI64 = AtomicI64::new(0);

// One frame: its time since the last, Vesta SR's GPU time
unsafe fn record_frame() {
    let q = qpc();
    let last = LAST_FRAME_QPC.load(Ordering::SeqCst);
    if last != 0 {
        let (active, up_ms, last_qpc) = {
            let st = platform::stats().lock().unwrap();
            (st.active, st.upscaleMs, st.lastQpc)
        };
        let m = qpc_ms();
        let t = q as f64 * m;
        let ms = ((q - last) as f64 * m) as f32;
        let age = (q - last_qpc) as f64 * m;
        let mut p = perf().lock().unwrap();
        let head = p.head;
        p.frameMs[head] = ms;
        p.upMs[head] = if age < 500.0 && active { up_ms } else { 0.0 };
        p.head = (head + 1) % K_RING;
        if p.count < K_RING {
            p.count += 1;
        }
        p.fpsAcc += ms as f64;
        p.fpsN += 1;
        if t - p.fpsT > 500.0 && p.fpsN != 0 {
            p.avgFrame = (p.fpsAcc / p.fpsN as f64) as f32;
            p.fps = 1000.0 / p.avgFrame;
            let mut su = 0.0f32;
            let mut nu = 0i32;
            let n = p.fpsN.min(K_RING as i32);
            for i in 0..n {
                let idx = ((p.head as i32 - 1 - i + K_RING as i32) % K_RING as i32) as usize;
                let v = p.upMs[idx];
                if v > 0.0 {
                    su += v;
                    nu += 1;
                }
            }
            p.avgUp = if nu != 0 { su / nu as f32 } else { 0.0 };
            p.fpsAcc = 0.0;
            p.fpsN = 0;
            p.fpsT = t;
        }
    }
    LAST_FRAME_QPC.store(q, Ordering::SeqCst);
}

unsafe fn take_perf() {
    let p = perf().lock().unwrap();
    let g = G_M.get_or_default();
    g.frameMs = p.frameMs;
    g.upMs = p.upMs;
    g.head = p.head;
    g.count = p.count;
    g.fpsAcc = p.fpsAcc;
    g.fpsN = p.fpsN;
    g.fps = p.fps;
    g.avgFrame = p.avgFrame;
    g.avgUp = p.avgUp;
    g.fpsT = p.fpsT;
}

unsafe fn key_pressed(k: &mut Key, t: f64, repeat: bool) -> bool {
    let d = (GetAsyncKeyState(k.vk) as u16 & 0x8000) != 0;
    let mut fire = false;
    if d && !k.down {
        fire = true;
        k.next = t + 380.0;
    } else if d && repeat && t >= k.next {
        fire = true;
        k.next = t + 55.0;
    }
    k.down = d;
    fire
}

// the frame weight FSR 3.1's settings set (a preset, or the game) while not overridden; -1 none
unsafe fn fsr_weight(s: &VestaSettings) -> f32 {
    if s.frameWeightOverride {
        -1.0
    } else {
        platform::stats().lock().unwrap().fsrFrameWeight
    }
}

// the curves editor under Vesta Relight (the curve is also ini curve)
const K_CURVES_EDITOR: bool = false;

unsafe fn visible(i: usize) -> bool {
    let (relight, sharp_off) = {
        let g = G_M.get_or_default();
        (g.relight, g.sharpOff)
    };
    let (has_real, backend) = {
        let st = platform::stats().lock().unwrap();
        (st.hasReal, st.backend)
    };
    if i == I_SHARP {
        return !sharp_off;
    }
    if i == I_UPSCALER || i == I_COMPARE {
        return has_real;
    }
    if i == I_RELIGHT {
        return backend != 2; // (D3D11: no Vesta Relight)
    }
    if i == I_FGEN {
        return false; // (frame generation: for later - ini frame_gen)
    }
    // (Relight's: the AO and GI strengths, the samples, its filters, the albedo's and the local exposure's strengths,
    // the AO's fade, the AO tests, the curves editor; the rest ini keys)
    if i == I_RAO || i == I_RGI || i == I_RSAMPLES || i == I_THALF {
        return relight;
    }
    if i == I_CKGI || i == I_CKFUSE {
        return false; // (the checkerboard's: ini keys)
    }
    if i == I_FULL2 {
        return false;
    }
    if i == I_TUNI || i == I_TCACAO || i == I_XATROUS {
        return false; // (the filters: ini keys ao_unified, ao_cacao, ao_atrous)
    }
    if i == I_RCURVE {
        return K_CURVES_EDITOR && relight;
    }
    if i >= I_RAO && i <= I_RLEXP {
        return false; // (Relight's other settings: ini keys)
    }
    true
}

// the sliders' and choices' ranges
#[derive(Clone, Copy)]
struct Range {
    lo: f32,
    hi: f32,
    step: f32,
}

fn range_of(i: usize) -> Range {
    match i {
        I_SHARP => Range { lo: 0.0, hi: 1.0, step: 0.05 },
        I_WEIGHT => Range { lo: 0.25, hi: 4.0, step: 0.25 },
        I_RAO => Range { lo: 0.0, hi: 1.0, step: 0.05 },
        I_RGI => Range { lo: 0.0, hi: 4.0, step: 0.1 },
        I_RGIDARK => Range { lo: 0.0, hi: 4.0, step: 0.1 },
        I_RGICEIL => Range { lo: 0.0, hi: 4.0, step: 0.25 },
        I_RRADIUS => Range { lo: 0.0, hi: 16.0, step: 0.5 },
        I_RSCREEN => Range { lo: 0.05, hi: 0.5, step: 0.05 },
        I_RCONTACT => Range { lo: 0.0, hi: 4.0, step: 0.25 },
        I_RSPATIAL => Range { lo: 1.0, hi: 2.0, step: 0.25 },
        I_RSAMPLES => Range { lo: 4.0, hi: 32.0, step: 4.0 },
        I_RFADE => Range { lo: 0.0, hi: 300.0, step: 10.0 },
        I_RLEXP => Range { lo: 0.0, hi: 1.0, step: 0.05 },
        _ => Range { lo: 0.0, hi: 1.0, step: 1.0 },
    }
}

fn slider_get(s: &VestaSettings, i: usize) -> Option<f32> {
    Some(match i {
        I_SHARP => s.sharpness,
        I_WEIGHT => s.frameWeight,
        I_RAO => s.aoStrength,
        I_RGI => s.giStrength,
        I_RGIDARK => s.giDark,
        I_RGICEIL => s.giCeiling,
        I_RRADIUS => s.aoRadius,
        I_RSCREEN => s.aoScreen,
        I_RCONTACT => s.aoContact,
        I_RSPATIAL => s.aoSpatial,
        I_RSAMPLES => s.aoSamples,
        I_RFADE => s.aoFadeMeters,
        I_RLEXP => s.fxLocalExp,
        _ => return None,
    })
}

fn slider_set(s: &mut VestaSettings, i: usize, v: f32) -> bool {
    match i {
        I_SHARP => s.sharpness = v,
        I_WEIGHT => s.frameWeight = v,
        I_RAO => s.aoStrength = v,
        I_RGI => s.giStrength = v,
        I_RGIDARK => s.giDark = v,
        I_RGICEIL => s.giCeiling = v,
        I_RRADIUS => s.aoRadius = v,
        I_RSCREEN => s.aoScreen = v,
        I_RCONTACT => s.aoContact = v,
        I_RSPATIAL => s.aoSpatial = v,
        I_RSAMPLES => s.aoSamples = v,
        I_RFADE => s.aoFadeMeters = v,
        I_RLEXP => s.fxLocalExp = v,
        _ => return false,
    }
    true
}

const K_SHIMMER: [f32; 11] = [-1.0, 0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9];
const K_SHIMMER_COUNT: usize = 11;
const K_DEBUG_NAMES: [&str; 8] = [
    "Off",
    "Motion",
    "New frame's share",
    "Stability",
    "Clip / cut / confidence",
    "Reprojection error",
    "Warp (history red, frame cyan)",
    "Jitter",
];

// the curve's points: k kept between its neighbours (0.01 apart) and in [0, 1]; a point added at (x, y) - its index,
// -1: none (8 already, or too near one); an inner point removed
fn curve_clamp(s: &mut VestaSettings, k: usize) {
    let n = s.curveN as usize;
    let lo = if k > 0 { s.curveX[k - 1] + 0.01 } else { 0.0 };
    let hi = if k + 1 < n { s.curveX[k + 1] - 0.01 } else { 1.0 };
    s.curveX[k] = s.curveX[k].max(lo).min(hi);
    s.curveY[k] = s.curveY[k].max(0.0).min(1.0);
}

fn curve_add(s: &mut VestaSettings, x: f32, y: f32) -> i32 {
    let n = s.curveN as usize;
    if n >= 8 || x <= s.curveX[0] + 0.01 || x >= s.curveX[n - 1] - 0.01 {
        return -1;
    }
    let mut k = 1usize;
    while k < n && s.curveX[k] < x {
        k += 1;
    }
    if x - s.curveX[k - 1] < 0.01 || s.curveX[k] - x < 0.01 {
        return -1;
    }
    for i in (k + 1..=n).rev() {
        s.curveX[i] = s.curveX[i - 1];
        s.curveY[i] = s.curveY[i - 1];
    }
    s.curveX[k] = x;
    s.curveY[k] = y.max(0.0).min(1.0);
    s.curveN = n as i32 + 1;
    k as i32
}

fn curve_remove(s: &mut VestaSettings, k: usize) {
    if k == 0 || k + 1 >= s.curveN as usize {
        return;
    }
    for i in k..(s.curveN as usize - 1) {
        s.curveX[i] = s.curveX[i + 1];
        s.curveY[i] = s.curveY[i + 1];
    }
    s.curveN -= 1;
}

fn curve_reset(s: &mut VestaSettings) {
    // (to the line, as Photoshop's; Defaults: the default curve)
    s.curveN = 2;
    for i in 0..8 {
        s.curveX[i] = if i == 1 { 1.0 } else { 0.0 };
        s.curveY[i] = if i == 1 { 1.0 } else { 0.0 };
    }
}

fn curve_line(s: &VestaSettings) -> bool {
    s.curveN < 2
        || (s.curveN == 2 && s.curveX[0] == 0.0 && s.curveY[0] == 0.0 && s.curveX[1] == 1.0 && s.curveY[1] == 1.0)
}

fn curve_y2(n: usize, x: &[f32; 8], y: &[f32; 8], y2: &mut [f32; 8]) {
    let mut u = [0.0f32; 8];
    y2[0] = 0.0;
    u[0] = 0.0;
    for i in 1..n.saturating_sub(1) {
        let sig = (x[i] - x[i - 1]) / (x[i + 1] - x[i - 1]);
        let p = sig * y2[i - 1] + 2.0;
        y2[i] = (sig - 1.0) / p;
        let d = (y[i + 1] - y[i]) / (x[i + 1] - x[i]) - (y[i] - y[i - 1]) / (x[i] - x[i - 1]);
        u[i] = (6.0 * d / (x[i + 1] - x[i - 1]) - sig * u[i - 1]) / p;
    }
    if n >= 1 {
        y2[n - 1] = 0.0;
    }
    let mut k = n as i32 - 2;
    while k >= 0 {
        y2[k as usize] = y2[k as usize] * y2[k as usize + 1] + u[k as usize];
        k -= 1;
    }
}

fn curve_at(n: usize, x: &[f32; 8], y: &[f32; 8], y2: &[f32; 8], t: f32) -> f32 {
    if t <= x[0] {
        return y[0];
    }
    if t >= x[n - 1] {
        return y[n - 1];
    }
    let mut k = 0usize;
    for i in 1..n.saturating_sub(1) {
        if t >= x[i] {
            k = i;
        }
    }
    let h = if x[k + 1] - x[k] > 1e-5 { x[k + 1] - x[k] } else { 1e-5 };
    let a = (x[k + 1] - t) / h;
    let b = (t - x[k]) / h;
    let v = a * y[k] + b * y[k + 1] + ((a * a * a - a) * y2[k] + (b * b * b - b) * y2[k + 1]) * h * h / 6.0;
    if v < 0.0 {
        0.0
    } else if v > 1.0 {
        1.0
    } else {
        v
    }
}

fn shimmer_index(v: f32) -> usize {
    let mut best = 0usize;
    for i in 0..K_SHIMMER_COUNT {
        if (K_SHIMMER[i] - v).abs() < (K_SHIMMER[best] - v).abs() {
            best = i;
        }
    }
    best
}

// the on / off rows (a click anywhere on them flips them)
fn is_toggle(i: usize) -> bool {
    matches!(
        i,
        I_INDICATOR
            | I_RELIGHT
            | I_RTEMP
            | I_TMIPS
            | I_TBACK
            | I_TCACAO
            | I_QCOS
            | I_QNRM
            | I_GWIDE
            | I_QFALL
            | I_QBLUE
            | I_XEDGE
            | I_XATROUS
            | I_TUNI
            | I_CKGI
            | I_CKFUSE
            | I_FULL2
            | I_XINTER
            | I_XFAR
    )
}

// one step of item i (dir -1, +1; 0: Enter); true: the settings changed
unsafe fn adjust(s: &mut VestaSettings, i: usize, dir: i32) -> bool {
    let d = VestaSettings::default();
    match i {
        I_UPSCALER => {
            REQ_TOGGLE.store(1, Ordering::SeqCst);
            return false;
        }
        I_COMPARE => {
            REQ_COMPARE.store(1, Ordering::SeqCst);
            return false;
        }
        I_SHARP | I_WEIGHT | I_RAO | I_RGI | I_RGIDARK | I_RGICEIL | I_RRADIUS | I_RSCREEN | I_RCONTACT | I_RSPATIAL
        | I_RSAMPLES | I_RFADE | I_RLEXP => {
            let mut v = slider_get(s, i).unwrap();
            let r = range_of(i);
            // (the frame weight: moved, it overrides FSR 3.1's settings' - the presets - from the weight in use;
            // Enter, back to theirs)
            if i == I_WEIGHT && dir != 0 && fsr_weight(s) >= 0.0 {
                v = fsr_weight(s);
            }
            if i == I_WEIGHT {
                s.frameWeightOverride = dir != 0 && (s.frameWeightOverride || fsr_weight(s) >= 0.0);
            }
            if dir == 0 {
                v = slider_get(&d, i).unwrap(); // (Enter: back to the default)
            } else {
                v = (((v + dir as f32 * r.step) / r.step).round() * r.step).max(r.lo).min(r.hi);
            }
            slider_set(s, i, v);
            return true;
        }
        I_SHIMMER => {
            let k = (shimmer_index(s.antiShimmer) + if dir < 0 { K_SHIMMER_COUNT - 1 } else { 1 }) % K_SHIMMER_COUNT;
            s.antiShimmer = K_SHIMMER[k];
            return true;
        }
        I_DEBUG => {
            // (Off, 2 - 7: the motion view, 1, from the ini only)
            const ORDER: [i32; 7] = [0, 2, 3, 4, 5, 6, 7];
            let mut k = 0usize;
            for j in 0..7 {
                if ORDER[j] == s.debugView {
                    k = j;
                }
            }
            s.debugView = ORDER[(k + if dir < 0 { 6 } else { 1 }) % 7];
            return true;
        }
        I_INDICATOR => {
            s.indicator = !s.indicator;
            return true;
        }
        I_SHMODE => {
            s.sharpenMode = (s.sharpenMode + if dir < 0 { 2 } else { 1 }) % 3;
            return true;
        }
        I_FGEN => {
            if platform::stats().lock().unwrap().fgMode == 2 {
                s.fgAmd = !s.fgAmd;
            }
            return true;
        }
        I_RELIGHT => {
            s.relight = !s.relight;
            return true;
        }
        I_RTEMP => {
            s.aoTemporal = !s.aoTemporal;
            return true;
        }
        I_TMIPS => {
            s.aoMips = !s.aoMips;
            return true;
        }
        I_TBACK => {
            s.aoBackBoost = !s.aoBackBoost;
            return true;
        }
        I_THALF => {
            // (Full, Half, Checkerboard - ao_resolution_mode 0, 2; Checkerboard D3D12's)
            let backend = platform::stats().lock().unwrap().backend;
            let nk: i32 = if backend == 0 { 3 } else { 2 };
            let mut k = if !s.aoHalf {
                0
            } else if s.aoResMode == 2 && nk == 3 {
                2
            } else {
                1
            };
            k = (k + if dir < 0 { nk - 1 } else { 1 }) % nk;
            s.aoHalf = k > 0;
            s.aoResMode = if k == 2 { 2 } else { 0 };
            return true;
        }
        I_TCACAO => {
            s.aoCacao = !s.aoCacao;
            return true;
        }
        I_QFALL => {
            s.aoGiFalloff = !s.aoGiFalloff;
            return true;
        }
        I_QBLUE => {
            s.aoBlueNoise = !s.aoBlueNoise;
            return true;
        }
        I_XEDGE => {
            s.aoEdgeFill = !s.aoEdgeFill;
            return true;
        }
        I_XATROUS => {
            s.aoAtrous = !s.aoAtrous;
            return true;
        }
        I_TUNI => {
            s.aoUnified = !s.aoUnified;
            return true;
        }
        I_CKGI => {
            s.aoCkGiHalf = !s.aoCkGiHalf;
            return true;
        }
        I_CKFUSE => {
            s.aoCkFuse = !s.aoCkFuse;
            return true;
        }
        I_FULL2 => {
            s.aoFull2Pass = !s.aoFull2Pass;
            return true;
        }
        I_XINTER => {
            s.aoGiInterleave = !s.aoGiInterleave;
            return true;
        }
        I_XFAR => {
            s.aoFarCheap = !s.aoFarCheap;
            return true;
        }
        I_QCOS => {
            s.aoEmitterCos = !s.aoEmitterCos;
            return true;
        }
        I_QNRM => {
            s.aoBetterNormals = !s.aoBetterNormals;
            return true;
        }
        I_GWIDE => {
            s.aoGiWide = !s.aoGiWide;
            return true;
        }
        _ => {}
    }
    false
}

unsafe fn show_toast(t: &str, ok: bool) {
    let g = G_M.get_or_default();
    g.toast = t.chars().take(63).collect();
    g.toastOk = ok;
    g.toastUntil = now_ms() + 2500.0;
}

unsafe fn press_button(s: &mut VestaSettings, b: i32, changed: &mut bool) {
    if b == 0 {
        let ok = save_settings();
        show_toast(if ok { "Saved to vesta.ini" } else { "Could not write vesta.ini" }, ok);
    } else if b == 1 {
        *s = VestaSettings::default();
        *changed = true;
        show_toast("Defaults restored (not saved yet)", true);
    } else {
        platform::request_reload();
        // (vesta.ini read again: the menu key with it, as the original's load_config reads it)
        G_MENU_KEY.store(read_menu_key(), Ordering::SeqCst);
        show_toast("vesta.ini read again", true);
    }
}

fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t).powf(3.0)
}

fn api_name(api: i32) -> &'static str {
    if api == 2 {
        "XeSS"
    } else if api == 3 {
        "DLSS"
    } else {
        "FSR"
    }
}

// ---- the panel ----

fn draw_toggle(u: &mut Ui, x1: f32, yc: f32, on: bool) {
    let w = 34.0 * u.s;
    let h = 18.0 * u.s;
    let x0 = x1 - w;
    u.bx(x0, yc - h / 2.0, x1, yc + h / 2.0, if on { K_ACCENT } else { rgba(0xFFFFFF, 0.14) }, h / 2.0);
    let k = 14.0 * u.s;
    let kx = if on { x1 - 2.0 * u.s - k } else { x0 + 2.0 * u.s };
    u.bx(kx, yc - k / 2.0, kx + k, yc + k / 2.0, rgba(if on { 0x0B1F1C } else { 0xE6E8EC }, 1.0), k / 2.0);
}

fn draw_choice(u: &mut Ui, x1: f32, y: f32, v: &str, sel: bool) {
    let w = u.measure(F_VALUE, v, 0.0);
    let ax = x1 - 10.0 * u.s;
    u.text(F_VALUE, ax, y, "\u{203A}", if sel { K_ACCENT } else { K_TEXT3 }, 0.0);
    let vx = ax - 8.0 * u.s - w;
    u.text(F_VALUE, vx, y, v, K_TEXT, 0.0);
    u.text(F_VALUE, vx - 16.0 * u.s, y, "\u{2039}", if sel { K_ACCENT } else { K_TEXT3 }, 0.0);
    let _ = ax;
}

unsafe fn section(u: &mut Ui, y: &mut f32, x0: f32, s: f32, t: &str) {
    u.text(F_CAPS, x0, *y, t, K_TEXT3, 1.2 * s);
    *y += u.h(F_CAPS) + 8.0 * s;
}

unsafe fn row_bg(u: &mut Ui, i: usize, y: f32, rh: f32, rx0: f32, rx1: f32, s: f32) {
    {
        let g = G_M.get_or_default();
        g.rowY[i] = y;
        g.rowH[i] = rh;
    }
    if G_M.get_or_default().sel == i {
        u.bx(rx0, y, rx1, y + rh, K_SEL, 10.0 * s);
        u.bxx(rx0, y, rx1, y + rh, with_a(K_ACCENT, 0.9), with_a(K_ACCENT, 0.9), 10.0 * s, 2, 1.5 * s);
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn toggle_row(u: &mut Ui, i: usize, y: &mut f32, label: &str, on: bool, x0: f32, x1: f32, s: f32, lh: f32) {
    let rh = 38.0 * s;
    row_bg(u, i, *y, rh, x0 - 8.0 * s, x1 + 8.0 * s, s);
    u.text(F_BODY, x0, *y + (rh - lh) / 2.0, label, K_TEXT, 0.0);
    draw_toggle(u, x1, *y + rh / 2.0, on);
    *y += rh + 2.0 * s;
}

#[allow(clippy::too_many_arguments)]
unsafe fn choice_row(u: &mut Ui, i: usize, y: &mut f32, label: &str, v: &str, x0: f32, x1: f32, s: f32, lh: f32) {
    let rh = 38.0 * s;
    row_bg(u, i, *y, rh, x0 - 8.0 * s, x1 + 8.0 * s, s);
    u.text(F_BODY, x0, *y + (rh - lh) / 2.0, label, K_TEXT, 0.0);
    let sel = G_M.get_or_default().sel == i;
    draw_choice(u, x1, *y + (rh - u.h(F_VALUE)) / 2.0, v, sel);
    *y += rh + 2.0 * s;
}

#[allow(clippy::too_many_arguments)]
unsafe fn slider_row_of(
    u: &mut Ui,
    sv: &VestaSettings,
    i: usize,
    y: &mut f32,
    label: &str,
    hint: Option<&str>,
    x0: f32,
    x1: f32,
    s: f32,
    lh: f32,
) {
    let rh = 54.0 * s;
    row_bg(u, i, *y, rh, x0 - 8.0 * s, x1 + 8.0 * s, s);
    let d = VestaSettings::default();
    let v = slider_get(sv, i).unwrap_or(0.0);
    let dv = slider_get(&d, i).unwrap_or(0.0);
    let r = range_of(i);
    let ty = *y + 8.0 * s;
    u.text(F_BODY, x0, ty, label, K_TEXT, 0.0);
    let mut b = if r.step >= 1.0 { format!("{:.0}", v) } else { format!("{:.2}", v) };
    if i == I_RFADE {
        b = if v <= 0.0 { "Off".to_string() } else { format!("{:.0} m", v) };
    }
    let bw = u.measure(F_VALUE, &b, 0.0);
    let sel = G_M.get_or_default().sel == i;
    u.text(F_VALUE, x1 - bw, ty, &b, if sel { K_ACCENT } else { K_TEXT }, 0.0);
    if let Some(hnt) = hint {
        let lw = u.measure(F_BODY, label, 0.0);
        u.text(F_SMALL, x0 + lw + 8.0 * s, ty + (lh - u.h(F_SMALL)) / 2.0 + 1.0 * s, hnt, K_TEXT3, 0.0);
    }
    let ky = *y + rh - 14.0 * s;
    let th = 4.0 * s;
    let t = (v - r.lo) / (r.hi - r.lo);
    let td = (dv - r.lo) / (r.hi - r.lo);
    let kx = x0 + t * (x1 - x0);
    u.bx(x0, ky - th / 2.0, x1, ky + th / 2.0, rgba(0xFFFFFF, 0.12), th / 2.0);
    u.bxx(x0, ky - th / 2.0, kx, ky + th / 2.0, with_a(K_ACCENT, 0.85), K_ACCENT, th / 2.0, 0, 0.0);
    let dx = x0 + td * (x1 - x0);
    u.bx(dx - 1.0 * s, ky - 6.0 * s, dx + 1.0 * s, ky + 6.0 * s, rgba(0xFFFFFF, 0.25), 1.0 * s);
    let k = if sel { 14.0 } else { 12.0 } * s;
    u.bx(kx - k / 2.0, ky - k / 2.0, kx + k / 2.0, ky + k / 2.0, rgba(0xFFFFFF, 1.0), k / 2.0);
    *y += rh + 2.0 * s;
}

// The panel into u; returns the content's height (for the scroll)
unsafe fn build(u: &mut Ui, s: &VestaSettings, _w: f32, h: f32) -> f32 {
    let sc = u.s;
    let pw = 372.0 * sc;
    let m = 16.0 * sc;
    let pad = 20.0 * sc;
    let px0 = m;
    let py0 = m;
    let px1 = m + pw;
    let py1 = h - m;
    {
        let g = G_M.get_or_default();
        g.panel = [px0 + u.dx, py0, px1 + u.dx, py1];
    }
    // the panel: a soft shadow, the card, its edge
    let sdy = u.dy;
    u.dy = 0.0;
    for i in (1..=3).rev() {
        let fi = i as f32;
        u.bx(px0 - fi * 4.0 * sc, py0 - fi * 2.0 * sc, px1 + fi * 4.0 * sc, py1 + fi * 6.0 * sc, rgba(0, 0.10), 20.0 * sc + fi * 4.0 * sc);
    }
    u.bxx(px0, py0, px1, py1, K_PANEL_TOP, K_PANEL_BOTTOM, 18.0 * sc, 0, 0.0);
    u.bxx(px0, py0, px1, py1, rgba(0xFFFFFF, 0.08), rgba(0xFFFFFF, 0.03), 18.0 * sc, 2, 1.0);
    u.dy = sdy;
    // (the rows within the panel, above its footer: the curves editor makes them taller than it)
    u.clip0 = py0 + 2.0 * sc;
    u.clip1 = py1 - pad - u.h(F_SMALL) - 10.0 * sc;
    let x0 = px0 + pad;
    let x1 = px1 - pad;
    let mut y = py0 + pad;

    // the header: the name, the version, the state
    let tx = u.text(F_TITLE, x0, y, "Vesta SR", K_TEXT, 0.0);
    let ver = env!("CARGO_PKG_VERSION");
    let vw = u.measure(F_SMALL, ver, 0.0) + 12.0 * sc;
    let vy = y + (u.h(F_TITLE) - u.h(F_SMALL)) / 2.0 + 1.0 * sc;
    u.bx(tx + 10.0 * sc, vy - 1.0 * sc, tx + 10.0 * sc + vw, vy + u.h(F_SMALL) + 1.0 * sc, rgba(0xFFFFFF, 0.08), 6.0 * sc);
    u.text(F_SMALL, tx + 16.0 * sc, vy, ver, K_TEXT2, 0.0);
    let (api, active, last_qpc, rw, rh_) = {
        let st = platform::stats().lock().unwrap();
        (st.api, st.active, st.lastQpc, st.rw, st.rh)
    };
    let age = (qpc() - last_qpc) as f64 * qpc_ms();
    let live = last_qpc != 0 && age < 1000.0;
    let st_str = if !live {
        "IDLE"
    } else if active {
        "ACTIVE"
    } else if api == 2 {
        "XESS"
    } else {
        "FSR"
    };
    let stc = if !live {
        K_TEXT3
    } else if active {
        K_ACCENT
    } else {
        K_WARN
    };
    let sw = u.measure(F_CAPS, st_str, 1.0 * sc) + 22.0 * sc;
    let sy = y + (u.h(F_TITLE) - u.h(F_CAPS)) / 2.0;
    u.bx(x1 - sw, sy - 3.0 * sc, x1, sy + u.h(F_CAPS) + 3.0 * sc, with_a(stc, 0.14), 8.0 * sc);
    u.bx(
        x1 - sw + 8.0 * sc,
        sy + u.h(F_CAPS) / 2.0 - 3.0 * sc,
        x1 - sw + 14.0 * sc,
        sy + u.h(F_CAPS) / 2.0 + 3.0 * sc,
        stc,
        3.0 * sc,
    );
    u.text(F_CAPS, x1 - sw + 17.0 * sc, sy, st_str, stc, 1.0 * sc);
    y += u.h(F_TITLE) + 4.0 * sc;
    let line = if live {
        let (ow, oh) = {
            let st = platform::stats().lock().unwrap();
            (st.ow, st.oh)
        };
        format!(
            "{} input \u{00B7} {}\u{00D7}{} \u{2192} {}\u{00D7}{} \u{00B7} {:.2}\u{00D7}",
            api_name(api),
            rw,
            rh_,
            ow,
            oh,
            if rw != 0 { ow as f32 / rw as f32 } else { 0.0 }
        )
    } else {
        "Waiting for the game's upscaler\u{2026}".to_string()
    };
    u.text(F_SMALL, x0, y, &line, K_TEXT2, 0.0);
    y += u.h(F_SMALL) + 16.0 * sc;

    // the performance card: three numbers, the graph
    section(u, &mut y, x0, sc, "PERFORMANCE");
    let cy0 = y;
    let ch = 64.0 * sc + 96.0 * sc;
    u.bx(x0, cy0, x1, cy0 + ch, K_CARD, 12.0 * sc);
    let cw = (x1 - x0) / 3.0;
    let (m_fps, m_avg_frame, m_avg_up) = {
        let g = G_M.get_or_default();
        (g.fps, g.avgFrame, g.avgUp)
    };
    let nums: [(&str, f32, i32, C4); 3] = [
        ("FPS", m_fps, 0, K_TEXT),
        ("FRAME MS", m_avg_frame, 2, K_ACCENT),
        ("VESTA MS", m_avg_up, 2, K_ACCENT2),
    ];
    for i in 0..3 {
        let cx = x0 + cw * i as f32 + 14.0 * sc;
        let num = if i == 2 && m_avg_up <= 0.0 {
            "\u{2014}".to_string()
        } else if nums[i].2 == 0 {
            format!("{:.0}", nums[i].1)
        } else {
            format!("{:.2}", nums[i].1)
        };
        u.text(F_BIG, cx, cy0 + 10.0 * sc, &num, nums[i].3, 0.0);
        u.text(F_CAPS, cx, cy0 + 12.0 * sc + u.h(F_BIG), nums[i].0, K_TEXT3, 0.8 * sc);
        if i != 0 {
            let lx = x0 + cw * i as f32;
            u.bx(lx, cy0 + 14.0 * sc, lx + 1.0, cy0 + 54.0 * sc, K_LINE, 0.0);
        }
    }
    // the graph: the frame time (an area) and Vesta SR's GPU time in front, on one scale
    let gx0 = x0 + 12.0 * sc;
    let gx1 = x1 - 12.0 * sc;
    let gy0 = cy0 + 70.0 * sc;
    let gy1 = cy0 + ch - 12.0 * sc;
    let (m_head, m_count, m_frame, m_up) = {
        let g = G_M.get_or_default();
        (g.head, g.count, g.frameMs, g.upMs)
    };
    let mut n = ((gx1 - gx0) / (3.0 * sc)) as i32;
    if n > K_RING as i32 {
        n = K_RING as i32;
    }
    if n > m_count as i32 {
        n = m_count as i32;
    }
    let mut mx = 1.0f32;
    for i in 0..n {
        let k = ((m_head as i32 - 1 - i + K_RING as i32) % K_RING as i32) as usize;
        mx = mx.max(m_frame[k]);
    }
    const NICE: [f32; 10] = [4.0, 8.33, 16.7, 25.0, 33.3, 50.0, 66.7, 100.0, 200.0, 500.0];
    let mut scale = 1000.0f32;
    for v in NICE {
        if mx <= v {
            scale = v;
            break;
        }
    }
    u.bx(gx0, gy1, gx1, gy1 + 1.0, K_LINE, 0.0);
    u.bx(gx0, (gy0 + gy1) / 2.0, gx1, (gy0 + gy1) / 2.0 + 1.0, rgba(0xFFFFFF, 0.04), 0.0);
    let num = format!("{:.1} ms", scale);
    let nw = u.measure(F_SMALL, &num, 0.0);
    u.text(F_SMALL, gx1 - nw, gy0 - 2.0 * sc, &num, K_TEXT3, 0.0);
    let bw = 3.0 * sc;
    for i in 0..n {
        let k = ((m_head as i32 - 1 - i + K_RING as i32) % K_RING as i32) as usize;
        let bx1 = gx1 - i as f32 * bw;
        let bx0 = bx1 - bw + 0.6 * sc;
        let fh = (m_frame[k] / scale).min(1.0) * (gy1 - gy0);
        let uh = (m_up[k] / scale).min(1.0) * (gy1 - gy0);
        if fh > 0.5 {
            u.bxx(bx0, gy1 - fh, bx1, gy1, with_a(K_ACCENT, 0.45), with_a(K_ACCENT, 0.08), 0.0, 0, 0.0);
            u.bx(bx0, gy1 - fh, bx1, gy1 - fh + 1.5 * sc, K_ACCENT, 0.0);
        }
        if uh > 0.5 {
            u.bxx(bx0, gy1 - uh, bx1, gy1, with_a(K_ACCENT2, 0.95), with_a(K_ACCENT2, 0.7), 0.0, 0, 0.0);
        }
    }
    if live && m_avg_frame > 0.0 && m_avg_up > 0.0 {
        let num = format!("Vesta SR {:.0}% of the frame", 100.0 * m_avg_up / m_avg_frame);
        u.text(F_SMALL, gx0, gy0 - 2.0 * sc, &num, K_TEXT3, 0.0);
    }
    y = cy0 + ch + 18.0 * sc;

    // the rows
    {
        let g = G_M.get_or_default();
        g.trackX0 = x0;
        g.trackX1 = x1;
    }
    let lh = u.h(F_BODY);
    let (has_real, compare, backend) = {
        let st = platform::stats().lock().unwrap();
        (st.hasReal, st.compare, st.backend)
    };
    if has_real {
        section(u, &mut y, x0, sc, "UPSCALER");
        let b = if active {
            "Vesta SR"
        } else if api == 2 {
            "Game's XeSS"
        } else {
            "Game's FSR"
        };
        choice_row(u, I_UPSCALER, &mut y, "Upscaler", b, x0, x1, sc, lh);
        toggle_row(u, I_COMPARE, &mut y, "Side-by-side comparison", compare, x0, x1, sc, lh);
        y += 10.0 * sc;
    }
    section(u, &mut y, x0, sc, "IMAGE");
    choice_row(
        u,
        I_SHMODE,
        &mut y,
        "Sharpening filter",
        if s.sharpenMode == 1 {
            "RCAS"
        } else if s.sharpenMode == 2 {
            "Off"
        } else {
            "CAS"
        },
        x0,
        x1,
        sc,
        lh,
    );
    if s.sharpenMode != 2 {
        slider_row_of(u, s, I_SHARP, &mut y, "Sharpness", None, x0, x1, sc, lh);
    }
    {
        // (the weight in use: FSR 3.1's settings' until the slider is moved)
        let mut sw = s.clone();
        let fw = fsr_weight(s);
        let fsr = fw >= 0.0;
        if fsr {
            sw.frameWeight = fw;
        }
        slider_row_of(
            u,
            &sw,
            I_WEIGHT,
            &mut y,
            "Frame weight",
            Some(if fsr { "set by FSR's settings" } else { "steadier \u{2190} \u{2192} crisper" }),
            x0,
            x1,
            sc,
            lh,
        );
    }
    {
        let b = if s.antiShimmer < 0.0 {
            "Auto".to_string()
        } else if s.antiShimmer == 0.0 {
            "Off".to_string()
        } else {
            format!("{:.1}", s.antiShimmer)
        };
        choice_row(u, I_SHIMMER, &mut y, "Anti-shimmer", &b, x0, x1, sc, lh);
    }
    y += 10.0 * sc;
    section(u, &mut y, x0, sc, "EXPERIMENTAL");
    if backend != 2 {
        toggle_row(u, I_RELIGHT, &mut y, "Vesta Relight", s.relight, x0, x1, sc, lh); // (D3D11: none)
    }
    if s.relight && backend != 2 {
        // (its strengths, its quality toggles)
        slider_row_of(u, s, I_RAO, &mut y, "Ambient occlusion", Some("the darkening"), x0, x1, sc, lh);
        slider_row_of(u, s, I_RGI, &mut y, "Global illumination", Some("the bounce light"), x0, x1, sc, lh);
        slider_row_of(u, s, I_RSAMPLES, &mut y, "Samples", Some("more: less noise, slower"), x0, x1, sc, lh);
        {
            const K_RES: [&str; 3] = ["Full", "Half", "Checkerboard"];
            let ri = if !s.aoHalf {
                0
            } else if s.aoResMode == 2 && backend == 0 {
                2
            } else {
                1
            };
            choice_row(u, I_THALF, &mut y, "Resolution", K_RES[ri], x0, x1, sc, lh);
        }
    }
    if s.relight && K_CURVES_EDITOR {
        // the curves editor (Photoshop's): the line, the curve, its points; the black-to-white ramps at its left and
        // bottom
        {
            let g = G_M.get_or_default();
            g.uiS = sc;
        }
        let side = x1 - x0 - 14.0 * sc;
        let rh = 30.0 * sc + side + 18.0 * sc;
        row_bg(u, I_RCURVE, y, rh, x0 - 8.0 * sc, x1 + 8.0 * sc, sc);
        u.text(F_BODY, x0, y + 7.0 * sc, "Curves", K_TEXT, 0.0);
        let cw = u.measure(F_BODY, "Curves", 0.0);
        u.text(
            F_SMALL,
            x0 + cw + 8.0 * sc,
            y + 7.0 * sc + (lh - u.h(F_SMALL)) / 2.0 + 1.0 * sc,
            if curve_line(s) { "the line: none" } else { "applied to the image" },
            K_TEXT3,
            0.0,
        );
        let gx0 = x0 + 14.0 * sc;
        let gy0 = y + 30.0 * sc;
        let gx1 = gx0 + side;
        let gy1 = gy0 + side;
        {
            let g = G_M.get_or_default();
            g.cg = [gx0, gy0, gx1, gy1];
        }
        u.bx(gx0, gy0, gx1, gy1, rgba(0x000000, 0.28), 3.0 * sc);
        for k in 1..4 {
            let gx = gx0 + side * k as f32 / 4.0;
            let gy = gy0 + side * k as f32 / 4.0;
            u.bx(gx, gy0, gx + 1.0, gy1, K_LINE, 0.0);
            u.bx(gx0, gy, gx1, gy + 1.0, K_LINE, 0.0);
        }
        {
            let mut t = 0.0f32;
            while t < 1.0 {
                u.bx(
                    gx0 + t * side,
                    gy1 - t * side - 0.5 * sc,
                    gx0 + t * side + 1.5 * sc,
                    gy1 - t * side + 1.0 * sc,
                    rgba(0xFFFFFF, 0.18),
                    0.0,
                );
                t += 0.02;
            }
        }
        u.bxx(x0, gy0, x0 + 8.0 * sc, gy1, rgba(0xFFFFFF, 1.0), rgba(0x000000, 1.0), 2.0 * sc, 0, 0.0);
        for k in 0..32 {
            let v = (k as f32 + 0.5) / 32.0;
            u.bx(
                gx0 + side * k as f32 / 32.0,
                gy1 + 6.0 * sc,
                gx0 + side * (k + 1) as f32 / 32.0 + 0.5,
                gy1 + 14.0 * sc,
                C4 { r: v, g: v, b: v, a: 1.0 },
                0.0,
            );
        }
        let mut y2 = [0.0f32; 8];
        let n = if s.curveN < 2 {
            2
        } else if s.curveN > 8 {
            8
        } else {
            s.curveN as usize
        };
        curve_y2(n, &s.curveX, &s.curveY, &mut y2);
        let steps = (side / (1.5 * sc)) as i32;
        let mut py = gy1 - curve_at(n, &s.curveX, &s.curveY, &y2, 0.0) * side;
        for k in 1..=steps {
            let t = k as f32 / steps as f32;
            let ny = gy1 - curve_at(n, &s.curveX, &s.curveY, &y2, t) * side;
            let px1 = gx0 + t * side;
            let px0 = px1 - side / steps as f32;
            u.bx(px0, py.min(ny) - 0.9 * sc, px1 + 0.5, py.max(ny) + 0.9 * sc, K_TEXT, 0.0);
            py = ny;
        }
        for k in 0..n {
            let cx = gx0 + s.curveX[k] * side;
            let cy = gy1 - s.curveY[k] * side;
            let r = 4.5 * sc;
            let on = {
                let g = G_M.get_or_default();
                g.sel == I_RCURVE && g.curveSel == k as i32 && (g.curveEdit || g.curveDrag == k as i32)
            };
            u.bx(cx - r, cy - r, cx + r, cy + r, rgba(0x15171C, 1.0), 1.0 * sc);
            if on {
                u.bx(cx - r, cy - r, cx + r, cy + r, K_ACCENT, 1.0 * sc);
            } else {
                u.bxx(cx - r, cy - r, cx + r, cy + r, K_TEXT, K_TEXT, 1.0 * sc, 2, 1.2 * sc);
            }
        }
        y += rh + 2.0 * sc;
    }
    y += 10.0 * sc;
    section(u, &mut y, x0, sc, "ADVANCED");
    choice_row(
        u,
        I_DEBUG,
        &mut y,
        "Debug view",
        K_DEBUG_NAMES[if s.debugView < 0 || s.debugView > 7 { 0 } else { s.debugView as usize }],
        x0,
        x1,
        sc,
        lh,
    );
    toggle_row(u, I_INDICATOR, &mut y, "Indicator", s.indicator, x0, x1, sc, lh);
    y += 12.0 * sc;

    // the buttons
    {
        let bh = 36.0 * sc;
        let gap = 8.0 * sc;
        let bw3 = (x1 - x0 - 2.0 * gap) / 3.0;
        {
            let g = G_M.get_or_default();
            g.rowY[I_BUTTONS] = y;
            g.rowH[I_BUTTONS] = bh;
        }
        let names = ["Save", "Defaults", "Revert"];
        for b in 0..3 {
            let bx0 = x0 + b as f32 * (bw3 + gap);
            let bx1 = bx0 + bw3;
            {
                let g = G_M.get_or_default();
                g.btnX[b][0] = bx0;
                g.btnX[b][1] = bx1;
            }
            let hot = {
                let g = G_M.get_or_default();
                g.sel == I_BUTTONS && g.btn == b
            };
            if b == 0 {
                u.bx(bx0, y, bx1, y + bh, if hot { K_ACCENT_HOT } else { K_ACCENT }, 10.0 * sc);
            } else {
                u.bx(bx0, y, bx1, y + bh, rgba(0xFFFFFF, if hot { 0.16 } else { 0.07 }), 10.0 * sc);
            }
            if hot && b != 0 {
                u.bxx(bx0, y, bx1, y + bh, with_a(K_ACCENT, 0.9), with_a(K_ACCENT, 0.9), 10.0 * sc, 2, 1.5 * sc);
            }
            let w = u.measure(F_VALUE, names[b], 0.0);
            u.text(
                F_VALUE,
                (bx0 + bx1 - w) / 2.0,
                y + (bh - u.h(F_VALUE)) / 2.0,
                names[b],
                if b == 0 { K_ACCENT_INK } else { K_TEXT },
                0.0,
            );
        }
        y += bh + 12.0 * sc;
    }
    let content = y - (py0 + pad);
    // the footer: the keys, or the last action's note (it stays at the panel's bottom)
    u.dy = 0.0;
    u.clip0 = -1e9;
    u.clip1 = 1e9; // (the footer: unclipped)
    let fy = py1 - pad - u.h(F_SMALL);
    u.bxx(px0 + 1.0, fy - 14.0 * sc, px1 - 1.0, py1 - 1.0, rgba(0x0E1013, 0.0), rgba(0x0E1013, 0.96), 17.0 * sc, 0, 0.0);
    u.bx(x0, fy - 10.0 * sc, x1, fy - 10.0 * sc + 1.0, K_LINE, 0.0);
    let (toast_until, toast, toast_ok) = {
        let g = G_M.get_or_default();
        (g.toastUntil, g.toast.clone(), g.toastOk)
    };
    if now_ms() < toast_until {
        u.bx(
            x0,
            fy + u.h(F_SMALL) / 2.0 - 3.0 * sc,
            x0 + 6.0 * sc,
            fy + u.h(F_SMALL) / 2.0 + 3.0 * sc,
            if toast_ok { K_ACCENT } else { K_WARN },
            3.0 * sc,
        );
        u.text(F_SMALL, x0 + 12.0 * sc, fy, &toast, K_TEXT, 0.0);
    } else {
        let (sel, curve_edit) = {
            let g = G_M.get_or_default();
            (g.sel, g.curveEdit)
        };
        let keys = if sel == I_RCURVE && curve_edit {
            "\u{2191}\u{2193}\u{2190}\u{2192} Move   Enter Next   Backspace Remove"
        } else if sel == I_RCURVE {
            "Enter Edit   Click adds \u{00B7} drag out removes \u{00B7} 2 clicks reset"
        } else {
            "\u{2191}\u{2193} Select   \u{2190}\u{2192} Adjust   Enter Reset/Toggle   F7 Close"
        };
        u.text(F_SMALL, x0, fy, keys, K_TEXT3, 0.0);
    }
    u.dy = sdy;
    u.clip0 = -1e9;
    u.clip1 = 1e9;
    content + 2.0 * pad + u.h(F_SMALL) + 24.0 * sc
}

// ---- input ----

// the next row up or down on screen (dir -1, 1), around at the ends - by the rows' places, not the items' order
unsafe fn step_sel(from: usize, dir: i32) -> usize {
    let y0 = G_M.get_or_default().rowY[from];
    let mut best: i32 = -1;
    let mut wrap: i32 = -1;
    for i in 0..I_COUNT {
        let (row_h, y) = {
            let g = G_M.get_or_default();
            (g.rowH[i], g.rowY[i])
        };
        if i == from || !visible(i) || row_h <= 0.0 {
            continue;
        }
        let better = |a: i32, y: f32| -> bool {
            let g = G_M.get_or_default();
            if dir > 0 {
                y < g.rowY[a as usize]
            } else {
                y > g.rowY[a as usize]
            }
        };
        if if dir > 0 { y > y0 } else { y < y0 } {
            if best < 0 || better(best, y) {
                best = i as i32;
            }
        }
        if wrap < 0 || better(wrap, y) {
            wrap = i as i32;
        }
    }
    if best >= 0 {
        best as usize
    } else if wrap >= 0 {
        wrap as usize
    } else {
        from
    }
}

unsafe fn cursor_on_panel(bb: &mut POINT) -> bool {
    let mut ci: CURSORINFO = std::mem::zeroed();
    ci.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
    let hwnd = G_M.get_or_default().hwnd;
    if GetCursorInfo(&mut ci).is_err() || (ci.flags.0 & CURSOR_SHOWING.0) == 0 || hwnd.0.is_null() {
        return false;
    }
    let mut p = ci.ptScreenPos;
    let _ = ScreenToClient(hwnd, &mut p);
    let mut rc = RECT::default();
    if GetClientRect(hwnd, &mut rc).is_err() {
        return false;
    }
    let (bbw, bbh) = {
        let g = G_M.get_or_default();
        (g.bbW, g.bbH)
    };
    if bbw == 0 || rc.right <= 0 || rc.bottom <= 0 {
        return false;
    }
    bb.x = p.x * bbw as i32 / rc.right;
    bb.y = p.y * bbh as i32 / rc.bottom;
    let g = G_M.get_or_default();
    bb.x as f32 >= g.panel[0] && (bb.x as f32) < g.panel[2] && (bb.y as f32) >= g.panel[1] && (bb.y as f32) < g.panel[3]
}

unsafe fn input(s: &mut VestaSettings, changed: &mut bool, t: f64) {
    if G_M.get_or_default().sel != I_RCURVE {
        G_M.get_or_default().curveEdit = false;
    }
    if G_M.get_or_default().curveEdit {
        // (the curves editor by keyboard: the arrows move the point, Enter the next, Backspace removes it)
        let k = {
            let g = G_M.get_or_default();
            if g.curveSel < s.curveN {
                g.curveSel as usize
            } else {
                0
            }
        };
        let (dx, dy) = {
            let g = G_M.get_or_default();
            let dx = (if key_pressed(&mut g.kRight, t, true) { 1.0f32 } else { 0.0 })
                - (if key_pressed(&mut g.kLeft, t, true) { 1.0 } else { 0.0 });
            let dy = (if key_pressed(&mut g.kUp, t, true) { 1.0f32 } else { 0.0 })
                - (if key_pressed(&mut g.kDown, t, true) { 1.0 } else { 0.0 });
            (dx, dy)
        };
        if dx != 0.0 || dy != 0.0 {
            s.curveX[k] += dx * 0.01;
            s.curveY[k] += dy * 0.01;
            curve_clamp(s, k);
            *changed = true;
        }
        let e = {
            let g = G_M.get_or_default();
            key_pressed(&mut g.kEnter, t, false)
        };
        if e {
            let g = G_M.get_or_default();
            g.curveSel += 1;
            if g.curveSel >= s.curveN {
                g.curveSel = 0;
                g.curveEdit = false;
            }
        }
        let b = {
            let g = G_M.get_or_default();
            key_pressed(&mut g.kBack, t, false)
        };
        if b && k > 0 && k + 1 < s.curveN as usize {
            curve_remove(s, k);
            G_M.get_or_default().curveSel = k as i32 - 1;
            *changed = true;
        }
    } else {
        let (up, down, left, right, enter, backd) = {
            let g = G_M.get_or_default();
            (
                key_pressed(&mut g.kUp, t, true),
                key_pressed(&mut g.kDown, t, true),
                key_pressed(&mut g.kLeft, t, true),
                key_pressed(&mut g.kRight, t, true),
                key_pressed(&mut g.kEnter, t, false),
                key_pressed(&mut g.kBack, t, false),
            )
        };
        if up {
            let sel = G_M.get_or_default().sel;
            G_M.get_or_default().sel = step_sel(sel, -1);
        }
        if down {
            let sel = G_M.get_or_default().sel;
            G_M.get_or_default().sel = step_sel(sel, 1);
        }
        let sel = G_M.get_or_default().sel;
        if sel == I_RCURVE {
            if enter {
                let g = G_M.get_or_default();
                g.curveEdit = true;
                g.curveSel = 0;
            }
        } else if sel == I_BUTTONS {
            if left {
                let g = G_M.get_or_default();
                g.btn = (g.btn + 2) % 3;
            }
            if right {
                let g = G_M.get_or_default();
                g.btn = (g.btn + 1) % 3;
            }
            if enter {
                let btn = G_M.get_or_default().btn as i32;
                press_button(s, btn, changed);
            }
        } else {
            if left {
                *changed |= adjust(s, sel, -1);
            }
            if right {
                *changed |= adjust(s, sel, 1);
            }
            if enter {
                *changed |= adjust(s, sel, 0);
            }
        }
        if backd {
            G_M.get_or_default().open = false;
        }
    }
    // the mouse, where its cursor shows over the panel (rows hit in the panel's coordinates, the scroll included)
    let mut p = POINT::default();
    let on = cursor_on_panel(&mut p);
    let down = (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0;
    let click = down && !G_M.get_or_default().lmb;
    G_M.get_or_default().lmb = down;
    if !down {
        G_M.get_or_default().drag = -1;
    }
    if !on && G_M.get_or_default().drag < 0 {
        return;
    }
    let my = p.y as f32 - G_M.get_or_default().scroll;
    let mx = p.x as f32;
    let mut hit: i32 = -1;
    for i in 0..I_COUNT {
        let (rh, ry) = {
            let g = G_M.get_or_default();
            (g.rowH[i], g.rowY[i])
        };
        if visible(i) && rh > 0.0 && my >= ry && my < ry + rh {
            hit = i as i32;
        }
    }
    if G_M.get_or_default().drag >= 0 {
        hit = G_M.get_or_default().drag;
    }
    if hit < 0 {
        return;
    }
    let hit_u = hit as usize;
    if G_M.get_or_default().drag < 0 {
        G_M.get_or_default().sel = hit_u;
    }
    if hit_u == I_RCURVE {
        // (the curves editor: a point taken or added, dragged, dragged out - removed; a double click resets)
        let (ui_s, gx0, gy0, gx1, gy1) = {
            let g = G_M.get_or_default();
            (g.uiS, g.cg[0], g.cg[1], g.cg[2], g.cg[3])
        };
        let _ = gy0;
        let side = gx1 - gx0;
        let cx = (mx - gx0) / side;
        let cy = (gy1 - my) / side;
        if !down {
            G_M.get_or_default().curveDrag = -1;
        }
        if click {
            let mut best: i32 = -1;
            let mut bd = 10.0 * ui_s;
            for k in 0..s.curveN as usize {
                let d = (((gx0 + s.curveX[k] * side) - mx).powi(2) + ((gy1 - s.curveY[k] * side) - my).powi(2)).sqrt();
                if d < bd {
                    bd = d;
                    best = k as i32;
                }
            }
            let inside = (0.0..=1.0).contains(&cx) && (0.0..=1.0).contains(&cy);
            let (last_click, last_x, last_y) = {
                let g = G_M.get_or_default();
                (g.lastClick, g.lastClickX, g.lastClickY)
            };
            let dbl = t - last_click < 350.0 && (mx - last_x).abs() < 6.0 * ui_s && (my - last_y).abs() < 6.0 * ui_s;
            {
                let g = G_M.get_or_default();
                g.lastClick = t;
                g.lastClickX = mx;
                g.lastClickY = my;
            }
            if dbl && inside && (best < 0 || (best > 0 && best < s.curveN - 1)) {
                curve_reset(s);
                let g = G_M.get_or_default();
                g.curveSel = 0;
                g.curveDrag = -1;
                *changed = true;
                return;
            }
            if best < 0 && inside {
                best = curve_add(s, cx, cy);
                *changed |= best >= 0;
            }
            if best >= 0 {
                let g = G_M.get_or_default();
                g.curveDrag = best;
                g.curveSel = best;
                g.drag = I_RCURVE as i32;
            }
        }
        let k = G_M.get_or_default().curveDrag;
        if down && k >= 0 && k < s.curveN && !click {
            let ku = k as usize;
            let m = 24.0 * ui_s;
            let out = mx < gx0 - m || mx > gx1 + m || my < gy0 - m || my > gy1 + m;
            if out && ku > 0 && ku + 1 < s.curveN as usize {
                curve_remove(s, ku);
                let g = G_M.get_or_default();
                g.curveDrag = -1;
                g.curveSel = ku as i32 - 1;
                *changed = true;
            } else {
                let nx = cx.max(0.0).min(1.0);
                let ny = cy.max(0.0).min(1.0);
                if nx != s.curveX[ku] || ny != s.curveY[ku] {
                    s.curveX[ku] = nx;
                    s.curveY[ku] = ny;
                    curve_clamp(s, ku);
                    *changed = true;
                }
            }
        }
        return;
    }
    if hit_u == I_BUTTONS {
        for b in 0..3 {
            let (bx0, bx1) = {
                let g = G_M.get_or_default();
                (g.btnX[b][0], g.btnX[b][1])
            };
            if mx >= bx0 && mx < bx1 {
                G_M.get_or_default().btn = b;
                if click {
                    press_button(s, b as i32, changed);
                }
            }
        }
        return;
    }
    if slider_get(s, hit_u).is_some() {
        if click {
            G_M.get_or_default().drag = hit_u as i32;
        }
        if G_M.get_or_default().drag == hit_u as i32 {
            let r = range_of(hit_u);
            let (tx0, tx1) = {
                let g = G_M.get_or_default();
                (g.trackX0, g.trackX1)
            };
            let t01 = ((mx - tx0) / (tx1 - tx0)).max(0.0).min(1.0);
            let nv = ((r.lo + t01 * (r.hi - r.lo)) / r.step).round() * r.step;
            let v = slider_get(s, hit_u).unwrap();
            if nv != v || (hit_u == I_WEIGHT && fsr_weight(s) >= 0.0) {
                slider_set(s, hit_u, nv);
                *changed = true;
                if hit_u == I_WEIGHT {
                    s.frameWeightOverride = true; // (FSR 3.1's settings' overridden)
                }
            }
        }
    } else if click {
        let (tx0, tx1) = {
            let g = G_M.get_or_default();
            (g.trackX0, g.trackX1)
        };
        let dir = if mx < (tx0 + tx1) / 2.0 && !is_toggle(hit_u) { -1 } else { 1 };
        let c = adjust(s, hit_u, dir);
        *changed |= c;
    }
}

// The menu's frame: its input (the game in front), the scroll, the panel into u (scale: pixels per unit)
unsafe fn make_panel(u: &mut Ui, w: f32, h: f32, scale: f32, t: f64, focus: bool) {
    take_perf();
    let mut s = platform::settings();
    let mut changed = false;
    {
        let g = G_M.get_or_default();
        g.relight = s.relight;
        g.sharpOff = s.sharpenMode == 2;
        g.unified = s.aoUnified;
        g.checker = s.aoHalf && s.aoResMode == 2;
    }
    if G_M.get_or_default().open && focus {
        input(&mut s, &mut changed, t);
    }
    if changed {
        platform::set_settings(&s);
    }
    {
        let g = G_M.get_or_default();
        g.relight = s.relight;
        g.sharpOff = s.sharpenMode == 2;
        g.unified = s.aoUnified;
        g.checker = s.aoHalf && s.aoResMode == 2;
    }
    if !visible(G_M.get_or_default().sel) {
        G_M.get_or_default().sel = I_RELIGHT; // (its sliders hidden under the selection: Relight off, or Defaults)
    }
    let anim = G_M.get_or_default().anim;
    u.s = scale;
    u.alpha = ease(anim);
    u.dx = -(1.0 - ease(anim)) * 420.0 * scale;
    u.q.reserve(2048);
    // (the scroll: the selected row kept in view)
    let view_top = 16.0 * scale;
    let view_bottom = h - 16.0 * scale - 48.0 * scale;
    {
        let g = G_M.get_or_default();
        if g.rowH[g.sel] > 0.0 {
            let sel = g.sel;
            let ry0 = g.rowY[sel] + g.scroll;
            let ry1 = ry0 + g.rowH[sel];
            if ry1 > view_bottom {
                g.scroll -= ry1 - view_bottom;
            }
            if ry0 < view_top + 40.0 * scale {
                g.scroll += view_top + 40.0 * scale - ry0;
            }
            if sel == step_sel(I_COUNT - 1, 1) {
                g.scroll = 0.0; // (the first row: the header in view)
            }
            g.scroll = g.scroll.min(0.0);
        }
    }
    u.dy = G_M.get_or_default().scroll;
    let content = build(u, &s, w, h);
    if content <= h - 32.0 * scale {
        G_M.get_or_default().scroll = 0.0;
    }
}

// The menu key (the game in front) and the panel's slide; false: nothing to draw
unsafe fn menu_state(t: f64, focus: bool, game_wnd: HWND) -> bool {
    let mk = G_MENU_KEY.load(Ordering::SeqCst);
    G_M.get_or_default().kMenu.vk = mk;
    let pressed = {
        let g = G_M.get_or_default();
        key_pressed(&mut g.kMenu, t, false)
    };
    if mk != 0 && focus && pressed {
        let open = {
            let g = G_M.get_or_default();
            g.open = !g.open;
            g.open
        };
        vesta_log(&format!("menu: {}\n", if open { "open" } else { "closed" }));
        if open {
            subclass(game_wnd);
        }
    }
    if !focus && G_M.get_or_default().open {
        G_M.get_or_default().kMenu.down = false;
    }
    let anim = {
        let g = G_M.get_or_default();
        let dt = if g.hasLastT { t - g.lastT } else { 0.0 };
        g.lastT = t;
        g.hasLastT = true;
        g.anim = (g.anim + if g.open { 1.0 } else { -1.0 } * dt as f32 / 160.0).max(0.0).min(1.0);
        g.anim
    };
    G_MENU_SHOWN.store(G_M.get_or_default().open, Ordering::SeqCst);
    anim > 0.0
}

// ---- the window procedure: the menu's keys kept from the game while it shows ----

static G_ORIG_PROC: AtomicIsize = AtomicIsize::new(0);
static G_PROC_HWND: AtomicIsize = AtomicIsize::new(0);

fn menu_vk(vk: u32) -> bool {
    vk == VK_UP.0 as u32
        || vk == VK_DOWN.0 as u32
        || vk == VK_LEFT.0 as u32
        || vk == VK_RIGHT.0 as u32
        || vk == VK_RETURN.0 as u32
        || vk == VK_BACK.0 as u32
}

unsafe extern "system" fn def_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, msg, w, l)
}

unsafe extern "system" fn menu_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if G_MENU_SHOWN.load(Ordering::SeqCst) {
        match msg {
            WM_KEYDOWN | WM_KEYUP | WM_CHAR => {
                if menu_vk(w.0 as u32) || (msg == WM_CHAR && w.0 == '\r' as usize) {
                    return LRESULT(0);
                }
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MOUSEWHEEL => {
                let mut p = POINT::default();
                if cursor_on_panel(&mut p) {
                    return LRESULT(0);
                }
            }
            WM_INPUT => {
                let mut ri: RAWINPUT = std::mem::zeroed();
                let mut size = std::mem::size_of::<RAWINPUT>() as u32;
                let r = GetRawInputData(
                    HRAWINPUT(l.0 as *mut c_void),
                    RID_INPUT,
                    Some(&mut ri as *mut RAWINPUT as *mut c_void),
                    &mut size,
                    std::mem::size_of::<RAWINPUTHEADER>() as u32,
                );
                if r != u32::MAX {
                    let mut p = POINT::default();
                    let kb = ri.header.dwType == RIM_TYPEKEYBOARD.0 && menu_vk(ri.data.keyboard.VKey as u32);
                    let ms = ri.header.dwType == RIM_TYPEMOUSE.0 && cursor_on_panel(&mut p);
                    if kb || ms {
                        return DefWindowProcW(h, msg, w, l);
                    }
                }
            }
            _ => {}
        }
    }
    let orig: WNDPROC = std::mem::transmute(G_ORIG_PROC.load(Ordering::SeqCst));
    CallWindowProcW(orig, h, msg, w, l)
}

unsafe fn subclass(h: HWND) {
    if h.0.is_null() || h.0 as isize == G_PROC_HWND.load(Ordering::SeqCst) {
        return;
    }
    let old_hwnd = G_PROC_HWND.load(Ordering::SeqCst);
    let orig = G_ORIG_PROC.load(Ordering::SeqCst);
    if old_hwnd != 0 && orig != 0 {
        SetWindowLongPtrW(HWND(old_hwnd as *mut c_void), GWLP_WNDPROC, orig);
    }
    let prev = SetWindowLongPtrW(h, GWLP_WNDPROC, menu_proc as *const () as isize);
    G_ORIG_PROC.store(prev, Ordering::SeqCst);
    G_PROC_HWND.store(if prev != 0 { h.0 as isize } else { 0 }, Ordering::SeqCst);
}

// ---- the queues: ExecuteCommandLists hooked to find the one the game presents with ----

thread_local! {
    static T_DIRECT: Cell<usize> = const { Cell::new(0) }; // (the last direct queue this thread executed on)
}
static G_DIRECT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut()); // (any thread's)

type EclFn = unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void);
static O_ECL: AtomicUsize = AtomicUsize::new(0);

unsafe fn borrow<'a, T: Interface>(raw: *mut c_void) -> Option<&'a T> {
    if raw.is_null() {
        return None;
    }
    let r = raw;
    T::from_raw_borrowed(&r).map(|x| &*(x as *const T))
}

unsafe fn addref<T: Interface>(raw: *mut c_void) -> T {
    let v = T::from_raw(raw);
    let out = v.clone();
    std::mem::forget(v);
    out
}

unsafe extern "system" fn hk_ecl(q: *mut c_void, n: u32, l: *const *mut c_void) {
    let cur = T_DIRECT.with(|c| c.get());
    if cur != q as usize {
        if let Some(qq) = borrow::<ID3D12CommandQueue>(q) {
            if qq.GetDesc().Type == D3D12_COMMAND_LIST_TYPE_DIRECT {
                T_DIRECT.with(|c| c.set(q as usize));
                G_DIRECT.store(q, Ordering::SeqCst);
            }
        }
    }
    let o: EclFn = std::mem::transmute(O_ECL.load(Ordering::SeqCst));
    o(q, n, l);
}

// ---- each Present ----

// (why the menu could not draw: logged once per reason)
unsafe fn skip(why: &'static str) -> bool {
    static LAST: Global<SkipState> = Global::new();
    struct SkipState {
        last: &'static str,
    }
    impl Default for SkipState {
        fn default() -> Self {
            SkipState { last: "" }
        }
    }
    let st = LAST.get_or_default();
    if st.last != why {
        vesta_log(&format!("menu: not drawn - {}\n", why));
        st.last = why;
    }
    false
}

unsafe fn out_mode(sc: &IDXGISwapChain, f: DXGI_FORMAT) -> i32 {
    if f == DXGI_FORMAT_R16G16B16A16_FLOAT {
        return 1;
    }
    if f != DXGI_FORMAT_R10G10B10A2_UNORM {
        return 0;
    }
    {
        let g = G_M.get_or_default();
        if g.colorSpaceHdr10 >= 0 {
            return if g.colorSpaceHdr10 != 0 { 2 } else { 0 };
        }
    }
    // (SetColorSpace1 not seen - called before the hook: the display's mode decides)
    let mut m = 0;
    if let Ok(o) = sc.GetContainingOutput() {
        if let Ok(o6) = o.cast::<IDXGIOutput6>() {
            if let Ok(d) = o6.GetDesc1() {
                if d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
                    m = 2;
                }
            }
        }
    }
    G_M.get_or_default().colorSpaceHdr10 = if m == 2 { 1 } else { 0 };
    m
}

unsafe fn on_present(sc_raw: *mut c_void) {
    let _lk = mu().lock().unwrap();
    let Some(sc) = borrow::<IDXGISwapChain>(sc_raw) else { return };
    let Ok(d) = sc.GetDesc() else { return };
    // (the largest swap chain is the game's: a launcher's or a tool's small one left alone)
    // (or the one presenting once the last stopped: a new swap chain, a smaller resolution)
    let t = now_ms();
    let area = d.BufferDesc.Width * d.BufferDesc.Height;
    {
        let g = G_M.get_or_default();
        if g.main != sc_raw as usize {
            if area <= g.mainArea && t - g.mainT < 1000.0 {
                return;
            }
            g.main = sc_raw as usize;
            g.colorSpaceHdr10 = -1;
        }
        g.mainArea = area;
        g.mainT = t;
        g.bbW = d.BufferDesc.Width;
        g.bbH = d.BufferDesc.Height;
        g.hwnd = d.OutputWindow;
    }
    record_frame();
    // the keys (the game's window in front)
    let fg = GetForegroundWindow();
    let focus = !fg.0.is_null() && (fg == d.OutputWindow || GetAncestor(d.OutputWindow, GA_ROOT) == fg);
    if !menu_state(t, focus, d.OutputWindow) {
        return;
    }

    // the queue: the direct queue this thread last executed on (the swap chain's own is not to be asked for), or the
    // last any thread did
    let q_raw = {
        let td = T_DIRECT.with(|c| c.get());
        if td != 0 {
            td as *mut c_void
        } else {
            G_DIRECT.load(Ordering::SeqCst)
        }
    };
    if q_raw.is_null() {
        skip("no direct queue seen");
        return;
    }
    let queue = addref::<ID3D12CommandQueue>(q_raw);
    let mut dev_opt: Option<ID3D12Device> = None;
    if queue.GetDevice(&mut dev_opt).is_err() {
        skip("the queue's device");
        return;
    }
    let Some(dev) = dev_opt else {
        skip("the queue's device");
        return;
    };
    let need_init = G_GFX.get_or_default().dev.as_ref().map(|x| x.as_raw()) != Some(dev.as_raw());
    if need_init {
        if G_GFX.get_or_default().dev.is_some() {
            gfx_release();
        }
        if !gfx_init(&dev) {
            static LOGGED: AtomicBool = AtomicBool::new(false);
            if !LOGGED.swap(true, Ordering::SeqCst) {
                vesta_log("menu: could not set up its drawing\n");
            }
            gfx_release();
            return;
        }
    }
    let bi = match sc.cast::<IDXGISwapChain3>() {
        Ok(s) => s.GetCurrentBackBufferIndex(),
        Err(_) => {
            skip("no IDXGISwapChain3");
            return;
        }
    };
    let bb: ID3D12Resource = match sc.GetBuffer(bi) {
        Ok(b) => b,
        Err(_) => {
            skip("GetBuffer (not a D3D12 swap chain?)");
            return;
        }
    };
    {
        let mut bdev: Option<ID3D12Device> = None;
        let _ = bb.GetDevice(&mut bdev);
        let same = bdev.as_ref().map(|x| x.as_raw()) == G_GFX.get_or_default().dev.as_ref().map(|x| x.as_raw());
        if !same {
            skip("the back buffer is on another device than the queue");
            return;
        }
    }
    let bd = bb.GetDesc();
    let mut fmt = bd.Format;
    if fmt == DXGI_FORMAT_R8G8B8A8_TYPELESS {
        fmt = DXGI_FORMAT_R8G8B8A8_UNORM;
    }
    if fmt == DXGI_FORMAT_B8G8R8A8_TYPELESS {
        fmt = DXGI_FORMAT_B8G8R8A8_UNORM;
    }
    if fmt == DXGI_FORMAT_R10G10B10A2_TYPELESS {
        fmt = DXGI_FORMAT_R10G10B10A2_UNORM;
    }
    if fmt == DXGI_FORMAT_R16G16B16A16_TYPELESS {
        fmt = DXGI_FORMAT_R16G16B16A16_FLOAT;
    }
    let w = bd.Width as f32;
    let h = bd.Height as f32;
    let scale = (h / 1080.0).max(0.75).min(3.0);
    let Some(pso) = pso_for(fmt) else {
        skip("no pipeline for the back buffer's format");
        return;
    };
    if !ensure_font(scale) {
        skip("the font");
        return;
    }
    {
        static LOGGED: AtomicU64 = AtomicU64::new(0);
        let key = ((bd.Width << 32) | ((bd.Height as u64) << 8)) | (fmt.0 as u64);
        if key != LOGGED.load(Ordering::SeqCst) {
            vesta_log(&format!("menu: drawing on {}x{}, format {}\n", bd.Width, bd.Height, fmt.0));
            LOGGED.store(key, Ordering::SeqCst);
        }
    }

    // the menu: input, then the panel
    let mut u = Ui::new();
    make_panel(&mut u, w, h, scale, t, focus);
    if u.q.is_empty() {
        return;
    }

    // the draw, on the swap chain's queue before the game's Present
    let cur = G_GFX.get_or_default().cur;
    wait_fence(G_GFX.get_or_default().slot[cur].fence);
    {
        let g = G_GFX.get_or_default();
        if g.font_up.is_some() && !g.font_pending {
            let done = g.fence.as_ref().map(|f| f.GetCompletedValue()).unwrap_or(0);
            if done >= g.font_up_fence {
                g.font_up = None;
            }
        }
        if !g.slot[cur].map.is_null() {
            std::ptr::copy_nonoverlapping(u.q.as_ptr(), g.slot[cur].map, u.q.len());
        }
    }
    let alloc = G_GFX.get_or_default().slot[cur].alloc.clone().unwrap();
    let _ = alloc.Reset();
    let cl = G_GFX.get_or_default().cl.clone().unwrap();
    let _ = cl.Reset(&alloc, &pso);
    let mut b: [D3D12_RESOURCE_BARRIER; 2] = std::mem::zeroed();
    b[0].Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    b[0].Anonymous.Transition = std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
        pResource: std::mem::ManuallyDrop::new(Some(ID3D12Resource::from_raw(bb.as_raw()))),
        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
        StateBefore: D3D12_RESOURCE_STATE_PRESENT,
        StateAfter: D3D12_RESOURCE_STATE_RENDER_TARGET,
    });
    let mut nb = 1usize;
    let font_pending = G_GFX.get_or_default().font_pending;
    if font_pending {
        let font = G_GFX.get_or_default().font.clone().unwrap();
        let font_up = G_GFX.get_or_default().font_up.clone().unwrap();
        let mut dst: D3D12_TEXTURE_COPY_LOCATION = std::mem::zeroed();
        dst.pResource = std::mem::ManuallyDrop::new(Some(ID3D12Resource::from_raw(font.as_raw())));
        dst.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        dst.Anonymous.SubresourceIndex = 0;
        let mut src: D3D12_TEXTURE_COPY_LOCATION = std::mem::zeroed();
        src.pResource = std::mem::ManuallyDrop::new(Some(ID3D12Resource::from_raw(font_up.as_raw())));
        src.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        let (fw, fh) = {
            let fa = G_FONT.get_or_default();
            (fa.w, fa.h)
        };
        src.Anonymous.PlacedFootprint.Footprint.Format = DXGI_FORMAT_R8_UNORM;
        src.Anonymous.PlacedFootprint.Footprint.Width = fw as u32;
        src.Anonymous.PlacedFootprint.Footprint.Height = fh as u32;
        src.Anonymous.PlacedFootprint.Footprint.Depth = 1;
        src.Anonymous.PlacedFootprint.Footprint.RowPitch = fw as u32;
        cl.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
        b[1].Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        b[1].Anonymous.Transition = std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
            pResource: std::mem::ManuallyDrop::new(Some(ID3D12Resource::from_raw(font.as_raw()))),
            Subresource: 0,
            StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
            StateAfter: D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
        });
        nb = 2;
    }
    cl.ResourceBarrier(&b[0..nb]);
    let rtv_heap = G_GFX.get_or_default().rtv.clone().unwrap();
    let mut rtv = rtv_heap.GetCPUDescriptorHandleForHeapStart();
    rtv.ptr += (cur * G_GFX.get_or_default().rtv_inc as usize) as usize;
    let mut rv: D3D12_RENDER_TARGET_VIEW_DESC = std::mem::zeroed();
    rv.Format = fmt;
    rv.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE2D;
    dev.CreateRenderTargetView(&bb, Some(&rv), rtv);
    cl.OMSetRenderTargets(1, Some(&rtv), false, None);
    let mut vp: D3D12_VIEWPORT = std::mem::zeroed();
    vp.TopLeftX = 0.0;
    vp.TopLeftY = 0.0;
    vp.Width = w;
    vp.Height = h;
    vp.MinDepth = 0.0;
    vp.MaxDepth = 1.0;
    // (everything within the panel: its rows scroll under the header's and footer's edges)
    let (panel,) = {
        let g = G_M.get_or_default();
        (g.panel,)
    };
    let sr = RECT {
        left: 0,
        top: panel[1] as i32,
        right: (panel[2] + 32.0 * scale).max(0.0).min(w) as i32,
        bottom: (panel[3] + 24.0 * scale).min(h) as i32,
    };
    cl.RSSetViewports(&[vp]);
    cl.RSSetScissorRects(&[sr]);
    let rs = G_GFX.get_or_default().rs.clone().unwrap();
    cl.SetGraphicsRootSignature(&rs);
    let srv_heap = G_GFX.get_or_default().srv.clone().unwrap();
    cl.SetDescriptorHeaps(&[Some(srv_heap.clone())]);
    let k: [f32; 4] = [w, h, out_mode(sc, fmt) as f32, 203.0];
    cl.SetGraphicsRoot32BitConstants(0, 4, k.as_ptr() as *const c_void, 0);
    let gpu_va = G_GFX.get_or_default().slot[cur].buf.as_ref().map(|x| x.GetGPUVirtualAddress()).unwrap_or(0);
    cl.SetGraphicsRootShaderResourceView(1, gpu_va);
    cl.SetGraphicsRootDescriptorTable(2, srv_heap.GetGPUDescriptorHandleForHeapStart());
    cl.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    cl.DrawInstanced(6, u.q.len() as u32, 0, 0);
    b[0].Anonymous.Transition = std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
        pResource: std::mem::ManuallyDrop::new(Some(ID3D12Resource::from_raw(bb.as_raw()))),
        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
        StateBefore: D3D12_RESOURCE_STATE_RENDER_TARGET,
        StateAfter: D3D12_RESOURCE_STATE_PRESENT,
    });
    cl.ResourceBarrier(&b[0..1]);
    if cl.Close().is_err() {
        return;
    }
    let lists = [Some(ID3D12CommandList::from_raw(cl.as_raw()))];
    queue.ExecuteCommandLists(&lists);
    std::mem::forget(lists);
    let fence = G_GFX.get_or_default().fence.clone().unwrap();
    {
        let g = G_GFX.get_or_default();
        g.fence_val += 1;
        let _ = queue.Signal(&fence, g.fence_val);
        g.slot[cur].fence = g.fence_val;
        if g.font_pending {
            g.font_pending = false;
            g.font_up_fence = g.fence_val;
        }
        g.cur = (g.cur + 1) % K_SLOTS;
    }
}

// ---- the window (Vulkan): the panel drawn on the CPU into a layered window over the game ----

#[derive(Clone)]
struct Win {
    wnd: HWND,  // (ours: layered, click-through, topmost, never activated)
    game: HWND, // (the game's: this process's largest visible top-level window)
    findT: f64,
    drawT: f64,
    topT: f64,
    mem: HDC,
    bmp: HBITMAP,
    bits: *mut u32,
    bw: i32,
    bh: i32,
    org: POINT,
    acc: Vec<f32>, // (premultiplied RGBA, bw x bh)
    last: Vec<Quad>, // (the last panel drawn: an unchanged one is not drawn again)
    shown: bool,
}

impl Default for Win {
    fn default() -> Self {
        Win {
            wnd: HWND::default(),
            game: HWND::default(),
            findT: -1e9,
            drawT: -1e9,
            topT: -1e9,
            mem: HDC::default(),
            bmp: HBITMAP::default(),
            bits: std::ptr::null_mut(),
            bw: 0,
            bh: 0,
            org: POINT::default(),
            acc: Vec::new(),
            last: Vec::new(),
            shown: false,
        }
    }
}

static G_WIN: Global<Win> = Global::new();
static G_WIN_MODE: AtomicBool = AtomicBool::new(false); // (the window draws the menu: the upscale records the frame times)

unsafe extern "system" fn find_proc(h: HWND, l: LPARAM) -> BOOL {
    let mut pid: u32 = 0;
    let _ = GetWindowThreadProcessId(h, Some(&mut pid));
    let wnd = G_WIN.get_or_default().wnd;
    if pid != GetCurrentProcessId() || h == wnd || !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
        return BOOL(1);
    }
    if (GetWindowLongPtrW(h, GWL_EXSTYLE) & WS_EX_TOOLWINDOW.0 as isize) != 0 {
        return BOOL(1);
    }
    let mut rc = RECT::default();
    if GetClientRect(h, &mut rc).is_err() {
        return BOOL(1);
    }
    #[repr(C)]
    struct FindBest {
        hwnd: HWND,
        area: i32,
    }
    let best = &mut *(l.0 as *mut FindBest);
    let area = rc.right * rc.bottom;
    if area > best.area {
        best.hwnd = h;
        best.area = area;
    }
    BOOL(1)
}

unsafe fn find_game_window() -> HWND {
    #[repr(C)]
    struct FindBest {
        hwnd: HWND,
        area: i32,
    }
    let mut best = FindBest { hwnd: HWND::default(), area: 64 * 64 };
    let _ = EnumWindows(Some(find_proc), LPARAM(&mut best as *mut FindBest as isize));
    best.hwnd
}

// the atlas, bilinear (D3D12's sampler: texel centres at + 0.5, the edges clamped)
unsafe fn font_at(u: f32, v: f32) -> f32 {
    let fa = &*g_font_ref();
    let x = u * fa.w as f32 - 0.5;
    let y = v * fa.h as f32 - 0.5;
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let at = |x: i32, y: i32| -> f32 {
        let x = if x < 0 {
            0
        } else if x >= fa.w {
            fa.w - 1
        } else {
            x
        };
        let y = if y < 0 {
            0
        } else if y >= fa.h {
            fa.h - 1
        } else {
            y
        };
        fa.pix[(y as usize) * (fa.w as usize) + x as usize] as f32 * (1.0 / 255.0)
    };
    let a = at(x0, y0) + (at(x0 + 1, y0) - at(x0, y0)) * fx;
    let b = at(x0, y0 + 1) + (at(x0 + 1, y0 + 1) - at(x0, y0 + 1)) * fx;
    a + (b - a) * fy
}

// The draw list into acc (premultiplied RGBA, bw wide), rows y0c - y1c: overlay.hlsl's quads, SDR, on the CPU. A box's
// distance is worked out only near its edge - inside, a fill covers fully and an outline not at all; a glyph on whole
// pixels reads its texels as they are (the atlas is drawn at the screen's scale), a spaced one (the capitals) bilinear
unsafe fn raster(qs: &[Quad], acc: *mut f32, bw: i32, y0c: i32, y1c: i32) {
    let fa = &*g_font_ref();
    let fw = fa.w;
    let fh = fa.h;
    let fpix = fa.pix.as_ptr();
    let blend = |o: *mut f32, c: &[f32; 4], a: f32| unsafe {
        let sa = c[3] * a;
        let ia = 1.0 - sa;
        *o.add(0) = *o.add(0) * ia + c[0] * sa;
        *o.add(1) = *o.add(1) * ia + c[1] * sa;
        *o.add(2) = *o.add(2) * ia + c[2] * sa;
        *o.add(3) = *o.add(3) * ia + sa;
    };
    for q in qs.iter() {
        let glyph = q.p[1] == 1.0;
        let outline = q.p[1] == 2.0;
        let pad = if glyph { 0.0f32 } else { 1.0f32 }; // (a box: a pixel more around, for its antialiased edge)
        let ax = q.rect[0] - pad;
        let ay = q.rect[1] - pad;
        let bx = q.rect[2] + pad;
        let by = q.rect[3] + pad;
        // (the pixels whose centres the quad covers)
        let mut x0 = (ax - 0.5).ceil() as i32;
        let mut x1 = (bx - 0.5).ceil() as i32;
        let mut y0 = (ay - 0.5).ceil() as i32;
        let mut y1 = (by - 0.5).ceil() as i32;
        if x0 < 0 {
            x0 = 0;
        }
        if x1 > bw {
            x1 = bw;
        }
        if y0 < y0c {
            y0 = y0c;
        }
        if y1 > y1c {
            y1 = y1c;
        }
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        let cx = 0.5 * (q.rect[0] + q.rect[2]);
        let cy = 0.5 * (q.rect[1] + q.rect[3]);
        let hx = 0.5 * (q.rect[2] - q.rect[0]);
        let hy = 0.5 * (q.rect[3] - q.rect[1]);
        let r = q.p[0].min(hx.min(hy));
        let gh = (q.rect[3] - q.rect[1]).max(1.0);
        // (an outline: nothing deeper inside than its width and a pixel)
        let m = if outline { q.p[2] + 1.0 } else { 0.5 };
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let t = ((py - q.rect[1]) / gh).max(0.0).min(1.0);
            let mut c = [0.0f32; 4];
            for k in 0..4 {
                c[k] = q.c0[k] + (q.c1[k] - q.c0[k]) * t;
            }
            if c[3] <= 0.0 {
                continue;
            }
            let row = acc.add((y as usize) * (bw as usize) * 4);
            if glyph && ((ax - ax.round()).abs() > 1e-3 || (ay - ay.round()).abs() > 1e-3) {
                let v = q.uv[1] + (q.uv[3] - q.uv[1]) * (py - ay) / (by - ay);
                for x in x0..x1 {
                    let a = font_at(q.uv[0] + (q.uv[2] - q.uv[0]) * (x as f32 + 0.5 - ax) / (bx - ax), v);
                    if a > 0.0 {
                        blend(row.add((x * 4) as usize), &c, a);
                    }
                }
                continue;
            }
            if glyph {
                let tx0 = (q.uv[0] * fw as f32 + (x0 as f32 + 0.5 - ax)) as i32;
                let ty = (q.uv[1] * fh as f32 + (py - ay)) as i32;
                if ty < 0 || ty >= fh {
                    continue;
                }
                let src = fpix.add((ty as usize) * (fw as usize));
                for x in x0..x1 {
                    let tx = tx0 + (x - x0);
                    let a8 = if tx >= 0 && tx < fw { *src.add(tx as usize) } else { 0 };
                    if a8 != 0 {
                        blend(row.add((x * 4) as usize), &c, a8 as f32 * (1.0 / 255.0));
                    }
                }
                continue;
            }
            let ady = (py - cy).abs();
            let dy2 = ady - hy + r;
            // the core: |px - cx| <= half, the coverage certain - a fill 1, an outline 0
            let half = if ady <= hy - r - m {
                hx - m
            } else if ady <= hy - m {
                hx - r - m
            } else {
                -1.0
            };
            let mut xa = x1;
            let mut xb = x1;
            if half > 0.0 {
                xa = (cx - half - 0.5).ceil() as i32;
                xb = (cx + half - 0.5).floor() as i32 + 1;
                xa = xa.max(x0).min(x1);
                xb = xb.max(xa).min(x1);
            }
            let edge = |x: i32| unsafe {
                // (the rounded box's distance: a square root only in its corners)
                let dx2 = (x as f32 + 0.5 - cx).abs() - hx + r;
                let d = if dx2 > 0.0 && dy2 > 0.0 {
                    (dx2 * dx2 + dy2 * dy2).sqrt() - r
                } else {
                    dx2.max(dy2) - r
                };
                let mut a = (0.5 - d).max(0.0).min(1.0);
                if outline {
                    a *= (0.5 + d + q.p[2]).max(0.0).min(1.0);
                }
                if a > 0.0 {
                    blend(row.add((x * 4) as usize), &c, a);
                }
            };
            for x in x0..xa {
                edge(x);
            }
            if !outline {
                for x in xa..xb {
                    blend(row.add((x * 4) as usize), &c, 1.0);
                }
            }
            for x in xb..x1 {
                edge(x);
            }
        }
    }
}

// The panel into bits (premultiplied BGRA, pitch pixels a row; bw x bh of it, the rest left as it is), through acc
// (bw x bh premultiplied RGBA): in bands of rows across the CPU's cores. Only the panel's rows are touched - as D3D12's
// scissor, its rows scrolling under the header's and footer's edges; those outside stay as made: transparent
unsafe fn paint(q: &[Quad], acc: *mut f32, bits: *mut u32, pitch: i32, bw: i32, bh: i32, scale: f32) {
    let (panel,) = {
        let g = G_M.get_or_default();
        (g.panel,)
    };
    let y0 = panel[1].max(0.0) as i32;
    let y1 = (panel[3] + 24.0 * scale).min(bh as f32) as i32;
    if y0 >= y1 {
        return;
    }
    let acc_addr = acc as usize;
    let bits_addr = bits as usize;
    let band = move |b0: i32, b1: i32| unsafe {
        let acc = acc_addr as *mut f32;
        let bits = bits_addr as *mut u32;
        std::ptr::write_bytes(acc.add((b0 as usize) * (bw as usize) * 4), 0, ((b1 - b0) as usize) * (bw as usize) * 4);
        raster(q, acc, bw, b0, b1);
        for y in b0..b1 {
            let a = acc.add((y as usize) * (bw as usize) * 4);
            let o = bits.add((y as usize) * (pitch as usize));
            for x in 0..bw {
                let ap = a.add((x * 4) as usize);
                let b8 = |v: f32| -> u32 { (v.max(0.0).min(1.0) * 255.0 + 0.5) as u32 };
                *o.add(x as usize) = (b8(*ap.add(3)) << 24) | (b8(*ap.add(0)) << 16) | (b8(*ap.add(1)) << 8) | b8(*ap.add(2));
            }
        }
    };
    // (half the cores, 2 - 8: the game keeps its own)
    let hc = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(4);
    let n = ((hc / 2).max(2).min(8)) as i32;
    let step = (y1 - y0 + n - 1) / n;
    std::thread::scope(|sc| {
        let band_ref = &band;
        let mut b = y0 + step;
        while b < y1 {
            let eb = if b + step < y1 { b + step } else { y1 };
            sc.spawn(move || band_ref(b, eb));
            b += step;
        }
        band(y0, if y0 + step < y1 { y0 + step } else { y1 });
    });
}

unsafe fn win_hide() {
    let w = G_WIN.get_or_default();
    if w.shown {
        let _ = ShowWindow(w.wnd, SW_HIDE);
        w.shown = false;
        w.last.clear();
    }
}

// One turn of the window's thread: the key, the panel, drawn when it changed (30 a second at most, but sliding)
unsafe fn win_frame() {
    let t = now_ms();
    {
        let w = G_WIN.get_or_default();
        if w.game.0.is_null() || !IsWindow(Some(w.game)).as_bool() || t - w.findT > 1000.0 {
            w.game = find_game_window();
            w.findT = t;
        }
    }
    let game = G_WIN.get_or_default().game;
    let fg = GetForegroundWindow();
    let focus = !game.0.is_null() && !fg.0.is_null() && (fg == game || GetAncestor(game, GA_ROOT) == fg);
    let _lk = mu().lock().unwrap();
    // (out of the game - another window in front -, the menu hides with it)
    if !menu_state(t, focus, game) || !focus || IsIconic(game).as_bool() {
        win_hide();
        return;
    }
    let mut rc = RECT::default();
    let mut org = POINT::default();
    if GetClientRect(game, &mut rc).is_err() || !ClientToScreen(game, &mut org).as_bool() || rc.right < 64 || rc.bottom < 64 {
        win_hide();
        return;
    }
    let w = rc.right as f32;
    let h = rc.bottom as f32;
    let scale = (h / 1080.0).max(0.75).min(3.0);
    {
        let fa = G_FONT.get_or_default();
        if (fa.scale - scale).abs() >= 0.01 || fa.pix.is_empty() {
            if !build_atlas(scale, &mut fa.f, &mut fa.pix, &mut fa.w, &mut fa.h) {
                skip("the font");
                win_hide();
                return;
            }
            fa.scale = scale;
        }
    }
    {
        let g = G_M.get_or_default();
        g.hwnd = game;
        g.bbW = rc.right as u32;
        g.bbH = rc.bottom as u32;
    }
    let mut u = Ui::new();
    make_panel(&mut u, w, h, scale, t, focus);
    let bw = (420.0 * scale).ceil().min(w) as i32;
    let bh = h as i32;
    let same = {
        let win = G_WIN.get_or_default();
        win.shown
            && bw == win.bw
            && bh == win.bh
            && org.x == win.org.x
            && org.y == win.org.y
            && u.q.len() == win.last.len()
            && if u.q.len() == win.last.len() {
                let n = u.q.len() * std::mem::size_of::<Quad>();
                std::slice::from_raw_parts(u.q.as_ptr() as *const u8, n)
                    == std::slice::from_raw_parts(win.last.as_ptr() as *const u8, n)
            } else {
                false
            }
    };
    let (shown, anim, draw_t) = {
        let win = G_WIN.get_or_default();
        (win.shown, G_M.get_or_default().anim, win.drawT)
    };
    if same || (shown && anim >= 1.0 && t - draw_t < 33.0) {
        return;
    }
    // the bitmap (a top-down 32-bit DIB, premultiplied BGRA), at the panel's size
    {
        let win = G_WIN.get_or_default();
        if bw != win.bw || bh != win.bh || win.bmp.0.is_null() {
            if !win.bmp.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(win.bmp.0));
                win.bmp = HBITMAP::default();
            }
            if win.mem.0.is_null() {
                win.mem = CreateCompatibleDC(None);
            }
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = bw;
            bi.bmiHeader.biHeight = -bh;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB.0;
            let mut pts: *mut c_void = std::ptr::null_mut();
            let bmp = if win.mem.0.is_null() {
                Err(windows::core::Error::from_thread())
            } else {
                CreateDIBSection(Some(win.mem), &bi, DIB_RGB_COLORS, &mut pts, None, 0)
            };
            let bmp = match bmp {
                Ok(b) => b,
                Err(_) => {
                    skip("its bitmap");
                    win_hide();
                    return;
                }
            };
            win.bmp = bmp;
            SelectObject(win.mem, HGDIOBJ(bmp.0));
            win.bits = pts as *mut u32;
            win.bw = bw;
            win.bh = bh;
            std::ptr::write_bytes(win.bits, 0, (bw as usize) * (bh as usize)); // (the rows the panel never reaches: transparent)
            win.acc = vec![0.0f32; (bw as usize) * (bh as usize) * 4];
            vesta_log(&format!("menu: drawn on a window over the game, {}x{}\n", rc.right, rc.bottom));
        }
    }
    {
        let win = G_WIN.get_or_default();
        paint(&u.q, win.acc.as_mut_ptr(), win.bits, bw, bw, bh, scale);
    }
    let src = POINT::default();
    let sz = SIZE { cx: bw, cy: bh };
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let (wnd, mem) = {
        let win = G_WIN.get_or_default();
        (win.wnd, win.mem)
    };
    let screen = GetDC(None);
    let ok = UpdateLayeredWindow(wnd, Some(screen), Some(&org), Some(&sz), Some(mem), Some(&src), COLORREF(0), Some(&bf), ULW_ALPHA);
    ReleaseDC(None, screen);
    if ok.is_err() {
        skip("UpdateLayeredWindow failed");
        win_hide();
        return;
    }
    {
        let win = G_WIN.get_or_default();
        if !win.shown {
            let _ = ShowWindow(win.wnd, SW_SHOWNOACTIVATE);
            win.shown = true;
            win.topT = -1e9;
        }
        // (kept above the game - a fullscreen window may be topmost itself)
        if t - win.topT > 1000.0 {
            let _ = SetWindowPos(
                win.wnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
            win.topT = t;
        }
        win.org = org;
        win.drawT = t;
        std::mem::swap(&mut win.last, &mut u.q);
    }
}

unsafe extern "system" fn win_thread(_param: *mut c_void) -> u32 {
    // (per-monitor DPI aware: the game's client area in physical pixels)
    {
        let u32w = wide("user32.dll");
        let proc = CString::new("SetThreadDpiAwarenessContext").unwrap();
        if let Ok(uh) = GetModuleHandleW(PCWSTR(u32w.as_ptr())) {
            if let Some(f) = GetProcAddress(uh, PCSTR(proc.as_ptr() as *const u8)) {
                let f: unsafe extern "system" fn(*mut c_void) -> *mut c_void = std::mem::transmute(f);
                let _ = f(-4isize as *mut c_void);
            }
        }
    }
    let cls = wide("VestaSRMenu");
    let title = wide("Vesta SR");
    let mut wc: WNDCLASSEXW = std::mem::zeroed();
    wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
    wc.lpfnWndProc = Some(def_proc);
    wc.hInstance = HINSTANCE(GetModuleHandleW(PCWSTR::null()).map(|h| h.0).unwrap_or(std::ptr::null_mut()));
    wc.lpszClassName = PCWSTR(cls.as_ptr());
    let _ = RegisterClassExW(&wc);
    let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let wnd = CreateWindowExW(ex, PCWSTR(cls.as_ptr()), PCWSTR(title.as_ptr()), WS_POPUP, 0, 0, 1, 1, None, None, Some(wc.hInstance), None);
    match wnd {
        Ok(w) => {
            G_WIN.get_or_default().wnd = w;
        }
        Err(_) => {
            vesta_log("menu: could not make its window\n");
            G_WIN_MODE.store(false, Ordering::SeqCst);
            return 0;
        }
    }
    vesta_log("menu: ready (F7, menu_key) - drawn on a window of its own over the game (Vulkan, D3D11)\n");
    loop {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        win_frame();
        Sleep(if G_M.get_or_default().anim > 0.0 { 8 } else { 30 });
    }
}

// ---- the hooks ----

type PresentFn = unsafe extern "system" fn(*mut c_void, u32, u32) -> i32;
type Present1Fn = unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void) -> i32;
type ResizeFn = unsafe extern "system" fn(*mut c_void, u32, u32, u32, i32, u32) -> i32;
type Resize1Fn = unsafe extern "system" fn(*mut c_void, u32, u32, u32, i32, u32, *const u32, *const *mut c_void) -> i32;
type ColorSpaceFn = unsafe extern "system" fn(*mut c_void, i32) -> i32;

static O_PRESENT: AtomicUsize = AtomicUsize::new(0);
static O_PRESENT1: AtomicUsize = AtomicUsize::new(0);
static O_RESIZE: AtomicUsize = AtomicUsize::new(0);
static O_RESIZE1: AtomicUsize = AtomicUsize::new(0);
static O_COLORSPACE: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn hk_present(sc: *mut c_void, sync: u32, flags: u32) -> i32 {
    if (flags & DXGI_PRESENT_TEST.0) == 0 {
        on_present(sc);
    }
    let o: PresentFn = std::mem::transmute(O_PRESENT.load(Ordering::SeqCst));
    o(sc, sync, flags)
}

unsafe extern "system" fn hk_present1(sc: *mut c_void, sync: u32, flags: u32, p: *const c_void) -> i32 {
    if (flags & DXGI_PRESENT_TEST.0) == 0 {
        on_present(sc);
    }
    let o: Present1Fn = std::mem::transmute(O_PRESENT1.load(Ordering::SeqCst));
    o(sc, sync, flags, p)
}

// (a resize: the menu's draws done with the old buffers first)
unsafe extern "system" fn hk_resize(sc: *mut c_void, n: u32, w: u32, h: u32, f: i32, fl: u32) -> i32 {
    {
        let _lk = mu().lock().unwrap();
        wait_fence(G_GFX.get_or_default().fence_val);
    }
    let o: ResizeFn = std::mem::transmute(O_RESIZE.load(Ordering::SeqCst));
    o(sc, n, w, h, f, fl)
}

unsafe extern "system" fn hk_resize1(sc: *mut c_void, n: u32, w: u32, h: u32, f: i32, fl: u32, m: *const u32, q: *const *mut c_void) -> i32 {
    {
        let _lk = mu().lock().unwrap();
        wait_fence(G_GFX.get_or_default().fence_val);
    }
    let o: Resize1Fn = std::mem::transmute(O_RESIZE1.load(Ordering::SeqCst));
    o(sc, n, w, h, f, fl, m, q)
}

unsafe extern "system" fn hk_colorspace(sc: *mut c_void, c: i32) -> i32 {
    {
        let _lk = mu().lock().unwrap();
        let g = G_M.get_or_default();
        if sc as usize == g.main || g.main == 0 {
            g.colorSpaceHdr10 = if c == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020.0 { 1 } else { 0 };
        }
    }
    let o: ColorSpaceFn = std::mem::transmute(O_COLORSPACE.load(Ordering::SeqCst));
    o(sc, c)
}

unsafe fn patch(vt: *mut *mut c_void, i: usize, hook: *mut c_void, orig: &AtomicUsize) -> bool {
    let slot = vt.add(i);
    if *slot == hook {
        return true;
    }
    let mut old = PAGE_PROTECTION_FLAGS::default();
    if VirtualProtect(slot as *const c_void, std::mem::size_of::<*mut c_void>(), PAGE_EXECUTE_READWRITE, &mut old).is_err() {
        return false;
    }
    orig.store(*slot as usize, Ordering::SeqCst);
    *slot = hook;
    let mut tmp = PAGE_PROTECTION_FLAGS::default();
    let _ = VirtualProtect(slot as *const c_void, std::mem::size_of::<*mut c_void>(), old, &mut tmp);
    true
}

// ---- vesta.ini: the menu key and the menu's Save ----

fn ini_path() -> String {
    format!("{}vesta.ini", platform::dir())
}

/// C's `strtol(s, nullptr, 0)`: decimal, 0x hex or 0 octal.
fn parse_int(s: &str) -> i32 {
    let b = s.trim().as_bytes();
    let mut i = 0usize;
    let mut neg = false;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        neg = b[i] == b'-';
        i += 1;
    }
    let mut radix = 10u32;
    if i + 1 < b.len() && b[i] == b'0' && (b[i + 1] == b'x' || b[i + 1] == b'X') {
        radix = 16;
        i += 2;
    } else if i < b.len() && b[i] == b'0' {
        radix = 8;
        i += 1;
    }
    let mut v: i64 = 0;
    while i < b.len() {
        let d = (b[i] as char).to_digit(radix);
        match d {
            Some(d) => {
                v = v * radix as i64 + d as i64;
                i += 1;
            }
            None => break,
        }
    }
    let v = if neg { -v } else { v };
    v as i32
}

/// `menu_key` from `vesta.ini`'s `[vesta]` section (the original's default 0x76: F7).
fn read_menu_key() -> i32 {
    let Ok(bytes) = std::fs::read(ini_path()) else { return 0x76 };
    let text = String::from_utf8_lossy(&bytes);
    let mut section = String::new();
    let mut found: Option<String> = None;
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with(';') {
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') {
            section = t[1..t.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        if section != "vesta" {
            continue;
        }
        if let Some(eq) = t.find('=') {
            let key = t[..eq].trim();
            if key.eq_ignore_ascii_case("menu_key") {
                let mut val = t[eq + 1..].trim().to_string();
                let vb = val.as_bytes();
                for k in 1..vb.len() {
                    if (vb[k] == b';' || vb[k] == b'#') && (vb[k - 1] == b' ' || vb[k - 1] == b'\t') {
                        val = val[..k].trim().to_string();
                        break;
                    }
                }
                found = Some(val);
            }
        }
    }
    match found {
        Some(v) if !v.is_empty() => parse_int(&v),
        _ => 0x76,
    }
}

/// WritePrivateProfileStringA's edit of the file: one key of one section set or removed in place,
/// the file's other lines kept as they are.
unsafe fn ini_write_key(path: &str, section: &str, key: &str, value: Option<&str>) -> bool {
    let text = std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let mut lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();
    // the section's header and its end
    let mut hdr: Option<usize> = None;
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim();
        if t.starts_with('[') && t.ends_with(']') && t[1..t.len() - 1].trim().eq_ignore_ascii_case(section) {
            hdr = Some(i);
            break;
        }
    }
    let Some(hdr) = hdr else {
        let Some(v) = value else { return true }; // (nothing to remove)
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push(format!("[{}]", section));
        lines.push(format!("{}={}", key, v));
        return write_ini(path, &lines);
    };
    let mut end = lines.len();
    for (i, l) in lines.iter().enumerate().skip(hdr + 1) {
        let t = l.trim();
        if t.starts_with('[') && t.ends_with(']') {
            end = i;
            break;
        }
    }
    let mut found: Option<usize> = None;
    for i in hdr + 1..end {
        let t = lines[i].trim();
        if let Some(eq) = t.find('=') {
            if t[..eq].trim().eq_ignore_ascii_case(key) {
                found = Some(i);
                break;
            }
        }
    }
    match (found, value) {
        (Some(i), Some(v)) => lines[i] = format!("{}={}", key, v),
        (Some(i), None) => {
            lines.remove(i);
        }
        (None, Some(v)) => {
            let mut at = end;
            while at > hdr + 1 && lines[at - 1].trim().is_empty() {
                at -= 1;
            }
            lines.insert(at, format!("{}={}", key, v));
        }
        (None, None) => return true,
    }
    write_ini(path, &lines)
}

fn write_ini(path: &str, lines: &[String]) -> bool {
    let mut out = String::new();
    for l in lines {
        out.push_str(l);
        out.push_str("\r\n");
    }
    std::fs::write(path, out.as_bytes()).is_ok()
}

/// C's `%.4g` (the curve's points in the ini).
fn fmt_g4(v: f32) -> String {
    let mut buf = [0u8; 64];
    let fmt = b"%.4g\0";
    unsafe {
        libc::snprintf(
            buf.as_mut_ptr() as *mut libc::c_char,
            buf.len(),
            fmt.as_ptr() as *const libc::c_char,
            v as libc::c_double,
        );
        CStr::from_ptr(buf.as_ptr() as *const libc::c_char).to_string_lossy().into_owned()
    }
}

/// The menu's Save: each setting it shows into `[vesta]` - sharpness and frame_weight always (the
/// shipped file's), the others only when they differ from the defaults (removed when back at them:
/// the file keeps its shipped keys alone), and the indicator into `[debug]`. The original's
/// `save_settings`.
unsafe fn save_settings() -> bool {
    let s = platform::settings();
    let d = VestaSettings::default();
    let path = ini_path();
    macro_rules! put {
        ($k:expr, $v:expr, $dv:expr, $always:expr) => {{
            let keep = $always || $v != $dv;
            let b = platform::fmt_g($v);
            (ini_write_key(&path, "vesta", $k, if keep { Some(b.as_str()) } else { None }) || !keep)
        }};
    }
    let b = |v: bool| -> f32 {
        if v {
            1.0
        } else {
            0.0
        }
    };
    let mut ok = true;
    ok = put!("sharpness", s.sharpness, d.sharpness, true) && ok;
    ok = put!("frame_weight", s.frameWeight, d.frameWeight, true) && ok;
    ok = put!("anti_shimmer", s.antiShimmer, d.antiShimmer, false) && ok;
    ok = put!("temporal_clip_box", b(s.tempBox), b(d.tempBox), false) && ok;
    ok = put!("up_thin_lock", b(s.upThinLock), b(d.upThinLock), false) && ok;
    ok = put!("linear_blend", s.linBlend as f32, d.linBlend as f32, false) && ok;
    ok = put!("frame_weight_override", b(s.frameWeightOverride), b(d.frameWeightOverride), false) && ok;
    ok = put!("sharpen_mode", s.sharpenMode as f32, d.sharpenMode as f32, false) && ok;
    ok = put!("relight", b(s.relight), 0.0, false) && ok;
    ok = put!("ao_strength", s.aoStrength, d.aoStrength, false) && ok;
    ok = put!("gi_strength", s.giStrength, d.giStrength, false) && ok;
    ok = put!("gi_dark", s.giDark, d.giDark, false) && ok;
    ok = put!("gi_ceiling", s.giCeiling, d.giCeiling, false) && ok;
    ok = put!("ao_radius", s.aoRadius, d.aoRadius, false) && ok;
    ok = put!("ao_screen", s.aoScreen, d.aoScreen, false) && ok;
    ok = put!("ao_contact", s.aoContact, d.aoContact, false) && ok;
    ok = put!("ao_spatial_radius", s.aoSpatial, d.aoSpatial, false) && ok;
    ok = put!("ao_mips", b(s.aoMips), b(d.aoMips), false) && ok;
    ok = put!("ao_backface_boost", b(s.aoBackBoost), b(d.aoBackBoost), false) && ok;
    ok = put!("ao_samples", s.aoSamples, d.aoSamples, false) && ok;
    ok = put!("ao_half", b(s.aoHalf), b(d.aoHalf), false) && ok;
    ok = put!("ao_resolution_mode", s.aoResMode as f32, d.aoResMode as f32, false) && ok;
    ok = put!("ao_checker_gi_half", b(s.aoCkGiHalf), b(d.aoCkGiHalf), false) && ok;
    ok = put!("ao_checker_fused_fill", b(s.aoCkFuse), b(d.aoCkFuse), false) && ok;
    ok = put!("ao_full_size_two_pass", b(s.aoFull2Pass), b(d.aoFull2Pass), false) && ok;
    ok = put!("ao_cacao", b(s.aoCacao), b(d.aoCacao), false) && ok;
    ok = put!("ao_unified_filter", b(s.aoUnified), b(d.aoUnified), false) && ok;
    ok = put!("ao_emitter_cosine", b(s.aoEmitterCos), b(d.aoEmitterCos), false) && ok;
    ok = put!("ao_better_normals", b(s.aoBetterNormals), b(d.aoBetterNormals), false) && ok;
    ok = put!("ao_gi_wide", b(s.aoGiWide), b(d.aoGiWide), false) && ok;
    ok = put!("frame_gen_amd", b(s.fgAmd), b(d.fgAmd), false) && ok;
    ok = put!("ao_gi_falloff", b(s.aoGiFalloff), b(d.aoGiFalloff), false) && ok;
    ok = put!("ao_blue_noise", b(s.aoBlueNoise), b(d.aoBlueNoise), false) && ok;
    ok = put!("ao_edge_fill", b(s.aoEdgeFill), b(d.aoEdgeFill), false) && ok;
    ok = put!("ao_gi_atrous", b(s.aoAtrous), b(d.aoAtrous), false) && ok;
    ok = put!("ao_gi_interleave", b(s.aoGiInterleave), b(d.aoGiInterleave), false) && ok;
    ok = put!("ao_far_cheap", b(s.aoFarCheap), b(d.aoFarCheap), false) && ok;
    ok = put!("fx_local_exposure", s.fxLocalExp, d.fxLocalExp, false) && ok;
    ok = put!("ao_fade_distance", s.aoFadeMeters, d.aoFadeMeters, false) && ok;
    {
        let mut cb = String::new();
        for i in 0..s.curveN.min(8) as usize {
            if i > 0 {
                cb.push(' ');
            }
            cb.push_str(&format!("{},{}", fmt_g4(s.curveX[i]), fmt_g4(s.curveY[i])));
        }
        // (written when it differs from the default curve - the line too, then)
        let mut same = s.curveN == d.curveN;
        let mut i = 0usize;
        while i < s.curveN as usize && same {
            same = s.curveX[i] == d.curveX[i] && s.curveY[i] == d.curveY[i];
            i += 1;
        }
        ok = (ini_write_key(&path, "vesta", "curve", if same { None } else { Some(cb.as_str()) }) || same) && ok;
    }
    ok = put!("ao_temporal", b(s.aoTemporal), b(d.aoTemporal), false) && ok;
    ok = put!("auto_reactive", s.autoReactive, d.autoReactive, false) && ok;
    ok = put!("debug_view", s.debugView as f32, d.debugView as f32, false) && ok;
    ok = ini_write_key(&path, "debug", "indicator", Some(if s.indicator { "1" } else { "0" })) && ok;
    vesta_log(&format!("menu: settings saved to vesta.ini{}\n", if ok { "" } else { " (failed)" }));
    ok
}

// ---- the entry points ----

static G_CLAIMED: AtomicI32 = AtomicI32::new(-1);
static G_MUTEX: AtomicIsize = AtomicIsize::new(0);

// The menu, once per process: the FidelityFX DLL and the XeSS proxy may both be loaded, a game may have a D3D12 and a
// Vulkan context (false: another has it, or there is no menu key)
unsafe fn claim_menu() -> bool {
    if G_CLAIMED.load(Ordering::SeqCst) >= 0 {
        return false;
    }
    G_CLAIMED.store(0, Ordering::SeqCst);
    let mk = read_menu_key();
    G_MENU_KEY.store(mk, Ordering::SeqCst);
    if mk == 0 {
        return false;
    }
    let name = format!("Local\\VestaSR_menu_{}", GetCurrentProcessId());
    let cname = CString::new(name).unwrap_or_default();
    let mx = CreateMutexA(None, false, PCSTR(cname.as_ptr() as *const u8));
    let ok = match &mx {
        Ok(h) => {
            let r = GetLastError() != ERROR_ALREADY_EXISTS;
            if r {
                // (kept open for the process' life, as the original does)
                G_MUTEX.store(h.0 as isize, Ordering::SeqCst);
            }
            r
        }
        Err(_) => false,
    };
    if !ok {
        if let Ok(h) = mx {
            let _ = CloseHandle(h);
        }
        vesta_log("menu: another Vesta SR in this process has it\n");
        return false;
    }
    let mut f = 0i64;
    let _ = QueryPerformanceFrequency(&mut f);
    set_qpc_ms(1000.0 / f as f64);
    G_CLAIMED.store(1, Ordering::SeqCst);
    true
}

/// Installs the menu for a D3D12 device (once per process).
pub unsafe fn install(device: *mut c_void) {
    if device.is_null() || !claim_menu() {
        return;
    }
    let dev = addref::<ID3D12Device>(device);
    // a dummy swap chain on the game's device: its vtable is the game's swap chain's
    let cls = wide("VestaSRMenuProbe");
    let empty = wide("");
    let mut wc: WNDCLASSEXW = std::mem::zeroed();
    wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
    wc.lpfnWndProc = Some(def_proc);
    wc.hInstance = HINSTANCE(GetModuleHandleW(PCWSTR::null()).map(|h| h.0).unwrap_or(std::ptr::null_mut()));
    wc.lpszClassName = PCWSTR(cls.as_ptr());
    let _ = RegisterClassExW(&wc);
    let hw = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        PCWSTR(cls.as_ptr()),
        PCWSTR(empty.as_ptr()),
        WS_OVERLAPPED,
        0,
        0,
        64,
        64,
        None,
        None,
        Some(wc.hInstance),
        None,
    )
    .ok();
    let mut qd: D3D12_COMMAND_QUEUE_DESC = std::mem::zeroed();
    qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    let mut sd: DXGI_SWAP_CHAIN_DESC1 = std::mem::zeroed();
    sd.Width = 64;
    sd.Height = 64;
    sd.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    sd.SampleDesc.Count = 1;
    sd.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    sd.BufferCount = 2;
    sd.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
    let mut ok = false;
    let qr = dev.CreateCommandQueue::<ID3D12CommandQueue>(&qd);
    let fr = CreateDXGIFactory1::<IDXGIFactory2>();
    if let (Some(hw), Ok(q), Ok(fac)) = (hw, qr, fr) {
        if let Ok(sc) = fac.CreateSwapChainForHwnd(&q, hw, &sd, None, None::<&IDXGIOutput>) {
            // (pinned: the hooks point into this DLL - it must outlive every swap chain)
            let mut hm = HMODULE::default();
            let _ = GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
                PCWSTR(install as *const () as *const u16),
                &mut hm,
            );
            let vt = *(sc.as_raw() as *mut *mut *mut c_void);
            let qvt = *(q.as_raw() as *mut *mut *mut c_void);
            ok = patch(vt, 8, hk_present as *const () as *mut c_void, &O_PRESENT)
                && patch(vt, 13, hk_resize as *const () as *mut c_void, &O_RESIZE)
                && patch(vt, 22, hk_present1 as *const () as *mut c_void, &O_PRESENT1)
                && patch(vt, 38, hk_colorspace as *const () as *mut c_void, &O_COLORSPACE)
                && patch(vt, 39, hk_resize1 as *const () as *mut c_void, &O_RESIZE1)
                && patch(qvt, 10, hk_ecl as *const () as *mut c_void, &O_ECL);
        }
    }
    vesta_log(&format!("menu: {}\n", if ok { "ready (F7, menu_key)" } else { "could not hook the swap chain" }));
    if let Some(h) = hw {
        let _ = DestroyWindow(h);
    }
}

/// Installs the Vulkan menu's own window (once per process).
pub unsafe fn install_window() {
    if !claim_menu() {
        return;
    }
    // (pinned: the window's thread runs in this DLL)
    let mut hm = HMODULE::default();
    let _ = GetModuleHandleExW(
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
        PCWSTR(install_window as *const () as *const u16),
        &mut hm,
    );
    G_WIN_MODE.store(true, Ordering::SeqCst);
    match CreateThread(None, 0, Some(win_thread), None, THREAD_CREATION_FLAGS(0), None) {
        Ok(th) => {
            let _ = CloseHandle(th);
        }
        Err(_) => {
            G_WIN_MODE.store(false, Ordering::SeqCst);
            vesta_log("menu: could not start its thread\n");
        }
    }
}

/// The Vulkan upscale's tick: the menu's frame times (one a frame).
pub unsafe fn tick() {
    if G_WIN_MODE.load(Ordering::SeqCst) {
        record_frame();
    }
}

/// The harness' look at the window's menu (menu=1): the panel open at W x H, the row sel selected,
/// drawn as the window draws it - premultiplied BGRA into bgra (W x H). 0: no font.
#[no_mangle]
pub unsafe extern "C" fn VestaMenuSnapshot(w: i32, h: i32, sel: i32, bgra: *mut u32) -> i32 {
    let _lk = mu().lock().unwrap();
    if qpc_ms() <= 0.0 {
        let mut f = 0i64;
        let _ = QueryPerformanceFrequency(&mut f);
        set_qpc_ms(1000.0 / f as f64);
    }
    let scale = ((h as f32) / 1080.0).max(0.75).min(3.0);
    {
        let fa = G_FONT.get_or_default();
        if (fa.scale - scale).abs() >= 0.01 || fa.pix.is_empty() {
            if !build_atlas(scale, &mut fa.f, &mut fa.pix, &mut fa.w, &mut fa.h) {
                return 0;
            }
            fa.scale = scale;
        }
    }
    let keep = G_M.get_or_default().clone();
    {
        let g = G_M.get_or_default();
        g.open = true;
        g.anim = 1.0;
        g.sel = sel.clamp(0, I_COUNT as i32 - 1) as usize;
    }
    let mut u = Ui::new();
    make_panel(&mut u, w as f32, h as f32, scale, now_ms(), false);
    // (as the window: its own strip, its buffer kept)
    let bw = (420.0 * scale).ceil().min(w as f32) as i32;
    let mut acc = vec![0.0f32; (bw as usize) * (h as usize) * 4];
    paint(&u.q, acc.as_mut_ptr(), bgra, w, bw, h, scale);
    G_M.set(keep);
    1
}
