# R535 reserved-PDE fixture provenance

`r535_reserved_pdes_v6_child_request.bin` and `...reply.bin` are the 208-byte
RM control frames (after the 32-byte GSP RPC header) extracted without edits
from the accepted v6 no-copy `control.bin` at R535V5 record offsets `1160`
(request) and `1424` (reply). The original is
`docs/handoff/data/x17_r535_ventoy_v6/hardware_x17_deec2a70/v6-deec2a70-ba4d-4695-bf34-422a8c510a64/control.bin`,
SHA-256 `01754f9626643a7b0576b815c07a64ab757554ea7cf07081c3fd91ce1ec8c381`.
Each extracted frame has SHA-256
`ba0650bbf331ad3152568f7b7b5540afdd9368d34ffc466a78fca26914185ce9`.

They describe a successful **child** VAS control (`client=0xc1d00002`,
`VAS=0x90f10000`, three local-VRAM levels). They do not identify Nouveau's
golden VAS or prove SexOS's page-table ownership. The R535 header is
[NVIDIA 535.113.01 `ctrl90f1.h`](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/src/common/sdk/nvidia/inc/ctrl/ctrl90f1.h#L251-L315).
