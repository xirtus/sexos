#![allow(dead_code)]
extern crate self as sex_pdx;
#[path="../crates/sex-pdx/src/app_catalog.rs"] pub mod app_catalog;
#[path="../crates/sex-pdx/src/text_encoding.rs"]pub mod text_encoding;
#[path="../crates/sex-pdx/src/text_batch.rs"]pub mod text_batch;
pub const ERR_SERVICE_NOT_READY:u64=u64::MAX-1;
#[path="../crates/sex-pdx/src/spindle_view.rs"]pub mod spindle_view;
#[path="../crates/sex-pdx/src/desktop_style.rs"]pub mod desktop_style;
#[path="../crates/sex-pdx/src/document_view.rs"]pub mod document_view;
#[path="../servers/silk-shell/src/app_custody.rs"] mod app_custody;
#[path="../servers/silk-shell/src/desktop_content.rs"] mod desktop_content;
#[path="../servers/silk-shell/src/linen_text_delivery.rs"] mod linen_text_delivery;
use desktop_content::*;
#[test]fn quil_inset_and_spindle_row_major_geometry(){assert_eq!(children(201,10,20,640,400)[0],Some(Child{sid:156,x:18,y:54,w:624,h:358}));let c=children(153,10,20,640,400);assert_eq!(c.map(|c|c.unwrap().sid),[154,160,161,162]);assert_eq!((c[0].unwrap().x,c[0].unwrap().y,c[0].unwrap().w,c[0].unwrap().h),(18,54,624,358));assert!(c[1..].iter().all(|p|p.unwrap().h==0));}
#[test]fn odd_native_dimensions_remain_inside_body(){for w in 25..80{for h in 53..100{for c in children(153,0,0,w,h).iter().flatten(){assert!(c.x>=8&&c.y>=34);assert!(c.x as u32+c.w<=w-8);assert!(c.y as u32+c.h<=h-8);}}}}
#[test]fn tiny_unknown_frames_do_not_allocate_children(){assert_eq!(children(201,0,0,1,1),[None;4]);assert_eq!(children(300,0,0,640,400),[None;4]);}


#[test]fn successor_spindle_geometry_uses_only_reserved_fresh_children(){
 let fresh=children(306,10,50,640,335);let old=children(153,10,50,640,335);
 for (i,(n,p)) in fresh.into_iter().zip(old).enumerate(){let n=n.unwrap();let p=p.unwrap();assert_eq!(n.sid,[302,303,304,305][i]);assert_eq!((n.x,n.y,n.w,n.h),(p.x,p.y,p.w,p.h));}
}
