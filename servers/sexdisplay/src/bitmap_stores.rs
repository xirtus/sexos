// SPDX-License-Identifier: GPL-3.0-only
//! Finite Display-owned bitmap backing, one independent Stage per catalogued
//! Browser. Catalog data selects storage only; startup must supply each actual
//! held Binding and Main must still check owned surfaces and live/terminal proof.
use crate::{bitmap_binding::Binding,bitmap_transaction::{Change,Stage,Published}};
use sex_pdx::{app_catalog::{self,App},bitmap_batch::Request};
const CATALOG_COUNT:usize=app_catalog::count(App::Browser);

pub struct Stores<const N:usize>{stages:[Stage;N]}
impl<const N:usize> Stores<N>{
    /// Initialize static backing directly. Installing a Binding below changes
    /// only its existing Stage's metadata, never constructs/copies pixel arrays.
    pub const UNBOUND:Self=Self{stages:[const{Stage::UNBOUND};N]};
    fn catalog_index(binding:Binding)->Option<usize>{
        if N!=CATALOG_COUNT{return None}
        let mut ordinal=0;let mut found=None;
        for row in app_catalog::INCARNATIONS.iter(){
            let browser=matches!(row.app,App::Browser);
            // Reject ambiguous domains or any frame/content/child SID alias.
            if row.target==binding.target()||row.surface==binding.surface()
                ||row.frame()==binding.surface()||row.children.contains(&binding.surface()){
                if !browser||row.target!=binding.target()||row.surface!=binding.surface()
                    ||row.lifecycle_slot!=binding.slot()||binding.task()==0
                    ||binding.coordinator()!=3||found.is_some(){return None}
                found=Some(ordinal);
            }
            if browser{ordinal+=1;}
        }
        if ordinal!=N{return None}found
    }
    /// Snapshot each installed canonical association into existing backing.
    /// Preflight all metadata before copying; failure removes the entire old
    /// destination so a caller cannot accidentally render a stale scene image.
    pub fn snapshot_into(&self,dst:&mut PublishedStores<N>)->bool{
        dst.scrub();
        if N!=CATALOG_COUNT{return false}
        for(index,stage)in self.stages.iter().enumerate(){
            let Some(binding)=stage.binding()else{continue};
            if Self::catalog_index(binding)!=Some(index){return false}
            for previous in &self.stages[..index]{
                let Some(other)=previous.binding()else{continue};
                if binding.target()==other.target()||binding.surface()==other.surface()
                    ||binding.task()==other.task(){return false}
            }
        }
        for(source,target)in self.stages.iter().zip(dst.published.iter_mut()){
            source.snapshot_into(target);
        }
        true
    }
    pub fn initialize_once(&mut self,binding:Binding)->bool{
        let Some(index)=Self::catalog_index(binding)else{return false};
        self.stages[index].initialize_once(binding)
    }
    // Pixel/packet lookup scans only the finite installed Browser stores (one
    // currently), not every catalog surface or a mutable current-app selector.
    fn installed_index(&self,owner:u32,sid:u64)->Option<usize>{
        if N!=CATALOG_COUNT{return None}
        let mut found=None;
        for(index,stage)in self.stages.iter().enumerate(){
            if stage.matches_surface(owner,sid){
                if found.is_some(){return None}found=Some(index);
            }
        }
        found
    }
    /// Retained association even after retirement, not proof of live admission.
    pub fn binding_for(&self,owner:u32,sid:u64)->Option<Binding>{
        self.stages[self.installed_index(owner,sid)?].binding()
    }
    pub fn matches_surface(&self,owner:u32,sid:u64)->bool{
        self.binding_for(owner,sid).is_some()
    }
    pub fn receive(&mut self,owner:u32,task:u32,sid:u64,request:Request)->Option<Change>{
        let index=self.installed_index(owner,sid)?;
        self.stages[index].receive(owner,task,sid,request)
    }
    pub fn sequence(&self,owner:u32,sid:u64)->Option<u32>{
        Some(self.stages[self.installed_index(owner,sid)?].sequence())
    }
    /// Local bitmap coordinates. Main independently clips to the actual winning
    /// surface/body/framebuffer before sampling; Stage enforces pixel geometry.
    pub fn sample(&self,owner:u32,sid:u64,x:i64,y:i64)->Option<u32>{
        self.stages[self.installed_index(owner,sid)?].sample(owner,sid,x,y)
    }
    pub fn reset_surface(&mut self,owner:u32,sid:u64){
        if let Some(index)=self.installed_index(owner,sid){self.stages[index].reset_surface(owner,sid);}
    }
    /// Main must already hold exact terminal lifecycle proof. A wrong task
    /// cannot erase a peer; tombstones remain installed and cannot be rebound.
    pub fn retire(&mut self,owner:u32,task:u32){
        for stage in &mut self.stages{stage.retire(owner,task);}
    }
    /// Completion custody is independent of damage: an empty or hidden update
    /// still waits for an output boundary. This is not a visibility assertion.
    pub fn needs_publication(&self)->bool{
        self.stages.iter().any(Stage::needs_publication)
    }
    /// Main calls this only after its successful Full publication and release
    /// of the scene lease, with no intervening intake. No payload is replayed.
    pub fn release_after_publication(&mut self)->usize{
        self.stages.iter_mut().filter(|stage|stage.needs_publication())
            .map(|stage|stage.release_after_publication() as usize).sum()
    }
    /// At most N attempts per turn, one per Stage. Full at one owner never
    /// prevents another Stage's attempt or changes any receipt's destination.
    pub fn poll_reply(&mut self,mut send:impl FnMut(u32,u64)->u64){
        for stage in &mut self.stages{stage.poll_reply(&mut send);}
    }
    /// Installed metadata count includes permanently retired tombstones.
    pub fn initialized_count(&self)->usize{
        self.stages.iter().filter(|stage|stage.binding().is_some()).count()
    }
    #[cfg(test)]
    pub fn scrubbed(&self,owner:u32,sid:u64)->Option<bool>{
        Some(self.stages[self.installed_index(owner,sid)?].scrubbed())
    }
    #[cfg(test)]
    pub fn pixels_scrubbed(&self,owner:u32,sid:u64)->Option<bool>{
        Some(self.stages[self.installed_index(owner,sid)?].pixels_scrubbed())
    }
}

