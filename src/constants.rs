//! The passes' constants (`common.hlsli`'s cbuffer C, in order): the uniform buffer's struct and
//! the function that fills it from the settings and the frame (port of the original's
//! `src/constants.h`).
//!
//! The same file also carries Relight's constants (`ao_common.hlsli`'s cbuffer A) and their fill.
//! Field names are the original's (the cbuffer's): the layout is the shaders' ABI.

// (the port keeps the original's clamps and its literals - the FOV fallback 1.0472 among them - as they are)
#![allow(clippy::manual_clamp, clippy::approx_constant, clippy::too_many_arguments)]

use crate::settings::VestaSettings;
use crate::types::VestaFrameVk;

/// The passes' constants (the original's `VestaConstants`): 61 floats, the uniform buffer's 244 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[allow(non_snake_case)]
pub struct VestaConstants {
    pub rs: [f32; 2],
    pub os: [f32; 2],
    pub rsRcp: [f32; 2],
    pub osRcp: [f32; 2],
    pub jit: [f32; 2],
    pub ratio: f32,
    pub width: f32,
    pub alphaRest: f32,
    pub conf: f32,
    pub reset: f32,
    pub gammaRest: f32,
    pub react: f32,
    pub reactiveScale: f32,
    pub stabStep: f32,
    pub depthInverted: f32,
    pub mvScale: [f32; 2],
    pub mvSize: [f32; 2],
    pub jitCancel: [f32; 2],
    pub preExposure: f32,
    pub hdr: f32,
    pub exposureScale: f32,
    pub hasExposure: f32,
    pub hasReactive: f32,
    pub debugView: f32,
    pub indicator: f32,
    pub motionGamma: f32,
    pub motionShare: f32,
    pub motionMinMax: f32,
    pub antiShimmer: f32,
    pub sharpness: f32,
    pub changeScale: f32,
    pub shareFar: f32,
    pub shareNear: f32,
    pub encodePower: f32,
    pub motionNear: f32,
    pub splitClip: f32,
    pub history10: f32,
    pub frameWeight: f32,
    pub splitX: f32,
    pub autoReactive: f32,
    pub autoExposure: f32,
    pub historySharpen: f32,
    pub fusedSharpen: f32,
    /// 1 the temporal clip box, 2 the linear blend, 8 Reinhard's, 16 the blend alone, 128 the thin-feature lock
    pub upBits: f32,
    pub spare2: f32,
    pub depthStab: f32,
    pub farNear: f32,
    pub rampLo: f32,
    pub rampHi: f32,
    pub spare5: f32,
    pub spare6: f32,
    pub alphaSlow: f32,
    pub sharpenMode: f32,
}

// (61 root constants and the table: 62 DWORDs of D3D12's 64 - at 63, 0.6.9's first build, CreateRootSignature failed
// on a user's RTX 3070)
const _: () = assert!(std::mem::size_of::<VestaConstants>() == 61 * 4);

