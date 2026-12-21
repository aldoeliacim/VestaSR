//! Vesta SR as an NGX runtime on D3D11: the `NVSDK_NGX_D3D11_*` exports of `nvngx.dll` that run
//! DLSS (super sampling) - init, create, evaluate, release, shutdown - answered by Vesta SR
//! (`upscaler_d3d11.rs`). It is the same DLL as the FidelityFX API provider, shipped as `nvngx.dll`
//! for OptiScaler's custom DLSS folder (`custom\<name>\dlss\`): OptiScaler hands it the game's DLSS
//! parameters as they are, and Vesta SR then runs natively on the game's D3D11 device. NGX's
//! parameter objects (`GetParameters`, `AllocateParameters`...) are the caller's: Vesta SR only
//! reads the ones it is given.
//!
//! The ABI here is the part of NVIDIA NGX's that this DLL speaks: the result codes, the feature id,
//! the DLSS create flags, the parameter names and the parameter object's interface - in the order
//! and with the values the NGX runtime and its callers use (the interface's virtual functions in
//! declaration order: the vtable a caller built with MSVC expects).

use core::ffi::{c_char, c_void, CStr};
use core::mem::ManuallyDrop;
use core::ptr;
use core::sync::atomic::{AtomicI32, Ordering};
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext;

use crate::ffx;
use crate::log::vesta_log;
use crate::platform;
use crate::types::VestaCreateInfo;
use crate::upscaler_d3d11::{tex_desc, UpscalerD3D11, VestaFrame11};

// ---- the result codes, the feature id, the flags ----

/// `NVSDK_NGX_Result` (an `int` in the NGX header: the failures are `0xBAD00000 | n`).
pub type NgxResult = i32;

pub const NVSDK_NGX_RESULT_SUCCESS: NgxResult = 0x1;
pub const NVSDK_NGX_RESULT_FAIL: NgxResult = 0xBAD0_0000u32 as i32;
pub const NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED: NgxResult = NVSDK_NGX_RESULT_FAIL | 1;
pub const NVSDK_NGX_RESULT_FAIL_PLATFORM_ERROR: NgxResult = NVSDK_NGX_RESULT_FAIL | 2;
pub const NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_FOUND: NgxResult = NVSDK_NGX_RESULT_FAIL | 4;
pub const NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER: NgxResult = NVSDK_NGX_RESULT_FAIL | 5;
pub const NVSDK_NGX_RESULT_FAIL_NOT_INITIALIZED: NgxResult = NVSDK_NGX_RESULT_FAIL | 7;
pub const NVSDK_NGX_RESULT_FAIL_UNSUPPORTED_INPUT_FORMAT: NgxResult = NVSDK_NGX_RESULT_FAIL | 8;
pub const NVSDK_NGX_RESULT_FAIL_MISSING_INPUT: NgxResult = NVSDK_NGX_RESULT_FAIL | 10;
pub const NVSDK_NGX_RESULT_FAIL_UNABLE_TO_INITIALIZE_FEATURE: NgxResult = NVSDK_NGX_RESULT_FAIL | 11;

/// `NVSDK_NGX_Feature`
pub const NVSDK_NGX_FEATURE_SUPER_SAMPLING: i32 = 1;

/// `NVSDK_NGX_DLSS_Feature_Flags_*`
pub const NVSDK_NGX_DLSS_FEATURE_FLAGS_IS_HDR: u32 = 1 << 0;
pub const NVSDK_NGX_DLSS_FEATURE_FLAGS_MV_LOW_RES: u32 = 1 << 1;
pub const NVSDK_NGX_DLSS_FEATURE_FLAGS_MV_JITTERED: u32 = 1 << 2;
pub const NVSDK_NGX_DLSS_FEATURE_FLAGS_DEPTH_INVERTED: u32 = 1 << 3;
pub const NVSDK_NGX_DLSS_FEATURE_FLAGS_DO_SHARPENING: u32 = 1 << 5;
pub const NVSDK_NGX_DLSS_FEATURE_FLAGS_AUTO_EXPOSURE: u32 = 1 << 6;

/// `NVSDK_NGX_FeatureSupportResult_Supported`
pub const NVSDK_NGX_FEATURE_SUPPORT_RESULT_SUPPORTED: i32 = 0;

// ---- the ABI structs ----

/// `NVSDK_NGX_Handle`: the caller holds the pointer this is the first member of.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct NgxHandle {
    pub Id: u32,
}

/// `NVSDK_NGX_FeatureDiscoveryInfo` (only the fields Vesta SR fills).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct NgxFeatureDiscoveryInfo {
    pub SDKVersion: u32,
    pub FeatureID: i32,
}

/// `NVSDK_NGX_FeatureRequirement`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NgxFeatureRequirement {
    pub FeatureSupported: i32,
    pub MinHWArchitecture: u32,
    pub MinOSVersion: [c_char; 255],
}

