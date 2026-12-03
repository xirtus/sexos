use core::sync::atomic::{AtomicU8, Ordering};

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

impl BootPhase {
    #[inline(always)]
    fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Init,
            1 => Self::RegistryBuild,
            2 => Self::RegistryFrozen,
            3 => Self::SchedulerArmed,
            4 => Self::SchedulerRunning,
            _ => Self::ScanoutEnabled,
        }
    }
}

pub struct BootController;

impl BootController {
    pub const fn new() -> Self { Self }

    #[inline(always)]
    pub fn phase(&self) -> BootPhase {
        BootPhase::from_u8(BOOT_PHASE.load(Ordering::Acquire))
    }

    #[inline(always)]
    pub fn advance(&self, next: BootPhase) {
        use BootPhase::*;
        let valid = matches!(
            (self.phase(), next),
            (Init, RegistryBuild)
                | (RegistryBuild, RegistryFrozen)
                | (RegistryFrozen, SchedulerArmed)
                | (SchedulerArmed, SchedulerRunning)
                | (SchedulerRunning, ScanoutEnabled)
        );
        assert!(valid, "BOOT_PHASE_VIOLATION");
        BOOT_PHASE.store(next as u8, Ordering::SeqCst);
    }

    #[inline(always)]
    pub fn require(&self, min: BootPhase) {
        assert!(self.phase() as u8 >= min as u8, "BOOT_PHASE_GATED");
    }
}

pub static BOOT_CONTROLLER: BootController = BootController::new();

pub static BOOT_PHASE: AtomicU8 = AtomicU8::new(0);

/// Domain identities the registry can hold. Index zero is never a user caller.
pub const MAX_DOMAINS: usize = 8192;

pub static DOMAIN_REGISTRY: DomainRegistry = DomainRegistry::new();
