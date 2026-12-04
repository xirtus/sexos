// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

//! VirtIO 1.2 MMIO Transport & Split Virtqueue Engine for `aarch64`
//! (`QEMU virt` & Apple Virtualization).
//!
//! Pure `no_std` + `alloc`, zero external crate dependencies, pure integer math,
//! and strict `#![forbid(unsafe_code)]`.
//!
//! Implements:
//! - VirtIO MMIO v2 register map, header validation, and §3.1.1 initialization
//!   state machine (`Reset -> Acknowledge -> Driver -> FeaturesOk -> DriverOk | Failed`),
//!   enforcing `VIRTIO_F_VERSION_1` (bit 32).
//! - Split Virtqueue (`SplitVirtqueue`, `VirtqDesc`) with power-of-two queue sizes
//!   (`8..=1024`), descriptor free-list allocator, chained buffer submission,
//!   device completion consumption, and strict descriptor cycle & bounds guards.
//! - Device command builders for VirtIO-Blk, VirtIO-Net, and VirtIO-GPU 2D.

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

// ============================================================================
// VirtIO MMIO v2 Constants & Register Offsets (VirtIO 1.2 §4.2.2)
// ============================================================================

/// Little-endian `"virt"` magic value required at MMIO offset `0x000`.
pub const VIRTIO_MMIO_MAGIC: u32 = 0x7472_6976;

/// VirtIO 1.2 modern MMIO transport version (`2`). Legacy MMIO (`1`) is rejected.
pub const VIRTIO_MMIO_VERSION_MODERN: u32 = 2;

/// QEMU `virt` machine default MMIO transport base address on `aarch64`.
pub const QEMU_VIRT_MMIO_BASE: u64 = 0x0A00_0000;
/// QEMU `virt` MMIO slot stride (`512` bytes per slot).
pub const QEMU_VIRT_MMIO_STRIDE: u64 = 0x0200;
/// Number of VirtIO MMIO slots on QEMU `virt`.
pub const QEMU_VIRT_MMIO_SLOTS: usize = 32;
/// Base GIC SPI INTID for QEMU `virt` VirtIO MMIO slots (SPI 16 -> INTID 48).
pub const QEMU_VIRT_MMIO_IRQ_BASE: u32 = 48;

// MMIO Register Offsets (all 32-bit little-endian registers).
pub const REG_MAGIC_VALUE: u32 = 0x000;
pub const REG_VERSION: u32 = 0x004;
pub const REG_DEVICE_ID: u32 = 0x008;
pub const REG_VENDOR_ID: u32 = 0x00C;
pub const REG_DEVICE_FEATURES: u32 = 0x010;
pub const REG_DEVICE_FEATURES_SEL: u32 = 0x014;
pub const REG_DRIVER_FEATURES: u32 = 0x020;
pub const REG_DRIVER_FEATURES_SEL: u32 = 0x024;
pub const REG_QUEUE_SEL: u32 = 0x030;
pub const REG_QUEUE_NUM_MAX: u32 = 0x034;
pub const REG_QUEUE_NUM: u32 = 0x038;
pub const REG_QUEUE_READY: u32 = 0x044;
pub const REG_QUEUE_NOTIFY: u32 = 0x050;
pub const REG_INTERRUPT_STATUS: u32 = 0x060;
pub const REG_INTERRUPT_ACK: u32 = 0x064;
pub const REG_STATUS: u32 = 0x070;
pub const REG_QUEUE_DESC_LOW: u32 = 0x080;
pub const REG_QUEUE_DESC_HIGH: u32 = 0x084;
pub const REG_QUEUE_DRIVER_LOW: u32 = 0x090;
pub const REG_QUEUE_DRIVER_HIGH: u32 = 0x094;
pub const REG_QUEUE_DEVICE_LOW: u32 = 0x0A0;
pub const REG_QUEUE_DEVICE_HIGH: u32 = 0x0A4;
pub const REG_CONFIG_GENERATION: u32 = 0x0FC;
pub const REG_CONFIG_BASE: u32 = 0x100;

// VirtIO 1.2 Device Status Bits (§2.1).
pub const STATUS_ACKNOWLEDGE: u32 = 0x01;
pub const STATUS_DRIVER: u32 = 0x02;
pub const STATUS_DRIVER_OK: u32 = 0x04;
pub const STATUS_FEATURES_OK: u32 = 0x08;
pub const STATUS_DEVICE_NEEDS_RESET: u32 = 0x40;
pub const STATUS_FAILED: u32 = 0x80;

// VirtIO 1.2 Interrupt Status Bits (§4.2.2).
pub const IRQ_USED_BUFFER_NOTIFICATION: u32 = 0x01;
pub const IRQ_CONFIG_CHANGE_NOTIFICATION: u32 = 0x02;

// VirtIO 1.2 Reserved Transport Feature Bits (§6).
pub const VIRTIO_F_RING_INDIRECT_DESC: u64 = 1u64 << 28;
pub const VIRTIO_F_RING_EVENT_IDX: u64 = 1u64 << 29;
/// Mandatory VirtIO 1.0+ compliance feature bit (bit 32).
pub const VIRTIO_F_VERSION_1: u64 = 1u64 << 32;
pub const VIRTIO_F_ACCESS_PLATFORM: u64 = 1u64 << 33;
pub const VIRTIO_F_RING_PACKED: u64 = 1u64 << 34;

// Split Virtqueue Descriptor Flags (§2.7.5).
/// Marks a buffer as continuing via the `next` field.
pub const VRING_DESC_F_NEXT: u16 = 0x0001;
/// Marks a buffer as device write-only (otherwise device read-only).
pub const VRING_DESC_F_WRITE: u16 = 0x0002;
/// Marks a buffer as containing a list of indirect buffer descriptors.
pub const VRING_DESC_F_INDIRECT: u16 = 0x0004;

/// Minimum supported Split Virtqueue size (power of two).
pub const MIN_QUEUE_SIZE: u16 = 8;
/// Maximum supported Split Virtqueue size (power of two).
pub const MAX_QUEUE_SIZE: u16 = 1024;

// ============================================================================
// Error Types
// ============================================================================

/// Errors returned by VirtIO MMIO transport, Split Virtqueue, and command builders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtioError {
    /// MMIO magic register did not equal `VIRTIO_MMIO_MAGIC` (`0x7472_6976`).
    InvalidMagic(u32),
    /// MMIO version register did not equal `VIRTIO_MMIO_VERSION_MODERN` (`2`).
    UnsupportedVersion(u32),
    /// MMIO slot has `DeviceID == 0` (no device attached).
    EmptySlot,
    /// MMIO slot reported an unknown or unsupported VirtIO device ID.
    UnsupportedDeviceId(u32),
    /// Operation attempted in an invalid §3.1.1 initialization state.
    InvalidStateTransition {
        current: VirtioInitState,
        expected: VirtioInitState,
    },
    /// Device did not advertise mandatory `VIRTIO_F_VERSION_1` (bit 32).
    MissingVersion1Feature,
    /// Device did not advertise one or more driver-required feature bits.
    MissingRequiredFeatures { required: u64, offered: u64 },
    /// Device cleared `STATUS_FEATURES_OK` on status read-back (§3.1.1 step 5).
    FeaturesNotAccepted,
    /// Device reported `STATUS_DEVICE_NEEDS_RESET` or `STATUS_FAILED`.
    DeviceFaulted(u32),
    /// Queue size is not a power of two or outside `8..=1024`.
    InvalidQueueSize(u16),
    /// Requested queue size exceeds the device's `QueueNumMax` register.
    QueueSizeExceedsDeviceMax { requested: u16, device_max: u16 },
    /// Device reported `QueueNumMax == 0` (queue unavailable).
    QueueUnavailable(u32),
    /// Queue is already marked ready in the MMIO transport.
    QueueAlreadyReady(u32),
    /// Queue ring physical address is not properly aligned per VirtIO 1.2 §2.7.
    UnalignedQueueAddress { addr: u64, required_align: u64 },
    /// Submission contained zero buffers.
    EmptyChain,
    /// Buffer had length `0` or address + length overflowed `u64`.
    InvalidBufferBounds,
    /// Not enough free descriptors remain in the Split Virtqueue.
    QueueFull { needed: usize, available: usize },
    /// Descriptor index is `>= queue_size`.
    DescriptorOutOfBounds(u16),
    /// Descriptor chain contains a cycle (malicious or buggy hypervisor).
    DescriptorCycleDetected(u16),
    /// Descriptor chain exceeded `queue_size` entries.
    DescriptorChainTooLong,
    /// Indirect descriptors are disabled/unsupported on this queue path.
    UnsupportedIndirectDescriptor(u16),
    /// Used ring cannot accept another completion without overwriting unread entries.
    UsedRingFull,
    /// Used ring completion referenced a head descriptor that is not in-flight.
    UnknownCompletionHead(u16),
    /// A completion for this head is already in the used ring and not yet consumed.
    DuplicateCompletion(u16),
    /// Invalid device-specific command parameter (e.g. zero sectors or zero dimensions).
    InvalidCommandParameter,
}

// ============================================================================
// VirtIO Device IDs & MMIO Header
// ============================================================================

/// Supported VirtIO 1.2 device IDs (§5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum VirtioDeviceId {
    Net = 1,
    Block = 2,
    Console = 3,
    Rng = 4,
    Gpu = 16,
    Input = 18,
    Sound = 25,
}

impl VirtioDeviceId {
    /// Decode a raw 32-bit `DeviceID` MMIO register value.
    pub const fn from_u32(raw: u32) -> Result<Self, VirtioError> {
        match raw {
            0 => Err(VirtioError::EmptySlot),
            1 => Ok(Self::Net),
            2 => Ok(Self::Block),
            3 => Ok(Self::Console),
            4 => Ok(Self::Rng),
            16 => Ok(Self::Gpu),
            18 => Ok(Self::Input),
            25 => Ok(Self::Sound),
            other => Err(VirtioError::UnsupportedDeviceId(other)),
        }
    }

    /// Return the VirtIO 1.2 numeric device ID.
    pub const fn as_u32(self) -> u32 {
        self as u32
    }
}

/// Safe register I/O abstraction over a 32-bit little-endian MMIO aperture.
///
/// Platform code implements this trait over mapped `aarch64` MMIO regions;
/// unit tests implement it over an in-memory mock transport.
pub trait MmioBus {
    /// Read a 32-bit little-endian register at byte offset `offset`.
    fn read32(&self, offset: u32) -> u32;
    /// Write a 32-bit little-endian register at byte offset `offset`.
    fn write32(&mut self, offset: u32, value: u32);
}

