//! Vesta SR on D3D11: the convert, motion, upscale and sharpening passes of the D3D12 upscaler,
//! compiled to SM 5.0 and run on the game's device context. Feature level 11_0 is all it needs: at
//! most 5 UAVs a pass, no typed UAV loads (every pass writes its UAVs and reads its inputs as
//! shader resources), the shaders FP32. The context's compute stage bindings Vesta SR touches are
//! put back as they were after each upscale. Vesta Relight (the AO / GI) is D3D12's and Vulkan's.
//!
//! There is no fxc at build time here: the HLSL is embedded as source (`shaders/*.hlsl`) and
//! compiled at run time with `D3DCompile`, the same variants and defines the offline build used
//! (`cs_5_0`, `convert`, `motion`, `upscale`, `upscale` with `ANTI_SHIMMER=1`, `upscale` with
//! `FUSED_MOTION=1`, `upscale` with `FUSED_MOTION=1` + `ANTI_SHIMMER=1`, `sharpen`).

use core::ffi::{c_void, CStr};
use core::mem::{size_of, ManuallyDrop};
use core::ptr;
use std::sync::atomic::{AtomicI32, Ordering};

use windows::core::{Interface, PCSTR};
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCompile, D3DCOMPILE_OPTIMIZATION_LEVEL3};
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, ID3DInclude, ID3DInclude_Impl, D3D_FEATURE_LEVEL_11_0, D3D_INCLUDE_TYPE, D3D_SRV_DIMENSION_TEXTURE2D,
    D3D_SHADER_MACRO,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;

use crate::constants::{vesta_fill_constants, VestaConstants};
use crate::frame::{float_format_dxgi, view_format};
use crate::log::vesta_log;
use crate::settings::VestaSettings;
use crate::types::{VestaCreateInfo, VestaFrameVk};

// ---- the embedded HLSL: the shader sources and the headers they include ----

const HLSL_COMMON: &str = include_str!("../shaders/common.hlsli");
const HLSL_MOTION_CORE: &str = include_str!("../shaders/motion_core.hlsli");
const HLSL_CONVERT: &str = include_str!("../shaders/convert.hlsl");
const HLSL_MOTION: &str = include_str!("../shaders/motion.hlsl");
const HLSL_UPSCALE: &str = include_str!("../shaders/upscale.hlsl");
const HLSL_SHARPEN: &str = include_str!("../shaders/sharpen.hlsl");

/// The headers `#include "..."` in the passes resolves (`D3DCompile`'s include handler).
static HLSL_FILES: &[(&str, &str)] = &[
    ("common.hlsli", HLSL_COMMON),
    ("motion_core.hlsli", HLSL_MOTION_CORE),
];

