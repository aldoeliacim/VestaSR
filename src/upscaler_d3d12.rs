//! The D3D12 upscaler (the original's D3D12 upscaler), as compute shaders recorded into the game's
//! command list: convert (render size; with the change against the history in an extra group) ->
//! motion (render size: the motion checks, the derived reactive mask) -> upscale (output size) ->
//! sharpen (output size, but with a debug view). The history, the stability levels, the convert and
//! motion passes' outputs are each a ping-pong pair; Relight's ambient occlusion and global
//! illumination (the original's EXPERIMENTAL) run before the convert pass, into a colour every
//! later pass reads in the game's place.
//!
//! The history is RGB10A2 or RGBA16F (rgb encoded), the stability levels R8 (R8G8 with the
//! anti-shimmer's state).

#![allow(non_snake_case)]
#![allow(clippy::too_many_arguments)]

use core::ffi::c_void;
use core::mem::{size_of, ManuallyDrop};

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory4, DXGI_ADAPTER_DESC1};

use crate::constants::{vesta_fill_ao, vesta_fill_constants, VestaAoConstants, VestaConstants};
use crate::ffx;
use crate::frame::{float_format_dxgi, view_format};
use crate::log::vesta_log;
use crate::settings::VestaSettings;
use crate::shaders_dx12 as sh;
use crate::types::{VestaCreateInfo, VestaFrame, VestaFrameVk};

/// The passes' root constants (the original's `kConstants`): `VestaConstants`' 61 DWORDs.
const K_CONSTANTS: u32 = (size_of::<VestaConstants>() / 4) as u32;
/// Relight's root constants: `VestaAoConstants`' 61 DWORDs (the same table slot).
const K_AO_CONSTANTS: u32 = (size_of::<VestaAoConstants>() / 4) as u32;
/// t0 - t10 (t8, t9: the 1x upscale's motion pass; t10: the temporal clip box).
const K_SRVS: usize = 11;
/// u0 - u4 (u3: the 1x upscale's motion pass; u4: the temporal clip box).
const K_UAVS: usize = 5;
const K_TABLE: u32 = (K_SRVS + K_UAVS) as u32;
const K_TABLES_PER_FRAME: u32 = 5;
/// (descriptors are rewritten 256 frames later: long past the GPU's use)
const K_FRAMES_IN_RING: u32 = 256;
/// (the upscale's group: upscale.hlsl GX, GY)
const K_UP_GX: u32 = 16;
const K_UP_GY: u32 = 8;
/// (frames before a retired texture is released)
const K_RETIRE: u64 = 8;
/// (the passes' timestamps: five a frame into a ring, read back kTimeRing frames later)
const K_TIME_RING: u32 = 8;
const K_STAMPS: u32 = 14;

const X: DXGI_FORMAT = DXGI_FORMAT_UNKNOWN;
const F16: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;

