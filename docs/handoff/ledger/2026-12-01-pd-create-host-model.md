## BOOT domain creation host model

The K6 host model compiles the real `kernel/src/pd/create.rs` against observable
loader, registry, grant and task constructors. It checks rejection outside the
registry-build phase, layout/key bounds, requested and automatic identity,
both loader error boundaries, and publication of the main and trampoline tasks
with their expected owner, entry, stack, identifier and PKRU mask. The main
pointer must already be visible when the trampoline is constructed.

Run `cargo test --locked --manifest-path fuzz/models/Cargo.toml --test model_pd_create`.
One protocol test passed. Five compiled scratch controls failed it as expected:
a release-disabled phase guard, swapped loader identities, ignored executable
validation, shifted main task ID and publication of the main pointer as the
trampoline. Kernel and server line delta is zero.

The fn-v1 wait pin stays. The model observes sequential task publication.
It does not exercise concurrent interrupt lookup, real task construction,
scheduler admission, PKRU enforcement or allocation recovery on loader failure.
