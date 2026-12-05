// SPDX-License-Identifier: GPL-3.0-only
//! Fixed FIFO retains the exact catalog destination through focus changes.
//! Sending still requires Shell's held Domain route and a fresh live query.
use sex_pdx::{app_key::Key, clipboard::{Action,Participant,Subject}};
pub const CAPACITY:usize=32;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Input { Key(Key),
    /// A key going up in a program window (`app_key::Key::decode_release`).
    KeyUp(Key), Clipboard(Action), Scroll(sex_pdx::app_scroll::Scroll),
    /// A program window's pixel area changed: `pixel_region::resize_wire(width, height)`.
    Resize(u64),
    Fullscreen(bool),
    /// Mouse input over a program window: `app_pointer::Pointer::wire`.
    Pointer(u64) }
/// `pixel_region::RESIZE_CLASS`, checked equal where Shell is built.
pub const RESIZE_CLASS:u64=6;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Item { pub destination:Participant, pub input:Input }
pub struct Queue { items:[Option<Item>;CAPACITY], head:usize, len:usize }
impl Queue {
    pub const fn new()->Self { Self {items:[None;CAPACITY],head:0,len:0} }
    pub fn pending(&self)->bool { self.len!=0 }
    pub fn push(&mut self,item:Item)->bool {
        if self.len==CAPACITY || !item.destination.subject.valid() || item.destination.route==0 {return false;}
        self.items[(self.head+self.len)%CAPACITY]=Some(item);self.len+=1;true
    }
    pub fn front(&self)->Option<Item>{self.items[self.head]}
    /// A stalled program needs one pending repeat of a held key. Keep space for
    /// the release and for other keys while it is busy processing a frame.
    pub fn push_program_key(&mut self, destination: Participant, key: Key, repeat: bool) -> bool {
        let item = Item { destination, input: Input::Key(key) };
        if repeat && self.len > 0 {
            let tail = (self.head + self.len - 1) % CAPACITY;
            if self.items[tail] == Some(item) {
                return true;
            }
        }
        self.push(item)
    }
    /// A pointer move replaces a move still queued last for the same window, so a
    /// fast mouse never fills the queue ahead of keys and clicks.
    pub fn push_move(&mut self,item:Item,is_move:fn(u64)->bool)->bool {
        if let Input::Pointer(word)=item.input {
            if self.len>0 && is_move(word) {
                let last=(self.head+self.len-1)%CAPACITY;
                if let Some(Item{destination,input:Input::Pointer(old)})=self.items[last] {
                    if destination==item.destination && is_move(old) { self.items[last]=Some(item); return true; }
                }
            }
        }
        self.push(item)
    }
    /// Replaces a resize still queued last for the same window so rapid corner drags
    /// deliver the latest geometry instead of replaying stale intermediate sizes.
    pub fn push_resize(&mut self,item:Item)->bool {
        if matches!(item.input,Input::Resize(_)) && self.len>0 {
            let last=(self.head+self.len-1)%CAPACITY;
            if let Some(Item{destination,input:Input::Resize(_)}) = self.items[last] {
                if destination==item.destination { self.items[last]=Some(item); return true; }
            }
        }
        self.push(item)
    }
    /// A wheel step for a full queue: when the last queued entry is a scroll for the same
    /// window in the same direction, the step is added to it (up to the i8 limit), so a
    /// stalled program loses no scroll distance. Below capacity every step stays its own
    /// entry, as `push` does; opposite steps never merge, so nothing cancels out.
    pub fn push_scroll(&mut self,item:Item)->bool {
        if self.len==CAPACITY {
            if let Input::Scroll(new)=item.input {
                let last=(self.head+self.len-1)%CAPACITY;
                if let Some(Item{destination,input:Input::Scroll(old)})=self.items[last] {
                    let (a,b)=(old.vertical(),new.vertical());
                    if destination==item.destination && (a>0)==(b>0) {
                        if let Some(sum)=a.checked_add(b).and_then(sex_pdx::app_scroll::Scroll::new) {
                            self.items[last]=Some(Item{destination,input:Input::Scroll(sum)});
                            return true;
                        }
                    }
                }
            }
        }
        self.push(item)
    }
    pub fn pop(&mut self){
        if self.len==0{return;}
        unsafe{core::ptr::write_volatile(&mut self.items[self.head],None)};
        self.head=(self.head+1)%CAPACITY;self.len-=1;
    }
    pub fn retire(&mut self,subject:Subject)->usize {
        let original=self.len;
        // Visit exactly the original entries. Survivors retain original order.
        for _ in 0..original {
            let item=self.front().unwrap();self.pop();
            if item.destination.subject!=subject {let retained=self.push(item);debug_assert!(retained);}
        }
        original-self.len
    }
}

/// Admission custody while a read-only kernel liveness query is contended.
/// Overflow fails closed; a sender never receives a fabricated mutation ACK.
pub const INTAKE_DEFER_TURNS:u32=4096;
pub struct Intake { packets:[Option<(Subject,sex_pdx::clipboard::Packet)>;CAPACITY], deferrals:[u32;CAPACITY], head:usize, len:usize }
impl Intake {
    pub const fn new()->Self { Self {packets:[None;CAPACITY],deferrals:[0;CAPACITY],head:0,len:0} }
    pub fn pending(&self)->bool {self.len!=0}
    pub fn push(&mut self,subject:Subject,packet:sex_pdx::clipboard::Packet)->bool {
        if self.len==CAPACITY || !subject.valid() || sex_pdx::clipboard::Request::decode(packet.opcode,packet.args).is_none(){return false}
        let index=(self.head+self.len)%CAPACITY;
        self.packets[index]=Some((subject,packet));self.deferrals[index]=0;self.len+=1;true
    }
    pub fn front(&self)->Option<(Subject,sex_pdx::clipboard::Packet)>{self.packets[self.head]}
    pub fn pop(&mut self){
        if self.len==0{return}
        if let Some((_,packet))=self.packets[self.head].as_mut(){packet.erase();}
        unsafe{core::ptr::write_volatile(&mut self.packets[self.head],None)};
        self.deferrals[self.head]=0;
        self.head=(self.head+1)%CAPACITY;self.len-=1;
    }
    /// A contended read-only LIVE query retains the exact front packet, but
    /// cannot retain private text forever under a frozen clock. Expiry erases
    /// that packet without fabricating an application or mutation receipt.
    pub fn defer(&mut self)->bool {
        if self.len==0{return false}
        self.deferrals[self.head]=self.deferrals[self.head].saturating_add(1);
        if self.deferrals[self.head]>=INTAKE_DEFER_TURNS{self.pop();false}else{true}
    }
    pub fn retire(&mut self,subject:Subject)->usize {
        let original=self.len;
        for _ in 0..original{
            let (owner,mut packet)=self.front().unwrap();let deferrals=self.deferrals[self.head];self.pop();
            if owner!=subject{let retained=self.push(owner,packet);debug_assert!(retained);self.deferrals[(self.head+self.len-1)%CAPACITY]=deferrals;}
            packet.erase();
        }
        original-self.len
    }
}
impl Drop for Intake {fn drop(&mut self){while self.pending(){self.pop();}}}

#[cfg(test)]impl Intake {
    pub(crate) fn storage_erased(&self)->bool {self.packets.iter().all(Option::is_none)&&self.deferrals.iter().all(|&n|n==0)}
}