/// The passes' constants from the settings and the frame (the original's `vesta_fill_constants`).
///
/// `prevJit`: the previous frame's jitter, updated (the vectors' jitter cancellation).
pub fn vesta_fill_constants(
    k: &mut VestaConstants,
    s: &VestaSettings,
    fr: &VestaFrameVk,
    reset: bool,
    has_exposure: bool,
    has_reactive: bool,
    history10: bool,
    prevJit: &mut [f32; 2],
) {
    let rw = fr.rw as f32;
    let rh = fr.rh as f32;
    let ow = fr.ow as f32;
    let oh = fr.oh as f32;
    *k = VestaConstants::default();
    k.rs = [rw, rh];
    k.os = [ow, oh];
    k.rsRcp = [1.0 / rw, 1.0 / rh];
    k.osRcp = [1.0 / ow, 1.0 / oh];
    k.jit = [fr.jitX * s.jitterSignX, fr.jitY * s.jitterSignY];
    k.ratio = ow / rw;
    // (the narrow Gaussian narrower at low ratios: 0.875 x at 1.5x and below, as it is from 2x - there each output pixel
    // has samples close more often, and the narrower estimate is sharper and steadier at once)
    let lo = if k.ratio <= 1.5 {
        0.0
    } else if k.ratio >= 2.0 {
        1.0
    } else {
        (k.ratio - 1.5) / 0.5
    };
    k.width = s.width * (0.875 + 0.125 * lo);
    k.alphaRest = s.alphaRest;
    k.conf = s.conf;
    k.reset = if reset { 1.0 } else { 0.0 };
    k.gammaRest = s.gammaRest;
    k.react = s.react;
    k.reactiveScale = s.reactiveScale * fr.reactiveMul;
    k.mvScale = [s.mvSign * fr.mvToUv[0], s.mvSign * fr.mvToUv[1]];
    k.mvSize = [fr.mvRes[0], fr.mvRes[1]];
    if fr.jitteredMv {
        k.jitCancel = [(prevJit[0] - k.jit[0]) / rw, (prevJit[1] - k.jit[1]) / rh];
    }
    prevJit[0] = k.jit[0];
    prevJit[1] = k.jit[1];
    k.depthInverted = if fr.depthInverted { 1.0 } else { 0.0 };
    k.preExposure = if fr.preExposure > 0.0 { fr.preExposure } else { 1.0 };
    k.hdr = if fr.hdr { 1.0 } else { 0.0 };
    k.exposureScale = s.exposureScale * fr.exposureMul;
    k.hasExposure = if has_exposure { 1.0 } else { 0.0 };
    k.hasReactive = if has_reactive { 1.0 } else { 0.0 };
    k.debugView = s.debugView as f32;
    k.indicator = if s.indicator { 1.0 } else { 0.0 };
    k.motionGamma = s.motionGamma;
    k.motionShare = s.motionShare;
    k.motionMinMax = s.motionMinMax;
    k.sharpness = s.sharpness;
    k.changeScale = s.changeScale;
    k.shareFar = s.shareFar;
    k.shareNear = s.shareNear;
    k.encodePower = s.encodePower;
    k.motionNear = s.motionNear;
    k.splitClip = s.splitClip;
    k.history10 = if history10 { 1.0 } else { 0.0 };
    k.frameWeight = if s.frameWeight < 0.25 {
        0.25
    } else if s.frameWeight > 4.0 {
        4.0
    } else {
        s.frameWeight
    };
    // (below 1.5x the weight in use - the user's or FSR 3.1's settings' - x 0.5 at 1x, easing back by 1.5x)
    let r15 = if k.ratio <= 1.0 {
        0.0
    } else if k.ratio >= 1.5 {
        1.0
    } else {
        (k.ratio - 1.0) / 0.5
    };
    k.frameWeight *= 0.5 + 0.5 * r15;
    k.autoReactive = if has_reactive { 0.0 } else { s.autoReactive }; // (the game's own mask wins)
    k.stabStep = if s.stabStep > 0.01 { s.stabStep } else { 0.34 };
    // (upscale.hlsl: 0.03 up to 2x, 0.05 from 3x, the extra bounded by the samples' range)
    let hr = if k.ratio <= 2.0 {
        0.0
    } else if k.ratio >= 3.0 {
        1.0
    } else {
        k.ratio - 2.0
    };
    k.historySharpen = if s.historySharpen > 0.0 { (0.03 + 0.02 * hr) * s.historySharpen } else { 0.0 };
    // (the anti-shimmer by the ratio unless set: 0.4 up to 2x, 0.2 from 3x)
    let as_ = if s.antiShimmer >= 0.0 { s.antiShimmer } else { 0.6 - 0.15 * hr };
    k.antiShimmer = if as_ > 0.9 { 0.9 } else { as_ };
    // (the sharpening in the upscale, its own pass skipped: set by the driver)
    k.fusedSharpen = 0.0;
    k.rampLo = s.rampLo;
    k.rampHi = s.rampHi;
    k.alphaSlow = s.alphaSlow;
    // (the far share halved by 3x)
    k.shareFar *= 1.0 - 0.5 * hr;
    // (depth_stab, an experiment: far content at rest or slow steadier - farNear the nearness (1 - depth, ~ near /
    // distance) below which a pixel is far: depth_stab_from metres; in full from twice that)
    k.depthStab = if s.depthStab < 0.0 {
        0.0
    } else if s.depthStab > 1.0 {
        1.0
    } else {
        s.depthStab
    };
    {
        let zn = if fr.zNear > 0.0 { fr.zNear } else { 0.1 };
        let mpu = if fr.metersPerUnit > 0.0 { fr.metersPerUnit } else { 1.0 };
        k.farNear = zn * mpu / (if s.depthStabFrom > 1e-4 { s.depthStabFrom } else { 1e-4 });
    }
    k.sharpenMode = if s.sharpenMode == 1 || s.sharpenMode == 2 { s.sharpenMode as f32 } else { 0.0 };
    k.upBits = ((if s.tempBox { 1 } else { 0 }
        | if s.linBlend != 0 { 2 } else { 0 }
        | if s.linBlend == 2 || s.linBlend == 3 { 8 } else { 0 }
        | if s.linBlend == 3 || s.linBlend == 4 { 16 } else { 0 }
        | if s.upThinLock { 128 } else { 0 }) as u32) as f32;
    // (CAS at its default sharpness, 0.6 - as reconstructed: skipped, as Off - its pass' cost for a change hardly seen)
    if k.sharpenMode == 0.0 && (s.sharpness - 0.6).abs() < 0.005 {
        k.sharpenMode = 2.0;
    }
}

