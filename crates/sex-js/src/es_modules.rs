// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` ES2022 Module Loader, Resolver & Live-Binding Graph.
//!
//! Provides:
//! - Static ES2022 `import` / `export` parser supporting:
//!   - Named imports (`import { a as b } from "./x.js"`)
//!   - Default imports (`import def from "./x.js"`)
//!   - Namespace imports (`import * as ns from "./x.js"`)
//!   - Combined default + named/namespace imports (`import def, { a } from "./x.js"`)
//!   - Side-effect imports (`import "./init.js"`)
//!   - Local declarations (`export const/let/var/function/async function/class ...`)
//!   - Export lists (`export { a, b as c }`)
//!   - Default exports (`export default ...`)
//!   - Re-exports (`export { a as b } from "./x.js"`, `export * from "./x.js"`, `export * as ns from "./x.js"`)
//! - Specifier resolution supporting relative paths (`./`, `../`), root-relative
//!   paths (`/`), absolute URLs (`https://`, `http://`, `sex://`), and WHATWG
//!   [`ImportMap`] exact & longest-prefix mappings.
//! - Tarjan Strongly Connected Components (SCC) + topological evaluation ordering
//!   with circular-dependency live-binding resolution ([`ResolvedBinding`] and
//!   [`LiveBindingStore`]).
//! - Strict module-graph immutability enforcement once frozen/linked.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Compact numeric identifier for a [`ModuleRecord`] inside a [`ModuleGraph`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModuleId(pub u32);

impl ModuleId {
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Errors produced during ES module parsing, resolution, linking, or graph mutation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModuleError {
    ParseError { line: usize, message: String },
    UnresolvedSpecifier { from: String, specifier: String },
    MissingModule(String),
    DuplicateModule(String),
    MissingExport { module: String, name: String },
    AmbiguousExport { module: String, name: String },
    GraphFrozen,
    NotLinked,
}

/// Kind of ES2022 `import` binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportKind {
    /// `import { imported as local } from "..."` (when unaliased, `local == imported`).
    Named { imported: String, local: String },
    /// `import local from "..."` (imports `"default"`).
    Default { local: String },
    /// `import * as local from "..."` (imports the module namespace object).
    Namespace { local: String },
    /// `import "..."` (evaluates module for side effects only).
    SideEffect,
}

/// A parsed `import` directive inside a [`ModuleRecord`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportSpec {
    pub specifier: String,
    pub kind: ImportKind,
}

/// Kind of ES2022 `export` binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportKind {
    /// Local declaration or `export { local as exported }`.
    Local { local: String, exported: String },
    /// `export default ...` (`local` is `Some(name)` if named function/class, else `None`).
    Default { local: Option<String> },
    /// `export { imported as exported } from "specifier"`.
    ReExportNamed {
        specifier: String,
        imported: String,
        exported: String,
    },
    /// `export * from "specifier"`.
    ReExportAll { specifier: String },
    /// `export * as exported from "specifier"`.
    ReExportNamespace { specifier: String, exported: String },
}

/// A parsed `export` directive inside a [`ModuleRecord`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportBinding {
    pub exported_name: String,
    pub kind: ExportKind,
}

/// Resolved live binding linking a local import name to its canonical exporting module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedBinding {
    pub target_module: ModuleId,
    /// Exported symbol name on `target_module` (`"default"` for default imports, `"*"` for namespace).
    pub target_export: String,
    /// `true` if the target module is in the same Tarjan SCC (circular live binding).
    pub is_live_cyclic: bool,
    /// `true` if this binding is a namespace object (`import * as ns` or `export * as ns`).
    pub is_namespace: bool,
}

/// Parsed and linked ES2022 module record.
#[derive(Clone, Debug)]
pub struct ModuleRecord {
    pub id: ModuleId,
    pub url: String,
    pub source: String,
    pub imports: Vec<ImportSpec>,
    pub exports: Vec<ExportBinding>,
    /// Resolved direct dependency module IDs in source order (deduplicated).
    pub dependencies: Vec<ModuleId>,
    /// Map from local imported identifier -> resolved live binding.
    pub resolved_imports: BTreeMap<String, ResolvedBinding>,
    /// Tarjan Strongly Connected Component index assigned during linking.
    pub scc_id: usize,
}

impl ModuleRecord {
    /// Returns the resolved live binding for `local_name`, if imported.
    #[inline]
    pub fn resolve_import(&self, local_name: &str) -> Option<&ResolvedBinding> {
        self.resolved_imports.get(local_name)
    }

    /// Returns `true` if this module directly declares a local or default export named `name`.
    pub fn has_direct_export(&self, name: &str) -> bool {
        self.exports.iter().any(|e| match &e.kind {
            ExportKind::Local { exported, .. } => exported == name,
            ExportKind::Default { .. } => name == "default",
            ExportKind::ReExportNamed { exported, .. } => exported == name,
            ExportKind::ReExportNamespace { exported, .. } => exported == name,
            ExportKind::ReExportAll { .. } => false,
        })
    }
}

/// WHATWG-style Import Map supporting exact matches and longest trailing-`/` prefix rules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportMap {
    imports: BTreeMap<String, String>,
}

impl ImportMap {
    pub fn new() -> Self {
        Self {
            imports: BTreeMap::new(),
        }
    }

    /// Inserts an exact specifier mapping (e.g. `"react"` -> `"/vendor/react.js"`)
    /// or a prefix mapping ending in `/` (e.g. `"@app/"` -> `"/src/app/"`).
    pub fn insert(&mut self, key: impl Into<String>, target: impl Into<String>) {
        self.imports.insert(key.into(), target.into());
    }