/// `PFN_NVSDK_NGX_ProgressCallback` (the NGX header declares it `__cdecl`; on x64 that is
/// `system`'s calling convention). Vesta SR never calls it.
pub type NgxProgressCallback = Option<unsafe extern "system" fn(f32, *mut bool)>;

/// `NVSDK_NGX_Parameter`'s virtual functions, in declaration order: eight `Set` overloads, eight
/// `Get` overloads, `Reset`.
#[repr(C)]
pub struct NgxParameterVtbl {
    pub SetU64: unsafe extern "system" fn(*mut NgxParameter, *const c_char, u64),
    pub SetF32: unsafe extern "system" fn(*mut NgxParameter, *const c_char, f32),
    pub SetF64: unsafe extern "system" fn(*mut NgxParameter, *const c_char, f64),
    pub SetU32: unsafe extern "system" fn(*mut NgxParameter, *const c_char, u32),
    pub SetI32: unsafe extern "system" fn(*mut NgxParameter, *const c_char, i32),
    pub SetRes11: unsafe extern "system" fn(*mut NgxParameter, *const c_char, *mut c_void),
    pub SetRes12: unsafe extern "system" fn(*mut NgxParameter, *const c_char, *mut c_void),
    pub SetPtr: unsafe extern "system" fn(*mut NgxParameter, *const c_char, *mut c_void),
    pub GetU64: unsafe extern "system" fn(*const NgxParameter, *const c_char, *mut u64) -> NgxResult,
    pub GetF32: unsafe extern "system" fn(*const NgxParameter, *const c_char, *mut f32) -> NgxResult,
    pub GetF64: unsafe extern "system" fn(*const NgxParameter, *const c_char, *mut f64) -> NgxResult,
    pub GetU32: unsafe extern "system" fn(*const NgxParameter, *const c_char, *mut u32) -> NgxResult,
    pub GetI32: unsafe extern "system" fn(*const NgxParameter, *const c_char, *mut i32) -> NgxResult,
    pub GetRes11: unsafe extern "system" fn(*const NgxParameter, *const c_char, *mut *mut c_void) -> NgxResult,
    pub GetRes12: unsafe extern "system" fn(*const NgxParameter, *const c_char, *mut *mut c_void) -> NgxResult,
    pub GetPtr: unsafe extern "system" fn(*const NgxParameter, *const c_char, *mut *mut c_void) -> NgxResult,
    pub Reset: unsafe extern "system" fn(*mut NgxParameter),
}

/// `NVSDK_NGX_Parameter`: the parameter object's interface (the caller's object; Vesta SR reads it
/// through its vtable).
#[repr(C)]
pub struct NgxParameter {
    pub vtbl: *const NgxParameterVtbl,
}

// the parameter names a DLSS (super sampling) feature is created and evaluated with

const NGX_WIDTH: &CStr = c"Width";
const NGX_HEIGHT: &CStr = c"Height";
const NGX_OUT_WIDTH: &CStr = c"OutWidth";
const NGX_OUT_HEIGHT: &CStr = c"OutHeight";
const NGX_SHARPNESS: &CStr = c"Sharpness";
const NGX_COLOR: &CStr = c"Color";
const NGX_OUTPUT: &CStr = c"Output";
const NGX_DEPTH: &CStr = c"Depth";
const NGX_MOTION_VECTORS: &CStr = c"MotionVectors";
const NGX_EXPOSURE_TEXTURE: &CStr = c"ExposureTexture";
const NGX_RESET: &CStr = c"Reset";
const NGX_MV_SCALE_X: &CStr = c"MV.Scale.X";
const NGX_MV_SCALE_Y: &CStr = c"MV.Scale.Y";
const NGX_JITTER_OFFSET_X: &CStr = c"Jitter.Offset.X";
const NGX_JITTER_OFFSET_Y: &CStr = c"Jitter.Offset.Y";
const NGX_DLSS_FEATURE_CREATE_FLAGS: &CStr = c"DLSS.Feature.Create.Flags";
const NGX_DLSS_PRE_EXPOSURE: &CStr = c"DLSS.Pre.Exposure";
const NGX_DLSS_EXPOSURE_SCALE: &CStr = c"DLSS.Exposure.Scale";
const NGX_DLSS_RENDER_SUBRECT_WIDTH: &CStr = c"DLSS.Render.Subrect.Dimensions.Width";
const NGX_DLSS_RENDER_SUBRECT_HEIGHT: &CStr = c"DLSS.Render.Subrect.Dimensions.Height";
const NGX_DLSS_INPUT_COLOR_SUBRECT_BASE_X: &CStr = c"DLSS.Input.Color.Subrect.Base.X";
const NGX_DLSS_INPUT_COLOR_SUBRECT_BASE_Y: &CStr = c"DLSS.Input.Color.Subrect.Base.Y";
const NGX_DLSS_OUTPUT_SUBRECT_BASE_X: &CStr = c"DLSS.Output.Subrect.Base.X";
const NGX_DLSS_OUTPUT_SUBRECT_BASE_Y: &CStr = c"DLSS.Output.Subrect.Base.Y";
/// (OptiScaler's: the game's FSR reactive mask, when its inputs came from FSR)
const NGX_FSR_REACTIVE: &CStr = c"FSR.reactive";

