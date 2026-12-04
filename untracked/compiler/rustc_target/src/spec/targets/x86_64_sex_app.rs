use crate::spec::{
    Arch, Cc, CodeModel, LinkerFlavor, Lld, Os, PanicStrategy, RelocModel, StackProbeType, Target,
    TargetMetadata, TargetOptions,
};

pub(crate) fn target() -> Target {
    Target {
        llvm_target: "x86_64-unknown-none".into(),
        metadata: TargetMetadata {
            description: Some("SexOS x86_64 no_std program".into()),
            tier: Some(3),
            host_tools: Some(false),
            std: Some(false),
        },
        pointer_width: 64,
        arch: Arch::X86_64,
        data_layout:
            "e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128".into(),
        options: TargetOptions {
            os: Os::None,
            cpu: "x86-64".into(),
            executables: true,
            has_rpath: false,
            relocation_model: RelocModel::Pic,
            position_independent_executables: true,
            static_position_independent_executables: true,
            linker_flavor: LinkerFlavor::Gnu(Cc::No, Lld::Yes),
            linker: Some("rust-lld".into()),
            features: "-mmx,+sse,+sse2".into(),
            disable_redzone: true,
            panic_strategy: PanicStrategy::Abort,
            stack_probes: StackProbeType::Inline,
            code_model: Some(CodeModel::Small),
            max_atomic_width: Some(64),
            ..Default::default()
        },
    }
}