/// The include handler: the headers above, from memory (there is no shader directory at run time).
struct HlslIncludes(&'static [(&'static str, &'static str)]);

impl ID3DInclude_Impl for HlslIncludes {
    fn Open(
        &self,
        _includetype: D3D_INCLUDE_TYPE,
        pfilename: &PCSTR,
        _pparentdata: *const c_void,
        ppdata: *mut *mut c_void,
        pbytes: *mut u32,
    ) -> windows::core::Result<()> {
        let name = unsafe { pfilename.to_string() }.unwrap_or_default();
        for (n, src) in self.0 {
            if *n == name {
                unsafe {
                    *ppdata = src.as_ptr() as *mut c_void;
                    *pbytes = src.len() as u32;
                }
                return Ok(());
            }
        }
        Err(windows::core::Error::new(
            windows::Win32::Foundation::E_FAIL,
            format!("include not found: {}", name),
        ))
    }

    fn Close(&self, _pdata: *const c_void) -> windows::core::Result<()> {
        Ok(())
    }
}

// ---- the pass sizes ----

/// (t8, t9, u3: the 1x upscale's motion pass; t10, u4: the temporal clip box)
const K_SRVS: usize = 11;
const K_UAVS: usize = 5;
/// (the upscale's group: upscale.hlsl GX, GY)
const K_UP_GX: u32 = 16;
const K_UP_GY: u32 = 8;
const K_CB_SIZE: u32 = ((size_of::<VestaConstants>() + 15) & !15) as u32;

const X: DXGI_FORMAT = DXGI_FORMAT_UNKNOWN;
const F16: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;

/// One upscale on D3D11: the game's resources, and the same numbers as the D3D12 frame.
///
/// The resources are the game's (`ID3D11Resource *`): borrowed for the upscale only, never AddRef'd
/// nor Release'd. Their formats and sizes are read from their `D3D11_TEXTURE2D_DESC`s, as the
/// original does: the colour, motion vectors and output must be 2D textures.
#[derive(Clone, Copy, Debug)]
pub struct VestaFrame11 {
    /// `ID3D11DeviceContext *`
    pub cl: *mut c_void,
    /// `ID3D11Resource *`
    pub color: *mut c_void,
    pub depth: *mut c_void,
    pub mv: *mut c_void,
    pub exposure: *mut c_void,
    pub reactive: *mut c_void,
    pub output: *mut c_void,
    pub rw: u32,
    pub rh: u32,
    pub ow: u32,
    pub oh: u32,
    /// (FSR's convention: the sample at p + 0.5 stands for p + 0.5 - jitter, render px)
    pub jitX: f32,
    pub jitY: f32,
    /// the previous uv = uv + mv x mvToUv
    pub mvToUv: [f32; 2],
    /// the motion vectors' resolution over the image (render or output size)
    pub mvRes: [f32; 2],
    pub jitteredMv: bool,
    pub depthInverted: bool,
    pub hdr: bool,
    /// x the exposure texture (or alone), for the encoding
    pub exposureMul: f32,
    pub preExposure: f32,
    /// (the camera: unknown on D3D11's NGX - 0.1 m assumed)
    pub zNear: f32,
    pub metersPerUnit: f32,
    /// x the reactive mask
    pub reactiveMul: f32,
    pub reset: bool,
    /// (the game asked for it: measured by the convert pass when it gives no exposure)
    pub autoExposure: bool,
}

impl Default for VestaFrame11 {
    fn default() -> Self {
        Self {
            cl: core::ptr::null_mut(),
            color: core::ptr::null_mut(),
            depth: core::ptr::null_mut(),
            mv: core::ptr::null_mut(),
            exposure: core::ptr::null_mut(),
            reactive: core::ptr::null_mut(),
            output: core::ptr::null_mut(),
            rw: 0,
            rh: 0,
            ow: 0,
            oh: 0,
            jitX: 0.0,
            jitY: 0.0,
            mvToUv: [0.0, 0.0],
            mvRes: [0.0, 0.0],
            jitteredMv: false,
            depthInverted: false,
            hdr: true,
            exposureMul: 1.0,
            preExposure: 1.0,
            zNear: 0.0,
            metersPerUnit: 0.0,
            reactiveMul: 1.0,
            reset: false,
            autoExposure: false,
        }
    }
}

/// The upscale's constants' frame side as the shared fill takes them (`VestaFrameVk` is the same
/// description, whichever backend's frame).
fn vk_frame(fr: &VestaFrame11) -> VestaFrameVk {
    let mut v = VestaFrameVk::default();
    v.rw = fr.rw;
    v.rh = fr.rh;
    v.ow = fr.ow;
    v.oh = fr.oh;
    v.jitX = fr.jitX;
    v.jitY = fr.jitY;
    v.mvToUv = fr.mvToUv;
    v.mvRes = fr.mvRes;
    v.jitteredMv = fr.jitteredMv;
    v.depthInverted = fr.depthInverted;
    v.hdr = fr.hdr;
    v.exposureMul = fr.exposureMul;
    v.preExposure = fr.preExposure;
    v.reactiveMul = fr.reactiveMul;
    v.metersPerUnit = fr.metersPerUnit;
    v.zNear = fr.zNear;
    v.reset = fr.reset;
    v
}

/// One of the upscaler's own textures (the original's `Tex`): the texture and its views.
#[derive(Default)]
struct Tex {
    /// (held for its lifetime: the views keep it alive on D3D11's side, and it is released here)
    #[allow(dead_code)]
    res: Option<ID3D11Texture2D>,
    srv: Option<ID3D11ShaderResourceView>,
    uav: Option<ID3D11UnorderedAccessView>,
    fmt: DXGI_FORMAT,
    w: u32,
    h: u32,
}

/// The passes' GPU time (the menu's graph): a disjoint query and two timestamps a frame into a ring,
/// read `K_TIME_RING` frames later.
const K_TIME_RING: usize = 8;

struct Times {
    disjoint: Option<ID3D11Query>,
    start: Option<ID3D11Query>,
    end: Option<ID3D11Query>,
    frame: u64,
}

impl Default for Times {
    fn default() -> Self {
        Self { disjoint: None, start: None, end: None, frame: u64::MAX }
    }
}

/// A borrowed `ID3D11Resource *`: the game's resources are not ours to AddRef or Release.
#[derive(Clone, Copy)]
struct Res(*mut c_void);

impl Res {
    /// The interface for a call, wrapped in `ManuallyDrop`: the reference is neither counted nor
    /// released.
    fn md(self) -> ManuallyDrop<ID3D11Resource> {
        ManuallyDrop::new(unsafe { ID3D11Resource::from_raw(self.0) })
    }
}

/// A resource's `D3D11_TEXTURE2D_DESC` (the original's `tex_format`, which hands the description
/// back): a null resource, or one that is no 2D texture, gives a zeroed description.
pub(crate) fn tex_desc(r: *mut c_void) -> D3D11_TEXTURE2D_DESC {
    let mut d = D3D11_TEXTURE2D_DESC::default();
    if !r.is_null() {
        let res = ManuallyDrop::new(unsafe { ID3D11Resource::from_raw(r) });
        if let Ok(t) = res.cast::<ID3D11Texture2D>() {
            unsafe { t.GetDesc(&mut d) };
        }
    }
    d
}

/// An object's pointer as the `ID3D11Resource` the device's and context's calls take (borrowed: not
/// AddRef'd, not released).
fn res_of<T: Interface>(t: &T) -> ManuallyDrop<ID3D11Resource> {
    ManuallyDrop::new(unsafe { ID3D11Resource::from_raw(t.as_raw()) })
}

/// A query's pointer as the `ID3D11Asynchronous` the context's calls take (borrowed).
fn async_of(q: &ID3D11Query) -> ManuallyDrop<ID3D11Asynchronous> {
    ManuallyDrop::new(unsafe { ID3D11Asynchronous::from_raw(q.as_raw()) })
}

/// Compiles one compute shader from the embedded source, with the defines given (`cs_5_0`, `main`,
/// `/O3`). The error messages are logged.
fn compile_shader(
    dev: &ID3D11Device,
    label: &str,
    src: &'static str,
    name: &'static CStr,
    defines: &[(&'static CStr, &'static CStr)],
) -> Option<ID3D11ComputeShader> {
    let mut macros: Vec<D3D_SHADER_MACRO> = defines
        .iter()
        .map(|(n, v)| D3D_SHADER_MACRO {
            Name: PCSTR::from_raw(n.as_ptr() as *const u8),
            Definition: PCSTR::from_raw(v.as_ptr() as *const u8),
        })
        .collect();
    macros.push(D3D_SHADER_MACRO { Name: PCSTR::null(), Definition: PCSTR::null() });

    let includes = HlslIncludes(HLSL_FILES);
    let inc = ID3DInclude::new(&includes);
    let mut blob: Option<ID3DBlob> = None;
    let mut err: Option<ID3DBlob> = None;
    let r = unsafe {
        D3DCompile(
            src.as_ptr() as *const c_void,
            src.len(),
            PCSTR::from_raw(name.as_ptr() as *const u8),
            Some(macros.as_ptr()),
            Some(&*inc),
            PCSTR::from_raw(b"main\0".as_ptr()),
            PCSTR::from_raw(b"cs_5_0\0".as_ptr()),
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut blob,
            Some(&mut err as *mut Option<ID3DBlob>),
        )
    };
    if let Err(e) = r {
        let mut msg = String::new();
        if let Some(eb) = err.as_ref() {
            let (p, n) = unsafe { (eb.GetBufferPointer() as *const u8, eb.GetBufferSize()) };
            let bytes = unsafe { core::slice::from_raw_parts(p, n) };
            msg = String::from_utf8_lossy(bytes).into_owned();
        }
        vesta_log(&format!(
            "D3D11 D3DCompile({}) 0x{:08x}: {}\n",
            label,
            e.code().0 as u32,
            msg.trim_end()
        ));
        return None;
    }
    let blob = blob?;
    let code = unsafe {
        core::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize())
    };
    let mut cs: Option<ID3D11ComputeShader> = None;
    if let Err(e) = unsafe { dev.CreateComputeShader(code, None::<&ID3D11ClassLinkage>, Some(&mut cs)) } {
        vesta_log(&format!("D3D11 CreateComputeShader({}) 0x{:08x}\n", label, e.code().0 as u32));
        return None;
    }
    cs
}

