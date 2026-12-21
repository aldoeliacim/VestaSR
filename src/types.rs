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
