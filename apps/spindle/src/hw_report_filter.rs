// SPDX-License-Identifier: GPL-3.0-only
/// Tags of the lines that say what hardware was found and how its driver got on.
const TAGS: &[&[u8]] = &[
    b"[hw.", b"[kernel.vmd.", b"[kernel.pci.nvme.found]", b"[gpu.", b"[iommu.enabled]", b"[iommu.absent]",
    b"[sexgpu-nv.idle]", b"[nvidia.gpu]", b"[nvidia.gsp.ready]", b"[nvidia.gsp.failed]",
    b"[nvidia.rm.device]", b"[nvidia.rm.display]", b"[nvidia.rm.ready]", b"[nvidia.rm.failed]",
    b"[display.intel", b"[sexdrive.nvme.drive]", b"[sexdrive.nvme.namespace", b"[sexdrive.nvme.refused]",
    b"[sexdrive.nvme.reprovision.err]", b"[sexdrive.nvme.irq", b"[device.irq.", b"[sexdrive.nvme2.", b"[sexdrive.raid.serve]",
    b"[sexdrive.disk.", b"[sexdrive.ahci.", b"[wifi.chip", b"[wifi.firmware]", b"[wifi.alive]", b"[wifi.ready]",
    b"[wifi.failed]", b"[wifi.lease.bad]", b"[wifi.link.up]", b"[bell.hda.ready]", b"[bell.hda.codec]",
    // Only the few lines per service that say how it got on: `hw` shows the newest 160,
    // so a chatty prefix (every page fault, every packet) pushes the drives out.
    b"[sexnet.nic.", b"[sexnet.phase", b"[sexnet.wifi.", b"[sexnet.irq", b"[sexnet.usb.link", b"[net.dhcp.lease]",
    b"fault.kill", b"[service.restarted]", b"[service.stack.overflow]", b"[usb.host.controller.found]", b"[sexusb.device]",
    b"[sexusb.device.refused]", b"[sexusb.device.fail]", b"[sexacpi.ready]", b"[sexacpi.tables]", b"[sexacpi.start",
    b"[sexacpi.ec]", b"[sexacpi.ec.error", b"[sexacpi.touchpad", b"[sexacpi.aml.", b"[sexacpi.awcc", b"[sexacpi.fadt.refused", b"[sexacpi.window.refused",
    b"[crash.record]", b"[files.fs.foreign]", b"[files.media.", b"[kernel.safe_start]",
    b"[kernel.ps2", b"[kernel.pci.xhci", b"[devmgr.lease", b"[ps2.port", b"[sexusb.controller", b"[iommu.boot_options]", b"[spindle.autorun", b"[spindle.tether.",
    b"[timer.source]", b"[shell.boot.windows]",
    b"[kernel.cap.class.", b"[kernel.pci.class.", b"[sexinput.touchpad", b"[sexinput.i2c", b"[touchpad.",
];

/// Whether `line` is a hardware line: one of `TAGS`, at its start or after a prefix.
pub fn is_hardware(line: &[u8]) -> bool {
    let start = line.iter().position(|&b| b == b'[').unwrap_or(line.len());
    let line = &line[start..];
    TAGS.iter().any(|t| line.starts_with(t))
}

#[cfg(test)]
mod tests {
    use super::is_hardware;

    #[test]
    fn retains_nvidia_outcomes_and_power_receipts_independently() {
        for line in [
            &b"[nvidia.gsp.ready] chipset=0x174 vram_mib=8192"[..],
            b"[nvidia.rm.display] status=0xffffffff",
            b"[nvidia.rm.ready] other_events=0",
            b"[nvidia.gsp.failed] step=chip reason=reads_all_ones",
            b"[nvidia.rm.failed] step=device",
            b"[sexgpu-nv.idle] gpu=none",
            b"[gpu.wake] phase=bridge",
            b"[gpu.power] at=01:00.0 action=on ok=0 reason=no_answer",
        ] {
            assert!(is_hardware(line), "{line:?}");
        }
    }

    #[test]
    fn excludes_progress_and_spindle_echoes() {
        for line in [
            &b"[nvidia.gsp] step=progress"[..],
            b"[spindle.hw] [nvidia.gsp.ready] chipset=0x174",
            b"[nvidia.rm.readyish] other_events=0",
        ] {
            assert!(!is_hardware(line), "{line:?}");
        }
    }
}