/// The compute stage's bindings Vesta SR uses, as the game left them.
struct SavedCs {
    cs: Option<ID3D11ComputeShader>,
    cb: Option<ID3D11Buffer>,
    samp: Option<ID3D11SamplerState>,
    srv: [Option<ID3D11ShaderResourceView>; K_SRVS],
    uav: [Option<ID3D11UnorderedAccessView>; K_UAVS],
}

impl SavedCs {
    fn save(c: &ID3D11DeviceContext) -> Self {
        let mut s = SavedCs {
            cs: None,
            cb: None,
            samp: None,
            srv: Default::default(),
            uav: Default::default(),
        };
        unsafe {
            c.CSGetShader(&mut s.cs as *mut _, None, None);
            c.CSGetConstantBuffers(0, Some(core::slice::from_mut(&mut s.cb)));
            c.CSGetSamplers(0, Some(core::slice::from_mut(&mut s.samp)));
            c.CSGetShaderResources(0, Some(&mut s.srv));
            c.CSGetUnorderedAccessViews(0, Some(&mut s.uav));
        }
        s
    }

    fn restore(self, c: &ID3D11DeviceContext) {
        unsafe {
            let none: [Option<ID3D11UnorderedAccessView>; K_UAVS] = Default::default();
            c.CSSetUnorderedAccessViews(0, K_UAVS as u32, Some(none.as_ptr()), None);
            c.CSSetShaderResources(0, Some(&self.srv));
            // (-1: append / counter offsets as they were)
            let keep: [u32; K_UAVS] = [!0u32; K_UAVS];
            c.CSSetUnorderedAccessViews(0, K_UAVS as u32, Some(self.uav.as_ptr()), Some(keep.as_ptr()));
            c.CSSetShader(self.cs.as_ref(), None);
            c.CSSetConstantBuffers(0, Some(core::slice::from_ref(&self.cb)));
            c.CSSetSamplers(0, Some(core::slice::from_ref(&self.samp)));
        }
        // (released here, as the original does after putting the bindings back)
    }
}

/// One pass: the UAVs first (what the last pass wrote leaves its UAV slot before it is read), then
/// the shader resources, then the shader, then the dispatch.
unsafe fn run(
    ctx: &ID3D11DeviceContext,
    cs: Option<&ID3D11ComputeShader>,
    s: &[Option<ID3D11ShaderResourceView>],
    u: &[Option<ID3D11UnorderedAccessView>],
    gx: u32,
    gy: u32,
) {
    let Some(cs) = cs else { return };
    ctx.CSSetUnorderedAccessViews(0, K_UAVS as u32, Some(u.as_ptr()), None);
    ctx.CSSetShaderResources(0, Some(s));
    ctx.CSSetShader(cs, None);
    ctx.Dispatch(gx, gy, 1);
}

/// One of the upscaler's textures, with its views (the original's `makeTex`). False: the texture or
/// its views could not be made (the original drops the texture in that case).
fn make_tex(dev: &ID3D11Device, t: &mut Tex, w: u32, h: u32, f: DXGI_FORMAT) -> bool {
    let td = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: f,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32 | D3D11_BIND_UNORDERED_ACCESS.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut res: Option<ID3D11Texture2D> = None;
    if let Err(e) = unsafe { dev.CreateTexture2D(&td, None, Some(&mut res)) } {
        vesta_log(&format!(
            "D3D11 CreateTexture2D {}x{} fmt {} 0x{:08x}\n",
            w, h, f.0, e.code().0 as u32
        ));
        return false;
    }
    let mut srv: Option<ID3D11ShaderResourceView> = None;
    let mut uav: Option<ID3D11UnorderedAccessView> = None;
    let mut hr: Result<(), windows::core::Error> = Ok(());
    if let Some(r) = res.as_ref() {
        let rr = res_of(r);
        hr = unsafe { dev.CreateShaderResourceView(&*rr, None, Some(&mut srv)) };
        if hr.is_ok() {
            hr = unsafe { dev.CreateUnorderedAccessView(&*rr, None, Some(&mut uav)) };
        }
    }
    if let Err(e) = hr {
        vesta_log(&format!(
            "D3D11 views of a {}x{} fmt {} texture 0x{:08x}\n",
            w, h, f.0, e.code().0 as u32
        ));
        *t = Tex::default();
        return false;
    }
    *t = Tex { res, srv, uav, fmt: f, w, h };
    true
}

