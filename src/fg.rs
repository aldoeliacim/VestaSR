//! VestaSR's frame generation on D3D12: the in-between images the FidelityFX frame generation
//! dispatch asks for, made by the motion-field warp (shaders `fg_*.hlsl`) instead of AMD's
//! interpolation. AMD's frame generation context and its swapchain stay - the presentation, the
//! pacing, the UI composition are AMD's -: the game's (or OptiScaler's) frame generation callback
//! dispatches the frame generation on the context, through this DLL, and VestaSR answers it.
//!
//!   prepare: with the FG prepare dispatch (the game's command list) - this frame's motion field
//!   from its depth and motion vectors, and its 3 x 3's extremes. generate: with the FG dispatch
//!   (the swapchain's command list) - for each in-between image, the field splatted to where it is
//!   then, and the image warped from the previous frame's image and this one's, this one's kept
//!   for the next.
//!
//! Its own root signature (16 root constants: `shaders/fg_common.hlsli`; a table of 7 SRVs and 2
//! UAVs) and descriptor ring, as the D3D12 upscaler's.

use core::ffi::c_void;
use core::mem::{size_of, ManuallyDrop};

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::ffx;
use crate::frame::{d3d_state, view_format};
use crate::log::vesta_log;
use crate::shaders_dx12 as sh;

const K_SRVS: usize = 7;
const K_UAVS: usize = 2;
const K_TABLE: u32 = (K_SRVS + K_UAVS) as u32;
const K_TABLES_PER_FRAME: u32 = 16;
const K_FRAMES_IN_RING: u32 = 64;

/// The passes' constants (`shaders/fg_common.hlsli`'s `cbuffer C`, in order).
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FgConstants {
    size: [f32; 2],
    size_rcp: [f32; 2],
    mv_to_uv: [f32; 2],
    mv_res: [f32; 2],
    jit_cancel: [f32; 2],
    near_z: f32,
    far_z: f32,
    depth_inv: f32,
    depth_inf: f32,
    t: f32,
    has_prev: f32,
}

const K_CONSTANTS: u32 = (size_of::<FgConstants>() / 4) as u32;

/// A borrowed `ID3D12Resource *`: neither AddRef'd nor released.
#[derive(Clone, Copy, Debug)]
struct Res(*mut c_void);

impl Default for Res {
    fn default() -> Self {
        Res::NULL
    }
}

impl Res {
    const NULL: Res = Res(core::ptr::null_mut());

    fn is_null(self) -> bool {
        self.0.is_null()
    }

    /// The resource pointer of one of VestaSR's own textures (borrowed, not AddRef'd).
    fn of(t: &Tex) -> Res {
        match &t.res {
            Some(r) => Res(r.as_raw()),
            None => Res::NULL,
        }
    }

    /// A game resource's pointer as given.
    fn of_ptr(p: *mut c_void) -> Res {
        Res(p)
    }

    /// The interface for a call, wrapped in `ManuallyDrop`: the reference is neither counted nor
    /// released.
    fn md(self) -> ManuallyDrop<ID3D12Resource> {
        ManuallyDrop::new(unsafe { ID3D12Resource::from_raw(self.0) })
    }

    /// The interface as a parameter (`None`: null), wrapped in `ManuallyDrop`.
    fn param(self) -> ManuallyDrop<Option<ID3D12Resource>> {
        ManuallyDrop::new(if self.0.is_null() {
            None
        } else {
            Some(unsafe { ID3D12Resource::from_raw(self.0) })
        })
    }
}

/// One of VestaSR's own textures (the original's `Tex`).
#[derive(Default)]
struct Tex {
    res: Option<ID3D12Resource>,
    state: D3D12_RESOURCE_STATES,
    fmt: DXGI_FORMAT,
    w: u32,
    h: u32,
}

/// A game's resource as a shader reads it (or the given state), and back: barriers only where its
/// state differs.
#[derive(Clone, Copy, Default)]
struct GameRes {
    r: Res,
    from: D3D12_RESOURCE_STATES,
    to: D3D12_RESOURCE_STATES,
}

/// A resource's description (a null resource: zeroed).
fn res_desc(r: Res) -> D3D12_RESOURCE_DESC {
    if r.is_null() {
        return D3D12_RESOURCE_DESC::default();
    }
    let m = r.md();
    unsafe { m.GetDesc() }
}

