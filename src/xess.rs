//! Vesta SR as `libxess.dll`: Intel XeSS's API with Vesta SR on `xessD3D12Execute`, for games whose
//! FSR can't be reached (one compiled into the game) but that offer XeSS. The game's own XeSS stays
//! behind it (`libxess_orig.dll`): every context is created, initialised and queried there as usual -
//! the game's handle is XeSS's own - and the execute runs Vesta SR instead; the toggle key switches
//! back to XeSS live, the comparison key (or `compare=1`) leaves the output's right half to the
//! game's XeSS.
//!
//! The ABI is the part of XeSS 2.0's API (`xess.h`, `xess_d3d12.h`) the proxy intercepts, declared
//! from the SDK's public layout: the context handle is XeSS's own pointer, passed straight through.
//!
//! (There is no DllMain here: every export enters through `platform::ensure_init`, which reads
//! `vesta.ini` and opens the log once.)

#![allow(non_snake_case)]

use std::collections::HashMap;
use std::ffi::{c_void, CString};
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::core::{Interface, PCSTR};
use windows::Win32::Foundation::{GetLastError, HMODULE};
use windows::Win32::Graphics::Direct3D12::{
    ID3D12Resource, D3D12_RESOURCE_DESC, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};

use crate::log::vesta_log;
use crate::platform::{self, fmt_g};
use crate::types::{VestaCreateInfo, VestaFrame};
use crate::upscaler_d3d12::UpscalerD3D12;

// ---- xess_api.h: the result codes ----

pub const XESS_RESULT_WARNING_NONEXISTING_FOLDER: i32 = 1;
pub const XESS_RESULT_WARNING_OLD_DRIVER: i32 = 2;
pub const XESS_RESULT_SUCCESS: i32 = 0;
pub const XESS_RESULT_ERROR_UNSUPPORTED_DEVICE: i32 = -1;
pub const XESS_RESULT_ERROR_UNSUPPORTED_DRIVER: i32 = -2;
pub const XESS_RESULT_ERROR_UNINITIALIZED: i32 = -3;
pub const XESS_RESULT_ERROR_INVALID_ARGUMENT: i32 = -4;
pub const XESS_RESULT_ERROR_DEVICE_OUT_OF_MEMORY: i32 = -5;
pub const XESS_RESULT_ERROR_DEVICE: i32 = -6;
pub const XESS_RESULT_ERROR_NOT_IMPLEMENTED: i32 = -7;
pub const XESS_RESULT_ERROR_INVALID_CONTEXT: i32 = -8;
pub const XESS_RESULT_ERROR_OPERATION_IN_PROGRESS: i32 = -9;
pub const XESS_RESULT_ERROR_UNSUPPORTED: i32 = -10;
pub const XESS_RESULT_ERROR_CANT_LOAD_LIBRARY: i32 = -11;
pub const XESS_RESULT_ERROR_WRONG_CALL_ORDER: i32 = -12;
pub const XESS_RESULT_ERROR_UNKNOWN: i32 = -1000;

// ---- xess_api.h: the quality settings and the init flags ----

pub const XESS_QUALITY_SETTING_ULTRA_PERFORMANCE: i32 = 100;
pub const XESS_QUALITY_SETTING_PERFORMANCE: i32 = 101;
pub const XESS_QUALITY_SETTING_BALANCED: i32 = 102;
pub const XESS_QUALITY_SETTING_QUALITY: i32 = 103;
pub const XESS_QUALITY_SETTING_ULTRA_QUALITY: i32 = 104;
pub const XESS_QUALITY_SETTING_ULTRA_QUALITY_PLUS: i32 = 105;
pub const XESS_QUALITY_SETTING_AA: i32 = 106;