/// Validated VirtIO MMIO v2 device header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioMmioHeader {
    pub base_addr: u64,
    pub magic: u32,
    pub version: u32,
    pub device_id: VirtioDeviceId,
    pub vendor_id: u32,
    pub config_generation: u32,
}

impl VirtioMmioHeader {
    /// Validate raw header fields read from an MMIO slot.
    pub const fn parse(
        base_addr: u64,
        magic: u32,
        version: u32,
        raw_device_id: u32,
        vendor_id: u32,
        config_generation: u32,
    ) -> Result<Self, VirtioError> {
        if magic != VIRTIO_MMIO_MAGIC {
            return Err(VirtioError::InvalidMagic(magic));
        }
        if version != VIRTIO_MMIO_VERSION_MODERN {
            return Err(VirtioError::UnsupportedVersion(version));
        }
        let device_id = match VirtioDeviceId::from_u32(raw_device_id) {
            Ok(id) => id,
            Err(e) => return Err(e),
        };
        Ok(Self {
            base_addr,
            magic,
            version,
            device_id,
            vendor_id,
            config_generation,
        })
    }

    /// Probe and validate a VirtIO MMIO v2 header via an [`MmioBus`].
    pub fn probe<B: MmioBus>(bus: &B, base_addr: u64) -> Result<Self, VirtioError> {
        let magic = bus.read32(REG_MAGIC_VALUE);
        let version = bus.read32(REG_VERSION);
        let raw_device_id = bus.read32(REG_DEVICE_ID);
        let vendor_id = bus.read32(REG_VENDOR_ID);
        let config_generation = bus.read32(REG_CONFIG_GENERATION);
        Self::parse(
            base_addr,
            magic,
            version,
            raw_device_id,
            vendor_id,
            config_generation,
        )
    }

    /// Compute the MMIO slot base address for QEMU `virt` slot index `0..32`.
    pub const fn qemu_virt_slot_addr(slot: usize) -> Option<u64> {
        if slot < QEMU_VIRT_MMIO_SLOTS {
            Some(QEMU_VIRT_MMIO_BASE + (slot as u64) * QEMU_VIRT_MMIO_STRIDE)
        } else {
            None
        }
    }

    /// Compute the GIC INTID for QEMU `virt` slot index `0..32`.
    pub const fn qemu_virt_slot_irq(slot: usize) -> Option<u32> {
        if slot < QEMU_VIRT_MMIO_SLOTS {
            Some(QEMU_VIRT_MMIO_IRQ_BASE + (slot as u32))
        } else {
            None
        }
    }
}

// ============================================================================
// VirtIO 1.2 §3.1.1 Initialization State Machine
// ============================================================================

/// VirtIO 1.2 §3.1.1 device initialization lifecycle states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtioInitState {
    Reset,
    Acknowledge,
    Driver,
    FeaturesOk,
    DriverOk,
    Failed,
}

/// Physical guest addresses for Split Virtqueue rings (VirtIO 1.2 §2.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtqPhysicalAddrs {
    /// Descriptor table physical address (16-byte aligned).
    pub desc_addr: u64,
    /// Available (driver) ring physical address (2-byte aligned).
    pub driver_addr: u64,
    /// Used (device) ring physical address (4-byte aligned).
    pub device_addr: u64,
}

impl VirtqPhysicalAddrs {
    /// Validate VirtIO 1.2 §2.7 alignment requirements for Split Virtqueue rings.
    pub const fn validate(&self) -> Result<(), VirtioError> {
        if self.desc_addr == 0 || (self.desc_addr & 0xF) != 0 {
            return Err(VirtioError::UnalignedQueueAddress {
                addr: self.desc_addr,
                required_align: 16,
            });
        }
        if self.driver_addr == 0 || (self.driver_addr & 0x1) != 0 {
            return Err(VirtioError::UnalignedQueueAddress {
                addr: self.driver_addr,
                required_align: 2,
            });
        }
        if self.device_addr == 0 || (self.device_addr & 0x3) != 0 {
            return Err(VirtioError::UnalignedQueueAddress {
                addr: self.device_addr,
                required_align: 4,
            });
        }
        Ok(())
    }
}

/// Recorded configuration for an active virtqueue on a VirtIO MMIO device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfiguredQueue {
    pub queue_index: u32,
    pub queue_size: u16,
    pub addrs: VirtqPhysicalAddrs,
}

/// VirtIO 1.2 MMIO v2 transport driver enforcing the §3.1.1 state machine.
#[derive(Debug, Clone)]
pub struct VirtioMmioTransport {
    header: VirtioMmioHeader,
    state: VirtioInitState,
    status_bits: u32,
    device_features: u64,
    negotiated_features: u64,
    configured_queues: Vec<ConfiguredQueue>,
}

impl VirtioMmioTransport {
    /// Probe the MMIO aperture and reset the device into [`VirtioInitState::Reset`].
    pub fn probe_and_reset<B: MmioBus>(bus: &mut B, base_addr: u64) -> Result<Self, VirtioError> {
        let header = VirtioMmioHeader::probe(bus, base_addr)?;
        bus.write32(REG_STATUS, 0);
        Ok(Self {
            header,
            state: VirtioInitState::Reset,
            status_bits: 0,
            device_features: 0,
            negotiated_features: 0,
            configured_queues: Vec::new(),
        })
    }

    /// Return the validated MMIO header.
    pub const fn header(&self) -> VirtioMmioHeader {
        self.header
    }

    /// Return the current §3.1.1 initialization state.
    pub const fn state(&self) -> VirtioInitState {
        self.state
    }

    /// Return the last status bitmask written by the driver.
    pub const fn status_bits(&self) -> u32 {
        self.status_bits
    }

    /// Return the full 64-bit feature mask advertised by the device.
    pub const fn device_features(&self) -> u64 {
        self.device_features
    }

    /// Return the 64-bit feature mask negotiated with the device.
    pub const fn negotiated_features(&self) -> u64 {
        self.negotiated_features
    }

    /// Return configured queues.
    pub fn configured_queues(&self) -> &[ConfiguredQueue] {
        &self.configured_queues
    }

    /// Step 1 (§3.1.1): Reset the device back to `Reset`.
    pub fn reset<B: MmioBus>(&mut self, bus: &mut B) {
        bus.write32(REG_STATUS, 0);
        self.status_bits = 0;
        self.device_features = 0;
        self.negotiated_features = 0;
        self.configured_queues.clear();
        self.state = VirtioInitState::Reset;
    }

    /// Step 2 (§3.1.1): Set `ACKNOWLEDGE` (`Reset -> Acknowledge`).
    pub fn acknowledge<B: MmioBus>(&mut self, bus: &mut B) -> Result<(), VirtioError> {
        if self.state != VirtioInitState::Reset {
            return Err(VirtioError::InvalidStateTransition {
                current: self.state,
                expected: VirtioInitState::Reset,
            });
        }
        self.status_bits = STATUS_ACKNOWLEDGE;
        bus.write32(REG_STATUS, self.status_bits);
        self.state = VirtioInitState::Acknowledge;
        Ok(())
    }

    /// Step 3 (§3.1.1): Set `DRIVER` (`Acknowledge -> Driver`).
    pub fn driver<B: MmioBus>(&mut self, bus: &mut B) -> Result<(), VirtioError> {
        if self.state != VirtioInitState::Acknowledge {
            return Err(VirtioError::InvalidStateTransition {
                current: self.state,
                expected: VirtioInitState::Acknowledge,
            });
        }
        self.status_bits |= STATUS_DRIVER;
        bus.write32(REG_STATUS, self.status_bits);
        self.state = VirtioInitState::Driver;
        Ok(())
    }

    /// Steps 4-6 (§3.1.1): Read 64-bit device features, enforce `VIRTIO_F_VERSION_1`
    /// (bit 32) and `required_features`, write negotiated driver features, set
    /// `FEATURES_OK`, and re-read `Status` to confirm device acceptance.
    ///
    /// Transitions `Driver -> FeaturesOk` on success, or `Driver -> Failed` on rejection.
    pub fn negotiate_features<B: MmioBus>(
        &mut self,
        bus: &mut B,
        desired_features: u64,
        required_features: u64,
    ) -> Result<u64, VirtioError> {
        if self.state != VirtioInitState::Driver {
            return Err(VirtioError::InvalidStateTransition {
                current: self.state,
                expected: VirtioInitState::Driver,
            });
        }

        // Read low 32 bits (selector 0) and high 32 bits (selector 1).
        bus.write32(REG_DEVICE_FEATURES_SEL, 0);
        let feat_lo = bus.read32(REG_DEVICE_FEATURES) as u64;
        bus.write32(REG_DEVICE_FEATURES_SEL, 1);
        let feat_hi = bus.read32(REG_DEVICE_FEATURES) as u64;
        let offered = feat_lo | (feat_hi << 32);
        self.device_features = offered;

        // VirtIO 1.2 §6.1: VIRTIO_F_VERSION_1 (bit 32) is mandatory.
        if (offered & VIRTIO_F_VERSION_1) == 0 {
            self.fail(bus);
            return Err(VirtioError::MissingVersion1Feature);
        }

        // Verify all driver-required features are offered by the device.
        let required = required_features | VIRTIO_F_VERSION_1;
        if (offered & required) != required {
            self.fail(bus);
            return Err(VirtioError::MissingRequiredFeatures { required, offered });
        }

        let accepted = offered & (desired_features | required);
        bus.write32(REG_DRIVER_FEATURES_SEL, 0);
        bus.write32(REG_DRIVER_FEATURES, accepted as u32);
        bus.write32(REG_DRIVER_FEATURES_SEL, 1);
        bus.write32(REG_DRIVER_FEATURES, (accepted >> 32) as u32);

        // Set FEATURES_OK and re-read status per §3.1.1 step 5.
        self.status_bits |= STATUS_FEATURES_OK;
        bus.write32(REG_STATUS, self.status_bits);

        let readback = bus.read32(REG_STATUS);
        if (readback & STATUS_FEATURES_OK) == 0 {
            self.fail(bus);
            return Err(VirtioError::FeaturesNotAccepted);
        }

        self.negotiated_features = accepted;
        self.state = VirtioInitState::FeaturesOk;
        Ok(accepted)
    }

