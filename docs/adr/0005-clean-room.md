# ADR-0005: Clean-room process and trademark hygiene

Status: Accepted

## Decision
1. **Spec authors** write `specs/` from public standards and observed, user-visible behaviour of
   desktops in general. They describe *what the user experiences*, never *how another project
   implements it*.
2. **Implementers** (human or agent) work only from `specs/`, ADRs, public standards and our
   dependencies' docs. They must not read other desktop projects' source.
3. **Assets** (themes, icons, cursors, sounds, wallpapers) are original work or permissively licensed
   and recorded in `assets/ATTRIBUTION.md`.
4. **Names**: no third-party product names or trademarks anywhere in the tree. Enforced by
   `cargo xtask check-names` against `scripts/name-denylist.sha256`, which stores SHA-256 hashes of
   lowercase words, so the names themselves never appear in the repository. Names of our actual
   dependencies (Smithay, Slint, zbus, wasmtime, Servo) and of public standards are allowed.
5. Every review includes the clean-room checklist in `.github/pull_request_template.md`. Since
   2026-12-16 commits go straight to `main` (CLAUDE.md, Issue workflow), so the review is of commits.

## Consequences
- Specs take real effort up front; implementation becomes parallelisable across agents.
- We cannot claim compatibility with any specific existing desktop; we claim conformance to standards.