    /// Resolves `specifier` against this import map (exact match first, then longest `/` prefix).
    pub fn lookup(&self, specifier: &str) -> Option<String> {
        if let Some(exact) = self.imports.get(specifier) {
            return Some(exact.clone());
        }
        let mut best_prefix: Option<(&str, &str)> = None;
        for (k, v) in &self.imports {
            if k.ends_with('/') && specifier.starts_with(k.as_str()) {
                match best_prefix {
                    Some((prev_k, _)) if k.len() <= prev_k.len() => {}
                    _ => best_prefix = Some((k.as_str(), v.as_str())),
                }
            }
        }
        best_prefix.map(|(prefix, target)| {
            let suffix = &specifier[prefix.len()..];
            let mut out = String::with_capacity(target.len() + suffix.len());
            out.push_str(target);
            out.push_str(suffix);
            out
        })
    }
}

/// Runtime value cell for verifying ES2022 live-binding semantics (including TDZ).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindingValue {
    /// Temporal Dead Zone (binding allocated before module evaluation initializes it).
    Uninitialized,
    Undefined,
    Bool(bool),
    Int(i64),
    Str(String),
}

/// Live-binding environment store backing a linked [`ModuleGraph`].
///
/// Updates to an exporting module's binding are immediately visible through any
/// importing module's [`ResolvedBinding`], including across circular dependencies.
#[derive(Clone, Debug, Default)]
pub struct LiveBindingStore {
    /// Canonical storage keyed by `(exporting_module_id, exported_name)`.
    cells: BTreeMap<(ModuleId, String), BindingValue>,
}

impl LiveBindingStore {
    pub fn new() -> Self {
        Self {
            cells: BTreeMap::new(),
        }
    }

    /// Allocates a binding cell in `Uninitialized` (TDZ) state.
    pub fn declare(&mut self, module: ModuleId, export_name: impl Into<String>) {
        self.cells
            .entry((module, export_name.into()))
            .or_insert(BindingValue::Uninitialized);
    }

    /// Sets/mutates an exported binding's live value on `module`.
    pub fn set(&mut self, module: ModuleId, export_name: impl Into<String>, value: BindingValue) {
        self.cells.insert((module, export_name.into()), value);
    }

    /// Reads an exported binding's current live value directly from `module`.
    pub fn get(&self, module: ModuleId, export_name: &str) -> Option<&BindingValue> {
        self.cells.get(&(module, String::from(export_name)))
    }

    /// Reads the live value seen through a [`ResolvedBinding`] in an importing module.
    pub fn read_resolved(&self, binding: &ResolvedBinding) -> Option<&BindingValue> {
        self.get(binding.target_module, &binding.target_export)
    }
}

/// ES2022 Module Dependency Graph with Tarjan SCC topological ordering and immutability lock.
#[derive(Clone, Debug)]
pub struct ModuleGraph {
    modules: Vec<ModuleRecord>,
    url_to_id: BTreeMap<String, ModuleId>,
    import_map: ImportMap,
    /// Strongly connected components computed by Tarjan's algorithm in reverse topological order
    /// (dependencies appear before dependents).
    sccs: Vec<Vec<ModuleId>>,
    /// Flattened topological evaluation order (dependencies before dependents).
    eval_order: Vec<ModuleId>,
    linked: bool,
    frozen: bool,
}

impl Default for ModuleGraph {
    fn default() -> Self {
        Self::new()
    }
}

impl ModuleGraph {
    /// Creates a new mutable, unlinked [`ModuleGraph`].
    pub fn new() -> Self {
        Self {
            modules: Vec::new(),
            url_to_id: BTreeMap::new(),
            import_map: ImportMap::new(),
            sccs: Vec::new(),
            eval_order: Vec::new(),
            linked: false,
            frozen: false,
        }
    }

    /// Returns `true` if the module graph has been frozen against further mutation.
    #[inline]
    pub const fn is_frozen(&self) -> bool {
        self.frozen
    }

    /// Returns `true` if [`Self::link`] has succeeded on the current graph.
    #[inline]
    pub const fn is_linked(&self) -> bool {
        self.linked
    }

    /// Number of modules registered in this graph.
    #[inline]
    pub fn len(&self) -> usize {
        self.modules.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.modules.is_empty()
    }

    /// Freezes the graph so any subsequent mutation returns [`ModuleError::GraphFrozen`].
    pub fn freeze(&mut self) {
        self.frozen = true;
    }

    /// Replaces the graph's [`ImportMap`]. Fails if the graph is frozen.
    pub fn set_import_map(&mut self, map: ImportMap) -> Result<(), ModuleError> {
        if self.frozen {
            return Err(ModuleError::GraphFrozen);
        }
        self.import_map = map;
        self.linked = false;
        Ok(())
    }

    /// Adds a single entry to the graph's [`ImportMap`]. Fails if the graph is frozen.
    pub fn add_import_map_entry(
        &mut self,
        key: impl Into<String>,
        target: impl Into<String>,
    ) -> Result<(), ModuleError> {
        if self.frozen {
            return Err(ModuleError::GraphFrozen);
        }
        self.import_map.insert(key, target);
        self.linked = false;
        Ok(())
    }

    /// Parses and registers a module at `url`. Fails if the graph is frozen or `url` already exists.
    pub fn add_module(
        &mut self,
        url: impl Into<String>,
        source: impl Into<String>,
    ) -> Result<ModuleId, ModuleError> {
        if self.frozen {
            return Err(ModuleError::GraphFrozen);
        }
        let raw_url = url.into();
        let norm_url = normalize_url(&raw_url);
        if self.url_to_id.contains_key(&norm_url) {
            return Err(ModuleError::DuplicateModule(norm_url));
        }

        let src = source.into();
        let (imports, exports) = parse_module_source(&src)?;
        let id = ModuleId(self.modules.len() as u32);
        self.url_to_id.insert(norm_url.clone(), id);
        self.modules.push(ModuleRecord {
            id,
            url: norm_url,
            source: src,
            imports,
            exports,
            dependencies: Vec::new(),
            resolved_imports: BTreeMap::new(),
            scc_id: 0,
        });
        self.linked = false;
        Ok(id)
    }

    /// Looks up a [`ModuleId`] by URL.
    pub fn module_id(&self, url: &str) -> Option<ModuleId> {
        self.url_to_id.get(&normalize_url(url)).copied()
    }

