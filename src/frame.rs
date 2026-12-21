//! An FSR 3.1 upscale dispatch as a `VestaFrameVk` (Vulkan) or a `VestaFrame` (D3D12), and the
//! format and layout helpers the upscalers share: `is_depth`, `has_stencil`, `vk_format`,
//! `float_format`, `sharpen_variant`, `vk_layout`; `view_format`, `float_format_dxgi`,
//! `d3d_state`.

use ash::vk;
use ash::vk::Handle;

use crate::ffx;
use crate::types::{VestaCreateInfo, VestaFrameVk, VestaImageVk};

#[cfg(windows)]
use crate::types::VestaFrame;

/// A depth format (viewed through its depth aspect).
pub fn is_depth(f: vk::Format) -> bool {
    matches!(
        f,
        vk::Format::D32_SFLOAT
            | vk::Format::D32_SFLOAT_S8_UINT
            | vk::Format::D24_UNORM_S8_UINT
            | vk::Format::D16_UNORM
            | vk::Format::X8_D24_UNORM_PACK32
            | vk::Format::D16_UNORM_S8_UINT
    )
}

/// A depth format that carries a stencil aspect too.
pub fn has_stencil(f: vk::Format) -> bool {
    matches!(
        f,
        vk::Format::D32_SFLOAT_S8_UINT | vk::Format::D24_UNORM_S8_UINT | vk::Format::D16_UNORM_S8_UINT
    )
}

/// FidelityFX's surface format -> VkFormat (depth: the FidelityFX API names a depth buffer by
/// its colour twin and marks it `FFX_API_RESOURCE_USAGE_DEPTHTARGET`).
pub fn vk_format(f: u32, depth: bool) -> vk::Format {
    use ffx::*;
    match f {
        FFX_API_SURFACE_FORMAT_R32G32B32A32_TYPELESS | FFX_API_SURFACE_FORMAT_R32G32B32A32_FLOAT => {
            vk::Format::R32G32B32A32_SFLOAT
        }
        FFX_API_SURFACE_FORMAT_R32G32B32A32_UINT => vk::Format::R32G32B32A32_UINT,
        FFX_API_SURFACE_FORMAT_R16G16B16A16_TYPELESS | FFX_API_SURFACE_FORMAT_R16G16B16A16_FLOAT => {
            vk::Format::R16G16B16A16_SFLOAT
        }
        FFX_API_SURFACE_FORMAT_R32G32B32_FLOAT => vk::Format::R32G32B32_SFLOAT,
        FFX_API_SURFACE_FORMAT_R32G32_TYPELESS | FFX_API_SURFACE_FORMAT_R32G32_FLOAT => {
            vk::Format::R32G32_SFLOAT
        }
        FFX_API_SURFACE_FORMAT_R8_UINT => vk::Format::R8_UINT,
        FFX_API_SURFACE_FORMAT_R32_UINT => {
            if depth {
                vk::Format::D24_UNORM_S8_UINT
            } else {
                vk::Format::R32_UINT
            }
        }
        FFX_API_SURFACE_FORMAT_R8G8B8A8_TYPELESS | FFX_API_SURFACE_FORMAT_R8G8B8A8_UNORM => {
            vk::Format::R8G8B8A8_UNORM
        }
        FFX_API_SURFACE_FORMAT_R8G8B8A8_SNORM => vk::Format::R8G8B8A8_SNORM,
        FFX_API_SURFACE_FORMAT_R8G8B8A8_SRGB => vk::Format::R8G8B8A8_SRGB,
        FFX_API_SURFACE_FORMAT_B8G8R8A8_TYPELESS | FFX_API_SURFACE_FORMAT_B8G8R8A8_UNORM => {
            vk::Format::B8G8R8A8_UNORM
        }
        FFX_API_SURFACE_FORMAT_B8G8R8A8_SRGB => vk::Format::B8G8R8A8_SRGB,
        FFX_API_SURFACE_FORMAT_R11G11B10_FLOAT => vk::Format::B10G11R11_UFLOAT_PACK32,
        FFX_API_SURFACE_FORMAT_R10G10B10A2_TYPELESS | FFX_API_SURFACE_FORMAT_R10G10B10A2_UNORM => {
            vk::Format::A2B10G10R10_UNORM_PACK32
        }
        FFX_API_SURFACE_FORMAT_R16G16_TYPELESS | FFX_API_SURFACE_FORMAT_R16G16_FLOAT => {
            vk::Format::R16G16_SFLOAT
        }
        FFX_API_SURFACE_FORMAT_R16G16_UINT => vk::Format::R16G16_UINT,
        FFX_API_SURFACE_FORMAT_R16G16_SINT => vk::Format::R16G16_SINT,
        FFX_API_SURFACE_FORMAT_R16_TYPELESS | FFX_API_SURFACE_FORMAT_R16_FLOAT => {
            vk::Format::R16_SFLOAT
        }
        FFX_API_SURFACE_FORMAT_R16_UINT => vk::Format::R16_UINT,
        FFX_API_SURFACE_FORMAT_R16_UNORM => {
            if depth {
                vk::Format::D16_UNORM
            } else {
                vk::Format::R16_UNORM
            }
        }
        FFX_API_SURFACE_FORMAT_R16_SNORM => vk::Format::R16_SNORM,
        FFX_API_SURFACE_FORMAT_R8_TYPELESS | FFX_API_SURFACE_FORMAT_R8_UNORM => {
            vk::Format::R8_UNORM
        }
        FFX_API_SURFACE_FORMAT_R8G8_TYPELESS | FFX_API_SURFACE_FORMAT_R8G8_UNORM => {
            vk::Format::R8G8_UNORM
        }
        FFX_API_SURFACE_FORMAT_R8G8_UINT => vk::Format::R8G8_UINT,
        FFX_API_SURFACE_FORMAT_R32_TYPELESS | FFX_API_SURFACE_FORMAT_R32_FLOAT => {
            if depth {
                vk::Format::D32_SFLOAT
            } else {
                vk::Format::R32_SFLOAT
            }
        }
        FFX_API_SURFACE_FORMAT_R9G9B9E5_SHAREDEXP => vk::Format::E5B9G9R9_UFLOAT_PACK32,
        _ => vk::Format::UNDEFINED,
    }
}