/// The D3D11 upscaler (the original's D3D11 upscaler).
pub struct UpscalerD3D11 {
    dev: Option<ID3D11Device>,
    /// (what the context was created with - D3D11's passes read only the frame's numbers)
    #[allow(dead_code)]
    ci: VestaCreateInfo,
    s: VestaSettings,
    ok: bool,
    cs_convert: Option<ID3D11ComputeShader>,
    cs_motion: Option<ID3D11ComputeShader>,
    cs_upscale: Option<ID3D11ComputeShader>,
    cs_upscale_as: Option<ID3D11ComputeShader>,
    cs_sharpen: Option<ID3D11ComputeShader>,
    /// (1x, the motion pass fused in: [anti-shimmer]; null: the motion pass)
    cs_upscale_fm: [Option<ID3D11ComputeShader>; 2],
    cb: Option<ID3D11Buffer>,
    sampler: Option<ID3D11SamplerState>,
    mda: [Tex; 2],
    hist: [Tex; 2],
    aux: [Tex; 2],
    stab: [Tex; 2],
    change1: Tex,
    expo: [Tex; 2],
    /// (the temporal clip box's luma moments)
    mom: [Tex; 2],
    /// the game's output last checked (`output_writable`): its format, whether it is bound for
    /// unordered access, and the verdict
    out_fmt: DXGI_FORMAT,
    out_uav: bool,
    out_ok: bool,
    /// (logged: a float colour without the HDR flag)
    hdr_from_format: bool,
    split: bool,
    cur: i32,
    tex_valid: bool,
    frames: u64,
    prev_jit: [f32; 2],
    times: [Times; K_TIME_RING],
}

impl UpscalerD3D11 {
    /// Builds the upscaler for a D3D11 device (the original's D3D11 upscaler constructor). `device`
    /// is the game's `ID3D11Device *`: the upscaler takes a reference of its own.
    pub fn new(device: *mut c_void, ci: VestaCreateInfo, s: &VestaSettings) -> Self {
        let dev = if device.is_null() {
            None
        } else {
            Some((*ManuallyDrop::new(unsafe { ID3D11Device::from_raw(device) })).clone())
        };
        let mut u = Self {
            dev,
            ci,
            s: s.clone(),
            ok: false,
            cs_convert: None,
            cs_motion: None,
            cs_upscale: None,
            cs_upscale_as: None,
            cs_sharpen: None,
            cs_upscale_fm: [None, None],
            cb: None,
            sampler: None,
            mda: [Tex::default(), Tex::default()],
            hist: [Tex::default(), Tex::default()],
            aux: [Tex::default(), Tex::default()],
            stab: [Tex::default(), Tex::default()],
            change1: Tex::default(),
            expo: [Tex::default(), Tex::default()],
            mom: [Tex::default(), Tex::default()],
            out_fmt: X,
            out_uav: false,
            out_ok: false,
            hdr_from_format: false,
            split: false,
            cur: 0,
            tex_valid: false,
            frames: 0,
            prev_jit: [0.0, 0.0],
            times: core::array::from_fn(|_| Times::default()),
        };
        u.ok = u.init();
        u
    }