    /// Step 7 (§3.1.1 & §4.2.3.2): Configure a Split Virtqueue while in `FeaturesOk`.
    pub fn setup_queue<B: MmioBus>(
        &mut self,
        bus: &mut B,
        queue_index: u32,
        queue_size: u16,
        addrs: VirtqPhysicalAddrs,
    ) -> Result<(), VirtioError> {
        if self.state != VirtioInitState::FeaturesOk {
            return Err(VirtioError::InvalidStateTransition {
                current: self.state,
                expected: VirtioInitState::FeaturesOk,
            });
        }
        validate_queue_size(queue_size)?;
        addrs.validate()?;

        bus.write32(REG_QUEUE_SEL, queue_index);
        if bus.read32(REG_QUEUE_READY) != 0 {
            return Err(VirtioError::QueueAlreadyReady(queue_index));
        }

        let max_num = bus.read32(REG_QUEUE_NUM_MAX);
        if max_num == 0 {
            return Err(VirtioError::QueueUnavailable(queue_index));
        }
        let max_u16 = if max_num > u16::MAX as u32 {
            u16::MAX
        } else {
            max_num as u16
        };
        if queue_size > max_u16 {
            return Err(VirtioError::QueueSizeExceedsDeviceMax {
                requested: queue_size,
                device_max: max_u16,
            });
        }

        bus.write32(REG_QUEUE_NUM, queue_size as u32);
        bus.write32(REG_QUEUE_DESC_LOW, addrs.desc_addr as u32);
        bus.write32(REG_QUEUE_DESC_HIGH, (addrs.desc_addr >> 32) as u32);
        bus.write32(REG_QUEUE_DRIVER_LOW, addrs.driver_addr as u32);
        bus.write32(REG_QUEUE_DRIVER_HIGH, (addrs.driver_addr >> 32) as u32);
        bus.write32(REG_QUEUE_DEVICE_LOW, addrs.device_addr as u32);
        bus.write32(REG_QUEUE_DEVICE_HIGH, (addrs.device_addr >> 32) as u32);
        bus.write32(REG_QUEUE_READY, 1);

        self.configured_queues.push(ConfiguredQueue {
            queue_index,
            queue_size,
            addrs,
        });
        Ok(())
    }

    /// Step 8 (§3.1.1): Set `DRIVER_OK` (`FeaturesOk -> DriverOk`), making the device live.
    pub fn driver_ok<B: MmioBus>(&mut self, bus: &mut B) -> Result<(), VirtioError> {
        if self.state != VirtioInitState::FeaturesOk {
            return Err(VirtioError::InvalidStateTransition {
                current: self.state,
                expected: VirtioInitState::FeaturesOk,
            });
        }
        let current_hw = bus.read32(REG_STATUS);
        if (current_hw & (STATUS_DEVICE_NEEDS_RESET | STATUS_FAILED)) != 0 {
            self.fail(bus);
            return Err(VirtioError::DeviceFaulted(current_hw));
        }

        self.status_bits |= STATUS_DRIVER_OK;
        bus.write32(REG_STATUS, self.status_bits);
        self.state = VirtioInitState::DriverOk;
        Ok(())
    }

    /// Mark the device `FAILED` (§3.1.1) and write `STATUS_FAILED` to the MMIO register.
    pub fn fail<B: MmioBus>(&mut self, bus: &mut B) {
        self.status_bits |= STATUS_FAILED;
        bus.write32(REG_STATUS, self.status_bits);
        self.state = VirtioInitState::Failed;
    }

    /// Notify the device that new buffers are available on `queue_index`.
    pub fn notify_queue<B: MmioBus>(
        &self,
        bus: &mut B,
        queue_index: u32,
    ) -> Result<(), VirtioError> {
        if self.state != VirtioInitState::DriverOk {
            return Err(VirtioError::InvalidStateTransition {
                current: self.state,
                expected: VirtioInitState::DriverOk,
            });
        }
        bus.write32(REG_QUEUE_NOTIFY, queue_index);
        Ok(())
    }

    /// Read and acknowledge pending MMIO interrupts. Returns the raw interrupt status bits.
    pub fn ack_interrupt<B: MmioBus>(&self, bus: &mut B) -> u32 {
        let irq_status = bus.read32(REG_INTERRUPT_STATUS);
        if irq_status != 0 {
            bus.write32(REG_INTERRUPT_ACK, irq_status);
        }
        irq_status
    }
}

// ============================================================================
// Split Virtqueue Engine (VirtIO 1.2 §2.7)
// ============================================================================

/// Validate that `queue_size` is a power of two in `8..=1024`.
pub const fn validate_queue_size(queue_size: u16) -> Result<(), VirtioError> {
    if queue_size < MIN_QUEUE_SIZE || queue_size > MAX_QUEUE_SIZE || !queue_size.is_power_of_two() {
        return Err(VirtioError::InvalidQueueSize(queue_size));
    }
    Ok(())
}

/// VirtIO 1.2 §2.7.5 Split Virtqueue descriptor (16 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VirtqDesc {
    /// Guest physical address of the buffer.
    pub addr: u64,
    /// Length of the buffer in bytes.
    pub len: u32,
    /// Descriptor flags (`VRING_DESC_F_NEXT`, `VRING_DESC_F_WRITE`, `VRING_DESC_F_INDIRECT`).
    pub flags: u16,
    /// Next descriptor index if `VRING_DESC_F_NEXT` is set.
    pub next: u16,
}

impl VirtqDesc {
    /// True if this descriptor chains to `self.next`.
    pub const fn has_next(self) -> bool {
        (self.flags & VRING_DESC_F_NEXT) != 0
    }

    /// True if this buffer is device-writable (driver-readable).
    pub const fn is_device_writable(self) -> bool {
        (self.flags & VRING_DESC_F_WRITE) != 0
    }

    /// True if this descriptor references an indirect descriptor table.
    pub const fn is_indirect(self) -> bool {
        (self.flags & VRING_DESC_F_INDIRECT) != 0
    }

    /// Serialize to 16 little-endian bytes matching the VirtIO 1.2 wire layout.
    pub const fn to_le_bytes(self) -> [u8; 16] {
        let a = self.addr.to_le_bytes();
        let l = self.len.to_le_bytes();
        let f = self.flags.to_le_bytes();
        let n = self.next.to_le_bytes();
        [
            a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], l[0], l[1], l[2], l[3], f[0], f[1],
            n[0], n[1],
        ]
    }
}

/// Buffer specification passed to [`SplitVirtqueue::submit_chain`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtqBuffer {
    /// Guest physical address of the buffer.
    pub addr: u64,
    /// Buffer length in bytes (must be non-zero).
    pub len: u32,
    /// `true` if the device writes to this buffer (`VRING_DESC_F_WRITE`);
    /// `false` if the device reads from this buffer.
    pub device_writable: bool,
}

/// VirtIO 1.2 §2.7.8 Split Virtqueue used ring element (8 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VirtqUsedElem {
    /// Head descriptor index of the completed chain.
    pub id: u32,
    /// Total bytes written by the device into the descriptor chain.
    pub len: u32,
}

/// Pure-safe Split Virtqueue engine with free-list allocator and strict cycle/bounds guards.
#[derive(Debug, Clone)]
pub struct SplitVirtqueue {
    queue_size: u16,
    queue_mask: u16,
    desc: Vec<VirtqDesc>,
    avail_flags: u16,
    avail_idx: u16,
    avail_ring: Vec<u16>,
    used_flags: u16,
    used_idx: u16,
    used_ring: Vec<VirtqUsedElem>,
    last_used_idx: u16,
    free_head: Option<u16>,
    num_free: u16,
    in_use: Vec<bool>,
    in_flight_heads: Vec<bool>,
    /// Heads whose completion is published in the used ring but not yet popped.
    completed_heads: Vec<bool>,
}

impl SplitVirtqueue {
    /// Construct a new Split Virtqueue with power-of-two size in `8..=1024`.
    pub fn new(queue_size: u16) -> Result<Self, VirtioError> {
        validate_queue_size(queue_size)?;
        let n = queue_size as usize;

        let mut desc = vec![VirtqDesc::default(); n];
        // Initialize intrusive free-list: 0 -> 1 -> ... -> (n - 1).
        for (i, d) in desc.iter_mut().enumerate() {
            if i + 1 < n {
                d.next = (i + 1) as u16;
            } else {
                d.next = u16::MAX;
            }
        }

        Ok(Self {
            queue_size,
            queue_mask: queue_size - 1,
            desc,
            avail_flags: 0,
            avail_idx: 0,
            avail_ring: vec![0u16; n],
            used_flags: 0,
            used_idx: 0,
            used_ring: vec![VirtqUsedElem::default(); n],
            last_used_idx: 0,
            free_head: Some(0),
            num_free: queue_size,
            in_use: vec![false; n],
            in_flight_heads: vec![false; n],
            completed_heads: vec![false; n],
        })
    }

    /// Return the queue size (always a power of two in `8..=1024`).
    pub const fn queue_size(&self) -> u16 {
        self.queue_size
    }

    /// Return the number of free descriptors currently available.
    pub const fn num_free(&self) -> u16 {
        self.num_free
    }

    /// Return the current driver available ring index.
    pub const fn avail_idx(&self) -> u16 {
        self.avail_idx
    }

    /// Return the current device used ring index.
    pub const fn used_idx(&self) -> u16 {
        self.used_idx
    }

    /// Return the driver's last consumed used ring index.
    pub const fn last_used_idx(&self) -> u16 {
        self.last_used_idx
    }

    /// Return the available ring flags.
    pub const fn avail_flags(&self) -> u16 {
        self.avail_flags
    }

    /// Set the available ring flags (e.g. `VRING_AVAIL_F_NO_INTERRUPT`).
    pub fn set_avail_flags(&mut self, flags: u16) {
        self.avail_flags = flags;
    }

    /// Return the used ring flags.
    pub const fn used_flags(&self) -> u16 {
        self.used_flags
    }

    /// Return true if there are unconsumed completions in the used ring.
    pub const fn has_used(&self) -> bool {
        self.last_used_idx != self.used_idx
    }

    /// Inspect a descriptor by index.
    pub fn desc(&self, index: u16) -> Option<&VirtqDesc> {
        self.desc.get(index as usize)
    }

    /// Mutable access to a descriptor slot (for hypervisor simulation or fault injection).
    pub fn desc_mut(&mut self, index: u16) -> Option<&mut VirtqDesc> {
        self.desc.get_mut(index as usize)
    }

    /// Inspect the available ring slice.
    pub fn avail_ring(&self) -> &[u16] {
        &self.avail_ring
    }

    /// Inspect the used ring slice.
    pub fn used_ring(&self) -> &[VirtqUsedElem] {
        &self.used_ring
    }

