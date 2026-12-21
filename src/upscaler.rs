//! The Vulkan upscaler: pipelines, images, passes and dispatch.
//!
//! convert (render size; with the change against the history and the
//! auto exposure in an extra row of groups) -> motion (render size) -> upscale (output size) -> sharpen (output size;
//! skipped when the upscale writes the output itself: fused, or a debug view), and before them, with Relight on
//! (EXPERIMENTAL), its passes at render size (aoprep, aomain, aofilter x and y, aotemporal, aocompose: the colour the
//! later passes read). One descriptor set per pass, from a ring rewritten kRing frames later (as the D3D12 descriptor
//! ring), the constants in a uniform buffer ring alongside. The internal images stay in GENERAL (cleared on their
//! first use); the game's are moved to what the passes need and back to the layouts they came in.
//!
//! Every storage image has its format spelled out (the game's output through the upscale and the sharpening pass,
//! one pipeline per output format), the stability levels and an RGB10A2 history are Vulkan's extended storage
//! formats (checked), the shaders FP32. Nothing beyond Vulkan 1.1 core is assumed.

// (the arithmetic and loop shapes are kept as they were: the group counts, clamps and C-style string literals read
// as they do in the upscaler)
#![allow(
    clippy::manual_div_ceil,
    clippy::manual_clamp,
    clippy::manual_c_str_literals,
    clippy::field_reassign_with_default,
    clippy::needless_range_loop
)]

use std::ffi::c_void;
use std::os::raw::c_char;

use ash::vk;

use crate::constants::{vesta_curve_line, vesta_fill_ao, vesta_fill_constants, VestaAoConstants, VestaConstants};
use crate::log::vesta_log;
use crate::settings::VestaSettings;
use crate::shaders;
use crate::types::{VestaCreateInfo, VestaFrameVk, VestaImageVk};

const K_RING: u32 = 64; // (frames before a descriptor set, a constants slot or a view is reused)
// (sets: convert, motion, upscale, sharpen; Relight's prepass, table, mips x 4, main, half normal and depth, filter
// x 2, temporal, CACAO x up to 8, upsample, compose)
const K_SETS_PER_FRAME: u32 = 28;
// the constants; Relight's (its filter's x, y, sparse; its mips 1 - 4; x, y, sparse at half size; the a-trous
// passes' spacings 1, 2, 4)
const K_UBOS_PER_FRAME: u32 = 14;
const K_SAMPLED: usize = 9; // (u3: the mips' pass' level 4, the upscale's moments; t8: their last frame's)
const K_STORAGE: usize = 4;
const K_BIND_UBO: u32 = 0;
const K_BIND_SAMPLED: u32 = 10;
const K_BIND_STORAGE: u32 = 20;
const K_BIND_SAMPLER: u32 = 30; // (build.sh's -fvk-*-shift)

const K_TIME_RING: u32 = 8;
/// `FFX_UPSCALE_ENABLE_AUTO_EXPOSURE` (ffx_upscale.h): the game asked for the upscaler's own exposure.
const FFX_UPSCALE_ENABLE_AUTO_EXPOSURE: u32 = 1 << 5;

const K_UBO_SIZE: vk::DeviceSize = std::mem::size_of::<VestaConstants>() as vk::DeviceSize;
const K_AO_UBO_SIZE: vk::DeviceSize = std::mem::size_of::<VestaAoConstants>() as vk::DeviceSize;

/// The format is a depth one (read through its depth aspect).
fn is_depth(f: vk::Format) -> bool {
    f == vk::Format::D32_SFLOAT
        || f == vk::Format::D32_SFLOAT_S8_UINT
        || f == vk::Format::D24_UNORM_S8_UINT
        || f == vk::Format::D16_UNORM
        || f == vk::Format::X8_D24_UNORM_PACK32
        || f == vk::Format::D16_UNORM_S8_UINT
}

fn has_stencil(f: vk::Format) -> bool {
    f == vk::Format::D32_SFLOAT_S8_UINT || f == vk::Format::D24_UNORM_S8_UINT || f == vk::Format::D16_UNORM_S8_UINT
}

/// A float colour format: values above 1 (HDR).
fn float_format(f: vk::Format) -> bool {
    f == vk::Format::R32G32B32A32_SFLOAT
        || f == vk::Format::R32G32B32_SFLOAT
        || f == vk::Format::R16G16B16A16_SFLOAT
        || f == vk::Format::B10G11R11_UFLOAT_PACK32
        || f == vk::Format::E5B9G9R9_UFLOAT_PACK32
}

/// The sharpening pipeline for an output format (-1: none - a format the upscaler cannot write).
fn sharpen_variant(f: vk::Format) -> i32 {
    if f == vk::Format::R16G16B16A16_SFLOAT {
        0
    } else if f == vk::Format::R8G8B8A8_UNORM {
        1
    } else if f == vk::Format::A2B10G10R10_UNORM_PACK32 {
        2
    } else if f == vk::Format::B10G11R11_UFLOAT_PACK32 {
        3
    } else if f == vk::Format::R32G32B32A32_SFLOAT {
        4
    } else {
        -1
    }
}

/// The device functions the upscaler uses, loaded through the game's `vkGetDeviceProcAddr` (the original's
/// `Upscaler::Fns`), the three physical-device functions from the Vulkan loader, and the memory properties.
#[derive(Clone, Copy, Default)]
#[allow(non_snake_case)]
struct Fns {
    vkCreateImage: Option<vk::PFN_vkCreateImage>,
    vkDestroyImage: Option<vk::PFN_vkDestroyImage>,
    vkCreateImageView: Option<vk::PFN_vkCreateImageView>,
    vkDestroyImageView: Option<vk::PFN_vkDestroyImageView>,
    vkGetImageMemoryRequirements: Option<vk::PFN_vkGetImageMemoryRequirements>,
    vkAllocateMemory: Option<vk::PFN_vkAllocateMemory>,
    vkFreeMemory: Option<vk::PFN_vkFreeMemory>,
    vkBindImageMemory: Option<vk::PFN_vkBindImageMemory>,
    vkCreateBuffer: Option<vk::PFN_vkCreateBuffer>,
    vkDestroyBuffer: Option<vk::PFN_vkDestroyBuffer>,
    vkGetBufferMemoryRequirements: Option<vk::PFN_vkGetBufferMemoryRequirements>,
    vkBindBufferMemory: Option<vk::PFN_vkBindBufferMemory>,
    vkMapMemory: Option<vk::PFN_vkMapMemory>,
    vkUnmapMemory: Option<vk::PFN_vkUnmapMemory>,
    vkCreateShaderModule: Option<vk::PFN_vkCreateShaderModule>,
    vkDestroyShaderModule: Option<vk::PFN_vkDestroyShaderModule>,
    vkCreateDescriptorSetLayout: Option<vk::PFN_vkCreateDescriptorSetLayout>,
    vkDestroyDescriptorSetLayout: Option<vk::PFN_vkDestroyDescriptorSetLayout>,
    vkCreatePipelineLayout: Option<vk::PFN_vkCreatePipelineLayout>,
    vkDestroyPipelineLayout: Option<vk::PFN_vkDestroyPipelineLayout>,
    vkCreateComputePipelines: Option<vk::PFN_vkCreateComputePipelines>,
    vkDestroyPipeline: Option<vk::PFN_vkDestroyPipeline>,
    vkCreateDescriptorPool: Option<vk::PFN_vkCreateDescriptorPool>,
    vkDestroyDescriptorPool: Option<vk::PFN_vkDestroyDescriptorPool>,
    vkAllocateDescriptorSets: Option<vk::PFN_vkAllocateDescriptorSets>,
    vkUpdateDescriptorSets: Option<vk::PFN_vkUpdateDescriptorSets>,
    vkCreateSampler: Option<vk::PFN_vkCreateSampler>,
    vkDestroySampler: Option<vk::PFN_vkDestroySampler>,
    vkCmdBindPipeline: Option<vk::PFN_vkCmdBindPipeline>,
    vkCmdBindDescriptorSets: Option<vk::PFN_vkCmdBindDescriptorSets>,
    vkCmdDispatch: Option<vk::PFN_vkCmdDispatch>,
    vkCmdPipelineBarrier: Option<vk::PFN_vkCmdPipelineBarrier>,
    vkDeviceWaitIdle: Option<vk::PFN_vkDeviceWaitIdle>,
    vkCmdClearColorImage: Option<vk::PFN_vkCmdClearColorImage>,
    vkCreateQueryPool: Option<vk::PFN_vkCreateQueryPool>,
    vkDestroyQueryPool: Option<vk::PFN_vkDestroyQueryPool>,
    vkCmdResetQueryPool: Option<vk::PFN_vkCmdResetQueryPool>,
    vkCmdWriteTimestamp: Option<vk::PFN_vkCmdWriteTimestamp>,
    vkGetQueryPoolResults: Option<vk::PFN_vkGetQueryPoolResults>,
    vkCmdCopyImageToBuffer: Option<vk::PFN_vkCmdCopyImageToBuffer>,
    // (instance-level, through the loader's exports: the same physical device handle)
    vkGetPhysicalDeviceMemoryProperties: Option<vk::PFN_vkGetPhysicalDeviceMemoryProperties>,
    vkGetPhysicalDeviceProperties: Option<vk::PFN_vkGetPhysicalDeviceProperties>,
    vkGetPhysicalDeviceFormatProperties: Option<vk::PFN_vkGetPhysicalDeviceFormatProperties>,
    mem: vk::PhysicalDeviceMemoryProperties,
}

/// Loads one device function through `gdpa`; a missing one is logged and clears `all`.
macro_rules! ld {
    ($fns:expr, $all:expr, $gdpa:expr, $dev:expr, $name:ident, $ty:ident) => {{
        let p = unsafe { $gdpa($dev, concat!(stringify!($name), "\0").as_ptr() as *const c_char) };
        match p {
            Some(f) => {
                // (the game's PFN_vkVoidFunction, cast to the typed PFN_* as the original does)
                $fns.$name = Some(unsafe { std::mem::transmute::<vk::PFN_vkVoidFunction, vk::$ty>(Some(f)) })
            }
            None => {
                vesta_log(&format!("vulkan: no {}\n", stringify!($name)));
                $all = false;
            }
        }
    }};
}

/// The three physical-device functions: the Vulkan loader's exports (libvulkan on Linux, vulkan-1.dll on Windows).
fn load_phys_fns(fns: &mut Fns, all: &mut bool) {
    #[cfg(windows)]
    let lib = unsafe { libloading::Library::new("vulkan-1.dll") };
    #[cfg(not(windows))]
    let lib = unsafe {
        libloading::Library::new("libvulkan.so.1").or_else(|_| libloading::Library::new("libvulkan.so"))
    };
    if let Ok(lib) = lib {
        // (the loader stays loaded for the process, as the original never dlcloses it)
        let lib: &'static libloading::Library = Box::leak(Box::new(lib));
        unsafe {
            if let Ok(s) = lib.get::<vk::PFN_vkGetPhysicalDeviceMemoryProperties>(b"vkGetPhysicalDeviceMemoryProperties\0") {
                fns.vkGetPhysicalDeviceMemoryProperties = Some(*s);
            }
            if let Ok(s) = lib.get::<vk::PFN_vkGetPhysicalDeviceProperties>(b"vkGetPhysicalDeviceProperties\0") {
                fns.vkGetPhysicalDeviceProperties = Some(*s);
            }
            if let Ok(s) = lib.get::<vk::PFN_vkGetPhysicalDeviceFormatProperties>(b"vkGetPhysicalDeviceFormatProperties\0") {
                fns.vkGetPhysicalDeviceFormatProperties = Some(*s);
            }
        }
    }
    if fns.vkGetPhysicalDeviceMemoryProperties.is_none() {
        #[cfg(windows)]
        let msg = "vulkan: vulkan-1.dll's vkGetPhysicalDeviceMemoryProperties missing\n";
        #[cfg(not(windows))]
        let msg = "vulkan: libvulkan's vkGetPhysicalDeviceMemoryProperties missing\n";
        vesta_log(msg);
        *all = false;
    }
}

/// An image the upscaler made (the original's `Upscaler::Img`).
#[derive(Clone, Copy)]
struct Img {
    image: vk::Image,
    mem: vk::DeviceMemory,
    view: vk::ImageView,
    format: vk::Format,
    w: u32,
    h: u32,
    fresh: bool, // (still UNDEFINED: the first use moves it to GENERAL and clears it)
}