/// A float colour format: values above 1 (HDR).
pub fn float_format(f: vk::Format) -> bool {
    matches!(
        f,
        vk::Format::R32G32B32A32_SFLOAT
            | vk::Format::R32G32B32_SFLOAT
            | vk::Format::R16G16B16A16_SFLOAT
            | vk::Format::B10G11R11_UFLOAT_PACK32
            | vk::Format::E5B9G9R9_UFLOAT_PACK32
    )
}

/// The sharpening pipeline for an output format (-1: none - a format Vesta SR cannot write).
pub fn sharpen_variant(f: vk::Format) -> i32 {
    match f {
        vk::Format::R16G16B16A16_SFLOAT => 0,
        vk::Format::R8G8B8A8_UNORM => 1,
        vk::Format::A2B10G10R10_UNORM_PACK32 => 2,
        vk::Format::B10G11R11_UFLOAT_PACK32 => 3,
        vk::Format::R32G32B32A32_SFLOAT => 4,
        _ => -1,
    }
}

/// FidelityFX's resource state -> the layout the image is in.
pub fn vk_layout(s: u32, depth: bool) -> vk::ImageLayout {
    use ffx::*;
    match s {
        FFX_API_RESOURCE_STATE_COMPUTE_READ
        | FFX_API_RESOURCE_STATE_PIXEL_READ
        | FFX_API_RESOURCE_STATE_PIXEL_COMPUTE_READ => {
            if depth {
                vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL
            } else {
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
            }
        }
        FFX_API_RESOURCE_STATE_COPY_SRC => vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        FFX_API_RESOURCE_STATE_COPY_DEST => vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        FFX_API_RESOURCE_STATE_PRESENT => vk::ImageLayout::PRESENT_SRC_KHR,
        FFX_API_RESOURCE_STATE_RENDER_TARGET => {
            if depth {
                vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL
            } else {
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL
            }
        }
        _ => vk::ImageLayout::GENERAL, // (UNORDERED_ACCESS, COMMON, GENERIC_READ)
    }
}