// ---- the parameter object's reads ----

/// `p->Get(name, ID3D11Resource **)`, falling back to `p->Get(name, void **)`.
unsafe fn get_res(p: *const NgxParameter, name: &CStr) -> *mut c_void {
    let vt = &*(*p).vtbl;
    let mut r: *mut c_void = ptr::null_mut();
    if (vt.GetRes11)(p, name.as_ptr(), &mut r) != NVSDK_NGX_RESULT_SUCCESS || r.is_null() {
        let mut v: *mut c_void = ptr::null_mut();
        r = if (vt.GetPtr)(p, name.as_ptr(), &mut v) == NVSDK_NGX_RESULT_SUCCESS { v } else { ptr::null_mut() };
    }
    r
}

/// `p->Get(name, unsigned int *)`, falling back to `p->Get(name, int *)`.
unsafe fn get_u(p: *const NgxParameter, name: &CStr, def: u32) -> u32 {
    let vt = &*(*p).vtbl;
    let mut u: u32 = 0;
    if (vt.GetU32)(p, name.as_ptr(), &mut u) == NVSDK_NGX_RESULT_SUCCESS {
        return u;
    }
    let mut i: i32 = 0;
    if (vt.GetI32)(p, name.as_ptr(), &mut i) == NVSDK_NGX_RESULT_SUCCESS {
        i as u32
    } else {
        def
    }
}

/// `p->Get(name, float *)`.
unsafe fn get_f(p: *const NgxParameter, name: &CStr, def: f32) -> f32 {
    let vt = &*(*p).vtbl;
    let mut f: f32 = 0.0;
    if (vt.GetF32)(p, name.as_ptr(), &mut f) == NVSDK_NGX_RESULT_SUCCESS {
        f
    } else {
        def
    }
}

fn fmt_ptr<T>(p: *const T) -> String {
    if p.is_null() {
        "(nil)".to_string()
    } else {
        format!("0x{:x}", p as usize)
    }
}

/// The game's resource: `"  %-10s none"` or its description, as the log's lines show it.
fn log_res(name: &str, r: *mut c_void) {
    if r.is_null() {
        vesta_log(&format!("  {:<10} none\n", name));
        return;
    }
    let d = tex_desc(r);
    vesta_log(&format!(
        "  {:<10} {}x{} dxgi {}, bind 0x{:x}\n",
        name, d.Width, d.Height, d.Format.0, d.BindFlags
    ));
}

// ---- the features ----

/// A created DLSS (super sampling) feature: Vesta SR's D3D11 upscaler and what the NGX calls gave it.
#[repr(C)]
struct Feature {
    /// (first: the `NVSDK_NGX_Handle *` the caller holds is this Feature's address)
    handle: NgxHandle,
    upscaler: *mut UpscalerD3D11,
    ci: VestaCreateInfo,
    ngx_flags: u32,
    evaluations: u64,
    last_sharp: f32,
    last_rw: u32,
    last_rh: u32,
    last_ow: u32,
    last_oh: u32,
    size_logs: u32,
    subrect_logged: bool,
}

struct State {
    /// (the inits not shut down yet)
    inits: i32,
    features: HashSet<usize>,
    next_id: u32,
}

static G: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    G.get_or_init(|| Mutex::new(State { inits: 0, features: HashSet::new(), next_id: 1 }))
}

/// The feature for a handle the caller holds (the handle is the Feature's address), if it is one of
/// ours and still alive.
fn find(st: &State, h: *const NgxHandle) -> Option<*mut Feature> {
    if h.is_null() {
        return None;
    }
    let f = h as *mut Feature;
    if st.features.contains(&(f as usize)) {
        Some(f)
    } else {
        None
    }
}

/// This DLL in OptiScaler's custom provider folder: the sharpness the evaluation carries is its
/// slider's.
fn from_optiscaler() -> bool {
    let d = platform::dir().to_ascii_lowercase();
    d.contains("\\custom\\")
}

fn init(how: &str, dev: *mut c_void) -> NgxResult {
    let mut st = state().lock().unwrap();
    if dev.is_null() {
        return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
    }
    st.inits += 1;
    vesta_log(&format!("NGX D3D11 init ({}), device {}\n", how, fmt_ptr(dev)));
    NVSDK_NGX_RESULT_SUCCESS
}

fn shutdown() -> NgxResult {
    let mut st = state().lock().unwrap();
    if st.inits > 0 {
        st.inits -= 1;
    }
    vesta_log(&format!("NGX D3D11 shutdown ({} features still alive)\n", st.features.len()));
    NVSDK_NGX_RESULT_SUCCESS
}

// ---- the exports: NVSDK_NGX_D3D11_* ----

#[no_mangle]
pub unsafe extern "system" fn NVSDK_NGX_D3D11_Init(
    _app_id: u64,
    _app_name: *const u16,
    dev: *mut c_void,
    _application_id: *const c_void,
    _flags: i32,
) -> NgxResult {
    platform::ensure_init();
    init("app id", dev)
}

