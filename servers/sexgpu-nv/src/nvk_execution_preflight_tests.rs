// SPDX-License-Identifier: GPL-3.0-only
#[test]
fn execution_preflight_uses_the_fixture_root_and_checks_the_exact_leaf() {
    use super as preflight;
    use sex_gpu_nv::{
        boot::Report,
        compute_owned::{COMMAND_BYTES, SLM_TPC_STRIDE},
        display_vram::{DisplayVram, HostVramEpoch},
        gr_channel_context::ChannelPlan,
        gr_context::PromoteEntry,
        gr_vm::{ExecutionMappings, MappedExtent, TABLE_PAGES},
        head_state::HeadModes,
        layout::FbLayout,
        native_compute::AddOneBuffer,
        pte::{Access, Aperture},
        rm::{StaticInfo, STATIC_INFO_SIZE},
        Dma,
    };
    const PAGE: usize = 4096;
    let fb = 8u64 << 30;
    let base = 0x2080000u64;
    let mut bytes = [0u8; STATIC_INFO_SIZE];
    bytes[840..844].copy_from_slice(&1u32.to_le_bytes());
    bytes[848..856].copy_from_slice(&base.to_le_bytes());
    bytes[856..864].copy_from_slice(&(base + 0x7fffff).to_le_bytes());
    bytes[848 + 29] = 1;
    bytes[848 + 28] = 1;
    bytes[1752..1760].copy_from_slice(&fb.to_le_bytes());
    bytes[2088..2096].copy_from_slice(&(base + 0x700000).to_le_bytes());
    let info = StaticInfo::parse(&bytes).unwrap();
    let report = Report {
        chipset: 0x174,
        fb_size: fb,
        init_done: true,
        vga_workspace_raw: Some(0),
        layout: FbLayout::compute(fb, None, 1 << 20, 36 << 20).unwrap(),
        ..Report::default()
    };
    let heads = HeadModes {
        ip_version: 0x04010000,
        present: 15,
        sleep: 15,
        snooze: 0,
        awake: 0,
    };
    let mut owner = DisplayVram::default();
    let mut epoch =
        unsafe { HostVramEpoch::establish(&mut owner, &info, &report, Some(true), heads, &[]) }
            .unwrap();
    let tables = epoch
        .reserve_gr_context((TABLE_PAGES * PAGE) as u64, PAGE as u64)
        .unwrap();
    let lease = epoch.reserve_copy_batch().unwrap();
    let extents = (0..8)
        .map(|_| epoch.reserve_gr_context(PAGE as u64, PAGE as u64).unwrap())
        .collect::<Vec<_>>();
    let context = ChannelPlan {
        spans: core::array::from_fn(|index| {
            let extent = extents[index].extent();
            assert!(lease.extent().end() <= extent.addr);
            MappedExtent {
                gpu_va: 0x0200_0000 + (index * PAGE) as u64,
                backing: extent.addr..extent.end(),
                access: Access::ReadWrite,
                aperture: Aperture::LocalVideo,
                privileged: true,
            }
        }),
        promotion: [PromoteEntry {
            gpu_physical: 0,
            gpu_virtual: 0,
            bytes: 0,
            physical_attr: 0,
            id: 0,
            initialize: false,
            nonmapped: false,
        }; 8],
        end_va: 0x0200_8000,
    };
    #[repr(align(8))]
    struct Arena([u8; COMMAND_BYTES + SLM_TPC_STRIDE]);
    let mut owned = Arena([0; COMMAND_BYTES + SLM_TPC_STRIDE]);
    let (buffer, _) = AddOneBuffer::allocate(Dma::new(&mut owned.0, 0x5100_0000), 1).unwrap();
    let issued = buffer.stage(&[0xc56f, 0xc7c0], 1).unwrap();
    let resources = [preflight::resource(&lease).unwrap()];
    let mappings = ExecutionMappings::build(
        &issued.plan,
        &issued.command,
        &issued.scratch,
        &context,
        &resources,
    )
    .unwrap();
    let mut tables_cpu = vec![0; PAGE * TABLE_PAGES];
    let image = mappings.stage(&mut tables_cpu, &tables).unwrap();
    let physical = lease.extent().addr;
    let expected = sex_gpu_nv::pte::copy_leaf(
        Aperture::LocalVideo,
        physical..physical + PAGE as u64,
        physical,
        Access::ReadOnly,
    )
    .unwrap();
    assert_eq!(preflight::verify_leaf(&image, &lease).unwrap(), expected);
    let offset = (preflight::VA / (1 << 21)) as usize * PAGE;
    let mut physical_readback = image.bytes().to_vec();
    assert_eq!(
        &physical_readback[offset..offset + 8],
        expected.to_le_bytes()
    );

    let actual_read = |address: u64, page: &mut [u8; PAGE]| {
        let offset = (address - tables.extent().addr) as usize;
        page.copy_from_slice(&physical_readback[offset..offset + PAGE]);
        Ok(())
    };
    image.verify_before_control(actual_read).unwrap();
    image.capture_after_control(actual_read).unwrap();
    physical_readback[offset] ^= 1;
    assert!(image
        .capture_after_control(|address, page| {
            let offset = (address - tables.extent().addr) as usize;
            page.copy_from_slice(&physical_readback[offset..offset + PAGE]);
            Ok(())
        })
        .is_err());

    let overlapping = [sex_gpu_nv::gr_vm::ExecutionResource::copy_vram(
        &lease,
        0..PAGE as u64,
        0x0200_0000,
        Access::ReadOnly,
    )
    .unwrap()];
    assert!(ExecutionMappings::build(
        &issued.plan,
        &issued.command,
        &issued.scratch,
        &context,
        &overlapping
    )
    .is_err());
}