/// A transition barrier of a resource from one state to another.
fn transition_barrier(r: Res, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: r.param(),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

/// Transitions a game's resource to what the pass needs (no barrier when it is already there, or
/// when it is a superset of a read state).
fn game_to(cl: &ID3D12GraphicsCommandList, g: &mut GameRes, need: D3D12_RESOURCE_STATES) {
    g.to = need;
    if g.from == need || (need != D3D12_RESOURCE_STATE_UNORDERED_ACCESS && (g.from & need) == need) {
        g.to = g.from;
        return;
    }
    let b = transition_barrier(g.r, g.from, need);
    unsafe { cl.ResourceBarrier(&[b]) };
}

/// Returns a game's resource to the state it came in (no barrier when it never moved).
fn game_back(cl: &ID3D12GraphicsCommandList, g: &mut GameRes) {
    if g.to == g.from {
        return;
    }
    let b = transition_barrier(g.r, g.to, g.from);
    unsafe { cl.ResourceBarrier(&[b]) };
    g.to = g.from;
}

/// A UAV barrier: the writes to a resource are done before it is read again.
fn uav_barrier(cl: &ID3D12GraphicsCommandList, r: Res) {
    let b = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER { pResource: r.param() }),
        },
    };
    unsafe { cl.ResourceBarrier(&[b]) };
}

/// Transitions one of VestaSR's textures (no barrier when it is already in `to`).
fn transition(cl: &ID3D12GraphicsCommandList, t: &mut Tex, to: D3D12_RESOURCE_STATES) {
    if t.state == to || t.res.is_none() {
        return;
    }
    let b = transition_barrier(Res::of(t), t.state, to);
    unsafe { cl.ResourceBarrier(&[b]) };
    t.state = to;
}

/// One texture of VestaSR's own (the original's `makeTex`).
fn make_tex(dev: &ID3D12Device, t: &mut Tex, w: u32, h: u32, f: DXGI_FORMAT, uav: bool) -> bool {
    let hp = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut rd = D3D12_RESOURCE_DESC::default();
    rd.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    rd.Width = w as u64;
    rd.Height = h;
    rd.DepthOrArraySize = 1;
    rd.MipLevels = 1;
    rd.Format = f;
    rd.SampleDesc.Count = 1;
    rd.Layout = D3D12_TEXTURE_LAYOUT_UNKNOWN;
    rd.Flags = if uav { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE };
    t.state = D3D12_RESOURCE_STATE_COMMON;
    let mut out: Option<ID3D12Resource> = None;
    if let Err(e) = unsafe { dev.CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &rd, t.state, None, &mut out) } {
        vesta_log(&format!(
            "frame generation: CreateCommittedResource {}x{} 0x{:08x}\n",
            w, h, e.code().0 as u32
        ));
        return false;
    }
    let res = out.unwrap();
    let _ = unsafe { res.SetName(&windows::core::HSTRING::from("VestaSR FG")) };
    t.res = Some(res);
    t.fmt = f;
    t.w = w;
    t.h = h;
    true
}

/// Releases one of VestaSR's textures.
fn drop_tex(t: &mut Tex) {
    t.res = None;
    *t = Tex::default();
}

