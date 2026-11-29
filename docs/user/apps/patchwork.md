# Patchwork (Application Store)

> **Identity Note**: **Patchwork** (`apps/store`, program `/bin/sexshop`) is the official application store and package manager for SexOS. Its name comes from the fabric theme (`docs/DESIGN_GUARDRAILS.md` §6): every program you graft is a new patch sewn into the system. It was called **sexshop** until 2026-11-29; `sexshop`, `sex-shop` and `store` still open it.

**Patchwork** is a package distribution and application discovery manager. Every package distributed through Patchwork is cryptographically signed, sandboxed, and verified before it is grafted. It provides both a graphical catalog browser and direct command-line operations in Spindle.

---

## Launching Patchwork

- **Graphical Store**:
  ```text
  patchwork                   # Launch the visual store with network & package authority
  run +net +pkg sexshop       # The same, spelled out (the program file keeps the name sexshop)
  ```
- **From Voyeur**: Press **`Super+D`**, type `patchwork` (or `store`), and press **`Enter`**.

---

## Command-Line Operations in Spindle

Spindle includes built-in commands for controlling Patchwork:

```text
store refresh                 # Fetch newest signed package catalogs from trusted mirrors
store search audio            # Search packages matching "audio"
store get moan                # Download, verify cryptographic signature, and graft Moan
store upgrade                 # Upgrade all grafted packages to their latest signed versions
store remove oldapp           # Prune an application and clear its binary
pkg rollback moan             # Roll back an application immediately to its previous version
```

---

## Package Architecture & Security

### 1. Cryptographic Signatures
All SexOS packages (`.pkg`) are verified using Ed25519 signatures and SHA-256 digests. If a package has been tampered with or contains invalid checksums, Patchwork refuses extraction.

### 2. First-Run Grant Review
When an application is grafted and launched for the first time, Patchwork and **Collar** present a clear grant request summary:
- Does this app ask for network communication?
- Does this app require microphone or camera access?
- You have complete control to approve or permanently decline any requested authority.

### 3. Per-Package A/B Rollback
Upgrades are non-destructive:
- When you upgrade an application, Patchwork preserves the previous release binary in a reserved rollback directory (`/system/packages/prev/<name>`).
- If a new software version exhibits a bug or regression, running `pkg rollback <name>` restores the previous known-good binary in milliseconds without re-downloading.

### 4. Custom Third-Party Repositories
You can add third-party developer repositories by maintaining trusted mirrors in `/system/packages/repos.txt`. Each repository maintains its own verified signing keys, preventing cross-repository package hijacking.
