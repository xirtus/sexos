# 2026-12-04: a service hears when its caller ends, and can lend it a page

Two generic kernel pieces, asked for by the native Vulkan work
(`docs/handoff/NVK_V2_OWNER_EXIT_WATCH_CONTRACT_2026_12_04.md` on the GPU branch) and usable by
any service. Nothing in them names a device or a domain number.

**Watch.** `sex_pdx::app_lifecycle::watch(caller)`: a service asks to be told when the run of
the program it is answering ends. The kernel accepts it only while the service's inbox owes
that caller an answer, so a number cannot point a watch at a third party. It returns the run's
task id, which no other run ever has. When the run is dead the watcher gets the kernel's
`OP_APP_EXIT [target, task, EXIT_WATCHED]`, again with the usual doubling gap until it calls
`unwatch(caller, task)` or is given up on. A row has two watcher places. A watcher never gates
the row: retire and the next run do not wait for it. A watcher that still owes its answer for
an earlier run of a row gets `RETRY` when it asks to watch the next one.

**Lent page.** `lend(caller, page, write)`: a watcher lends the run one page of its own service
memory and gets back the address the program sees it at (16 places per row, past the stack in
the row's own arena address space). `take_back(caller, va)` hides it again on every core before
it returns. The kernel hides every lent page by itself when the run is dead, before the row can
run anything else, when the lender is given up on, and at the next scan after the lender started
again. The frame is the lender's throughout: a program's end frees nothing of it, and the
lender cannot give a lent page back to the pool (`SYS_PROGRAM_MEMORY` hole is refused) until it
has taken it back. Only program rows (rows that run again and have an arena) can be lent to.

**ABI (named change).** New ops on syscalls 63 (`SYS_INFO`) and 64 (`SYS_ACK`) with
`WATCHER` (`u64::MAX`) in place of a lifecycle slot. The wrappers for syscalls 50 and 51
(`sys_grant_mem_lend`, `sys_map_mem_lend`), which the kernel never served, are deleted.

**Size.** Kernel 32,840 to 33,122 formatted code lines; budget unchanged at 33,500.

**Proof.** `scripts/app_resources_host_gate.sh` (the lifecycle test now has watcher and lending
cases on a real program row, including a watcher that never answers, a lender that starts
again, and a run that dies holding a loan). Not yet run: QEMU gates (CI) and the x17.

**To use it a service needs** a `service_memory` arena (BOOT gives one to Files, Net and Denim
today), so the GPU service needs `service_memory::reserve` at BOOT on the GPU branch.