/// Relight's constants (the original's `AoConstants`, `shaders/ao_common.hlsli`'s cbuffer A, in order): 61
/// words - floats and the three bit-field carriers - the uniform buffer's 244 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[allow(non_snake_case)]
pub struct VestaAoConstants {
    pub rs: [f32; 2],
    pub rsRcp: [f32; 2],
    pub tanX: f32,
    pub tanY: f32,
    pub zNear: f32,
    pub zFar: f32,
    pub inverted: f32,
    pub frame: f32,
    pub aoStrength: f32,
    pub giStrength: f32,
    pub radiusWorld: f32,
    pub radiusScreen: f32,
    pub rays: f32,
    pub contact: f32,
    pub giDark: f32,
    pub spare0: f32,
    /// the local exposure's strength, bits 0 - 7
    pub params1: u32,
    pub temporal: f32,
    pub spatial: f32,
    pub axis: f32,
    pub mvScale: [f32; 2],
    pub mvSize: [f32; 2],
    pub giCeiling: f32,
    pub spare1: f32,
    pub mips: f32,
    pub params2: u32,
    pub flags: f32,
    /// bits: 1 the lookup table; the GI tests - `ao_common.hlsli`
    pub flags2: u32,
    pub cmips: f32,
    pub samples: f32,
    pub halfRes: f32,
    pub fadeZ: f32,
    /// the curve: its points, the spline's second derivatives; 0: none
    pub curveX: [f32; 8],
    pub curveY: [f32; 8],
    pub curveY2: [f32; 8],
    pub curveN: f32,
}

// (Relight's constants - D3D12: within the 61 root constants)
const _: () = assert!(std::mem::size_of::<VestaAoConstants>() == 61 * 4);
const _: () = assert!(std::mem::size_of::<VestaAoConstants>() <= std::mem::size_of::<VestaConstants>());

/// The curve: a line, none - not a spline (the original's `vesta_curve_line`).
pub fn vesta_curve_line(s: &VestaSettings) -> bool {
    s.curveN < 2
        || (s.curveN == 2
            && s.curveX[0] == 0.0
            && s.curveY[0] == 0.0
            && s.curveX[1] == 1.0
            && s.curveY[1] == 1.0)
}

/// The natural cubic spline's second derivatives `y2` at the `n` points `x` (increasing) (the original's
/// `vesta_curve_y2`).
pub fn vesta_curve_y2(n: i32, x: &[f32], y: &[f32], y2: &mut [f32]) {
    let mut u = [0.0f32; 8];
    y2[0] = 0.0;
    u[0] = 0.0;
    for i in 1..(n - 1) {
        let i = i as usize;
        let sig = (x[i] - x[i - 1]) / (x[i + 1] - x[i - 1]);
        let p = sig * y2[i - 1] + 2.0;
        y2[i] = (sig - 1.0) / p;
        let d = (y[i + 1] - y[i]) / (x[i + 1] - x[i]) - (y[i] - y[i - 1]) / (x[i] - x[i - 1]);
        u[i] = (6.0 * d / (x[i + 1] - x[i - 1]) - sig * u[i - 1]) / p;
    }
    y2[(n - 1) as usize] = 0.0;
    for k in (0..(n - 1)).rev() {
        let k = k as usize;
        y2[k] = y2[k] * y2[k + 1] + u[k];
    }
}

