//! What bindgen can't carry over from nvEncodeAPI.h (nv-codec-headers n12.1.14.0, MIT; notice in sys.rs):
//! its `static const GUID`s and the `*_VER` macros, copied verbatim.
use super::sys::GUID;

// bindgen ran for Windows; NVENC's structs embed GUIDs, so a wrong size shifts every field after one
const _: () = assert!(size_of::<GUID>() == 16);

pub const NVENCAPI_MAJOR_VERSION: u32 = 12;
pub const NVENCAPI_MINOR_VERSION: u32 = 1;
pub const NVENCAPI_VERSION: u32 = NVENCAPI_MAJOR_VERSION | (NVENCAPI_MINOR_VERSION << 24);

const fn struct_version(ver: u32) -> u32 {
    NVENCAPI_VERSION | (ver << 16) | (0x7 << 28)
}

pub const NV_ENCODE_API_FUNCTION_LIST_VER: u32 = struct_version(2);
pub const NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER: u32 = struct_version(1);
pub const NV_ENC_PRESET_CONFIG_VER: u32 = struct_version(4) | (1 << 31);
pub const NV_ENC_CONFIG_VER: u32 = struct_version(8) | (1 << 31);
pub const NV_ENC_INITIALIZE_PARAMS_VER: u32 = struct_version(6) | (1 << 31);
pub const NV_ENC_CREATE_BITSTREAM_BUFFER_VER: u32 = struct_version(1);
pub const NV_ENC_REGISTER_RESOURCE_VER: u32 = struct_version(4);
pub const NV_ENC_MAP_INPUT_RESOURCE_VER: u32 = struct_version(4);
pub const NV_ENC_PIC_PARAMS_VER: u32 = struct_version(6) | (1 << 31);
pub const NV_ENC_LOCK_BITSTREAM_VER: u32 = struct_version(1) | (1 << 31);

pub const NV_ENC_CODEC_H264_GUID: GUID =
    GUID { Data1: 0x6bc82762, Data2: 0x4e63, Data3: 0x4ca4, Data4: [0xaa, 0x85, 0x1e, 0x50, 0xf3, 0x21, 0xf6, 0xbf] };
pub const NV_ENC_PRESET_P1_GUID: GUID =
    GUID { Data1: 0xfc0a8d3e, Data2: 0x45f8, Data3: 0x4cf8, Data4: [0x80, 0xc7, 0x29, 0x88, 0x71, 0x59, 0x0e, 0xbf] };
pub const NV_ENC_H264_PROFILE_BASELINE_GUID: GUID =
    GUID { Data1: 0x0727bcaa, Data2: 0x78c4, Data3: 0x4c83, Data4: [0x8c, 0x2f, 0xef, 0x3d, 0xff, 0x26, 0x7c, 0x6a] };
