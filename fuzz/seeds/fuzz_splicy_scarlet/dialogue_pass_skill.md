---
name: Dialogue Pass
trigger: /dialogue-pass
model: claude/claude-sonnet-4-5
job: rough_cut
description: Remove dead air, filler words, and retakes while preserving natural pacing.
---
1. Detect dead-air spans longer than 800ms.
2. Flag filler words and false-start retakes.
3. Emit non-destructive EditCutList deletions.