    /// Returns a read-only reference to a [`ModuleRecord`].
    #[inline]
    pub fn module(&self, id: ModuleId) -> Option<&ModuleRecord> {
        self.modules.get(id.index())
    }

    /// Resolves `specifier` relative to `base_url`, consulting the [`ImportMap`] first.
    pub fn resolve_specifier(&self, base_url: &str, specifier: &str) -> Result<String, ModuleError> {
        if let Some(mapped) = self.import_map.lookup(specifier) {
            return Ok(normalize_url(&mapped));
        }
        resolve_relative_url(base_url, specifier)
    }

    /// Links all modules, resolves dependencies & live bindings (including `export * from`
    /// and circular SCCs), computes Tarjan SCCs and topological evaluation order, and
    /// freezes the graph to guarantee immutability.
    pub fn link_and_freeze(&mut self) -> Result<&[ModuleId], ModuleError> {
        self.link()?;
        self.freeze();
        Ok(&self.eval_order)
    }

    /// Links all modules without freezing yet. Fails if the graph is already frozen.
    pub fn link(&mut self) -> Result<&[ModuleId], ModuleError> {
        if self.frozen {
            return Err(ModuleError::GraphFrozen);
        }

        let count = self.modules.len();

        // 1. Resolve direct dependencies for every module (imports + re-exports).
        let mut all_deps: Vec<Vec<ModuleId>> = vec![Vec::new(); count];
        for i in 0..count {
            let base_url = self.modules[i].url.clone();
            let mut seen = BTreeSet::new();
            let mut deps = Vec::new();

            let mut specs: Vec<String> = Vec::new();
            for imp in &self.modules[i].imports {
                specs.push(imp.specifier.clone());
            }
            for exp in &self.modules[i].exports {
                match &exp.kind {
                    ExportKind::ReExportNamed { specifier, .. }
                    | ExportKind::ReExportAll { specifier }
                    | ExportKind::ReExportNamespace { specifier, .. } => {
                        specs.push(specifier.clone());
                    }
                    ExportKind::Local { .. } | ExportKind::Default { .. } => {}
                }
            }

            for spec in specs {
                let resolved_url = self.resolve_specifier(&base_url, &spec)?;
                let dep_id = *self
                    .url_to_id
                    .get(&resolved_url)
                    .ok_or_else(|| ModuleError::MissingModule(resolved_url.clone()))?;
                if seen.insert(dep_id) {
                    deps.push(dep_id);
                }
            }
            all_deps[i] = deps;
        }

        for (i, deps) in all_deps.into_iter().enumerate() {
            self.modules[i].dependencies = deps;
            self.modules[i].resolved_imports.clear();
        }

        // 2. Run Tarjan's SCC algorithm over dependency edges (u -> dep).
        //    Tarjan pops SCCs in reverse topological order: leaves (dependencies) come first!
        let (sccs, module_scc) = compute_tarjan_sccs(&self.modules);
        for (i, &scc_idx) in module_scc.iter().enumerate() {
            self.modules[i].scc_id = scc_idx;
        }

        // 3. Build flattened topological evaluation order (dependencies before dependents).
        let mut eval_order = Vec::with_capacity(count);
        for scc in &sccs {
            eval_order.extend_from_slice(scc);
        }

        // 4. Resolve every import binding (handling re-exports, `export *`, and circular SCCs).
        for i in 0..count {
            let importer_id = ModuleId(i as u32);
            let importer_url = self.modules[i].url.clone();
            let importer_scc = self.modules[i].scc_id;
            let imports = self.modules[i].imports.clone();

            let mut resolved_map = BTreeMap::new();
            for imp in imports {
                let target_url = self.resolve_specifier(&importer_url, &imp.specifier)?;
                let target_id = *self
                    .url_to_id
                    .get(&target_url)
                    .ok_or_else(|| ModuleError::MissingModule(target_url.clone()))?;

                match imp.kind {
                    ImportKind::SideEffect => {}
                    ImportKind::Namespace { local } => {
                        let is_live_cyclic =
                            importer_scc == self.modules[target_id.index()].scc_id
                                && sccs[importer_scc].len() > 1;
                        resolved_map.insert(
                            local,
                            ResolvedBinding {
                                target_module: target_id,
                                target_export: String::from("*"),
                                is_live_cyclic,
                                is_namespace: true,
                            },
                        );
                    }
                    ImportKind::Default { local } => {
                        let mut visited = BTreeSet::new();
                        let mut binding =
                            self.resolve_export(target_id, "default", &mut visited)?;
                        if importer_scc == self.modules[binding.target_module.index()].scc_id
                            && (sccs[importer_scc].len() > 1 || binding.target_module == importer_id)
                        {
                            binding.is_live_cyclic = true;
                        }
                        resolved_map.insert(local, binding);
                    }
                    ImportKind::Named { imported, local } => {
                        let mut visited = BTreeSet::new();
                        let mut binding =
                            self.resolve_export(target_id, &imported, &mut visited)?;
                        if importer_scc == self.modules[binding.target_module.index()].scc_id
                            && (sccs[importer_scc].len() > 1 || binding.target_module == importer_id)
                        {
                            binding.is_live_cyclic = true;
                        }
                        resolved_map.insert(local, binding);
                    }
                }
            }
            self.modules[i].resolved_imports = resolved_map;
        }

        self.sccs = sccs;
        self.eval_order = eval_order;
        self.linked = true;
        Ok(&self.eval_order)
    }

