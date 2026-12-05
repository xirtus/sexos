//! Files' revision history (servers/sexfiles/src/versions.rs and versions_plan.rs) on a
//! RAM sexfs: saves keep versions, autosaves are thinned, restore, drop, rename and
//! remove follow-ups. The modules are lifted whole; their own tests run here.
extern crate alloc;
#[path = "../../../servers/sexfiles/src/versions_plan.rs"]
mod versions_plan;
#[path = "../../../servers/sexfiles/src/versions.rs"]
mod versions;
