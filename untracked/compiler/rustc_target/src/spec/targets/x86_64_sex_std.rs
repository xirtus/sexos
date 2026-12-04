use crate::spec::{
    Arch, RelocModel, StackProbeType, Target, TargetMetadata, TargetOptions, TlsModel, base,
};

pub(crate) fn target() -> Target {
    Target {
        llvm_target: "x86_64-unknown-hermit".into(),
        metadata: TargetMetadata {
            description: Some("SexOS x86_64 std program".into()),
            tier: Some(3),
            host_tools: Some(true),
            std: Some(true),
        },
        pointer_width: 64,
        arch: Arch::X86_64,
        data_layout:
            "e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128".into(),
        options: TargetOptions {
            vendor: "sex".into(),
            cpu: "x86-64".into(),
            features: "-mmx,+sse,+sse2".into(),
            plt_by_default: false,
            max_atomic_width: Some(64),
            stack_probes: StackProbeType::Inline,
            disable_redzone: true,
            relocation_model: RelocModel::Pic,
            tls_model: TlsModel::LocalExec,
            ..base::hermit::opts()
        },
    }
}