    /// Recursively resolves `export_name` on `module_id` (following `export { ... } from`
    /// and `export * from` while preventing infinite recursion and detecting ambiguity).
    fn resolve_export(
        &self,
        module_id: ModuleId,
        export_name: &str,
        visited: &mut BTreeSet<(ModuleId, String)>,
    ) -> Result<ResolvedBinding, ModuleError> {
        let key = (module_id, String::from(export_name));
        if !visited.insert(key) {
            return Err(ModuleError::MissingExport {
                module: self.modules[module_id.index()].url.clone(),
                name: String::from(export_name),
            });
        }

        let record = &self.modules[module_id.index()];

        // Direct local / default / named re-export / namespace re-export match first.
        for exp in &record.exports {
            match &exp.kind {
                ExportKind::Local { exported, .. } if exported == export_name => {
                    return Ok(ResolvedBinding {
                        target_module: module_id,
                        target_export: exported.clone(),
                        is_live_cyclic: false,
                        is_namespace: false,
                    });
                }
                ExportKind::Default { .. } if export_name == "default" => {
                    return Ok(ResolvedBinding {
                        target_module: module_id,
                        target_export: String::from("default"),
                        is_live_cyclic: false,
                        is_namespace: false,
                    });
                }
                ExportKind::ReExportNamespace {
                    specifier,
                    exported,
                } if exported == export_name => {
                    let target_url = self.resolve_specifier(&record.url, specifier)?;
                    let target_id = *self
                        .url_to_id
                        .get(&target_url)
                        .ok_or(ModuleError::MissingModule(target_url))?;
                    return Ok(ResolvedBinding {
                        target_module: target_id,
                        target_export: String::from("*"),
                        is_live_cyclic: false,
                        is_namespace: true,
                    });
                }
                ExportKind::ReExportNamed {
                    specifier,
                    imported,
                    exported,
                } if exported == export_name => {
                    let target_url = self.resolve_specifier(&record.url, specifier)?;
                    let target_id = *self
                        .url_to_id
                        .get(&target_url)
                        .ok_or(ModuleError::MissingModule(target_url))?;
                    return self.resolve_export(target_id, imported, visited);
                }
                _ => {}
            }
        }

        // ES2022 §16.2.1.6.3: `export * from` never forwards `"default"`.
        if export_name == "default" {
            return Err(ModuleError::MissingExport {
                module: record.url.clone(),
                name: String::from("default"),
            });
        }

        // Search `export * from "..."` targets; detect ambiguity if two distinct targets export it.
        let mut star_match: Option<ResolvedBinding> = None;
        for exp in &record.exports {
            if let ExportKind::ReExportAll { specifier } = &exp.kind {
                let target_url = self.resolve_specifier(&record.url, specifier)?;
                let target_id = *self
                    .url_to_id
                    .get(&target_url)
                    .ok_or(ModuleError::MissingModule(target_url))?;
                match self.resolve_export(target_id, export_name, visited) {
                    Ok(found) => {
                        if let Some(prev) = &star_match {
                            if prev.target_module != found.target_module
                                || prev.target_export != found.target_export
                            {
                                return Err(ModuleError::AmbiguousExport {
                                    module: record.url.clone(),
                                    name: String::from(export_name),
                                });
                            }
                        } else {
                            star_match = Some(found);
                        }
                    }
                    Err(ModuleError::MissingExport { .. }) => {}
                    Err(e) => return Err(e),
                }
            }
        }

        star_match.ok_or_else(|| ModuleError::MissingExport {
            module: record.url.clone(),
            name: String::from(export_name),
        })
    }

    /// Returns the topological evaluation order (dependencies before dependents).
    pub fn evaluation_order(&self) -> Result<&[ModuleId], ModuleError> {
        if !self.linked {
            return Err(ModuleError::NotLinked);
        }
        Ok(&self.eval_order)
    }

    /// Returns the Tarjan strongly-connected components in evaluation order.
    pub fn sccs(&self) -> Result<&[Vec<ModuleId>], ModuleError> {
        if !self.linked {
            return Err(ModuleError::NotLinked);
        }
        Ok(&self.sccs)
    }

    /// Returns `true` if the linked module graph contains any circular dependency.
    pub fn has_cycles(&self) -> bool {
        if !self.linked {
            return false;
        }
        self.sccs.iter().any(|scc| {
            scc.len() > 1
                || scc.first().map_or(false, |&id| {
                    self.modules[id.index()].dependencies.contains(&id)
                })
        })
    }

    /// Creates a [`LiveBindingStore`] pre-populated with TDZ (`Uninitialized`) cells for
    /// all local and default exports across the linked graph.
    pub fn create_live_store(&self) -> Result<LiveBindingStore, ModuleError> {
        if !self.linked {
            return Err(ModuleError::NotLinked);
        }
        let mut store = LiveBindingStore::new();
        for m in &self.modules {
            for exp in &m.exports {
                match &exp.kind {
                    ExportKind::Local { exported, .. } => {
                        store.declare(m.id, exported.clone());
                    }
                    ExportKind::Default { .. } => {
                        store.declare(m.id, "default");
                    }
                    ExportKind::ReExportNamed { .. }
                    | ExportKind::ReExportAll { .. }
                    | ExportKind::ReExportNamespace { .. } => {}
                }
            }
        }
        Ok(store)
    }
}

// ---------------------------------------------------------------------------
// Tarjan's Strongly Connected Components (SCC)
// ---------------------------------------------------------------------------

fn compute_tarjan_sccs(modules: &[ModuleRecord]) -> (Vec<Vec<ModuleId>>, Vec<usize>) {
    struct TarjanState {
        index: usize,
        indices: Vec<Option<usize>>,
        lowlink: Vec<usize>,
        on_stack: Vec<bool>,
        stack: Vec<usize>,
        sccs: Vec<Vec<ModuleId>>,
        module_scc: Vec<usize>,
    }

    fn strongconnect(v: usize, modules: &[ModuleRecord], st: &mut TarjanState) {
        st.indices[v] = Some(st.index);
        st.lowlink[v] = st.index;
        st.index += 1;
        st.stack.push(v);
        st.on_stack[v] = true;

        for &dep in &modules[v].dependencies {
            let w = dep.index();
            if st.indices[w].is_none() {
                strongconnect(w, modules, st);
                if st.lowlink[w] < st.lowlink[v] {
                    st.lowlink[v] = st.lowlink[w];
                }
            } else if st.on_stack[w] {
                let w_idx = st.indices[w].unwrap();
                if w_idx < st.lowlink[v] {
                    st.lowlink[v] = w_idx;
                }
            }
        }

        if Some(st.lowlink[v]) == st.indices[v] {
            let scc_id = st.sccs.len();
            let mut component = Vec::new();
            while let Some(w) = st.stack.pop() {
                st.on_stack[w] = false;
                st.module_scc[w] = scc_id;
                component.push(ModuleId(w as u32));
                if w == v {
                    break;
                }
            }
            st.sccs.push(component);
        }
    }

    let n = modules.len();
    let mut st = TarjanState {
        index: 0,
        indices: vec![None; n],
        lowlink: vec![0; n],
        on_stack: vec![false; n],
        stack: Vec::new(),
        sccs: Vec::new(),
        module_scc: vec![0; n],
    };

    for v in 0..n {
        if st.indices[v].is_none() {
            strongconnect(v, modules, &mut st);
        }
    }

    (st.sccs, st.module_scc)
}