impl Default for Img {
    fn default() -> Self {
        Self {
            image: vk::Image::null(),
            mem: vk::DeviceMemory::null(),
            view: vk::ImageView::null(),
            format: vk::Format::UNDEFINED,
            w: 0,
            h: 0,
            fresh: true,
        }
    }
}

/// Destroyed once the GPU is surely done with it: kRing frames later (the original's `Garbage`).
#[derive(Clone, Copy)]
struct Garbage {
    frame: u64,
    view: vk::ImageView,
    img: Img,
}

/// One of the game's images as the passes use it: the layout it came in and the one the passes read it in.
#[derive(Clone, Copy, Default)]
struct Use {
    which: u8,
    image: vk::Image,
    format: vk::Format,
    orig: vk::ImageLayout,
    to: vk::ImageLayout,
}
const U_COLOR: u8 = 0;
const U_DEPTH: u8 = 1;
const U_MV: u8 = 2;
const U_EXPO: u8 = 3;
const U_REAC: u8 = 4;
const U_OUT: u8 = 5;

/// The memory type with every property of `want`, from `bits` (the original's `Upscaler::memoryType`).
fn memory_type(fns: &Fns, bits: u32, want: vk::MemoryPropertyFlags) -> u32 {
    for i in 0..fns.mem.memory_type_count {
        if (bits & (1u32 << i)) != 0 && (fns.mem.memory_types[i as usize].property_flags & want) == want {
            return i;
        }
    }
    u32::MAX
}

/// The passes' constants into a slot of the uniform buffer's ring (the original's `memcpy(uboMap_ + off, &k, ...)`).
///
/// Safety: `map` is the mapped uniform buffer and `off` is a slot's offset within it.
unsafe fn ubo_write<T>(map: *mut u8, off: vk::DeviceSize, v: &T) {
    std::ptr::copy_nonoverlapping(
        v as *const T as *const u8,
        map.add(off as usize),
        std::mem::size_of::<T>(),
    );
}

/// One image the upscaler owns: created, memory, view (the original's `Upscaler::makeImage`).
fn make_image(fns: &Fns, dev: vk::Device, t: &mut Img, w: u32, h: u32, f: vk::Format) -> bool {
    let mut ic = vk::ImageCreateInfo::default();
    ic.image_type = vk::ImageType::TYPE_2D;
    ic.format = f;
    ic.extent = vk::Extent3D { width: w, height: h, depth: 1 };
    ic.mip_levels = 1;
    ic.array_layers = 1;
    ic.samples = vk::SampleCountFlags::TYPE_1;
    ic.tiling = vk::ImageTiling::OPTIMAL;
    ic.usage = vk::ImageUsageFlags::STORAGE
        | vk::ImageUsageFlags::SAMPLED
        | vk::ImageUsageFlags::TRANSFER_DST
        | vk::ImageUsageFlags::TRANSFER_SRC;
    ic.initial_layout = vk::ImageLayout::UNDEFINED;
    if unsafe { (fns.vkCreateImage.unwrap())(dev, &ic, std::ptr::null(), &mut t.image) } != vk::Result::SUCCESS {
        vesta_log(&format!("vulkan: image {}x{} failed\n", w, h));
        return false;
    }
    let mut mr = vk::MemoryRequirements { size: 0, alignment: 0, memory_type_bits: 0 };
    unsafe { (fns.vkGetImageMemoryRequirements.unwrap())(dev, t.image, &mut mr) };
    let mut ma = vk::MemoryAllocateInfo::default();
    ma.allocation_size = mr.size;
    ma.memory_type_index = memory_type(fns, mr.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL);
    if ma.memory_type_index == u32::MAX {
        ma.memory_type_index = memory_type(fns, mr.memory_type_bits, vk::MemoryPropertyFlags::empty());
    }
    if unsafe { (fns.vkAllocateMemory.unwrap())(dev, &ma, std::ptr::null(), &mut t.mem) } != vk::Result::SUCCESS {
        vesta_log("vulkan: image memory failed\n");
        return false;
    }
    let _ = unsafe { (fns.vkBindImageMemory.unwrap())(dev, t.image, t.mem, 0) };
    let mut vc = vk::ImageViewCreateInfo::default();
    vc.image = t.image;
    vc.view_type = vk::ImageViewType::TYPE_2D;
    vc.format = f;
    vc.subresource_range = vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    };
    if unsafe { (fns.vkCreateImageView.unwrap())(dev, &vc, std::ptr::null(), &mut t.view) } != vk::Result::SUCCESS {
        vesta_log("vulkan: image view failed\n");
        return false;
    }
    t.format = f;
    t.w = w;
    t.h = h;
    t.fresh = true;
    true
}

/// Drops an image into the destroy-later ring (the original's `Upscaler::dropImage`).
fn drop_into(garbage: &mut Vec<Garbage>, frames: u64, t: &mut Img) {
    if t.image != vk::Image::null() || t.view != vk::ImageView::null() {
        garbage.push(Garbage { frame: frames, view: vk::ImageView::null(), img: *t });
    }
    *t = Img::default();
}

/// One pass: its descriptor set written (the sampled images - the dummy where none -, the storage images, the
/// constants), the pipeline bound, the groups dispatched (the original's `run` lambda).
#[allow(clippy::too_many_arguments)]
fn run_pass(
    fns: &Fns,
    dev: vk::Device,
    cb: vk::CommandBuffer,
    pipe_layout: vk::PipelineLayout,
    ubo_buf: vk::Buffer,
    dummy_view: vk::ImageView,
    sets: &[vk::DescriptorSet],
    set_index: &mut usize,
    pso: vk::Pipeline,
    sampled: [vk::ImageView; K_SAMPLED],
    sampled_layout: [vk::ImageLayout; K_SAMPLED],
    storage: [vk::ImageView; K_STORAGE],
    ubo_offset: vk::DeviceSize,
    gx: u32,
    gy: u32,
    ubo_size: vk::DeviceSize,
) {
    let set = sets[*set_index];
    *set_index += 1;
    let mut si = [vk::DescriptorImageInfo::default(); K_SAMPLED];
    let mut ui = [vk::DescriptorImageInfo::default(); K_STORAGE];
    let bi = vk::DescriptorBufferInfo { buffer: ubo_buf, offset: ubo_offset, range: ubo_size };
    let mut w: Vec<vk::WriteDescriptorSet> = Vec::with_capacity(1 + K_SAMPLED + K_STORAGE);
    w.push(vk::WriteDescriptorSet {
        dst_set: set,
        dst_binding: K_BIND_UBO,
        dst_array_element: 0,
        descriptor_count: 1,
        descriptor_type: vk::DescriptorType::UNIFORM_BUFFER,
        p_buffer_info: &bi,
        ..Default::default()
    });
    for i in 0..K_SAMPLED {
        let has = sampled[i] != vk::ImageView::null();
        si[i] = vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: if has { sampled[i] } else { dummy_view },
            image_layout: if has { sampled_layout[i] } else { vk::ImageLayout::GENERAL },
        };
        w.push(vk::WriteDescriptorSet {
            dst_set: set,
            dst_binding: K_BIND_SAMPLED + i as u32,
            dst_array_element: 0,
            descriptor_count: 1,
            descriptor_type: vk::DescriptorType::SAMPLED_IMAGE,
            p_image_info: &si[i],
            ..Default::default()
        });
    }
    for i in 0..K_STORAGE {
        if storage[i] == vk::ImageView::null() {
            continue;
        }
        ui[i] = vk::DescriptorImageInfo {
            sampler: vk::Sampler::null(),
            image_view: storage[i],
            image_layout: vk::ImageLayout::GENERAL,
        };
        w.push(vk::WriteDescriptorSet {
            dst_set: set,
            dst_binding: K_BIND_STORAGE + i as u32,
            dst_array_element: 0,
            descriptor_count: 1,
            descriptor_type: vk::DescriptorType::STORAGE_IMAGE,
            p_image_info: &ui[i],
            ..Default::default()
        });
    }
    unsafe {
        (fns.vkUpdateDescriptorSets.unwrap())(dev, w.len() as u32, w.as_ptr(), 0, std::ptr::null());
        (fns.vkCmdBindPipeline.unwrap())(cb, vk::PipelineBindPoint::COMPUTE, pso);
        (fns.vkCmdBindDescriptorSets.unwrap())(
            cb,
            vk::PipelineBindPoint::COMPUTE,
            pipe_layout,
            0,
            1,
            &set,
            0,
            std::ptr::null(),
        );
        (fns.vkCmdDispatch.unwrap())(cb, gx, gy, 1);
    }
}

/// The barrier between two passes (the original's `compute_barrier` lambda).
fn compute_barrier(fns: &Fns, cb: vk::CommandBuffer) {
    let mb = vk::MemoryBarrier {
        src_access_mask: vk::AccessFlags::SHADER_WRITE,
        dst_access_mask: vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
        ..Default::default()
    };
    unsafe {
        (fns.vkCmdPipelineBarrier.unwrap())(
            cb,
            vk::PipelineStageFlags::COMPUTE_SHADER,
            vk::PipelineStageFlags::COMPUTE_SHADER,
            vk::DependencyFlags::empty(),
            1,
            &mb,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
        );
    }
}

/// Which pipeline a shader builds in `init` (the original's array of pipeline pointers).
#[derive(Clone, Copy)]
enum Pso {
    Convert,
    Motion,
    Upscale(usize, usize),
    Sharpen(usize),
    AoPrep,
    AoFilter,
    AoMain16,
    AoLut,
    AoCacao,
    AoCacao2,
    AoMipAll,
    AoCurve,
    AoAtrous,
    AoLocal,
    AoTemporal,
    AoComp,
}

/// The Vulkan upscaler.
pub struct Upscaler {
    dev: vk::Device,
    phys: vk::PhysicalDevice,
    ci: VestaCreateInfo,
    s: VestaSettings,
    ok: bool,
    fns: Fns,
    sampler: vk::Sampler,
    set_layout: vk::DescriptorSetLayout,
    pipe_layout: vk::PipelineLayout,
    pso_convert: vk::Pipeline,
    pso_motion: vk::Pipeline,
    // (per output format: rgba16f, rgba8, rgb10a2, r11g11b10f, rgba32f; the upscale per history format too: RGB10A2,
    // RGBA16F)
    pso_upscale: [[vk::Pipeline; 5]; 2],
    pso_sharpen: [vk::Pipeline; 5],
    // (EXPERIMENTAL, Relight: prepass, main, filter, temporal, compose)
    pso_ao_prep: vk::Pipeline,
    pso_ao_filter: vk::Pipeline,
    pso_ao_temporal: vk::Pipeline,
    pso_ao_comp: vk::Pipeline,
    pso_ao_main16: vk::Pipeline,
    pso_ao_lut: vk::Pipeline,
    pso_ao_cacao: vk::Pipeline,
    pso_ao_mip_all: vk::Pipeline,
    pso_ao_cacao2: vk::Pipeline,
    pso_ao_curve: vk::Pipeline,
    pso_ao_atrous: vk::Pipeline,
    pso_ao_local: vk::Pipeline,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    ubo: vk::Buffer,
    ubo_mem: vk::DeviceMemory,
    ubo_map: *mut u8,
    ubo_stride: u32,
    mda: [Img; 2],
    hist: [Img; 2],
    aux: [Img; 2],
    stab: [Img; 2],
    change1: Img,
    dummy: Img,
    mom: [Img; 2], // (the temporal clip box's luma moments)
    expo: [Img; 2], // (the auto exposure, 1 x 1: the game asked for it and gave none)
    // (EXPERIMENTAL, Relight, as on D3D12: normal and depth, occlusion and bounce, the filter's x, the colour;
    // the temporal smoothing's history and its depth, ping-ponged - ao_cur this frame's; ao_ok valid, ao_last written)
    ao_nd: Img,
    ao_res: Img,
    ao_f: Img,
    ao_col: Img,
    ao_h: [Img; 2],
    ao_hd: [Img; 2],
    ao_mip: [Img; 4], // (the depth mips 1 - 4, mips on)
    ao_lut: Img,      // (the occluder lookup table - ao_lut_made: built -)
    ao_half: Img,     // (the half-size main pass' target)
    // (... half resolution, FastGI's: the filter's scratch, the normal and depth, the temporal smoothing's history and
    // its depth, all at half size; ao_last_half: the last frame's mode - the history is either size's)
    ao_half_f: Img,
    ao_nd_half: Img,
    ao_hh: [Img; 2],
    ao_hdh: [Img; 2],
    // (... the normal and depth packed (render and half size: ao_pack_nd), the curve's table (ao_curve_lut -
    // curve_key: the curve it was built for), the local exposure's area luma)
    ao_nd_p: Img,
    ao_nd_half_p: Img,
    ao_curve_lut: Img,
    ao_local: Img,
    curve_key: [f32; 26],
    ao_last_half: bool,
    ao_lut_made: bool,
    ao_cur: i32,
    ao_ok: bool,
    ao_last: u64,
    hist10: bool, // (RGB10A2 is a storage format on this device: the history can be 10 bits)
    split: bool,
    garbage: Vec<Garbage>,
    cur: i32,
    tex_valid: bool,
    frames: u64,
    prev_jit: [f32; 2],
    hdr_from_format: bool, // (logged: a float colour without the HDR flag)
    // the passes' GPU time (the menu's graph): two timestamps a frame into a ring, read back kTimeRing frames later
    time_q: vk::QueryPool,
    tick_ms: f64, // (ms per timestamp tick; 0: no timing)
}

