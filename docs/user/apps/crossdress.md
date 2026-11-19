# Crossdress (Windows Programs)

> **Identity Note**: **Crossdress** (`apps/crossdress`, `/bin/crossdress`, `crates/sex-crossdress`) is SexOS's compatibility layer for Windows software: it runs an unmodified 64-bit Windows `.exe` inside a confined **Drag** cell — a `SYS_VM` guest with its own page tables and no guest operating system. Named with Andreas's approval (2026-11-16), it is *"Windows programs dressed as SexOS ones"*: SexOS's own answer to Wine, without Wine's Linux-shaped assumptions.

**Crossdress** proves that Windows binaries can run on SexOS without weakening the single-address-space design. The Windows machine code never runs in SexOS's address space: it lives in a Drag cell that sees only the memory the program lent it, and everything a Windows kernel would do — console output, memory, exceptions, the clock — is served by the host program on VM exits.

---

## Running a Windows Program

Crossdress is launched from Spindle. The Machine capability a Drag cell needs comes with its program row (program rows only), so no extra authority is required:

```text
run crossdress               # Run the built-in Windows test program
run crossdress hello.exe     # Run an .exe from Crossdress's own folder
run crossdress @/app.exe     # Run an .exe you granted Crossdress at launch
```

- With **no argument**, Crossdress runs the built-in test program: a real 64-bit Windows console executable built with clang and lld-link, using only documented KERNEL32 functions so it runs on Windows too.
- With an argument, Crossdress reads that `.exe` (up to 256 MiB), loads its PE image, and runs it. The file can be one from Crossdress's own folder or a file you granted at launch with `@path` — like every SexOS program, Crossdress can see no file it was not given.
- The window shows the program's console lines (the last 20) above a status line. Press **F11** to close it.

A successful run ends with *`Crossdress: the program finished.`* A run that cannot start says so in the window instead of failing silently — for example *`Crossdress: this machine has no usable VMX.`* where the hypervisor is unavailable.

## What the Built-In Test Proves

The built-in test is a Windows console program that checks the essentials a real Windows program expects:

1. console output through `GetStdHandle` + `WriteFile`;
2. its TEB (`gs:[0x30]`) and PEB (`gs:[0x60]`), and that `PEB->ImageBaseAddress` is the image;
3. that it was loaded at its preferred base `0x140000000` and its absolute pointers are right;
4. that `GetCurrentThreadId` agrees with the TEB;
5. `VirtualAlloc` anywhere — including a fixed low address (`0x10000000`) that is impossible in SexOS's shared address space — plus reserve-only memory that faults;
6. a vectored exception handler (`AddVectoredExceptionHandler`) that catches a null read, a write to `.rdata`, a read of reserved memory, `int3`, and a divide-by-zero, each with the Windows status code and access-violation details, and resumes by editing the CONTEXT.

The serial log ends with `[crossdress.stop] reason=exited code=0x0 ... handled=5`: five real hardware exceptions, caught and handled the Windows way.

## The Cell (CW1)

The cell is a small Windows world built by `crates/sex-crossdress`:

| Piece | What it provides |
|---|---|
| **PE loader** | PE32+ headers, sections, base relocations (`DIR64`/`HIGHLOW`), imports by name and ordinal, exports. Hostile or truncated headers are refused without panics. |
| **Cell** | A 64 MiB block of the run's own heap lent at guest-physical 0 (bigger images will size the cell themselves, CW4). 4-level page tables written by the host (user/supervisor, read-only, NX). GDT with Windows's selectors and a TSS whose I/O bitmap opens only port `0xE0`. 32 IDT gates turning hardware exception vectors into reported ring-0 stubs. |
| **Process** | Image at its preferred base with per-section rights (W^X holds inside the cell), PEB, TEB, stack, one import thunk per import (`mov eax, CALL|n; out 0xE0, eax; ret`), the exit loop, and vectored exception dispatch — `EXCEPTION_RECORD` + `CONTEXT` + `EXCEPTION_POINTERS` on the thread's stack, the handler called in ring 3, its verdict read back through a return thunk. |
| **KERNEL32 subset** | `GetStdHandle`, `WriteFile`, `ExitProcess`, `Add/RemoveVectoredExceptionHandler`, `VirtualAlloc`, `GetCurrentThreadId`/`ProcessId`, `GetTickCount64`, `Get/SetLastError`, `Sleep`, `QueryPerformanceCounter`/`Frequency`. An import that is not implemented stops the program cleanly when called and logs `[crossdress.unimplemented] dll!name`. |