// ---------------------------------------------------------------------------
// URL & Specifier Resolution
// ---------------------------------------------------------------------------

fn split_scheme_and_authority(url: &str) -> (Option<&str>, &str) {
    if let Some(pos) = url.find("://") {
        let after_scheme = pos + 3;
        if let Some(slash) = url[after_scheme..].find('/') {
            let split_at = after_scheme + slash;
            (Some(&url[..split_at]), &url[split_at..])
        } else {
            (Some(url), "/")
        }
    } else {
        (None, url)
    }
}

fn normalize_path(path: &str) -> String {
    let leading_slash = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if let Some(&last) = parts.last() {
                    if last != ".." {
                        parts.pop();
                        continue;
                    }
                }
                if !leading_slash {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let mut out = String::new();
    if leading_slash {
        out.push('/');
    }
    for (i, seg) in parts.iter().enumerate() {
        if i > 0 {
            out.push('/');
        }
        out.push_str(seg);
    }
    if out.is_empty() && leading_slash {
        out.push('/');
    }
    out
}

fn normalize_url(url: &str) -> String {
    let (prefix, path) = split_scheme_and_authority(url);
    let norm = normalize_path(path);
    match prefix {
        Some(p) => {
            let mut out = String::with_capacity(p.len() + norm.len());
            out.push_str(p);
            out.push_str(&norm);
            out
        }
        None => norm,
    }
}

fn resolve_relative_url(base_url: &str, specifier: &str) -> Result<String, ModuleError> {
    if specifier.contains("://") {
        return Ok(normalize_url(specifier));
    }
    if specifier.starts_with('/') {
        let (prefix, _) = split_scheme_and_authority(base_url);
        let norm = normalize_path(specifier);
        return Ok(match prefix {
            Some(p) => format!("{p}{norm}"),
            None => norm,
        });
    }
    if specifier.starts_with("./") || specifier.starts_with("../") {
        let (prefix, base_path) = split_scheme_and_authority(base_url);
        let base_dir = match base_path.rfind('/') {
            Some(idx) => &base_path[..=idx],
            None => "",
        };
        let mut combined = String::with_capacity(base_dir.len() + specifier.len());
        combined.push_str(base_dir);
        combined.push_str(specifier);
        let norm = normalize_path(&combined);
        return Ok(match prefix {
            Some(p) => format!("{p}{norm}"),
            None => norm,
        });
    }
    Err(ModuleError::UnresolvedSpecifier {
        from: String::from(base_url),
        specifier: String::from(specifier),
    })
}

// ---------------------------------------------------------------------------
// ES2022 Static Import / Export Parser
// ---------------------------------------------------------------------------

/// Parses ES2022 static `import` and `export` statements from module source text.
pub fn parse_module_source(source: &str) -> Result<(Vec<ImportSpec>, Vec<ExportBinding>), ModuleError> {
    let cleaned = strip_comments(source);
    let mut imports = Vec::new();
    let mut exports = Vec::new();

    for (line_idx, raw_stmt) in split_statements(&cleaned).into_iter().enumerate() {
        let line = line_idx + 1;
        let stmt = raw_stmt.trim();
        if stmt.is_empty() {
            continue;
        }
        if is_keyword_prefix(stmt, "import") {
            let rest = stmt["import".len()..].trim();
            // Skip dynamic `import(...)` or `import.meta`.
            if rest.starts_with('(') || rest.starts_with('.') {
                continue;
            }
            parse_import_stmt(rest, line, &mut imports)?;
        } else if is_keyword_prefix(stmt, "export") {
            let rest = stmt["export".len()..].trim();
            parse_export_stmt(rest, line, &mut exports)?;
        }
    }

    Ok((imports, exports))
}

fn is_keyword_prefix(s: &str, kw: &str) -> bool {
    if !s.starts_with(kw) {
        return false;
    }
    match s.as_bytes().get(kw.len()) {
        None => true,
        Some(&b) => !is_ident_char(b as char),
    }
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

fn strip_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    let mut in_quote: Option<u8> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            out.push(b as char);
            if b == b'\\' && i + 1 < bytes.len() {
                i += 1;
                out.push(bytes[i] as char);
            } else if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'\'' || b == b'"' || b == b'`' {
            in_quote = Some(b);
            out.push(b as char);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push(' ');
            continue;
        }
        out.push(b as char);
        i += 1;
    }
    out
}