/// (motion vectors at the output resolution)
pub const XESS_INIT_FLAG_HIGH_RES_MV: u32 = 1 << 0;
/// (1 = near)
pub const XESS_INIT_FLAG_INVERTED_DEPTH: u32 = 1 << 1;
/// (pExposureScaleTexture given)
pub const XESS_INIT_FLAG_EXPOSURE_SCALE_TEXTURE: u32 = 1 << 2;
/// (pResponsivePixelMaskTexture given)
pub const XESS_INIT_FLAG_RESPONSIVE_PIXEL_MASK: u32 = 1 << 3;
/// (motion vectors in NDC instead of pixels)
pub const XESS_INIT_FLAG_USE_NDC_VELOCITY: u32 = 1 << 4;
pub const XESS_INIT_FLAG_EXTERNAL_DESCRIPTOR_HEAP: u32 = 1 << 5;
/// (the colour is LDR, else HDR)
pub const XESS_INIT_FLAG_LDR_INPUT_COLOR: u32 = 1 << 6;
/// (the motion vectors include the jitter)
pub const XESS_INIT_FLAG_JITTERED_MV: u32 = 1 << 7;
pub const XESS_INIT_FLAG_ENABLE_AUTOEXPOSURE: u32 = 1 << 8;

// ---- xess_api.h: the structures (the SDK's public layout) ----

/// `xess_2d_t` / `xess_coord_t`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Xess2d {
    pub x: u32,
    pub y: u32,
}

pub type XessCoord = Xess2d;

/// `xess_d3d12_init_params_t`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct XessD3D12InitParams {
    pub outputResolution: Xess2d,
    /// `xess_quality_settings_t` (a C enum: int)
    pub qualitySetting: i32,
    pub initFlags: u32,
    pub creationNodeMask: u32,
    pub visibleNodeMask: u32,
    pub pTempBufferHeap: *mut c_void,
    pub bufferHeapOffset: u64,
    pub pTempTextureHeap: *mut c_void,
    pub textureHeapOffset: u64,
    pub pPipelineLibrary: *mut c_void,
}

impl Default for XessD3D12InitParams {
    fn default() -> Self {
        Self {
            outputResolution: Xess2d::default(),
            qualitySetting: 0,
            initFlags: 0,
            creationNodeMask: 0,
            visibleNodeMask: 0,
            pTempBufferHeap: core::ptr::null_mut(),
            bufferHeapOffset: 0,
            pTempTextureHeap: core::ptr::null_mut(),
            textureHeapOffset: 0,
            pPipelineLibrary: core::ptr::null_mut(),
        }
    }
}

/// `xess_d3d12_execute_params_t`: all inputs in NON_PIXEL_SHADER_RESOURCE, the output in
/// UNORDERED_ACCESS (XeSS's rule).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct XessD3D12ExecuteParams {
    pub pColorTexture: *mut c_void,
    pub pVelocityTexture: *mut c_void,
    pub pDepthTexture: *mut c_void,
    pub pExposureScaleTexture: *mut c_void,
    pub pResponsivePixelMaskTexture: *mut c_void,
    pub pOutputTexture: *mut c_void,
    /// [-0.5, 0.5]
    pub jitterOffsetX: f32,
    pub jitterOffsetY: f32,
    pub exposureScale: f32,
    pub resetHistory: u32,
    pub inputWidth: u32,
    pub inputHeight: u32,
    pub inputColorBase: XessCoord,
    pub inputMotionVectorBase: XessCoord,
    pub inputDepthBase: XessCoord,
    pub inputResponsiveMaskBase: XessCoord,
    pub reserved0: XessCoord,
    pub outputColorBase: XessCoord,
    pub pDescriptorHeap: *mut c_void,
    pub descriptorHeapOffset: u32,
}

impl Default for XessD3D12ExecuteParams {
    fn default() -> Self {
        Self {
            pColorTexture: core::ptr::null_mut(),
            pVelocityTexture: core::ptr::null_mut(),
            pDepthTexture: core::ptr::null_mut(),
            pExposureScaleTexture: core::ptr::null_mut(),
            pResponsivePixelMaskTexture: core::ptr::null_mut(),
            pOutputTexture: core::ptr::null_mut(),
            jitterOffsetX: 0.0,
            jitterOffsetY: 0.0,
            exposureScale: 1.0,
            resetHistory: 0,
            inputWidth: 0,
            inputHeight: 0,
            inputColorBase: XessCoord::default(),
            inputMotionVectorBase: XessCoord::default(),
            inputDepthBase: XessCoord::default(),
            inputResponsiveMaskBase: XessCoord::default(),
            reserved0: XessCoord::default(),
            outputColorBase: XessCoord::default(),
            pDescriptorHeap: core::ptr::null_mut(),
            descriptorHeapOffset: 0,
        }
    }
}