/// Fixed backing for one immutable scene's committed Browser pixels. Only a
/// validated Stores snapshot installs metadata; no packet-time binding exists.
pub struct PublishedStores<const N:usize>{published:[Published;N]}
impl<const N:usize> PublishedStores<N>{
    pub const EMPTY:Self=Self{published:[const{Published::EMPTY};N]};
    fn installed_index(&self,owner:u32,sid:u64)->Option<usize>{
        if N!=CATALOG_COUNT{return None}
        let mut found=None;
        for(index,published)in self.published.iter().enumerate(){
            if published.matches_surface(owner,sid){
                if found.is_some(){return None}found=Some(index);
            }
        }
        found
    }
    /// Captured association includes exact task; not current liveness proof.
    pub fn binding_for(&self,owner:u32,sid:u64)->Option<Binding>{
        self.published[self.installed_index(owner,sid)?].binding()
    }
    pub fn matches_surface(&self,owner:u32,sid:u64)->bool{
        self.binding_for(owner,sid).is_some()
    }
    pub fn sample(&self,owner:u32,sid:u64,x:i64,y:i64)->Option<u32>{
        self.published[self.installed_index(owner,sid)?].sample(owner,sid,x,y)
    }
    /// `bitmap_color` for a row run already holding its base colours: one lookup
    /// of the surface's pixels for the run instead of one per pixel.
    pub fn blend_row(&self,owner:u32,sid:u64,view:crate::bitmap_transaction::Viewport,x0:usize,y:usize,out:&mut [u32]){
        let Some(index)=self.installed_index(owner,sid) else{return};
        let published=&self.published[index];
        for(i,pixel)in out.iter_mut().enumerate(){
            let Some((x,y))=view.local(x0+i,y) else{continue};
            if let Some(p)=published.sample(owner,sid,x,y){*pixel=crate::bitmap_transaction::blend(p,*pixel);}
        }
    }
    /// Returns the overlapping `(out_offset, src_slice)` for a 1x-scaled bitmap row
    /// inside `view`, enabling SIMD straight-alpha blending in the compositor.
    /// Returns `None` if no bitmap covers this row or if `scale != 1`.
    pub fn row_span_1x(&self,owner:u32,sid:u64,view:crate::bitmap_transaction::Viewport,x0:usize,y:usize,len:usize)->Option<(usize,&[u32])>{
        if len==0{return None;}
        let index=self.installed_index(owner,sid)?;
        let published=&self.published[index];
        let local_y=i64::try_from(y).ok()?.checked_sub(view.y as i64)?;
        if local_y<view.top as i64||local_y>=view.height.saturating_sub(view.inset) as i64{return None;}
        let (gx,row)=published.row_slice_1x(owner,sid,local_y)?;
        let min_lx=(view.inset as i64).max(gx);
        let max_lx=(view.width.saturating_sub(view.inset) as i64).min(gx+row.len() as i64);
        if min_lx>=max_lx{return None;}
        let run_lx0=i64::try_from(x0).ok()?.checked_sub(view.x as i64)?;
        let run_lx1=run_lx0.checked_add(len as i64)?;
        let lo=run_lx0.max(min_lx);
        let hi=run_lx1.min(max_lx);
        if lo>=hi{return None;}
        let out_off=(lo-run_lx0) as usize;
        let src_off=(lo-gx) as usize;
        let count=(hi-lo) as usize;
        Some((out_off,&row[src_off..src_off+count]))
    }
    pub fn scrub(&mut self){for published in &mut self.published{published.scrub();}}
    #[cfg(test)]
    pub fn pixels_scrubbed(&self)->bool{self.published.iter().all(Published::pixels_scrubbed)}
}