/// Relight's constants from the settings and the frame (the original's `vesta_fill_ao`).
///
/// `float_colour`: the game's colour a float format (HDR read). `temporal` (the history valid) and `axis` (the
/// filter's pass) are set by the upscaler.
pub fn vesta_fill_ao(ka: &mut VestaAoConstants, s: &VestaSettings, fr: &VestaFrameVk, float_colour: bool, frames: u64) {
    *ka = VestaAoConstants::default();
    let rw = fr.rw as f32;
    let rh = fr.rh as f32;
    ka.rs = [rw, rh];
    ka.rsRcp = [1.0 / rw, 1.0 / rh];
    let fov = if fr.fovY > 0.01 && fr.fovY < 3.1 { fr.fovY } else { 1.0472 }; // (none given - XeSS: 60 degrees)
    ka.tanY = (0.5 * fov).tan();
    ka.tanX = ka.tanY * rw / rh;
    ka.zNear = if fr.zNear > 0.0 { fr.zNear } else { 0.1 };
    ka.zFar = if fr.zFar > 0.0 { fr.zFar } else { 100000.0 };
    ka.inverted = if fr.depthInverted { 1.0 } else { 0.0 };
    ka.frame = (frames % 1024) as f32;
    ka.aoStrength = if s.aoStrength < 0.0 {
        0.0
    } else if s.aoStrength > 1.0 {
        1.0
    } else {
        s.aoStrength
    };
    ka.giStrength = if s.giStrength < 0.0 {
        0.0
    } else if s.giStrength > 4.0 {
        4.0
    } else {
        s.giStrength
    };
    ka.giDark = if s.giDark < 0.0 {
        0.0
    } else if s.giDark > 4.0 {
        4.0
    } else {
        s.giDark
    };
    ka.giCeiling = if s.giCeiling < 0.0 {
        0.0
    } else if s.giCeiling > 4.0 {
        4.0
    } else {
        s.giCeiling
    };
    ka.mips = if s.aoMips { 1.0 } else { 0.0 };
    // (flags: 1 backface boost, the GI's - ao_common.hlsli)
    ka.flags = ((if s.aoBackBoost { 1 } else { 0 }
        | if s.aoEmitterCos { 512 } else { 0 }
        | if s.aoBetterNormals { 2048 } else { 0 }
        | if s.aoGiWide { 16384 } else { 0 }
        | if s.aoGiFalloff { 1048576 } else { 0 }) as u32) as f32;
    ka.flags2 = 1; // (1: the occluder table - the API's, made)
    ka.cmips = if s.aoMips { 1.0 } else { 0.0 };
    ka.samples = if s.aoSamples < 4.0 {
        4.0
    } else if s.aoSamples > 32.0 {
        32.0
    } else {
        (s.aoSamples + 0.5).floor()
    };
    // (the AO's fade: from fadeZ view units on - its metres over the camera's metres a unit)
    ka.fadeZ = if s.aoFadeMeters > 0.0 {
        s.aoFadeMeters / (if fr.metersPerUnit > 0.0 { fr.metersPerUnit } else { 1.0 })
    } else {
        0.0
    };
    if !vesta_curve_line(s) {
        let n = if s.curveN > 8 { 8 } else { s.curveN };
        for i in 0..n {
            let i = i as usize;
            ka.curveX[i] = s.curveX[i];
            ka.curveY[i] = s.curveY[i];
        }
        vesta_curve_y2(n, &s.curveX, &s.curveY, &mut ka.curveY2);
        ka.curveN = n as f32;
    }
    // (flags2: HDR - the curve's pivot 30 % of the brightness: linear HDR 0.3 ^ 2.2, or [0, 1] colour;
    // the local exposure's strength in params1)
    ka.flags2 |= if fr.hdr || float_colour { 2048 } else { 0 };
    ka.params1 = ((if s.fxLocalExp < 0.0 {
        0.0
    } else if s.fxLocalExp > 1.0 {
        1.0
    } else {
        s.fxLocalExp
    }) * 255.0
        + 0.5) as u32;
    ka.params2 = 0;
    ka.radiusWorld = s.aoRadius;
    ka.radiusScreen = if s.aoScreen > 0.01 { s.aoScreen } else { 0.5 };
    ka.rays = 32.0;
    ka.contact = if s.aoContact < 0.0 {
        0.0
    } else if s.aoContact > 4.0 {
        4.0
    } else {
        s.aoContact
    };
    ka.spatial = if s.aoSpatial < 1.0 {
        1.0
    } else if s.aoSpatial > 2.0 {
        2.0
    } else {
        s.aoSpatial
    };
    ka.mvScale = [s.mvSign * fr.mvToUv[0], s.mvSign * fr.mvToUv[1]];
    ka.mvSize = [fr.mvRes[0], fr.mvRes[1]];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_are_sixty_one_words() {
        assert_eq!(std::mem::size_of::<VestaConstants>(), 61 * 4);
        assert_eq!(std::mem::size_of::<VestaAoConstants>(), 61 * 4);
    }

    #[test]
    fn fill_sets_the_sizes_and_the_ratios() {
        let s = VestaSettings::default();
        let mut fr = VestaFrameVk::default();
        fr.rw = 960;
        fr.rh = 536;
        fr.ow = 1920;
        fr.oh = 1080;
        let mut k = VestaConstants::default();
        let mut prev = [0.0f32; 2];
        vesta_fill_constants(&mut k, &s, &fr, true, false, false, true, &mut prev);
        assert_eq!(k.rs, [960.0, 536.0]);
        assert_eq!(k.os, [1920.0, 1080.0]);
        assert_eq!(k.reset, 1.0);
        assert_eq!(k.history10, 1.0);
        assert_eq!(k.sharpenMode, 2.0); // (CAS at its default sharpness 0.6: skipped, as Off)
        assert_eq!(k.upBits, (1 | 2 | 16 | 128) as f32);
        let mut ka = VestaAoConstants::default();
        vesta_fill_ao(&mut ka, &s, &fr, true, 0);
        assert_eq!(ka.rs, [960.0, 536.0]);
        assert_eq!(ka.flags2, 1 | 2048);
        assert_eq!(ka.samples, 16.0);
        assert_eq!(ka.curveN, 5.0);
    }
}