// (the layouts the game's headers compile to on x86_64 Windows: 64 and 136 bytes, the offsets below)
const _: () = assert!(core::mem::size_of::<Xess2d>() == 8);
const _: () = assert!(core::mem::size_of::<XessD3D12InitParams>() == 64);
const _: () = assert!(core::mem::offset_of!(XessD3D12InitParams, qualitySetting) == 8);
const _: () = assert!(core::mem::offset_of!(XessD3D12InitParams, initFlags) == 12);
const _: () = assert!(core::mem::offset_of!(XessD3D12InitParams, pTempBufferHeap) == 24);
const _: () = assert!(core::mem::offset_of!(XessD3D12InitParams, bufferHeapOffset) == 32);
const _: () = assert!(core::mem::offset_of!(XessD3D12InitParams, pTempTextureHeap) == 40);
const _: () = assert!(core::mem::offset_of!(XessD3D12InitParams, textureHeapOffset) == 48);
const _: () = assert!(core::mem::offset_of!(XessD3D12InitParams, pPipelineLibrary) == 56);
const _: () = assert!(core::mem::size_of::<XessD3D12ExecuteParams>() == 136);
const _: () = assert!(core::mem::offset_of!(XessD3D12ExecuteParams, jitterOffsetX) == 48);
const _: () = assert!(core::mem::offset_of!(XessD3D12ExecuteParams, exposureScale) == 56);
const _: () = assert!(core::mem::offset_of!(XessD3D12ExecuteParams, resetHistory) == 60);
const _: () = assert!(core::mem::offset_of!(XessD3D12ExecuteParams, inputWidth) == 64);
const _: () = assert!(core::mem::offset_of!(XessD3D12ExecuteParams, inputHeight) == 68);
const _: () = assert!(core::mem::offset_of!(XessD3D12ExecuteParams, inputColorBase) == 72);
const _: () = assert!(core::mem::offset_of!(XessD3D12ExecuteParams, inputMotionVectorBase) == 80);
const _: () = assert!(core::mem::offset_of!(XessD3D12ExecuteParams, inputDepthBase) == 88);
const _: () = assert!(core::mem::offset_of!(XessD3D12ExecuteParams, inputResponsiveMaskBase) == 96);
const _: () = assert!(core::mem::offset_of!(XessD3D12ExecuteParams, reserved0) == 104);
const _: () = assert!(core::mem::offset_of!(XessD3D12ExecuteParams, outputColorBase) == 112);
const _: () = assert!(core::mem::offset_of!(XessD3D12ExecuteParams, pDescriptorHeap) == 120);
const _: () = assert!(core::mem::offset_of!(XessD3D12ExecuteParams, descriptorHeapOffset) == 128);

// ---- the game's own XeSS (libxess_orig.dll) ----

type PfnCreateContext = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
type PfnInit = unsafe extern "system" fn(*mut c_void, *const XessD3D12InitParams) -> i32;
type PfnExecute = unsafe extern "system" fn(*mut c_void, *mut c_void, *const XessD3D12ExecuteParams) -> i32;
type PfnDestroy = unsafe extern "system" fn(*mut c_void) -> i32;
type PfnSetScale = unsafe extern "system" fn(*mut c_void, f32, f32) -> i32;
type PfnSetFloat = unsafe extern "system" fn(*mut c_void, f32) -> i32;

/// The exports of the game's own XeSS this proxy calls.
struct Original {
    create: PfnCreateContext,
    init: PfnInit,
    execute: PfnExecute,
    destroy: PfnDestroy,
    setVelocityScale: PfnSetScale,
    setJitterScale: PfnSetScale,
    setExposureMultiplier: PfnSetFloat,
    setMaxResponsiveMaskValue: PfnSetFloat,
}

// (the function pointers are the original DLL's: valid for the process' life, called under G_CTX's lock)
unsafe impl Send for Original {}
unsafe impl Sync for Original {}

/// Loaded once, on the first export.
static ORIG: OnceLock<Option<Original>> = OnceLock::new();

/// One entry of the game's own DLL by name (`None`: missing).
unsafe fn sym<T: Copy>(m: HMODULE, name: &str) -> Option<T> {
    let c = CString::new(name).ok()?;
    let f: unsafe extern "system" fn() -> isize = GetProcAddress(m, PCSTR(c.as_ptr() as *const u8))?;
    debug_assert_eq!(core::mem::size_of::<T>(), core::mem::size_of_val(&f));
    Some(core::mem::transmute_copy(&f))
}

