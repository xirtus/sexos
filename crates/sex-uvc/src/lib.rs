// SPDX-License-Identifier: GPL-3.0-only
//! USB Video Class (UVC 1.1 / 1.5) Protocol, Frame Engine & Fixture.
//!
//! Pure-Rust `#![no_std]`, `#![forbid(unsafe_code)]`.
//! Provides descriptor parsing, probe/commit negotiation, packet stream
//! reassembly, and integer BT.601 color decoding (YUY2/NV12/MJPEG).

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod control;
pub mod descriptors;
pub mod fixture;
pub mod isp_3a;
pub mod photobooth;
pub mod pixel;
pub mod stream;
pub mod uvc15_pipeline;
pub mod virtual_cam;

pub use control::VideoProbeCommitControl;
pub use descriptors::{parse_descriptors, FormatDescriptor, FormatKind, FrameDescriptor, UvcDeviceDescriptors};
pub use fixture::{SyntheticUvcDevice, WireMessage};
pub use isp_3a::{
    ExposureAdvice, Isp3aConfig, Isp3aController, IspError, IspFrameReport, PrivacyShutterMode,
    WhiteBalanceGains,
};
pub use photobooth::{apply_filter, compose_burst_contact_sheet, render_effects_grid, Filter};
pub use pixel::{decode_frame, nv12_to_argb, yuy2_to_argb};
pub use stream::{CompleteFrame, UvcPayloadHeader, UvcStreamAssembler};
pub use uvc15_pipeline::{
    nv12_to_rgba8, yuv_to_rgba8, yuy2_to_rgba8, AssembledFrame, AssemblerStats, ColorMatrix,
    UvcFrameAssembler, UvcPacketHeader, UvcPipelineError, UvcPixelFormat, UvcScr,
};
pub use virtual_cam::{
    rgba_to_argb, rgba_to_nv12, rgba_to_yuy2, VirtualCamError, VirtualCamFormat, VirtualCamHeader,
    VirtualCamRing, VirtualCamSource, VIRTUAL_CAM_NAME,
};
