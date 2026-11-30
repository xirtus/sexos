# 2026-12-01 Interrupt wait models

- Execute the kernel timer handler and scheduler deadline poller in the host
  model suite, using the real BOOT inventory and deadlines. A serial two-core
  scenario checks the BOOT phase guard, core-0 clock ownership, and wake with
  the incremented clock before reschedule.
- Execute IRQ registration and routing and input wake with the real message
  ring and scheduler deadline cancellation. Check absent routes, domains and
  tasks, correct message payload, and wake despite a full ring.
- Assurance CI runs these models when interrupts.rs changes. IRQ acknowledgment,
  domain lookup, task wake and reschedule use host stand-ins. Keep the fn-v1 pins
  while syscall entry, page faults, and BOOT domain creation lack matching models.
- Kernel source growth is zero.
