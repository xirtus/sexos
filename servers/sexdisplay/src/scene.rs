// SPDX-License-Identifier: GPL-3.0-only
//! Display-owned canonical and sealed-candidate inputs for one render invocation.
//!
//! This is data isolation, not capability authority, an epoch/replay engine,
//! framebuffer publication, or permission to retain data past lifecycle ACK.
//! Main must release this snapshot before acknowledging resource cleanup.
use crate::{bitmap_stores::{PublishedStores,Stores},surface_groups::FrameGroups,
    surface_lifecycle::{Surface,MAX_SURFACES,SURFACE_EMPTY},
    RenderTokensV1,DEFAULT_RENDER_TOKENS,MAX_FB_W,MAX_FB_H};
use silkbar_model::{SilkBar,DEFAULT_SILK_BAR};
const BROWSERS:usize=sex_pdx::app_catalog::count(sex_pdx::app_catalog::App::Browser);

/// Required candidate text pixels, descriptive only; not publication authority.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum TextCoverage{NoPixels,Body(crate::damage::Rect)}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct TextProjection{
    pub(super) context:crate::text_transaction::Context,
    pub(super) coverage:TextCoverage,
}

/// Deliberately neither Copy nor Clone: large owned payload stays in its fixed
/// Display backing. No framebuffer, producer pointer, receipt, or Stage lives here.
pub struct SceneSnapshot {
    // Immutable description of the recording scope; never arm authority itself.
    pub(super) recording:Option<[u64;4]>,
    pub(super) surfaces:[Surface;MAX_SURFACES],
    // Descriptive captured multipart contexts, never reply authority.
    pub(super) text_projections:[Option<TextProjection>;MAX_SURFACES],
    pub(super) groups:FrameGroups,
    pub(super) bitmaps:PublishedStores<BROWSERS>,
    pub(super) bar:SilkBar,
    pub(super) metrics:sex_pdx::desktop_style::chrome::Metrics,
    pub(super) tokens:RenderTokensV1,
    pub(super) focus:u64,
    pub(super) frame:u64,
    pub(super) blur_rows:[u32;crate::BAR_BG_H],
    pub(super) width:usize,
    pub(super) height:usize,
    /// Slots `capture` wrote since the last scrub; every other slot is SURFACE_EMPTY.
    /// Copying and scrubbing only these keeps a frame's cost to the windows in use,
    /// not the table's size (whole-table passes were megabytes a frame at 48 slots).
    filled:u64,
    valid:bool,
}
const _:()=assert!(MAX_SURFACES<=64);
impl SceneSnapshot {
    /// Initialize existing static storage directly; never return a captured
    /// aggregate or construct a second large image on the service stack.
    pub const EMPTY:Self=Self{recording:None,surfaces:[SURFACE_EMPTY;MAX_SURFACES],text_projections:[None;MAX_SURFACES],groups:FrameGroups::new(),
        bitmaps:PublishedStores::EMPTY,bar:DEFAULT_SILK_BAR,metrics:sex_pdx::desktop_style::chrome::Metrics::new(1),tokens:DEFAULT_RENDER_TOKENS,
        focus:0,frame:0,blur_rows:[0;crate::BAR_BG_H],width:0,height:0,filled:0,valid:false};

    /// Inputs are already committed/admitted Display data; sealed unreleased
    /// text is projected into this owned candidate without changing canonical data. Copying does not
    /// establish liveness, grant a route, or perform another protocol admission.
    /// All visible fields become eligible only after the final valid write.
    pub fn capture(&mut self,surfaces:&[Surface;MAX_SURFACES],groups:&FrameGroups,
        bitmaps:&Stores<BROWSERS>,texts:&[crate::text_transaction::Stage;MAX_SURFACES],bar:&SilkBar,tokens:RenderTokensV1,
        focus:u64,frame:u64,width:usize,height:usize)->bool{
        self.scrub();
        if width==0||height==0||width>MAX_FB_W||height>MAX_FB_H
            ||width.checked_mul(height).is_none(){self.scrub_all();return false;}
        self.blur_rows=crate::scene_bar_blur_rows(height);
        if !bitmaps.snapshot_into(&mut self.bitmaps){self.scrub_all();return false;}
        // Copies into the existing owned array directly, never a temporary. Slots that
        // were never bound stay as scrub left them, SURFACE_EMPTY.
        for (index,surface) in surfaces.iter().enumerate()
            .filter(|(_,s)|s.active||s.surface_id!=0||s.owner_pd!=0){
            self.surfaces[index]=*surface;self.filled|=1<<index;
        }
        for (index,stage) in texts.iter().enumerate(){
            if let Some(pending)=stage.pending(){
                let context=pending.context();
                let surface=&mut self.surfaces[index];
                if !surface.active||surface.owner_pd!=context.owner()||surface.surface_id!=context.surface()
                    ||!crate::apply_pending_text(surface,&pending){self.scrub_all();return false;}
                let coverage=crate::text_projection_requirement(&surfaces[index],surface,width,height);
                self.text_projections[index]=Some(TextProjection{context,coverage});
            }
        }
        self.groups=*groups;self.metrics=groups.metrics();self.bar=*bar;self.tokens=tokens;
        self.focus=focus;self.frame=frame;self.width=width;self.height=height;
        self.valid=true;true
    }

    pub fn is_valid(&self)->bool{self.valid}

    /// Window animations: windows `at` places are drawn there this frame, and
    /// their content follows. Canonical surfaces are untouched.
    pub fn place(&mut self,at:impl Fn(&Surface)->Option<(i32,i32,u32,u32)>)->bool{
        let mut any=false;
        for s in self.surfaces.iter_mut().filter(|s|s.active){
            if let Some((x,y,w,h))=at(s){s.x=x;s.y=y;s.w=w;s.h=h;any=true;}
        }
        if any{
            self.groups.fit_children(&mut self.surfaces);
            for s in self.surfaces.iter_mut().filter(|s|s.active){crate::recompute_text_lines(s);}
        }
        any
    }

    /// Remove retained text, selection, scalar layout and bitmap pixels before
    /// releasing a scene. Volatile value writes cover every Surface field, not
    /// just text_len: hidden/tail bytes and cursor/fill geometry are erased too.
    /// Metadata resets are descriptive only; source lifecycle tombstones remain
    /// owned by the separate live admission state.
    pub fn scrub(&mut self){
        self.recording=None;
        unsafe{core::ptr::write_volatile(&mut self.valid,false);}
        self.scrub_slots(self.filled);
        for context in &mut self.text_projections{unsafe{core::ptr::write_volatile(context,None);}}
        self.bitmaps.scrub();
        self.groups=FrameGroups::new();self.metrics=sex_pdx::desktop_style::chrome::Metrics::new(1);self.bar=DEFAULT_SILK_BAR;
        self.tokens=DEFAULT_RENDER_TOKENS;self.focus=0;self.frame=0;self.width=0;self.height=0;
        for row in &mut self.blur_rows{unsafe{core::ptr::write_volatile(row,0);}}
    }
    /// Every slot, written or not: for failed captures, which may leave anything.
    pub fn scrub_all(&mut self){self.filled=u64::MAX>>(64-MAX_SURFACES);self.scrub();}
    fn scrub_slots(&mut self,mut slots:u64){
        while slots!=0{
            let index=slots.trailing_zeros() as usize;slots&=slots-1;
            unsafe{core::ptr::write_volatile(&mut self.surfaces[index],SURFACE_EMPTY);}
        }
        self.filled=0;
    }
}