/// `libxess_orig.dll` next to this DLL: every export taken, or none (the original's `load_original`).
fn load_original() -> Option<Original> {
    let path = format!("{}libxess_orig.dll", platform::dir());
    let cpath = match CString::new(path.clone()) {
        Ok(c) => c,
        Err(_) => return None,
    };
    let m = match unsafe { LoadLibraryA(PCSTR(cpath.as_ptr() as *const u8)) } {
        Ok(m) => m,
        Err(_) => {
            let e = unsafe { GetLastError() };
            vesta_log(&format!("cannot load {} (error {})\n", path, e.0));
            return None;
        }
    };
    let o = (|| -> Option<Original> {
        Some(Original {
            create: unsafe { sym(m, "xessD3D12CreateContext") }?,
            init: unsafe { sym(m, "xessD3D12Init") }?,
            execute: unsafe { sym(m, "xessD3D12Execute") }?,
            destroy: unsafe { sym(m, "xessDestroyContext") }?,
            setVelocityScale: unsafe { sym(m, "xessSetVelocityScale") }?,
            setJitterScale: unsafe { sym(m, "xessSetJitterScale") }?,
            setExposureMultiplier: unsafe { sym(m, "xessSetExposureMultiplier") }?,
            setMaxResponsiveMaskValue: unsafe { sym(m, "xessSetMaxResponsiveMaskValue") }?,
        })
    })();
    vesta_log(&format!("Intel's XeSS {}: {}\n", path, if o.is_some() { "loaded" } else { "missing exports" }));
    o
}

fn original() -> Option<&'static Original> {
    ORIG.get_or_init(load_original).as_ref()
}

// ---- the contexts ----

/// What Vesta SR keeps of each XeSS context (keyed by XeSS's own handle).
struct Ctx {
    device: *mut c_void,
    upscaler: Option<UpscalerD3D12>,
    init: XessD3D12InitParams,
    initialised: bool,
    velocityScale: [f32; 2],
    jitterScale: [f32; 2],
    exposureMultiplier: f32,
    maxResponsive: f32,
    useOurs: bool,
    /// (XeSS's history is stale after Vesta SR ran)
    resetReal: bool,
    /// (both: the game's XeSS on the output's right half, Vesta SR on the left)
    compare: bool,
    compareSet: bool,
    executes: u64,
}

// (every access is under G_CTX's lock, one call at a time, as the original's mutex: the game's
// resources and the upscaler's device stay on the game's threads)
unsafe impl Send for Ctx {}

impl Ctx {
    fn new(device: *mut c_void) -> Self {
        Self {
            device,
            upscaler: None,
            init: XessD3D12InitParams::default(),
            initialised: false,
            velocityScale: [1.0, 1.0],
            jitterScale: [1.0, 1.0],
            exposureMultiplier: 1.0,
            maxResponsive: 1.0,
            useOurs: true,
            resetReal: false,
            compare: false,
            compareSet: false,
            executes: 0,
        }
    }
}

/// `g_mu` and `g_ctx` in one: the lock is held for each export's whole call.
static G_CTX: OnceLock<Mutex<HashMap<usize, Box<Ctx>>>> = OnceLock::new();

fn ctxs() -> &'static Mutex<HashMap<usize, Box<Ctx>>> {
    G_CTX.get_or_init(|| Mutex::new(HashMap::new()))
}

// (the toggle and comparison keys' edges: one keyboard, one process)
static TOGGLE_DOWN: AtomicBool = AtomicBool::new(false);
static CMP_DOWN: AtomicBool = AtomicBool::new(false);
static FAILS: AtomicI32 = AtomicI32::new(0);

/// A resource's description, borrowed without touching its reference count (null: zeroed).
fn d3d_desc_of(p: *mut c_void) -> D3D12_RESOURCE_DESC {
    if p.is_null() {
        return D3D12_RESOURCE_DESC::default();
    }
    let r = ManuallyDrop::new(unsafe { ID3D12Resource::from_raw(p) });
    unsafe { r.GetDesc() }
}

