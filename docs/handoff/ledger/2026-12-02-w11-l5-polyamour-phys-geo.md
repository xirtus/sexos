# Wave 11, Lane 5 — Polyamour PBD Physics & Procedural Geometry Nodes

- **Branch**: `next-wave/w11-l5-polyamour-phys-geo`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Scope**: `apps/polyamour/`, `docs/handoff/ledger/2026-12-02-w11-l5-polyamour-phys-geo.md`

## Deliverables

1. **`apps/polyamour/src/pbd_physics.rs` — Position-Based Dynamics (Cloth & Rigid-Body Collisions)**
   - `PbdCloth`: Verlet / PBD particle solver with `PbdCloth::grid` builder generating structural (1-hop), shear (diagonal), and bend (2-hop) `DistanceConstraint`s plus CCW triangle connectivity.
   - Supports pinned vertices (`inv_mass == 0.0`), gravity, per-triangle aerodynamic `WindField` drag (with per-particle fallback), velocity damping, iteration-normalized constraint stiffness, and ground-plane (`PlaneCollider`), `SphereCollider`, and `Aabb` collision projection with surface friction.
   - `RigidBodyWorld` & `RigidBodyAabb`: impulse-based 3D AABB rigid-body solver with pairwise AABB-AABB (`resolve_aabb_pair_impulse`), plane-AABB, and sphere-AABB resolution (restitution + Coulomb friction + Baumgarte positional correction).
   - 7 unit tests covering cloth grid constraint counts, pinned cloth hanging under gravity, wind billowing, ground-plane + sphere draping, elastic head-on AABB velocity exchange, static pedestal stacking, and restitution rebound.

2. **`apps/polyamour/src/geo_nodes.rs` — Procedural Geometry Nodes DAG Evaluator**
   - `GeoNodeGraph`: DAG node evaluator with 3-color DFS topological sorting, cycle detection (`GeoEvalError::CycleDetected`), socket type checking (`GeoEvalError::TypeMismatch`), and per-evaluation memoization so diamond DAGs evaluate shared upstream nodes once.
   - Implemented all 8 node operations (`GeoNodeOp`):
     - `Grid` (subdivided XY plane, `+Z` normal)
     - `UvSphere` (watertight pole fans + quad strips along `±Z`)
     - `Transform` (SRT on meshes & point clouds; flips triangle winding on negative scale determinant)
     - `NoiseDisplace` (deterministic 3D fBM value noise along smooth vertex normals or 3-axis vector noise)
     - `ScatterPointsOnFaces` (area-weighted CDF + uniform barycentric SplitMix64 sampling with optional normal alignment)
     - `InstanceOnPoints` (stamps transformed instance meshes onto point clouds)
     - `JoinGeometry` (combines multiple meshes or point clouds)
     - `MergeByDistance` (3D spatial hash-grid vertex welding + degenerate face removal)
   - 6 unit tests covering primitive topology/bounds, negative-scale winding flip, deterministic normal noise displacement, end-to-end terrain + scattered instanced rocks diamond DAG, seam vertex welding, and cycle/type-mismatch error handling.

3. **Module Wiring**
   - Exposed `pub mod geo_nodes;` and `pub mod pbd_physics;` in `apps/polyamour/src/lib.rs`.

## Verification

- `cargo test --locked --release -p polyamour --lib`: **234 passed, 0 failed, 1 ignored** (including 7 `pbd_physics` tests and 6 `geo_nodes` tests, zero compiler warnings).
