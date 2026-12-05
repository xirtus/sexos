# Kernel code nothing calls is removed (2026-12-04)

Kernel half-size plan, stage 1a. No behaviour change: every item removed here is one
the compiler reports as never used once the kernel's items are made crate-private
(`pub` hides dead code from the compiler; only `kernel_init` and `console::stop` are
used from outside the library).

Method, repeatable:
1. In a scratch worktree, turn `pub fn/static/const/struct/enum/mod/type/trait/use`
   under `kernel/src` into `pub(crate)`, keep `kernel_init`, `mod console` and
   `console::stop` public, and run `cargo check` in `kernel/`.
2. Take the `never used` warnings. Keep any name that a test, model, fuzz target or
   gate script mentions (`kernel/tests`, `tests`, `fuzz`, `scripts`).
3. Delete the rest in the real tree and type-check.

Removed (about 300 lines as written): old APIC IPI senders, `jump_to_userland`, the
initrd pack walker, `log_page_walk`, `pku_warden` and other PKU leftovers,
`tag_framebuffer_pkey`, `spawn_from_elf`, and small unused helpers.

Left alone although unused: `smp.rs` and `core_local.rs` (pinned whole by the
self-wait checks), and items a test or gate names.