impl Upscaler {
    /// Builds the upscaler for a Vulkan device (the original's `Upscaler` constructor).
    pub fn new(
        device: vk::Device,
        phys: vk::PhysicalDevice,
        gdpa: vk::PFN_vkGetDeviceProcAddr,
        ci: &VestaCreateInfo,
        s: &VestaSettings,
    ) -> Self {
        let null_pso = vk::Pipeline::null();
        let mut u = Upscaler {
            dev: device,
            phys,
            ci: *ci,
            s: s.clone(),
            ok: false,
            fns: Fns::default(),
            sampler: vk::Sampler::null(),
            set_layout: vk::DescriptorSetLayout::null(),
            pipe_layout: vk::PipelineLayout::null(),
            pso_convert: null_pso,
            pso_motion: null_pso,
            pso_upscale: [[null_pso; 5]; 2],
            pso_sharpen: [null_pso; 5],
            pso_ao_prep: null_pso,
            pso_ao_filter: null_pso,
            pso_ao_temporal: null_pso,
            pso_ao_comp: null_pso,
            pso_ao_main16: null_pso,
            pso_ao_lut: null_pso,
            pso_ao_cacao: null_pso,
            pso_ao_mip_all: null_pso,
            pso_ao_cacao2: null_pso,
            pso_ao_curve: null_pso,
            pso_ao_atrous: null_pso,
            pso_ao_local: null_pso,
            pool: vk::DescriptorPool::null(),
            sets: Vec::new(),
            ubo: vk::Buffer::null(),
            ubo_mem: vk::DeviceMemory::null(),
            ubo_map: std::ptr::null_mut(),
            ubo_stride: 256,
            mda: [Img::default(); 2],
            hist: [Img::default(); 2],
            aux: [Img::default(); 2],
            stab: [Img::default(); 2],
            change1: Img::default(),
            dummy: Img::default(),
            mom: [Img::default(); 2],
            expo: [Img::default(); 2],
            ao_nd: Img::default(),
            ao_res: Img::default(),
            ao_f: Img::default(),
            ao_col: Img::default(),
            ao_h: [Img::default(); 2],
            ao_hd: [Img::default(); 2],
            ao_mip: [Img::default(); 4],
            ao_lut: Img::default(),
            ao_half: Img::default(),
            ao_half_f: Img::default(),
            ao_nd_half: Img::default(),
            ao_hh: [Img::default(); 2],
            ao_hdh: [Img::default(); 2],
            ao_nd_p: Img::default(),
            ao_nd_half_p: Img::default(),
            ao_curve_lut: Img::default(),
            ao_local: Img::default(),
            curve_key: [0.0; 26],
            ao_last_half: false,
            ao_lut_made: false,
            ao_cur: 0,
            ao_ok: false,
            ao_last: u64::MAX,
            hist10: false,
            split: false,
            garbage: Vec::new(),
            cur: 0,
            tex_valid: false,
            frames: 0,
            prev_jit: [0.0; 2],
            hdr_from_format: false,
            time_q: vk::QueryPool::null(),
            tick_ms: 0.0,
        };
        let mut all = true;
        {
            let fns = &mut u.fns;
            ld!(fns, all, gdpa, device, vkCreateImage, PFN_vkCreateImage);
            ld!(fns, all, gdpa, device, vkDestroyImage, PFN_vkDestroyImage);
            ld!(fns, all, gdpa, device, vkCreateImageView, PFN_vkCreateImageView);
            ld!(fns, all, gdpa, device, vkDestroyImageView, PFN_vkDestroyImageView);
            ld!(fns, all, gdpa, device, vkGetImageMemoryRequirements, PFN_vkGetImageMemoryRequirements);
            ld!(fns, all, gdpa, device, vkAllocateMemory, PFN_vkAllocateMemory);
            ld!(fns, all, gdpa, device, vkFreeMemory, PFN_vkFreeMemory);
            ld!(fns, all, gdpa, device, vkBindImageMemory, PFN_vkBindImageMemory);
            ld!(fns, all, gdpa, device, vkCreateBuffer, PFN_vkCreateBuffer);
            ld!(fns, all, gdpa, device, vkDestroyBuffer, PFN_vkDestroyBuffer);
            ld!(fns, all, gdpa, device, vkGetBufferMemoryRequirements, PFN_vkGetBufferMemoryRequirements);
            ld!(fns, all, gdpa, device, vkBindBufferMemory, PFN_vkBindBufferMemory);
            ld!(fns, all, gdpa, device, vkMapMemory, PFN_vkMapMemory);
            ld!(fns, all, gdpa, device, vkUnmapMemory, PFN_vkUnmapMemory);
            ld!(fns, all, gdpa, device, vkCreateShaderModule, PFN_vkCreateShaderModule);
            ld!(fns, all, gdpa, device, vkDestroyShaderModule, PFN_vkDestroyShaderModule);
            ld!(fns, all, gdpa, device, vkCreateDescriptorSetLayout, PFN_vkCreateDescriptorSetLayout);
            ld!(fns, all, gdpa, device, vkDestroyDescriptorSetLayout, PFN_vkDestroyDescriptorSetLayout);
            ld!(fns, all, gdpa, device, vkCreatePipelineLayout, PFN_vkCreatePipelineLayout);
            ld!(fns, all, gdpa, device, vkDestroyPipelineLayout, PFN_vkDestroyPipelineLayout);
            ld!(fns, all, gdpa, device, vkCreateComputePipelines, PFN_vkCreateComputePipelines);
            ld!(fns, all, gdpa, device, vkDestroyPipeline, PFN_vkDestroyPipeline);
            ld!(fns, all, gdpa, device, vkCreateDescriptorPool, PFN_vkCreateDescriptorPool);
            ld!(fns, all, gdpa, device, vkDestroyDescriptorPool, PFN_vkDestroyDescriptorPool);
            ld!(fns, all, gdpa, device, vkAllocateDescriptorSets, PFN_vkAllocateDescriptorSets);
            ld!(fns, all, gdpa, device, vkUpdateDescriptorSets, PFN_vkUpdateDescriptorSets);
            ld!(fns, all, gdpa, device, vkCreateSampler, PFN_vkCreateSampler);
            ld!(fns, all, gdpa, device, vkDestroySampler, PFN_vkDestroySampler);
            ld!(fns, all, gdpa, device, vkCmdBindPipeline, PFN_vkCmdBindPipeline);
            ld!(fns, all, gdpa, device, vkCmdBindDescriptorSets, PFN_vkCmdBindDescriptorSets);
            ld!(fns, all, gdpa, device, vkCmdDispatch, PFN_vkCmdDispatch);
            ld!(fns, all, gdpa, device, vkCmdPipelineBarrier, PFN_vkCmdPipelineBarrier);
            ld!(fns, all, gdpa, device, vkDeviceWaitIdle, PFN_vkDeviceWaitIdle);
            ld!(fns, all, gdpa, device, vkCmdClearColorImage, PFN_vkCmdClearColorImage);
            ld!(fns, all, gdpa, device, vkCreateQueryPool, PFN_vkCreateQueryPool);
            ld!(fns, all, gdpa, device, vkDestroyQueryPool, PFN_vkDestroyQueryPool);
            ld!(fns, all, gdpa, device, vkCmdResetQueryPool, PFN_vkCmdResetQueryPool);
            ld!(fns, all, gdpa, device, vkCmdWriteTimestamp, PFN_vkCmdWriteTimestamp);
            ld!(fns, all, gdpa, device, vkGetQueryPoolResults, PFN_vkGetQueryPoolResults);
            ld!(fns, all, gdpa, device, vkCmdCopyImageToBuffer, PFN_vkCmdCopyImageToBuffer);
        }
        load_phys_fns(&mut u.fns, &mut all);
        u.ok = all && u.init();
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

    /// The comparison: the output's right half left to what the game's own upscaler wrote there first.
    pub fn set_split(&mut self, on: bool) {
        self.split = on;
    }

    fn init(&mut self) -> bool {
        let fns = self.fns;
        let dev = self.dev;
        let phys = self.phys;
        unsafe { (fns.vkGetPhysicalDeviceMemoryProperties.unwrap())(phys, &mut self.fns.mem) };
        if let Some(get_props) = fns.vkGetPhysicalDeviceProperties {
            let mut p = vk::PhysicalDeviceProperties::default();
            unsafe { get_props(phys, &mut p) };
            let mut name = String::new();
            for &c in p.device_name.iter() {
                if c == 0 {
                    break;
                }
                name.push(c as u8 as char);
            }
            vesta_log(&format!(
                "GPU: {} (vendor 0x{:04x}, Vulkan {}.{})\n",
                name,
                p.vendor_id,
                p.api_version >> 22,
                (p.api_version >> 12) & 0x3ff
            ));
            let a = p.limits.min_uniform_buffer_offset_alignment as u32;
            if a > self.ubo_stride {
                self.ubo_stride = a;
            }
            // (the timestamps: every graphics and compute queue has them where timestampComputeAndGraphics - the
            // game's queue is not ours to ask)
            if p.limits.timestamp_compute_and_graphics != 0 && p.limits.timestamp_period > 0.0 {
                self.tick_ms = p.limits.timestamp_period as f64 * 1e-6;
            }
        }
        // the extended storage formats the passes write: the stability levels (R8G8), the history RGB10A2 (else
        // RGBA16F)
        let storage = |f: vk::Format| -> bool {
            let Some(get_fp) = fns.vkGetPhysicalDeviceFormatProperties else { return true };
            let mut fp = vk::FormatProperties {
                linear_tiling_features: vk::FormatFeatureFlags::empty(),
                optimal_tiling_features: vk::FormatFeatureFlags::empty(),
                buffer_features: vk::FormatFeatureFlags::empty(),
            };
            unsafe { get_fp(phys, f, &mut fp) };
            (fp.optimal_tiling_features & vk::FormatFeatureFlags::STORAGE_IMAGE) != vk::FormatFeatureFlags::empty()
        };
        if !storage(vk::Format::R8G8_UNORM) {
            vesta_log("vulkan: R8G8 is not a storage format on this GPU (the stability levels)\n");
            return false;
        }
        self.hist10 = storage(vk::Format::A2B10G10R10_UNORM_PACK32);
        if !self.hist10 {
            vesta_log("vulkan: RGB10A2 is not a storage format on this GPU - the history RGBA16F\n");
        }
        let mut sc = vk::SamplerCreateInfo::default();
        sc.mag_filter = vk::Filter::LINEAR;
        sc.min_filter = vk::Filter::LINEAR;
        sc.mipmap_mode = vk::SamplerMipmapMode::LINEAR;
        sc.address_mode_u = vk::SamplerAddressMode::CLAMP_TO_EDGE;
        sc.address_mode_v = vk::SamplerAddressMode::CLAMP_TO_EDGE;
        sc.address_mode_w = vk::SamplerAddressMode::CLAMP_TO_EDGE;
        sc.max_lod = vk::LOD_CLAMP_NONE;
        let mut sampler = vk::Sampler::null();
        if unsafe { (fns.vkCreateSampler.unwrap())(dev, &sc, std::ptr::null(), &mut sampler) } != vk::Result::SUCCESS {
            vesta_log("vulkan: vkCreateSampler failed\n");
            return false;
        }
        self.sampler = sampler;
        // the set: the constants, 9 sampled images, 4 storage images, the sampler (build.sh's register shifts)
        let mut b: Vec<vk::DescriptorSetLayoutBinding> = Vec::with_capacity(1 + K_SAMPLED + K_STORAGE + 1);
        b.push(vk::DescriptorSetLayoutBinding {
            binding: K_BIND_UBO,
            descriptor_type: vk::DescriptorType::UNIFORM_BUFFER,
            descriptor_count: 1,
            stage_flags: vk::ShaderStageFlags::COMPUTE,
            p_immutable_samplers: std::ptr::null(),
            ..Default::default()
        });
        for i in 0..K_SAMPLED {
            b.push(vk::DescriptorSetLayoutBinding {
                binding: K_BIND_SAMPLED + i as u32,
                descriptor_type: vk::DescriptorType::SAMPLED_IMAGE,
                descriptor_count: 1,
                stage_flags: vk::ShaderStageFlags::COMPUTE,
                p_immutable_samplers: std::ptr::null(),
                ..Default::default()
            });
        }
        for i in 0..K_STORAGE {
            b.push(vk::DescriptorSetLayoutBinding {
                binding: K_BIND_STORAGE + i as u32,
                descriptor_type: vk::DescriptorType::STORAGE_IMAGE,
                descriptor_count: 1,
                stage_flags: vk::ShaderStageFlags::COMPUTE,
                p_immutable_samplers: std::ptr::null(),
                ..Default::default()
            });
        }
        b.push(vk::DescriptorSetLayoutBinding {
            binding: K_BIND_SAMPLER,
            descriptor_type: vk::DescriptorType::SAMPLER,
            descriptor_count: 1,
            stage_flags: vk::ShaderStageFlags::COMPUTE,
            p_immutable_samplers: &sampler,
            ..Default::default()
        });
        let mut lc = vk::DescriptorSetLayoutCreateInfo::default();
        lc.binding_count = b.len() as u32;
        lc.p_bindings = b.as_ptr();
        let mut set_layout = vk::DescriptorSetLayout::null();
        if unsafe { (fns.vkCreateDescriptorSetLayout.unwrap())(dev, &lc, std::ptr::null(), &mut set_layout) }
            != vk::Result::SUCCESS
        {
            vesta_log("vulkan: set layout failed\n");
            return false;
        }
        self.set_layout = set_layout;
        let mut plc = vk::PipelineLayoutCreateInfo::default();
        plc.set_layout_count = 1;
        plc.p_set_layouts = &set_layout;
        let mut pipe_layout = vk::PipelineLayout::null();
        if unsafe { (fns.vkCreatePipelineLayout.unwrap())(dev, &plc, std::ptr::null(), &mut pipe_layout) }
            != vk::Result::SUCCESS
        {
            vesta_log("vulkan: pipeline layout failed\n");
            return false;
        }
        self.pipe_layout = pipe_layout;
        let cs: [(&[u8], Pso, &str); 29] = [
            (shaders::SPV_CONVERT, Pso::Convert, "convert"),
            (shaders::SPV_MOTION, Pso::Motion, "motion"),
            (shaders::SPV_UPSCALE_H10_RGBA16F, Pso::Upscale(0, 0), "upscale h10 rgba16f"),
            (shaders::SPV_UPSCALE_H10_RGBA8, Pso::Upscale(0, 1), "upscale h10 rgba8"),
            (shaders::SPV_UPSCALE_H10_RGB10A2, Pso::Upscale(0, 2), "upscale h10 rgb10a2"),
            (shaders::SPV_UPSCALE_H10_R11G11B10F, Pso::Upscale(0, 3), "upscale h10 r11g11b10f"),
            (shaders::SPV_UPSCALE_H10_RGBA32F, Pso::Upscale(0, 4), "upscale h10 rgba32f"),
            (shaders::SPV_UPSCALE_H16_RGBA16F, Pso::Upscale(1, 0), "upscale h16 rgba16f"),
            (shaders::SPV_UPSCALE_H16_RGBA8, Pso::Upscale(1, 1), "upscale h16 rgba8"),
            (shaders::SPV_UPSCALE_H16_RGB10A2, Pso::Upscale(1, 2), "upscale h16 rgb10a2"),
            (shaders::SPV_UPSCALE_H16_R11G11B10F, Pso::Upscale(1, 3), "upscale h16 r11g11b10f"),
            (shaders::SPV_UPSCALE_H16_RGBA32F, Pso::Upscale(1, 4), "upscale h16 rgba32f"),
            (shaders::SPV_SHARPEN_RGBA16F, Pso::Sharpen(0), "sharpen rgba16f"),
            (shaders::SPV_SHARPEN_RGBA8, Pso::Sharpen(1), "sharpen rgba8"),
            (shaders::SPV_SHARPEN_RGB10A2, Pso::Sharpen(2), "sharpen rgb10a2"),
            (shaders::SPV_SHARPEN_R11G11B10F, Pso::Sharpen(3), "sharpen r11g11b10f"),
            (shaders::SPV_SHARPEN_RGBA32F, Pso::Sharpen(4), "sharpen rgba32f"),
            (shaders::SPV_AOPREP, Pso::AoPrep, "ao prepass"),
            (shaders::SPV_AOFILTER, Pso::AoFilter, "ao filter"),
            (shaders::SPV_AOMAIN16, Pso::AoMain16, "ao (16 x 16)"),
            (shaders::SPV_AOLUT, Pso::AoLut, "ao lookup table"),
            (shaders::SPV_AOCACAO, Pso::AoCacao, "ao CACAO blur"),
            (shaders::SPV_AOCACAO2, Pso::AoCacao2, "ao CACAO blur (2 passes in one)"),
            (shaders::SPV_AOMIPALL, Pso::AoMipAll, "ao mips (one pass)"),
            (shaders::SPV_AOCURVE, Pso::AoCurve, "ao curve table"),
            (shaders::SPV_AOATROUS, Pso::AoAtrous, "ao a-trous filter"),
            (shaders::SPV_AOLOCAL, Pso::AoLocal, "ao area luma"),
            (shaders::SPV_AOTEMPORAL, Pso::AoTemporal, "ao temporal"),
            (shaders::SPV_AOCOMPOSE, Pso::AoComp, "ao compose"),
        ];
        for (code, tgt, name) in cs {
            if matches!(tgt, Pso::Upscale(0, _)) && !self.hist10 {
                continue; // (no RGB10A2 history here)
            }
            let words = shaders::words(code);
            let mut mc = vk::ShaderModuleCreateInfo::default();
            mc.code_size = code.len();
            mc.p_code = words.as_ptr();
            let mut m = vk::ShaderModule::null();
            if unsafe { (fns.vkCreateShaderModule.unwrap())(dev, &mc, std::ptr::null(), &mut m) }
                != vk::Result::SUCCESS
            {
                vesta_log(&format!("vulkan: shader {} failed\n", name));
                return false;
            }
            let mut pc = vk::ComputePipelineCreateInfo::default();
            pc.stage = vk::PipelineShaderStageCreateInfo {
                stage: vk::ShaderStageFlags::COMPUTE,
                module: m,
                p_name: b"main\0".as_ptr() as *const c_char,
                ..Default::default()
            };
            pc.layout = pipe_layout;
            let mut pso = vk::Pipeline::null();
            let r = unsafe {
                (fns.vkCreateComputePipelines.unwrap())(
                    dev,
                    vk::PipelineCache::null(),
                    1,
                    &pc,
                    std::ptr::null(),
                    &mut pso,
                )
            };
            unsafe { (fns.vkDestroyShaderModule.unwrap())(dev, m, std::ptr::null()) };
            if r != vk::Result::SUCCESS {
                vesta_log(&format!("vulkan: pipeline {} failed ({})\n", name, r.as_raw()));
                return false;
            }
            match tgt {
                Pso::Convert => self.pso_convert = pso,
                Pso::Motion => self.pso_motion = pso,
                Pso::Upscale(h, v) => self.pso_upscale[h][v] = pso,
                Pso::Sharpen(v) => self.pso_sharpen[v] = pso,
                Pso::AoPrep => self.pso_ao_prep = pso,
                Pso::AoFilter => self.pso_ao_filter = pso,
                Pso::AoMain16 => self.pso_ao_main16 = pso,
                Pso::AoLut => self.pso_ao_lut = pso,
                Pso::AoCacao => self.pso_ao_cacao = pso,
                Pso::AoCacao2 => self.pso_ao_cacao2 = pso,
                Pso::AoMipAll => self.pso_ao_mip_all = pso,
                Pso::AoCurve => self.pso_ao_curve = pso,
                Pso::AoAtrous => self.pso_ao_atrous = pso,
                Pso::AoLocal => self.pso_ao_local = pso,
                Pso::AoTemporal => self.pso_ao_temporal = pso,
                Pso::AoComp => self.pso_ao_comp = pso,
            }
        }
        // the descriptor ring and the constants ring
        let sets = K_RING * K_SETS_PER_FRAME;
        let ps = [
            vk::DescriptorPoolSize { ty: vk::DescriptorType::UNIFORM_BUFFER, descriptor_count: sets },
            vk::DescriptorPoolSize { ty: vk::DescriptorType::SAMPLED_IMAGE, descriptor_count: sets * K_SAMPLED as u32 },
            vk::DescriptorPoolSize { ty: vk::DescriptorType::STORAGE_IMAGE, descriptor_count: sets * K_STORAGE as u32 },
            vk::DescriptorPoolSize { ty: vk::DescriptorType::SAMPLER, descriptor_count: sets },
        ];
        let mut pci = vk::DescriptorPoolCreateInfo::default();
        pci.max_sets = sets;
        pci.pool_size_count = 4;
        pci.p_pool_sizes = ps.as_ptr();
        let mut pool = vk::DescriptorPool::null();
        if unsafe { (fns.vkCreateDescriptorPool.unwrap())(dev, &pci, std::ptr::null(), &mut pool) }
            != vk::Result::SUCCESS
        {
            vesta_log("vulkan: descriptor pool failed\n");
            return false;
        }
        self.pool = pool;
        self.sets = vec![vk::DescriptorSet::null(); sets as usize];
        let layouts = vec![set_layout; sets as usize];
        let mut ai = vk::DescriptorSetAllocateInfo::default();
        ai.descriptor_pool = pool;
        ai.descriptor_set_count = sets;
        ai.p_set_layouts = layouts.as_ptr();
        if unsafe { (fns.vkAllocateDescriptorSets.unwrap())(dev, &ai, self.sets.as_mut_ptr()) }
            != vk::Result::SUCCESS
        {
            vesta_log("vulkan: descriptor sets failed\n");
            return false;
        }
        let mut bc = vk::BufferCreateInfo::default();
        bc.size = self.ubo_stride as u64 * K_RING as u64 * K_UBOS_PER_FRAME as u64;
        bc.usage = vk::BufferUsageFlags::UNIFORM_BUFFER;
        let mut ubo = vk::Buffer::null();
        if unsafe { (fns.vkCreateBuffer.unwrap())(dev, &bc, std::ptr::null(), &mut ubo) } != vk::Result::SUCCESS {
            vesta_log("vulkan: buffer failed\n");
            return false;
        }
        self.ubo = ubo;
        let mut mr = vk::MemoryRequirements { size: 0, alignment: 0, memory_type_bits: 0 };
        unsafe { (fns.vkGetBufferMemoryRequirements.unwrap())(dev, ubo, &mut mr) };
        let mut ma = vk::MemoryAllocateInfo::default();
        ma.allocation_size = mr.size;
        ma.memory_type_index = memory_type(
            &self.fns,
            mr.memory_type_bits,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        );
        let mut ubo_mem = vk::DeviceMemory::null();
        if ma.memory_type_index == u32::MAX
            || unsafe { (fns.vkAllocateMemory.unwrap())(dev, &ma, std::ptr::null(), &mut ubo_mem) }
                != vk::Result::SUCCESS
        {
            vesta_log("vulkan: buffer memory failed\n");
            return false;
        }
        self.ubo_mem = ubo_mem;
        let _ = unsafe { (fns.vkBindBufferMemory.unwrap())(dev, ubo, ubo_mem, 0) };
        let mut map: *mut c_void = std::ptr::null_mut();
        if unsafe {
            (fns.vkMapMemory.unwrap())(dev, ubo_mem, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty(), &mut map)
        } != vk::Result::SUCCESS
        {
            vesta_log("vulkan: map failed\n");
            return false;
        }
        self.ubo_map = map as *mut u8;
        // (a 1 x 1 image for the sampled bindings a pass leaves empty)
        if !make_image(&self.fns, dev, &mut self.dummy, 1, 1, vk::Format::R16G16B16A16_SFLOAT) {
            return false;
        }
        if self.tick_ms > 0.0 {
            let mut qc = vk::QueryPoolCreateInfo::default();
            qc.query_type = vk::QueryType::TIMESTAMP;
            qc.query_count = 2 * K_TIME_RING;
            let mut time_q = vk::QueryPool::null();
            if unsafe { (fns.vkCreateQueryPool.unwrap())(dev, &qc, std::ptr::null(), &mut time_q) }
                != vk::Result::SUCCESS
            {
                self.time_q = vk::QueryPool::null();
                self.tick_ms = 0.0;
            } else {
                self.time_q = time_q;
            }
        }
        true
    }

    /// Drops the core images (mda, hist, aux, stab, mom, expo, change1) into the destroy-later ring (the original's
    /// per-dispatch drop list).
    fn drop_core(&mut self) {
        let frames = self.frames;
        let garbage = &mut self.garbage;
        let [mda0, mda1] = &mut self.mda;
        let [hist0, hist1] = &mut self.hist;
        let [aux0, aux1] = &mut self.aux;
        let [stab0, stab1] = &mut self.stab;
        let [mom0, mom1] = &mut self.mom;
        let [expo0, expo1] = &mut self.expo;
        let imgs: [&mut Img; 13] = [
            mda0, mda1, hist0, hist1, aux0, aux1, stab0, stab1, mom0, mom1, expo0, expo1, &mut self.change1,
        ];
        for t in imgs {
            drop_into(garbage, frames, t);
        }
    }

    /// Drops Relight's images (the original's re-make list).
    fn drop_relight(&mut self) {
        let frames = self.frames;
        let garbage = &mut self.garbage;
        let [aoH0, aoH1] = &mut self.ao_h;
        let [aoHD0, aoHD1] = &mut self.ao_hd;
        let [aoMip0, aoMip1, aoMip2, aoMip3] = &mut self.ao_mip;
        let [aoHh0, aoHh1] = &mut self.ao_hh;
        let [aoHDh0, aoHDh1] = &mut self.ao_hdh;
        let imgs: [&mut Img; 23] = [
            &mut self.ao_nd,
            &mut self.ao_res,
            &mut self.ao_f,
            &mut self.ao_col,
            aoH0,
            aoH1,
            aoHD0,
            aoHD1,
            aoMip0,
            aoMip1,
            aoMip2,
            aoMip3,
            &mut self.ao_half,
            &mut self.ao_half_f,
            &mut self.ao_nd_half,
            aoHh0,
            aoHh1,
            aoHDh0,
            aoHDh1,
            &mut self.ao_nd_p,
            &mut self.ao_nd_half_p,
            &mut self.ao_curve_lut,
            &mut self.ao_local,
        ];
        for t in imgs {
            drop_into(garbage, frames, t);
        }
    }

    /// Drops every image the upscaler made (the original's destructor list).
    fn drop_internal(&mut self) {
        let frames = self.frames;
        let garbage = &mut self.garbage;
        let [mda0, mda1] = &mut self.mda;
        let [hist0, hist1] = &mut self.hist;
        let [aux0, aux1] = &mut self.aux;
        let [stab0, stab1] = &mut self.stab;
        let [mom0, mom1] = &mut self.mom;
        let [expo0, expo1] = &mut self.expo;
        let [aoH0, aoH1] = &mut self.ao_h;
        let [aoHD0, aoHD1] = &mut self.ao_hd;
        let [aoMip0, aoMip1, aoMip2, aoMip3] = &mut self.ao_mip;
        let [aoHh0, aoHh1] = &mut self.ao_hh;
        let [aoHDh0, aoHDh1] = &mut self.ao_hdh;
        let imgs: [&mut Img; 38] = [
            mda0, mda1, hist0, hist1, aux0, aux1, stab0, stab1, mom0, mom1, expo0, expo1, &mut self.change1,
            &mut self.dummy, &mut self.ao_nd, &mut self.ao_res, &mut self.ao_f, &mut self.ao_col, aoH0, aoH1, aoHD0,
            aoHD1, aoMip0, aoMip1, aoMip2, aoMip3, &mut self.ao_lut, &mut self.ao_half, &mut self.ao_half_f,
            &mut self.ao_nd_half, aoHh0, aoHh1, aoHDh0, aoHDh1, &mut self.ao_nd_p, &mut self.ao_nd_half_p,
            &mut self.ao_curve_lut, &mut self.ao_local,
        ];
        for t in imgs {
            drop_into(garbage, frames, t);
        }
    }

    /// Every internal image: the ones the first use transitions and clears (the original's `internal` array).
    fn internal_mut(&mut self) -> Vec<&mut Img> {
        let [mda0, mda1] = &mut self.mda;
        let [hist0, hist1] = &mut self.hist;
        let [aux0, aux1] = &mut self.aux;
        let [stab0, stab1] = &mut self.stab;
        let [mom0, mom1] = &mut self.mom;
        let [expo0, expo1] = &mut self.expo;
        let [aoH0, aoH1] = &mut self.ao_h;
        let [aoHD0, aoHD1] = &mut self.ao_hd;
        let [aoMip0, aoMip1, aoMip2, aoMip3] = &mut self.ao_mip;
        let [aoHh0, aoHh1] = &mut self.ao_hh;
        let [aoHDh0, aoHDh1] = &mut self.ao_hdh;
        vec![
            mda0, mda1, hist0, hist1, aux0, aux1, stab0, stab1, mom0, mom1, expo0, expo1, &mut self.change1,
            &mut self.dummy, &mut self.ao_nd, &mut self.ao_res, &mut self.ao_f, &mut self.ao_col, aoH0, aoH1, aoHD0,
            aoHD1, aoMip0, aoMip1, aoMip2, aoMip3, &mut self.ao_lut, &mut self.ao_half, &mut self.ao_half_f,
            &mut self.ao_nd_half, aoHh0, aoHh1, aoHDh0, aoHDh1, &mut self.ao_nd_p, &mut self.ao_nd_half_p,
            &mut self.ao_curve_lut, &mut self.ao_local,
        ]
    }

    /// Destroys the garbage of `all` frames ago - or all of it (the original's `Upscaler::collect`).
    fn collect(&mut self, all: bool) {
        let fns = self.fns;
        let dev = self.dev;
        let frames = self.frames;
        let g = &mut self.garbage;
        let mut keep = 0usize;
        for i in 0..g.len() {
            let x = g[i];
            if !all && x.frame + K_RING as u64 > frames {
                g[keep] = x;
                keep += 1;
                continue;
            }
            unsafe {
                if x.view != vk::ImageView::null() {
                    (fns.vkDestroyImageView.unwrap())(dev, x.view, std::ptr::null());
                }
                if x.img.view != vk::ImageView::null() {
                    (fns.vkDestroyImageView.unwrap())(dev, x.img.view, std::ptr::null());
                }
                if x.img.image != vk::Image::null() {
                    (fns.vkDestroyImage.unwrap())(dev, x.img.image, std::ptr::null());
                }
                if x.img.mem != vk::DeviceMemory::null() {
                    (fns.vkFreeMemory.unwrap())(dev, x.img.mem, std::ptr::null());
                }
            }
        }
        g.truncate(keep);
    }

    /// (false: they could not be made; `made`: a new set - the history starts again) (the original's
    /// `Upscaler::ensureTextures`).
    fn ensure_textures(
        &mut self,
        rw: u32,
        rh: u32,
        ow: u32,
        oh: u32,
        hist_fmt: vk::Format,
        made: &mut bool,
    ) -> bool {
        *made = false;
        if self.tex_valid
            && self.mda[0].w == rw
            && self.mda[0].h == rh
            && self.hist[0].w == ow
            && self.hist[0].h == oh
            && self.hist[0].format == hist_fmt
        {
            return true;
        }
        *made = true;
        self.drop_core();
        let dev = self.dev;
        let fns = &self.fns;
        let f16 = vk::Format::R16G16B16A16_SFLOAT;
        let s = vk::Format::R8G8_UNORM;
        let r32 = vk::Format::R32_SFLOAT;
        self.tex_valid = make_image(fns, dev, &mut self.mda[0], rw, rh, f16)
            && make_image(fns, dev, &mut self.mda[1], rw, rh, f16)
            && make_image(fns, dev, &mut self.hist[0], ow, oh, hist_fmt)
            && make_image(fns, dev, &mut self.hist[1], ow, oh, hist_fmt)
            && make_image(fns, dev, &mut self.aux[0], rw, rh, vk::Format::R8G8B8A8_UNORM)
            && make_image(fns, dev, &mut self.aux[1], rw, rh, vk::Format::R8G8B8A8_UNORM)
            && make_image(fns, dev, &mut self.stab[0], ow, oh, s)
            && make_image(fns, dev, &mut self.stab[1], ow, oh, s)
            && make_image(fns, dev, &mut self.mom[0], ow, oh, vk::Format::R16G16_SFLOAT)
            && make_image(fns, dev, &mut self.mom[1], ow, oh, vk::Format::R16G16_SFLOAT)
            && make_image(fns, dev, &mut self.expo[0], 1, 1, r32)
            && make_image(fns, dev, &mut self.expo[1], 1, 1, r32)
            && make_image(fns, dev, &mut self.change1, 1, 1, r32);
        if self.tex_valid {
            vesta_log(&format!(
                "textures: render {}x{}, output {}x{}, history {}, stability R8G8 (Vulkan)\n",
                rw,
                rh,
                ow,
                oh,
                if hist_fmt == vk::Format::A2B10G10R10_UNORM_PACK32 { "RGB10A2" } else { "RGBA16F" }
            ));
        }
        self.tex_valid
    }

    /// The view of one of the game's images, in the destroy-later ring (the original's `Upscaler::gameView`).
    fn game_view(&mut self, i: &VestaImageVk) -> vk::ImageView {
        if i.image == vk::Image::null() {
            return vk::ImageView::null();
        }
        let mut vc = vk::ImageViewCreateInfo::default();
        vc.image = i.image;
        vc.view_type = vk::ImageViewType::TYPE_2D;
        vc.format = i.format;
        vc.subresource_range = vk::ImageSubresourceRange {
            aspect_mask: if is_depth(i.format) {
                vk::ImageAspectFlags::DEPTH
            } else {
                vk::ImageAspectFlags::COLOR
            },
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        };
        let mut v = vk::ImageView::null();
        if unsafe { (self.fns.vkCreateImageView.unwrap())(self.dev, &vc, std::ptr::null(), &mut v) }
            != vk::Result::SUCCESS
        {
            return vk::ImageView::null();
        }
        // (the view lives kRing frames: the command buffer runs well before)
        self.garbage.push(Garbage { frame: self.frames, view: v, img: Img::default() });
        v
    }

    /// The barrier that moves the game's images to the layouts the passes use (`input`) and back, and that moves the
    /// internal images to GENERAL on their first use and clears them (the original's `barrier` lambda).
    fn barrier(&mut self, cb: vk::CommandBuffer, uses: &[Use; 6], nu: usize, input: bool) {
        let fns = self.fns;
        let mut ib: Vec<vk::ImageMemoryBarrier> = Vec::with_capacity(6 + 38);
        for i in 0..nu {
            let u = uses[i];
            let from = if input { u.orig } else { u.to };
            let to = if input { u.to } else { u.orig };
            if from == to {
                continue;
            }
            let asp = if is_depth(u.format) {
                vk::ImageAspectFlags::DEPTH
                    | if has_stencil(u.format) { vk::ImageAspectFlags::STENCIL } else { vk::ImageAspectFlags::empty() }
            } else {
                vk::ImageAspectFlags::COLOR
            };
            ib.push(vk::ImageMemoryBarrier {
                src_access_mask: vk::AccessFlags::MEMORY_WRITE | vk::AccessFlags::MEMORY_READ,
                dst_access_mask: vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE,
                old_layout: from,
                new_layout: to,
                src_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
                dst_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
                image: u.image,
                subresource_range: vk::ImageSubresourceRange {
                    aspect_mask: asp,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                },
                ..Default::default()
            });
        }
        let mut fresh = false;
        if input {
            // (the internal images' first use: UNDEFINED -> GENERAL, then cleared)
            for t in self.internal_mut() {
                if !t.fresh || t.image == vk::Image::null() {
                    continue; // (Relight's, not made while it is off)
                }
                ib.push(vk::ImageMemoryBarrier {
                    src_access_mask: vk::AccessFlags::empty(),
                    dst_access_mask: vk::AccessFlags::TRANSFER_WRITE,
                    old_layout: vk::ImageLayout::UNDEFINED,
                    new_layout: vk::ImageLayout::GENERAL,
                    src_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
                    dst_queue_family_index: vk::QUEUE_FAMILY_IGNORED,
                    image: t.image,
                    subresource_range: vk::ImageSubresourceRange {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        base_mip_level: 0,
                        level_count: 1,
                        base_array_layer: 0,
                        layer_count: 1,
                    },
                    ..Default::default()
                });
                fresh = true;
            }
        }
        let mb = vk::MemoryBarrier {
            src_access_mask: vk::AccessFlags::MEMORY_WRITE,
            dst_access_mask: vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE,
            ..Default::default()
        };
        unsafe {
            (fns.vkCmdPipelineBarrier.unwrap())(
                cb,
                if input { vk::PipelineStageFlags::ALL_COMMANDS } else { vk::PipelineStageFlags::COMPUTE_SHADER },
                if input {
                    vk::PipelineStageFlags::COMPUTE_SHADER | vk::PipelineStageFlags::TRANSFER
                } else {
                    vk::PipelineStageFlags::ALL_COMMANDS
                },
                vk::DependencyFlags::empty(),
                1,
                &mb,
                0,
                std::ptr::null(),
                ib.len() as u32,
                if ib.is_empty() { std::ptr::null() } else { ib.as_ptr() },
            );
        }
        if !fresh {
            return;
        }
        // (zeros: the stability levels and the exposure read before anything wrote them start from nothing, not
        // garbage)
        let zero = vk::ClearColorValue { uint32: [0, 0, 0, 0] };
        let all = vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        };
        for t in self.internal_mut() {
            if t.fresh && t.image != vk::Image::null() {
                unsafe {
                    (fns.vkCmdClearColorImage.unwrap())(cb, t.image, vk::ImageLayout::GENERAL, &zero, 1, &all)
                };
                t.fresh = false;
            }
        }
        let cm = vk::MemoryBarrier {
            src_access_mask: vk::AccessFlags::TRANSFER_WRITE,
            dst_access_mask: vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
            ..Default::default()
        };
        unsafe {
            (fns.vkCmdPipelineBarrier.unwrap())(
                cb,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::DependencyFlags::empty(),
                1,
                &cm,
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
            );
        }
    }