/// Splits top-level statements by `;` or newline when not inside `{ ... }` or quotes.
fn split_statements(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut brace_depth: usize = 0;
    let mut paren_depth: usize = 0;
    let mut in_quote: Option<char> = None;
    let mut escaped = false;

    for ch in src.chars() {
        if let Some(q) = in_quote {
            cur.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' | '`' => {
                in_quote = Some(ch);
                cur.push(ch);
            }
            '{' => {
                brace_depth += 1;
                cur.push(ch);
            }
            '}' => {
                brace_depth = brace_depth.saturating_sub(1);
                cur.push(ch);
            }
            '(' => {
                paren_depth += 1;
                cur.push(ch);
            }
            ')' => {
                paren_depth = paren_depth.saturating_sub(1);
                cur.push(ch);
            }
            ';' | '\n' if brace_depth == 0 && paren_depth == 0 => {
                let trimmed = cur.trim();
                if !trimmed.is_empty() {
                    out.push(String::from(trimmed));
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    let trimmed = cur.trim();
    if !trimmed.is_empty() {
        out.push(String::from(trimmed));
    }
    out
}

fn parse_quoted_string(s: &str, line: usize) -> Result<String, ModuleError> {
    let s = s.trim();
    let quote = s.chars().next().ok_or_else(|| ModuleError::ParseError {
        line,
        message: String::from("expected quoted module specifier"),
    })?;
    if quote != '"' && quote != '\'' {
        return Err(ModuleError::ParseError {
            line,
            message: format!("expected quote for specifier, found '{quote}'"),
        });
    }
    let inner = &s[1..];
    let end = inner.find(quote).ok_or_else(|| ModuleError::ParseError {
        line,
        message: String::from("unterminated module specifier string"),
    })?;
    Ok(String::from(&inner[..end]))
}

fn split_clause_and_from(s: &str) -> Option<(&str, &str)> {
    // Search for `from` outside braces/quotes from the right so `export { from }` still works.
    let bytes = s.as_bytes();
    let mut brace_depth: usize = 0;
    let mut in_quote: Option<u8> = None;
    let mut last_from: Option<usize> = None;

    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' | b'"' => in_quote = Some(b),
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            _ if brace_depth == 0 && bytes[i..].starts_with(b"from") => {
                let before_ok = i == 0 || !is_ident_char(bytes[i - 1] as char);
                let after_ok = i + 4 >= bytes.len() || !is_ident_char(bytes[i + 4] as char);
                if before_ok && after_ok {
                    last_from = Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }

    last_from.map(|pos| (s[..pos].trim(), s[pos + 4..].trim()))
}

fn parse_alias_list(braced: &str, line: usize) -> Result<Vec<(String, String)>, ModuleError> {
    let inner = braced
        .trim()
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .ok_or_else(|| ModuleError::ParseError {
            line,
            message: String::from("expected '{ ... }' binding list"),
        })?;

    let mut out = Vec::new();
    for item in inner.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = item.split_whitespace().collect();
        match tokens.as_slice() {
            [name] => out.push((String::from(*name), String::from(*name))),
            [orig, "as", alias] => out.push((String::from(*orig), String::from(*alias))),
            _ => {
                return Err(ModuleError::ParseError {
                    line,
                    message: format!("invalid binding entry '{item}'"),
                });
            }
        }
    }
    Ok(out)
}

fn parse_import_stmt(
    rest: &str,
    line: usize,
    out: &mut Vec<ImportSpec>,
) -> Result<(), ModuleError> {
    // Side-effect import: `import "./x.js"`
    if rest.starts_with('"') || rest.starts_with('\'') {
        let specifier = parse_quoted_string(rest, line)?;
        out.push(ImportSpec {
            specifier,
            kind: ImportKind::SideEffect,
        });
        return Ok(());
    }

    let (clause, from_part) =
        split_clause_and_from(rest).ok_or_else(|| ModuleError::ParseError {
            line,
            message: String::from("missing 'from' in import statement"),
        })?;
    let specifier = parse_quoted_string(from_part, line)?;

    if clause.starts_with('{') {
        for (imported, local) in parse_alias_list(clause, line)? {
            out.push(ImportSpec {
                specifier: specifier.clone(),
                kind: ImportKind::Named { imported, local },
            });
        }
        return Ok(());
    }

    if clause.starts_with('*') {
        let tokens: Vec<&str> = clause.split_whitespace().collect();
        if tokens.len() == 3 && tokens[0] == "*" && tokens[1] == "as" {
            out.push(ImportSpec {
                specifier,
                kind: ImportKind::Namespace {
                    local: String::from(tokens[2]),
                },
            });
            return Ok(());
        }
        return Err(ModuleError::ParseError {
            line,
            message: format!("invalid namespace import '{clause}'"),
        });
    }

    // Default import, possibly followed by `, { ... }` or `, * as ns`.
    if let Some(comma) = clause.find(',') {
        let def_local = clause[..comma].trim();
        if def_local.is_empty() {
            return Err(ModuleError::ParseError {
                line,
                message: String::from("missing default import identifier"),
            });
        }
        out.push(ImportSpec {
            specifier: specifier.clone(),
            kind: ImportKind::Default {
                local: String::from(def_local),
            },
        });
        let tail = clause[comma + 1..].trim();
        if tail.starts_with('{') {
            for (imported, local) in parse_alias_list(tail, line)? {
                out.push(ImportSpec {
                    specifier: specifier.clone(),
                    kind: ImportKind::Named { imported, local },
                });
            }
            return Ok(());
        } else if tail.starts_with('*') {
            let tokens: Vec<&str> = tail.split_whitespace().collect();
            if tokens.len() == 3 && tokens[0] == "*" && tokens[1] == "as" {
                out.push(ImportSpec {
                    specifier,
                    kind: ImportKind::Namespace {
                        local: String::from(tokens[2]),
                    },
                });
                return Ok(());
            }
        }
        return Err(ModuleError::ParseError {
            line,
            message: format!("invalid combined import clause '{clause}'"),
        });
    }

    // Plain default import: `import foo from "./x.js"`
    out.push(ImportSpec {
        specifier,
        kind: ImportKind::Default {
            local: String::from(clause),
        },
    });
    Ok(())
}

fn parse_export_stmt(
    rest: &str,
    line: usize,
    out: &mut Vec<ExportBinding>,
) -> Result<(), ModuleError> {
    // `export default ...`
    if is_keyword_prefix(rest, "default") {
        let after = rest["default".len()..].trim();
        let local = extract_decl_name(after);
        out.push(ExportBinding {
            exported_name: String::from("default"),
            kind: ExportKind::Default { local },
        });
        return Ok(());
    }

    // `export * from "./x.js"` or `export * as ns from "./x.js"`
    if rest.starts_with('*') {
        let (clause, from_part) =
            split_clause_and_from(rest).ok_or_else(|| ModuleError::ParseError {
                line,
                message: String::from("missing 'from' in export * statement"),
            })?;
        let specifier = parse_quoted_string(from_part, line)?;
        let tokens: Vec<&str> = clause.split_whitespace().collect();
        match tokens.as_slice() {
            ["*"] => {
                out.push(ExportBinding {
                    exported_name: String::from("*"),
                    kind: ExportKind::ReExportAll { specifier },
                });
                return Ok(());
            }
            ["*", "as", alias] => {
                out.push(ExportBinding {
                    exported_name: String::from(*alias),
                    kind: ExportKind::ReExportNamespace {
                        specifier,
                        exported: String::from(*alias),
                    },
                });
                return Ok(());
            }
            _ => {
                return Err(ModuleError::ParseError {
                    line,
                    message: format!("invalid wildcard export '{clause}'"),
                });
            }
        }
    }

    // `export { ... }` or `export { ... } from "./x.js"`
    if rest.starts_with('{') {
        if let Some((clause, from_part)) = split_clause_and_from(rest) {
            let specifier = parse_quoted_string(from_part, line)?;
            for (imported, exported) in parse_alias_list(clause, line)? {
                out.push(ExportBinding {
                    exported_name: exported.clone(),
                    kind: ExportKind::ReExportNamed {
                        specifier: specifier.clone(),
                        imported,
                        exported,
                    },
                });
            }
        } else {
            for (local, exported) in parse_alias_list(rest, line)? {
                out.push(ExportBinding {
                    exported_name: exported.clone(),
                    kind: ExportKind::Local { local, exported },
                });
            }
        }
        return Ok(());
    }

    // Local declaration export: `export const/let/var/function/async function/class <name> ...`
    if let Some(name) = extract_decl_name(rest) {
        out.push(ExportBinding {
            exported_name: name.clone(),
            kind: ExportKind::Local {
                local: name.clone(),
                exported: name,
            },
        });
        return Ok(());
    }

    Err(ModuleError::ParseError {
        line,
        message: format!("unrecognized export syntax: '{rest}'"),
    })
}

fn extract_decl_name(s: &str) -> Option<String> {
    let trimmed = if is_keyword_prefix(s, "async") {
        s["async".len()..].trim()
    } else {
        s
    };
    for kw in ["const", "let", "var", "function*", "function", "class"] {
        if is_keyword_prefix(trimmed, kw) || (kw == "function*" && trimmed.starts_with("function*"))
        {
            let after = trimmed[kw.len()..].trim();
            let after = after.strip_prefix('*').map_or(after, str::trim);
            let name: String = after.chars().take_while(|&c| is_ident_char(c)).collect();
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_es2022_import_and_export_forms() {
        let src = r#"
            // Named, default, namespace, combined, and side-effect imports
            import { a as b, c } from "./x.js";
            import def from './def.js';
            import * as ns from "../ns.js";
            import mainDef, { helper as h } from "./combo.js";
            import "./polyfill.js";

            /* Exports */
            export const answer = 42;
            export async function compute(x) { return x; }
            export { localOne, localTwo as renamedTwo };
            export default class Engine {}
            export { foo as bar } from "./re.js";
            export * from "./star.js";
            export * as subNs from "./sub.js";
        "#;

        let (imports, exports) = parse_module_source(src).unwrap();
        assert_eq!(imports.len(), 7);
        assert_eq!(
            imports[0],
            ImportSpec {
                specifier: String::from("./x.js"),
                kind: ImportKind::Named {
                    imported: String::from("a"),
                    local: String::from("b"),
                },
            }
        );
        assert_eq!(
            imports[1],
            ImportSpec {
                specifier: String::from("./x.js"),
                kind: ImportKind::Named {
                    imported: String::from("c"),
                    local: String::from("c"),
                },
            }
        );
        assert_eq!(
            imports[2].kind,
            ImportKind::Default {
                local: String::from("def")
            }
        );
        assert_eq!(
            imports[3].kind,
            ImportKind::Namespace {
                local: String::from("ns")
            }
        );
        assert_eq!(
            imports[4].kind,
            ImportKind::Default {
                local: String::from("mainDef")
            }
        );
        assert_eq!(
            imports[5].kind,
            ImportKind::Named {
                imported: String::from("helper"),
                local: String::from("h"),
            }
        );
        assert_eq!(imports[6].kind, ImportKind::SideEffect);

        assert_eq!(exports.len(), 8);
        assert_eq!(exports[0].exported_name, "answer");
        assert_eq!(exports[1].exported_name, "compute");
        assert_eq!(exports[2].exported_name, "localOne");
        assert_eq!(exports[3].exported_name, "renamedTwo");
        assert_eq!(exports[4].exported_name, "default");
        assert_eq!(exports[5].exported_name, "bar");
        assert_eq!(exports[6].exported_name, "*");
        assert_eq!(exports[7].exported_name, "subNs");
    }

    #[test]
    fn dag_topological_order_reexports_and_import_map() {
        let mut graph = ModuleGraph::new();
        graph
            .add_import_map_entry("math-lib", "/vendor/math.js")
            .unwrap();
        graph
            .add_import_map_entry("@core/", "/src/core/")
            .unwrap();

        let app = graph
            .add_module(
                "/src/app.js",
                r#"
                import { double as dbl } from "@core/util.js";
                import PI from "math-lib";
                export const result = dbl(PI);
                "#,
            )
            .unwrap();

        let util = graph
            .add_module(
                "/src/core/util.js",
                r#"
                export * from "./base.js";
                "#,
            )
            .unwrap();

        let base = graph
            .add_module(
                "/src/core/base.js",
                r#"
                export function double(x) { return x * 2; }
                "#,
            )
            .unwrap();

        let math = graph
            .add_module(
                "/vendor/math.js",
                r#"
                export default 3;
                "#,
            )
            .unwrap();

        let order = graph.link_and_freeze().unwrap().to_vec();
        assert!(!graph.has_cycles());
        assert!(graph.is_frozen());

        let pos = |id: ModuleId| order.iter().position(|&x| x == id).unwrap();
        assert!(pos(base) < pos(util));
        assert!(pos(util) < pos(app));
        assert!(pos(math) < pos(app));

        // Verify `dbl` in `app` resolved transitively through `util`'s `export *` to `base::double`.
        let dbl_binding = graph.module(app).unwrap().resolve_import("dbl").unwrap();
        assert_eq!(dbl_binding.target_module, base);
        assert_eq!(dbl_binding.target_export, "double");
        assert!(!dbl_binding.is_live_cyclic);

        // Verify `PI` in `app` resolved via ImportMap to `math::default`.
        let pi_binding = graph.module(app).unwrap().resolve_import("PI").unwrap();
        assert_eq!(pi_binding.target_module, math);
        assert_eq!(pi_binding.target_export, "default");

        // Enforce immutability once frozen.
        assert_eq!(
            graph.add_module("/src/late.js", "export const z = 1;"),
            Err(ModuleError::GraphFrozen)
        );
        assert_eq!(
            graph.add_import_map_entry("x", "/x.js"),
            Err(ModuleError::GraphFrozen)
        );
    }

    #[test]
    fn circular_dependency_tarjan_scc_and_live_bindings() {
        let mut graph = ModuleGraph::new();

        let mod_a = graph
            .add_module(
                "https://kaleido.sex/app/a.js",
                r#"
                import { bVal } from "./b.js";
                export let aVal = 1;
                "#,
            )
            .unwrap();

        let mod_b = graph
            .add_module(
                "https://kaleido.sex/app/b.js",
                r#"
                import { aVal as liveA } from "./a.js";
                export let bVal = 10;
                "#,
            )
            .unwrap();

        let mod_leaf = graph
            .add_module(
                "https://kaleido.sex/app/leaf.js",
                r#"
                export const k = 99;
                "#,
            )
            .unwrap();

        let order = graph.link_and_freeze().unwrap().to_vec();
        assert_eq!(order.len(), 3);
        assert!(graph.has_cycles());

        // `a` and `b` share one Tarjan SCC of size 2; `leaf` is in its own SCC of size 1.
        let scc_a = graph.module(mod_a).unwrap().scc_id;
        let scc_b = graph.module(mod_b).unwrap().scc_id;
        let scc_leaf = graph.module(mod_leaf).unwrap().scc_id;
        assert_eq!(scc_a, scc_b);
        assert_ne!(scc_a, scc_leaf);

        // Live-binding resolution across the cycle.
        let b_imports_a = graph.module(mod_b).unwrap().resolve_import("liveA").unwrap();
        assert_eq!(b_imports_a.target_module, mod_a);
        assert_eq!(b_imports_a.target_export, "aVal");
        assert!(b_imports_a.is_live_cyclic);

        let a_imports_b = graph.module(mod_a).unwrap().resolve_import("bVal").unwrap();
        assert_eq!(a_imports_b.target_module, mod_b);
        assert_eq!(a_imports_b.target_export, "bVal");
        assert!(a_imports_b.is_live_cyclic);

        // Verify live-binding mutation visibility through `LiveBindingStore`.
        let mut store = graph.create_live_store().unwrap();
        // Before `a.js` initializes `aVal`, `b.js` observes TDZ (`Uninitialized`).
        assert_eq!(
            store.read_resolved(b_imports_a),
            Some(&BindingValue::Uninitialized)
        );
        // `a.js` initializes and later mutates `aVal`; `b.js` sees live updates immediately.
        store.set(mod_a, "aVal", BindingValue::Int(1));
        assert_eq!(store.read_resolved(b_imports_a), Some(&BindingValue::Int(1)));
        store.set(mod_a, "aVal", BindingValue::Int(42));
        assert_eq!(
            store.read_resolved(b_imports_a),
            Some(&BindingValue::Int(42))
        );
    }

    #[test]
    fn ambiguous_star_reexport_is_rejected() {
        let mut graph = ModuleGraph::new();
        graph
            .add_module("/a.js", "export const dup = 1;")
            .unwrap();
        graph
            .add_module("/b.js", "export const dup = 2;")
            .unwrap();
        graph
            .add_module("/re.js", "export * from './a.js'; export * from './b.js';")
            .unwrap();
        graph
            .add_module("/entry.js", "import { dup } from './re.js';")
            .unwrap();

        assert_eq!(
            graph.link(),
            Err(ModuleError::AmbiguousExport {
                module: String::from("/re.js"),
                name: String::from("dup"),
            })
        );
    }

    #[test]
    fn namespace_import_parent_relative_resolution_and_missing_export() {
        let mut graph = ModuleGraph::new();
        let lib = graph
            .add_module("/pkg/shared/lib.js", "export const ver = 2;")
            .unwrap();
        let consumer = graph
            .add_module(
                "/pkg/app/sub/index.js",
                "import * as libNs from '../../shared/lib.js';",
            )
            .unwrap();

        graph.link().unwrap();
        let ns_binding = graph
            .module(consumer)
            .unwrap()
            .resolve_import("libNs")
            .unwrap();
        assert_eq!(ns_binding.target_module, lib);
        assert!(ns_binding.is_namespace);
        assert_eq!(ns_binding.target_export, "*");

        // Adding a module importing a non-existent export fails link cleanly.
        graph
            .add_module(
                "/pkg/app/sub/bad.js",
                "import { nope } from '../../shared/lib.js';",
            )
            .unwrap();
        assert_eq!(
            graph.link(),
            Err(ModuleError::MissingExport {
                module: String::from("/pkg/shared/lib.js"),
                name: String::from("nope"),
            })
        );
    }

    #[test]
    fn non_ascii_identifiers_before_from_do_not_panic() {
        // `split_clause_and_from` stepped byte by byte and sliced the string at a
        // non-boundary when an identifier held a multi-byte character.
        let _ = parse_module_source("import { caf\u{e9} } from \"./x.js\";");
        let _ = parse_module_source("import \u{e9}t\u{e9} from './y.js';");
        assert!(split_clause_and_from("{ caf\u{e9} } from \"./x.js\"").is_some());
    }
}