/// An FSR 3.1 upscale dispatch (Vulkan backend) as a `VestaFrameVk` (false: a resource missing or
/// an unknown format).
pub fn frame_from_ffx_vk(d: &ffx::ffxDispatchDescUpscale, ci: &VestaCreateInfo, f: &mut VestaFrameVk) -> bool {
    *f = VestaFrameVk::default();
    f.cb = vk::CommandBuffer::from_raw(d.commandList as u64);
    let img = |r: &ffx::FfxApiResource, o: &mut VestaImageVk| {
        if r.resource.is_null() {
            return;
        }
        let depth = (r.description.usage & ffx::FFX_API_RESOURCE_USAGE_DEPTHTARGET) != 0;
        o.image = vk::Image::from_raw(r.resource as u64);
        o.format = vk_format(r.description.format, depth);
        o.layout = vk_layout(r.state, depth);
    };
    img(&d.color, &mut f.color);
    img(&d.depth, &mut f.depth);
    img(&d.motionVectors, &mut f.mv);
    img(&d.exposure, &mut f.exposure);
    img(&d.reactive, &mut f.reactive);
    img(&d.output, &mut f.output);
    if f.cb == vk::CommandBuffer::null()
        || f.color.image == vk::Image::null()
        || f.mv.image == vk::Image::null()
        || f.output.image == vk::Image::null()
    {
        return false;
    }
    if f.color.format == vk::Format::UNDEFINED
        || f.mv.format == vk::Format::UNDEFINED
        || f.output.format == vk::Format::UNDEFINED
        || (f.depth.image != vk::Image::null() && f.depth.format == vk::Format::UNDEFINED)
    {
        return false;
    }
    f.rw = if d.renderSize.width != 0 { d.renderSize.width } else { d.color.description.width };
    f.rh = if d.renderSize.height != 0 { d.renderSize.height } else { d.color.description.height };
    f.ow = if d.upscaleSize.width != 0 { d.upscaleSize.width } else { ci.maxUpscaleW };
    f.oh = if d.upscaleSize.height != 0 { d.upscaleSize.height } else { ci.maxUpscaleH };
    if f.ow == 0 || f.oh == 0 {
        f.ow = d.output.description.width;
        f.oh = d.output.description.height;
    }
    f.jitX = d.jitterOffset.x;
    f.jitY = d.jitterOffset.y;
    let display_mv = (ci.flags & ffx::FFX_UPSCALE_ENABLE_DISPLAY_RESOLUTION_MOTION_VECTORS) != 0;
    f.mvRes[0] = if display_mv { f.ow as f32 } else { f.rw as f32 };
    f.mvRes[1] = if display_mv { f.oh as f32 } else { f.rh as f32 };
    f.mvToUv[0] = d.motionVectorScale.x / f.mvRes[0];
    f.mvToUv[1] = d.motionVectorScale.y / f.mvRes[1];
    f.jitteredMv = (ci.flags & ffx::FFX_UPSCALE_ENABLE_MOTION_VECTORS_JITTER_CANCELLATION) != 0;
    f.depthInverted = (ci.flags & ffx::FFX_UPSCALE_ENABLE_DEPTH_INVERTED) != 0;
    f.hdr = (ci.flags & ffx::FFX_UPSCALE_ENABLE_HIGH_DYNAMIC_RANGE) != 0;
    f.preExposure = if d.preExposure > 0.0 { d.preExposure } else { 1.0 };
    f.fovY = d.cameraFovAngleVertical;
    f.zNear = d.cameraNear;
    f.zFar = d.cameraFar;
    f.metersPerUnit = d.viewSpaceToMetersFactor;
    f.reset = d.reset;
    true
}

