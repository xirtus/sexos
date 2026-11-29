# 2026-11-29 RTX 3070 handoff design

- `docs/handoff/NVIDIA_GPU_HANDOFF_2026_11_29.md`: one owner at a time for the dGPU's IOMMU
  group (Parked / Native / Guest). Every hand-over goes through D3cold. Planned pieces:
  - sexacpi `GPU_WAKE` / `GPU_PARK` / `GPU_ROM` (0 kernel lines).
  - Kernel `LEASE_RELEASE` / `LEASE_CLAIM` with a dirty flag and release on holder death
    (Crossdress G1 budget).
  - sexgpu-nv clean release: RM teardown, GSP unload, booter_unload.
  - Crossdress G2 consent and VM mapping.
- Docs only; no code change.