fn log_res(name: &str, r: *mut c_void) {
    if r.is_null() {
        vesta_log(&format!("  {:<10} none\n", name));
        return;
    }
    let d = d3d_desc_of(r);
    vesta_log(&format!("  {:<10} {}x{} dxgi {}\n", name, d.Width, d.Height, d.Format.0));
}

/// XeSS's inputs as Vesta SR's (FSR 3.1's conventions): `None` - a resource missing.
fn frame_from_xess(c: &Ctx, cl: *mut c_void, e: &XessD3D12ExecuteParams) -> Option<VestaFrame> {
    let mut f = VestaFrame::default();
    f.cl = cl;
    let fl = c.init.initFlags;
    f.color.resource = e.pColorTexture;
    f.mv.resource = e.pVelocityTexture;
    f.depth.resource = e.pDepthTexture;
    f.output.resource = e.pOutputTexture;
    f.exposure.resource = if fl & XESS_INIT_FLAG_EXPOSURE_SCALE_TEXTURE != 0 {
        e.pExposureScaleTexture
    } else {
        core::ptr::null_mut()
    };
    f.reactive.resource = if fl & XESS_INIT_FLAG_RESPONSIVE_PIXEL_MASK != 0 {
        e.pResponsivePixelMaskTexture
    } else {
        core::ptr::null_mut()
    };
    if f.color.resource.is_null() || f.mv.resource.is_null() || f.output.resource.is_null() {
        return None;
    }
    // (XeSS's rule: every input in NON_PIXEL_SHADER_RESOURCE, the output in UNORDERED_ACCESS)
    f.color.state = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    f.depth.state = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    f.mv.state = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    f.exposure.state = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    f.reactive.state = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    f.output.state = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    // (the resources' formats from their descriptions, as the game made them)
    f.color.format = d3d_desc_of(f.color.resource).Format;
    f.depth.format = d3d_desc_of(f.depth.resource).Format;
    f.mv.format = d3d_desc_of(f.mv.resource).Format;
    f.output.format = d3d_desc_of(f.output.resource).Format;
    f.exposure.format = d3d_desc_of(f.exposure.resource).Format;
    f.reactive.format = d3d_desc_of(f.reactive.resource).Format;
    let cd = d3d_desc_of(f.color.resource);
    let od = d3d_desc_of(f.output.resource);
    f.rw = if e.inputWidth != 0 { e.inputWidth } else { cd.Width as u32 };
    f.rh = if e.inputHeight != 0 { e.inputHeight } else { cd.Height };
    f.ow = c.init.outputResolution.x;
    f.oh = c.init.outputResolution.y;
    if f.ow == 0 || f.oh == 0 {
        f.ow = od.Width as u32;
        f.oh = od.Height;
    }
    // (XeSS's jitter has FSR's sign)
    f.jitX = e.jitterOffsetX * c.jitterScale[0];
    f.jitY = e.jitterOffsetY * c.jitterScale[1];
    let hiRes = (fl & XESS_INIT_FLAG_HIGH_RES_MV) != 0;
    f.mvRes[0] = if hiRes { f.ow as f32 } else { f.rw as f32 };
    f.mvRes[1] = if hiRes { f.oh as f32 } else { f.rh as f32 };
    if fl & XESS_INIT_FLAG_USE_NDC_VELOCITY != 0 {
        // (NDC: 2 a width, y up)
        f.mvToUv[0] = 0.5 * c.velocityScale[0];
        f.mvToUv[1] = -0.5 * c.velocityScale[1];
    } else {
        // (pixels: the previous position = this one + mv)
        f.mvToUv[0] = c.velocityScale[0] / f.mvRes[0];
        f.mvToUv[1] = c.velocityScale[1] / f.mvRes[1];
    }
    f.jitteredMv = (fl & XESS_INIT_FLAG_JITTERED_MV) != 0;
    f.depthInverted = (fl & XESS_INIT_FLAG_INVERTED_DEPTH) != 0;
    f.hdr = (fl & XESS_INIT_FLAG_LDR_INPUT_COLOR) == 0;
    f.exposureMul = (if e.exposureScale > 0.0 { e.exposureScale } else { 1.0 }) * c.exposureMultiplier;
    f.reactiveMul = if c.maxResponsive > 0.0 { 1.0 / c.maxResponsive } else { 1.0 };
    f.reset = e.resetHistory != 0;
    Some(f)
}