/// Relight's 64 x 64 blue noise mask (the original's `kBlueNoise64`): each texel's rank, 0 - 255 - the
/// main pass' noise with `aoBlueNoise` (aomain.hlsl, t8).
const K_BLUE_NOISE64: [u8; 4096] = [
    105, 245, 123, 221, 54, 180, 217, 142, 70, 235, 116, 20, 247, 44, 218, 97, 195, 133, 165, 216, 40, 239, 12, 221, 32, 121, 10, 155, 206, 131, 0, 187, 83, 208, 9, 197, 51, 179, 82, 11, 229, 141, 89, 199, 152, 73, 24, 212, 121, 193, 165, 46, 187, 234, 27, 55, 165, 74, 238, 112, 21, 248, 188, 164,
    57, 178, 70, 158, 85, 129, 22, 253, 100, 32, 199, 89, 181, 109, 142, 75, 17, 231, 66, 26, 123, 176, 70, 141, 59, 210, 174, 106, 81, 39, 217, 144, 49, 117, 239, 73, 143, 26, 206, 133, 65, 166, 6, 56, 130, 244, 169, 139, 87, 35, 250, 125, 80, 158, 118, 254, 99, 137, 11, 209, 157, 124, 218, 7,
    230, 38, 208, 12, 243, 196, 58, 156, 205, 126, 164, 63, 227, 29, 206, 171, 41, 156, 104, 247, 148, 93, 231, 111, 189, 92, 232, 20, 194, 246, 110, 71, 227, 153, 35, 169, 105, 253, 162, 42, 240, 111, 213, 179, 102, 41, 188, 0, 231, 61, 146, 8, 211, 63, 190, 1, 213, 44, 184, 86, 55, 33, 80, 140,
    168, 120, 91, 145, 44, 168, 114, 80, 18, 50, 244, 5, 153, 130, 57, 255, 120, 189, 2, 202, 55, 17, 197, 43, 3, 146, 69, 133, 56, 158, 27, 176, 14, 95, 190, 221, 2, 62, 120, 94, 183, 31, 82, 235, 20, 209, 79, 107, 159, 205, 96, 228, 110, 33, 141, 83, 162, 116, 225, 149, 242, 182, 206, 97,
    255, 25, 186, 236, 101, 27, 233, 218, 177, 139, 213, 105, 82, 200, 10, 92, 215, 69, 139, 86, 224, 165, 130, 245, 171, 215, 33, 241, 184, 88, 214, 135, 241, 58, 123, 80, 138, 227, 197, 14, 217, 154, 134, 67, 163, 120, 255, 53, 128, 25, 185, 47, 170, 246, 203, 49, 240, 24, 67, 106, 4, 131, 62, 15,
    199, 77, 55, 127, 207, 63, 134, 9, 98, 70, 187, 41, 163, 234, 113, 151, 23, 238, 47, 182, 110, 33, 79, 59, 119, 84, 160, 107, 10, 122, 46, 77, 194, 161, 213, 27, 180, 38, 148, 78, 52, 249, 3, 201, 44, 144, 14, 194, 167, 240, 70, 137, 86, 15, 125, 101, 180, 144, 200, 39, 175, 229, 113, 156,
    103, 141, 222, 3, 174, 84, 191, 159, 248, 30, 123, 224, 15, 64, 191, 40, 176, 116, 161, 18, 249, 204, 151, 221, 21, 194, 51, 226, 202, 155, 254, 3, 112, 23, 51, 249, 90, 113, 241, 173, 105, 125, 87, 174, 217, 94, 226, 76, 39, 104, 5, 219, 157, 189, 67, 233, 7, 80, 122, 251, 90, 49, 212, 30,
    234, 184, 41, 110, 148, 237, 37, 118, 57, 196, 149, 81, 180, 138, 246, 79, 211, 95, 220, 72, 135, 93, 8, 178, 100, 250, 140, 18, 95, 60, 182, 140, 230, 96, 147, 198, 164, 60, 18, 210, 28, 195, 230, 59, 113, 31, 171, 125, 209, 152, 195, 118, 23, 227, 41, 151, 209, 52, 218, 151, 19, 165, 134, 66,
    8, 87, 162, 247, 59, 16, 209, 93, 225, 0, 106, 243, 50, 100, 25, 129, 59, 13, 141, 37, 192, 56, 238, 126, 65, 35, 171, 75, 130, 220, 26, 84, 208, 171, 70, 125, 8, 232, 138, 71, 159, 42, 139, 10, 156, 235, 63, 8, 243, 87, 57, 253, 79, 110, 170, 89, 132, 178, 30, 102, 191, 78, 246, 172,
    211, 129, 25, 194, 79, 126, 177, 143, 75, 164, 207, 20, 169, 202, 226, 156, 195, 251, 169, 231, 118, 164, 32, 199, 154, 230, 110, 190, 238, 40, 166, 120, 47, 19, 237, 41, 215, 99, 191, 117, 221, 84, 184, 252, 77, 201, 140, 187, 113, 32, 178, 132, 45, 213, 28, 248, 16, 109, 235, 56, 223, 12, 112, 45,
    185, 60, 222, 104, 158, 218, 49, 24, 254, 45, 136, 66, 118, 37, 83, 5, 115, 47, 103, 80, 1, 218, 106, 78, 19, 207, 55, 4, 148, 98, 204, 65, 250, 188, 110, 144, 79, 174, 26, 49, 242, 21, 107, 46, 122, 19, 100, 44, 227, 146, 13, 232, 155, 192, 128, 66, 203, 157, 75, 145, 124, 202, 152, 93,
    117, 253, 143, 44, 4, 244, 97, 198, 112, 181, 92, 238, 213, 145, 186, 241, 72, 180, 20, 198, 148, 68, 255, 177, 142, 91, 127, 248, 69, 184, 14, 131, 152, 88, 0, 205, 53, 255, 150, 94, 170, 133, 206, 161, 220, 179, 246, 82, 168, 70, 207, 92, 62, 1, 98, 182, 39, 243, 6, 183, 37, 64, 239, 29,
    167, 20, 74, 200, 121, 172, 64, 153, 7, 220, 31, 159, 9, 102, 52, 132, 211, 152, 238, 129, 211, 43, 122, 10, 227, 45, 163, 213, 34, 114, 234, 214, 29, 179, 229, 161, 123, 13, 195, 66, 213, 4, 62, 91, 32, 64, 151, 3, 216, 127, 36, 187, 116, 239, 217, 143, 82, 120, 196, 95, 230, 172, 82, 217,
    52, 102, 178, 232, 86, 29, 135, 237, 82, 128, 56, 192, 76, 224, 174, 19, 98, 34, 61, 92, 25, 162, 189, 58, 99, 197, 21, 82, 139, 173, 91, 51, 76, 116, 40, 68, 101, 221, 137, 36, 120, 237, 148, 194, 233, 132, 107, 196, 55, 100, 250, 142, 19, 164, 52, 23, 169, 222, 51, 138, 26, 109, 0, 132,
    203, 241, 9, 152, 58, 212, 181, 43, 206, 165, 247, 114, 139, 36, 253, 70, 165, 228, 115, 179, 242, 81, 217, 150, 245, 118, 181, 231, 58, 200, 5, 165, 244, 141, 199, 240, 27, 167, 82, 247, 98, 183, 29, 115, 14, 174, 36, 225, 158, 17, 170, 72, 204, 88, 126, 255, 106, 10, 72, 210, 157, 251, 192, 150,
    77, 120, 41, 131, 225, 98, 16, 117, 69, 11, 94, 24, 209, 154, 111, 199, 128, 4, 195, 44, 140, 13, 108, 31, 71, 2, 147, 96, 28, 253, 132, 106, 210, 20, 90, 127, 185, 56, 203, 8, 160, 74, 53, 206, 86, 254, 71, 136, 84, 234, 113, 46, 230, 29, 192, 60, 180, 146, 238, 118, 44, 87, 61, 30,
    161, 210, 89, 194, 27, 160, 248, 198, 138, 226, 177, 234, 51, 88, 10, 46, 220, 83, 250, 155, 67, 226, 133, 204, 162, 234, 46, 219, 112, 158, 67, 38, 185, 59, 152, 9, 224, 104, 144, 45, 216, 134, 232, 163, 124, 49, 200, 7, 186, 34, 212, 178, 135, 104, 155, 226, 34, 91, 188, 22, 167, 205, 125, 229,
    15, 54, 252, 174, 73, 113, 50, 86, 153, 35, 62, 130, 161, 192, 244, 175, 143, 57, 106, 22, 175, 96, 187, 51, 87, 177, 130, 74, 194, 13, 215, 236, 96, 171, 252, 78, 161, 29, 235, 116, 188, 22, 100, 1, 221, 144, 95, 240, 120, 148, 66, 8, 81, 243, 16, 75, 136, 207, 57, 105, 245, 7, 176, 101,
    188, 145, 108, 7, 140, 236, 188, 1, 219, 98, 200, 107, 21, 68, 124, 97, 18, 208, 185, 127, 236, 42, 9, 248, 111, 16, 206, 35, 169, 137, 83, 124, 6, 135, 36, 209, 121, 68, 172, 89, 63, 250, 175, 72, 41, 181, 25, 166, 51, 101, 252, 163, 200, 51, 214, 116, 172, 9, 224, 151, 74, 139, 43, 241,
    124, 31, 226, 61, 216, 36, 131, 68, 166, 253, 15, 175, 237, 204, 34, 224, 164, 76, 38, 216, 80, 118, 158, 216, 145, 65, 242, 93, 230, 24, 183, 51, 201, 228, 103, 52, 187, 242, 17, 207, 32, 127, 149, 196, 244, 111, 211, 76, 228, 190, 26, 92, 121, 143, 184, 37, 251, 85, 126, 31, 182, 211, 94, 67,
    167, 86, 198, 160, 97, 172, 206, 109, 39, 125, 77, 49, 139, 86, 152, 56, 116, 245, 146, 0, 168, 195, 57, 83, 27, 191, 119, 155, 60, 104, 250, 152, 74, 22, 179, 143, 2, 97, 132, 156, 227, 105, 51, 86, 14, 134, 45, 151, 9, 129, 215, 42, 238, 0, 67, 106, 158, 52, 192, 235, 59, 115, 21, 222,
    1, 236, 42, 120, 11, 77, 22, 243, 186, 149, 208, 224, 110, 3, 240, 196, 15, 181, 104, 63, 254, 29, 210, 137, 224, 166, 47, 1, 203, 144, 37, 216, 113, 162, 246, 83, 219, 199, 42, 60, 191, 6, 233, 203, 165, 96, 238, 178, 112, 68, 173, 147, 76, 166, 230, 204, 17, 219, 103, 5, 163, 254, 150, 196,
    136, 71, 151, 250, 183, 230, 143, 94, 58, 8, 90, 32, 163, 183, 73, 131, 92, 48, 221, 133, 87, 149, 110, 7, 101, 251, 80, 187, 227, 122, 85, 7, 193, 59, 33, 124, 65, 160, 251, 115, 81, 173, 136, 35, 66, 219, 23, 81, 203, 34, 233, 99, 194, 24, 93, 124, 144, 73, 177, 137, 80, 36, 102, 55,
    92, 178, 24, 103, 53, 124, 31, 213, 170, 237, 195, 120, 251, 51, 217, 36, 233, 155, 203, 13, 190, 45, 229, 179, 61, 30, 134, 97, 21, 63, 173, 241, 96, 137, 231, 172, 23, 103, 9, 146, 221, 27, 99, 255, 117, 146, 195, 48, 250, 139, 6, 55, 118, 246, 45, 186, 31, 248, 44, 206, 228, 127, 185, 219,
    246, 115, 200, 217, 84, 193, 154, 67, 111, 45, 142, 71, 16, 103, 145, 174, 112, 26, 78, 122, 239, 167, 72, 127, 205, 156, 217, 176, 246, 149, 205, 50, 157, 13, 208, 89, 196, 234, 176, 40, 200, 69, 158, 187, 53, 2, 168, 127, 90, 161, 221, 177, 206, 137, 65, 222, 152, 88, 118, 18, 61, 167, 9, 33,
    152, 48, 7, 145, 38, 223, 2, 254, 134, 21, 185, 232, 159, 207, 82, 7, 195, 250, 55, 159, 33, 95, 12, 244, 41, 109, 9, 71, 42, 107, 29, 124, 223, 70, 114, 37, 142, 57, 126, 93, 245, 119, 11, 209, 84, 239, 105, 229, 19, 64, 109, 35, 83, 12, 169, 110, 3, 232, 174, 198, 106, 239, 85, 209,
    65, 171, 235, 71, 118, 167, 99, 180, 80, 208, 96, 54, 125, 31, 244, 62, 130, 89, 179, 223, 109, 215, 144, 193, 81, 182, 237, 129, 167, 220, 80, 186, 19, 178, 254, 161, 78, 205, 15, 186, 55, 144, 226, 42, 132, 182, 71, 38, 188, 212, 132, 248, 155, 232, 201, 78, 213, 53, 138, 71, 156, 43, 141, 108,
    199, 125, 89, 189, 244, 22, 61, 232, 40, 147, 223, 4, 169, 191, 111, 157, 210, 38, 140, 2, 68, 175, 52, 119, 18, 149, 55, 93, 198, 6, 146, 239, 102, 138, 54, 0, 228, 107, 240, 159, 26, 88, 174, 109, 156, 15, 214, 141, 97, 167, 50, 16, 99, 57, 123, 24, 161, 103, 31, 244, 16, 216, 181, 12,
    37, 222, 18, 157, 46, 140, 197, 123, 12, 174, 115, 75, 239, 91, 46, 228, 16, 102, 240, 198, 128, 23, 249, 202, 99, 228, 189, 26, 252, 119, 64, 43, 204, 85, 219, 124, 174, 33, 71, 132, 202, 236, 68, 30, 242, 59, 115, 253, 5, 79, 227, 199, 175, 144, 38, 191, 254, 129, 183, 203, 96, 119, 76, 252,
    161, 100, 58, 215, 111, 85, 218, 162, 105, 248, 59, 203, 151, 20, 139, 73, 184, 162, 58, 83, 231, 156, 78, 35, 166, 67, 135, 45, 159, 86, 225, 156, 30, 169, 22, 198, 93, 150, 212, 46, 113, 3, 184, 211, 94, 199, 172, 43, 196, 153, 121, 32, 76, 215, 235, 92, 61, 11, 85, 49, 143, 229, 56, 134,
    81, 240, 139, 182, 5, 250, 27, 70, 44, 194, 23, 127, 41, 219, 197, 120, 255, 31, 115, 189, 43, 101, 209, 122, 221, 1, 241, 111, 215, 22, 182, 128, 243, 68, 113, 247, 62, 8, 183, 253, 93, 162, 128, 47, 142, 19, 73, 133, 235, 61, 101, 243, 134, 1, 112, 179, 155, 207, 226, 162, 5, 175, 27, 189,
    11, 198, 31, 121, 78, 154, 186, 132, 226, 92, 160, 243, 99, 166, 59, 3, 92, 147, 220, 8, 137, 179, 14, 60, 142, 93, 170, 77, 190, 56, 106, 4, 95, 191, 146, 44, 133, 225, 81, 125, 21, 232, 74, 223, 111, 246, 160, 90, 24, 176, 13, 189, 50, 163, 70, 20, 133, 43, 116, 73, 249, 89, 212, 115,
    48, 168, 64, 205, 236, 54, 100, 204, 0, 141, 66, 187, 11, 79, 238, 176, 211, 53, 171, 245, 67, 217, 154, 253, 184, 42, 207, 15, 131, 247, 149, 202, 50, 233, 12, 178, 100, 156, 39, 170, 62, 204, 31, 153, 10, 188, 35, 204, 127, 223, 147, 210, 90, 251, 186, 223, 89, 241, 26, 189, 129, 35, 151, 231,
    136, 255, 106, 148, 14, 175, 35, 117, 247, 178, 47, 113, 230, 133, 106, 37, 136, 77, 20, 96, 125, 32, 87, 109, 24, 230, 116, 156, 69, 31, 227, 74, 130, 160, 83, 222, 203, 16, 238, 197, 141, 108, 178, 88, 212, 58, 102, 232, 49, 108, 75, 39, 122, 143, 28, 56, 199, 148, 102, 214, 54, 172, 103, 69,
    207, 81, 22, 223, 92, 138, 232, 75, 24, 88, 212, 30, 202, 159, 17, 193, 247, 110, 203, 157, 190, 237, 55, 197, 135, 78, 52, 223, 197, 100, 168, 17, 215, 40, 115, 28, 73, 121, 56, 99, 5, 249, 49, 235, 122, 147, 177, 79, 164, 16, 246, 171, 8, 229, 79, 114, 171, 4, 66, 161, 15, 244, 197, 4,
    180, 117, 165, 44, 189, 63, 211, 154, 170, 129, 238, 145, 73, 49, 226, 69, 152, 25, 229, 50, 3, 115, 170, 13, 239, 163, 181, 4, 140, 45, 120, 183, 94, 239, 193, 170, 252, 150, 187, 222, 77, 164, 131, 25, 73, 1, 253, 28, 140, 216, 188, 53, 103, 202, 153, 218, 41, 245, 135, 229, 119, 84, 144, 40,
    243, 59, 212, 131, 248, 6, 106, 47, 200, 61, 7, 97, 174, 121, 183, 95, 42, 127, 179, 85, 145, 226, 73, 213, 94, 34, 108, 243, 88, 211, 255, 55, 142, 1, 64, 134, 48, 91, 26, 126, 42, 206, 97, 196, 171, 220, 111, 191, 63, 116, 87, 136, 240, 66, 18, 130, 95, 189, 81, 33, 185, 60, 221, 97,
    26, 149, 12, 104, 74, 181, 126, 20, 253, 116, 192, 220, 27, 249, 2, 215, 168, 242, 62, 208, 104, 40, 158, 126, 60, 148, 195, 68, 20, 155, 27, 81, 205, 166, 104, 210, 9, 219, 172, 245, 152, 14, 227, 37, 139, 52, 88, 210, 38, 237, 6, 161, 32, 173, 193, 54, 223, 13, 168, 109, 209, 19, 128, 162,
    196, 92, 239, 169, 35, 234, 147, 213, 94, 33, 150, 78, 134, 60, 105, 139, 78, 14, 118, 24, 249, 192, 17, 203, 252, 10, 222, 130, 177, 115, 193, 233, 123, 41, 246, 77, 158, 117, 67, 102, 54, 183, 85, 115, 243, 159, 22, 128, 150, 180, 76, 201, 121, 89, 232, 108, 158, 64, 251, 142, 50, 171, 235, 72,
    44, 216, 63, 136, 203, 85, 55, 166, 71, 178, 229, 46, 163, 206, 186, 38, 234, 200, 149, 174, 68, 136, 96, 48, 114, 167, 92, 53, 214, 43, 97, 67, 18, 181, 147, 28, 193, 231, 16, 204, 143, 238, 62, 175, 16, 75, 184, 247, 98, 19, 222, 50, 255, 147, 0, 39, 135, 203, 24, 77, 225, 101, 3, 117,
    140, 174, 29, 112, 1, 225, 118, 17, 239, 128, 10, 107, 236, 88, 13, 153, 111, 50, 91, 218, 34, 162, 232, 179, 72, 35, 238, 147, 6, 245, 164, 143, 225, 91, 217, 129, 47, 87, 176, 38, 124, 2, 216, 133, 204, 108, 224, 61, 42, 167, 138, 107, 23, 72, 216, 178, 238, 97, 123, 187, 38, 150, 190, 253,
    21, 105, 233, 195, 154, 177, 42, 190, 99, 52, 208, 181, 24, 126, 255, 74, 223, 188, 7, 126, 241, 82, 0, 131, 218, 191, 121, 81, 182, 110, 25, 190, 53, 5, 110, 66, 243, 146, 111, 251, 77, 162, 100, 32, 52, 165, 11, 124, 195, 235, 82, 209, 187, 162, 119, 83, 52, 8, 165, 242, 89, 217, 58, 80,
    209, 159, 69, 46, 96, 74, 251, 131, 219, 159, 83, 146, 64, 197, 44, 166, 26, 134, 63, 198, 107, 55, 205, 98, 27, 152, 15, 211, 63, 229, 84, 120, 250, 169, 205, 157, 11, 191, 26, 211, 46, 189, 233, 151, 254, 83, 213, 148, 71, 4, 116, 36, 60, 234, 18, 196, 150, 215, 65, 29, 138, 12, 122, 180,
    91, 8, 248, 143, 207, 14, 150, 30, 69, 4, 244, 34, 225, 109, 142, 212, 100, 173, 229, 154, 19, 185, 145, 231, 57, 244, 103, 45, 158, 133, 39, 202, 65, 137, 36, 83, 222, 100, 62, 169, 140, 90, 25, 66, 116, 179, 40, 100, 247, 157, 220, 177, 95, 138, 45, 107, 251, 128, 181, 110, 201, 167, 245, 38,
    223, 130, 184, 32, 122, 231, 107, 200, 175, 115, 193, 135, 170, 87, 1, 57, 246, 77, 38, 88, 252, 114, 33, 166, 86, 176, 130, 195, 254, 2, 220, 154, 21, 98, 239, 175, 52, 133, 230, 114, 12, 215, 129, 194, 5, 230, 134, 20, 188, 56, 131, 15, 248, 159, 211, 75, 14, 40, 87, 236, 47, 70, 103, 151,
    54, 76, 105, 219, 63, 163, 48, 84, 227, 40, 94, 58, 22, 238, 202, 152, 121, 13, 204, 132, 49, 214, 75, 125, 10, 225, 69, 29, 88, 175, 104, 73, 182, 214, 8, 112, 201, 17, 183, 79, 249, 54, 168, 221, 96, 48, 164, 208, 85, 34, 105, 194, 65, 27, 121, 187, 224, 162, 208, 4, 146, 214, 15, 194,
    23, 244, 170, 3, 91, 187, 247, 13, 124, 149, 252, 208, 122, 184, 73, 34, 180, 233, 104, 186, 158, 4, 180, 247, 197, 41, 150, 218, 118, 56, 141, 235, 41, 123, 160, 72, 149, 244, 40, 158, 196, 105, 33, 76, 150, 245, 69, 108, 224, 172, 237, 145, 88, 228, 173, 54, 97, 139, 64, 113, 172, 84, 237, 135,
    108, 154, 43, 198, 134, 28, 142, 214, 66, 169, 9, 78, 160, 47, 109, 217, 86, 140, 22, 65, 239, 98, 148, 51, 112, 91, 171, 20, 189, 229, 10, 197, 85, 249, 48, 209, 28, 90, 123, 65, 2, 145, 236, 120, 21, 191, 126, 11, 137, 61, 1, 212, 43, 109, 7, 149, 236, 19, 195, 249, 28, 121, 60, 181,
    205, 84, 228, 113, 242, 69, 103, 179, 33, 202, 107, 233, 19, 142, 242, 6, 168, 47, 209, 123, 33, 219, 72, 19, 211, 141, 236, 72, 132, 43, 164, 114, 26, 136, 173, 102, 226, 141, 180, 240, 206, 86, 176, 210, 64, 168, 36, 198, 252, 154, 80, 125, 168, 201, 254, 81, 39, 126, 89, 51, 185, 221, 157, 39,
    12, 144, 57, 23, 157, 210, 46, 232, 88, 135, 53, 181, 212, 90, 190, 127, 68, 254, 149, 91, 194, 170, 135, 241, 185, 59, 3, 106, 201, 93, 242, 68, 181, 223, 0, 62, 189, 15, 50, 110, 30, 135, 47, 8, 242, 99, 220, 54, 92, 30, 185, 243, 18, 70, 132, 183, 219, 169, 210, 151, 102, 7, 76, 255,
    127, 219, 183, 78, 193, 16, 120, 155, 6, 216, 151, 28, 119, 61, 37, 225, 105, 184, 10, 236, 56, 14, 109, 85, 31, 122, 177, 250, 156, 23, 144, 207, 49, 90, 152, 114, 251, 79, 212, 153, 229, 70, 199, 112, 153, 77, 143, 121, 172, 209, 114, 48, 99, 157, 28, 58, 111, 2, 72, 35, 242, 132, 193, 95,
    172, 29, 104, 233, 130, 90, 173, 254, 59, 101, 240, 79, 171, 248, 148, 18, 163, 41, 79, 114, 155, 228, 44, 200, 159, 222, 87, 39, 58, 225, 83, 12, 123, 192, 234, 40, 136, 169, 96, 19, 177, 102, 163, 224, 32, 187, 22, 233, 6, 66, 225, 146, 188, 231, 205, 94, 245, 139, 228, 119, 174, 25, 217, 46,
    240, 64, 165, 1, 52, 223, 32, 75, 183, 129, 42, 196, 0, 100, 201, 84, 216, 138, 192, 218, 69, 182, 139, 249, 74, 15, 147, 204, 126, 173, 112, 254, 166, 30, 74, 208, 11, 56, 237, 131, 41, 255, 11, 62, 129, 246, 50, 201, 109, 163, 28, 82, 10, 117, 43, 166, 20, 188, 48, 201, 85, 63, 149, 113,
    83, 210, 136, 249, 151, 202, 108, 143, 204, 17, 220, 159, 131, 228, 46, 123, 63, 245, 29, 128, 5, 97, 25, 117, 53, 180, 232, 102, 6, 190, 37, 63, 220, 142, 105, 160, 184, 116, 202, 69, 188, 85, 147, 214, 91, 166, 71, 147, 86, 250, 125, 201, 241, 68, 138, 214, 78, 155, 101, 12, 162, 236, 188, 9,
    198, 119, 40, 95, 71, 178, 11, 50, 245, 117, 94, 54, 74, 28, 168, 186, 8, 93, 173, 53, 243, 199, 160, 214, 95, 134, 34, 66, 216, 80, 135, 200, 94, 4, 246, 60, 227, 33, 150, 3, 218, 124, 48, 182, 17, 119, 222, 10, 185, 37, 57, 167, 96, 178, 27, 236, 123, 59, 251, 212, 111, 37, 138, 56,
    157, 16, 180, 214, 22, 124, 231, 165, 81, 30, 177, 242, 193, 144, 253, 105, 221, 154, 207, 111, 141, 80, 38, 237, 0, 195, 250, 143, 164, 241, 23, 156, 50, 186, 130, 21, 98, 76, 248, 108, 165, 23, 241, 107, 205, 42, 176, 101, 235, 131, 213, 0, 142, 49, 194, 103, 5, 173, 32, 130, 72, 220, 95, 251,
    106, 227, 57, 141, 244, 101, 64, 192, 134, 224, 148, 7, 116, 86, 17, 58, 135, 36, 71, 21, 226, 185, 62, 126, 167, 75, 112, 17, 48, 97, 208, 118, 231, 80, 213, 155, 179, 137, 191, 54, 90, 225, 65, 153, 79, 252, 142, 30, 67, 160, 82, 230, 114, 255, 74, 153, 226, 206, 90, 193, 153, 2, 172, 29,
    73, 190, 90, 170, 31, 199, 148, 3, 42, 107, 65, 214, 45, 199, 164, 234, 82, 191, 248, 168, 101, 9, 154, 93, 207, 51, 184, 224, 129, 176, 70, 11, 173, 29, 114, 45, 223, 11, 39, 212, 128, 177, 34, 193, 2, 125, 55, 191, 208, 108, 25, 182, 36, 205, 17, 128, 40, 67, 145, 18, 240, 62, 202, 127,
    45, 247, 5, 130, 78, 47, 222, 90, 253, 201, 163, 94, 231, 137, 30, 210, 121, 2, 144, 51, 128, 200, 255, 30, 227, 13, 154, 87, 199, 36, 251, 148, 98, 242, 68, 197, 87, 122, 233, 154, 18, 75, 137, 230, 94, 170, 234, 84, 13, 247, 136, 61, 147, 84, 167, 186, 99, 247, 119, 48, 181, 114, 230, 147,
    217, 157, 113, 208, 239, 161, 119, 173, 61, 26, 126, 16, 180, 75, 109, 53, 179, 98, 228, 79, 218, 39, 72, 118, 141, 104, 246, 65, 21, 108, 215, 53, 192, 127, 161, 17, 254, 170, 67, 99, 200, 248, 108, 54, 213, 25, 112, 145, 168, 47, 189, 227, 100, 215, 54, 235, 7, 198, 164, 218, 77, 34, 89, 21,
    102, 65, 33, 184, 23, 102, 14, 210, 140, 186, 240, 58, 149, 250, 12, 160, 237, 37, 196, 25, 176, 95, 160, 192, 60, 171, 38, 132, 234, 164, 137, 89, 5, 39, 218, 140, 49, 110, 1, 183, 43, 146, 9, 182, 151, 43, 201, 64, 221, 91, 119, 5, 159, 24, 117, 140, 82, 60, 27, 103, 133, 253, 160, 196,
    131, 175, 226, 74, 137, 57, 234, 75, 37, 108, 84, 203, 35, 123, 215, 88, 136, 70, 155, 114, 138, 243, 22, 231, 3, 216, 197, 92, 185, 14, 73, 202, 236, 176, 103, 76, 192, 214, 136, 240, 86, 211, 66, 233, 128, 81, 249, 6, 133, 34, 241, 77, 197, 249, 39, 219, 182, 153, 242, 204, 4, 177, 59, 12,
    237, 48, 95, 153, 249, 198, 165, 122, 228, 155, 2, 224, 101, 190, 60, 173, 24, 207, 252, 6, 62, 205, 50, 129, 101, 76, 146, 28, 117, 224, 44, 150, 113, 58, 229, 20, 156, 32, 61, 161, 23, 122, 169, 98, 15, 190, 158, 99, 176, 206, 150, 57, 129, 175, 69, 106, 14, 125, 89, 47, 145, 225, 117, 207,
    145, 25, 193, 0, 112, 36, 91, 10, 190, 52, 175, 138, 72, 157, 6, 241, 117, 46, 85, 185, 107, 153, 87, 186, 163, 252, 53, 237, 64, 172, 98, 252, 28, 166, 133, 93, 245, 119, 222, 104, 192, 48, 252, 34, 220, 115, 49, 235, 67, 18, 104, 222, 13, 93, 146, 201, 228, 35, 194, 171, 68, 96, 36, 76,
];