#[no_mangle]
pub unsafe extern "system" fn NVSDK_NGX_D3D11_Init_Ext(
    _app_id: u64,
    _app_name: *const u16,
    dev: *mut c_void,
    _flags: i32,
    _application_id: *const c_void,
) -> NgxResult {
    platform::ensure_init();
    init("app id, ext", dev)
}

#[no_mangle]
pub unsafe extern "system" fn NVSDK_NGX_D3D11_Init_ProjectID(
    _project_id: *const c_char,
    _project_id_length: i32,
    _engine_type: *const c_char,
    _engine_version: *const u16,
    dev: *mut c_void,
    _flags: i32,
    _application_id: *const c_void,
) -> NgxResult {
    platform::ensure_init();
    init("project id", dev)
}

#[no_mangle]
pub unsafe extern "system" fn NVSDK_NGX_D3D11_Shutdown() -> NgxResult {
    platform::ensure_init();
    shutdown()
}

#[no_mangle]
pub unsafe extern "system" fn NVSDK_NGX_D3D11_Shutdown1(_dev: *mut c_void, remaining: *mut u32) -> NgxResult {
    platform::ensure_init();
    let r = shutdown();
    if !remaining.is_null() {
        *remaining = state().lock().unwrap().inits as u32;
    }
    r
}

#[no_mangle]
pub unsafe extern "system" fn NVSDK_NGX_D3D11_GetFeatureRequirements(
    _adapter: *mut c_void,
    info: *const NgxFeatureDiscoveryInfo,
    out: *mut NgxFeatureRequirement,
) -> NgxResult {
    platform::ensure_init();
    if info.is_null() || out.is_null() {
        return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
    }
    if (*info).FeatureID != NVSDK_NGX_FEATURE_SUPER_SAMPLING {
        return NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED;
    }
    (*out).FeatureSupported = NVSDK_NGX_FEATURE_SUPPORT_RESULT_SUPPORTED;
    (*out).MinHWArchitecture = 0;
    // (strcpy_s(out->MinOSVersion, "10.0.10240.16384"))
    let v = b"10.0.10240.16384";
    for i in 0..255usize {
        (*out).MinOSVersion[i] = if i < v.len() { v[i] as c_char } else { 0 };
    }
    NVSDK_NGX_RESULT_SUCCESS
}

#[no_mangle]
pub unsafe extern "system" fn NVSDK_NGX_D3D11_GetScratchBufferSize(
    _feature: i32,
    _p: *const NgxParameter,
    size: *mut usize,
) -> NgxResult {
    platform::ensure_init();
    if !size.is_null() {
        *size = 0; // (Vesta SR makes its own textures)
    }
    NVSDK_NGX_RESULT_SUCCESS
}