fn bit(f: u32, m: u32) -> i32 {
    ((f & m) != 0) as i32
}

// ---- the exports (xess_api.h) ----

#[no_mangle]
pub unsafe extern "system" fn xessD3D12CreateContext(device: *mut c_void, ctx: *mut *mut c_void) -> i32 {
    platform::ensure_init();
    let Some(o) = original() else {
        return XESS_RESULT_ERROR_CANT_LOAD_LIBRARY;
    };
    let r = unsafe { (o.create)(device, ctx) };
    let handle = if ctx.is_null() { core::ptr::null_mut() } else { unsafe { *ctx } };
    vesta_log(&format!(
        "xessD3D12CreateContext: {}, context {:p}, device {:p}\n",
        r, handle, device
    ));
    if r >= XESS_RESULT_SUCCESS && !ctx.is_null() && !handle.is_null() {
        let mut map = ctxs().lock().unwrap();
        map.insert(handle as usize, Box::new(Ctx::new(device)));
    }
    r
}

#[no_mangle]
pub unsafe extern "system" fn xessD3D12Init(h: *mut c_void, p: *const XessD3D12InitParams) -> i32 {
    platform::ensure_init();
    let Some(o) = original() else {
        return XESS_RESULT_ERROR_CANT_LOAD_LIBRARY;
    };
    let r = unsafe { (o.init)(h, p) };
    let cfg = platform::config();
    let mut map = ctxs().lock().unwrap();
    let c = map.get_mut(&(h as usize));
    if !p.is_null() {
        let p = unsafe { &*p };
        let f = p.initFlags;
        vesta_log(&format!(
            "xessD3D12Init: {}, output {}x{}, quality {}, flags 0x{:x} (high-res mv {}, inverted depth {}, exposure texture {}, responsive mask {}, ndc velocity {}, external heap {}, ldr {}, jittered mv {}, auto exposure {})\n",
            r,
            p.outputResolution.x,
            p.outputResolution.y,
            p.qualitySetting,
            f,
            bit(f, XESS_INIT_FLAG_HIGH_RES_MV),
            bit(f, XESS_INIT_FLAG_INVERTED_DEPTH),
            bit(f, XESS_INIT_FLAG_EXPOSURE_SCALE_TEXTURE),
            bit(f, XESS_INIT_FLAG_RESPONSIVE_PIXEL_MASK),
            bit(f, XESS_INIT_FLAG_USE_NDC_VELOCITY),
            bit(f, XESS_INIT_FLAG_EXTERNAL_DESCRIPTOR_HEAP),
            bit(f, XESS_INIT_FLAG_LDR_INPUT_COLOR),
            bit(f, XESS_INIT_FLAG_JITTERED_MV),
            bit(f, XESS_INIT_FLAG_ENABLE_AUTOEXPOSURE)
        ));
    }
    if p.is_null() || !cfg.enabled {
        return r;
    }
    let Some(c) = c else {
        return r;
    };
    let p = unsafe { &*p };
    c.init = *p;
    c.initialised = true;
    if c.upscaler.is_none() {
        // (XeSS gives no flags at creation: the frame carries them per execute, from the init flags)
        let ci = VestaCreateInfo {
            flags: 0,
            maxRenderW: 0,
            maxRenderH: 0,
            maxUpscaleW: p.outputResolution.x,
            maxUpscaleH: p.outputResolution.y,
        };
        let s = platform::settings();
        let u = UpscalerD3D12::new(c.device, ci, &s);
        if u.ok() {
            c.upscaler = Some(u);
        } else {
            vesta_log("Vesta SR: pipelines failed, XeSS instead\n");
        }
    }
    c.useOurs = c.upscaler.is_some();
    vesta_log(&format!(
        "context {:p}: {}\n",
        h,
        if c.upscaler.is_some() { "Vesta SR (D3D12)" } else { "XeSS" }
    ));
    r
}

