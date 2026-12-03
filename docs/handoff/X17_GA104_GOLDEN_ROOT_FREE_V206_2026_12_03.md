# x17 GA104 golden GR root FREE: signed v206

The [v205 result](X17_GA104_GOLDEN_ROOT_FREE_V205_2026_12_03.md)
stopped before root FREE because the identity guard examined the child RM
tree. v206 carries the original golden tree into the teardown and checks its
ready identity before sending the exact root `RM_FREE` request. The reply,
250 ms quiet window, CHRAM, GSP events, and VT-d faults remain mandatory
postflight checks. All DMA and GSP backing remain retained.

Physical result is pending.
