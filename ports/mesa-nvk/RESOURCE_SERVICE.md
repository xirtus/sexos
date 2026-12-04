# GA104 bounded VRAM service

Building sexgpu-nv with `nvk-resource-service` replaces the automatic memory-list diagnostic with an on-demand operation. A native caller with a GPU endpoint uses resource.h to enqueue an allocation, waits for the PD53 reply, and can free the returned handle from the same task. Serialize calls at the PD level because replies share the caller domain inbox.

This build accepts one allocation in the first boot GPU generation, with size 32768 and alignment 4096. The service checks the exclusive BOOT lease, framebuffer and sleeping display heads, reserves an extent in the host VRAM pool, and registers it with R535. It sends the client handle after successful registration and quiet postflight. Free acknowledges removal of the never-bound registration, and the physical reservation remains occupied until reset. An abandoned object also remains reserved through reset. A new service incarnation cannot reissue the handle. The default service responds unavailable to resource calls.

This is a transport slice for Mesa 25.0.3 nvkmd allocation and destruction. GPU VA, CPU mappings, execution and Vulkan synchronization still require backend operations. No Vulkan heap or queue capability is advertised by this slice.