    /// Records the passes into `f.cb`. `force_reset`: the history starts again (a switch from the game's own
    /// upscaler) (the original's `Upscaler::dispatch`).
    #[allow(unused_assignments)]
    pub fn dispatch(&mut self, fr: &VestaFrameVk, force_reset: bool) -> bool {
        crate::platform::stats().lock().unwrap().backend = 1; // (the menu: Vulkan's options)
        if !self.ok
            || fr.cb == vk::CommandBuffer::null()
            || fr.rw == 0
            || fr.rh == 0
            || fr.ow == 0
            || fr.oh == 0
        {
            return false;
        }
        let variant = sharpen_variant(fr.output.format);
        if variant < 0 {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 3 {
                vesta_log(&format!(
                    "vulkan: the output's format {} cannot be written (rgba16f, rgba8, rgb10a2, r11g11b10f, rgba32f)\n",
                    fr.output.format.as_raw()
                ));
            }
            return false;
        }
        let fns = self.fns;
        let dev = self.dev;
        self.collect(false);
        let (rw, rh, ow, oh) = (fr.rw, fr.rh, fr.ow, fr.oh);
        // (the history RGB10A2 where the device writes it - half the bandwidth -, as on D3D12; else RGBA16F)
        let hfmt = if self.s.history10 != 0 && self.hist10 {
            vk::Format::A2B10G10R10_UNORM_PACK32
        } else {
            vk::Format::R16G16B16A16_SFLOAT
        };
        let mut resized = false;
        if !self.ensure_textures(rw, rh, ow, oh, hfmt, &mut resized) {
            return false;
        }
        let reset = fr.reset || force_reset || resized;
        let cb = fr.cb;

        // the game's images: views, then read as sampled images (in their read-only or general layout) and the
        // output as a storage image (GENERAL)
        let v_color = self.game_view(&fr.color);
        let v_depth = self.game_view(&fr.depth);
        let v_mv = self.game_view(&fr.mv);
        let v_expo = self.game_view(&fr.exposure);
        let v_reac = self.game_view(&fr.reactive);
        let v_out = self.game_view(&fr.output);
        if v_color == vk::ImageView::null() || v_mv == vk::ImageView::null() || v_out == vk::ImageView::null() {
            vesta_log("vulkan: a view of the game's images failed\n");
            return false;
        }
        let mut uses = [Use::default(); 6];
        let mut nu = 0usize;
        {
            let mut add = |which: u8, i: &VestaImageVk, storage: bool| {
                if i.image == vk::Image::null() {
                    return;
                }
                let mut to = i.layout;
                if storage {
                    to = vk::ImageLayout::GENERAL;
                } else if to != vk::ImageLayout::GENERAL
                    && to != vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
                    && to != vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL
                {
                    to = if is_depth(i.format) {
                        vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL
                    } else {
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
                    };
                }
                uses[nu] = Use { which, image: i.image, format: i.format, orig: i.layout, to };
                nu += 1;
            };
            add(U_COLOR, &fr.color, false);
            add(U_DEPTH, &fr.depth, false);
            add(U_MV, &fr.mv, false);
            add(U_EXPO, &fr.exposure, false);
            add(U_REAC, &fr.reactive, false);
            add(U_OUT, &fr.output, true);
        }
        // (EXPERIMENTAL, Relight: its images at render size - made here, before the barrier that clears new
        // images)
        let mut relight = self.s.relight && v_depth != vk::ImageView::null() && self.s.debugView == 0;
        if relight && !(self.ao_nd.image != vk::Image::null() && self.ao_nd.w == rw && self.ao_nd.h == rh) {
            self.drop_relight();
            let f16 = vk::Format::R16G16B16A16_SFLOAT;
            relight = make_image(&self.fns, dev, &mut self.ao_nd, rw, rh, vk::Format::R32G32B32A32_SFLOAT)
                && make_image(&self.fns, dev, &mut self.ao_res, rw, rh, f16)
                && make_image(&self.fns, dev, &mut self.ao_f, rw, rh, f16)
                && make_image(&self.fns, dev, &mut self.ao_col, rw, rh, f16);
            self.ao_ok = false;
        }
        let mut ao_t = relight && self.s.aoTemporal;
        if ao_t && self.ao_h[0].image == vk::Image::null() {
            ao_t = make_image(&self.fns, dev, &mut self.ao_h[0], rw, rh, vk::Format::R16G16B16A16_SFLOAT)
                && make_image(&self.fns, dev, &mut self.ao_h[1], rw, rh, vk::Format::R16G16B16A16_SFLOAT)
                && make_image(&self.fns, dev, &mut self.ao_hd[0], rw, rh, vk::Format::R32_SFLOAT)
                && make_image(&self.fns, dev, &mut self.ao_hd[1], rw, rh, vk::Format::R32_SFLOAT);
        }
        let mut mips = relight && self.s.aoMips;
        for l in 1..=4u32 {
            if !mips {
                break;
            }
            if self.ao_mip[(l - 1) as usize].image == vk::Image::null() {
                mips = make_image(
                    &self.fns,
                    dev,
                    &mut self.ao_mip[(l - 1) as usize],
                    (rw + (1u32 << l) - 1) >> l,
                    (rh + (1u32 << l) - 1) >> l,
                    vk::Format::R32G32B32A32_UINT,
                );
            }
        }
        let lut = relight
            && (self.ao_lut.image != vk::Image::null()
                || make_image(&self.fns, dev, &mut self.ao_lut, 32 * 32, 32, vk::Format::R32_UINT));
        // (half resolution, FastGI's: the main pass, the filter and the temporal smoothing at half size, their images
        // made when first on; the history kept for one mode at a time)
        let hw2 = (rw + 1) / 2;
        let hh2 = (rh + 1) / 2;
        let half = relight
            && self.s.aoHalf
            && (self.ao_half.image != vk::Image::null()
                || make_image(&self.fns, dev, &mut self.ao_half, hw2, hh2, vk::Format::R16G16B16A16_SFLOAT))
            && (self.ao_half_f.image != vk::Image::null()
                || make_image(&self.fns, dev, &mut self.ao_half_f, hw2, hh2, vk::Format::R16G16B16A16_SFLOAT))
            && (self.ao_nd_half.image != vk::Image::null()
                || make_image(&self.fns, dev, &mut self.ao_nd_half, hw2, hh2, vk::Format::R32G32B32A32_SFLOAT));
        if half && ao_t && self.ao_hh[0].image == vk::Image::null() {
            ao_t = make_image(&self.fns, dev, &mut self.ao_hh[0], hw2, hh2, vk::Format::R16G16B16A16_SFLOAT)
                && make_image(&self.fns, dev, &mut self.ao_hh[1], hw2, hh2, vk::Format::R16G16B16A16_SFLOAT)
                && make_image(&self.fns, dev, &mut self.ao_hdh[0], hw2, hh2, vk::Format::R32_SFLOAT)
                && make_image(&self.fns, dev, &mut self.ao_hdh[1], hw2, hh2, vk::Format::R32_SFLOAT);
        }
        // (as on D3D12: the normal and depth packed (made when first needed), the curve's table (new: built again))
        let pack = relight
            && (self.ao_nd_p.image != vk::Image::null()
                || make_image(&self.fns, dev, &mut self.ao_nd_p, rw, rh, vk::Format::R32G32_UINT))
            && (!half
                || self.ao_nd_half_p.image != vk::Image::null()
                || make_image(&self.fns, dev, &mut self.ao_nd_half_p, hw2, hh2, vk::Format::R32G32_UINT));
        let curve_tab = relight
            && !vesta_curve_line(&self.s)
            && (self.ao_curve_lut.image != vk::Image::null() || {
                self.curve_key[24] = -1.0;
                make_image(&self.fns, dev, &mut self.ao_curve_lut, 4096, 1, vk::Format::R32_SFLOAT)
            });
        // (the local exposure's area luma, as D3D12's: level 3's size, with the mips - made when first needed)
        let lexp = mips
            && self.s.fxLocalExp > 0.0
            && self.pso_ao_local != vk::Pipeline::null()
            && (self.ao_local.image != vk::Image::null()
                || make_image(&self.fns, dev, &mut self.ao_local, (rw + 7) >> 3, (rh + 7) >> 3, vk::Format::R32G32_SFLOAT));
        self.barrier(cb, &uses, nu, true);

        // (the passes' GPU time: the slot written kTimeRing frames ago read - not ready yet: skipped -, this frame's
        // started)
        let ts = (self.frames % K_TIME_RING as u64) as u32;
        if self.time_q != vk::QueryPool::null() {
            if self.frames >= K_TIME_RING as u64 {
                let mut t2 = [0u64; 2];
                let r = unsafe {
                    (fns.vkGetQueryPoolResults.unwrap())(
                        dev,
                        self.time_q,
                        2 * ts,
                        2,
                        std::mem::size_of::<[u64; 2]>(),
                        t2.as_mut_ptr() as *mut c_void,
                        std::mem::size_of::<u64>() as vk::DeviceSize,
                        vk::QueryResultFlags::TYPE_64,
                    )
                };
                if r == vk::Result::SUCCESS && t2[1] > t2[0] && (t2[1] - t2[0]) as f64 * self.tick_ms < 1000.0 {
                    crate::platform::stats().lock().unwrap().upscaleMs =
                        ((t2[1] - t2[0]) as f64 * self.tick_ms) as f32;
                }
            }
            unsafe {
                (fns.vkCmdResetQueryPool.unwrap())(cb, self.time_q, 2 * ts, 2);
                (fns.vkCmdWriteTimestamp.unwrap())(
                    cb,
                    vk::PipelineStageFlags::TOP_OF_PIPE,
                    self.time_q,
                    2 * ts,
                );
            }
        }

        // the constants: this frame's slot of the ring
        let mut k = VestaConstants::default();
        // (the auto exposure: the game set FSR's flag and gave no exposure - measured in the convert pass, its 1 x 1
        // the exposure the passes read)
        let auto_expo =
            v_expo == vk::ImageView::null() && (self.ci.flags & FFX_UPSCALE_ENABLE_AUTO_EXPOSURE) != 0 && rw >= 16;
        let mut prev_jit = self.prev_jit;
        vesta_fill_constants(
            &mut k,
            &self.s,
            fr,
            reset,
            v_expo != vk::ImageView::null() || auto_expo,
            v_reac != vk::ImageView::null(),
            hfmt == vk::Format::A2B10G10R10_UNORM_PACK32,
            &mut prev_jit,
        );
        self.prev_jit = prev_jit;
        k.autoExposure = if auto_expo { 1.0 } else { 0.0 };
        if self.split {
            k.splitX = (ow / 2) as f32;
        }
        // (the sharpening in the upscale, its own pass skipped - not with the comparison, nor a debug view; up to 2.5x,
        // as on D3D12)
        // (RCAS: the sharpening pass at every ratio - the fused term is the blend's detail, not a filter of the
        // output)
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
        // (a float colour declared LDR is read as HDR: as [0, 1] colour it would be clipped at 1)
        if !fr.hdr && float_format(fr.color.format) {
            if !self.hdr_from_format {
                vesta_log(&format!(
                    "colour: float format {} without the HDR flag - read as HDR\n",
                    fr.color.format.as_raw()
                ));
                self.hdr_from_format = true;
            }
            k.hdr = 1.0;
        }
        let slot = (self.frames % K_RING as u64) as u32;
        let u0 = self.ubo_stride as u64 * (slot as u64 * K_UBOS_PER_FRAME as u64);
        let map = self.ubo_map;
        unsafe { ubo_write(map, u0, &k) };

        self.cur ^= 1;
        let cur = self.cur as usize;
        let mda_c = self.mda[cur].view;
        let mda_p = self.mda[cur ^ 1].view;
        let hist_c = self.hist[cur].view;
        let hist_p = self.hist[cur ^ 1].view;
        let aux_c = self.aux[cur].view;
        let aux_p = self.aux[cur ^ 1].view;
        let stab_c = self.stab[cur].view;
        let stab_p = self.stab[cur ^ 1].view;
        let expo_c = self.expo[cur].view;
        let expo_p = self.expo[cur ^ 1].view;
        let mut set_index = (slot * K_SETS_PER_FRAME) as usize;

        // one pass: its set written (sampled images - the dummy where none -, storage images, constants), then
        // dispatched
        macro_rules! run {
            ($pso:expr, $s:expr, $l:expr, $u:expr, $ubo:expr, $gx:expr, $gy:expr, $ubs:expr) => {
                run_pass(
                    &self.fns,
                    dev,
                    cb,
                    self.pipe_layout,
                    self.ubo,
                    self.dummy.view,
                    &self.sets,
                    &mut set_index,
                    $pso,
                    $s,
                    $l,
                    $u,
                    $ubo,
                    $gx,
                    $gy,
                    $ubs,
                )
            };
        }
        let layout_of = |which: u8| -> vk::ImageLayout {
            for u in 0..nu {
                if uses[u].which == which {
                    return uses[u].to;
                }
            }
            vk::ImageLayout::GENERAL
        };
        let g = vk::ImageLayout::GENERAL;
        let l_color = layout_of(U_COLOR);
        let l_depth = layout_of(U_DEPTH);
        let l_mv = layout_of(U_MV);
        let l_reac = layout_of(U_REAC);
        // the exposure: the game's, or the auto exposure's - the convert pass reads the last frame's and measures this
        // one's into expo_c (bound always: the shader's u2), the later passes read that
        let e_in = if v_expo != vk::ImageView::null() {
            v_expo
        } else if auto_expo {
            expo_p
        } else {
            vk::ImageView::null()
        };
        let e = if v_expo != vk::ImageView::null() {
            v_expo
        } else if auto_expo {
            expo_c
        } else {
            vk::ImageView::null()
        };
        let l_e = if v_expo != vk::ImageView::null() { layout_of(U_EXPO) } else { g };
        let n = vk::ImageView::null();
        let mut v_c = v_color;
        let mut l_c = l_color;

        // (EXPERIMENTAL, Relight, as on D3D12: prepass t0 depth -> u0 normal and depth; main t0 it, t1 colour ->
        // u0 occlusion and bounce; the filter along x into ao_f, y back; the temporal smoothing t0 normal and depth, t1
        // the filtered, t2 the history, t3 its depth, t4 motion -> u0 this frame's, u1 its depth; compose t0, t1
        // colour, t2 the smoothed -> u0 ao_col, the colour every later pass reads in the game's place)
        if relight {
            let mut ka = VestaAoConstants::default();
            vesta_fill_ao(&mut ka, &self.s, fr, float_format(fr.color.format), self.frames);
            if half != self.ao_last_half {
                self.ao_ok = false;
            }
            self.ao_last_half = half;
            let ao_valid = ao_t && self.ao_ok && self.ao_last.wrapping_add(1) == self.frames && !reset;
            ka.temporal = if ao_valid { 1.0 } else { 0.0 }; // (the weight by the history's length - aotemporal.hlsl)
            ka.mips = if mips { 1.0 } else { 0.0 };
            ka.flags2 = (ka.flags2 & !1u32) | if lut { 1 } else { 0 };
            ka.halfRes = if half { 1.0 } else { 0.0 };
            if !mips {
                ka.cmips = 0.0;
            }
            // (as D3D12's: the unified filter (the a-trous one on the AO and the GI, no CACAO) or the GI's a-trous, the
            // edge fill, cheaper far pixels, the local exposure)
            let uni = self.s.aoUnified && self.pso_ao_atrous != vk::Pipeline::null();
            let atr = uni || (self.s.aoAtrous && self.pso_ao_atrous != vk::Pipeline::null());
            ka.flags2 |= (if uni { 2u32 } else { 0 })
                | if self.s.aoEdgeFill { 32u32 } else { 0 }
                | if atr { 128u32 } else { 0 }
                | if self.s.aoFarCheap { 4096u32 } else { 0 }
                | if lexp { 16384u32 } else { 0 };
            // (as D3D12's: the upsample in the composition, the half-size prepass, the curve's table)
            let upc = half;
            let hp = half && mips;
            let cl8 = curve_tab && ka.curveN > 1.5;
            let mut build_curve = false;
            if cl8 {
                let mut key = [0f32; 26];
                // (memcpy(key, ka.curveX, sizeof(float) * 24): the curve's points and the spline's second derivatives)
                key[0..8].copy_from_slice(&ka.curveX);
                key[8..16].copy_from_slice(&ka.curveY);
                key[16..24].copy_from_slice(&ka.curveY2);
                key[24] = ka.curveN;
                key[25] = (ka.flags2 & 2048) as f32;
                build_curve = key != self.curve_key;
                self.curve_key = key;
            }
            ka.flags = ((ka.flags as u32)
                | if pack { 4u32 } else { 0 }
                | if upc { 8u32 } else { 0 }
                | if half && !hp { 16u32 } else { 0 }
                | if hp { 131072u32 } else { 0 }
                | if cl8 { 262144u32 } else { 0 }) as f32;
            // (Relight's constants: slot 1 the filter's x (and every other pass), 2 its y, 3 the sparse filter, 4 - 7
            // the mips)
            let ubo_stride = self.ubo_stride as u64;
            let slot_a = |s: u32| -> vk::DeviceSize { u0 + s as u64 * ubo_stride };
            let a0 = slot_a(1);
            let a1 = slot_a(2);
            let a2 = slot_a(3);
            unsafe {
                ka.axis = 0.0;
                ubo_write(map, a0, &ka);
                ka.axis = 1.0;
                ubo_write(map, a1, &ka);
                ka.axis = 2.0;
                ubo_write(map, a2, &ka);
                for l in 1..=4u32 {
                    ka.axis = l as f32;
                    ubo_write(map, slot_a(3 + l), &ka);
                }
            }
            // (... 8 - 10: the filter's x, y and sparse at half size - also the temporal smoothing's and CACAO's there)
            let h0 = slot_a(8);
            let h1 = slot_a(9);
            let h2 = slot_a(10);
            {
                let mut kh = ka;
                kh.rs = [hw2 as f32, hh2 as f32];
                kh.rsRcp = [1.0 / hw2 as f32, 1.0 / hh2 as f32];
                unsafe {
                    kh.axis = 0.0;
                    ubo_write(map, h0, &kh);
                    kh.axis = 1.0;
                    ubo_write(map, h1, &kh);
                    kh.axis = 2.0;
                    ubo_write(map, h2, &kh);
                }
                // (... 11 - 13: the a-trous passes' spacings 1, 2, 4, at the main pass' size)
                let mut kq = if half { kh } else { ka };
                for k in 0..3u32 {
                    kq.axis = (1u32 << k) as f32;
                    unsafe { ubo_write(map, slot_a(11 + k), &kq) };
                }
                ka.axis = 0.0;
            }
            let gx = (rw + 7) / 8;
            let gy = (rh + 7) / 8;
            // (the normal and depth the render-size passes read: the half size's with hp; t7 the packed one)
            let nd_f = if hp { self.ao_nd_half.view } else { self.ao_nd.view };
            let nd_fp = if hp { self.ao_nd_half_p.view } else { self.ao_nd_p.view };
            let nd_pm = if half { self.ao_nd_half_p.view } else { self.ao_nd_p.view };
            let p7f = if pack { nd_fp } else { n };
            let p7m = if pack { nd_pm } else { n };
            if build_curve {
                // (the curve's table: built when the curve changes)
                run!(
                    self.pso_ao_curve,
                    [n; 9],
                    [g; 9],
                    [self.ao_curve_lut.view, n, n, n],
                    a0,
                    4096 / 64,
                    1,
                    K_AO_UBO_SIZE
                );
            }
            {
                run!(
                    self.pso_ao_prep,
                    [v_depth, n, n, n, n, n, n, n, n],
                    [l_depth, g, g, g, g, g, g, g, g],
                    [nd_f, if pack { nd_fp } else { n }, n, n],
                    a0,
                    if hp { (hw2 + 7) / 8 } else { gx },
                    if hp { (hh2 + 7) / 8 } else { gy },
                    K_AO_UBO_SIZE
                );
            }
            compute_barrier(&self.fns, cb);
            if lut && !self.ao_lut_made {
                // (the occluder lookup table, built once)
                run!(
                    self.pso_ao_lut,
                    [n; 9],
                    [g; 9],
                    [self.ao_lut.view, n, n, n],
                    a0,
                    32 * 32 / 8,
                    32 / 8,
                    K_AO_UBO_SIZE
                );
                self.ao_lut_made = true;
            }
            if mips {
                // (the depth mips 1 - 4 in one pass, SPD's way)
                run!(
                    self.pso_ao_mip_all,
                    [nd_f, v_color, n, n, n, n, n, p7f, n],
                    [g, l_color, g, g, g, g, g, g, g],
                    [self.ao_mip[0].view, self.ao_mip[1].view, self.ao_mip[2].view, self.ao_mip[3].view],
                    slot_a(4),
                    (self.ao_mip[0].w + 15) / 16,
                    (self.ao_mip[0].h + 15) / 16,
                    K_AO_UBO_SIZE
                );
                compute_barrier(&self.fns, cb);
            }
            if lexp {
                // (the area's luma - level 3's size, from level 3)
                run!(
                    self.pso_ao_local,
                    [self.ao_mip[2].view, n, n, n, n, n, n, n, n],
                    [g; 9],
                    [self.ao_local.view, n, n, n],
                    a0,
                    (self.ao_local.w + 7) / 8,
                    (self.ao_local.h + 7) / 8,
                    K_AO_UBO_SIZE
                );
                compute_barrier(&self.fns, cb);
            }
            let fh = half && !hp; // (the half size's normal and depth written by the main pass)
            {
                let tgt = if half { self.ao_half } else { self.ao_res };
                compute_barrier(&self.fns, cb);
                run!(
                    self.pso_ao_main16,
                    [
                        nd_f,
                        v_color,
                        if mips { self.ao_mip[0].view } else { n },
                        if mips { self.ao_mip[1].view } else { n },
                        if mips { self.ao_mip[2].view } else { n },
                        if mips { self.ao_mip[3].view } else { n },
                        if lut { self.ao_lut.view } else { n },
                        p7f,
                        n
                    ],
                    [g, l_color, g, g, g, g, g, g, g],
                    [
                        tgt.view,
                        if fh && !pack { self.ao_nd_half.view } else { n },
                        if fh && pack { self.ao_nd_half_p.view } else { n },
                        n
                    ],
                    a0,
                    (tgt.w + 15) / 16,
                    (tgt.h + 15) / 16,
                    K_AO_UBO_SIZE
                );
            }
            // (the filter and the temporal smoothing at the main pass' size: half (FastGI's) or render size)
            let nd = if half { self.ao_nd_half } else { self.ao_nd };
            let r0 = if half { self.ao_half } else { self.ao_res };
            let r1 = if half { self.ao_half_f } else { self.ao_f };
            let hh = if half { self.ao_hh } else { self.ao_h };
            let hd = if half { self.ao_hdh } else { self.ao_hd };
            let (b0, b2) = if half { (h0, h2) } else { (a0, a2) };
            let fx = (r0.w + 7) / 8;
            let fy = (r0.h + 7) / 8;
            {
                // (the spatial filter: CORTAO's sparse one, r0 into r1)
                compute_barrier(&self.fns, cb);
                run!(
                    self.pso_ao_filter,
                    [nd.view, r0.view, n, n, n, n, n, p7m, n],
                    [g; 9],
                    [r1.view, n, n, n],
                    b2,
                    fx,
                    fy,
                    K_AO_UBO_SIZE
                );
            }
            compute_barrier(&self.fns, cb);
            let filt = r1;
            let mut ao_out = filt;
            let mut out_slot = 1u8; // (the original's `aoOut == &r1`: 0 r0, 1 r1, 2 other)
            if ao_t {
                // (no valid history: never read - the filtered in its place, its weight 0)
                let hc = hh[self.ao_cur as usize];
                let hp2 = hh[(self.ao_cur ^ 1) as usize];
                let dc = hd[self.ao_cur as usize];
                let dp = hd[(self.ao_cur ^ 1) as usize];
                run!(
                    self.pso_ao_temporal,
                    [nd.view, filt.view, if ao_valid { hp2.view } else { filt.view }, dp.view, v_mv, n, n, p7m, n],
                    [g, g, g, g, l_mv, g, g, g, g],
                    [hc.view, dc.view, n, n],
                    b0,
                    fx,
                    fy,
                    K_AO_UBO_SIZE
                );
                compute_barrier(&self.fns, cb);
                ao_out = hc;
                out_slot = 2;
                self.ao_cur ^= 1;
                self.ao_ok = true;
                self.ao_last = self.frames;
            } else {
                self.ao_ok = false;
            }
            if atr {
                // (the a-trous filter (the GI's; with uni the AO's too): spacing 1, 2 (uni: and 4) - r0 and r1
                // ping-ponged)
                for k in 0..(if uni { 3u32 } else { 2u32 }) {
                    let dst = if out_slot == 1 { r0 } else { r1 };
                    run!(
                        self.pso_ao_atrous,
                        [nd.view, ao_out.view, n, n, n, n, n, p7m, n],
                        [g; 9],
                        [dst.view, n, n, n],
                        slot_a(11 + k),
                        fx,
                        fy,
                        K_AO_UBO_SIZE
                    );
                    compute_barrier(&self.fns, cb);
                    ao_out = dst;
                    out_slot = if out_slot == 1 { 0 } else { 1 };
                }
            }
            if self.s.aoCacao && !uni {
                // (CACAO's blur on the accumulated AO and GI - the history left as it is: r0 and r1 ping-ponged)
                let cp = if self.s.aoCacaoPasses < 1 {
                    1
                } else if self.s.aoCacaoPasses > 8 {
                    8
                } else {
                    self.s.aoCacaoPasses
                };
                let two = cp == 2; // (the 2 passes in one dispatch)
                for _ in 0..(if two { 1 } else { cp }) {
                    let dst = if out_slot == 1 { r0 } else { r1 };
                    run!(
                        if two { self.pso_ao_cacao2 } else { self.pso_ao_cacao },
                        [nd.view, ao_out.view, n, n, n, n, n, p7m, n],
                        [g; 9],
                        [dst.view, n, n, n],
                        b0,
                        fx,
                        fy,
                        K_AO_UBO_SIZE
                    );
                    compute_barrier(&self.fns, cb);
                    ao_out = dst;
                    out_slot = if out_slot == 1 { 0 } else { 1 };
                }
            }
            {
                run!(
                    self.pso_ao_comp,
                    [
                        nd_f,
                        v_color,
                        ao_out.view,
                        if hp { v_depth } else { n },
                        if cl8 { self.ao_curve_lut.view } else { n },
                        if lexp { self.ao_local.view } else { n },
                        n,
                        p7f,
                        n
                    ],
                    [g, l_color, g, if hp { l_depth } else { g }, g, g, g, g, g],
                    [self.ao_col.view, n, n, n],
                    a0,
                    gx,
                    gy,
                    K_AO_UBO_SIZE
                );
            }
            compute_barrier(&self.fns, cb);
            v_c = self.ao_col.view;
            l_c = g;
        } else {
            self.ao_ok = false;
        }

        // convert (render size), and in its extra row the change against the history (first group) and the auto
        // exposure (second): t0 depth, t1 motion, t2 colour, t3 previous history, t5 exposure -> u0 mda, u1 change,
        // u2 exposure
        {
            run!(
                self.pso_convert,
                [v_depth, v_mv, v_c, hist_p, n, e_in, n, n, n],
                [l_depth, l_mv, l_c, g, g, l_e, g, g, g],
                [mda_c, self.change1.view, expo_c, n],
                u0,
                (rw + 7) / 8,
                (rh + 7) / 8 + 1,
                K_UBO_SIZE
            );
        }
        compute_barrier(&self.fns, cb);
        // motion (render size): t0 previous aux, t1 mda, t2 colour, t3 previous mda -> u0 aux
        {
            run!(
                self.pso_motion,
                [aux_p, mda_c, v_c, mda_p, n, e, n, n, n],
                [g, g, l_c, g, g, l_e, g, g, g],
                [aux_c, n, n, n],
                u0,
                (rw + 7) / 8,
                (rh + 7) / 8,
                K_UBO_SIZE
            );
        }
        compute_barrier(&self.fns, cb);
        // upscale (output size): t0 previous history, t1 mda, t2 colour, t3 aux, t4 change, t6 reactive, t7 previous
        // stability -> u0 history, u1 the game's output (fused, or a debug view), u2 stability
        {
            // (... t8 the temporal clip box's last moments -> u3 this frame's)
            let hrow = if hfmt == vk::Format::A2B10G10R10_UNORM_PACK32 { 0 } else { 1 };
            run!(
                self.pso_upscale[hrow][variant as usize],
                [hist_p, mda_c, v_c, aux_c, self.change1.view, e, v_reac, stab_p, self.mom[cur ^ 1].view],
                [g, g, l_c, g, g, l_e, l_reac, g, g],
                [hist_c, v_out, stab_c, self.mom[cur].view],
                u0,
                (ow + 15) / 16,
                (oh + 7) / 8, // (upscale.hlsl: 16 x 8 groups)
                K_UBO_SIZE
            );
        }
        // sharpen (output size; the game's output): t0 history, t1 mda, t7 stability -> u1 output (a debug view or
        // fused: the upscale wrote it)
        if self.s.debugView == 0 && k.fusedSharpen <= 0.0 && !(k.sharpenMode > 1.5 && !self.split) {
            // (sharpening off: the upscale wrote it)
            compute_barrier(&self.fns, cb);
            run!(
                self.pso_sharpen[variant as usize],
                [hist_c, mda_c, n, n, n, e, n, stab_c, n],
                [g, g, g, g, g, l_e, g, g, g],
                [n, v_out, n, n],
                u0,
                (ow + 7) / 8,
                (oh + 7) / 8,
                K_UBO_SIZE
            );
        }
        // the game's images back to their layouts, the output's writes done first
        self.barrier(cb, &uses, nu, false);
        if self.time_q != vk::QueryPool::null() {
            unsafe {
                (fns.vkCmdWriteTimestamp.unwrap())(
                    cb,
                    vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                    self.time_q,
                    2 * ts + 1,
                );
            }
        }
        self.frames += 1;
        true
    }
}