#[no_mangle]
pub unsafe extern "system" fn NVSDK_NGX_D3D11_CreateFeature(
    ctx: *mut c_void,
    id: i32,
    p: *const NgxParameter,
    out: *mut *mut NgxHandle,
) -> NgxResult {
    platform::ensure_init();
    let mut st = state().lock().unwrap();
    if ctx.is_null() || p.is_null() || out.is_null() {
        return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
    }
    if id != NVSDK_NGX_FEATURE_SUPER_SAMPLING {
        vesta_log(&format!("NGX: feature {} is not Vesta SR's (super sampling only)\n", id));
        return NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED;
    }
    if !platform::config().enabled {
        vesta_log("NGX: vesta.ini's enabled=0 - no feature\n");
        return NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED;
    }
    let ctx = ManuallyDrop::new(ID3D11DeviceContext::from_raw(ctx));
    let dev = match unsafe { ctx.GetDevice() } {
        Ok(d) => d,
        Err(_) => return NVSDK_NGX_RESULT_FAIL_PLATFORM_ERROR,
    };
    if dev.as_raw().is_null() {
        return NVSDK_NGX_RESULT_FAIL_PLATFORM_ERROR;
    }
    let ngx_flags = get_u(p, NGX_DLSS_FEATURE_CREATE_FLAGS, 0);
    let rw = get_u(p, NGX_WIDTH, 0);
    let rh = get_u(p, NGX_HEIGHT, 0);
    let ow = get_u(p, NGX_OUT_WIDTH, 0);
    let oh = get_u(p, NGX_OUT_HEIGHT, 0);
    // (DLSS's flags as FSR 3.1's, which VestaCreateInfo carries)
    let mut fl: u32 = 0;
    if ngx_flags & NVSDK_NGX_DLSS_FEATURE_FLAGS_IS_HDR != 0 {
        fl |= ffx::FFX_UPSCALE_ENABLE_HIGH_DYNAMIC_RANGE;
    }
    if ngx_flags & NVSDK_NGX_DLSS_FEATURE_FLAGS_MV_LOW_RES == 0 {
        fl |= ffx::FFX_UPSCALE_ENABLE_DISPLAY_RESOLUTION_MOTION_VECTORS;
    }
    if ngx_flags & NVSDK_NGX_DLSS_FEATURE_FLAGS_MV_JITTERED != 0 {
        fl |= ffx::FFX_UPSCALE_ENABLE_MOTION_VECTORS_JITTER_CANCELLATION;
    }
    if ngx_flags & NVSDK_NGX_DLSS_FEATURE_FLAGS_DEPTH_INVERTED != 0 {
        fl |= ffx::FFX_UPSCALE_ENABLE_DEPTH_INVERTED;
    }
    if ngx_flags & NVSDK_NGX_DLSS_FEATURE_FLAGS_AUTO_EXPOSURE != 0 {
        fl |= ffx::FFX_UPSCALE_ENABLE_AUTO_EXPOSURE;
    }
    let ci = VestaCreateInfo { flags: fl, maxRenderW: rw, maxRenderH: rh, maxUpscaleW: ow, maxUpscaleH: oh };
    vesta_log(&format!(
        "NGX feature: DLSS flags 0x{:x} (hdr {}, low-res mv {}, jittered mv {}, depth inverted {}, sharpening {}, auto exposure {}), render {}x{}, output {}x{}, device {}\n",
        ngx_flags,
        ((ngx_flags & NVSDK_NGX_DLSS_FEATURE_FLAGS_IS_HDR) != 0) as i32,
        ((ngx_flags & NVSDK_NGX_DLSS_FEATURE_FLAGS_MV_LOW_RES) != 0) as i32,
        ((ngx_flags & NVSDK_NGX_DLSS_FEATURE_FLAGS_MV_JITTERED) != 0) as i32,
        ((ngx_flags & NVSDK_NGX_DLSS_FEATURE_FLAGS_DEPTH_INVERTED) != 0) as i32,
        ((ngx_flags & NVSDK_NGX_DLSS_FEATURE_FLAGS_DO_SHARPENING) != 0) as i32,
        ((ngx_flags & NVSDK_NGX_DLSS_FEATURE_FLAGS_AUTO_EXPOSURE) != 0) as i32,
        rw, rh, ow, oh,
        fmt_ptr(dev.as_raw())
    ));
    let up = UpscalerD3D11::new(dev.as_raw(), ci, &platform::settings());
    // (the upscaler holds a reference of its own: `dev` goes out of scope here, as the original's
    // Release)
    if !up.ok() {
        vesta_log("Vesta SR (D3D11): setup failed\n");
        return NVSDK_NGX_RESULT_FAIL_UNABLE_TO_INITIALIZE_FEATURE;
    }
    crate::overlay::install_window();
    let handle_id = st.next_id;
    st.next_id += 1;
    let f = Box::into_raw(Box::new(Feature {
        handle: NgxHandle { Id: handle_id },
        upscaler: Box::into_raw(Box::new(up)),
        ci,
        ngx_flags,
        evaluations: 0,
        last_sharp: -1.0,
        last_rw: 0,
        last_rh: 0,
        last_ow: 0,
        last_oh: 0,
        size_logs: 0,
        subrect_logged: false,
    }));
    st.features.insert(f as usize);
    *out = &mut (*f).handle;
    vesta_log(&format!("NGX feature {}: Vesta SR (D3D11)\n", handle_id));
    NVSDK_NGX_RESULT_SUCCESS
}

#[no_mangle]
pub unsafe extern "system" fn NVSDK_NGX_D3D11_ReleaseFeature(h: *mut NgxHandle) -> NgxResult {
    platform::ensure_init();
    let mut st = state().lock().unwrap();
    let Some(f) = find(&st, h) else { return NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_FOUND };
    let (id, evals, frames) = {
        let feat = &*f;
        (feat.handle.Id, feat.evaluations, (*feat.upscaler).frames())
    };
    vesta_log(&format!(
        "NGX feature {} released after {} evaluations ({} Vesta SR)\n",
        id, evals, frames
    ));
    st.features.remove(&(f as usize));
    let feat = Box::from_raw(f);
    drop(Box::from_raw(feat.upscaler));
    drop(feat);
    NVSDK_NGX_RESULT_SUCCESS
}