/// A borrowed `ID3D12Resource *`: the game's resources are not ours to AddRef or Release (the
/// original's raw pointers; the upscaler's own textures are owned by their `Tex`).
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

    /// The resource pointer of one of the upscaler's own textures (borrowed, not AddRef'd).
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

    /// The interface for a call, wrapped in `ManuallyDrop`: the reference is neither counted nor released.
    fn md(self) -> ManuallyDrop<ID3D12Resource> {
        ManuallyDrop::new(unsafe { ID3D12Resource::from_raw(self.0) })
    }

    /// The interface as a parameter (`None`: null), wrapped in `ManuallyDrop`.
    fn param(self) -> ManuallyDrop<Option<ID3D12Resource>> {
        ManuallyDrop::new(if self.0.is_null() { None } else { Some(unsafe { ID3D12Resource::from_raw(self.0) }) })
    }
}

/// One of the upscaler's own textures (the original's `Tex`).
#[derive(Default)]
struct Tex {
    res: Option<ID3D12Resource>,
    state: D3D12_RESOURCE_STATES,
    fmt: DXGI_FORMAT,
    w: u32,
    h: u32,
}

/// A retired texture: released when the frames in flight that use it are surely done (owned for its drop).
struct Retired {
    /// (never read: owned so that dropping it releases the resource)
    #[allow(dead_code)]
    res: ID3D12Resource,
    frame: u64,
}

/// One of the game's resources the upscaler barrier'd, with the states it came in and goes to.
#[derive(Clone, Copy, Default)]
struct Use {
    r: Res,
    from: D3D12_RESOURCE_STATES,
    to: D3D12_RESOURCE_STATES,
}

/// Where Relight's accumulated occlusion and bounce live at the end of its chain (the original's
/// `aoOut` pointer): `r0` and `r1` ping-ponged by the a-trous and CACAO passes, or the history (the
/// temporal smoothing's result).
#[derive(Clone, Copy, PartialEq)]
enum AoOut {
    R0,
    R1,
    Hist,
}

/// A resource's description (the original's `r->GetDesc()`); a null resource: zeroed.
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

/// Transitions one of the upscaler's textures (no barrier when it is already in `to`).
fn transition(cl: &ID3D12GraphicsCommandList, t: &mut Tex, to: D3D12_RESOURCE_STATES) {
    if t.state == to || t.res.is_none() {
        return;
    }
    let b = transition_barrier(Res::of(t), t.state, to);
    unsafe { cl.ResourceBarrier(&[b]) };
    t.state = to;
}

/// Transitions one of two textures, by a flag (the original's `cond ? a : b`).
fn transition2(cl: &ID3D12GraphicsCommandList, sel: bool, a: &mut Tex, b: &mut Tex, to: D3D12_RESOURCE_STATES) {
    if sel {
        transition(cl, a, to);
    } else {
        transition(cl, b, to);
    }
}

/// Transitions one of three textures, by two flags (the original's `c ? a : b ? b : c`).
fn transition3(
    cl: &ID3D12GraphicsCommandList,
    sel_a: bool,
    sel_b: bool,
    a: &mut Tex,
    b: &mut Tex,
    c: &mut Tex,
    to: D3D12_RESOURCE_STATES,
) {
    if sel_a {
        transition(cl, a, to);
    } else if sel_b {
        transition(cl, b, to);
    } else {
        transition(cl, c, to);
    }
}

/// One texture of the upscaler's own (the original's `makeTex`).
fn make_tex(dev: &ID3D12Device, t: &mut Tex, w: u32, h: u32, f: DXGI_FORMAT) -> bool {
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
    rd.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    t.state = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    let mut out: Option<ID3D12Resource> = None;
    let hr = unsafe { dev.CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &rd, t.state, None, &mut out) };
    if let Err(e) = hr {
        vesta_log(&format!("CreateCommittedResource {}x{} 0x{:08x}\n", w, h, e.code().0 as u32));
        return false;
    }
    let res = out.unwrap();
    let _ = unsafe { res.SetName(&windows::core::HSTRING::from("VestaSR")) };
    t.res = Some(res);
    t.fmt = f;
    t.w = w;
    t.h = h;
    true
}

/// Retires a texture: released at once (`now`), or kRetire frames later - the frames in flight that
/// use it are surely done then (the original's `retire`).
fn retire(t: &mut Tex, now: bool, frames: u64, retired: &mut Vec<Retired>) {
    if let Some(r) = t.res.take() {
        if now {
            drop(r);
        } else {
            retired.push(Retired { res: r, frame: frames });
        }
    }
    *t = Tex::default();
}

/// Writes a descriptor table of kSrvs SRVs and kUavs UAVs into the ring, and returns its GPU handle
/// (the original's `table`).
fn table(
    dev: &ID3D12Device,
    heap: &ID3D12DescriptorHeap,
    desc_inc: u32,
    heap_size: u32,
    heap_next: &mut u32,
    srv: &[Res; K_SRVS],
    srv_fmt: &[DXGI_FORMAT; K_SRVS],
    uav: &[Res; K_UAVS],
    uav_fmt: &[DXGI_FORMAT; K_UAVS],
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
    for i in 0..K_TABLE {
        let h = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + i as usize * desc_inc as usize };
        unsafe {
            if (i as usize) < K_SRVS {
                let i = i as usize;
                let empty = srv[i].is_null();
                let sd = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: if empty { DXGI_FORMAT_R8G8B8A8_UNORM } else { view_format(srv_fmt[i], false) },
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, PlaneSlice: 0, ResourceMinLODClamp: 0.0 },
                    },
                };
                let m = srv[i].param();
                let r: Option<&ID3D12Resource> = if empty { None } else { Some(m.as_ref().unwrap()) };
                dev.CreateShaderResourceView(r, Some(&sd), h);
            } else {
                let j = i as usize - K_SRVS;
                let empty = uav[j].is_null();
                let ud = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                    Format: if empty { DXGI_FORMAT_R8G8B8A8_UNORM } else { view_format(uav_fmt[j], true) },
                    ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                        Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 },
                    },
                };
                let m = uav[j].param();
                let r: Option<&ID3D12Resource> = if empty { None } else { Some(m.as_ref().unwrap()) };
                dev.CreateUnorderedAccessView(r, None::<&ID3D12Resource>, Some(&ud), h);
            }
        }
    }
    gpu
}

/// The upscale's constants' frame side as the shared fill takes them (`VestaFrameVk` is the same
/// description, whichever backend's frame).
fn vk_frame(fr: &VestaFrame) -> VestaFrameVk {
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
    v.fovY = fr.fovY;
    v.zNear = fr.zNear;
    v.zFar = fr.zFar;
    v.reset = fr.reset;
    v
}

/// The D3D12 upscaler (the original's D3D12 upscaler).
pub struct UpscalerD3D12 {
    dev: Option<ID3D12Device>,
    ci: VestaCreateInfo,
    s: VestaSettings,
    ok: bool,
    root_sig: Option<ID3D12RootSignature>,
    pso_convert: Option<ID3D12PipelineState>,
    pso_motion: Option<ID3D12PipelineState>,
    pso_upscale: Option<ID3D12PipelineState>,
    pso_sharpen: Option<ID3D12PipelineState>,
    // (null: no native 16-bit math)
    pso_upscale16: Option<ID3D12PipelineState>,
    pso_sharpen16: Option<ID3D12PipelineState>,
    // (the anti-shimmer variants)
    pso_upscale_as: Option<ID3D12PipelineState>,
    pso_upscale_as16: Option<ID3D12PipelineState>,
    // (the 1x variants, the motion pass fused in: [fp16][anti-shimmer]; null: the motion pass as at other ratios)
    pso_upscale_fm: [[Option<ID3D12PipelineState>; 2]; 2],
    // (EXPERIMENTAL: Vesta Relight)
    pso_ao_prep: Option<ID3D12PipelineState>,
    pso_ao_temporal: Option<ID3D12PipelineState>,
    pso_ao_comp: Option<ID3D12PipelineState>,
    pso_ao_filter: Option<ID3D12PipelineState>,
    // (the main pass (16 x 16; FP16), the mips in one pass, CACAO's 2 passes in one, the curve's table, the GI's
    // a-trous, the area's luma)
    pso_ao_main16: Option<ID3D12PipelineState>,
    pso_ao_lut: Option<ID3D12PipelineState>,
    pso_ao_cacao: Option<ID3D12PipelineState>,
    pso_ao_mip_all: Option<ID3D12PipelineState>,
    pso_ao_cacao2: Option<ID3D12PipelineState>,
    pso_ao_curve: Option<ID3D12PipelineState>,
    pso_ao_atrous: Option<ID3D12PipelineState>,
    pso_ao_local: Option<ID3D12PipelineState>,
    pso_ao_recon: Option<ID3D12PipelineState>,
    pso_ao_main16h: Option<ID3D12PipelineState>,
    last_fp16: bool,
    // (logged: a float colour without the HDR flag)
    hdr_from_format: bool,
    // the game's output last checked (outputWritable): its format, whether it allows unordered access, and the verdict
    out_fmt: DXGI_FORMAT,
    out_uav: bool,
    out_ok: bool,
    // (the device's vendor is AMD: fp16 = -1 picks the FP16 shaders)
    amd: bool,
    heap: Option<ID3D12DescriptorHeap>,
    heap_size: u32,
    heap_next: u32,
    desc_inc: u32,
    mda: [Tex; 2],
    hist: [Tex; 2],
    aux: [Tex; 2],
    stab: [Tex; 2],
    change1: Tex,
    // (mom: the temporal clip box's luma moments)
    mom: [Tex; 2],
    // (the auto exposure, 1 x 1: the game asked for it and gave none)
    expo: [Tex; 2],
    // (EXPERIMENTAL, Vesta Relight: normal and depth, occlusion and bounce, the filter's x, the colour)
    ao_nd: Tex,
    ao_res: Tex,
    ao_f: Tex,
    ao_col: Tex,
    // (... their temporal smoothing's history and its depth, ping-ponged (ao_cur this frame's); ao_ok: valid,
    // ao_last: the frame it was written)
    ao_h: [Tex; 2],
    ao_hd: [Tex; 2],
    // (... the depth mips 1 - 4: mips on)
    ao_mip: [Tex; 4],
    // (... the occluder lookup table - ao_lut_made: built -, the half-size main pass' target)
    ao_lut: Tex,
    ao_half: Tex,
    // (... half resolution, FastGI's: the filter's scratch, the normal and depth, the temporal smoothing's history and
    // its depth, all at half size; ao_last_mode: the last frame's mode - the history is either size's)
    ao_half_f: Tex,
    ao_nd_half: Tex,
    ao_hh: [Tex; 2],
    ao_hdh: [Tex; 2],
    // (the blue noise mask and its upload buffer - ao_blue_made: copied)
    ao_blue: Tex,
    ao_blue_up: Tex,
    // (the area's luma - the local exposure: level 3's size)
    ao_local: Tex,
    ao_blue_made: bool,
    // (ao_curve_lut: the curve's table, 4096 x 1 - curve_key: the curve it was built for)
    ao_curve_lut: Tex,
    curve_key: [f32; 26],
    // (ao_pack_nd: the normal and depth packed, render and half size)
    ao_nd_p: Tex,
    ao_nd_half_p: Tex,
    // (the last frame's resolution mode - the history is one mode's)
    ao_last_mode: i32,
    // (checkerboard: the main pass' half-width target)
    ao_ck: Tex,
    ao_lut_made: bool,
    ao_cur: i32,
    ao_ok: bool,
    ao_last: u64,
    split: bool,
    cur: i32,
    tex_valid: bool,
    frames: u64,
    prev_jit: [f32; 2],
    // the passes' GPU time (the menu's graph): five timestamps a frame (the start, after the convert, the motion and
    // the upscale passes, the end) into a ring, read back kTimeRing frames later; log_passes=1: each pass's mean
    // logged (stamps: 0 the start, 1 - 4 after convert, motion, upscale, sharpen; 5 - 13 after Relight's prepass,
    // mips, main pass, half normal and depth, filter, temporal smoothing, CACAO, upsample, composition - all written
    // every frame)
    pass_ms: [f64; 4],
    ao_ms: [f64; 10],
    pass_n: u32,
    time_q: Option<ID3D12QueryHeap>,
    time_rb: Option<ID3D12Resource>,
    time_map: *const u64,
    // (ms per timestamp tick; 0: no timing)
    tick_ms: f64,
    retired: Vec<Retired>,
}

