// Host-only test harness for the no_std protocol. Run with:
// rustc --edition=2021 --test scripts/tests/nvidia_desktop_strip.rs -o /tmp/nvidia-desktop-strip-test && /tmp/nvidia-desktop-strip-test
mod nvidia_gpu {
    pub const GPU_PD: u32 = 53;
}
#[path = "../../crates/sex-pdx/src/memory_region.rs"]
mod memory_region;
#[path = "../../crates/sex-pdx/src/nvidia_desktop_strip.rs"]
mod nvidia_desktop_strip;

#[test]
fn gpu_pixel_grant_is_read_only_and_cpu_only() {
    use memory_region::{
        resolve_view, RegionError, RegionGrant, ViewRequest, DMA_ADDRESS, QUERY_VIEW, READ, WRITE,
    };
    let gpu_data = RegionGrant {
        region_id: nvidia_desktop_strip::DATA_REGION_ID,
        virtual_base: 0x2000,
        length: nvidia_desktop_strip::DATA_BYTES,
        rights: QUERY_VIEW | READ,
        dma_base: None,
        peer_pd: Some(nvidia_desktop_strip::DISPLAY_PD),
    };
    let request = |rights| ViewRequest {
        offset: 0,
        length: 4096,
        rights,
    };
    assert!(resolve_view(Some(&gpu_data), request(QUERY_VIEW | READ)).is_ok());
    assert_eq!(
        resolve_view(Some(&gpu_data), request(QUERY_VIEW | READ | WRITE)),
        Err(RegionError::PermissionDenied)
    );
    assert_eq!(
        resolve_view(Some(&gpu_data), request(QUERY_VIEW | READ | DMA_ADDRESS)),
        Err(RegionError::PermissionDenied)
    );
}
