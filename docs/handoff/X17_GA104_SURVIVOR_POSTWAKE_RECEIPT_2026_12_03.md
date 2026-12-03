# GA104 survivor post-wake receipt

The opt-in `diagnostic-gpu-elf-swap` kernel now emits
`[gpu.recovery.survivor]` after its guarded post-wake BAR0 sample. This is a
read-only cross-check: it re-observes the still-mapped 64 MiB identity DMA
pool, requester count, loans, faults and pending VT-d status **after** the
ACPI power-on and WPR2 read. A missing or altered pool reports an explicit
fail-closed reason. R535 Nouveau's `r535_gsp_booter_unload` treats nonzero
`WPR2_HI` after SEC2 unload as an error, so the v151 value `0xe00` classifies
as `wpr2_still_armed`. Even a zero high word, inactive GSP and clear flush
registers report only `observed_clear_reset_unproven`.

All outcomes retain `reset_verified=0 dma_reusable=0`. This adds no BAR0
write, GSP RPC, FLR, epoch grant, IOMMU detach or DMA release. It is not
part of the mandatory crash-containment path; a wedged BAR0 read there could
otherwise delay quarantine. The existing sealed UC window, PCI D0/BM-off
guard and stable double read still gate the optional observation.

The next physical evidence is a fresh signed crash-after-fence run recording
the pre-GSP WPR2 LO/HI baseline, v147-style containment receipt, verified
cold generation, and the v152 guarded post-wake pair plus this new composite
receipt. If WPR2 remains armed, stop with the old pool quarantined. If it is
clear, source-backed active recovery still needs a separately owned signed
SEC2 booter image and staging DMA, exclusive writable BAR0/PCI authority,
and a verified GSP halt/engine-idle path. Only a later full reset and VT-d
retirement receipt could authorize old-pool reuse.
