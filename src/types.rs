//! Types shared by the provider and the upscaler: what a context was created with and one upscale's
//! frame description (the original's `VestaCreateInfo`, `VestaImageVk`, `VestaFrameVk`).

use ash::vk;

/// What the context was created with (ffxCreateContextDescUpscale).
#[derive(Clone, Copy, Debug, Default)]
#[allow(non_snake_case)]
pub struct VestaCreateInfo {
    pub flags: u32,
    pub maxRenderW: u32,
    pub maxRenderH: u32,
    pub maxUpscaleW: u32,
    pub maxUpscaleH: u32,
}

/// One image as the game gave it: the Vulkan image, its format and the layout it is in.
#[derive(Clone, Copy, Debug)]
#[allow(non_snake_case)]
pub struct VestaImageVk {
    pub image: vk::Image,
    pub format: vk::Format,
    pub layout: vk::ImageLayout,
}

impl Default for VestaImageVk {
    fn default() -> Self {
        Self { image: vk::Image::null(), format: vk::Format::UNDEFINED, layout: vk::ImageLayout::GENERAL }
    }
}

/// One upscale on Vulkan: the game's images and the numbers FSR 3.1's dispatch gives.
#[derive(Clone, Copy, Debug)]
#[allow(non_snake_case)]
pub struct VestaFrameVk {
    pub cb: vk::CommandBuffer,
    pub color: VestaImageVk,
    pub depth: VestaImageVk,
    pub mv: VestaImageVk,
    pub exposure: VestaImageVk,
    pub reactive: VestaImageVk,
    pub output: VestaImageVk,
    pub rw: u32,
    pub rh: u32,
    pub ow: u32,
    pub oh: u32,
    /// FSR's convention: the sample at p + 0.5 stands for p + 0.5 - jitter (render px)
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
    /// x the reactive mask
    pub reactiveMul: f32,
    /// FSR 3.1's viewSpaceToMetersFactor; 0: unknown (1 assumed)
    pub metersPerUnit: f32,
    /// the camera (FSR 3.1's dispatch; 0: unknown)
    pub fovY: f32,
    pub zNear: f32,
    pub zFar: f32,
    pub reset: bool,
}

impl Default for VestaFrameVk {
    fn default() -> Self {
        Self {
            cb: vk::CommandBuffer::null(),
            color: VestaImageVk::default(),
            depth: VestaImageVk::default(),
            mv: VestaImageVk::default(),
            exposure: VestaImageVk::default(),
            reactive: VestaImageVk::default(),
            output: VestaImageVk::default(),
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
            reactiveMul: 1.0,
            metersPerUnit: 0.0,
            fovY: 0.0,
            zNear: 0.0,
            zFar: 0.0,
            reset: false,
        }
    }
}

/// One image as the game gave it on D3D12: the resource, its format and the state it is in
/// (the original's `ID3D12Resource *` with its description's format and its state).
#[cfg(windows)]
#[derive(Clone, Copy, Debug)]
#[allow(non_snake_case)]
pub struct VestaImage {
    /// `ID3D12Resource *`: the game's, borrowed - never AddRef'd nor Release'd.
    pub resource: *mut core::ffi::c_void,
    pub format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    pub state: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATES,
}

#[cfg(windows)]
impl Default for VestaImage {
    fn default() -> Self {
        Self {
            resource: core::ptr::null_mut(),
            format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN,
            state: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_COMMON,
        }
    }
}

/// One upscale on D3D12: the game's resources with the states they are in, and how to read them
/// (the original's frame).
#[cfg(windows)]
#[derive(Clone, Copy, Debug)]
#[allow(non_snake_case)]
pub struct VestaFrame {
    /// `ID3D12GraphicsCommandList *`
    pub cl: *mut core::ffi::c_void,
    pub color: VestaImage,
    pub depth: VestaImage,
    pub mv: VestaImage,
    pub exposure: VestaImage,
    pub reactive: VestaImage,
    pub output: VestaImage,
    pub rw: u32,
    pub rh: u32,
    pub ow: u32,
    pub oh: u32,
    /// FSR's convention: the sample at p + 0.5 stands for p + 0.5 - jitter (render px)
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
    /// x the reactive mask
    pub reactiveMul: f32,
    pub reset: bool,
    /// (FSR 3.1's viewSpaceToMetersFactor; 0: unknown - 1 assumed)
    pub metersPerUnit: f32,
    /// the camera (FSR 3.1's dispatch; 0: unknown) - the experimental AO / GI
    pub fovY: f32,
    pub zNear: f32,
    pub zFar: f32,
}

#[cfg(windows)]
impl Default for VestaFrame {
    fn default() -> Self {
        Self {
            cl: core::ptr::null_mut(),
            color: VestaImage::default(),
            depth: VestaImage::default(),
            mv: VestaImage::default(),
            exposure: VestaImage::default(),
            reactive: VestaImage::default(),
            output: VestaImage::default(),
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
            reactiveMul: 1.0,
            reset: false,
            metersPerUnit: 0.0,
            fovY: 0.0,
            zNear: 0.0,
            zFar: 0.0,
        }
    }
}