impl Drop for Upscaler {
    fn drop(&mut self) {
        let fns = self.fns;
        // (the game destroys the context with the GPU idle; to be sure)
        if let Some(wait_idle) = fns.vkDeviceWaitIdle {
            let _ = unsafe { wait_idle(self.dev) };
        }
        if self.ok || fns.vkDestroyImage.is_some() {
            self.collect(true);
            self.drop_internal();
            self.collect(true);
            let ps = [
                self.pso_convert,
                self.pso_motion,
                self.pso_ao_prep,
                self.pso_ao_filter,
                self.pso_ao_temporal,
                self.pso_ao_comp,
                self.pso_ao_main16,
                self.pso_ao_lut,
                self.pso_ao_cacao,
                self.pso_ao_mip_all,
                self.pso_ao_cacao2,
                self.pso_ao_curve,
                self.pso_ao_atrous,
                self.pso_ao_local,
                self.pso_upscale[0][0],
                self.pso_upscale[0][1],
                self.pso_upscale[0][2],
                self.pso_upscale[0][3],
                self.pso_upscale[0][4],
                self.pso_upscale[1][0],
                self.pso_upscale[1][1],
                self.pso_upscale[1][2],
                self.pso_upscale[1][3],
                self.pso_upscale[1][4],
                self.pso_sharpen[0],
                self.pso_sharpen[1],
                self.pso_sharpen[2],
                self.pso_sharpen[3],
                self.pso_sharpen[4],
            ];
            unsafe {
                let destroy_pipeline = fns.vkDestroyPipeline.unwrap();
                for p in ps {
                    if p != vk::Pipeline::null() {
                        destroy_pipeline(self.dev, p, std::ptr::null());
                    }
                }
                if self.time_q != vk::QueryPool::null() {
                    (fns.vkDestroyQueryPool.unwrap())(self.dev, self.time_q, std::ptr::null());
                }
                if self.pipe_layout != vk::PipelineLayout::null() {
                    (fns.vkDestroyPipelineLayout.unwrap())(self.dev, self.pipe_layout, std::ptr::null());
                }
                if self.set_layout != vk::DescriptorSetLayout::null() {
                    (fns.vkDestroyDescriptorSetLayout.unwrap())(self.dev, self.set_layout, std::ptr::null());
                }
                if self.pool != vk::DescriptorPool::null() {
                    (fns.vkDestroyDescriptorPool.unwrap())(self.dev, self.pool, std::ptr::null());
                }
                if self.sampler != vk::Sampler::null() {
                    (fns.vkDestroySampler.unwrap())(self.dev, self.sampler, std::ptr::null());
                }
                if !self.ubo_map.is_null() {
                    (fns.vkUnmapMemory.unwrap())(self.dev, self.ubo_mem);
                }
                if self.ubo != vk::Buffer::null() {
                    (fns.vkDestroyBuffer.unwrap())(self.dev, self.ubo, std::ptr::null());
                }
                if self.ubo_mem != vk::DeviceMemory::null() {
                    (fns.vkFreeMemory.unwrap())(self.dev, self.ubo_mem, std::ptr::null());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_variants() {
        assert!(is_depth(vk::Format::D32_SFLOAT));
        assert!(is_depth(vk::Format::D24_UNORM_S8_UINT));
        assert!(has_stencil(vk::Format::D24_UNORM_S8_UINT));
        assert!(!has_stencil(vk::Format::D32_SFLOAT));
        assert!(!is_depth(vk::Format::R16G16B16A16_SFLOAT));
        assert!(float_format(vk::Format::B10G11R11_UFLOAT_PACK32));
        assert!(!float_format(vk::Format::R8G8B8A8_UNORM));
        assert_eq!(sharpen_variant(vk::Format::R16G16B16A16_SFLOAT), 0);
        assert_eq!(sharpen_variant(vk::Format::R8G8B8A8_UNORM), 1);
        assert_eq!(sharpen_variant(vk::Format::A2B10G10R10_UNORM_PACK32), 2);
        assert_eq!(sharpen_variant(vk::Format::B10G11R11_UFLOAT_PACK32), 3);
        assert_eq!(sharpen_variant(vk::Format::R32G32B32A32_SFLOAT), 4);
        assert_eq!(sharpen_variant(vk::Format::R8_UNORM), -1);
    }

    #[test]
    fn the_shader_word_count_follows_the_bytes() {
        for code in [shaders::SPV_CONVERT, shaders::SPV_MOTION, shaders::SPV_AOCOMPOSE] {
            let w = shaders::words(code);
            assert_eq!(w.len() * 4, code.len());
            assert_eq!(w[0], 0x0723_0203);
        }
    }
}
