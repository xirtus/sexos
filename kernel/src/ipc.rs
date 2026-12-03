use core::sync::atomic::Ordering;

pub mod pagefault;
pub mod sender;
pub mod mailbox;
pub mod recv;
pub use mailbox::{call, notify, reply};
mod domain_registry;
pub use domain_registry::DomainRegistry;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum BootPhase {
    Init = 0,
    RegistryBuild = 1,
    RegistryFrozen = 2,
    SchedulerArmed = 3,
    SchedulerRunning = 4,
    ScanoutEnabled = 5,
}

pub struct BootController {
    phase: BootPhase,
}

impl BootController {
    pub const fn new() -> Self {
        Self { phase: BootPhase::Init }
    }

    #[inline(always)]
    pub fn phase(&self) -> BootPhase {
        self.phase
    }

    #[inline(always)]
    pub fn advance(&mut self, next: BootPhase) {
        use BootPhase::*;

        let valid = match (self.phase, next) {
            (Init, RegistryBuild)
            | (RegistryBuild, RegistryFrozen)
            | (RegistryFrozen, SchedulerArmed)
            | (SchedulerArmed, SchedulerRunning)
            | (SchedulerRunning, ScanoutEnabled) => true,
            _ => false,
        };

        assert!(valid, "BOOT_PHASE_VIOLATION");
        self.phase = next;
        BOOT_PHASE.store(next as u8, Ordering::SeqCst);
    }

    #[inline(always)]
    pub fn require(&self, min: BootPhase) {
        assert!(self.phase as u8 >= min as u8, "BOOT_PHASE_GATED");
    }
}

pub static mut BOOT_CONTROLLER: BootController = BootController::new();

pub static BOOT_PHASE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// Domain identities the registry can hold. Index zero is never a user caller.
pub const MAX_DOMAINS: usize = 8192;

pub static DOMAIN_REGISTRY: DomainRegistry = DomainRegistry::new();