#[no_mangle]
pub unsafe extern "system" fn xessD3D12Execute(h: *mut c_void, cl: *mut c_void, e: *const XessD3D12ExecuteParams) -> i32 {
    platform::ensure_init();
    let Some(o) = original() else {
        return XESS_RESULT_ERROR_CANT_LOAD_LIBRARY;
    };
    let mut map = ctxs().lock().unwrap();
    let Some(c) = map.get_mut(&(h as usize)) else {
        return unsafe { (o.execute)(h, cl, e) };
    };
    if e.is_null() || !c.initialised {
        return unsafe { (o.execute)(h, cl, e) };
    }
    let e = unsafe { &*e };
    let cfg = platform::config();
    // (the toggle: a key press - the other upscaler from this frame on, its history started again)
    let now = cfg.toggleKey != 0 && platform::key_down(cfg.toggleKey);
    let was = TOGGLE_DOWN.swap(now, Ordering::SeqCst);
    let req = crate::overlay::REQ_TOGGLE.swap(0, Ordering::SeqCst) != 0; // (the menu's)
    let mut switched = false;
    if ((now && !was) || req) && c.upscaler.is_some() {
        c.useOurs = !c.useOurs;
        switched = true;
        if !c.useOurs {
            c.resetReal = true;
        }
        vesta_log(&format!(
            "toggle: {} from execute {}\n",
            if c.useOurs { "Vesta SR" } else { "the game's XeSS" },
            c.executes
        ));
    }
    // (the comparison (a key press, or compare=1): the game's XeSS draws the whole output first,
    // Vesta SR then its left half)
    if !c.compareSet {
        c.compare = cfg.compare && c.upscaler.is_some();
        c.compareSet = true;
        c.resetReal = c.compare;
    }
    let cnow = cfg.compareKey != 0 && platform::key_down(cfg.compareKey);
    let cwas = CMP_DOWN.swap(cnow, Ordering::SeqCst);
    let creq = crate::overlay::REQ_COMPARE.swap(0, Ordering::SeqCst) != 0;
    if ((cnow && !cwas) || creq) && c.upscaler.is_some() {
        c.compare = !c.compare;
        if c.compare {
            c.resetReal = true;
        }
        vesta_log(&format!(
            "comparison {} from execute {} (Vesta SR left, the game's XeSS right)\n",
            if c.compare { "on" } else { "off" },
            c.executes
        ));
    }
    if platform::poll_reload() {
        if let Some(u) = c.upscaler.as_mut() {
            u.set_settings(&platform::settings());
        }
    }
    if c.executes < cfg.logDispatches as i64 as u64 {
        vesta_log(&format!(
            "execute {}: input {}x{}, jitter {:.4} {:.4}, exposure scale {}, reset {}, bases color {},{} mv {},{} depth {},{} output {},{} heap {:p}; scales velocity {} {} jitter {} {}, exposure multiplier {}, max responsive {}\n",
            c.executes,
            e.inputWidth,
            e.inputHeight,
            e.jitterOffsetX,
            e.jitterOffsetY,
            fmt_g(e.exposureScale),
            e.resetHistory,
            e.inputColorBase.x,
            e.inputColorBase.y,
            e.inputMotionVectorBase.x,
            e.inputMotionVectorBase.y,
            e.inputDepthBase.x,
            e.inputDepthBase.y,
            e.outputColorBase.x,
            e.outputColorBase.y,
            e.pDescriptorHeap,
            fmt_g(c.velocityScale[0]),
            fmt_g(c.velocityScale[1]),
            fmt_g(c.jitterScale[0]),
            fmt_g(c.jitterScale[1]),
            fmt_g(c.exposureMultiplier),
            fmt_g(c.maxResponsive)
        ));
        log_res("color", e.pColorTexture);
        log_res("velocity", e.pVelocityTexture);
        log_res("depth", e.pDepthTexture);
        log_res("exposure", e.pExposureScaleTexture);
        log_res("responsive", e.pResponsivePixelMaskTexture);
        log_res("output", e.pOutputTexture);
    }
    c.executes += 1;
    let has = c.upscaler.is_some();
    platform::stats_update(
        2,
        e.inputWidth,
        e.inputHeight,
        c.init.outputResolution.x,
        c.init.outputResolution.y,
        c.useOurs && has,
        c.compare && has,
        has,
    );
    if c.useOurs && has {
        if let Some(fr) = frame_from_xess(c, cl, e) {
            if c.compare {
                // (the game's XeSS first, on the whole output: Vesta SR's left half then goes over it)
                let mut r = *e;
                if c.resetReal {
                    r.resetHistory = 1;
                    c.resetReal = false;
                }
                unsafe { (o.execute)(h, cl, &r) };
            }
            let u = c.upscaler.as_mut().unwrap();
            u.set_split(c.compare);
            if u.dispatch(&fr, switched) {
                let n = u.frames();
                if n == 1 || n % 3600 == 0 {
                    vesta_log(&format!("Vesta SR ran (frame {})\n", n));
                }
                return XESS_RESULT_SUCCESS;
            }
            let fails = FAILS.fetch_add(1, Ordering::SeqCst);
            if fails < 5 {
                vesta_log("Vesta SR could not run this execute: XeSS instead\n");
            }
        }
    }
    if c.resetReal {
        c.resetReal = false;
        let mut r = *e;
        r.resetHistory = 1;
        return unsafe { (o.execute)(h, cl, &r) };
    }
    unsafe { (o.execute)(h, cl, e) }
}

