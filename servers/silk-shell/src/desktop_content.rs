//! Geometry of the boot native frames' child panes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Child { pub sid:u64, pub x:i32, pub y:i32, pub w:u32, pub h:u32 }
/// Called only after live immutable catalog authorization in the shell.
pub fn children(frame:u64,x:i32,y:i32,w:u32,h:u32)->[Option<Child>;4] {
    let mut result=[None;4];
    let body=sex_pdx::desktop_style::chrome::Metrics::new(sex_pdx::desktop_style::ui_scale()).body(w,h);
    let(bw,bh)=(body.w,body.h);
    if bw==0 || bh==0 {return result}
    let bx=x.saturating_add(body.x as i32);let by=y.saturating_add(body.y as i32);
    if let Some(row)=crate::app_catalog::INCARNATIONS.iter().find(|row|row.shell_surface==Some(frame)) {
        match row.app {
            crate::app_catalog::App::Quil=>{result[0]=Some(Child{sid:row.surface,x:bx,y:by,w:bw,h:bh});},
            crate::app_catalog::App::Spindle=>if let Some(ids)=crate::app_catalog::spindle_grid(row.target){
                let view=sex_pdx::spindle_view::Layout::new(w,h);
                for(i,sid)in ids.iter().enumerate(){let p=view.panes[i];result[i]=Some(Child{sid:*sid,x:x.saturating_add(p.x as i32),y:y.saturating_add(p.y as i32),w:p.w,h:p.h});}
            },
            crate::app_catalog::App::Browser|crate::app_catalog::App::Program=>{},
        }
    }
    result
}

/// A viewport receipt names the same immutable child geometry sent to Display.
/// Unknown or clipped-away children have no published origin.
pub fn child_origin(frame:u64,surface:u64,x:i32,y:i32,w:u32,h:u32)->Option<(i32,i32)> {
    children(frame,x,y,w,h).iter().flatten()
        .find(|child|child.sid==surface).map(|child|(child.x,child.y))
}

/// Immutable BOOT visual association, never caller-supplied authority.
pub const fn parent_frame(child:u64)->Option<u64>{
    let mut index=0;while index<crate::app_catalog::COUNT {
        let row=&crate::app_catalog::INCARNATIONS[index];
        if let Some(frame)=row.shell_surface {
            if row.surface==child{return Some(frame)}
            let mut i=0;while i<row.children.len(){if row.children[i]==child{return Some(frame)}i+=1;}
        }index+=1;
    }None
}