    /// Pop a single descriptor index from the free-list.
    fn alloc_desc(&mut self) -> Option<u16> {
        let idx = self.free_head?;
        let next = self.desc[idx as usize].next;
        self.free_head = if next == u16::MAX { None } else { Some(next) };
        self.num_free = self.num_free.saturating_sub(1);
        self.in_use[idx as usize] = true;
        Some(idx)
    }

    /// Push a single descriptor index back onto the free-list.
    fn free_desc(&mut self, idx: u16) {
        let slot = idx as usize;
        self.in_use[slot] = false;
        self.desc[slot] = VirtqDesc {
            addr: 0,
            len: 0,
            flags: 0,
            next: self.free_head.unwrap_or(u16::MAX),
        };
        self.free_head = Some(idx);
        self.num_free = self.num_free.saturating_add(1);
    }

    /// Submit a chained sequence of buffers to the Split Virtqueue.
    ///
    /// Allocates `buffers.len()` descriptors, links them via `VRING_DESC_F_NEXT`,
    /// publishes the head index into the available ring, and returns the head index.
    pub fn submit_chain(&mut self, buffers: &[VirtqBuffer]) -> Result<u16, VirtioError> {
        if buffers.is_empty() {
            return Err(VirtioError::EmptyChain);
        }
        if buffers.len() > self.num_free as usize {
            return Err(VirtioError::QueueFull {
                needed: buffers.len(),
                available: self.num_free as usize,
            });
        }

        // Validate every buffer before mutating queue state (atomic rollback-free check).
        for buf in buffers {
            if buf.len == 0 || buf.addr.checked_add(buf.len as u64).is_none() {
                return Err(VirtioError::InvalidBufferBounds);
            }
        }

        let mut indices = Vec::with_capacity(buffers.len());
        for _ in 0..buffers.len() {
            let idx = self.alloc_desc().ok_or(VirtioError::QueueFull {
                needed: buffers.len(),
                available: self.num_free as usize,
            })?;
            indices.push(idx);
        }

        let last_pos = buffers.len() - 1;
        for (pos, (&idx, buf)) in indices.iter().zip(buffers.iter()).enumerate() {
            let mut flags = 0u16;
            if buf.device_writable {
                flags |= VRING_DESC_F_WRITE;
            }
            let next = if pos < last_pos {
                flags |= VRING_DESC_F_NEXT;
                indices[pos + 1]
            } else {
                0
            };
            self.desc[idx as usize] = VirtqDesc {
                addr: buf.addr,
                len: buf.len,
                flags,
                next,
            };
        }

        let head = indices[0];
        self.in_flight_heads[head as usize] = true;

        let ring_slot = (self.avail_idx & self.queue_mask) as usize;
        self.avail_ring[ring_slot] = head;
        self.avail_idx = self.avail_idx.wrapping_add(1);

        Ok(head)
    }

    /// Walk and strictly validate a descriptor chain starting at `head`.
    ///
    /// Guards against:
    /// - Out-of-bounds descriptor indices (`>= queue_size`),
    /// - Descriptor-chain cycles (using a zero-allocation 1024-bit visited bitmap),
    /// - Chains exceeding `queue_size` descriptors,
    /// - Unsupported indirect descriptors,
    /// - Zero-length buffers or `addr + len` `u64` overflow.
    ///
    /// Returns the chain length (number of descriptors) on success.
    pub fn validate_chain(&self, head: u16) -> Result<usize, VirtioError> {
        if head >= self.queue_size {
            return Err(VirtioError::DescriptorOutOfBounds(head));
        }

        // 16 * 64 = 1024 bits, matching MAX_QUEUE_SIZE without heap allocation.
        let mut visited = [0u64; 16];
        let mut cur = head;
        let mut count: usize = 0;

        loop {
            if cur >= self.queue_size {
                return Err(VirtioError::DescriptorOutOfBounds(cur));
            }
            if count >= self.queue_size as usize {
                return Err(VirtioError::DescriptorChainTooLong);
            }

            let word = (cur as usize) >> 6;
            let bit = 1u64 << ((cur as usize) & 63);
            if (visited[word] & bit) != 0 {
                return Err(VirtioError::DescriptorCycleDetected(cur));
            }
            visited[word] |= bit;
            count += 1;

            let d = self.desc[cur as usize];
            if d.is_indirect() {
                return Err(VirtioError::UnsupportedIndirectDescriptor(cur));
            }
            if d.len == 0 || d.addr.checked_add(d.len as u64).is_none() {
                return Err(VirtioError::InvalidBufferBounds);
            }

            if !d.has_next() {
                break;
            }
            cur = d.next;
        }

        Ok(count)
    }

    /// Record a device completion into the used ring for `head` with `bytes_written`.
    ///
    /// Validates `head`, in-flight status, descriptor chain integrity, and used-ring
    /// capacity before publishing.
    pub fn complete_chain(&mut self, head: u16, bytes_written: u32) -> Result<(), VirtioError> {
        if head >= self.queue_size {
            return Err(VirtioError::DescriptorOutOfBounds(head));
        }
        if !self.in_flight_heads[head as usize] {
            return Err(VirtioError::UnknownCompletionHead(head));
        }
        // A second completion would later free the head again after it has been
        // reused by a new request.
        if self.completed_heads[head as usize] {
            return Err(VirtioError::DuplicateCompletion(head));
        }
        self.validate_chain(head)?;

        let pending_used = self.used_idx.wrapping_sub(self.last_used_idx);
        if pending_used >= self.queue_size {
            return Err(VirtioError::UsedRingFull);
        }

        let slot = (self.used_idx & self.queue_mask) as usize;
        self.used_ring[slot] = VirtqUsedElem {
            id: head as u32,
            len: bytes_written,
        };
        self.used_idx = self.used_idx.wrapping_add(1);
        self.completed_heads[head as usize] = true;
        Ok(())
    }

    /// Push a raw used-ring entry directly (simulates an untrusted/buggy hypervisor
    /// writing to the device-owned used ring so `pop_used` guards can be verified).
    pub fn push_raw_used_elem(&mut self, elem: VirtqUsedElem) -> Result<(), VirtioError> {
        let pending_used = self.used_idx.wrapping_sub(self.last_used_idx);
        if pending_used >= self.queue_size {
            return Err(VirtioError::UsedRingFull);
        }
        let slot = (self.used_idx & self.queue_mask) as usize;
        self.used_ring[slot] = elem;
        self.used_idx = self.used_idx.wrapping_add(1);
        Ok(())
    }

    /// Consume the next completed entry from the used ring and recycle its descriptor chain.
    ///
    /// Strictly validates the completion head and entire descriptor chain (cycle & bounds
    /// guards) before mutating the free-list.
    pub fn pop_used(&mut self) -> Result<Option<VirtqUsedElem>, VirtioError> {
        if self.last_used_idx == self.used_idx {
            return Ok(None);
        }

        let slot = (self.last_used_idx & self.queue_mask) as usize;
        let elem = self.used_ring[slot];

        if elem.id >= self.queue_size as u32 {
            let truncated = if elem.id > u16::MAX as u32 {
                u16::MAX
            } else {
                elem.id as u16
            };
            return Err(VirtioError::DescriptorOutOfBounds(truncated));
        }
        let head = elem.id as u16;
        if !self.in_flight_heads[head as usize] {
            return Err(VirtioError::UnknownCompletionHead(head));
        }

        // Validate full chain before recycling anything.
        let chain_len = self.validate_chain(head)?;

        // Collect indices and recycle cleanly back to the free-list.
        let mut to_free = Vec::with_capacity(chain_len);
        let mut cur = head;
        for _ in 0..chain_len {
            to_free.push(cur);
            cur = self.desc[cur as usize].next;
        }

        self.in_flight_heads[head as usize] = false;
        self.completed_heads[head as usize] = false;
        for idx in to_free.into_iter().rev() {
            self.free_desc(idx);
        }

        self.last_used_idx = self.last_used_idx.wrapping_add(1);
        Ok(Some(elem))
    }
}

// ============================================================================
// Device Command Helpers: VirtIO-Blk (VirtIO 1.2 §5.2)
// ============================================================================

pub const VIRTIO_BLK_T_IN: u32 = 0;
pub const VIRTIO_BLK_T_OUT: u32 = 1;
pub const VIRTIO_BLK_T_FLUSH: u32 = 4;
pub const VIRTIO_BLK_T_DISCARD: u32 = 11;

pub const VIRTIO_BLK_S_OK: u8 = 0;
pub const VIRTIO_BLK_S_IOERR: u8 = 1;
pub const VIRTIO_BLK_S_UNSUPP: u8 = 2;

pub const VIRTIO_BLK_SECTOR_SIZE: u32 = 512;
pub const VIRTIO_BLK_REQ_HDR_LEN: u32 = 16;

/// VirtIO-Blk request header (16 bytes, little-endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioBlkReqHeader {
    pub req_type: u32,
    pub reserved: u32,
    pub sector: u64,
}

impl VirtioBlkReqHeader {
    /// Construct a sector read header (`VIRTIO_BLK_T_IN`).
    pub const fn read(sector: u64) -> Self {
        Self {
            req_type: VIRTIO_BLK_T_IN,
            reserved: 0,
            sector,
        }
    }

    /// Construct a sector write header (`VIRTIO_BLK_T_OUT`).
    pub const fn write(sector: u64) -> Self {
        Self {
            req_type: VIRTIO_BLK_T_OUT,
            reserved: 0,
            sector,
        }
    }

    /// Construct a flush header (`VIRTIO_BLK_T_FLUSH`).
    pub const fn flush() -> Self {
        Self {
            req_type: VIRTIO_BLK_T_FLUSH,
            reserved: 0,
            sector: 0,
        }
    }

    /// Serialize to 16 little-endian bytes.
    pub const fn to_le_bytes(self) -> [u8; 16] {
        let t = self.req_type.to_le_bytes();
        let r = self.reserved.to_le_bytes();
        let s = self.sector.to_le_bytes();
        [
            t[0], t[1], t[2], t[3], r[0], r[1], r[2], r[3], s[0], s[1], s[2], s[3], s[4], s[5],
            s[6], s[7],
        ]
    }

    /// Deserialize from 16 little-endian bytes.
    pub const fn from_le_bytes(bytes: [u8; 16]) -> Self {
        let req_type = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let reserved = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let sector = u64::from_le_bytes([
            bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
        ]);
        Self {
            req_type,
            reserved,
            sector,
        }
    }
}

/// Framed VirtIO-Blk read/write request with its 3-descriptor Split Virtqueue chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioBlkRequest {
    pub header: VirtioBlkReqHeader,
    pub buffers: [VirtqBuffer; 3],
}