#[no_mangle]
pub unsafe extern "system" fn xessDestroyContext(h: *mut c_void) -> i32 {
    platform::ensure_init();
    let Some(o) = original() else {
        return XESS_RESULT_ERROR_CANT_LOAD_LIBRARY;
    };
    let mut map = ctxs().lock().unwrap();
    if let Some(c) = map.remove(&(h as usize)) {
        let n = c.upscaler.as_ref().map(|u| u.frames()).unwrap_or(0);
        vesta_log(&format!(
            "context {:p} destroyed after {} executes ({} Vesta SR)\n",
            h, c.executes, n
        ));
        drop(c);
    }
    unsafe { (o.destroy)(h) }
}

/// (the scales the game sets: kept for Vesta SR, then XeSS's own)
#[no_mangle]
pub unsafe extern "system" fn xessSetVelocityScale(h: *mut c_void, x: f32, y: f32) -> i32 {
    platform::ensure_init();
    let Some(o) = original() else {
        return XESS_RESULT_ERROR_CANT_LOAD_LIBRARY;
    };
    let mut map = ctxs().lock().unwrap();
    if let Some(c) = map.get_mut(&(h as usize)) {
        c.velocityScale[0] = x;
        c.velocityScale[1] = y;
    }
    vesta_log(&format!("xessSetVelocityScale {} {}\n", fmt_g(x), fmt_g(y)));
    unsafe { (o.setVelocityScale)(h, x, y) }
}

#[no_mangle]
pub unsafe extern "system" fn xessSetJitterScale(h: *mut c_void, x: f32, y: f32) -> i32 {
    platform::ensure_init();
    let Some(o) = original() else {
        return XESS_RESULT_ERROR_CANT_LOAD_LIBRARY;
    };
    let mut map = ctxs().lock().unwrap();
    if let Some(c) = map.get_mut(&(h as usize)) {
        c.jitterScale[0] = x;
        c.jitterScale[1] = y;
    }
    vesta_log(&format!("xessSetJitterScale {} {}\n", fmt_g(x), fmt_g(y)));
    unsafe { (o.setJitterScale)(h, x, y) }
}

#[no_mangle]
pub unsafe extern "system" fn xessSetExposureMultiplier(h: *mut c_void, m: f32) -> i32 {
    platform::ensure_init();
    let Some(o) = original() else {
        return XESS_RESULT_ERROR_CANT_LOAD_LIBRARY;
    };
    let mut map = ctxs().lock().unwrap();
    if let Some(c) = map.get_mut(&(h as usize)) {
        c.exposureMultiplier = m;
    }
    vesta_log(&format!("xessSetExposureMultiplier {}\n", fmt_g(m)));
    unsafe { (o.setExposureMultiplier)(h, m) }
}

#[no_mangle]
pub unsafe extern "system" fn xessSetMaxResponsiveMaskValue(h: *mut c_void, v: f32) -> i32 {
    platform::ensure_init();
    let Some(o) = original() else {
        return XESS_RESULT_ERROR_CANT_LOAD_LIBRARY;
    };
    let mut map = ctxs().lock().unwrap();
    if let Some(c) = map.get_mut(&(h as usize)) {
        c.maxResponsive = v;
    }
    vesta_log(&format!("xessSetMaxResponsiveMaskValue {}\n", fmt_g(v)));
    unsafe { (o.setMaxResponsiveMaskValue)(h, v) }
}