// ---- D3D12 ----

/// A typed format to view a (possibly typeless, sRGB or depth) resource with (the original's
/// `dxgi_formats.h` `view_format`).
#[cfg(windows)]
pub fn view_format(
    f: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    uav: bool,
) -> windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT {
    use windows::Win32::Graphics::Dxgi::Common::*;
    match f {
        DXGI_FORMAT_R32G32B32A32_TYPELESS => DXGI_FORMAT_R32G32B32A32_FLOAT,
        DXGI_FORMAT_R16G16B16A16_TYPELESS => DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_FORMAT_R32G32_TYPELESS => DXGI_FORMAT_R32G32_FLOAT,
        DXGI_FORMAT_R10G10B10A2_TYPELESS => DXGI_FORMAT_R10G10B10A2_UNORM,
        DXGI_FORMAT_R8G8B8A8_TYPELESS => DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => {
            if uav {
                DXGI_FORMAT_R8G8B8A8_UNORM
            } else {
                f
            }
        }
        DXGI_FORMAT_B8G8R8A8_TYPELESS => DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => {
            if uav {
                DXGI_FORMAT_B8G8R8A8_UNORM
            } else {
                f
            }
        }
        DXGI_FORMAT_R16G16_TYPELESS => DXGI_FORMAT_R16G16_FLOAT,
        DXGI_FORMAT_R32_TYPELESS => DXGI_FORMAT_R32_FLOAT,
        DXGI_FORMAT_D32_FLOAT => DXGI_FORMAT_R32_FLOAT,
        DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT => {
            DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS
        }
        DXGI_FORMAT_R24G8_TYPELESS | DXGI_FORMAT_D24_UNORM_S8_UINT => {
            DXGI_FORMAT_R24_UNORM_X8_TYPELESS
        }
        DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_D16_UNORM => DXGI_FORMAT_R16_UNORM,
        DXGI_FORMAT_R8_TYPELESS => DXGI_FORMAT_R8_UNORM,
        DXGI_FORMAT_R8G8_TYPELESS => DXGI_FORMAT_R8G8_UNORM,
        _ => f,
    }
}

/// A float colour format: values above 1 (HDR) (the original's `dxgi_formats.h` `float_format`).
#[cfg(windows)]
pub fn float_format_dxgi(f: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT) -> bool {
    use windows::Win32::Graphics::Dxgi::Common::*;
    matches!(
        view_format(f, false),
        DXGI_FORMAT_R32G32B32A32_FLOAT
            | DXGI_FORMAT_R32G32B32_FLOAT
            | DXGI_FORMAT_R16G16B16A16_FLOAT
            | DXGI_FORMAT_R11G11B10_FLOAT
            | DXGI_FORMAT_R9G9B9E5_SHAREDEXP
    )
}

/// FidelityFX's resource state as D3D12's (the original's `d3d_state`).
#[cfg(windows)]
pub fn d3d_state(s: u32) -> windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATES {
    use crate::ffx::*;
    use windows::Win32::Graphics::Direct3D12::*;
    match s {
        FFX_API_RESOURCE_STATE_COMMON => D3D12_RESOURCE_STATE_COMMON,
        FFX_API_RESOURCE_STATE_UNORDERED_ACCESS => D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        FFX_API_RESOURCE_STATE_COMPUTE_READ => D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
        FFX_API_RESOURCE_STATE_PIXEL_READ => D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
        FFX_API_RESOURCE_STATE_PIXEL_COMPUTE_READ => {
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE
        }
        FFX_API_RESOURCE_STATE_COPY_SRC => D3D12_RESOURCE_STATE_COPY_SOURCE,
        FFX_API_RESOURCE_STATE_COPY_DEST => D3D12_RESOURCE_STATE_COPY_DEST,
        FFX_API_RESOURCE_STATE_GENERIC_READ => D3D12_RESOURCE_STATE_GENERIC_READ,
        FFX_API_RESOURCE_STATE_INDIRECT_ARGUMENT => D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,
        FFX_API_RESOURCE_STATE_PRESENT => D3D12_RESOURCE_STATE_PRESENT,
        FFX_API_RESOURCE_STATE_RENDER_TARGET => D3D12_RESOURCE_STATE_RENDER_TARGET,
        _ => D3D12_RESOURCE_STATE_COMMON,
    }
}