impl VirtioBlkRequest {
    /// Build a VirtIO-Blk read request (`[hdr RO, data RW, status RW]`).
    pub fn build_read(
        header_paddr: u64,
        data_paddr: u64,
        sector: u64,
        sector_count: u32,
        status_paddr: u64,
    ) -> Result<Self, VirtioError> {
        Self::build_io(
            VirtioBlkReqHeader::read(sector),
            header_paddr,
            data_paddr,
            sector_count,
            true,
            status_paddr,
        )
    }

    /// Build a VirtIO-Blk write request (`[hdr RO, data RO, status RW]`).
    pub fn build_write(
        header_paddr: u64,
        data_paddr: u64,
        sector: u64,
        sector_count: u32,
        status_paddr: u64,
    ) -> Result<Self, VirtioError> {
        Self::build_io(
            VirtioBlkReqHeader::write(sector),
            header_paddr,
            data_paddr,
            sector_count,
            false,
            status_paddr,
        )
    }

    fn build_io(
        header: VirtioBlkReqHeader,
        header_paddr: u64,
        data_paddr: u64,
        sector_count: u32,
        data_device_writable: bool,
        status_paddr: u64,
    ) -> Result<Self, VirtioError> {
        if sector_count == 0 {
            return Err(VirtioError::InvalidCommandParameter);
        }
        let data_len = sector_count
            .checked_mul(VIRTIO_BLK_SECTOR_SIZE)
            .ok_or(VirtioError::InvalidBufferBounds)?;
        if header_paddr.checked_add(VIRTIO_BLK_REQ_HDR_LEN as u64).is_none()
            || data_paddr.checked_add(data_len as u64).is_none()
            || status_paddr.checked_add(1).is_none()
        {
            return Err(VirtioError::InvalidBufferBounds);
        }

        Ok(Self {
            header,
            buffers: [
                VirtqBuffer {
                    addr: header_paddr,
                    len: VIRTIO_BLK_REQ_HDR_LEN,
                    device_writable: false,
                },
                VirtqBuffer {
                    addr: data_paddr,
                    len: data_len,
                    device_writable: data_device_writable,
                },
                VirtqBuffer {
                    addr: status_paddr,
                    len: 1,
                    device_writable: true,
                },
            ],
        })
    }
}

// ============================================================================
// Device Command Helpers: VirtIO-Net (VirtIO 1.2 §5.1)
// ============================================================================

pub const VIRTIO_NET_HDR_LEN: u32 = 12;

pub const VIRTIO_NET_HDR_F_NEEDS_CSUM: u8 = 1;
pub const VIRTIO_NET_HDR_F_DATA_VALID: u8 = 2;
pub const VIRTIO_NET_HDR_F_RSC_INFO: u8 = 4;

pub const VIRTIO_NET_HDR_GSO_NONE: u8 = 0;
pub const VIRTIO_NET_HDR_GSO_TCPV4: u8 = 1;
pub const VIRTIO_NET_HDR_GSO_UDP: u8 = 3;
pub const VIRTIO_NET_HDR_GSO_TCPV6: u8 = 4;
pub const VIRTIO_NET_HDR_GSO_ECN: u8 = 0x80;

/// VirtIO 1.2 §5.1.6 network packet header (12 bytes, little-endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VirtioNetHdr {
    pub flags: u8,
    pub gso_type: u8,
    pub hdr_len: u16,
    pub gso_size: u16,
    pub csum_start: u16,
    pub csum_offset: u16,
    pub num_buffers: u16,
}

impl VirtioNetHdr {
    /// Construct a plain (no checksum offload, no GSO) VirtIO-Net header.
    pub const fn plain() -> Self {
        Self {
            flags: 0,
            gso_type: VIRTIO_NET_HDR_GSO_NONE,
            hdr_len: 0,
            gso_size: 0,
            csum_start: 0,
            csum_offset: 0,
            num_buffers: 0,
        }
    }

    /// Serialize to 12 little-endian bytes.
    pub const fn to_le_bytes(self) -> [u8; 12] {
        let hl = self.hdr_len.to_le_bytes();
        let gs = self.gso_size.to_le_bytes();
        let cs = self.csum_start.to_le_bytes();
        let co = self.csum_offset.to_le_bytes();
        let nb = self.num_buffers.to_le_bytes();
        [
            self.flags,
            self.gso_type,
            hl[0],
            hl[1],
            gs[0],
            gs[1],
            cs[0],
            cs[1],
            co[0],
            co[1],
            nb[0],
            nb[1],
        ]
    }

    /// Deserialize from 12 little-endian bytes.
    pub const fn from_le_bytes(bytes: [u8; 12]) -> Self {
        Self {
            flags: bytes[0],
            gso_type: bytes[1],
            hdr_len: u16::from_le_bytes([bytes[2], bytes[3]]),
            gso_size: u16::from_le_bytes([bytes[4], bytes[5]]),
            csum_start: u16::from_le_bytes([bytes[6], bytes[7]]),
            csum_offset: u16::from_le_bytes([bytes[8], bytes[9]]),
            num_buffers: u16::from_le_bytes([bytes[10], bytes[11]]),
        }
    }

    /// Build a 2-descriptor TX chain (`[net_hdr RO, ethernet_frame RO]`).
    pub fn build_tx_chain(
        hdr_paddr: u64,
        frame_paddr: u64,
        frame_len: u32,
    ) -> Result<[VirtqBuffer; 2], VirtioError> {
        if frame_len == 0 {
            return Err(VirtioError::InvalidCommandParameter);
        }
        if hdr_paddr.checked_add(VIRTIO_NET_HDR_LEN as u64).is_none()
            || frame_paddr.checked_add(frame_len as u64).is_none()
        {
            return Err(VirtioError::InvalidBufferBounds);
        }
        Ok([
            VirtqBuffer {
                addr: hdr_paddr,
                len: VIRTIO_NET_HDR_LEN,
                device_writable: false,
            },
            VirtqBuffer {
                addr: frame_paddr,
                len: frame_len,
                device_writable: false,
            },
        ])
    }

    /// Build a 2-descriptor RX chain (`[net_hdr RW, rx_buffer RW]`).
    pub fn build_rx_chain(
        hdr_paddr: u64,
        buf_paddr: u64,
        buf_len: u32,
    ) -> Result<[VirtqBuffer; 2], VirtioError> {
        if buf_len == 0 {
            return Err(VirtioError::InvalidCommandParameter);
        }
        if hdr_paddr.checked_add(VIRTIO_NET_HDR_LEN as u64).is_none()
            || buf_paddr.checked_add(buf_len as u64).is_none()
        {
            return Err(VirtioError::InvalidBufferBounds);
        }
        Ok([
            VirtqBuffer {
                addr: hdr_paddr,
                len: VIRTIO_NET_HDR_LEN,
                device_writable: true,
            },
            VirtqBuffer {
                addr: buf_paddr,
                len: buf_len,
                device_writable: true,
            },
        ])
    }
}

// ============================================================================
// Device Command Helpers: VirtIO-GPU 2D (VirtIO 1.2 §5.7)
// ============================================================================

pub const VIRTIO_GPU_CMD_GET_DISPLAY_INFO: u32 = 0x0100;
pub const VIRTIO_GPU_CMD_RESOURCE_CREATE_2D: u32 = 0x0101;
pub const VIRTIO_GPU_CMD_RESOURCE_UNREF: u32 = 0x0102;
pub const VIRTIO_GPU_CMD_SET_SCANOUT: u32 = 0x0103;
pub const VIRTIO_GPU_CMD_RESOURCE_FLUSH: u32 = 0x0104;
pub const VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D: u32 = 0x0105;
pub const VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING: u32 = 0x0106;
pub const VIRTIO_GPU_RESP_OK_NODATA: u32 = 0x1100;

pub const VIRTIO_GPU_CTRL_HDR_LEN: u32 = 24;
pub const VIRTIO_GPU_RESOURCE_CREATE_2D_LEN: u32 = 40;
pub const VIRTIO_GPU_RESOURCE_FLUSH_LEN: u32 = 48;

/// VirtIO-GPU 2D pixel formats (§5.7.6.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum VirtioGpuFormat {
    B8G8R8A8Unorm = 1,
    B8G8R8X8Unorm = 2,
    A8R8G8B8Unorm = 3,
    X8R8G8B8Unorm = 4,
    R8G8B8A8Unorm = 67,
    X8B8G8R8Unorm = 68,
    A8B8G8R8Unorm = 121,
    R8G8B8X8Unorm = 134,
}

/// VirtIO-GPU common control header (24 bytes, little-endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioGpuCtrlHdr {
    pub cmd_type: u32,
    pub flags: u32,
    pub fence_id: u64,
    pub ctx_id: u32,
    pub ring_idx: u8,
    pub padding: [u8; 3],
}

impl VirtioGpuCtrlHdr {
    /// Create a control header for `cmd_type` with optional `fence_id`.
    pub const fn new(cmd_type: u32, fence_id: u64) -> Self {
        Self {
            cmd_type,
            flags: if fence_id != 0 { 1 } else { 0 },
            fence_id,
            ctx_id: 0,
            ring_idx: 0,
            padding: [0; 3],
        }
    }

    /// Serialize to 24 little-endian bytes.
    pub const fn to_le_bytes(self) -> [u8; 24] {
        let t = self.cmd_type.to_le_bytes();
        let f = self.flags.to_le_bytes();
        let fid = self.fence_id.to_le_bytes();
        let ctx = self.ctx_id.to_le_bytes();
        [
            t[0],
            t[1],
            t[2],
            t[3],
            f[0],
            f[1],
            f[2],
            f[3],
            fid[0],
            fid[1],
            fid[2],
            fid[3],
            fid[4],
            fid[5],
            fid[6],
            fid[7],
            ctx[0],
            ctx[1],
            ctx[2],
            ctx[3],
            self.ring_idx,
            self.padding[0],
            self.padding[1],
            self.padding[2],
        ]
    }

    /// Deserialize from 24 little-endian bytes.
    pub const fn from_le_bytes(bytes: [u8; 24]) -> Self {
        Self {
            cmd_type: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            flags: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            fence_id: u64::from_le_bytes([
                bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14],
                bytes[15],
            ]),
            ctx_id: u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
            ring_idx: bytes[20],
            padding: [bytes[21], bytes[22], bytes[23]],
        }
    }
}

/// VirtIO-GPU 2D rectangle (16 bytes, little-endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioGpuRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// VirtIO-GPU `RESOURCE_CREATE_2D` command (40 bytes, little-endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioGpuResourceCreate2d {
    pub hdr: VirtioGpuCtrlHdr,
    pub resource_id: u32,
    pub format: VirtioGpuFormat,
    pub width: u32,
    pub height: u32,
}