#[no_mangle]
pub unsafe extern "system" fn NVSDK_NGX_D3D11_EvaluateFeature(
    ctx: *mut c_void,
    h: *const NgxHandle,
    p: *const NgxParameter,
    _cb: NgxProgressCallback,
) -> NgxResult {
    platform::ensure_init();
    let st = state().lock().unwrap();
    let Some(fp) = find(&st, h) else { return NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_FOUND };
    if ctx.is_null() || p.is_null() {
        return NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER;
    }
    let f = &mut *fp;
    let mut fr = VestaFrame11::default();
    fr.cl = ctx;
    fr.color = get_res(p, NGX_COLOR);
    fr.depth = get_res(p, NGX_DEPTH);
    fr.mv = get_res(p, NGX_MOTION_VECTORS);
    fr.output = get_res(p, NGX_OUTPUT);
    fr.exposure = get_res(p, NGX_EXPOSURE_TEXTURE);
    fr.reactive = get_res(p, NGX_FSR_REACTIVE);
    if fr.color.is_null() || fr.mv.is_null() || fr.output.is_null() {
        static LOGGED: AtomicI32 = AtomicI32::new(0);
        if LOGGED.fetch_add(1, Ordering::Relaxed) < 5 {
            vesta_log(&format!(
                "NGX evaluate: missing input (colour {}, motion vectors {}, output {})\n",
                fmt_ptr(fr.color),
                fmt_ptr(fr.mv),
                fmt_ptr(fr.output)
            ));
        }
        return NVSDK_NGX_RESULT_FAIL_MISSING_INPUT;
    }
    // the sizes: the render subrect's, else the feature's (as created, or as the parameters hold
    // now); the output's the feature's, else the output texture's
    let od = tex_desc(fr.output);
    fr.rw = get_u(p, NGX_DLSS_RENDER_SUBRECT_WIDTH, 0);
    fr.rh = get_u(p, NGX_DLSS_RENDER_SUBRECT_HEIGHT, 0);
    if fr.rw == 0 || fr.rh == 0 {
        fr.rw = get_u(p, NGX_WIDTH, f.ci.maxRenderW);
        fr.rh = get_u(p, NGX_HEIGHT, f.ci.maxRenderH);
    }
    fr.ow = get_u(p, NGX_OUT_WIDTH, f.ci.maxUpscaleW);
    fr.oh = get_u(p, NGX_OUT_HEIGHT, f.ci.maxUpscaleH);
    if fr.ow == 0 || fr.oh == 0 {
        fr.ow = od.Width;
        fr.oh = od.Height;
    }
    if !f.subrect_logged
        && (get_u(p, NGX_DLSS_INPUT_COLOR_SUBRECT_BASE_X, 0) != 0
            || get_u(p, NGX_DLSS_INPUT_COLOR_SUBRECT_BASE_Y, 0) != 0
            || get_u(p, NGX_DLSS_OUTPUT_SUBRECT_BASE_X, 0) != 0
            || get_u(p, NGX_DLSS_OUTPUT_SUBRECT_BASE_Y, 0) != 0)
    {
        vesta_log("NGX evaluate: the inputs or the output start away from 0, 0 (subrect bases) - Vesta SR reads and writes from 0, 0\n");
        f.subrect_logged = true;
    }
    // (DLSS's conventions are FSR's: the jitter in render pixels, the vectors x their scale in pixels
    // of their resolution)
    fr.jitX = get_f(p, NGX_JITTER_OFFSET_X, 0.0);
    fr.jitY = get_f(p, NGX_JITTER_OFFSET_Y, 0.0);
    let display_mv = (f.ci.flags & ffx::FFX_UPSCALE_ENABLE_DISPLAY_RESOLUTION_MOTION_VECTORS) != 0;
    fr.mvRes[0] = if display_mv { fr.ow as f32 } else { fr.rw as f32 };
    fr.mvRes[1] = if display_mv { fr.oh as f32 } else { fr.rh as f32 };
    let sx = get_f(p, NGX_MV_SCALE_X, 1.0);
    let sy = get_f(p, NGX_MV_SCALE_Y, 1.0);
    fr.mvToUv[0] = sx / fr.mvRes[0];
    fr.mvToUv[1] = sy / fr.mvRes[1];
    fr.jitteredMv = (f.ci.flags & ffx::FFX_UPSCALE_ENABLE_MOTION_VECTORS_JITTER_CANCELLATION) != 0;
    fr.depthInverted = (f.ci.flags & ffx::FFX_UPSCALE_ENABLE_DEPTH_INVERTED) != 0;
    fr.hdr = (f.ci.flags & ffx::FFX_UPSCALE_ENABLE_HIGH_DYNAMIC_RANGE) != 0;
    fr.autoExposure = (f.ci.flags & ffx::FFX_UPSCALE_ENABLE_AUTO_EXPOSURE) != 0;
    let pe = get_f(p, NGX_DLSS_PRE_EXPOSURE, 1.0);
    let es = get_f(p, NGX_DLSS_EXPOSURE_SCALE, 1.0);
    fr.preExposure = if pe > 0.0 { pe } else { 1.0 };
    fr.exposureMul = if es > 0.0 { es } else { 1.0 };
    fr.reset = get_u(p, NGX_RESET, 0) != 0;

    // the settings: vesta.ini's (the reload key reads it again), the sharpness the evaluation's when
    // it comes from the user (OptiScaler's slider: 0 there is "no sharpening", so vesta.ini's is
    // kept)
    platform::poll_reload();
    let mut s = platform::settings();
    let cfg = platform::config();
    platform::stats().lock().unwrap().fsrFrameWeight = -1.0;
    let gs = cfg.gameSharpness > 0 || (cfg.gameSharpness < 0 && from_optiscaler());
    let sharp = get_f(p, NGX_SHARPNESS, 0.0);
    if gs && sharp > 0.0 {
        s.sharpness = if sharp > 1.0 { 1.0 } else { sharp };
    }
    if s.sharpness != f.last_sharp {
        vesta_log(&format!(
            "settings: sharpness {}{}, frame weight {}\n",
            platform::fmt_g(s.sharpness),
            if gs && sharp > 0.0 { " (the evaluation's)" } else { "" },
            platform::fmt_g(s.frameWeight)
        ));
        f.last_sharp = s.sharpness;
    }
    (*f.upscaler).set_settings(&s);

    let sizes = fr.rw != f.last_rw || fr.rh != f.last_rh || fr.ow != f.last_ow || fr.oh != f.last_oh;
    f.last_rw = fr.rw;
    f.last_rh = fr.rh;
    f.last_ow = fr.ow;
    f.last_oh = fr.oh;
    let mut size_log = false;
    if sizes {
        let n = f.size_logs;
        f.size_logs = f.size_logs.wrapping_add(1);
        size_log = n < 32;
    }
    let log_dispatches = cfg.logDispatches as i64 as u64;
    if f.evaluations < log_dispatches || size_log {
        vesta_log(&format!(
            "evaluate {}: render {}x{} -> {}x{}, jitter {:.4} {:.4}, mv scale {:.2} {:.2}, reset {}, sharpness {:.2}, pre-exposure {}, exposure scale {}, context {}\n",
            f.evaluations,
            fr.rw, fr.rh, fr.ow, fr.oh,
            fr.jitX, fr.jitY, sx, sy,
            fr.reset as i32,
            sharp,
            platform::fmt_g(pe),
            platform::fmt_g(es),
            fmt_ptr(ctx)
        ));
        log_res("color", fr.color);
        log_res("depth", fr.depth);
        log_res("motion", fr.mv);
        log_res("exposure", fr.exposure);
        log_res("reactive", fr.reactive);
        log_res("output", fr.output);
    }
    f.evaluations += 1;
    crate::overlay::tick();
    platform::stats_update(3, fr.rw, fr.rh, fr.ow, fr.oh, true, false, false);
    if !(*f.upscaler).dispatch(&fr, false) {
        static FAILS: AtomicI32 = AtomicI32::new(0);
        if FAILS.fetch_add(1, Ordering::Relaxed) < 5 {
            vesta_log("Vesta SR (D3D11) could not run this evaluation\n");
        }
        return NVSDK_NGX_RESULT_FAIL;
    }
    let n = (*f.upscaler).frames();
    if n == 1 || n % 3600 == 0 {
        vesta_log(&format!("Vesta SR ran (frame {}, D3D11)\n", n));
    }
    NVSDK_NGX_RESULT_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_codes_match_the_ngx_header() {
        assert_eq!(NVSDK_NGX_RESULT_SUCCESS, 0x1);
        assert_eq!(NVSDK_NGX_RESULT_FAIL, 0xBAD0_0000u32 as i32);
        assert_eq!(NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_SUPPORTED, NVSDK_NGX_RESULT_FAIL | 1);
        assert_eq!(NVSDK_NGX_RESULT_FAIL_PLATFORM_ERROR, NVSDK_NGX_RESULT_FAIL | 2);
        assert_eq!(NVSDK_NGX_RESULT_FAIL_FEATURE_NOT_FOUND, NVSDK_NGX_RESULT_FAIL | 4);
        assert_eq!(NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER, NVSDK_NGX_RESULT_FAIL | 5);
        assert_eq!(NVSDK_NGX_RESULT_FAIL_NOT_INITIALIZED, NVSDK_NGX_RESULT_FAIL | 7);
        assert_eq!(NVSDK_NGX_RESULT_FAIL_UNSUPPORTED_INPUT_FORMAT, NVSDK_NGX_RESULT_FAIL | 8);
        assert_eq!(NVSDK_NGX_RESULT_FAIL_MISSING_INPUT, NVSDK_NGX_RESULT_FAIL | 10);
        assert_eq!(NVSDK_NGX_RESULT_FAIL_UNABLE_TO_INITIALIZE_FEATURE, NVSDK_NGX_RESULT_FAIL | 11);
    }

    #[test]
    fn the_feature_handle_is_the_feature_address() {
        // (the caller holds an `NVSDK_NGX_Handle *`; the handle is the first member of Feature)
        assert_eq!(core::mem::offset_of!(Feature, handle), 0);
        assert_eq!(core::mem::offset_of!(NgxParameter, vtbl), 0);
        assert_eq!(core::mem::size_of::<NgxHandle>(), 4);
        assert_eq!(core::mem::size_of::<NgxFeatureDiscoveryInfo>(), 8);
    }

    #[test]
    fn the_parameter_vtable_is_in_declaration_order() {
        // (the vtable a caller built with MSVC: the eight Set overloads at 0 - 7, the eight Get
        // overloads at 8 - 15, Reset at 16)
        let sz = core::mem::size_of::<usize>();
        assert_eq!(core::mem::size_of::<NgxParameterVtbl>(), 17 * sz);
        assert_eq!(core::mem::offset_of!(NgxParameterVtbl, SetU64), 0);
        assert_eq!(core::mem::offset_of!(NgxParameterVtbl, SetPtr), 7 * sz);
        assert_eq!(core::mem::offset_of!(NgxParameterVtbl, GetU64), 8 * sz);
        assert_eq!(core::mem::offset_of!(NgxParameterVtbl, GetF32), 9 * sz);
        assert_eq!(core::mem::offset_of!(NgxParameterVtbl, GetU32), 11 * sz);
        assert_eq!(core::mem::offset_of!(NgxParameterVtbl, GetI32), 12 * sz);
        assert_eq!(core::mem::offset_of!(NgxParameterVtbl, GetRes11), 13 * sz);
        assert_eq!(core::mem::offset_of!(NgxParameterVtbl, GetPtr), 15 * sz);
        assert_eq!(core::mem::offset_of!(NgxParameterVtbl, Reset), 16 * sz);
    }

    // a parameter object's overloads, as the caller implements them (the vtable above)

    fn is_named(name: *const c_char, what: &[u8]) -> bool {
        unsafe { CStr::from_ptr(name).to_bytes() == what }
    }
    unsafe extern "system" fn vt_set_u64(_: *mut NgxParameter, _: *const c_char, _: u64) {}
    unsafe extern "system" fn vt_set_f32(_: *mut NgxParameter, _: *const c_char, _: f32) {}
    unsafe extern "system" fn vt_set_f64(_: *mut NgxParameter, _: *const c_char, _: f64) {}
    unsafe extern "system" fn vt_set_u32(_: *mut NgxParameter, _: *const c_char, _: u32) {}
    unsafe extern "system" fn vt_set_i32(_: *mut NgxParameter, _: *const c_char, _: i32) {}
    unsafe extern "system" fn vt_set_ptr(_: *mut NgxParameter, _: *const c_char, _: *mut c_void) {}
    unsafe extern "system" fn vt_get_u64(_: *const NgxParameter, _: *const c_char, _: *mut u64) -> NgxResult {
        NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
    }
    unsafe extern "system" fn vt_get_f32(_: *const NgxParameter, _: *const c_char, _: *mut f32) -> NgxResult {
        NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
    }
    unsafe extern "system" fn vt_get_f64(_: *const NgxParameter, _: *const c_char, _: *mut f64) -> NgxResult {
        NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
    }
    unsafe extern "system" fn vt_get_u32(_: *const NgxParameter, name: *const c_char, out: *mut u32) -> NgxResult {
        if is_named(name, b"Width") {
            *out = 1920;
            NVSDK_NGX_RESULT_SUCCESS
        } else {
            NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
        }
    }
    unsafe extern "system" fn vt_get_i32(_: *const NgxParameter, _: *const c_char, out: *mut i32) -> NgxResult {
        *out = -3;
        NVSDK_NGX_RESULT_SUCCESS
    }
    unsafe extern "system" fn vt_get_res11(_: *const NgxParameter, _: *const c_char, _: *mut *mut c_void) -> NgxResult {
        NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
    }
    unsafe extern "system" fn vt_get_res12(_: *const NgxParameter, _: *const c_char, _: *mut *mut c_void) -> NgxResult {
        NVSDK_NGX_RESULT_FAIL_INVALID_PARAMETER
    }
    unsafe extern "system" fn vt_get_ptr(_: *const NgxParameter, _: *const c_char, out: *mut *mut c_void) -> NgxResult {
        *out = 0x1234 as *mut c_void;
        NVSDK_NGX_RESULT_SUCCESS
    }
    unsafe extern "system" fn vt_reset(_: *mut NgxParameter) {}

    static VT: NgxParameterVtbl = NgxParameterVtbl {
        SetU64: vt_set_u64,
        SetF32: vt_set_f32,
        SetF64: vt_set_f64,
        SetU32: vt_set_u32,
        SetI32: vt_set_i32,
        SetRes11: vt_set_ptr,
        SetRes12: vt_set_ptr,
        SetPtr: vt_set_ptr,
        GetU64: vt_get_u64,
        GetF32: vt_get_f32,
        GetF64: vt_get_f64,
        GetU32: vt_get_u32,
        GetI32: vt_get_i32,
        GetRes11: vt_get_res11,
        GetRes12: vt_get_res12,
        GetPtr: vt_get_ptr,
        Reset: vt_reset,
    };

    #[test]
    fn the_parameter_reads_hit_the_overloads_the_header_order_gives() {
        let p = NgxParameter { vtbl: &VT as *const _ };
        unsafe {
            // (unsigned int first, then int)
            assert_eq!(get_u(&p, c"Width", 0), 1920);
            assert_eq!(get_u(&p, c"Height", 7), (-3i32) as u32);
            // (no float: the default)
            assert_eq!(get_f(&p, c"Sharpness", 0.25), 0.25);
            // (no ID3D11Resource **: void **)
            assert_eq!(get_res(&p, c"Color") as usize, 0x1234);
        }
    }
}