/// A resource's description, borrowed without touching its reference count (a null resource: zeroed).
#[cfg(windows)]
fn d3d_desc_of(p: *mut core::ffi::c_void) -> windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC {
    use windows::core::Interface;
    use windows::Win32::Graphics::Direct3D12::*;
    if p.is_null() {
        return D3D12_RESOURCE_DESC::default();
    }
    let r = core::mem::ManuallyDrop::new(unsafe { ID3D12Resource::from_raw(p) });
    unsafe { r.GetDesc() }
}

/// An FSR 3.1 upscale dispatch (D3D12 backend) as a `VestaFrame` (false: a resource missing).
#[cfg(windows)]
pub fn frame_from_ffx_dx12(d: &ffx::ffxDispatchDescUpscale, ci: &VestaCreateInfo, f: &mut VestaFrame) -> bool {
    *f = VestaFrame::default();
    f.cl = d.commandList;
    f.color.resource = d.color.resource;
    f.depth.resource = d.depth.resource;
    f.mv.resource = d.motionVectors.resource;
    f.exposure.resource = d.exposure.resource;
    f.reactive.resource = d.reactive.resource;
    f.output.resource = d.output.resource;
    if f.cl.is_null()
        || f.color.resource.is_null()
        || f.depth.resource.is_null()
        || f.mv.resource.is_null()
        || f.output.resource.is_null()
    {
        return false;
    }
    f.color.state = d3d_state(d.color.state);
    f.depth.state = d3d_state(d.depth.state);
    f.mv.state = d3d_state(d.motionVectors.state);
    f.exposure.state = d3d_state(d.exposure.state);
    f.reactive.state = d3d_state(d.reactive.state);
    f.output.state = d3d_state(d.output.state);
    // (the resources' formats from their descriptions, as the game made them: typeless, sRGB or depth are
    // viewed through `view_format` when written as descriptors)
    f.color.format = d3d_desc_of(f.color.resource).Format;
    f.depth.format = d3d_desc_of(f.depth.resource).Format;
    f.mv.format = d3d_desc_of(f.mv.resource).Format;
    f.output.format = d3d_desc_of(f.output.resource).Format;
    f.exposure.format = d3d_desc_of(f.exposure.resource).Format;
    f.reactive.format = d3d_desc_of(f.reactive.resource).Format;
    let cd = d3d_desc_of(f.color.resource);
    let od = d3d_desc_of(f.output.resource);
    f.rw = if d.renderSize.width != 0 { d.renderSize.width } else { cd.Width as u32 };
    f.rh = if d.renderSize.height != 0 { d.renderSize.height } else { cd.Height };
    f.ow = if d.upscaleSize.width != 0 { d.upscaleSize.width } else { ci.maxUpscaleW };
    f.oh = if d.upscaleSize.height != 0 { d.upscaleSize.height } else { ci.maxUpscaleH };
    if f.ow == 0 || f.oh == 0 {
        f.ow = od.Width as u32;
        f.oh = od.Height;
    }
    f.jitX = d.jitterOffset.x;
    f.jitY = d.jitterOffset.y;
    let display_mv = (ci.flags & ffx::FFX_UPSCALE_ENABLE_DISPLAY_RESOLUTION_MOTION_VECTORS) != 0;
    f.mvRes[0] = if display_mv { f.ow as f32 } else { f.rw as f32 };
    f.mvRes[1] = if display_mv { f.oh as f32 } else { f.rh as f32 };
    // (FSR: the previous uv = uv + mv x scale / the vectors' resolution)
    f.mvToUv[0] = d.motionVectorScale.x / f.mvRes[0];
    f.mvToUv[1] = d.motionVectorScale.y / f.mvRes[1];
    f.jitteredMv = (ci.flags & ffx::FFX_UPSCALE_ENABLE_MOTION_VECTORS_JITTER_CANCELLATION) != 0;
    f.depthInverted = (ci.flags & ffx::FFX_UPSCALE_ENABLE_DEPTH_INVERTED) != 0;
    f.hdr = (ci.flags & ffx::FFX_UPSCALE_ENABLE_HIGH_DYNAMIC_RANGE) != 0;
    f.preExposure = if d.preExposure > 0.0 { d.preExposure } else { 1.0 };
    f.fovY = d.cameraFovAngleVertical;
    f.zNear = d.cameraNear;
    f.zFar = d.cameraFar;
    f.metersPerUnit = d.viewSpaceToMetersFactor;
    f.reset = d.reset;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn res(image: u64, format: u32, state: u32, usage: u32, w: u32, h: u32) -> ffx::FfxApiResource {
        ffx::FfxApiResource {
            resource: image as *mut core::ffi::c_void,
            description: ffx::FfxApiResourceDescription {
                type_: 2,
                format,
                width: w,
                height: h,
                depth: 1,
                mipCount: 1,
                flags: 0,
                usage,
            },
            state,
        }
    }

    #[test]
    fn converts_a_dispatch() {
        let mut d: ffx::ffxDispatchDescUpscale = unsafe { core::mem::zeroed() };
        d.header.type_ = ffx::FFX_API_DISPATCH_DESC_TYPE_UPSCALE;
        d.commandList = 0x1234 as *mut core::ffi::c_void;
        d.color = res(0x11, ffx::FFX_API_SURFACE_FORMAT_R16G16B16A16_FLOAT, ffx::FFX_API_RESOURCE_STATE_PIXEL_COMPUTE_READ, 0, 1920, 1080);
        d.depth = res(0x22, ffx::FFX_API_SURFACE_FORMAT_R32_FLOAT, ffx::FFX_API_RESOURCE_STATE_PIXEL_READ, ffx::FFX_API_RESOURCE_USAGE_DEPTHTARGET, 1920, 1080);
        d.motionVectors = res(0x33, ffx::FFX_API_SURFACE_FORMAT_R16G16_FLOAT, ffx::FFX_API_RESOURCE_STATE_PIXEL_READ, 0, 1920, 1080);
        d.output = res(0x44, ffx::FFX_API_SURFACE_FORMAT_R16G16B16A16_FLOAT, ffx::FFX_API_RESOURCE_STATE_UNORDERED_ACCESS, 0, 3840, 2160);
        d.motionVectorScale = ffx::FfxApiFloatCoords2D { x: -2.0, y: -2.0 };
        d.jitterOffset = ffx::FfxApiFloatCoords2D { x: 0.25, y: -0.125 };
        d.renderSize = ffx::FfxApiDimensions2D { width: 1920, height: 1080 };
        d.preExposure = 0.5;
        d.reset = true;
        d.cameraNear = 0.1;
        d.cameraFar = 1000.0;
        d.cameraFovAngleVertical = 0.9;
        d.viewSpaceToMetersFactor = 0.01;
        let ci = VestaCreateInfo {
            flags: ffx::FFX_UPSCALE_ENABLE_HIGH_DYNAMIC_RANGE | ffx::FFX_UPSCALE_ENABLE_DEPTH_INVERTED,
            maxRenderW: 1920,
            maxRenderH: 1080,
            maxUpscaleW: 3840,
            maxUpscaleH: 2160,
        };
        let mut f = VestaFrameVk::default();
        assert!(frame_from_ffx_vk(&d, &ci, &mut f));
        assert_eq!(f.cb, vk::CommandBuffer::from_raw(0x1234));
        assert_eq!(f.color.format, vk::Format::R16G16B16A16_SFLOAT);
        assert_eq!(f.color.layout, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
        assert_eq!(f.depth.format, vk::Format::D32_SFLOAT);
        assert_eq!(f.depth.layout, vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL);
        assert_eq!(f.mv.format, vk::Format::R16G16_SFLOAT);
        assert_eq!(f.exposure.image, vk::Image::null());
        assert_eq!(f.output.layout, vk::ImageLayout::GENERAL);
        assert_eq!((f.rw, f.rh, f.ow, f.oh), (1920, 1080, 3840, 2160));
        assert_eq!(f.mvRes, [1920.0, 1080.0]);
        assert_eq!(f.mvToUv, [-2.0 / 1920.0, -2.0 / 1080.0]);
        assert!(!f.jitteredMv);
        assert!(f.depthInverted);
        assert!(f.hdr);
        assert_eq!(f.preExposure, 0.5);
        assert_eq!((f.jitX, f.jitY), (0.25, -0.125));
        assert_eq!((f.zNear, f.zFar, f.fovY, f.metersPerUnit), (0.1, 1000.0, 0.9, 0.01));
        assert!(f.reset);
        // a missing output: refused
        d.output.resource = core::ptr::null_mut();
        assert!(!frame_from_ffx_vk(&d, &ci, &mut f));
        // a format the upscaler does not know: refused
        d.output = res(0x44, 999, ffx::FFX_API_RESOURCE_STATE_UNORDERED_ACCESS, 0, 3840, 2160);
        assert!(!frame_from_ffx_vk(&d, &ci, &mut f));
    }

    #[test]
    fn display_resolution_motion_vectors() {
        let mut d: ffx::ffxDispatchDescUpscale = unsafe { core::mem::zeroed() };
        d.commandList = 0x1234 as *mut core::ffi::c_void;
        d.color = res(0x11, ffx::FFX_API_SURFACE_FORMAT_R16G16B16A16_FLOAT, ffx::FFX_API_RESOURCE_STATE_COMPUTE_READ, 0, 960, 540);
        d.motionVectors = res(0x33, ffx::FFX_API_SURFACE_FORMAT_R16G16_FLOAT, ffx::FFX_API_RESOURCE_STATE_COMPUTE_READ, 0, 960, 540);
        d.output = res(0x44, ffx::FFX_API_SURFACE_FORMAT_R16G16B16A16_FLOAT, ffx::FFX_API_RESOURCE_STATE_UNORDERED_ACCESS, 0, 1920, 1080);
        d.motionVectorScale = ffx::FfxApiFloatCoords2D { x: 960.0, y: 540.0 };
        let ci = VestaCreateInfo {
            flags: ffx::FFX_UPSCALE_ENABLE_DISPLAY_RESOLUTION_MOTION_VECTORS
                | ffx::FFX_UPSCALE_ENABLE_MOTION_VECTORS_JITTER_CANCELLATION,
            maxRenderW: 960,
            maxRenderH: 540,
            maxUpscaleW: 1920,
            maxUpscaleH: 1080,
        };
        let mut f = VestaFrameVk::default();
        assert!(frame_from_ffx_vk(&d, &ci, &mut f));
        assert_eq!((f.rw, f.rh, f.ow, f.oh), (960, 540, 1920, 1080));
        assert_eq!(f.mvRes, [1920.0, 1080.0]);
        assert_eq!(f.mvToUv, [0.5, 0.5]);
        assert!(f.jitteredMv);
        assert!(!f.hdr);
    }
}