impl VirtioGpuResourceCreate2d {
    /// Construct and validate a 2D resource creation command.
    pub const fn new(
        resource_id: u32,
        format: VirtioGpuFormat,
        width: u32,
        height: u32,
        fence_id: u64,
    ) -> Result<Self, VirtioError> {
        if resource_id == 0 || width == 0 || height == 0 {
            return Err(VirtioError::InvalidCommandParameter);
        }
        Ok(Self {
            hdr: VirtioGpuCtrlHdr::new(VIRTIO_GPU_CMD_RESOURCE_CREATE_2D, fence_id),
            resource_id,
            format,
            width,
            height,
        })
    }

    /// Serialize to 40 little-endian bytes.
    pub const fn to_le_bytes(self) -> [u8; 40] {
        let h = self.hdr.to_le_bytes();
        let rid = self.resource_id.to_le_bytes();
        let fmt = (self.format as u32).to_le_bytes();
        let w = self.width.to_le_bytes();
        let ht = self.height.to_le_bytes();
        [
            h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7], h[8], h[9], h[10], h[11], h[12], h[13],
            h[14], h[15], h[16], h[17], h[18], h[19], h[20], h[21], h[22], h[23], rid[0], rid[1],
            rid[2], rid[3], fmt[0], fmt[1], fmt[2], fmt[3], w[0], w[1], w[2], w[3], ht[0], ht[1],
            ht[2], ht[3],
        ]
    }

    /// Build a 2-descriptor controlq chain (`[create_2d_cmd RO 40B, resp_hdr RW 24B]`).
    pub fn build_chain(
        cmd_paddr: u64,
        resp_paddr: u64,
    ) -> Result<[VirtqBuffer; 2], VirtioError> {
        build_gpu_ctrl_chain(
            cmd_paddr,
            VIRTIO_GPU_RESOURCE_CREATE_2D_LEN,
            resp_paddr,
            VIRTIO_GPU_CTRL_HDR_LEN,
        )
    }
}

/// VirtIO-GPU `RESOURCE_FLUSH` command (48 bytes, little-endian).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioGpuResourceFlush {
    pub hdr: VirtioGpuCtrlHdr,
    pub rect: VirtioGpuRect,
    pub resource_id: u32,
    pub padding: u32,
}

impl VirtioGpuResourceFlush {
    /// Construct and validate a 2D resource flush command.
    pub const fn new(
        resource_id: u32,
        rect: VirtioGpuRect,
        fence_id: u64,
    ) -> Result<Self, VirtioError> {
        if resource_id == 0 || rect.width == 0 || rect.height == 0 {
            return Err(VirtioError::InvalidCommandParameter);
        }
        Ok(Self {
            hdr: VirtioGpuCtrlHdr::new(VIRTIO_GPU_CMD_RESOURCE_FLUSH, fence_id),
            rect,
            resource_id,
            padding: 0,
        })
    }

    /// Serialize to 48 little-endian bytes.
    pub const fn to_le_bytes(self) -> [u8; 48] {
        let h = self.hdr.to_le_bytes();
        let x = self.rect.x.to_le_bytes();
        let y = self.rect.y.to_le_bytes();
        let w = self.rect.width.to_le_bytes();
        let ht = self.rect.height.to_le_bytes();
        let rid = self.resource_id.to_le_bytes();
        let p = self.padding.to_le_bytes();
        [
            h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7], h[8], h[9], h[10], h[11], h[12], h[13],
            h[14], h[15], h[16], h[17], h[18], h[19], h[20], h[21], h[22], h[23], x[0], x[1], x[2],
            x[3], y[0], y[1], y[2], y[3], w[0], w[1], w[2], w[3], ht[0], ht[1], ht[2], ht[3],
            rid[0], rid[1], rid[2], rid[3], p[0], p[1], p[2], p[3],
        ]
    }

    /// Build a 2-descriptor controlq chain (`[flush_cmd RO 48B, resp_hdr RW 24B]`).
    pub fn build_chain(
        cmd_paddr: u64,
        resp_paddr: u64,
    ) -> Result<[VirtqBuffer; 2], VirtioError> {
        build_gpu_ctrl_chain(
            cmd_paddr,
            VIRTIO_GPU_RESOURCE_FLUSH_LEN,
            resp_paddr,
            VIRTIO_GPU_CTRL_HDR_LEN,
        )
    }
}