    pub fn ok(&self) -> bool {
        self.ok
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    pub fn set_settings(&mut self, s: &VestaSettings) {
        self.s = s.clone();
    }

    /// The comparison: the output's right half left to what the game's own upscaler wrote there
    /// first.
    pub fn set_split(&mut self, on: bool) {
        self.split = on;
    }

    /// The shaders (compiled at run time), the constants' buffer, the sampler and the GPU-time
    /// queries (the original's `init`).
    fn init(&mut self) -> bool {
        let Some(dev) = self.dev.clone() else { return false };
        let fl = unsafe { dev.GetFeatureLevel() };
        if fl.0 < D3D_FEATURE_LEVEL_11_0.0 {
            vesta_log(&format!("D3D11: feature level 0x{:x} - Vesta SR needs 11_0\n", fl.0));
            return false;
        }
        self.cs_convert = compile_shader(&dev, "convert", HLSL_CONVERT, c"convert.hlsl", &[]);
        if self.cs_convert.is_none() {
            return false;
        }
        self.cs_motion = compile_shader(&dev, "motion", HLSL_MOTION, c"motion.hlsl", &[]);
        if self.cs_motion.is_none() {
            return false;
        }
        self.cs_upscale = compile_shader(&dev, "upscale", HLSL_UPSCALE, c"upscale.hlsl", &[]);
        if self.cs_upscale.is_none() {
            return false;
        }
        self.cs_upscale_as =
            compile_shader(&dev, "upscale (anti-shimmer)", HLSL_UPSCALE, c"upscale.hlsl", &[(c"ANTI_SHIMMER", c"1")]);
        if self.cs_upscale_as.is_none() {
            return false;
        }
        self.cs_sharpen = compile_shader(&dev, "sharpen", HLSL_SHARPEN, c"sharpen.hlsl", &[]);
        if self.cs_sharpen.is_none() {
            return false;
        }
        // (the 1x variants: optional - where one fails, the motion pass as at other ratios)
        self.cs_upscale_fm[0] = compile_shader(
            &dev,
            "upscale (1x, fused motion)",
            HLSL_UPSCALE,
            c"upscale.hlsl",
            &[(c"FUSED_MOTION", c"1")],
        );
        self.cs_upscale_fm[1] = compile_shader(
            &dev,
            "upscale (1x, fused motion, anti-shimmer)",
            HLSL_UPSCALE,
            c"upscale.hlsl",
            &[(c"FUSED_MOTION", c"1"), (c"ANTI_SHIMMER", c"1")],
        );
        let bd = D3D11_BUFFER_DESC {
            ByteWidth: K_CB_SIZE,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut cb: Option<ID3D11Buffer> = None;
        if let Err(e) = unsafe { dev.CreateBuffer(&bd, None, Some(&mut cb)) } {
            vesta_log(&format!("D3D11 CreateBuffer (constants) 0x{:08x}\n", e.code().0 as u32));
            return false;
        }
        self.cb = cb;
        let sd = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            MaxLOD: D3D11_FLOAT32_MAX,
            ..Default::default()
        };
        let mut sampler: Option<ID3D11SamplerState> = None;
        if let Err(e) = unsafe { dev.CreateSamplerState(&sd, Some(&mut sampler)) } {
            vesta_log(&format!("D3D11 CreateSamplerState 0x{:08x}\n", e.code().0 as u32));
            return false;
        }
        self.sampler = sampler;
        let dq = D3D11_QUERY_DESC { Query: D3D11_QUERY_TIMESTAMP_DISJOINT, MiscFlags: 0 };
        let tq = D3D11_QUERY_DESC { Query: D3D11_QUERY_TIMESTAMP, MiscFlags: 0 };
        for t in self.times.iter_mut() {
            let ok = unsafe { dev.CreateQuery(&dq, Some(&mut t.disjoint as *mut _)) }.is_ok()
                && unsafe { dev.CreateQuery(&tq, Some(&mut t.start as *mut _)) }.is_ok()
                && unsafe { dev.CreateQuery(&tq, Some(&mut t.end as *mut _)) }.is_ok();
            if !ok {
                t.disjoint = None;
                t.start = None;
                t.end = None;
            }
        }
        if let Ok(dx) = dev.cast::<IDXGIDevice>() {
            if let Ok(ad) = unsafe { dx.GetAdapter() } {
                if let Ok(desc) = unsafe { ad.GetDesc() } {
                    let n = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
                    let name = String::from_utf16_lossy(&desc.Description[..n]);
                    vesta_log(&format!(
                        "GPU: {} (vendor 0x{:04x}), D3D11 feature level 0x{:x}\n",
                        name, desc.VendorId, fl.0
                    ));
                }
            }
        }
        true
    }

    /// Drops all the upscaler's textures (the history starts again).
    fn release_textures(&mut self) {
        self.mda = [Tex::default(), Tex::default()];
        self.hist = [Tex::default(), Tex::default()];
        self.aux = [Tex::default(), Tex::default()];
        self.stab = [Tex::default(), Tex::default()];
        self.mom = [Tex::default(), Tex::default()];
        self.expo = [Tex::default(), Tex::default()];
        self.change1 = Tex::default();
        self.tex_valid = false;
    }

    /// Makes the upscaler's textures when their sizes or formats changed (the original's
    /// `ensureTextures`). False: they could not be made; `made`: a new set - the history starts
    /// again.
    fn ensure_textures(
        &mut self,
        rw: u32,
        rh: u32,
        ow: u32,
        oh: u32,
        hf: DXGI_FORMAT,
        sf: DXGI_FORMAT,
        made: &mut bool,
    ) -> bool {
        *made = false;
        if self.tex_valid
            && self.mda[0].w == rw
            && self.mda[0].h == rh
            && self.hist[0].w == ow
            && self.hist[0].h == oh
            && self.hist[0].fmt == hf
            && self.stab[0].fmt == sf
        {
            return true;
        }
        *made = true;
        self.release_textures(); // (D3D11 keeps a texture alive while the GPU still uses it)
        let Some(dev) = self.dev.clone() else { return false };
        let ok = make_tex(&dev, &mut self.mda[0], rw, rh, F16)
            && make_tex(&dev, &mut self.mda[1], rw, rh, F16)
            && make_tex(&dev, &mut self.hist[0], ow, oh, hf)
            && make_tex(&dev, &mut self.hist[1], ow, oh, hf)
            && make_tex(&dev, &mut self.aux[0], rw, rh, DXGI_FORMAT_R8G8B8A8_UNORM)
            && make_tex(&dev, &mut self.aux[1], rw, rh, DXGI_FORMAT_R8G8B8A8_UNORM)
            && make_tex(&dev, &mut self.stab[0], ow, oh, sf)
            && make_tex(&dev, &mut self.stab[1], ow, oh, sf)
            && make_tex(&dev, &mut self.mom[0], ow, oh, DXGI_FORMAT_R16G16_FLOAT)
            && make_tex(&dev, &mut self.mom[1], ow, oh, DXGI_FORMAT_R16G16_FLOAT)
            && make_tex(&dev, &mut self.change1, 1, 1, DXGI_FORMAT_R16_FLOAT)
            && make_tex(&dev, &mut self.expo[0], 1, 1, DXGI_FORMAT_R32_FLOAT)
            && make_tex(&dev, &mut self.expo[1], 1, 1, DXGI_FORMAT_R32_FLOAT);
        if !ok {
            self.release_textures();
            return false;
        }
        self.tex_valid = true;
        vesta_log(&format!(
            "textures: render {}x{}, output {}x{}, history {} (D3D11)\n",
            rw,
            rh,
            ow,
            oh,
            if hf == DXGI_FORMAT_R10G10B10A2_UNORM { "RGB10A2" } else { "RGBA16F" }
        ));
        true
    }

    /// The game's output takes the result as a typed UAV store in its own format: it must be bound
    /// for unordered access, and the driver must take typed stores in that format. Checked and
    /// logged once per format (the original's `outputWritable`).
    fn output_writable(&mut self, od: &D3D11_TEXTURE2D_DESC) -> bool {
        let uav = (od.BindFlags & D3D11_BIND_UNORDERED_ACCESS.0 as u32) != 0;
        if od.Format == self.out_fmt && uav == self.out_uav {
            return self.out_ok;
        }
        self.out_fmt = od.Format;
        self.out_uav = uav;
        let Some(dev) = self.dev.clone() else { return false };
        let mut fs = D3D11_FEATURE_DATA_FORMAT_SUPPORT2 { InFormat: view_format(od.Format, true), OutFormatSupport2: 0 };
        let mut store = false;
        if let Ok(s1) = unsafe { dev.CheckFormatSupport(fs.InFormat) } {
            store = (s1 & D3D11_FORMAT_SUPPORT_TYPED_UNORDERED_ACCESS_VIEW.0 as u32) != 0
                && unsafe {
                    dev.CheckFeatureSupport(
                        D3D11_FEATURE_FORMAT_SUPPORT2,
                        &mut fs as *mut _ as *mut c_void,
                        size_of::<D3D11_FEATURE_DATA_FORMAT_SUPPORT2>() as u32,
                    )
                }
                .is_ok()
                && (fs.OutFormatSupport2 & D3D11_FORMAT_SUPPORT2_UAV_TYPED_STORE.0 as u32) != 0;
        }
        self.out_ok = uav && store;
        vesta_log(&format!(
            "output: dxgi {}, {}, typed UAV stores {}{}\n",
            od.Format.0,
            if uav { "bound for unordered access" } else { "NOT bound for unordered access" },
            if store { "supported" } else { "NOT reported supported" },
            if self.out_ok { "" } else { " - Vesta SR does not write it" }
        ));
        self.out_ok
    }

    /// The ring slot written `K_TIME_RING` frames ago, if the GPU is done with it (never waited for).
    fn read_times(&mut self, imm: &ID3D11DeviceContext) {
        let t = &self.times[(self.frames % K_TIME_RING as u64) as usize];
        if t.disjoint.is_none() || t.frame == u64::MAX {
            return;
        }
        let (Some(dq), Some(sq), Some(eq)) = (t.disjoint.as_ref(), t.start.as_ref(), t.end.as_ref()) else { return };
        let flag = D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32;
        let rd = |q: &ID3D11Query, p: *mut c_void, n: u32| -> bool {
            let a = async_of(q);
            unsafe { imm.GetData(&*a, Some(p), n, flag) }.is_ok()
        };
        let mut dj = D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default();
        if !rd(
            dq,
            &mut dj as *mut _ as *mut c_void,
            size_of::<D3D11_QUERY_DATA_TIMESTAMP_DISJOINT>() as u32,
        ) || dj.Disjoint.0 != 0
            || dj.Frequency == 0
        {
            return;
        }
        let mut a: u64 = 0;
        let mut b: u64 = 0;
        if !rd(sq, &mut a as *mut u64 as *mut c_void, size_of::<u64>() as u32)
            || !rd(eq, &mut b as *mut u64 as *mut c_void, size_of::<u64>() as u32)
        {
            return;
        }
        let ms = if b > a { (b - a) as f64 * 1000.0 / dj.Frequency as f64 } else { 0.0 };
        if ms > 0.0 && ms < 1000.0 {
            crate::platform::stats().lock().unwrap().upscaleMs = ms as f32;
        }
    }

    /// Runs the passes on `f.cl`. `force_reset`: the history starts again.
    pub fn dispatch(&mut self, f: &VestaFrame11, force_reset: bool) -> bool {
        if !self.ok
            || f.cl.is_null()
            || f.color.is_null()
            || f.mv.is_null()
            || f.output.is_null()
            || f.rw == 0
            || f.rh == 0
            || f.ow == 0
            || f.oh == 0
        {
            return false;
        }
        let ctx = ManuallyDrop::new(unsafe { ID3D11DeviceContext::from_raw(f.cl) });
        crate::platform::stats().lock().unwrap().backend = 2; // (the menu: D3D11's options - no Vesta Relight)
        let cd = tex_desc(f.color);
        let md = tex_desc(f.mv);
        let od = tex_desc(f.output);
        let cfmt = cd.Format;
        let mfmt = md.Format;
        let ofmt = od.Format;
        let dfmt = if f.depth.is_null() { X } else { tex_desc(f.depth).Format };
        if cfmt.0 == 0 || mfmt.0 == 0 || ofmt.0 == 0 {
            static LOGGED: AtomicI32 = AtomicI32::new(0);
            if LOGGED.fetch_add(1, Ordering::Relaxed) < 3 {
                vesta_log("D3D11: the colour, motion vectors and output must be 2D textures\n");
            }
            return false;
        }
        if !self.output_writable(&od) {
            return false;
        }
        let (rw, rh, ow, oh) = (f.rw, f.rh, f.ow, f.oh);
        let hfmt = if self.s.history10 != 0 { DXGI_FORMAT_R10G10B10A2_UNORM } else { F16 };
        let sfmt = if self.s.antiShimmer != 0.0 { DXGI_FORMAT_R8G8_UNORM } else { DXGI_FORMAT_R8_UNORM };
        let mut resized = false;
        if !self.ensure_textures(rw, rh, ow, oh, hfmt, sfmt, &mut resized) {
            return false;
        }
        let reset = f.reset || force_reset || resized;
        let Some(dev) = self.dev.clone() else { return false };

        // the game's resources' views, made for this upscale (the game may hand other textures any
        // frame)
        let efmt = if f.exposure.is_null() { X } else { tex_desc(f.exposure).Format };
        let rfmt = if f.reactive.is_null() { X } else { tex_desc(f.reactive).Format };
        let mut v_color: Option<ID3D11ShaderResourceView> = None;
        let mut v_depth: Option<ID3D11ShaderResourceView> = None;
        let mut v_mv: Option<ID3D11ShaderResourceView> = None;
        let mut v_expo: Option<ID3D11ShaderResourceView> = None;
        let mut v_reac: Option<ID3D11ShaderResourceView> = None;
        let mut v_out: Option<ID3D11UnorderedAccessView> = None;
        let srv = |r: *mut c_void, fmt: DXGI_FORMAT, v: &mut Option<ID3D11ShaderResourceView>| -> bool {
            if r.is_null() {
                return true;
            }
            let d = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: view_format(fmt, false),
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 },
                },
            };
            let res = Res(r).md();
            if let Err(e) = unsafe { dev.CreateShaderResourceView(&*res, Some(&d), Some(v)) } {
                vesta_log(&format!(
                    "D3D11 shader resource view of a fmt {} texture 0x{:08x}\n",
                    fmt.0,
                    e.code().0 as u32
                ));
                *v = None;
                return false;
            }
            true
        };
        let ud = D3D11_UNORDERED_ACCESS_VIEW_DESC {
            Format: view_format(ofmt, true),
            ViewDimension: D3D11_UAV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_UAV { MipSlice: 0 } },
        };
        let mut views = srv(f.color, cfmt, &mut v_color)
            && srv(f.depth, dfmt, &mut v_depth)
            && srv(f.mv, mfmt, &mut v_mv);
        if views {
            let out = Res(f.output).md();
            views = unsafe { dev.CreateUnorderedAccessView(&*out, Some(&ud), Some(&mut v_out)) }.is_ok();
        }
        // (an exposure or reactive mask that can't be viewed: none)
        if !f.exposure.is_null() && efmt != X {
            srv(f.exposure, efmt, &mut v_expo);
        }
        if !f.reactive.is_null() && rfmt != X {
            srv(f.reactive, rfmt, &mut v_reac);
        }
        if !views {
            return false;
        }

        // the constants: one set for every pass
        let mut k = VestaConstants::default();
        // (the auto exposure: the game set the flag and gave no exposure - measured in the convert
        // pass, its 1 x 1 the exposure the passes read)
        let auto_expo = v_expo.is_none() && f.autoExposure && rw >= 16;
        let vkf = vk_frame(f);
        let mut prev_jit = self.prev_jit;
        vesta_fill_constants(
            &mut k,
            &self.s,
            &vkf,
            reset,
            v_expo.is_some() || auto_expo,
            v_reac.is_some(),
            self.hist[0].fmt == DXGI_FORMAT_R10G10B10A2_UNORM,
            &mut prev_jit,
        );
        self.prev_jit = prev_jit;
        k.autoExposure = if auto_expo { 1.0 } else { 0.0 };
        if self.split {
            k.splitX = (ow / 2) as f32;
        }
        // (the sharpening in the upscale up to 2.5x, its own pass skipped - not with a debug view or
        // RCAS: the D3D12 upscaler)
        k.fusedSharpen = if !self.split
            && self.s.debugView == 0
            && k.sharpenMode == 0.0
            && self.s.fusedSharpen > 0.0
            && k.ratio <= 2.55
        {
            self.s.fusedSharpen
        } else {
            0.0
        };
        if !f.hdr && float_format_dxgi(cfmt) {
            if !self.hdr_from_format {
                vesta_log(&format!("colour: float format {} without the HDR flag - read as HDR\n", cfmt.0));
                self.hdr_from_format = true;
            }
            k.hdr = 1.0;
        }
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        {
            let cb = match self.cb.as_ref() {
                Some(c) => c,
                None => return false,
            };
            let cbr = res_of(cb);
            if unsafe { ctx.Map(&*cbr, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut map)) }.is_err() {
                return false;
            }
            unsafe {
                ptr::copy_nonoverlapping(
                    &k as *const VestaConstants as *const u8,
                    map.pData as *mut u8,
                    size_of::<VestaConstants>(),
                );
                ctx.Unmap(&*cbr, 0);
            }
        }

        let ctx_dev = unsafe { ctx.GetDevice() }.ok();
        let imm = ctx_dev.as_ref().and_then(|d| unsafe { d.GetImmediateContext() }.ok());
        if let Some(imm) = imm.as_ref() {
            self.read_times(imm);
        }
        let ts = (self.frames % K_TIME_RING as u64) as usize;
        let (q_disjoint, q_start, q_end) = {
            let t = &self.times[ts];
            (t.disjoint.clone(), t.start.clone(), t.end.clone())
        };
        let timed = q_disjoint.is_some();
        if timed {
            unsafe {
                let dq = async_of(q_disjoint.as_ref().unwrap());
                let sq = async_of(q_start.as_ref().unwrap());
                ctx.Begin(&*dq);
                ctx.End(&*sq);
            }
        }

        let saved = SavedCs::save(&ctx);
        unsafe {
            ctx.CSSetConstantBuffers(0, Some(core::slice::from_ref(&self.cb)));
            ctx.CSSetSamplers(0, Some(core::slice::from_ref(&self.sampler)));
        }

        self.cur ^= 1;
        let c = self.cur as usize;
        let p = c ^ 1;
        // (the convert pass's t5: the game's exposure, or the last frame's auto exposure; the later
        // passes read this frame's)
        let expo_in = if auto_expo { self.expo[p].srv.clone() } else { v_expo.clone() };
        let expo = if auto_expo { self.expo[c].srv.clone() } else { v_expo.clone() };

        // convert (render size), and in its extra row's first group the change against the history
        // (1 x 1)
        {
            let mut s: [Option<ID3D11ShaderResourceView>; K_SRVS] = Default::default();
            s[0] = v_depth.clone();
            s[1] = v_mv.clone();
            s[2] = v_color.clone();
            s[3] = self.hist[p].srv.clone();
            s[5] = expo_in.clone();
            let mut u: [Option<ID3D11UnorderedAccessView>; K_UAVS] = Default::default();
            u[0] = self.mda[c].uav.clone();
            u[1] = self.change1.uav.clone();
            u[2] = if auto_expo { self.expo[c].uav.clone() } else { None };
            unsafe {
                run(&ctx, self.cs_convert.as_ref(), &s, &u, (rw + 7) / 8, (rh + 7) / 8 + 1);
            }
        }
        // motion (render size) - at 1x in the upscale
        let as_ = self.s.antiShimmer != 0.0;
        let fm: Option<ID3D11ComputeShader> =
            if rw == ow && rh == oh { self.cs_upscale_fm[if as_ { 1 } else { 0 }].clone() } else { None };
        if fm.is_none() {
            let mut s: [Option<ID3D11ShaderResourceView>; K_SRVS] = Default::default();
            s[0] = self.aux[p].srv.clone();
            s[1] = self.mda[c].srv.clone();
            s[2] = v_color.clone();
            s[3] = self.mda[p].srv.clone();
            s[5] = expo.clone();
            let mut u: [Option<ID3D11UnorderedAccessView>; K_UAVS] = Default::default();
            u[0] = self.aux[c].uav.clone();
            unsafe {
                run(&ctx, self.cs_motion.as_ref(), &s, &u, (rw + 7) / 8, (rh + 7) / 8);
            }
        }
        // upscale (output size): the history, the stability levels (and the game's output: fused or a
        // debug view)
        {
            let mut s: [Option<ID3D11ShaderResourceView>; K_SRVS] = Default::default();
            s[0] = self.hist[p].srv.clone();
            s[1] = self.mda[c].srv.clone();
            s[2] = v_color.clone();
            s[3] = if fm.is_none() { self.aux[c].srv.clone() } else { None };
            s[4] = self.change1.srv.clone();
            s[5] = expo.clone();
            s[6] = v_reac.clone();
            s[7] = self.stab[p].srv.clone();
            s[8] = if fm.is_some() { self.aux[p].srv.clone() } else { None };
            s[9] = if fm.is_some() { self.mda[p].srv.clone() } else { None };
            s[10] = self.mom[p].srv.clone();
            let mut u: [Option<ID3D11UnorderedAccessView>; K_UAVS] = Default::default();
            u[0] = self.hist[c].uav.clone();
            u[1] = v_out.clone();
            u[2] = self.stab[c].uav.clone();
            u[3] = if fm.is_some() { self.aux[c].uav.clone() } else { None };
            u[4] = self.mom[c].uav.clone();
            let cs: Option<&ID3D11ComputeShader> = if let Some(fm) = fm.as_ref() {
                Some(fm)
            } else if as_ {
                self.cs_upscale_as.as_ref()
            } else {
                self.cs_upscale.as_ref()
            };
            unsafe {
                run(&ctx, cs, &s, &u, (ow + K_UP_GX - 1) / K_UP_GX, (oh + K_UP_GY - 1) / K_UP_GY);
            }
        }
        // sharpen (output size): the history into the game's output (not fused, not a debug view,
        // not off)
        if self.s.debugView == 0 && k.fusedSharpen <= 0.0 && (k.sharpenMode < 1.5 || self.split) {
            let mut s: [Option<ID3D11ShaderResourceView>; K_SRVS] = Default::default();
            s[0] = self.hist[c].srv.clone();
            s[1] = self.mda[c].srv.clone();
            s[5] = expo.clone();
            s[7] = self.stab[c].srv.clone();
            let mut u: [Option<ID3D11UnorderedAccessView>; K_UAVS] = Default::default();
            u[1] = v_out.clone();
            unsafe {
                run(&ctx, self.cs_sharpen.as_ref(), &s, &u, (ow + 7) / 8, (oh + 7) / 8);
            }
        }
        saved.restore(&ctx);
        if timed {
            unsafe {
                let eq = async_of(q_end.as_ref().unwrap());
                let dq = async_of(q_disjoint.as_ref().unwrap());
                ctx.End(&*eq);
                ctx.End(&*dq);
            }
            self.times[ts].frame = self.frames;
        }
        self.frames += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_defaults_match_the_d3d11_frame() {
        let f = VestaFrame11::default();
        assert!(f.cl.is_null());
        assert!(f.color.is_null());
        assert!(f.hdr);
        assert_eq!(f.exposureMul, 1.0);
        assert_eq!(f.preExposure, 1.0);
        assert_eq!(f.reactiveMul, 1.0);
        assert_eq!(f.zNear, 0.0);
        assert_eq!(f.metersPerUnit, 0.0);
        assert!(!f.reset);
        assert!(!f.autoExposure);
    }

    #[test]
    fn vk_frame_carries_the_numbers() {
        let mut f = VestaFrame11::default();
        f.rw = 1920;
        f.rh = 1080;
        f.ow = 3840;
        f.oh = 2160;
        f.jitX = 0.25;
        f.jitY = -0.125;
        f.mvToUv = [-2.0 / 1920.0, -2.0 / 1080.0];
        f.mvRes = [1920.0, 1080.0];
        f.jitteredMv = true;
        f.depthInverted = true;
        f.hdr = false;
        f.exposureMul = 0.5;
        f.preExposure = 0.25;
        f.reactiveMul = 2.0;
        f.metersPerUnit = 0.01;
        f.zNear = 0.1;
        f.reset = true;
        let v = vk_frame(&f);
        assert_eq!((v.rw, v.rh, v.ow, v.oh), (1920, 1080, 3840, 2160));
        assert_eq!((v.jitX, v.jitY), (0.25, -0.125));
        assert_eq!(v.mvToUv, f.mvToUv);
        assert_eq!(v.mvRes, f.mvRes);
        assert!(v.jitteredMv);
        assert!(v.depthInverted);
        assert!(!v.hdr);
        assert_eq!((v.exposureMul, v.preExposure, v.reactiveMul), (0.5, 0.25, 2.0));
        assert_eq!((v.zNear, v.metersPerUnit), (0.1, 0.01));
        assert!(v.reset);
    }
}
