# GA104 Mesa add-one queue fixture

Build sexgpu-nv with `nvk-submit-service` for an exclusive first-epoch GR
diagnostic. The firmware, private GPU address space, channel, and doorbell
must pass the existing GA104/R535 add-one admission before the service accepts
a context request. This feature replaces the automatic fixture dispatch with
an explicit PDX request. Other builds reply unavailable to the fixture opcode.

PDX opcode `0x4e565301` uses three argument words:

| Operation | arg0 | arg1 | arg2 | Success value |
| --- | --- | --- | --- | --- |
| Create | 1 | Version 1 | Flags 0 | Context handle, tag `0x4e53` and service epoch |
| Dispatch | 2 | Context handle | Fixture ID 1 | Accepted timeline point 1 |
| Poll | 3 | Context handle | Timeline point 1 | 0 pending, 1 complete |

Reply values `UINT64_MAX - 1` through `UINT64_MAX - 4` mean invalid,
unavailable, busy, and lost, respectively. Only the creating PD and task can
dispatch and poll. The first dispatch consumes the context's only submission
slot. Acceptance follows ring publication. Completion requires the expected
GPU GET/PUT of 1, verified shader data, an unchanged zero fence guard, and
quiet channel/RM/VT-d observations. The service derives the timeline signal
from those checks. A failure at or after publication makes the point lost. The
hardware and DMA owners stay live through reset.

`submit.h` exposes the request and reply helpers. The caller serializes PDX
requests with its other PD53 calls and dispatches their type-1 replies from
PD 53 through the shared inbox. A caller that loses its dispatch reply can
poll point 1 directly. There is no destroy request or context recycling.

The service accepts only the pinned Mesa 25.0.3 SM86 add-one fixture. Arbitrary
command buffers, resource BO/VM binding, multi-point synchronization, Vulkan
device advertisement and ICD registration require separate implementation.