/// Build a generic 2-descriptor VirtIO-GPU controlq command/response chain.
pub fn build_gpu_ctrl_chain(
    cmd_paddr: u64,
    cmd_len: u32,
    resp_paddr: u64,
    resp_len: u32,
) -> Result<[VirtqBuffer; 2], VirtioError> {
    if cmd_len == 0 || resp_len == 0 {
        return Err(VirtioError::InvalidCommandParameter);
    }
    if cmd_paddr.checked_add(cmd_len as u64).is_none()
        || resp_paddr.checked_add(resp_len as u64).is_none()
    {
        return Err(VirtioError::InvalidBufferBounds);
    }
    Ok([
        VirtqBuffer {
            addr: cmd_paddr,
            len: cmd_len,
            device_writable: false,
        },
        VirtqBuffer {
            addr: resp_paddr,
            len: resp_len,
            device_writable: true,
        },
    ])
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic in-memory VirtIO MMIO v2 mock bus for unit testing.
    struct MockMmioBus {
        magic: u32,
        version: u32,
        device_id: u32,
        vendor_id: u32,
        config_generation: u32,
        device_features: u64,
        device_features_sel: u32,
        driver_features: u64,
        driver_features_sel: u32,
        status: u32,
        reject_features_ok: bool,
        queue_sel: u32,
        queue_num_max: [u32; 4],
        queue_num: [u32; 4],
        queue_ready: [u32; 4],
        queue_desc: [u64; 4],
        queue_driver: [u64; 4],
        queue_device: [u64; 4],
        interrupt_status: u32,
        last_notified_queue: Option<u32>,
    }

    impl MockMmioBus {
        fn new(device_id: u32, device_features: u64) -> Self {
            Self {
                magic: VIRTIO_MMIO_MAGIC,
                version: VIRTIO_MMIO_VERSION_MODERN,
                device_id,
                vendor_id: 0x554D_4551, // "QEMU"
                config_generation: 1,
                device_features,
                device_features_sel: 0,
                driver_features: 0,
                driver_features_sel: 0,
                status: 0,
                reject_features_ok: false,
                queue_sel: 0,
                queue_num_max: [256, 256, 0, 0],
                queue_num: [0; 4],
                queue_ready: [0; 4],
                queue_desc: [0; 4],
                queue_driver: [0; 4],
                queue_device: [0; 4],
                interrupt_status: 0,
                last_notified_queue: None,
            }
        }
    }

    impl MmioBus for MockMmioBus {
        fn read32(&self, offset: u32) -> u32 {
            let q = (self.queue_sel as usize).min(3);
            match offset {
                REG_MAGIC_VALUE => self.magic,
                REG_VERSION => self.version,
                REG_DEVICE_ID => self.device_id,
                REG_VENDOR_ID => self.vendor_id,
                REG_DEVICE_FEATURES => {
                    if self.device_features_sel == 0 {
                        self.device_features as u32
                    } else {
                        (self.device_features >> 32) as u32
                    }
                }
                REG_QUEUE_NUM_MAX => self.queue_num_max[q],
                REG_QUEUE_READY => self.queue_ready[q],
                REG_INTERRUPT_STATUS => self.interrupt_status,
                REG_STATUS => self.status,
                REG_CONFIG_GENERATION => self.config_generation,
                _ => 0,
            }
        }

        fn write32(&mut self, offset: u32, value: u32) {
            let q = (self.queue_sel as usize).min(3);
            match offset {
                REG_DEVICE_FEATURES_SEL => self.device_features_sel = value,
                REG_DRIVER_FEATURES_SEL => self.driver_features_sel = value,
                REG_DRIVER_FEATURES => {
                    if self.driver_features_sel == 0 {
                        self.driver_features =
                            (self.driver_features & 0xFFFF_FFFF_0000_0000) | (value as u64);
                    } else {
                        self.driver_features =
                            (self.driver_features & 0x0000_0000_FFFF_FFFF) | ((value as u64) << 32);
                    }
                }
                REG_QUEUE_SEL => self.queue_sel = value,
                REG_QUEUE_NUM => self.queue_num[q] = value,
                REG_QUEUE_READY => self.queue_ready[q] = value,
                REG_QUEUE_NOTIFY => self.last_notified_queue = Some(value),
                REG_INTERRUPT_ACK => self.interrupt_status &= !value,
                REG_STATUS => {
                    if value == 0 {
                        self.status = 0;
                        self.queue_ready = [0; 4];
                    } else if self.reject_features_ok && (value & STATUS_FEATURES_OK) != 0 {
                        // Simulate device clearing FEATURES_OK on unsupported feature set.
                        self.status = value & !STATUS_FEATURES_OK;
                    } else {
                        self.status = value;
                    }
                }
                REG_QUEUE_DESC_LOW => {
                    self.queue_desc[q] =
                        (self.queue_desc[q] & 0xFFFF_FFFF_0000_0000) | (value as u64);
                }
                REG_QUEUE_DESC_HIGH => {
                    self.queue_desc[q] =
                        (self.queue_desc[q] & 0x0000_0000_FFFF_FFFF) | ((value as u64) << 32);
                }
                REG_QUEUE_DRIVER_LOW => {
                    self.queue_driver[q] =
                        (self.queue_driver[q] & 0xFFFF_FFFF_0000_0000) | (value as u64);
                }
                REG_QUEUE_DRIVER_HIGH => {
                    self.queue_driver[q] =
                        (self.queue_driver[q] & 0x0000_0000_FFFF_FFFF) | ((value as u64) << 32);
                }
                REG_QUEUE_DEVICE_LOW => {
                    self.queue_device[q] =
                        (self.queue_device[q] & 0xFFFF_FFFF_0000_0000) | (value as u64);
                }
                REG_QUEUE_DEVICE_HIGH => {
                    self.queue_device[q] =
                        (self.queue_device[q] & 0x0000_0000_FFFF_FFFF) | ((value as u64) << 32);
                }
                _ => {}
            }
        }
    }

    #[test]
    fn test_mmio_header_magic_version_and_device_id_validation() {
        let base = VirtioMmioHeader::qemu_virt_slot_addr(0).unwrap();
        assert_eq!(base, 0x0A00_0000);
        assert_eq!(VirtioMmioHeader::qemu_virt_slot_irq(0), Some(48));
        assert_eq!(VirtioMmioHeader::qemu_virt_slot_addr(32), None);

        // Bad magic rejected.
        assert_eq!(
            VirtioMmioHeader::parse(base, 0xDEAD_BEEF, 2, 2, 0x1AF4, 0),
            Err(VirtioError::InvalidMagic(0xDEAD_BEEF))
        );
        // Legacy version 1 rejected.
        assert_eq!(
            VirtioMmioHeader::parse(base, VIRTIO_MMIO_MAGIC, 1, 2, 0x1AF4, 0),
            Err(VirtioError::UnsupportedVersion(1))
        );
        // Empty slot (DeviceID == 0) rejected.
        assert_eq!(
            VirtioMmioHeader::parse(base, VIRTIO_MMIO_MAGIC, 2, 0, 0x1AF4, 0),
            Err(VirtioError::EmptySlot)
        );
        // Unsupported device ID rejected.
        assert_eq!(
            VirtioMmioHeader::parse(base, VIRTIO_MMIO_MAGIC, 2, 99, 0x1AF4, 0),
            Err(VirtioError::UnsupportedDeviceId(99))
        );

        // All 7 required VirtIO device IDs parse cleanly.
        let expected = [
            (1, VirtioDeviceId::Net),
            (2, VirtioDeviceId::Block),
            (3, VirtioDeviceId::Console),
            (4, VirtioDeviceId::Rng),
            (16, VirtioDeviceId::Gpu),
            (18, VirtioDeviceId::Input),
            (25, VirtioDeviceId::Sound),
        ];
        for (raw, id) in expected {
            let hdr = VirtioMmioHeader::parse(base, VIRTIO_MMIO_MAGIC, 2, raw, 0x554D_4551, 3)
                .expect("valid header");
            assert_eq!(hdr.device_id, id);
            assert_eq!(hdr.device_id.as_u32(), raw);
        }
    }

    #[test]
    fn test_virtio_1_2_init_state_machine_full_lifecycle() {
        let mut bus = MockMmioBus::new(
            VirtioDeviceId::Block.as_u32(),
            VIRTIO_F_VERSION_1 | VIRTIO_F_RING_EVENT_IDX | (1u64 << 5),
        );
        let base = VirtioMmioHeader::qemu_virt_slot_addr(3).unwrap();

        let mut dev = VirtioMmioTransport::probe_and_reset(&mut bus, base).unwrap();
        assert_eq!(dev.state(), VirtioInitState::Reset);

        // Skipping Acknowledge must fail.
        assert_eq!(
            dev.driver(&mut bus),
            Err(VirtioError::InvalidStateTransition {
                current: VirtioInitState::Reset,
                expected: VirtioInitState::Acknowledge,
            })
        );

        dev.acknowledge(&mut bus).unwrap();
        assert_eq!(dev.state(), VirtioInitState::Acknowledge);
        assert_eq!(bus.status, STATUS_ACKNOWLEDGE);

        dev.driver(&mut bus).unwrap();
        assert_eq!(dev.state(), VirtioInitState::Driver);
        assert_eq!(bus.status, STATUS_ACKNOWLEDGE | STATUS_DRIVER);

        let negotiated = dev
            .negotiate_features(&mut bus, VIRTIO_F_RING_EVENT_IDX | (1u64 << 5), 0)
            .unwrap();
        assert_eq!(
            negotiated,
            VIRTIO_F_VERSION_1 | VIRTIO_F_RING_EVENT_IDX | (1u64 << 5)
        );
        assert_eq!(dev.state(), VirtioInitState::FeaturesOk);
        assert_eq!(bus.driver_features, negotiated);

        let addrs = VirtqPhysicalAddrs {
            desc_addr: 0x4000_1000,
            driver_addr: 0x4000_2000,
            device_addr: 0x4000_3000,
        };
        dev.setup_queue(&mut bus, 0, 64, addrs).unwrap();
        assert_eq!(bus.queue_num[0], 64);
        assert_eq!(bus.queue_ready[0], 1);
        assert_eq!(bus.queue_desc[0], 0x4000_1000);
        assert_eq!(bus.queue_driver[0], 0x4000_2000);
        assert_eq!(bus.queue_device[0], 0x4000_3000);

        dev.driver_ok(&mut bus).unwrap();
        assert_eq!(dev.state(), VirtioInitState::DriverOk);
        assert_eq!(
            bus.status,
            STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK
        );

        // Notify queue & acknowledge interrupt.
        dev.notify_queue(&mut bus, 0).unwrap();
        assert_eq!(bus.last_notified_queue, Some(0));
        bus.interrupt_status = IRQ_USED_BUFFER_NOTIFICATION;
        assert_eq!(dev.ack_interrupt(&mut bus), IRQ_USED_BUFFER_NOTIFICATION);
        assert_eq!(bus.interrupt_status, 0);
    }

    #[test]
    fn test_missing_version_1_feature_transitions_to_failed() {
        // Device omits VIRTIO_F_VERSION_1 (bit 32).
        let mut bus = MockMmioBus::new(VirtioDeviceId::Net.as_u32(), 0x0000_0000_0000_00FF);
        let mut dev = VirtioMmioTransport::probe_and_reset(&mut bus, QEMU_VIRT_MMIO_BASE).unwrap();
        dev.acknowledge(&mut bus).unwrap();
        dev.driver(&mut bus).unwrap();

        let err = dev.negotiate_features(&mut bus, 0xFF, 0).unwrap_err();
        assert_eq!(err, VirtioError::MissingVersion1Feature);
        assert_eq!(dev.state(), VirtioInitState::Failed);
        assert_ne!(bus.status & STATUS_FAILED, 0);
    }

    #[test]
    fn test_features_ok_rejection_transitions_to_failed() {
        let mut bus = MockMmioBus::new(VirtioDeviceId::Gpu.as_u32(), VIRTIO_F_VERSION_1);
        bus.reject_features_ok = true;

        let mut dev = VirtioMmioTransport::probe_and_reset(&mut bus, QEMU_VIRT_MMIO_BASE).unwrap();
        dev.acknowledge(&mut bus).unwrap();
        dev.driver(&mut bus).unwrap();

        let err = dev.negotiate_features(&mut bus, 0, 0).unwrap_err();
        assert_eq!(err, VirtioError::FeaturesNotAccepted);
        assert_eq!(dev.state(), VirtioInitState::Failed);
        assert_ne!(bus.status & STATUS_FAILED, 0);
    }

    #[test]
    fn test_split_virtqueue_size_bounds_validation() {
        assert_eq!(SplitVirtqueue::new(0).unwrap_err(), VirtioError::InvalidQueueSize(0));
        assert_eq!(SplitVirtqueue::new(4).unwrap_err(), VirtioError::InvalidQueueSize(4));
        assert_eq!(SplitVirtqueue::new(12).unwrap_err(), VirtioError::InvalidQueueSize(12));
        assert_eq!(
            SplitVirtqueue::new(2048).unwrap_err(),
            VirtioError::InvalidQueueSize(2048)
        );

        for valid in [8u16, 16, 32, 64, 128, 256, 512, 1024] {
            let vq = SplitVirtqueue::new(valid).expect("power-of-two size in 8..=1024");
            assert_eq!(vq.queue_size(), valid);
            assert_eq!(vq.num_free(), valid);
        }
    }

    #[test]
    fn test_split_virtqueue_rejects_duplicate_completion_before_pop() {
        let mut vq = SplitVirtqueue::new(8).unwrap();
        let buf = [VirtqBuffer {
            addr: 0x4200_0000,
            len: 64,
            device_writable: true,
        }];
        let head = vq.submit_chain(&buf).unwrap();
        vq.complete_chain(head, 64).unwrap();
        assert_eq!(
            vq.complete_chain(head, 64),
            Err(VirtioError::DuplicateCompletion(head))
        );
        assert_eq!(vq.pop_used().unwrap(), Some(VirtqUsedElem { id: head as u32, len: 64 }));
        assert!(!vq.has_used());

        // The freed head can be reused and completed once more as a new request.
        let again = vq.submit_chain(&buf).unwrap();
        assert_eq!(again, head);
        vq.complete_chain(again, 32).unwrap();
        assert_eq!(vq.pop_used().unwrap(), Some(VirtqUsedElem { id: head as u32, len: 32 }));
    }

    #[test]
    fn test_split_virtqueue_chained_submit_complete_and_recycle_lifecycle() {
        let mut vq = SplitVirtqueue::new(8).unwrap();
        let chain = [
            VirtqBuffer {
                addr: 0x4100_0000,
                len: 16,
                device_writable: false,
            },
            VirtqBuffer {
                addr: 0x4100_1000,
                len: 4096,
                device_writable: true,
            },
            VirtqBuffer {
                addr: 0x4100_2000,
                len: 1,
                device_writable: true,
            },
        ];

        let head = vq.submit_chain(&chain).unwrap();
        assert_eq!(head, 0);
        assert_eq!(vq.num_free(), 5);
        assert_eq!(vq.avail_idx(), 1);
        assert_eq!(vq.avail_ring()[0], 0);

        // Verify descriptor flags and chaining.
        let d0 = *vq.desc(0).unwrap();
        let d1 = *vq.desc(1).unwrap();
        let d2 = *vq.desc(2).unwrap();
        assert!(d0.has_next() && !d0.is_device_writable() && d0.next == 1);
        assert!(d1.has_next() && d1.is_device_writable() && d1.next == 2);
        assert!(!d2.has_next() && d2.is_device_writable());

        // Complete and pop.
        vq.complete_chain(head, 4097).unwrap();
        assert!(vq.has_used());
        let used = vq.pop_used().unwrap().unwrap();
        assert_eq!(used, VirtqUsedElem { id: 0, len: 4097 });
        assert_eq!(vq.num_free(), 8);
        assert!(!vq.has_used());
        assert_eq!(vq.pop_used().unwrap(), None);

        // Submit across multiple wraparounds (> 8 submissions) to confirm zero leaks.
        for round in 0..24u64 {
            let h = vq
                .submit_chain(&[
                    VirtqBuffer {
                        addr: 0x4200_0000 + round * 64,
                        len: 32,
                        device_writable: false,
                    },
                    VirtqBuffer {
                        addr: 0x4300_0000 + round * 64,
                        len: 32,
                        device_writable: true,
                    },
                ])
                .unwrap();
            vq.complete_chain(h, 32).unwrap();
            let elem = vq.pop_used().unwrap().unwrap();
            assert_eq!(elem.id, h as u32);
            assert_eq!(elem.len, 32);
        }
        assert_eq!(vq.num_free(), 8);
        assert_eq!(vq.avail_idx(), 25);
        assert_eq!(vq.used_idx(), 25);
        assert_eq!(vq.last_used_idx(), 25);
    }

    #[test]
    fn test_split_virtqueue_backpressure_when_full() {
        let mut vq = SplitVirtqueue::new(8).unwrap();
        let two_bufs = [
            VirtqBuffer {
                addr: 0x5000_0000,
                len: 64,
                device_writable: false,
            },
            VirtqBuffer {
                addr: 0x5000_1000,
                len: 64,
                device_writable: true,
            },
        ];

        // 4 chains * 2 descriptors = 8 descriptors (exact capacity).
        let mut heads = Vec::new();
        for _ in 0..4 {
            heads.push(vq.submit_chain(&two_bufs).unwrap());
        }
        assert_eq!(vq.num_free(), 0);

        // 5th submission must fail with QueueFull backpressure.
        assert_eq!(
            vq.submit_chain(&two_bufs),
            Err(VirtioError::QueueFull {
                needed: 2,
                available: 0,
            })
        );

        // Completing 1 chain frees 2 descriptors and unblocks submission.
        vq.complete_chain(heads[0], 64).unwrap();
        vq.pop_used().unwrap().unwrap();
        assert_eq!(vq.num_free(), 2);
        assert!(vq.submit_chain(&two_bufs).is_ok());
    }

    #[test]
    fn test_split_virtqueue_rejects_descriptor_chain_cycle() {
        let mut vq = SplitVirtqueue::new(8).unwrap();
        let head = vq
            .submit_chain(&[
                VirtqBuffer {
                    addr: 0x6000_0000,
                    len: 16,
                    device_writable: false,
                },
                VirtqBuffer {
                    addr: 0x6000_1000,
                    len: 512,
                    device_writable: true,
                },
                VirtqBuffer {
                    addr: 0x6000_2000,
                    len: 1,
                    device_writable: true,
                },
            ])
            .unwrap();

        // Inject malicious hypervisor cycle: desc[2].next -> 0 with VRING_DESC_F_NEXT.
        let d2 = vq.desc_mut(2).unwrap();
        d2.flags |= VRING_DESC_F_NEXT;
        d2.next = head;

        assert_eq!(
            vq.validate_chain(head),
            Err(VirtioError::DescriptorCycleDetected(head))
        );
        assert_eq!(
            vq.complete_chain(head, 513),
            Err(VirtioError::DescriptorCycleDetected(head))
        );

        // Even if the hypervisor forcibly writes the head into the used ring, pop_used rejects it.
        vq.push_raw_used_elem(VirtqUsedElem {
            id: head as u32,
            len: 513,
        })
        .unwrap();
        assert_eq!(
            vq.pop_used(),
            Err(VirtioError::DescriptorCycleDetected(head))
        );
    }

    #[test]
    fn test_split_virtqueue_rejects_out_of_bounds_indices() {
        let mut vq = SplitVirtqueue::new(8).unwrap();
        let head = vq
            .submit_chain(&[
                VirtqBuffer {
                    addr: 0x7000_0000,
                    len: 64,
                    device_writable: false,
                },
                VirtqBuffer {
                    addr: 0x7000_1000,
                    len: 64,
                    device_writable: true,
                },
            ])
            .unwrap();

        // Out-of-bounds head validation.
        assert_eq!(
            vq.validate_chain(8),
            Err(VirtioError::DescriptorOutOfBounds(8))
        );

        // Corrupt desc[1].next to point out-of-bounds (index 15 >= 8).
        let d1 = vq.desc_mut(1).unwrap();
        d1.flags |= VRING_DESC_F_NEXT;
        d1.next = 15;
        assert_eq!(
            vq.validate_chain(head),
            Err(VirtioError::DescriptorOutOfBounds(15))
        );

        // Out-of-bounds used-ring completion ID must be rejected by pop_used.
        vq.push_raw_used_elem(VirtqUsedElem { id: 99, len: 64 })
            .unwrap();
        assert_eq!(vq.pop_used(), Err(VirtioError::DescriptorOutOfBounds(99)));
    }

    #[test]
    fn test_virtio_blk_read_write_request_framing() {
        let read_req =
            VirtioBlkRequest::build_read(0x8000_0000, 0x8000_1000, 42, 8, 0x8000_5000).unwrap();
        assert_eq!(read_req.header.req_type, VIRTIO_BLK_T_IN);
        assert_eq!(read_req.header.sector, 42);
        assert_eq!(read_req.buffers[0].len, 16);
        assert!(!read_req.buffers[0].device_writable);
        assert_eq!(read_req.buffers[1].len, 8 * 512);
        assert!(read_req.buffers[1].device_writable);
        assert_eq!(read_req.buffers[2].len, 1);
        assert!(read_req.buffers[2].device_writable);

        let raw = read_req.header.to_le_bytes();
        assert_eq!(VirtioBlkReqHeader::from_le_bytes(raw), read_req.header);

        let write_req =
            VirtioBlkRequest::build_write(0x8000_0000, 0x8000_1000, 100, 2, 0x8000_5000).unwrap();
        assert_eq!(write_req.header.req_type, VIRTIO_BLK_T_OUT);
        assert!(!write_req.buffers[1].device_writable);

        // Submit read request onto a live SplitVirtqueue.
        let mut vq = SplitVirtqueue::new(16).unwrap();
        let head = vq.submit_chain(&read_req.buffers).unwrap();
        vq.complete_chain(head, 8 * 512 + 1).unwrap();
        let elem = vq.pop_used().unwrap().unwrap();
        assert_eq!(elem.len, 4097);

        // Zero sector count rejected.
        assert_eq!(
            VirtioBlkRequest::build_read(0x8000_0000, 0x8000_1000, 0, 0, 0x8000_5000),
            Err(VirtioError::InvalidCommandParameter)
        );
    }

    #[test]
    fn test_virtio_net_header_and_tx_rx_framing() {
        let hdr = VirtioNetHdr {
            flags: VIRTIO_NET_HDR_F_NEEDS_CSUM,
            gso_type: VIRTIO_NET_HDR_GSO_TCPV4,
            hdr_len: 54,
            gso_size: 1460,
            csum_start: 34,
            csum_offset: 16,
            num_buffers: 1,
        };
        let bytes = hdr.to_le_bytes();
        assert_eq!(VirtioNetHdr::from_le_bytes(bytes), hdr);

        let tx = VirtioNetHdr::build_tx_chain(0x9000_0000, 0x9000_0100, 1514).unwrap();
        assert_eq!(tx[0].len, VIRTIO_NET_HDR_LEN);
        assert!(!tx[0].device_writable);
        assert_eq!(tx[1].len, 1514);
        assert!(!tx[1].device_writable);

        let rx = VirtioNetHdr::build_rx_chain(0x9000_1000, 0x9000_1100, 2048).unwrap();
        assert!(rx[0].device_writable && rx[1].device_writable);

        let mut vq = SplitVirtqueue::new(16).unwrap();
        let h_tx = vq.submit_chain(&tx).unwrap();
        let h_rx = vq.submit_chain(&rx).unwrap();
        vq.complete_chain(h_tx, 0).unwrap();
        vq.complete_chain(h_rx, 1526).unwrap();
        assert_eq!(vq.pop_used().unwrap().unwrap().id, h_tx as u32);
        assert_eq!(vq.pop_used().unwrap().unwrap().len, 1526);
        assert_eq!(vq.num_free(), 16);
    }

    #[test]
    fn test_virtio_gpu_2d_resource_create_and_flush_framing() {
        let create = VirtioGpuResourceCreate2d::new(
            7,
            VirtioGpuFormat::B8G8R8A8Unorm,
            1920,
            1080,
            0x0102_0304,
        )
        .unwrap();
        let create_bytes = create.to_le_bytes();
        let parsed_hdr = VirtioGpuCtrlHdr::from_le_bytes(create_bytes[0..24].try_into().unwrap());
        assert_eq!(parsed_hdr.cmd_type, VIRTIO_GPU_CMD_RESOURCE_CREATE_2D);
        assert_eq!(parsed_hdr.fence_id, 0x0102_0304);
        assert_eq!(parsed_hdr.flags, 1);
        assert_eq!(
            u32::from_le_bytes(create_bytes[24..28].try_into().unwrap()),
            7
        );
        assert_eq!(
            u32::from_le_bytes(create_bytes[32..36].try_into().unwrap()),
            1920
        );
        assert_eq!(
            u32::from_le_bytes(create_bytes[36..40].try_into().unwrap()),
            1080
        );

        let flush = VirtioGpuResourceFlush::new(
            7,
            VirtioGpuRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            0x0102_0305,
        )
        .unwrap();
        let flush_bytes = flush.to_le_bytes();
        assert_eq!(
            u32::from_le_bytes(flush_bytes[0..4].try_into().unwrap()),
            VIRTIO_GPU_CMD_RESOURCE_FLUSH
        );
        assert_eq!(
            u32::from_le_bytes(flush_bytes[40..44].try_into().unwrap()),
            7
        );

        // Zero resource_id or zero width/height rejected.
        assert_eq!(
            VirtioGpuResourceCreate2d::new(0, VirtioGpuFormat::B8G8R8A8Unorm, 640, 480, 0),
            Err(VirtioError::InvalidCommandParameter)
        );
        assert_eq!(
            VirtioGpuResourceFlush::new(
                7,
                VirtioGpuRect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 480,
                },
                0,
            ),
            Err(VirtioError::InvalidCommandParameter)
        );

        // Submit create + flush chains to controlq.
        let mut ctrlq = SplitVirtqueue::new(16).unwrap();
        let c1 = VirtioGpuResourceCreate2d::build_chain(0xA000_0000, 0xA000_0100).unwrap();
        let c2 = VirtioGpuResourceFlush::build_chain(0xA000_0200, 0xA000_0300).unwrap();
        let h1 = ctrlq.submit_chain(&c1).unwrap();
        let h2 = ctrlq.submit_chain(&c2).unwrap();
        ctrlq.complete_chain(h1, VIRTIO_GPU_CTRL_HDR_LEN).unwrap();
        ctrlq.complete_chain(h2, VIRTIO_GPU_CTRL_HDR_LEN).unwrap();
        assert_eq!(ctrlq.pop_used().unwrap().unwrap().len, 24);
        assert_eq!(ctrlq.pop_used().unwrap().unwrap().len, 24);
        assert_eq!(ctrlq.num_free(), 16);
    }
}