Hypercalls are `out 0xE0, eax` rather than `vmcall`: SexOS's `SYS_VM` returns an I/O exit with the registers, and Linux KVM hands I/O exits to user space too (it handles `vmcall` itself), so the same cell also runs under KVM in CI.

## The Serial Log

Crossdress writes its whole run to the serial log — the same lines the QEMU gate asserts on:

```text
[crossdress.start] target=… task=… args_len=…
[crossdress.loaded] base=0x140000000 entry=0x14000… imports=7 sections=… cell_mib=64
[crossdress.run] vm=… pages=…
[crossdress.out] crossdress: hello from a Windows program
[crossdress.out] crossdress: all checks passed
[crossdress.stop] reason=exited code=0x0 exits=… calls=… exceptions=… handled=5
```

Without a usable VMX (QEMU's TCG, or AMD before Drag D5), the log shows `[crossdress.loaded]` — the PE was parsed and the cell built inside SexOS — followed by a clean `[crossdress.refused] status=3`, and the window says *`Crossdress: this machine has no usable VMX.`* The program then closes as usual; the kernel is untouched.

## How This Keeps SexOS's Design

- The Windows code never runs in SexOS's single address space, so the WRPKRU/XRSTOR byte check on foreign machine code does not apply to it and is not weakened. The guest has its own PKRU, and the host's is restored on every exit.
- The guest sees only the block of memory Crossdress lent it; Crossdress itself holds only the capabilities its row gave it.
- No syscall was added and no kernel line changed — the cell is ordinary `sex_pdx::vm` (syscall 110) work in userspace.

## Known Limits and What Comes Next

CW1 is the proof — one thread, no DLL loading yet. Specifically:

- One thread; SEH unwinding (`__try`/C++ exceptions) is not yet supported.
- No TLS callbacks and no DLL loading.
- Guest `syscall` instructions are not supported: raw-syscall programs need a small VMCS MSR-load addition later.
- Changing rights on pages the guest has already used needs a guest TLB flush; CW1 only adds new mappings.

The roadmap (per the compatibility study): **CW2** adds an in-SAS test mode for CI without KVM. **CW3** builds Wine's own PE DLLs (ntdll, kernel32, user32, …) with llvm-mingw and routes Wine's `__wine_unix_call` to the host, with `wineserver` as a SexOS server — replacing the small KERNEL32 subset with the real thing. A full Windows guest in **Drag** stays the catch-all for what Wine cannot do (iLok/PACE, kernel drivers, anti-cheat).

## Verification

- `scripts/drag_host_gate.sh` runs the 17 `sex-crossdress` unit tests — PE loader on the real test `.exe`, hostile headers, page tables checked with Drag's own guest page walker, descriptors, gates, the I/O bitmap, KERNEL32 calls end to end, a page fault dispatched to a handler and resumed from the edited CONTEXT, VirtualAlloc reserve/commit/refuse — plus the real `.exe` in a Linux KVM cell (`tests/kvm.rs`).
- `scripts/drag_gate.py` boots SexOS in QEMU and runs `run crossdress`: under TCG it must load the PE and refuse cleanly (`[crossdress.refused] status=3`); with `--accel kvm` (nested VMX) or on hardware, the program must run and pass every check.