impl UpscalerD3D12 {
    /// Builds the upscaler for a D3D12 device (the original's D3D12 upscaler constructor). `device` is the
    /// game's `ID3D12Device *`: the upscaler takes a reference of its own.
    pub fn new(device: *mut c_void, ci: VestaCreateInfo, s: &VestaSettings) -> Self {
        // (the original's dev_->AddRef(): the device is the upscaler's, from the game's pointer)
        let dev = if device.is_null() {
            None
        } else {
            Some((*ManuallyDrop::new(unsafe { ID3D12Device::from_raw(device) })).clone())
        };
        let mut u = Self {
            dev,
            ci,
            s: s.clone(),
            ok: false,
            root_sig: None,
            pso_convert: None,
            pso_motion: None,
            pso_upscale: None,
            pso_sharpen: None,
            pso_upscale16: None,
            pso_sharpen16: None,
            pso_upscale_as: None,
            pso_upscale_as16: None,
            pso_upscale_fm: [[None, None], [None, None]],
            pso_ao_prep: None,
            pso_ao_temporal: None,
            pso_ao_comp: None,
            pso_ao_filter: None,
            pso_ao_main16: None,
            pso_ao_lut: None,
            pso_ao_cacao: None,
            pso_ao_mip_all: None,
            pso_ao_cacao2: None,
            pso_ao_curve: None,
            pso_ao_atrous: None,
            pso_ao_local: None,
            pso_ao_recon: None,
            pso_ao_main16h: None,
            last_fp16: false,
            hdr_from_format: false,
            out_fmt: DXGI_FORMAT_UNKNOWN,
            out_uav: false,
            out_ok: false,
            amd: false,
            heap: None,
            heap_size: 0,
            heap_next: 0,
            desc_inc: 0,
            mda: [Tex::default(), Tex::default()],
            hist: [Tex::default(), Tex::default()],
            aux: [Tex::default(), Tex::default()],
            stab: [Tex::default(), Tex::default()],
            change1: Tex::default(),
            mom: [Tex::default(), Tex::default()],
            expo: [Tex::default(), Tex::default()],
            ao_nd: Tex::default(),
            ao_res: Tex::default(),
            ao_f: Tex::default(),
            ao_col: Tex::default(),
            ao_h: [Tex::default(), Tex::default()],
            ao_hd: [Tex::default(), Tex::default()],
            ao_mip: [Tex::default(), Tex::default(), Tex::default(), Tex::default()],
            ao_lut: Tex::default(),
            ao_half: Tex::default(),
            ao_half_f: Tex::default(),
            ao_nd_half: Tex::default(),
            ao_hh: [Tex::default(), Tex::default()],
            ao_hdh: [Tex::default(), Tex::default()],
            ao_blue: Tex::default(),
            ao_blue_up: Tex::default(),
            ao_local: Tex::default(),
            ao_blue_made: false,
            ao_curve_lut: Tex::default(),
            curve_key: [0.0; 26],
            ao_nd_p: Tex::default(),
            ao_nd_half_p: Tex::default(),
            ao_last_mode: -1,
            ao_ck: Tex::default(),
            ao_lut_made: false,
            ao_cur: 0,
            ao_ok: false,
            ao_last: !0u64,
            split: false,
            cur: 0,
            tex_valid: false,
            frames: 0,
            prev_jit: [0.0, 0.0],
            pass_ms: [0.0; 4],
            ao_ms: [0.0; 10],
            pass_n: 0,
            time_q: None,
            time_rb: None,
            time_map: core::ptr::null(),
            tick_ms: 0.0,
            retired: Vec::new(),
        };
        u.ok = u.create_pipelines();
        if !u.ok {
            return u;
        }
        // (the timestamps: their frequency from a direct queue of the game's device - the game's own queue is not
        // ours to see)
        let dev = match u.dev.clone() {
            Some(d) => d,
            None => return u,
        };
        let mut hz: u64 = 0;
        let mut qd = D3D12_COMMAND_QUEUE_DESC::default();
        qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        if let Ok(q) = unsafe { dev.CreateCommandQueue::<ID3D12CommandQueue>(&qd) } {
            if let Ok(f) = unsafe { q.GetTimestampFrequency() } {
                hz = f;
            }
        }
        let hd = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: K_STAMPS * K_TIME_RING, NodeMask: 0 };
        let hp = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
        let mut bd = D3D12_RESOURCE_DESC::default();
        bd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        bd.Width = (8 * K_STAMPS * K_TIME_RING) as u64;
        bd.Height = 1;
        bd.DepthOrArraySize = 1;
        bd.MipLevels = 1;
        bd.SampleDesc.Count = 1;
        bd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        let none = D3D12_RANGE { Begin: 0, End: 0 };
        if hz != 0 {
            let mut qh: Option<ID3D12QueryHeap> = None;
            if unsafe { dev.CreateQueryHeap(&hd, &mut qh) }.is_ok() {
                let mut rb: Option<ID3D12Resource> = None;
                if unsafe { dev.CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &bd, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut rb) }.is_ok() {
                    let mut mp: *mut c_void = core::ptr::null_mut();
                    let mapped = match rb.as_ref() {
                        Some(r) => unsafe { r.Map(0, Some(&none), Some(&mut mp)) }.is_ok(),
                        None => false,
                    };
                    if mapped {
                        u.time_q = qh;
                        u.time_rb = rb;
                        u.time_map = mp as *const u64;
                        u.tick_ms = 1000.0 / hz as f64;
                    }
                }
            }
        }
        unsafe { crate::overlay::install(device) };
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

    /// The root signature, the shader pipelines (and the FP16, 1x and anti-shimmer variants where the GPU has
    /// them), and the descriptor heap (the original's `createPipelines`).
    fn create_pipelines(&mut self) -> bool {
        let dev = match self.dev.clone() {
            Some(d) => d,
            None => return false,
        };
        // (the vendor, for fp16 = -1 - logged first: a failure below then says on what GPU)
        unsafe {
            if let Ok(fac) = CreateDXGIFactory1::<IDXGIFactory4>() {
                let mut desc = DXGI_ADAPTER_DESC1::default();
                if let Ok(ad) = fac.EnumAdapterByLuid::<IDXGIAdapter1>(dev.GetAdapterLuid()) {
                    if let Ok(d) = ad.GetDesc1() {
                        desc = d;
                    }
                }
                self.amd = desc.VendorId == 0x1002;
                let name = String::from_utf16_lossy(&desc.Description);
                vesta_log(&format!("GPU: {} (vendor 0x{:04x})\n", name.trim_end_matches('\0'), desc.VendorId));
            }
        }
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
        params[0].Anonymous.Constants = D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: K_CONSTANTS };
        params[0].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
        params[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        params[1].Anonymous.DescriptorTable = D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 2, pDescriptorRanges: ranges.as_ptr() };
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
        unsafe {
            if D3D12SerializeRootSignature(&rd, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, Some(&mut err as *mut _)).is_err() {
                let msg = match &err {
                    Some(e) => {
                        let p = e.GetBufferPointer() as *const u8;
                        let n = e.GetBufferSize();
                        String::from_utf8_lossy(core::slice::from_raw_parts(p, n)).trim_end_matches('\0').to_string()
                    }
                    None => "?".to_string(),
                };
                vesta_log(&format!("root signature: {}\n", msg));
                return false;
            }
        }
        let blob = blob.unwrap();
        let rs = unsafe {
            let sig = core::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize());
            dev.CreateRootSignature::<ID3D12RootSignature>(0, sig)
        };
        match rs {
            Ok(r) => self.root_sig = Some(r),
            Err(e) => {
                vesta_log(&format!(
                    "CreateRootSignature 0x{:08x} ({} root constants, {} SRVs, {} UAVs)\n",
                    e.code().0 as u32, K_CONSTANTS, K_SRVS, K_UAVS
                ));
                return false;
            }
        }
        let rs_raw = self.root_sig.as_ref().unwrap().as_raw();
        // (one compute pipeline state of the shader's DXIL against the root signature)
        let make = |code: &[u8]| -> windows::core::Result<ID3D12PipelineState> {
            let pd = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: ManuallyDrop::new(Some(unsafe { ID3D12RootSignature::from_raw(rs_raw) })),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr() as *const c_void, BytecodeLength: code.len() },
                ..Default::default()
            };
            unsafe { dev.CreateComputePipelineState::<ID3D12PipelineState>(&pd) }
        };
        macro_rules! pso {
            ($field:ident, $code:expr, $name:literal) => {
                match make($code) {
                    Ok(p) => self.$field = Some(p),
                    Err(e) => {
                        vesta_log(&format!("CreateComputePipelineState({}) 0x{:08x}\n", $name, e.code().0 as u32));
                        return false;
                    }
                }
            };
        }
        pso!(pso_convert, sh::CONVERT, "convert");
        pso!(pso_motion, sh::MOTION, "motion");
        pso!(pso_upscale, sh::UPSCALE, "upscale");
        pso!(pso_sharpen, sh::SHARPEN, "sharpen");
        pso!(pso_upscale_as, sh::UPSCALE_AS, "upscale (anti-shimmer)");
        pso!(pso_ao_prep, sh::AOPREP, "ao prepass");
        pso!(pso_ao_temporal, sh::AOTEMPORAL, "ao temporal");
        pso!(pso_ao_filter, sh::AOFILTER, "ao filter");
        pso!(pso_ao_main16, sh::AOMAIN16, "ao (16 x 16)");
        pso!(pso_ao_lut, sh::AOLUT, "ao lookup table");
        pso!(pso_ao_cacao, sh::AOCACAO, "ao CACAO blur");
        pso!(pso_ao_cacao2, sh::AOCACAO2, "ao CACAO blur (2 passes in one)");
        pso!(pso_ao_mip_all, sh::AOMIPALL, "ao mips (one pass)");
        pso!(pso_ao_curve, sh::AOCURVE, "ao curve table");
        pso!(pso_ao_atrous, sh::AOATROUS, "ao GI a-trous");
        pso!(pso_ao_local, sh::AOLOCAL, "ao area luma");
        pso!(pso_ao_recon, sh::AORECON, "ao full-size reconstruction");
        pso!(pso_ao_comp, sh::AOCOMPOSE, "ao compose");
        // the FP16 variants (SM 6.2, native 16-bit types): only where the GPU runs 16-bit math natively - else FP32
        // throughout
        let mut sm = D3D12_FEATURE_DATA_SHADER_MODEL { HighestShaderModel: D3D_SHADER_MODEL_6_2 };
        let mut o4 = D3D12_FEATURE_DATA_D3D12_OPTIONS4::default();
        let native16 = unsafe {
            dev.CheckFeatureSupport(
                D3D12_FEATURE_SHADER_MODEL,
                &mut sm as *mut _ as *mut c_void,
                size_of::<D3D12_FEATURE_DATA_SHADER_MODEL>() as u32,
            )
            .is_ok()
                && sm.HighestShaderModel.0 >= D3D_SHADER_MODEL_6_2.0
                && dev
                    .CheckFeatureSupport(
                        D3D12_FEATURE_D3D12_OPTIONS4,
                        &mut o4 as *mut _ as *mut c_void,
                        size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS4>() as u32,
                    )
                    .is_ok()
                && o4.Native16BitShaderOpsSupported.as_bool()
        };
        if native16 {
            self.pso_upscale16 = make(sh::UPSCALE16).ok();
            self.pso_sharpen16 = make(sh::SHARPEN16).ok();
            self.pso_upscale_as16 = make(sh::UPSCALE16_AS).ok();
            // (Relight's main pass in 16 bits where the GPU has them; none: the 32-bit one)
            self.pso_ao_main16h = make(sh::AOMAIN16H).ok();
            if self.pso_upscale16.is_none() || self.pso_sharpen16.is_none() || self.pso_upscale_as16.is_none() {
                self.pso_upscale16 = None;
                self.pso_upscale_as16 = None;
                self.pso_sharpen16 = None;
            }
        }
        // the 1x variants (the motion pass fused in): optional - where one fails, the motion pass as at other ratios
        self.pso_upscale_fm[0][0] = make(sh::UPSCALE_FM).ok();
        self.pso_upscale_fm[0][1] = make(sh::UPSCALE_AS_FM).ok();
        if self.pso_upscale16.is_some() {
            self.pso_upscale_fm[1][0] = make(sh::UPSCALE16_FM).ok();
            self.pso_upscale_fm[1][1] = make(sh::UPSCALE16_AS_FM).ok();
        }
        vesta_log(&format!(
            "FP16 shaders: {}\n",
            if self.pso_upscale16.is_some() {
                "available"
            } else if native16 {
                "failed, FP32"
            } else {
                "no native 16-bit math on this GPU, FP32"
            }
        ));
        // (the textures the upscaler writes as UAVs: typed stores to them are required at feature level 11_0 - a
        // driver that reports otherwise is logged, for a report from hardware we can't test on)
        for f in [
            DXGI_FORMAT_R16G16B16A16_FLOAT,
            DXGI_FORMAT_R10G10B10A2_UNORM,
            DXGI_FORMAT_R8G8B8A8_UNORM,
            DXGI_FORMAT_R8G8_UNORM,
            DXGI_FORMAT_R8_UNORM,
            DXGI_FORMAT_R16_FLOAT,
            DXGI_FORMAT_R32_FLOAT,
        ] {
            let mut fs = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: f, ..Default::default() };
            let supported = unsafe {
                dev.CheckFeatureSupport(
                    D3D12_FEATURE_FORMAT_SUPPORT,
                    &mut fs as *mut _ as *mut c_void,
                    size_of::<D3D12_FEATURE_DATA_FORMAT_SUPPORT>() as u32,
                )
            }
            .is_ok()
                && fs.Support2.contains(D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE);
            if !supported {
                vesta_log(&format!("format dxgi {}: typed UAV stores not reported supported\n", f.0));
            }
        }
        self.heap_size = K_TABLE * K_TABLES_PER_FRAME * K_FRAMES_IN_RING;
        let hd = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: self.heap_size,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        };
        match unsafe { dev.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&hd) } {
            Ok(h) => self.heap = Some(h),
            Err(e) => {
                vesta_log(&format!("CreateDescriptorHeap 0x{:08x}\n", e.code().0 as u32));
                return false;
            }
        }
        self.desc_inc = unsafe { dev.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) };
        true
    }

    /// The upscaler's own textures for this size and history format (made anew when they change)
    /// (the original's `ensureTextures`). `made`: a new set - the history starts again.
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
        // (a new size: the game waits for the GPU before it changes its resolution, as FSR requires; a new history
        // format: the reload key - a frame's hitch)
        self.release_textures(false);
        let dev = match self.dev.clone() {
            Some(d) => d,
            None => return false,
        };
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
            self.release_textures(false);
            return false;
        }
        self.tex_valid = true;
        vesta_log(&format!(
            "textures: render {}x{}, output {}x{}, history {}\n",
            rw,
            rh,
            ow,
            oh,
            if hf == DXGI_FORMAT_R10G10B10A2_UNORM { "RGB10A2" } else { "RGBA16F" }
        ));
        true
    }

    /// Releases the upscaler's own textures: at once when the GPU is idle (`now`), else retired kRetire frames
    /// later - a new format or size from the menu would otherwise free them under the GPU (the original's
    /// `releaseTextures`).
    fn release_textures(&mut self, now: bool) {
        let frames = self.frames;
        let Self {
            mda,
            hist,
            aux,
            stab,
            change1,
            expo,
            mom,
            ao_nd,
            ao_res,
            ao_f,
            ao_col,
            ao_h,
            ao_hd,
            ao_mip,
            ao_lut,
            ao_half,
            ao_half_f,
            ao_nd_half,
            ao_hh,
            ao_hdh,
            ao_nd_p,
            ao_nd_half_p,
            ao_curve_lut,
            ao_blue,
            ao_blue_up,
            ao_local,
            retired,
            ..
        } = self;
        for t in mda
            .iter_mut()
            .chain(hist.iter_mut())
            .chain(aux.iter_mut())
            .chain(stab.iter_mut())
            .chain(core::iter::once(change1))
            .chain(expo.iter_mut())
            .chain(mom.iter_mut())
            .chain(core::iter::once(ao_nd))
            .chain(core::iter::once(ao_res))
            .chain(core::iter::once(ao_f))
            .chain(core::iter::once(ao_col))
            .chain(ao_h.iter_mut())
            .chain(ao_hd.iter_mut())
            .chain(ao_mip.iter_mut())
            .chain(core::iter::once(ao_lut))
            .chain(core::iter::once(ao_half))
            .chain(core::iter::once(ao_half_f))
            .chain(core::iter::once(ao_nd_half))
            .chain(ao_hh.iter_mut())
            .chain(ao_hdh.iter_mut())
            .chain(core::iter::once(ao_nd_p))
            .chain(core::iter::once(ao_nd_half_p))
            .chain(core::iter::once(ao_curve_lut))
            .chain(core::iter::once(ao_blue))
            .chain(core::iter::once(ao_blue_up))
            .chain(core::iter::once(ao_local))
        {
            retire(t, now, frames, retired);
        }
        self.ao_blue_made = false;
        self.tex_valid = false;
        self.ao_lut_made = false;
    }

    /// Releases the retired textures whose frames in flight are surely done (`all`: now) (the original's
    /// `collectRetired`).
    fn collect_retired(&mut self, all: bool) {
        let frames = self.frames;
        let mut i = 0;
        while i < self.retired.len() {
            if all || frames >= self.retired[i].frame + K_RETIRE {
                self.retired.swap_remove(i);
            } else {
                i += 1;
            }
        }
    }

    /// The game's output takes the result as a typed UAV store in its own format: it must allow unordered access,
    /// and the driver must take typed stores in that format. Checked and logged once per format; false: not
    /// written blind - the upscaler steps aside (the original's `outputWritable`).
    fn output_writable(&mut self, od: &D3D12_RESOURCE_DESC) -> bool {
        let uav = (od.Flags & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS) != D3D12_RESOURCE_FLAGS(0);
        if od.Format == self.out_fmt && uav == self.out_uav {
            return self.out_ok;
        }
        self.out_fmt = od.Format;
        self.out_uav = uav;
        let mut fs = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: view_format(od.Format, true), ..Default::default() };
        let store = match self.dev.clone() {
            Some(dev) => unsafe {
                dev.CheckFeatureSupport(
                    D3D12_FEATURE_FORMAT_SUPPORT,
                    &mut fs as *mut _ as *mut c_void,
                    size_of::<D3D12_FEATURE_DATA_FORMAT_SUPPORT>() as u32,
                )
            }
            .is_ok()
                && fs.Support1.contains(D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW)
                && fs.Support2.contains(D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE),
            None => false,
        };
        self.out_ok = uav && store;
        vesta_log(&format!(
            "output: dxgi {}, {}, typed UAV stores {}{}\n",
            od.Format.0,
            if uav { "unordered access allowed" } else { "NOT created for unordered access" },
            if store { "supported" } else { "NOT reported supported" },
            if self.out_ok { "" } else { " - Vesta SR does not write it" }
        ));
        self.out_ok
    }

    /// The texture holding Relight's accumulated occlusion and bounce at the end of its chain (the original's
    /// `aoOut`): `r0`, `r1`, or the history `H[ao_cur]`.
    fn out_res(&self, half: bool, hcur: usize, which: AoOut) -> (Res, DXGI_FORMAT) {
        match which {
            AoOut::R0 => {
                if half {
                    (Res::of(&self.ao_half), self.ao_half.fmt)
                } else {
                    (Res::of(&self.ao_res), self.ao_res.fmt)
                }
            }
            AoOut::R1 => {
                if half {
                    (Res::of(&self.ao_half_f), self.ao_half_f.fmt)
                } else {
                    (Res::of(&self.ao_f), self.ao_f.fmt)
                }
            }
            AoOut::Hist => {
                if half {
                    (Res::of(&self.ao_hh[hcur]), self.ao_hh[hcur].fmt)
                } else {
                    (Res::of(&self.ao_h[hcur]), self.ao_h[hcur].fmt)
                }
            }
        }
    }

    /// Transitions the texture `out_res` names.
    fn transition_out(&mut self, cl: &ID3D12GraphicsCommandList, half: bool, hcur: usize, which: AoOut, to: D3D12_RESOURCE_STATES) {
        match which {
            AoOut::R0 => transition2(cl, half, &mut self.ao_half, &mut self.ao_res, to),
            AoOut::R1 => transition2(cl, half, &mut self.ao_half_f, &mut self.ao_f, to),
            AoOut::Hist => transition2(cl, half, &mut self.ao_hh[hcur], &mut self.ao_h[hcur], to),
        }
    }

    /// Records the passes into the frame's command list. `force_reset`: the history starts again (a switch from
    /// the game's own upscaler) (the original's `dispatch`).
    pub fn dispatch(&mut self, fr: &VestaFrame, force_reset: bool) -> bool {
        if !self.ok
            || fr.cl.is_null()
            || fr.color.resource.is_null()
            || fr.mv.resource.is_null()
            || fr.output.resource.is_null()
            || fr.rw == 0
            || fr.rh == 0
            || fr.ow == 0
            || fr.oh == 0
        {
            return false;
        }
        let cl = ManuallyDrop::new(unsafe { ID3D12GraphicsCommandList::from_raw(fr.cl) });
        let g_color = Res::of_ptr(fr.color.resource);
        let g_depth = Res::of_ptr(fr.depth.resource);
        let g_mv = Res::of_ptr(fr.mv.resource);
        let g_out = Res::of_ptr(fr.output.resource);
        let g_expo = Res::of_ptr(fr.exposure.resource);
        let g_reac = Res::of_ptr(fr.reactive.resource);
        self.collect_retired(false);
        crate::platform::stats().lock().unwrap().backend = 0; // (the menu: D3D12's options)
        // (no depth - an API that leaves it out: the convert pass reads 0 everywhere: the centre's motion, no
        // disocclusion)
        let cd = res_desc(g_color);
        let dd = res_desc(g_depth);
        let md = res_desc(g_mv);
        let od = res_desc(g_out);
        let (rw, rh, ow, oh) = (fr.rw, fr.rh, fr.ow, fr.oh);
        if !self.output_writable(&od) {
            return false;
        }
        let hfmt = if self.s.history10 != 0 { DXGI_FORMAT_R10G10B10A2_UNORM } else { F16 };
        // (the stability levels R8, or R8G8 with the anti-shimmer's state)
        let sfmt = if self.s.antiShimmer != 0.0 { DXGI_FORMAT_R8G8_UNORM } else { DXGI_FORMAT_R8_UNORM };
        let mut resized = false;
        if !self.ensure_textures(rw, rh, ow, oh, hfmt, sfmt, &mut resized) {
            return false;
        }
        let reset = fr.reset || force_reset || resized;

        // the game's resources: read as shader resources, the output as a UAV, then back to the states they came in
        let mut uses: [Use; 6] = [Use::default(); 6];
        let mut nu = 0usize;
        {
            let mut add = |r: Res, s: D3D12_RESOURCE_STATES, need: D3D12_RESOURCE_STATES| {
                if r.is_null() {
                    return;
                }
                if (s & need) == need && !(need == D3D12_RESOURCE_STATE_UNORDERED_ACCESS && s != need) {
                    return;
                }
                let to = if need == D3D12_RESOURCE_STATE_UNORDERED_ACCESS {
                    need
                } else {
                    (s & D3D12_RESOURCE_STATE_DEPTH_READ) | need
                };
                uses[nu] = Use { r, from: s, to };
                nu += 1;
            };
            add(g_color, fr.color.state, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
            add(g_depth, fr.depth.state, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
            add(g_mv, fr.mv.state, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
            add(g_expo, fr.exposure.state, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
            add(g_reac, fr.reactive.state, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
            add(g_out, fr.output.state, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        }
        let mut bs: Vec<D3D12_RESOURCE_BARRIER> = (0..nu).map(|i| transition_barrier(uses[i].r, uses[i].from, uses[i].to)).collect();
        if nu > 0 {
            unsafe { cl.ResourceBarrier(&bs) };
        }
        // (the passes' GPU time: the slot written kTimeRing - 1 frames ago read, this frame's started; a compute or
        // direct list both take timestamps)
        let tick = self.tick_ms;
        let time_q = self.time_q.clone();
        let time_rb = self.time_rb.clone();
        let ts = (self.frames % K_TIME_RING as u64) as u32;
        if tick > 0.0 {
            if !self.time_map.is_null() {
                let st = unsafe {
                    core::slice::from_raw_parts(self.time_map.add((K_STAMPS * ts) as usize), K_STAMPS as usize)
                };
                let (a, b) = (st[0], st[4]); // (the upscaler's whole time: to after the sharpening)
                if self.frames >= K_TIME_RING as u64 && b > a && (b - a) as f64 * tick < 1000.0 {
                    crate::platform::stats().lock().unwrap().upscaleMs = ((b - a) as f64 * tick) as f32;
                    if crate::platform::config().logPasses {
                        for i in 0..4usize {
                            self.pass_ms[i] += if st[i + 1] >= st[i] { (st[i + 1] - st[i]) as f64 * tick } else { 0.0 };
                        }
                        // (Relight's: 5 - 13 after stamp 0; convert then from 13 to 1)
                        for i in 0..9usize {
                            let prev = st[if i != 0 { 4 + i } else { 0 }];
                            self.ao_ms[i] += if st[5 + i] >= prev { (st[5 + i] - prev) as f64 * tick } else { 0.0 };
                        }
                        self.ao_ms[9] += if st[1] >= st[13] { (st[1] - st[13]) as f64 * tick } else { 0.0 };
                        self.pass_n += 1;
                        if self.pass_n == 256 {
                            vesta_log(&format!(
                                "passes: convert {:.3}, motion {:.3}, upscale {:.3}, sharpen {:.3}, all {:.3} ms (GPU, the mean of 256)\n",
                                self.pass_ms[0] / 256.0,
                                self.pass_ms[1] / 256.0,
                                self.pass_ms[2] / 256.0,
                                self.pass_ms[3] / 256.0,
                                (self.pass_ms[0] + self.pass_ms[1] + self.pass_ms[2] + self.pass_ms[3]) / 256.0
                            ));
                            if self.ao_ms[0] + self.ao_ms[1] + self.ao_ms[2] + self.ao_ms[8] > 0.0 {
                                vesta_log(&format!(
                                    "relight passes: prepass {:.3}, mips {:.3}, main {:.3}, half nd {:.3}, filter {:.3}, temporal {:.3}, CACAO {:.3}, upsample {:.3}, compose {:.3} - all {:.3}; convert alone {:.3} ms\n",
                                    self.ao_ms[0] / 256.0,
                                    self.ao_ms[1] / 256.0,
                                    self.ao_ms[2] / 256.0,
                                    self.ao_ms[3] / 256.0,
                                    self.ao_ms[4] / 256.0,
                                    self.ao_ms[5] / 256.0,
                                    self.ao_ms[6] / 256.0,
                                    self.ao_ms[7] / 256.0,
                                    self.ao_ms[8] / 256.0,
                                    (self.ao_ms[0] + self.ao_ms[1] + self.ao_ms[2] + self.ao_ms[3] + self.ao_ms[4]
                                        + self.ao_ms[5] + self.ao_ms[6] + self.ao_ms[7] + self.ao_ms[8]) / 256.0,
                                    self.ao_ms[9] / 256.0
                                ));
                            }
                            for v in self.ao_ms.iter_mut() {
                                *v = 0.0;
                            }
                            self.pass_ms = [0.0; 4];
                            self.pass_n = 0;
                        }
                    }
                }
            }
            if let Some(q) = &time_q {
                unsafe { cl.EndQuery(q, D3D12_QUERY_TYPE_TIMESTAMP, K_STAMPS * ts) };
            }
        }
        // (Relight's stamps 5 - 13: each written once a frame, a skipped pass' with the next - none of its time)
        let mut ao_mark: u32 = 5;
        let mut mark = |i: u32| {
            if let Some(q) = &time_q {
                while tick > 0.0 && ao_mark <= i {
                    unsafe { cl.EndQuery(q, D3D12_QUERY_TYPE_TIMESTAMP, K_STAMPS * ts + ao_mark) };
                    ao_mark += 1;
                }
            }
        };

        // the constants
        let mut k = VestaConstants::default();
        // (the auto exposure: the game set FSR's flag and gave no exposure - measured in the convert pass, its 1 x 1
        // the exposure the passes read)
        let auto_expo = g_expo.is_null() && (self.ci.flags & ffx::FFX_UPSCALE_ENABLE_AUTO_EXPOSURE) != 0 && rw >= 16;
        let vkf = vk_frame(fr);
        let mut prev_jit = self.prev_jit;
        vesta_fill_constants(
            &mut k,
            &self.s,
            &vkf,
            reset,
            !g_expo.is_null() || auto_expo,
            !g_reac.is_null(),
            self.hist[0].fmt == DXGI_FORMAT_R10G10B10A2_UNORM,
            &mut prev_jit,
        );
        self.prev_jit = prev_jit;
        k.autoExposure = if auto_expo { 1.0 } else { 0.0 };
        if self.split {
            k.splitX = (ow / 2) as f32;
        }
        // (the sharpening in the upscale: its own pass skipped - not with the comparison, nor a debug view; up to
        // 2.5x: above it the separate pass - its moving clamp to the output's 4 neighbours holds the shimmer of a 3x
        // pan, which the fused term's bound by the samples' range cannot; RCAS: the sharpening pass at every ratio -
        // the fused term is the blend's detail, not a filter of the output)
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
        // (a float colour declared LDR is read as HDR: as [0, 1] colour it would be clipped at 1 - Witcher 3 through
        // OptiScaler, its highlights flattened)
        if !fr.hdr && float_format_dxgi(cd.Format) {
            if !self.hdr_from_format {
                vesta_log(&format!("colour: float format {} without the HDR flag - read as HDR\n", cd.Format.0));
                self.hdr_from_format = true;
            }
            k.hdr = 1.0;
        }
        let fp16 = self.pso_upscale16.is_some() && (self.s.fp16 > 0 || (self.s.fp16 < 0 && self.amd));
        if fp16 != self.last_fp16 || self.frames == 0 {
            vesta_log(&format!("shaders: {}\n", if fp16 { "FP16" } else { "FP32" }));
            self.last_fp16 = fp16;
        }

        self.cur ^= 1;
        let c = self.cur as usize;
        let p = c ^ 1;
        let (Some(dev), Some(heap), Some(root_sig)) = (self.dev.clone(), self.heap.clone(), self.root_sig.clone()) else {
            return false;
        };
        let mut heap_next = self.heap_next;
        unsafe {
            cl.SetDescriptorHeaps(&[Some(heap.clone())]);
            cl.SetComputeRootSignature(&root_sig);
        }
        // one pass: its pipeline, the constants, a table of descriptors from the ring, then the dispatch
        macro_rules! run {
            ($pso:expr, $srv:expr, $sf:expr, $uav:expr, $uf:expr, $gx:expr, $gy:expr) => {{
                if let Some(pso) = ($pso).as_ref() {
                    unsafe {
                        cl.SetPipelineState(pso);
                        cl.SetComputeRoot32BitConstants(0, K_CONSTANTS, &k as *const VestaConstants as *const c_void, 0);
                        cl.SetComputeRootDescriptorTable(
                            1,
                            table(&dev, &heap, self.desc_inc, self.heap_size, &mut heap_next, &$srv, &$sf, &$uav, &$uf),
                        );
                        cl.Dispatch($gx, $gy, 1);
                    }
                }
            }};
        }
        let rf = if g_reac.is_null() { X } else { res_desc(g_reac).Format };
        let mut expo = g_expo;
        // (the convert pass's t5: the game's, or the last frame's auto exposure)
        let mut expo_in = g_expo;
        if auto_expo {
            transition(&cl, &mut self.expo[p], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
            transition(&cl, &mut self.expo[c], D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
            expo_in = Res::of(&self.expo[p]);
        }
        let exf_in = if expo_in.is_null() { X } else { res_desc(expo_in).Format };

        // (EXPERIMENTAL, Vesta Relight: ambient occlusion and global illumination after CORTAO - aoprep, aomain,
        // aofilter x and y, aotemporal, aocompose at render size - into ao_col, the colour every later pass reads in
        // the game's place; their own root constants)
        let mut color = g_color;
        let mut cfmt = cd.Format;
        if self.s.relight && !g_depth.is_null() && self.s.debugView == 0 {
            let frames = self.frames;
            let mut made = self.ao_nd.res.is_some() && self.ao_nd.w == rw && self.ao_nd.h == rh;
            if !made {
                {
                    let Self {
                        ao_nd,
                        ao_res,
                        ao_f,
                        ao_col,
                        ao_h,
                        ao_hd,
                        ao_mip,
                        ao_half,
                        ao_half_f,
                        ao_nd_half,
                        ao_hh,
                        ao_hdh,
                        ao_nd_p,
                        ao_nd_half_p,
                        ao_local,
                        ao_ck,
                        retired,
                        ..
                    } = self;
                    for t in core::iter::once(ao_nd)
                        .chain(core::iter::once(ao_res))
                        .chain(core::iter::once(ao_f))
                        .chain(core::iter::once(ao_col))
                        .chain(ao_h.iter_mut())
                        .chain(ao_hd.iter_mut())
                        .chain(ao_mip.iter_mut())
                        .chain(core::iter::once(ao_half))
                        .chain(core::iter::once(ao_half_f))
                        .chain(core::iter::once(ao_nd_half))
                        .chain(ao_hh.iter_mut())
                        .chain(ao_hdh.iter_mut())
                        .chain(core::iter::once(ao_nd_p))
                        .chain(core::iter::once(ao_nd_half_p))
                        .chain(core::iter::once(ao_local))
                        .chain(core::iter::once(ao_ck))
                    {
                        retire(t, false, frames, retired);
                    }
                }
                made = make_tex(&dev, &mut self.ao_nd, rw, rh, DXGI_FORMAT_R32G32B32A32_FLOAT)
                    && make_tex(&dev, &mut self.ao_res, rw, rh, F16)
                    && make_tex(&dev, &mut self.ao_f, rw, rh, F16)
                    && make_tex(&dev, &mut self.ao_col, rw, rh, F16);
                self.ao_ok = false;
            }
            if made {
                let mut ka = VestaAoConstants::default();
                vesta_fill_ao(&mut ka, &self.s, &vkf, float_format_dxgi(cd.Format), frames);
                // (Relight's passes: their own root constants, and a group size of their own - 0 for the size: render size)
                macro_rules! run_a {
                    ($pso:expr, $srv:expr, $sf:expr, $uav:expr, $uf:expr, $w:expr, $h:expr, $g:expr) => {{
                        let (w, h, g): (u32, u32, u32) = ($w, $h, $g);
                        if let Some(pso) = ($pso).as_ref() {
                            unsafe {
                                cl.SetPipelineState(pso);
                                cl.SetComputeRoot32BitConstants(0, K_AO_CONSTANTS, &ka as *const VestaAoConstants as *const c_void, 0);
                                cl.SetComputeRootDescriptorTable(
                                    1,
                                    table(&dev, &heap, self.desc_inc, self.heap_size, &mut heap_next, &$srv, &$sf, &$uav, &$uf),
                                );
                                cl.Dispatch(
                                    ((if w != 0 { w } else { rw }) + g - 1) / g,
                                    ((if h != 0 { h } else { rh }) + g - 1) / g,
                                    1,
                                );
                            }
                        }
                    }};
                }

                // (the temporal smoothing's history: made when first on; valid when written the last frame, at this
                // size, no reset)
                let mut ao_t = self.s.aoTemporal;
                if ao_t && self.ao_h[0].res.is_none() {
                    ao_t = make_tex(&dev, &mut self.ao_h[0], rw, rh, F16)
                        && make_tex(&dev, &mut self.ao_h[1], rw, rh, F16)
                        && make_tex(&dev, &mut self.ao_hd[0], rw, rh, DXGI_FORMAT_R32_FLOAT)
                        && make_tex(&dev, &mut self.ao_hd[1], rw, rh, DXGI_FORMAT_R32_FLOAT);
                }
                let mut ao_valid = ao_t && self.ao_ok && self.ao_last.wrapping_add(1) == self.frames && !reset;
                ka.temporal = if ao_valid { 1.0 } else { 0.0 }; // (the weight by the history's length - aotemporal.hlsl)
                // (the occluder lookup table: made and built once)
                let lut = self.ao_lut.res.is_some() || make_tex(&dev, &mut self.ao_lut, 32 * 32, 32, DXGI_FORMAT_R32_UINT);
                if lut && !self.ao_lut_made {
                    transition(&cl, &mut self.ao_lut, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                    let srv = [Res::NULL; K_SRVS];
                    let srv_f = [X; K_SRVS];
                    let mut uav = [Res::NULL; K_UAVS];
                    let mut uav_f = [X; K_UAVS];
                    uav[0] = Res::of(&self.ao_lut);
                    uav_f[0] = self.ao_lut.fmt;
                    run_a!(self.pso_ao_lut, srv, srv_f, uav, uav_f, 32 * 32, 32, 8);
                    transition(&cl, &mut self.ao_lut, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                    self.ao_lut_made = true;
                }
                ka.flags2 = (ka.flags2 & !1u32) | if lut { 1 } else { 0 };
                // (the depth mips, the colour's mean packed in: made when first on, at this size)
                let mut mips = self.s.aoMips;
                for l in 1..=4u32 {
                    if !mips {
                        break;
                    }
                    if self.ao_mip[(l - 1) as usize].res.is_none() {
                        mips = make_tex(
                            &dev,
                            &mut self.ao_mip[(l - 1) as usize],
                            (rw + (1u32 << l) - 1) >> l,
                            (rh + (1u32 << l) - 1) >> l,
                            DXGI_FORMAT_R32G32B32A32_UINT,
                        );
                    }
                }
                ka.mips = if mips { 1.0 } else { 0.0 };
                if !mips {
                    ka.cmips = 0.0;
                }
                // (the half-size main pass: its target made when first on)
                // (half resolution, FastGI's: the main pass, the filter and the temporal smoothing at half size,
                // their textures made when first on; the history kept for one mode at a time)
                let hw2 = (rw + 1) / 2;
                let hh2 = (rh + 1) / 2;
                // (the resolution mode: 0 full, 1 half, 3 checkerboard - spread to render size)
                let mut rmode: i32 = if !self.s.aoHalf { 0 } else if self.s.aoResMode == 2 { 3 } else { 1 };
                if rmode == 3 && !(self.ao_ck.res.is_some() || make_tex(&dev, &mut self.ao_ck, hw2, rh, F16)) {
                    rmode = 1;
                }
                if rmode >= 2 && self.pso_ao_recon.is_none() {
                    rmode = 1;
                }
                let chk = rmode == 3;
                let recon = chk;
                if chk {
                    // (checkerboard: half the samples - each pixel computed every 2 frames)
                    let v = (ka.samples * 0.5 + 0.5).floor();
                    ka.samples = if v > 4.0 { v } else { 4.0 };
                }
                let half = rmode == 1
                    && (self.ao_half.res.is_some() || make_tex(&dev, &mut self.ao_half, hw2, hh2, F16))
                    && (self.ao_half_f.res.is_some() || make_tex(&dev, &mut self.ao_half_f, hw2, hh2, F16))
                    && (self.ao_nd_half.res.is_some()
                        || make_tex(&dev, &mut self.ao_nd_half, hw2, hh2, DXGI_FORMAT_R32G32B32A32_FLOAT));
                if half && ao_t && self.ao_hh[0].res.is_none() {
                    ao_t = make_tex(&dev, &mut self.ao_hh[0], hw2, hh2, F16)
                        && make_tex(&dev, &mut self.ao_hh[1], hw2, hh2, F16)
                        && make_tex(&dev, &mut self.ao_hdh[0], hw2, hh2, DXGI_FORMAT_R32_FLOAT)
                        && make_tex(&dev, &mut self.ao_hdh[1], hw2, hh2, DXGI_FORMAT_R32_FLOAT);
                }
                if rmode != self.ao_last_mode {
                    ao_valid = false;
                    self.ao_ok = false;
                }
                self.ao_last_mode = rmode;
                ka.temporal = if ao_valid { 1.0 } else { 0.0 };
                ka.halfRes = if half { 1.0 } else { 0.0 };
                // (the normal and depth packed at t7 (made when first needed: 8 bytes a texel), the half size's
                // upsample in the composition)
                let pack = (self.ao_nd_p.res.is_some() || make_tex(&dev, &mut self.ao_nd_p, rw, rh, DXGI_FORMAT_R32G32_UINT))
                    && (!half
                        || self.ao_nd_half_p.res.is_some()
                        || make_tex(&dev, &mut self.ao_nd_half_p, hw2, hh2, DXGI_FORMAT_R32G32_UINT));
                let upc = half && !recon; // (recon: the composition reads the render-size result)
                // (the prepass at half size: with half resolution and the mips - their level 1 the half size's normal
                // and depth)
                let hp = half && mips;
                // (the curve's table: made when first needed, built when the curve changes)
                let cl8 = ka.curveN > 1.5
                    && (self.ao_curve_lut.res.is_some() || {
                        self.curve_key[24] = -1.0; // (new: built again)
                        make_tex(&dev, &mut self.ao_curve_lut, 4096, 1, DXGI_FORMAT_R32_FLOAT)
                    });
                if cl8 {
                    let mut key = [0f32; 26];
                    key[0..8].copy_from_slice(&ka.curveX);
                    key[8..16].copy_from_slice(&ka.curveY);
                    key[16..24].copy_from_slice(&ka.curveY2);
                    key[24] = ka.curveN;
                    key[25] = (ka.flags2 & 2048) as f32;
                    if key != self.curve_key {
                        transition(&cl, &mut self.ao_curve_lut, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                        let srv = [Res::NULL; K_SRVS];
                        let srv_f = [X; K_SRVS];
                        let mut uav = [Res::NULL; K_UAVS];
                        let mut uav_f = [X; K_UAVS];
                        uav[0] = Res::of(&self.ao_curve_lut);
                        uav_f[0] = self.ao_curve_lut.fmt;
                        run_a!(self.pso_ao_curve, srv, srv_f, uav, uav_f, 4096, 1, 64);
                        transition(&cl, &mut self.ao_curve_lut, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                        self.curve_key = key;
                    }
                }
                ka.flags = ((ka.flags as u32)
                    | if pack { 4 } else { 0 }
                    | if upc { 8 } else { 0 }
                    | if half && !hp { 16 } else { 0 }
                    | if hp { 131072 } else { 0 }
                    | if cl8 { 262144 } else { 0 }) as f32;
                // (blue noise: its mask uploaded once, on this command list)
                let mut blue = self.s.aoBlueNoise
                    && (self.ao_blue.res.is_some() || make_tex(&dev, &mut self.ao_blue, 64, 64, DXGI_FORMAT_R8_UNORM));
                if blue && !self.ao_blue_made {
                    let uh = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
                    let mut bd = D3D12_RESOURCE_DESC::default();
                    bd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
                    bd.Width = 256 * 64;
                    bd.Height = 1;
                    bd.DepthOrArraySize = 1;
                    bd.MipLevels = 1;
                    bd.SampleDesc.Count = 1;
                    bd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
                    if self.ao_blue_up.res.is_none() {
                        let mut r: Option<ID3D12Resource> = None;
                        if unsafe {
                            dev.CreateCommittedResource(
                                &uh,
                                D3D12_HEAP_FLAG_NONE,
                                &bd,
                                D3D12_RESOURCE_STATE_GENERIC_READ,
                                None,
                                &mut r,
                            )
                        }
                        .is_ok()
                        {
                            self.ao_blue_up.res = r;
                        }
                    }
                    let mut mp: *mut c_void = core::ptr::null_mut();
                    let mapped = match self.ao_blue_up.res.as_ref() {
                        Some(r) => unsafe { r.Map(0, None, Some(&mut mp)) }.is_ok(),
                        None => false,
                    };
                    if mapped {
                        for y in 0..64usize {
                            // (rows 256-byte aligned)
                            unsafe {
                                core::ptr::copy_nonoverlapping(
                                    K_BLUE_NOISE64.as_ptr().add(64 * y),
                                    (mp as *mut u8).add(256 * y),
                                    64,
                                )
                            };
                        }
                        if let Some(r) = self.ao_blue_up.res.as_ref() {
                            unsafe { r.Unmap(0, None) };
                        }
                        transition(&cl, &mut self.ao_blue, D3D12_RESOURCE_STATE_COPY_DEST);
                        let dst = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: Res::of(&self.ao_blue).param(),
                            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                        };
                        let src = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: Res::of(&self.ao_blue_up).param(),
                            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                                    Offset: 0,
                                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                                        Format: DXGI_FORMAT_R8_UNORM,
                                        Width: 64,
                                        Height: 64,
                                        Depth: 1,
                                        RowPitch: 256,
                                    },
                                },
                            },
                        };
                        unsafe { cl.CopyTextureRegion(&dst, 0, 0, 0, &src, None) };
                        transition(&cl, &mut self.ao_blue, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                        self.ao_blue_made = true;
                    }
                    blue = self.ao_blue_made;
                }
                // (2, decorrelated noise: Vulkan's - blue noise here)
                ka.flags = (((ka.flags as u32) & !2u32) | if blue { 8388608 } else { 0 }) as f32;
                // (interleaved GI (a valid history), the 16-bit main pass (its variants made))
                let interleave = self.s.aoGiInterleave && ao_t && ao_valid && !recon;
                // (the checkerboard cheaper: the GI on half its pixels - with a valid history -, its fill by the filter)
                let ck_gi = chk && self.s.aoCkGiHalf && ao_t && ao_valid;
                let ck_f = chk && self.s.aoCkFuse;
                let fp16m = self.pso_ao_main16h.is_some(); // (FP16 where the GPU has it)
                let uni = self.s.aoUnified;
                let atr = uni || self.s.aoAtrous; // (the unified filter: the a-trous one on both, no CACAO)
                ka.flags2 |= if chk { 1024 } else { 0 } | if ck_gi { 16 } else { 0 } | if ck_f { 8192 } else { 0 };
                ka.flags2 |= if uni { 2 } else { 0 }
                    | if self.s.aoEdgeFill { 32 } else { 0 }
                    | if atr { 128 } else { 0 }
                    | if fp16m { 256 } else { 0 }
                    | if interleave { 512 } else { 0 }
                    | if self.s.aoFarCheap { 4096 } else { 0 };
                // (the area's luma - the local exposure (its slider up): with the mips, made when first needed)
                let fx = mips
                    && (ka.params1 & 255) != 0
                    && (self.ao_local.res.is_some()
                        || make_tex(&dev, &mut self.ao_local, (rw + 7) >> 3, (rh + 7) >> 3, DXGI_FORMAT_R32G32_FLOAT));
                if fx {
                    ka.flags2 |= 16384;
                }
                // (the render-size normal and depth the passes read: the half size's with hp)
                let (ndf, ndf_fmt) = if hp {
                    (Res::of(&self.ao_nd_half), self.ao_nd_half.fmt)
                } else {
                    (Res::of(&self.ao_nd), self.ao_nd.fmt)
                };
                let (ndfp, ndfp_fmt) = if hp {
                    (Res::of(&self.ao_nd_half_p), self.ao_nd_half_p.fmt)
                } else {
                    (Res::of(&self.ao_nd_p), self.ao_nd_p.fmt)
                };
                let (ndpm, ndpm_fmt) = if half {
                    (Res::of(&self.ao_nd_half_p), self.ao_nd_half_p.fmt)
                } else {
                    (Res::of(&self.ao_nd_p), self.ao_nd_p.fmt)
                };
                let hcur = self.ao_cur as usize;
                let hprev = hcur ^ 1;
                transition2(&cl, hp, &mut self.ao_nd_half, &mut self.ao_nd, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                if pack {
                    transition2(&cl, hp, &mut self.ao_nd_half_p, &mut self.ao_nd_p, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                }
                {
                    let srv: [Res; K_SRVS] = [g_depth, Res::NULL, Res::NULL, Res::NULL, Res::NULL, Res::NULL, Res::NULL, Res::NULL, Res::NULL, Res::NULL, Res::NULL];
                    let srv_f: [DXGI_FORMAT; K_SRVS] = [dd.Format, X, X, X, X, X, X, X, X, X, X];
                    let uav: [Res; K_UAVS] = [ndf, if pack { ndfp } else { Res::NULL }, Res::NULL, Res::NULL, Res::NULL];
                    let uav_f: [DXGI_FORMAT; K_UAVS] = [ndf_fmt, if pack { ndfp_fmt } else { X }, X, X, X];
                    run_a!(self.pso_ao_prep, srv, srv_f, uav, uav_f, if hp { hw2 } else { 0 }, if hp { hh2 } else { 0 }, 8);
                }
                transition2(&cl, hp, &mut self.ao_nd_half, &mut self.ao_nd, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                if pack {
                    transition2(&cl, hp, &mut self.ao_nd_half_p, &mut self.ao_nd_p, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                }
                mark(5);
                if mips {
                    // (the depth mips 1 - 4 in one pass, SPD's way)
                    for l in 0..4usize {
                        transition(&cl, &mut self.ao_mip[l], D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                    }
                    let mut srv = [Res::NULL; K_SRVS];
                    let mut srv_f = [X; K_SRVS];
                    srv[0] = ndf;
                    srv_f[0] = ndf_fmt;
                    srv[1] = color;
                    srv_f[1] = cd.Format;
                    if pack {
                        srv[7] = ndfp;
                        srv_f[7] = ndfp_fmt;
                    }
                    let mut uav = [Res::NULL; K_UAVS];
                    let mut uav_f = [X; K_UAVS];
                    for l in 0..4usize {
                        uav[l] = Res::of(&self.ao_mip[l]);
                        uav_f[l] = self.ao_mip[l].fmt;
                    }
                    let (mw, mh) = (self.ao_mip[0].w, self.ao_mip[0].h);
                    run_a!(self.pso_ao_mip_all, srv, srv_f, uav, uav_f, mw, mh, 16);
                    for l in 0..4usize {
                        transition(&cl, &mut self.ao_mip[l], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                    }
                }
                if fx {
                    // (the area's luma - level 3's size, from level 3)
                    transition(&cl, &mut self.ao_local, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                    let mut srv = [Res::NULL; K_SRVS];
                    let mut srv_f = [X; K_SRVS];
                    srv[0] = Res::of(&self.ao_mip[2]);
                    srv_f[0] = self.ao_mip[2].fmt;
                    let mut uav = [Res::NULL; K_UAVS];
                    let mut uav_f = [X; K_UAVS];
                    uav[0] = Res::of(&self.ao_local);
                    uav_f[0] = self.ao_local.fmt;
                    let (lw, lh) = (self.ao_local.w, self.ao_local.h);
                    run_a!(self.pso_ao_local, srv, srv_f, uav, uav_f, lw, lh, 8);
                    transition(&cl, &mut self.ao_local, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                }
                mark(6);
                {
                    let (tgt, tgt_fmt, tw, th) = if chk {
                        (Res::of(&self.ao_ck), self.ao_ck.fmt, self.ao_ck.w, self.ao_ck.h)
                    } else if half {
                        (Res::of(&self.ao_half), self.ao_half.fmt, self.ao_half.w, self.ao_half.h)
                    } else {
                        (Res::of(&self.ao_res), self.ao_res.fmt, self.ao_res.w, self.ao_res.h)
                    };
                    transition3(&cl, chk, half, &mut self.ao_ck, &mut self.ao_half, &mut self.ao_res, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                    let fh = half && !hp; // (the half size's normal and depth written by it - hp: the prepass')
                    if fh {
                        transition2(&cl, pack, &mut self.ao_nd_half_p, &mut self.ao_nd_half, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                    }
                    let mut srv = [Res::NULL; K_SRVS];
                    let mut srv_f = [X; K_SRVS];
                    srv[0] = ndf;
                    srv_f[0] = ndf_fmt;
                    srv[1] = color;
                    srv_f[1] = cd.Format;
                    for l in 0..4usize {
                        if mips {
                            srv[2 + l] = Res::of(&self.ao_mip[l]);
                            srv_f[2 + l] = self.ao_mip[l].fmt;
                        }
                    }
                    if lut {
                        srv[6] = Res::of(&self.ao_lut);
                        srv_f[6] = self.ao_lut.fmt;
                    }
                    if pack {
                        srv[7] = ndfp;
                        srv_f[7] = ndfp_fmt;
                    }
                    if blue {
                        srv[8] = Res::of(&self.ao_blue);
                        srv_f[8] = self.ao_blue.fmt;
                    }
                    if interleave || ck_gi {
                        // (interleaved GI: the temporal smoothing's last result)
                        transition2(&cl, half, &mut self.ao_hh[hprev], &mut self.ao_h[hprev], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                        let (pr, pf) = if half {
                            (Res::of(&self.ao_hh[hprev]), self.ao_hh[hprev].fmt)
                        } else {
                            (Res::of(&self.ao_h[hprev]), self.ao_h[hprev].fmt)
                        };
                        srv[9] = pr;
                        srv_f[9] = pf;
                    }
                    let mut uav = [Res::NULL; K_UAVS];
                    let mut uav_f = [X; K_UAVS];
                    uav[0] = tgt;
                    uav_f[0] = tgt_fmt;
                    if fh && !pack {
                        uav[1] = Res::of(&self.ao_nd_half);
                        uav_f[1] = self.ao_nd_half.fmt;
                    }
                    if fh && pack {
                        uav[2] = Res::of(&self.ao_nd_half_p);
                        uav_f[2] = self.ao_nd_half_p.fmt;
                    }
                    run_a!(
                        if fp16m { &self.pso_ao_main16h } else { &self.pso_ao_main16 },
                        srv,
                        srv_f,
                        uav,
                        uav_f,
                        tw,
                        th,
                        16
                    );
                    if fh {
                        transition2(&cl, pack, &mut self.ao_nd_half_p, &mut self.ao_nd_half, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                    }
                }
                mark(7);
                // (the filter and the temporal smoothing at the main pass' size: half (FastGI's) or render size)
                let (nd_res, nd_res_fmt) = if half {
                    (Res::of(&self.ao_nd_half), self.ao_nd_half.fmt)
                } else {
                    (Res::of(&self.ao_nd), self.ao_nd.fmt)
                };
                let (r0, r0_fmt) = if half {
                    (Res::of(&self.ao_half), self.ao_half.fmt)
                } else {
                    (Res::of(&self.ao_res), self.ao_res.fmt)
                };
                let (r1, r1_fmt) = if half {
                    (Res::of(&self.ao_half_f), self.ao_half_f.fmt)
                } else {
                    (Res::of(&self.ao_f), self.ao_f.fmt)
                };
                mark(8);
                if half {
                    ka.rs = [hw2 as f32, hh2 as f32];
                    ka.rsRcp = [1.0 / hw2 as f32, 1.0 / hh2 as f32];
                }
                // (the passes after the main one at render size with recon; the spread to render size - aorecon.hlsl:
                // the computed pixels as they are, the others from them by depth and normal)
                // (the original's q0 and q1 are r0 and r1: recon is the checkerboard, never half)
                let (nd2, nd2_fmt) = if recon { (Res::of(&self.ao_nd), self.ao_nd.fmt) } else { (nd_res, nd_res_fmt) };
                let (ndpm2, ndpm2_fmt) = if recon { (Res::of(&self.ao_nd_p), self.ao_nd_p.fmt) } else { (ndpm, ndpm_fmt) };
                let (mw, mh) = if half { (hw2, hh2) } else { (rw, rh) };
                let (qw, qh) = if recon { (rw, rh) } else { (mw, mh) };
                if chk && !ck_f {
                    // (checkerboard: to render size first - the filter and the rest there; spread(aoCk_, r0))
                    transition(&cl, &mut self.ao_ck, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                    transition2(&cl, half, &mut self.ao_half, &mut self.ao_res, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                    let mut srv = [Res::NULL; K_SRVS];
                    let mut srv_f = [X; K_SRVS];
                    srv[0] = Res::of(&self.ao_nd);
                    srv_f[0] = self.ao_nd.fmt;
                    srv[1] = Res::of(&self.ao_ck);
                    srv_f[1] = self.ao_ck.fmt;
                    if pack {
                        srv[7] = Res::of(&self.ao_nd_p);
                        srv_f[7] = self.ao_nd_p.fmt;
                    }
                    let mut uav = [Res::NULL; K_UAVS];
                    let mut uav_f = [X; K_UAVS];
                    uav[0] = r0;
                    uav_f[0] = r0_fmt;
                    run_a!(self.pso_ao_recon, srv, srv_f, uav, uav_f, rw, rh, 8);
                }
                // (the spatial filter: CORTAO's sparse one, r0 into r1; ckF: the filter reads the checkerboard)
                let (fsrc, fsrc_fmt) = if ck_f {
                    (Res::of(&self.ao_ck), self.ao_ck.fmt)
                } else {
                    (r0, r0_fmt)
                };
                {
                    if ck_f {
                        transition(&cl, &mut self.ao_ck, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                    } else {
                        transition2(&cl, half, &mut self.ao_half, &mut self.ao_res, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                    }
                    transition2(&cl, half, &mut self.ao_half_f, &mut self.ao_f, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                    let mut srv = [Res::NULL; K_SRVS];
                    let mut srv_f = [X; K_SRVS];
                    srv[0] = nd_res;
                    srv_f[0] = nd_res_fmt;
                    srv[1] = fsrc;
                    srv_f[1] = fsrc_fmt;
                    if pack {
                        srv[7] = ndpm;
                        srv_f[7] = ndpm_fmt;
                    }
                    let mut uav = [Res::NULL; K_UAVS];
                    let mut uav_f = [X; K_UAVS];
                    uav[0] = r1;
                    uav_f[0] = r1_fmt;
                    run_a!(self.pso_ao_filter, srv, srv_f, uav, uav_f, mw, mh, 8);
                }
                mark(9);
                let (filt, filt_fmt) = (r1, r1_fmt);
                transition2(&cl, half, &mut self.ao_half_f, &mut self.ao_f, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                let mut ao_out = AoOut::R1;
                if ao_t {
                    // (the temporal smoothing: no valid history - never read, the filtered in its place)
                    transition2(&cl, half, &mut self.ao_hh[hprev], &mut self.ao_h[hprev], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                    transition2(&cl, half, &mut self.ao_hdh[hprev], &mut self.ao_hd[hprev], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                    transition2(&cl, half, &mut self.ao_hh[hcur], &mut self.ao_h[hcur], D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                    transition2(&cl, half, &mut self.ao_hdh[hcur], &mut self.ao_hd[hcur], D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                    let (pr, pf) = if half {
                        (Res::of(&self.ao_hh[hprev]), self.ao_hh[hprev].fmt)
                    } else {
                        (Res::of(&self.ao_h[hprev]), self.ao_h[hprev].fmt)
                    };
                    let (cur_r, cur_f) = if half {
                        (Res::of(&self.ao_hh[hcur]), self.ao_hh[hcur].fmt)
                    } else {
                        (Res::of(&self.ao_h[hcur]), self.ao_h[hcur].fmt)
                    };
                    let (curd_r, curd_f) = if half {
                        (Res::of(&self.ao_hdh[hcur]), self.ao_hdh[hcur].fmt)
                    } else {
                        (Res::of(&self.ao_hd[hcur]), self.ao_hd[hcur].fmt)
                    };
                    let (prevd_r, prevd_f) = if half {
                        (Res::of(&self.ao_hdh[hprev]), self.ao_hdh[hprev].fmt)
                    } else {
                        (Res::of(&self.ao_hd[hprev]), self.ao_hd[hprev].fmt)
                    };
                    let mut srv = [Res::NULL; K_SRVS];
                    let mut srv_f = [X; K_SRVS];
                    srv[0] = nd2;
                    srv_f[0] = nd2_fmt;
                    srv[1] = filt;
                    srv_f[1] = filt_fmt;
                    srv[2] = if ao_valid { pr } else { filt };
                    srv_f[2] = if ao_valid { pf } else { filt_fmt };
                    srv[3] = prevd_r;
                    srv_f[3] = prevd_f;
                    srv[4] = g_mv;
                    srv_f[4] = md.Format;
                    if pack {
                        srv[7] = ndpm2;
                        srv_f[7] = ndpm2_fmt;
                    }
                    let mut uav = [Res::NULL; K_UAVS];
                    let mut uav_f = [X; K_UAVS];
                    uav[0] = cur_r;
                    uav_f[0] = cur_f;
                    uav[1] = curd_r;
                    uav_f[1] = curd_f;
                    run_a!(self.pso_ao_temporal, srv, srv_f, uav, uav_f, mw, mh, 8);
                    transition2(&cl, half, &mut self.ao_hh[hcur], &mut self.ao_h[hcur], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                    ao_out = AoOut::Hist;
                    self.ao_cur ^= 1;
                    self.ao_ok = true;
                    self.ao_last = self.frames;
                } else {
                    self.ao_ok = false;
                }
                if atr {
                    // (the a-trous filter (the GI's; with uni the AO's too): 2 passes, spacing 1 then 2 (uni: 3, then 4) -
                    // r0 and r1 ping-ponged, the history kept)
                    let two = recon && uni && self.s.aoFull2Pass; // (render size: 2 passes at 2 and 6 in place of 2, 4, 8)
                    let n_pass: u32 = if two { 2 } else if uni { 3 } else { 2 }; // (unified: a third at 4 - CACAO's 2 passes' reach)
                    let mut kk = 0u32;
                    let mut st = 1u32;
                    while kk < n_pass {
                        let dst = if ao_out == AoOut::R1 { AoOut::R0 } else { AoOut::R1 };
                        self.transition_out(&cl, half, hcur, ao_out, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                        self.transition_out(&cl, half, hcur, dst, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                        // (recon: render size - twice the spacing)
                        ka.axis = (if two { if kk != 0 { 6 } else { 2 } } else if recon { 2 * st } else { st }) as f32;
                        let (ar, af) = self.out_res(half, hcur, ao_out);
                        let (dr, df) = self.out_res(half, hcur, dst);
                        let mut srv = [Res::NULL; K_SRVS];
                        let mut srv_f = [X; K_SRVS];
                        srv[0] = nd2;
                        srv_f[0] = nd2_fmt;
                        srv[1] = ar;
                        srv_f[1] = af;
                        if pack {
                            srv[7] = ndpm2;
                            srv_f[7] = ndpm2_fmt;
                        }
                        let mut uav = [Res::NULL; K_UAVS];
                        let mut uav_f = [X; K_UAVS];
                        uav[0] = dr;
                        uav_f[0] = df;
                        run_a!(self.pso_ao_atrous, srv, srv_f, uav, uav_f, qw, qh, 8);
                        ao_out = dst;
                        kk += 1;
                        st *= 2;
                    }
                    ka.axis = 0.0;
                    self.transition_out(&cl, half, hcur, ao_out, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                }
                mark(10);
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
                    let mut src = ao_out;
                    let mut kk = 0;
                    while kk < (if two { 1 } else { cp }) {
                        let dst = if src == AoOut::R1 { AoOut::R0 } else { AoOut::R1 };
                        self.transition_out(&cl, half, hcur, src, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                        self.transition_out(&cl, half, hcur, dst, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                        let (sr, sf) = self.out_res(half, hcur, src);
                        let (dr, df) = self.out_res(half, hcur, dst);
                        let mut srv = [Res::NULL; K_SRVS];
                        let mut srv_f = [X; K_SRVS];
                        srv[0] = nd2;
                        srv_f[0] = nd2_fmt;
                        srv[1] = sr;
                        srv_f[1] = sf;
                        if pack {
                            srv[7] = ndpm2;
                            srv_f[7] = ndpm2_fmt;
                        }
                        let mut uav = [Res::NULL; K_UAVS];
                        let mut uav_f = [X; K_UAVS];
                        uav[0] = dr;
                        uav_f[0] = df;
                        run_a!(
                            if two { &self.pso_ao_cacao2 } else { &self.pso_ao_cacao },
                            srv,
                            srv_f,
                            uav,
                            uav_f,
                            qw,
                            qh,
                            8
                        );
                        src = dst;
                        kk += 1;
                    }
                    self.transition_out(&cl, half, hcur, src, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                    ao_out = src;
                }
                mark(11);
                if half {
                    ka.rs = [rw as f32, rh as f32];
                    ka.rsRcp = [1.0 / rw as f32, 1.0 / rh as f32];
                }
                mark(12);
                transition(&cl, &mut self.ao_col, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                {
                    let (ar, af) = self.out_res(half, hcur, ao_out);
                    let mut srv = [Res::NULL; K_SRVS];
                    let mut srv_f = [X; K_SRVS];
                    srv[0] = ndf;
                    srv_f[0] = ndf_fmt;
                    srv[1] = color;
                    srv_f[1] = cd.Format;
                    srv[2] = ar;
                    srv_f[2] = af;
                    if hp {
                        srv[3] = g_depth;
                        srv_f[3] = dd.Format;
                    }
                    if cl8 {
                        srv[4] = Res::of(&self.ao_curve_lut);
                        srv_f[4] = self.ao_curve_lut.fmt;
                    }
                    if fx {
                        srv[5] = Res::of(&self.ao_local);
                        srv_f[5] = self.ao_local.fmt;
                    }
                    if pack {
                        srv[7] = ndfp;
                        srv_f[7] = ndfp_fmt;
                    }
                    let mut uav = [Res::NULL; K_UAVS];
                    let mut uav_f = [X; K_UAVS];
                    uav[0] = Res::of(&self.ao_col);
                    uav_f[0] = self.ao_col.fmt;
                    run_a!(self.pso_ao_comp, srv, srv_f, uav, uav_f, 0, 0, 8);
                }
                transition(&cl, &mut self.ao_col, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                color = Res::of(&self.ao_col);
                cfmt = self.ao_col.fmt;
            }
        }

        mark(13);
        // convert (render size), and in its extra row's first group the change against the history (1 x 1)
        transition(&cl, &mut self.mda[c], D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        transition(&cl, &mut self.change1, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        transition(&cl, &mut self.hist[p], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        {
            let srv: [Res; K_SRVS] = [
                g_depth, g_mv, color, Res::of(&self.hist[p]), Res::NULL, expo_in, Res::NULL, Res::NULL, Res::NULL,
                Res::NULL, Res::NULL,
            ];
            let srv_f: [DXGI_FORMAT; K_SRVS] = [dd.Format, md.Format, cfmt, self.hist[p].fmt, X, exf_in, X, X, X, X, X];
            let uav: [Res; K_UAVS] = [
                Res::of(&self.mda[c]),
                Res::of(&self.change1),
                if auto_expo { Res::of(&self.expo[c]) } else { Res::NULL },
                Res::NULL,
                Res::NULL,
            ];
            let uav_f: [DXGI_FORMAT; K_UAVS] = [
                self.mda[c].fmt,
                self.change1.fmt,
                if auto_expo { self.expo[c].fmt } else { X },
                X,
                X,
            ];
            run!(self.pso_convert, srv, srv_f, uav, uav_f, (rw + 7) / 8, (rh + 7) / 8 + 1);
        }
        if tick > 0.0 {
            if let Some(q) = &time_q {
                unsafe { cl.EndQuery(q, D3D12_QUERY_TYPE_TIMESTAMP, K_STAMPS * ts + 1) };
            }
        }
        // (the later passes read this frame's exposure: the auto one just measured, or the game's)
        if auto_expo {
            transition(&cl, &mut self.expo[c], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
            expo = Res::of(&self.expo[c]);
        }
        let exf = if expo.is_null() { X } else { res_desc(expo).Format };
        transition(&cl, &mut self.mda[c], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        transition(&cl, &mut self.change1, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        transition(&cl, &mut self.mda[p], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        transition(&cl, &mut self.aux[p], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        // motion (render size): the motion checks, the derived reactive mask - at 1x in the upscale (fm: one render
        // pixel an output pixel, its checks no longer repeated; the colour's 3x3 in the upscale's tile already; one
        // pass, one read of the convert pass' and of the colour less)
        let as_ = self.s.antiShimmer != 0.0;
        let fm_i = if fp16 { 1 } else { 0 };
        let fm_j = if as_ { 1 } else { 0 };
        let fm_on = rw == ow && rh == oh && self.pso_upscale_fm[fm_i][fm_j].is_some();
        transition(&cl, &mut self.aux[c], D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        if !fm_on {
            let srv: [Res; K_SRVS] = [
                Res::of(&self.aux[p]), Res::of(&self.mda[c]), color, Res::of(&self.mda[p]), Res::NULL, expo,
                Res::NULL, Res::NULL, Res::NULL, Res::NULL, Res::NULL,
            ];
            let srv_f: [DXGI_FORMAT; K_SRVS] = [self.aux[p].fmt, self.mda[c].fmt, cfmt, self.mda[p].fmt, X, exf, X, X, X, X, X];
            let uav: [Res; K_UAVS] = [Res::of(&self.aux[c]), Res::NULL, Res::NULL, Res::NULL, Res::NULL];
            let uav_f: [DXGI_FORMAT; K_UAVS] = [self.aux[c].fmt, X, X, X, X];
            run!(self.pso_motion, srv, srv_f, uav, uav_f, (rw + 7) / 8, (rh + 7) / 8);
            transition(&cl, &mut self.aux[c], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        }
        if tick > 0.0 {
            if let Some(q) = &time_q {
                unsafe { cl.EndQuery(q, D3D12_QUERY_TYPE_TIMESTAMP, K_STAMPS * ts + 2) };
            }
        }
        // upscale (output size): the history, the stability levels (and the game's output, a debug view)
        transition(&cl, &mut self.hist[c], D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        transition(&cl, &mut self.stab[c], D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        transition(&cl, &mut self.stab[p], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        {
            // (fm: t3 unused - the motion pass' own inputs t8 - t10, its outputs u3, u4)
            let mut srv: [Res; K_SRVS] = [
                Res::of(&self.hist[p]),
                Res::of(&self.mda[c]),
                color,
                if fm_on { Res::NULL } else { Res::of(&self.aux[c]) },
                Res::of(&self.change1),
                expo,
                g_reac,
                Res::of(&self.stab[p]),
                if fm_on { Res::of(&self.aux[p]) } else { Res::NULL },
                if fm_on { Res::of(&self.mda[p]) } else { Res::NULL },
                Res::NULL,
            ];
            let mut srv_f: [DXGI_FORMAT; K_SRVS] = [
                self.hist[p].fmt,
                self.mda[c].fmt,
                cfmt,
                if fm_on { X } else { self.aux[c].fmt },
                self.change1.fmt,
                exf,
                rf,
                self.stab[p].fmt,
                self.aux[p].fmt,
                self.mda[p].fmt,
                X,
            ];
            let mut uav: [Res; K_UAVS] = [
                Res::of(&self.hist[c]),
                g_out,
                Res::of(&self.stab[c]),
                if fm_on { Res::of(&self.aux[c]) } else { Res::NULL },
                Res::NULL,
            ];
            let mut uav_f: [DXGI_FORMAT; K_UAVS] =
                [self.hist[c].fmt, od.Format, self.stab[c].fmt, self.aux[c].fmt, X];
            {
                // (the temporal clip box's moments: the last frame's at t10, this one's at u4)
                transition(&cl, &mut self.mom[c], D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                transition(&cl, &mut self.mom[p], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                srv[10] = Res::of(&self.mom[p]);
                srv_f[10] = self.mom[p].fmt;
                uav[4] = Res::of(&self.mom[c]);
                uav_f[4] = self.mom[c].fmt;
            }
            let up_pso: &Option<ID3D12PipelineState> = if fm_on {
                &self.pso_upscale_fm[fm_i][fm_j]
            } else if fp16 {
                if as_ {
                    &self.pso_upscale_as16
                } else {
                    &self.pso_upscale16
                }
            } else if as_ {
                &self.pso_upscale_as
            } else {
                &self.pso_upscale
            };
            run!(up_pso, srv, srv_f, uav, uav_f, (ow + K_UP_GX - 1) / K_UP_GX, (oh + K_UP_GY - 1) / K_UP_GY);
        }
        if fm_on {
            transition(&cl, &mut self.aux[c], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        }
        if tick > 0.0 {
            if let Some(q) = &time_q {
                unsafe { cl.EndQuery(q, D3D12_QUERY_TYPE_TIMESTAMP, K_STAMPS * ts + 3) };
            }
        }
        transition(&cl, &mut self.hist[c], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        transition(&cl, &mut self.stab[c], D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        // sharpen (output size): the history into the game's output
        // (at sharpness 0 a soft blur; a debug view, fused or the sharpening off - but in the comparison: the upscale
        // writes it)
        if self.s.debugView == 0 && k.fusedSharpen <= 0.0 && !(k.sharpenMode > 1.5 && !self.split) {
            let srv: [Res; K_SRVS] = [
                Res::of(&self.hist[c]), Res::of(&self.mda[c]), Res::NULL, Res::NULL, Res::NULL, expo, Res::NULL,
                Res::of(&self.stab[c]), Res::NULL, Res::NULL, Res::NULL,
            ];
            let srv_f: [DXGI_FORMAT; K_SRVS] = [self.hist[c].fmt, self.mda[c].fmt, X, X, X, exf, X, self.stab[c].fmt, X, X, X];
            let uav: [Res; K_UAVS] = [Res::NULL, g_out, Res::NULL, Res::NULL, Res::NULL];
            let uav_f: [DXGI_FORMAT; K_UAVS] = [X, od.Format, X, X, X];
            run!(if fp16 { &self.pso_sharpen16 } else { &self.pso_sharpen }, srv, srv_f, uav, uav_f, (ow + 7) / 8, (oh + 7) / 8);
        }

        // the game's resources back to their states (the output's UAV writes done first)
        bs.clear();
        for i in 0..nu {
            bs.push(transition_barrier(uses[i].r, uses[i].to, uses[i].from));
        }
        unsafe {
            let ub = D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    UAV: ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER { pResource: g_out.param() }),
                },
            };
            cl.ResourceBarrier(&[ub]);
            if nu > 0 {
                cl.ResourceBarrier(&bs);
            }
        }
        if tick > 0.0 {
            if let (Some(q), Some(rb)) = (&time_q, &time_rb) {
                unsafe {
                    cl.EndQuery(q, D3D12_QUERY_TYPE_TIMESTAMP, K_STAMPS * ts + 4);
                    cl.ResolveQueryData(
                        q,
                        D3D12_QUERY_TYPE_TIMESTAMP,
                        K_STAMPS * ts,
                        K_STAMPS,
                        rb,
                        8 * K_STAMPS as u64 * ts as u64,
                    );
                }
            }
        }
        self.heap_next = heap_next;
        self.frames += 1;
        true
    }
}

impl Drop for UpscalerD3D12 {
    fn drop(&mut self) {
        self.release_textures(true);
        self.collect_retired(true);
    }
}