/// Writes a descriptor table of `K_SRVS` SRVs and `K_UAVS` UAVs into the ring, and returns its GPU
/// handle. Slots past the given resources are left empty (a null view in R8G8B8A8_UNORM).
fn table(
    dev: &ID3D12Device,
    heap: &ID3D12DescriptorHeap,
    desc_inc: u32,
    heap_size: u32,
    heap_next: &mut u32,
    srv: &[Res],
    srv_fmt: &[DXGI_FORMAT],
    uav: &[Res],
    uav_fmt: &[DXGI_FORMAT],
) -> D3D12_GPU_DESCRIPTOR_HANDLE {
    if *heap_next + K_TABLE > heap_size {
        *heap_next = 0;
    }
    let base = *heap_next;
    *heap_next += K_TABLE;
    let mut cpu = unsafe { heap.GetCPUDescriptorHandleForHeapStart() };
    let mut gpu = unsafe { heap.GetGPUDescriptorHandleForHeapStart() };
    cpu.ptr += base as usize * desc_inc as usize;
    gpu.ptr += base as u64 * desc_inc as u64;
    for i in 0..K_TABLE as usize {
        let h = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + i * desc_inc as usize };
        unsafe {
            if i < K_SRVS {
                let empty = i >= srv.len() || srv[i].is_null();
                let sd = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: if empty { DXGI_FORMAT_R8G8B8A8_UNORM } else { srv_fmt[i] },
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D12_TEX2D_SRV {
                            MostDetailedMip: 0,
                            MipLevels: 1,
                            PlaneSlice: 0,
                            ResourceMinLODClamp: 0.0,
                        },
                    },
                };
                let m = if empty { Res::NULL.param() } else { srv[i].param() };
                let r: Option<&ID3D12Resource> = if empty { None } else { Some(m.as_ref().unwrap()) };
                dev.CreateShaderResourceView(r, Some(&sd), h);
            } else {
                let j = i - K_SRVS;
                let empty = j >= uav.len() || uav[j].is_null();
                let ud = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                    Format: if empty { DXGI_FORMAT_R8G8B8A8_UNORM } else { uav_fmt[j] },
                    ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                        Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 },
                    },
                };
                let m = if empty { Res::NULL.param() } else { uav[j].param() };
                let r: Option<&ID3D12Resource> = if empty { None } else { Some(m.as_ref().unwrap()) };
                dev.CreateUnorderedAccessView(r, None::<&ID3D12Resource>, Some(&ud), h);
            }
        }
    }
    gpu
}

/// Frame generation's passes, textures and descriptor ring (the original's frame generation
/// class).
pub struct Fg {
    dev: Option<ID3D12Device>,
    flags: u32,
    dw: u32,
    dh: u32,
    ok: bool,
    root_sig: Option<ID3D12RootSignature>,
    pso_field: Option<ID3D12PipelineState>,
    pso_splat: Option<ID3D12PipelineState>,
    pso_splat_motion: Option<ID3D12PipelineState>,
    pso_warp: Option<ID3D12PipelineState>,
    heap: Option<ID3D12DescriptorHeap>,
    // (the splat's UAV, CPU-side: ClearUnorderedAccessViewUint's)
    clear_heap: Option<ID3D12DescriptorHeap>,
    heap_size: u32,
    heap_next: u32,
    desc_inc: u32,
    // the fields and their 3 x 3s (render size; one a frame, frameID % 3), the splat and its
    // winners' fields (render size), the previous frame's image
    field: [Tex; 3],
    around: [Tex; 3],
    splat: Tex,
    mid: Tex,
    prev: Tex,
    // (the frame each slot's field is for: frameID % 3)
    field_id: [u64; 3],
    reset: [bool; 3],
    // (the frame `prev` holds the image of)
    prev_id: u64,
    prev_jit: [f32; 2],
    generated: u64,
}

impl Fg {
    /// Builds frame generation on a D3D12 device. `device` is the game's `ID3D12Device *`: the
    /// context takes a reference of its own. `flags`: `FfxApiCreateContextFramegenerationFlags`.
    pub unsafe fn new(device: *mut c_void, flags: u32, display_w: u32, display_h: u32) -> Self {
        let dev = if device.is_null() {
            None
        } else {
            Some((*ManuallyDrop::new(ID3D12Device::from_raw(device))).clone())
        };
        let mut f = Self {
            dev: dev.clone(),
            flags,
            dw: display_w,
            dh: display_h,
            ok: false,
            root_sig: None,
            pso_field: None,
            pso_splat: None,
            pso_splat_motion: None,
            pso_warp: None,
            heap: None,
            clear_heap: None,
            heap_size: 0,
            heap_next: 0,
            desc_inc: 0,
            field: [Tex::default(), Tex::default(), Tex::default()],
            around: [Tex::default(), Tex::default(), Tex::default()],
            splat: Tex::default(),
            mid: Tex::default(),
            prev: Tex::default(),
            field_id: [!0u64; 3],
            reset: [false; 3],
            prev_id: !0u64,
            prev_jit: [0.0, 0.0],
            generated: 0,
        };
        let dev = match dev {
            Some(d) => d,
            None => return f,
        };
        let ranges = [
            D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                NumDescriptors: K_SRVS as u32,
                BaseShaderRegister: 0,
                RegisterSpace: 0,
                OffsetInDescriptorsFromTableStart: 0,
            },
            D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
                NumDescriptors: K_UAVS as u32,
                BaseShaderRegister: 0,
                RegisterSpace: 0,
                OffsetInDescriptorsFromTableStart: K_SRVS as u32,
            },
        ];
        let mut params = [D3D12_ROOT_PARAMETER::default(); 2];
        params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
        params[0].Anonymous.Constants = D3D12_ROOT_CONSTANTS {
            ShaderRegister: 0,
            RegisterSpace: 0,
            Num32BitValues: K_CONSTANTS,
        };
        params[0].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
        params[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        params[1].Anonymous.DescriptorTable = D3D12_ROOT_DESCRIPTOR_TABLE {
            NumDescriptorRanges: 2,
            pDescriptorRanges: ranges.as_ptr(),
        };
        params[1].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
        let samp = D3D12_STATIC_SAMPLER_DESC {
            Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            MaxLOD: D3D12_FLOAT32_MAX,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            ..Default::default()
        };
        let rd = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: 2,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 1,
            pStaticSamplers: &samp,
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        let mut blob: Option<ID3DBlob> = None;
        let mut err: Option<ID3DBlob> = None;
        if D3D12SerializeRootSignature(&rd, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, Some(&mut err as *mut _)).is_err() {
            let msg = match &err {
                Some(e) => {
                    let p = e.GetBufferPointer() as *const u8;
                    let n = e.GetBufferSize();
                    String::from_utf8_lossy(core::slice::from_raw_parts(p, n))
                        .trim_end_matches('\0')
                        .to_string()
                }
                None => "?".to_string(),
            };
            vesta_log(&format!("frame generation: root signature: {}\n", msg));
            return f;
        }
        let blob = blob.unwrap();
        let rs = {
            let sig = core::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize());
            dev.CreateRootSignature::<ID3D12RootSignature>(0, sig)
        };
        match rs {
            Ok(r) => f.root_sig = Some(r),
            Err(e) => {
                vesta_log(&format!("frame generation: CreateRootSignature 0x{:08x}\n", e.code().0 as u32));
                return f;
            }
        }
        let rs_raw = f.root_sig.as_ref().unwrap().as_raw();
        let make = |code: &[u8]| -> windows::core::Result<ID3D12PipelineState> {
            let pd = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: ManuallyDrop::new(Some(ID3D12RootSignature::from_raw(rs_raw))),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: code.as_ptr() as *const c_void,
                    BytecodeLength: code.len(),
                },
                ..Default::default()
            };
            dev.CreateComputePipelineState::<ID3D12PipelineState>(&pd)
        };
        let cs: [(&[u8], &str); 4] = [
            (sh::FG_FIELD, "fg_field"),
            (sh::FG_SPLAT, "fg_splat"),
            (sh::FG_SPLAT_MOTION, "fg_splat_motion"),
            (sh::FG_WARP, "fg_warp"),
        ];
        let mut psos: [Option<ID3D12PipelineState>; 4] = [None, None, None, None];
        for (i, (code, name)) in cs.iter().enumerate() {
            match make(code) {
                Ok(p) => psos[i] = Some(p),
                Err(e) => {
                    vesta_log(&format!(
                        "frame generation: CreateComputePipelineState({}) 0x{:08x}\n",
                        name,
                        e.code().0 as u32
                    ));
                    return f;
                }
            }
        }
        f.pso_field = psos[0].take();
        f.pso_splat = psos[1].take();
        f.pso_splat_motion = psos[2].take();
        f.pso_warp = psos[3].take();
        f.heap_size = K_TABLE * K_TABLES_PER_FRAME * K_FRAMES_IN_RING;
        let hd = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: f.heap_size,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        };
        match dev.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&hd) {
            Ok(h) => f.heap = Some(h),
            Err(e) => {
                vesta_log(&format!("frame generation: CreateDescriptorHeap 0x{:08x}\n", e.code().0 as u32));
                return f;
            }
        }
        let hd = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: 1,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
            NodeMask: 0,
        };
        match dev.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&hd) {
            Ok(h) => f.clear_heap = Some(h),
            Err(e) => {
                vesta_log(&format!("frame generation: CreateDescriptorHeap 0x{:08x}\n", e.code().0 as u32));
                return f;
            }
        }
        f.desc_inc = dev.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        f.ok = true;
        f
    }

    pub fn ok(&self) -> bool {
        self.ok
    }

    pub fn generated(&self) -> u64 {
        self.generated
    }

    /// Releases the render-size textures (a new render size, or a failed allocation).
    fn drop_fields(&mut self) {
        for i in 0..3 {
            drop_tex(&mut self.field[i]);
            drop_tex(&mut self.around[i]);
        }
        drop_tex(&mut self.splat);
        drop_tex(&mut self.mid);
    }

    /// This frame's motion field and its 3 x 3's extremes, from the game's depth and motion
    /// vectors - on the game's command list, with the FG prepare dispatch.
    pub unsafe fn prepare(&mut self, d: *const ffx::ffxDispatchDescFrameGenerationPrepare) {
        if d.is_null() {
            return;
        }
        let d = &*d;
        let cl_raw = d.commandList;
        let depth_p = d.depth.resource;
        let mv_p = d.motionVectors.resource;
        let rw = d.renderSize.width;
        let rh = d.renderSize.height;
        if !self.ok || cl_raw.is_null() || depth_p.is_null() || mv_p.is_null() || rw == 0 || rh == 0 {
            return;
        }
        let cl = ManuallyDrop::new(ID3D12GraphicsCommandList::from_raw(cl_raw));
        let dev = match self.dev.clone() {
            Some(d) => d,
            None => return,
        };
        if self.field[0].w != rw || self.field[0].h != rh {
            // (a new render size: new fields, none valid)
            self.drop_fields();
            let mut made = true;
            for i in 0..3 {
                made = made && make_tex(&dev, &mut self.field[i], rw, rh, DXGI_FORMAT_R16G16B16A16_FLOAT, true);
                made = made && make_tex(&dev, &mut self.around[i], rw, rh, DXGI_FORMAT_R16G16B16A16_FLOAT, true);
            }
            made = made && make_tex(&dev, &mut self.splat, rw, rh, DXGI_FORMAT_R32_UINT, true);
            made = made && make_tex(&dev, &mut self.mid, rw, rh, DXGI_FORMAT_R16G16B16A16_FLOAT, true);
            for id in self.field_id.iter_mut() {
                *id = !0u64;
            }
            if !made {
                self.drop_fields();
                return;
            }
            // (the splat's UAV, for its clear)
            let ud = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_UINT,
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 },
                },
            };
            let splat_res = self.splat.res.as_ref().unwrap();
            let clear_cpu = self.clear_heap.as_ref().unwrap().GetCPUDescriptorHandleForHeapStart();
            dev.CreateUnorderedAccessView(splat_res, None::<&ID3D12Resource>, Some(&ud), clear_cpu);
            vesta_log(&format!("frame generation: fields {}x{}\n", rw, rh));
        }
        let slot = (d.frameID % 3) as usize;
        let mut k = FgConstants::default();
        k.size = [rw as f32, rh as f32];
        k.size_rcp = [1.0 / rw as f32, 1.0 / rh as f32];
        let display_mv = (self.flags & ffx::FFX_FRAMEGENERATION_ENABLE_DISPLAY_RESOLUTION_MOTION_VECTORS) != 0;
        k.mv_res = if display_mv {
            [self.dw as f32, self.dh as f32]
        } else {
            [rw as f32, rh as f32]
        };
        k.mv_to_uv = [d.motionVectorScale.x / k.mv_res[0], d.motionVectorScale.y / k.mv_res[1]];
        if (self.flags & ffx::FFX_FRAMEGENERATION_ENABLE_MOTION_VECTORS_JITTER_CANCELLATION) != 0 {
            k.jit_cancel = [
                (self.prev_jit[0] - d.jitterOffset.x) / rw as f32,
                (self.prev_jit[1] - d.jitterOffset.y) / rh as f32,
            ];
        }
        self.prev_jit = [d.jitterOffset.x, d.jitterOffset.y];
        k.near_z = if d.cameraNear > 0.0 { d.cameraNear } else { 0.1 };
        k.far_z = if d.cameraFar > k.near_z { d.cameraFar } else { 1e6 };
        k.depth_inv = if (self.flags & ffx::FFX_FRAMEGENERATION_ENABLE_DEPTH_INVERTED) != 0 { 1.0 } else { 0.0 };
        k.depth_inf =
            if (self.flags & ffx::FFX_FRAMEGENERATION_ENABLE_DEPTH_INFINITE) != 0 || d.cameraFar <= 0.0 {
                1.0
            } else {
                0.0
            };
        const SR: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        const UA: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let depth = Res::of_ptr(depth_p);
        let mv = Res::of_ptr(mv_p);
        let mut gd = GameRes { r: depth, from: d3d_state(d.depth.state), to: D3D12_RESOURCE_STATE_COMMON };
        let mut gm = GameRes {
            r: mv,
            from: d3d_state(d.motionVectors.state),
            to: D3D12_RESOURCE_STATE_COMMON,
        };
        game_to(&cl, &mut gd, SR);
        game_to(&cl, &mut gm, SR);
        transition(&cl, &mut self.field[slot], UA);
        transition(&cl, &mut self.around[slot], UA);
        let heap = self.heap.clone().unwrap();
        let root_sig = self.root_sig.clone().unwrap();
        let pso_field = self.pso_field.clone().unwrap();
        cl.SetDescriptorHeaps(&[Some(heap.clone())]);
        cl.SetComputeRootSignature(&root_sig);
        cl.SetPipelineState(&pso_field);
        cl.SetComputeRoot32BitConstants(0, K_CONSTANTS, &k as *const FgConstants as *const c_void, 0);
        let dd = res_desc(depth);
        let md = res_desc(mv);
        let s = [depth, mv];
        let sf = [view_format(dd.Format, false), view_format(md.Format, false)];
        let u = [Res::of(&self.field[slot]), Res::of(&self.around[slot])];
        let uf = [self.field[slot].fmt, self.around[slot].fmt];
        let g = table(&dev, &heap, self.desc_inc, self.heap_size, &mut self.heap_next, &s, &sf, &u, &uf);
        cl.SetComputeRootDescriptorTable(1, g);
        cl.Dispatch((rw + 7) / 8, (rh + 7) / 8, 1);
        transition(&cl, &mut self.field[slot], SR);
        transition(&cl, &mut self.around[slot], SR);
        game_back(&cl, &mut gm);
        game_back(&cl, &mut gd);
        self.field_id[slot] = d.frameID;
        self.reset[slot] = d.header.type_ == ffx::FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION_PREPARE_V2
            && d.unused_reset;
    }

    /// For each in-between image: the field splatted to where it is then, and the image warped from
    /// the previous frame's image and this one's - on the swapchain's command list, with the FG
    /// dispatch. This frame's image is kept for the next one.
    pub unsafe fn generate(&mut self, d: *const ffx::ffxDispatchDescFrameGeneration) -> ffx::ffxReturnCode_t {
        if d.is_null() {
            return ffx::FFX_API_RETURN_ERROR_PARAMETER;
        }
        let d = &*d;
        let cl_raw = d.commandList;
        let present_p = d.presentColor.resource;
        let n = if d.numGeneratedFrames < 1 {
            1
        } else if d.numGeneratedFrames > 4 {
            4
        } else {
            d.numGeneratedFrames
        };
        if !self.ok || cl_raw.is_null() || present_p.is_null() {
            return ffx::FFX_API_RETURN_ERROR_PARAMETER;
        }
        for i in 0..n as usize {
            if d.outputs[i].resource.is_null() {
                return ffx::FFX_API_RETURN_ERROR_PARAMETER;
            }
        }
        let cl = ManuallyDrop::new(ID3D12GraphicsCommandList::from_raw(cl_raw));
        let dev = match self.dev.clone() {
            Some(d) => d,
            None => return ffx::FFX_API_RETURN_ERROR_RUNTIME_ERROR,
        };
        let present = Res::of_ptr(present_p);
        let pd = res_desc(present);
        if self.prev.w != pd.Width as u32 || self.prev.h != pd.Height || self.prev.fmt != pd.Format {
            drop_tex(&mut self.prev);
            if !make_tex(&dev, &mut self.prev, pd.Width as u32, pd.Height, pd.Format, false) {
                return ffx::FFX_API_RETURN_ERROR_RUNTIME_ERROR;
            }
            self.prev_id = !0u64;
            vesta_log(&format!(
                "frame generation: images {}x{}, format {}\n",
                pd.Width, pd.Height, pd.Format.0
            ));
        }
        let slot = (d.frameID % 3) as usize;
        let ps = (slot + 2) % 3;
        let warp = !d.reset
            && !self.reset[slot]
            && self.field_id[slot] == d.frameID
            && self.prev_id.checked_add(1) == Some(d.frameID)
            && self.splat.res.is_some();
        let has_prev_field = warp && self.field_id[ps].checked_add(1) == Some(d.frameID);
        const SR: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        const UA: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let mut gp = GameRes {
            r: present,
            from: d3d_state(d.presentColor.state),
            to: D3D12_RESOURCE_STATE_COMMON,
        };
        if warp {
            let fn_i = slot;
            let an_i = slot;
            let (fp_i, ap_i) = if has_prev_field { (ps, ps) } else { (slot, slot) };
            let heap = self.heap.clone().unwrap();
            let root_sig = self.root_sig.clone().unwrap();
            let clear_heap = self.clear_heap.clone().unwrap();
            cl.SetDescriptorHeaps(&[Some(heap.clone())]);
            cl.SetComputeRootSignature(&root_sig);
            transition(&cl, &mut self.prev, SR);
            game_to(&cl, &mut gp, SR);
            transition(&cl, &mut self.splat, UA);
            // (raw - an sRGB image's encoded values, written as read)
            let cf = view_format(pd.Format, true);
            // the in-between images, at 1 / (n + 1), 2 / (n + 1) ...: each the splat (render size)
            // and the warp (output size)
            for i in 0..n as usize {
                let t = (i + 1) as f32 / (n + 1) as f32;
                let fn_w = self.field[fn_i].w;
                let fn_h = self.field[fn_i].h;
                let mut k = FgConstants::default();
                k.size = [fn_w as f32, fn_h as f32];
                k.size_rcp = [1.0 / fn_w as f32, 1.0 / fn_h as f32];
                k.t = t;
                {
                    let g = table(
                        &dev,
                        &heap,
                        self.desc_inc,
                        self.heap_size,
                        &mut self.heap_next,
                        &[Res::of(&self.field[fn_i])],
                        &[self.field[fn_i].fmt],
                        &[Res::of(&self.splat)],
                        &[self.splat.fmt],
                    );
                    let mut gu = g;
                    gu.ptr += K_SRVS as u64 * self.desc_inc as u64;
                    let zero: [u32; 4] = [0, 0, 0, 0];
                    let splat_res = Res::of(&self.splat);
                    let splat_r = self.splat.res.as_ref().unwrap();
                    let clear_cpu = clear_heap.GetCPUDescriptorHandleForHeapStart();
                    // (the last image's warp done reading it)
                    uav_barrier(&cl, splat_res);
                    cl.ClearUnorderedAccessViewUint(gu, clear_cpu, splat_r, &zero, &[]);
                    uav_barrier(&cl, splat_res);
                    cl.SetPipelineState(self.pso_splat.as_ref().unwrap());
                    cl.SetComputeRoot32BitConstants(0, K_CONSTANTS, &k as *const FgConstants as *const c_void, 0);
                    cl.SetComputeRootDescriptorTable(1, g);
                    cl.Dispatch((fn_w + 7) / 8, (fn_h + 7) / 8, 1);
                    uav_barrier(&cl, splat_res);
                }
                {
                    transition(&cl, &mut self.mid, UA);
                    let u = [Res::of(&self.mid), Res::of(&self.splat)];
                    let uf = [self.mid.fmt, self.splat.fmt];
                    cl.SetPipelineState(self.pso_splat_motion.as_ref().unwrap());
                    cl.SetComputeRootDescriptorTable(
                        1,
                        table(
                            &dev,
                            &heap,
                            self.desc_inc,
                            self.heap_size,
                            &mut self.heap_next,
                            &[Res::of(&self.field[fn_i])],
                            &[self.field[fn_i].fmt],
                            &u,
                            &uf,
                        ),
                    );
                    cl.Dispatch((fn_w + 7) / 8, (fn_h + 7) / 8, 1);
                    transition(&cl, &mut self.mid, SR);
                }
                let out_p = d.outputs[i].resource;
                let out = Res::of_ptr(out_p);
                let od = res_desc(out);
                let mut go = GameRes {
                    r: out,
                    from: d3d_state(d.outputs[i].state),
                    to: D3D12_RESOURCE_STATE_COMMON,
                };
                game_to(&cl, &mut go, UA);
                let mut k = FgConstants::default();
                k.size = [od.Width as f32, od.Height as f32];
                k.size_rcp = [1.0 / od.Width as f32, 1.0 / od.Height as f32];
                k.t = t;
                k.has_prev = if has_prev_field { 1.0 } else { 0.0 };
                cl.SetPipelineState(self.pso_warp.as_ref().unwrap());
                cl.SetComputeRoot32BitConstants(0, K_CONSTANTS, &k as *const FgConstants as *const c_void, 0);
                let s = [
                    Res::of(&self.prev),
                    present,
                    Res::of(&self.field[fn_i]),
                    Res::of(&self.around[an_i]),
                    Res::of(&self.field[fp_i]),
                    Res::of(&self.around[ap_i]),
                    Res::of(&self.mid),
                ];
                let sf = [
                    cf,
                    cf,
                    self.field[fn_i].fmt,
                    self.around[an_i].fmt,
                    self.field[fp_i].fmt,
                    self.around[ap_i].fmt,
                    self.mid.fmt,
                ];
                let u = [out, Res::of(&self.splat)];
                let uf = [view_format(od.Format, true), self.splat.fmt];
                cl.SetComputeRootDescriptorTable(
                    1,
                    table(&dev, &heap, self.desc_inc, self.heap_size, &mut self.heap_next, &s, &sf, &u, &uf),
                );
                cl.Dispatch(((od.Width as u32) + 7) / 8, (od.Height + 7) / 8, 1);
                uav_barrier(&cl, out);
                game_back(&cl, &mut go);
            }
            self.generated += n as u64;
        } else {
            // (no previous image or field yet, or a reset: this frame's image as each in-between one)
            game_to(&cl, &mut gp, D3D12_RESOURCE_STATE_COPY_SOURCE);
            for i in 0..n as usize {
                let out = Res::of_ptr(d.outputs[i].resource);
                let mut go = GameRes {
                    r: out,
                    from: d3d_state(d.outputs[i].state),
                    to: D3D12_RESOURCE_STATE_COMMON,
                };
                game_to(&cl, &mut go, D3D12_RESOURCE_STATE_COPY_DEST);
                {
                    let d_m = go.r.param();
                    let s_m = present.param();
                    cl.CopyResource(d_m.as_ref().unwrap(), s_m.as_ref().unwrap());
                }
                game_back(&cl, &mut go);
            }
        }
        // this frame's image kept: the next one's previous
        game_back(&cl, &mut gp);
        game_to(&cl, &mut gp, D3D12_RESOURCE_STATE_COPY_SOURCE);
        transition(&cl, &mut self.prev, D3D12_RESOURCE_STATE_COPY_DEST);
        {
            let prev_r = self.prev.res.as_ref().unwrap();
            let s_m = present.param();
            cl.CopyResource(prev_r, s_m.as_ref().unwrap());
        }
        transition(&cl, &mut self.prev, SR);
        game_back(&cl, &mut gp);
        self.prev_id = d.frameID;
        ffx::FFX_API_RETURN_OK
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::offset_of;

    /// The root constants are 16 u32 (`shaders/fg_common.hlsli`).
    #[test]
    fn constants_are_the_root_constants() {
        assert_eq!(size_of::<FgConstants>(), 16 * 4);
        assert_eq!(offset_of!(FgConstants, size), 0);
        assert_eq!(offset_of!(FgConstants, size_rcp), 8);
        assert_eq!(offset_of!(FgConstants, mv_to_uv), 16);
        assert_eq!(offset_of!(FgConstants, mv_res), 24);
        assert_eq!(offset_of!(FgConstants, jit_cancel), 32);
        assert_eq!(offset_of!(FgConstants, near_z), 40);
        assert_eq!(offset_of!(FgConstants, far_z), 44);
        assert_eq!(offset_of!(FgConstants, depth_inv), 48);
        assert_eq!(offset_of!(FgConstants, depth_inf), 52);
        assert_eq!(offset_of!(FgConstants, t), 56);
        assert_eq!(offset_of!(FgConstants, has_prev), 60);
    }
}
