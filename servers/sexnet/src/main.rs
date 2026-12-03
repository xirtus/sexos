#![no_std]
#![no_main]

use sex_pdx::{pdx_listen_raw, pdx_reply, serial_println};
use spin::Mutex;
use core::sync::atomic::{AtomicU8, Ordering};
// One service-private protocol flow, backed by the existing BOOT-loaded image.
/// Most frames moved between the NIC and the protocol engine in one service turn.
const NET_BURST:u32=32;
static mut TRANSPORT_RX:[u8;sex_net::FLOW_BYTES]=[0;sex_net::FLOW_BYTES];
static mut TRANSPORT_TX:[u8;sex_net::FLOW_BYTES]=[0;sex_net::FLOW_BYTES];
static mut CLIENT_RX:[u8;sex_net::FLOW_BYTES]=[0;sex_net::FLOW_BYTES];
static mut CLIENT_TX:[u8;sex_net::FLOW_BYTES]=[0;sex_net::FLOW_BYTES];
static mut DNS_RX:[u8;sex_net::DNS_BYTES]=[0;sex_net::DNS_BYTES];
static mut DNS_TX:[u8;sex_net::DNS_BYTES]=[0;sex_net::DNS_BYTES];
static mut DNS_RX_META:[sex_net::DnsMetadata;1]=[sex_net::DnsMetadata::EMPTY];
static mut DNS_TX_META:[sex_net::DnsMetadata;1]=[sex_net::DnsMetadata::EMPTY];
mod nic;
mod ethernet;
mod link;
mod realtek;
mod virtio_net;
mod arp;
mod jobs;
mod dns_cache;
mod dns_jobs;
mod clock_sync;
mod entropy;
mod certificate_time;
mod trust_policy;
mod source_denial;
mod web;
mod wifi;
mod irq_wait;
extern crate sex_rt;
mod source_binding;
mod restricted;
mod diag_proof;
mod tcp_proof;
mod http_proof;
// One BOOT Net main task owns this fixed error-only backing. No large stack
// temporary or provider state is created while denying unsupported requests.
static mut SOURCE_DENIALS:source_denial::Outbox=source_denial::Outbox::new();

/// The held BOOT lifecycle grants establish exact current subject/task, never
/// the app-supplied ticket. Err(LIVE) is the kernel's live-task attestation;
/// successful info means terminal cleanup custody and cannot authorize work.
/// The IP stack over the boot buffers, for whichever port carries it (wired or Wi-Fi).
/// The caller drops the previous engine first: only one borrows the buffers at a time.
fn new_engine(config:sex_pdx::network_config::Config,mac:[u8;6],seed:u64)->sex_net::Engine<'static>{
    // SAFETY: sexnet runs one thread and keeps at most one engine alive.
    unsafe{sex_net::Engine::new(config,mac,sex_pdx::get_ticks(),seed,
        &mut *core::ptr::addr_of_mut!(TRANSPORT_RX),&mut *core::ptr::addr_of_mut!(TRANSPORT_TX),&mut *core::ptr::addr_of_mut!(CLIENT_RX),&mut *core::ptr::addr_of_mut!(CLIENT_TX),
        &mut *core::ptr::addr_of_mut!(DNS_RX_META),&mut *core::ptr::addr_of_mut!(DNS_RX),&mut *core::ptr::addr_of_mut!(DNS_TX_META),&mut *core::ptr::addr_of_mut!(DNS_TX))}.expect("FIXED_TRANSPORT_CONFIG")
}
fn network_owner(caller:u32)->Option<jobs::Identity>{
    if restricted::denied(caller){return None;}
    use sex_pdx::app_lifecycle as a;
    for slot in a::SLOTS{
        let Ok(c)=a::catalog(slot)else{continue;};
        if c.target_pd==caller&&caller!=0&&c.task_id!=0&&a::info(slot)==Err(a::LIVE){
            return Some(jobs::Identity{pd:caller,task:c.task_id});
        }
    }
    None
}
/// Fresh requests must come from the actual kernel-stamped BOOT main task.
/// Maintenance keeps using network_owner: it revalidates existing custody,
/// rather than inventing an incoming request task from the domain identity.
fn network_request_owner(caller:u32,caller_task:u32)->Option<jobs::Identity>{
    if caller_task==0{return None;}
    let owner=network_owner(caller)?;
    if caller_task!=owner.task{return None;}
    Some(owner)
}
// Every association is assembled before dispatch from this holder's actual
// typed INFO and lifecycle queries. Slots and identities never come from wire.
fn load_source_bindings()->[Option<source_binding::Binding>;sex_pdx::browser_sources::BROWSER_COUNT]{
    core::array::from_fn(|index|{
        let plan=sex_pdx::browser_sources::PLANS[index];
        let binding=source_binding::Binding::from_held(plan,
            (plan.lifecycle_slot(),sex_pdx::app_lifecycle::catalog(plan.lifecycle_slot())),
            (plan.entropy_slot(),sex_pdx::entropy_info(plan.entropy_slot())),
            (plan.clock_slot(),sex_pdx::clock_info(plan.clock_slot())),
            (plan.trust_slot(),sex_pdx::trust_info(plan.trust_slot())));
        sex_pdx::serial_record!("[sexnet.entropy.source] held={} available={} source=rdseed fallback=0 broker=private_seed32",binding.is_some()as u8,binding.is_some_and(|b|b.entropy_info().available)as u8);
        sex_pdx::serial_record!("[sexnet.clock.source] held={} source=q35_cmos_utc no_ticks_fallback=1 precision=1",binding.is_some()as u8);
        if let Some(b)=binding{
            sex_pdx::serial_record!("[net.source.binding.held] target={} task={} surface={} lifecycle_slot={} entropy_slot={} clock_slot={} trust_slot={} before_dispatch=1 trust_profile={} trust_root_bytes={} trust_version={}",
                b.target(),b.task(),b.plan().surface(),b.plan().lifecycle_slot(),b.entropy_slot(),b.clock_slot(),b.trust_slot(),b.trust_info().profile,b.trust_info().root_bytes,b.trust_info().version);
        }else{sex_pdx::serial_record!("[net.source.binding.unavailable] target={} fallback=0",plan.target());}
        binding
    })
}
// This partitions retained receipt budgets; it grants no source authority.
// Typed source INFO still authenticates the exact consumer/profile inside the
// existing machines. The caller was already authenticated against held custody.
fn source_receipt_member(owner:jobs::Identity)->bool{
    owner.pd!=0 && owner.task!=0 && sex_pdx::browser_sources::by_target(owner.pd).is_some()
}
fn retain_source_denial(outbox:&mut source_denial::Outbox,kind:source_denial::Kind,owner:jobs::Identity,seq:u32)->bool{
    if source_receipt_member(owner){return false;}
    let retained=outbox.deny(kind,source_denial::Identity{pd:owner.pd,task:owner.task},seq);
    sex_pdx::serial_record!("[net.source.denied] owner={} task={} kind={:?} seq={} retained={} source_effects=0 protected_fences=1",
        owner.pd,owner.task,kind,seq,retained as u8);
    true
}
// Contended or unavailable lifecycle queries are not terminal proof. Keep the
// retained receipt/lease until a live send or exact held terminal observation.
fn source_receipt_live(owner:source_denial::Identity)->Option<bool>{
    use sex_pdx::app_lifecycle as a;
    let row=sex_pdx::app_catalog::by_target(owner.pd)?;
    for slot in a::SLOTS{
        if slot!=row.lifecycle_slot{continue;}
        let Ok(c)=a::catalog(slot)else{continue;};
        if !c.is_sender(owner.pd,owner.task)||!c.is_subject(row.target,row.surface,3){continue;}
        return match a::info(slot){
            Err(a::LIVE)=>Some(true),
            Ok(info) if info.target_pd==owner.pd && info.task_id==owner.task
                && info.required_mask&a::ROLE_NET!=0=>Some(false),
            _=>None,
        };
    }
    None
}
fn poll_source_denials(outbox:&mut source_denial::Outbox){
    if let Some((owner,word))=outbox.pending_reply(){
        match source_receipt_live(owner){
            Some(false)=>{outbox.retire(owner);},
            Some(true) if pdx_reply(owner.pd,word)==0=>outbox.reply_accepted(),
            _=>outbox.reply_deferred(),
        }
    }
}
/// Preserve the active source lease during uncertain lifecycle queries. Its
/// original deadline still applies; uncertainty never permits provider work.
fn maintain_seed_source(seed:&mut entropy::Machine,source_bindings:&[Option<source_binding::Binding>]){
    let before_seed=seed.snapshot();
    if let Some(owner)=seed.owner(){
        match source_receipt_live(source_denial::Identity{pd:owner.pd,task:owner.task}){
            Some(false)=>{seed.retire(owner);},
            Some(true)=>seed.advance(sex_pdx::get_ticks(),||source_binding::lookup(source_bindings,owner.pd,owner.task).ok_or(sex_pdx::entropy_source::DENIED).and_then(|b|sex_pdx::entropy_word(b.entropy_slot())).map(|word|word.value)),
            None=>{seed.maintain_lease(sex_pdx::get_ticks());},
        }
    }
    let after_seed=seed.snapshot();
    if before_seed!=after_seed{sex_pdx::serial_record!("[entropy.seed.progress] owner={:?} ticket={} state={:?} produced={} consumed={} failure={} private=1",after_seed.owner,after_seed.ticket,after_seed.state,after_seed.produced,after_seed.consumed,after_seed.failure);}
}
/// Every pending word keeps its original identity and source-machine floor.
/// A delayed query/Full rotates; only exact held terminal proof retires it.
fn poll_source_receipts(seed:&mut entropy::Machine,clock:&mut certificate_time::Machine,trust:&mut trust_policy::Machine){
    // Queries can outlast a lease. Select only owner metadata first, then
    // recheck current ticks after liveness and before copying any secret word.
    if let Some(owner)=seed.pending_owner(){
        let live=source_receipt_live(source_denial::Identity{pd:owner.pd,task:owner.task});
        seed.maintain_lease(sex_pdx::get_ticks());
        match live{
            Some(false)=>{seed.retire(owner);},
            Some(true)=>{
                if let Some((target,word))=seed.pending_reply(){
                    if target==owner && pdx_reply(owner.pd,word)==0{seed.reply_accepted();}
                    else{seed.reply_deferred();}
                }
            },
            None=>seed.reply_deferred(),
        }
    }else{seed.maintain_lease(sex_pdx::get_ticks());}
    if let Some((owner,word))=clock.pending_reply(){
        match source_receipt_live(source_denial::Identity{pd:owner.pd,task:owner.task}){
            Some(false)=>{clock.retire(owner);},
            Some(true) if pdx_reply(owner.pd,word)==0=>clock.reply_accepted(),
            _=>clock.reply_deferred(),
        }
    }
    if let Some((owner,word))=trust.pending_reply(){
        match source_receipt_live(source_denial::Identity{pd:owner.pd,task:owner.task}){
            Some(false)=>{trust.retire(owner);},
            Some(true) if pdx_reply(owner.pd,word)==0=>trust.reply_accepted(),
            _=>trust.reply_deferred(),
        }
    }
}
struct ClientWire<'e,'a>(Option<&'e mut sex_net::Engine<'a>>,bool);
impl jobs::Wire for ClientWire<'_,'_>{
    fn begin(&mut self,ticket:u32)->Result<(),u32>{let engine=self.0.as_mut().ok_or(sex_pdx::network_job::OFFLINE)?;let result=if self.1 {engine.begin_client_tls(ticket)}else{engine.begin_client(ticket)};result.map_err(|_|sex_pdx::network_job::IO)}
    fn receive(&mut self,out:&mut[u8])->Result<usize,u32>{self.0.as_mut().ok_or(sex_pdx::network_job::OFFLINE)?.client_receive(out).map_err(|_|sex_pdx::network_job::IO)}
    fn send(&mut self,data:&[u8])->Result<usize,u32>{self.0.as_mut().ok_or(sex_pdx::network_job::OFFLINE)?.client_send(data).map_err(|_|sex_pdx::network_job::IO)}
    fn queued(&self)->usize{self.0.as_ref().map_or(0,|e|e.client_queued())}
    fn link(&self)->jobs::Link{match self.0.as_ref().map(|e|e.client_state()){
        Some(sex_net::State::SynSent|sex_net::State::SynReceived)=>jobs::Link::Opening,
        Some(sex_net::State::Established|sex_net::State::FinWait1|sex_net::State::FinWait2)=>jobs::Link::Open,
        Some(sex_net::State::CloseWait|sex_net::State::Closing|sex_net::State::LastAck|sex_net::State::TimeWait)=>jobs::Link::PeerFin,
        _=>jobs::Link::Closed,
    }}
    fn finish_send(&mut self){if let Some(e)=self.0.as_mut(){e.client_finish();}}
    fn abort(&mut self){if let Some(e)=self.0.as_mut(){e.client_abort();}}
}

struct DnsWire<'e,'a>(Option<&'e mut sex_net::Engine<'a>>);
impl dns_jobs::Wire for DnsWire<'_,'_>{
    fn begin(&mut self,ticket:u32)->Result<(),u32>{self.0.as_mut().ok_or(sex_pdx::network_dns::OFFLINE)?.begin_dns(ticket).map_err(|_|sex_pdx::network_dns::IO)}
    fn receive(&mut self,out:&mut[u8;512])->Result<Option<usize>,u32>{self.0.as_mut().ok_or(sex_pdx::network_dns::OFFLINE)?.dns_receive(out).map_err(|_|sex_pdx::network_dns::IO)}
    fn abort(&mut self){if let Some(e)=self.0.as_mut(){e.dns_abort();}}
}
fn packet_owned_live(packet:&sex_net::Frame,tcp:&jobs::Machine,dns:&dns_jobs::Machine,config:Option<&sex_pdx::network_config::Config>)->bool{
    let Some(config)=config else{return false;};
    if let Some(ticket)=packet.client_ticket(config){return tcp.can_transmit(ticket)&&tcp.owner().is_some_and(|o|network_owner(o.pd)==Some(o));}
    if let Some(ticket)=packet.dns_ticket(config){return dns.can_transmit(ticket)&&dns.owner().is_some_and(|o|network_owner(o.pd)==Some(o));}
    true // Existing service-owned ARP/listener traffic carries no app ticket.
}

// ── Phase M: source3 reliability multi-fetch compile gate ──
const PHASE_M_RELIABILITY_ENABLED: bool =
    option_env!("SEXNET_PHASE_M_RELIABILITY_PROOF").is_some();
const DNS_SOURCE3_UDP_TX_ENABLED: bool =
    option_env!("SEXNET_DNS_SOURCE3_PROOF").is_some();

/// Heavy historical proof profile gate. The normal path uses bounded NIC
/// preparation while all IP/transport/application protocols remain offline.
/// Default boot skips e1000 ring proofs, DNS/TCP/HTTP suites, and
/// bounded poll loops (50M/100M iterations).
/// Set SEXOS_SEXNET_PROOF_PROFILE=1 at build time to enable full NIC
/// and protocol proof suites for daily-driver gate verification.
/// Note: Recompiled to clear stale cached environment variable triggers.
const SEXNET_PROOF_PROFILE_ENABLED: bool =
    option_env!("SEXOS_SEXNET_PROOF_PROFILE").is_some();

// --------------------------------------------------------------------------
// Opcodes (local — these are NOT in sex-pdx)
// --------------------------------------------------------------------------

const SEXNET_GET_STATUS:  u64 = 0x200;
const SEXNET_SCAN_WIFI:   u64 = 0x201;
const SEXNET_CONNECT:     u64 = 0x202;
const SEXNET_DISCONNECT:  u64 = 0x203;
const SEXNET_VPN_UP:      u64 = 0x204;
const SEXNET_VPN_DOWN:    u64 = 0x205;
const SEXNET_GET_IP:      u64 = 0x206;
const SEXNET_HTTP_PROOF_LEN: u64 = 0x207;
const SEXNET_HTTP_PROOF_CHUNK: u64 = 0x208;
const SEXNET_HTTP_BODY_LEN: u64 = 0x209;
const SEXNET_HTTP_BODY_CHUNK: u64 = 0x20A;
const SEXNET_DNS_RESOLVE: u64 = 0x20B;
const SEXNET_ERR_UNSUPPORTED:u64=u64::MAX;
const BODY_TEXT: &[u8] = b"Hello SexOS HTTP OK";
static mut PROOF_BUF: [u8; 32] = [0u8; 32];
static mut PROOF_LEN: usize = 0;
static mut BODY_BUF: [u8; 64] = [0u8; 64];
static mut BODY_LEN: usize = 0;
const SEXNET_GUEST_IPV4: [u8; 4] = [10, 0, 2, 15];
const SEXNET_DNS_SERVER_IPV4: [u8; 4] = [10, 0, 2, 3];
const SEXNET_DNS_SERVER_PORT: u16 = 53;
const SEXNET_DNS_SRC_PORT: u16 = 49152;
const SEXNET_DNS_TXID: u16 = 0x1234;
const SEXNET_DNS_QUERY_FRAME_LEN: usize = 71;
const HTTP_GET_BUF_CAP: usize = 192;
const HTTP_RESPONSE_BUF_CAP: usize = 512;
const HTTP_BODY_BUF_CAP: usize = 256;
static mut HTTP_GET_BUF: [u8; HTTP_GET_BUF_CAP] = [0u8; HTTP_GET_BUF_CAP];
static mut HTTP_GET_LEN: usize = 0;
static mut HTTP_RESPONSE_BUF: [u8; HTTP_RESPONSE_BUF_CAP] = [0u8; HTTP_RESPONSE_BUF_CAP];
static mut HTTP_RESPONSE_LEN: usize = 0;
static mut HTTP_BODY_PREFIX_BUF: [u8; HTTP_BODY_BUF_CAP] = [0u8; HTTP_BODY_BUF_CAP];
static mut HTTP_BODY_PREFIX_LEN: usize = 0;
static mut HTTP_STATUS_CODE: u16 = 0;
static mut DNS_A_CACHE_IP: [[u8; 4]; 4] = [[0u8; 4]; 4];
static mut DNS_A_CACHE_VALID: [u8; 4] = [0u8; 4];
static mut DNS_A_CACHE_TTL: [u32; 4] = [0u32; 4];

#[allow(dead_code)]
const NIC_OWNER_HAL_DIAG: u8 = 0;
#[allow(dead_code)]
const NIC_OWNER_SEXNET_RX: u8 = 1;
#[allow(dead_code)]
const NIC_OWNER_SEXNET_TX: u8 = 2;
#[allow(dead_code)]
const NIC_OWNER_SEXNET_FULL: u8 = 3;

static NIC_RX_OWNER: AtomicU8 = AtomicU8::new(NIC_OWNER_HAL_DIAG);
static NIC_TX_OWNER: AtomicU8 = AtomicU8::new(NIC_OWNER_HAL_DIAG);
static mut RX_PERM_DESC_PHYS: u64 = 0;
static mut RX_PERM_DESC_VA: u64 = 0;
static mut RX_PERM_PKT_PHYS: [u64; 8] = [0u64; 8];
static mut RX_PERM_PKT_VA: [u64; 8] = [0u64; 8];
static mut TX_PERM_DESC_PHYS: u64 = 0;
static mut TX_PERM_DESC_VA: u64 = 0;
static mut TX_PERM_FRAME_PHYS: u64 = 0;
static mut TX_PERM_FRAME_VA: u64 = 0;
static mut L2_RX_NEXT: u8 = 0;
static mut L2_RX_COUNT: u32 = 0;
static mut L2_TX_NEXT: u8 = 1;
static mut ARP_CACHE_MAC: [u8; 6] = [0u8; 6];
static mut ARP_CACHE_IP: [u8; 4] = [0u8; 4];
static mut ARP_CACHE_VALID: u8 = 0;
static mut ARP_CACHE_REPLY_COUNT: u32 = 0;

unsafe fn sys_net_diag(selector: u64) -> u64 {
    let result: u64;
    core::arch::asm!(
        "syscall",
        inout("rax") 52u64 => result,
        in("rdi") selector,
        lateout("rcx") _,
        lateout("r11") _,
        options(nostack)
    );
    result
}

// The pool only subdivides this domain's immutable, pre-mapped boot DMA region.
// Both addresses come from the same reservation; no physical address mapping API.
fn reserve_dma(pool: &mut Option<sex_pdx::dma_pool::DmaRegionPool>, bytes: u64) -> (u64, u64) {
    use sex_pdx::memory_region::{QUERY_VIEW, READ, WRITE, DMA_ADDRESS};
    if pool.is_none() {
        let Ok(view) = sex_pdx::memory_region_full_view(
            sex_pdx::SLOT_DMA_REGION, QUERY_VIEW | READ | WRITE | DMA_ADDRESS,
        ) else { return (u64::MAX, u64::MAX); };
        let Ok(new_pool) = sex_pdx::dma_pool::DmaRegionPool::new(view)
            else { return (u64::MAX, u64::MAX); };
        sex_pdx::serial_record!("[sexnet.memory.dma.ready] region_id={} length={}", view.region_id, view.length);
        *pool = Some(new_pool);
    }
    match pool.as_mut().unwrap().reserve(bytes) {
        Ok(buffer) => (buffer.physical_address, buffer.virtual_address),
        Err(_) => (u64::MAX, u64::MAX),
    }
}

unsafe fn proof_reset() {
    PROOF_LEN = 0;
}

unsafe fn proof_push_byte(b: u8) {
    if PROOF_LEN < PROOF_BUF.len() {
        PROOF_BUF[PROOF_LEN] = b;
        PROOF_LEN += 1;
    }
}

unsafe fn proof_push_str(s: &str) {
    for &b in s.as_bytes() {
        proof_push_byte(b);
    }
}

unsafe fn proof_push_u32(mut n: u32) {
    let mut tmp = [0u8; 10];
    let mut i = 0usize;
    if n == 0 {
        proof_push_byte(b'0');
        return;
    }
    while n > 0 && i < tmp.len() {
        tmp[i] = b'0' + (n % 10) as u8;
        n /= 10;
        i += 1;
    }
    while i > 0 {
        i -= 1;
        proof_push_byte(tmp[i]);
    }
}

unsafe fn proof_build(status: u32, bytes: u16, source: u8) {
    proof_reset();
    proof_push_str("HTTP ");
    proof_push_u32(status);
    proof_push_str(" rx=");
    proof_push_u32(bytes as u32);
    proof_push_str("b ");
    match source {
        1 => proof_push_str("mock"),
        2 => proof_push_str("real"),
        _ => proof_push_str("unset"),
    }
}

unsafe fn http_get_build(host: &[u8], path: &[u8]) -> usize {
    let p0 = b"GET ";
    let p1 = b" HTTP/1.1\r\nHost: ";
    let p2 = b"\r\nConnection: close\r\nUser-Agent: sexnet/phase-i\r\n\r\n";
    let needed = p0.len() + path.len() + p1.len() + host.len() + p2.len();
    if needed > HTTP_GET_BUF_CAP {
        return 0;
    }
    let mut o = 0usize;
    for &b in p0 { HTTP_GET_BUF[o] = b; o += 1; }
    for &b in path { HTTP_GET_BUF[o] = b; o += 1; }
    for &b in p1 { HTTP_GET_BUF[o] = b; o += 1; }
    for &b in host { HTTP_GET_BUF[o] = b; o += 1; }
    for &b in p2 { HTTP_GET_BUF[o] = b; o += 1; }
    HTTP_GET_LEN = o;
    o
}

fn build_dns_query_frame_source3(out: &mut [u8; SEXNET_DNS_QUERY_FRAME_LEN]) -> usize {
    let mut i = 0usize;
    while i < SEXNET_DNS_QUERY_FRAME_LEN {
        out[i] = 0;
        i += 1;
    }
    // Ethernet header: dst/src left zeroed for build-proof only, ethertype IPv4.
    out[12] = 0x08;
    out[13] = 0x00;
    // IPv4 header.
    out[14] = 0x45;
    out[15] = 0x00;
    out[16] = 0x00;
    out[17] = 57; // IPv4(20) + UDP(8) + DNS(29)
    out[18] = 0x00;
    out[19] = 0x07;
    out[20] = 0x00;
    out[21] = 0x00;
    out[22] = 64;
    out[23] = 17; // UDP
    out[26] = SEXNET_GUEST_IPV4[0];
    out[27] = SEXNET_GUEST_IPV4[1];
    out[28] = SEXNET_GUEST_IPV4[2];
    out[29] = SEXNET_GUEST_IPV4[3];
    out[30] = SEXNET_DNS_SERVER_IPV4[0];
    out[31] = SEXNET_DNS_SERVER_IPV4[1];
    out[32] = SEXNET_DNS_SERVER_IPV4[2];
    out[33] = SEXNET_DNS_SERVER_IPV4[3];
    // IPv4 checksum.
    let mut ip_sum = 0u32;
    let mut w = 0usize;
    while w < 10 {
        let off = 14 + w * 2;
        let hi = out[off] as u16;
        let lo = out[off + 1] as u16;
        ip_sum += ((hi << 8) | lo) as u32;
        w += 1;
    }
    while (ip_sum >> 16) != 0 {
        ip_sum = (ip_sum & 0xFFFF) + (ip_sum >> 16);
    }
    let ip_ck = !(ip_sum as u16);
    out[24] = ((ip_ck >> 8) & 0xFF) as u8;
    out[25] = (ip_ck & 0xFF) as u8;
    // UDP header.
    out[34] = ((SEXNET_DNS_SRC_PORT >> 8) & 0xFF) as u8;
    out[35] = (SEXNET_DNS_SRC_PORT & 0xFF) as u8;
    out[36] = ((SEXNET_DNS_SERVER_PORT >> 8) & 0xFF) as u8;
    out[37] = (SEXNET_DNS_SERVER_PORT & 0xFF) as u8;
    out[38] = 0x00;
    out[39] = 37; // UDP(8) + DNS(29)
    out[40] = 0x00;
    out[41] = 0x00; // checksum omitted in build-only proof
    // DNS query: txid=0x1234, flags=RD, QD=1, qname=example.com, A IN.
    out[42] = ((SEXNET_DNS_TXID >> 8) & 0xFF) as u8;
    out[43] = (SEXNET_DNS_TXID & 0xFF) as u8;
    out[44] = 0x01;
    out[45] = 0x00;
    out[46] = 0x00;
    out[47] = 0x01;
    out[48] = 0x00;
    out[49] = 0x00;
    out[50] = 0x00;
    out[51] = 0x00;
    out[52] = 0x00;
    out[53] = 0x00;
    out[54] = 0x07;
    out[55] = b'e';
    out[56] = b'x';
    out[57] = b'a';
    out[58] = b'm';
    out[59] = b'p';
    out[60] = b'l';
    out[61] = b'e';
    out[62] = 0x03;
    out[63] = b'c';
    out[64] = b'o';
    out[65] = b'm';
    out[66] = 0x00;
    out[67] = 0x00;
    out[68] = 0x01;
    out[69] = 0x00;
    out[70] = 0x01;
    SEXNET_DNS_QUERY_FRAME_LEN
}

fn find_crlf(buf: &[u8], len: usize) -> usize {
    let mut i = 0usize;
    while i + 1 < len {
        if buf[i] == b'\r' && buf[i + 1] == b'\n' {
            return i;
        }
        i += 1;
    }
    len
}

fn build_hex_peek(buf: &[u8], len: usize, out: &mut [u8]) -> usize {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut o = 0usize;
    let mut i = 0usize;
    while i < len {
        if o + 2 > out.len() {
            break;
        }
        let b = buf[i];
        out[o] = HEX[(b >> 4) as usize];
        out[o + 1] = HEX[(b & 0x0F) as usize];
        o += 2;
        if i + 1 < len {
            if o + 1 > out.len() {
                break;
            }
            out[o] = b' ';
            o += 1;
        }
        i += 1;
    }
    o
}

fn build_ascii_peek(buf: &[u8], len: usize, out: &mut [u8]) -> usize {
    let mut o = 0usize;
    let mut i = 0usize;
    while i < len && o < out.len() {
        let b = buf[i];
        out[o] = if (0x20..=0x7e).contains(&b) { b } else { b'.' };
        o += 1;
        i += 1;
    }
    o
}

fn parse_http_status_line(buf: &[u8], len: usize) -> (u16, usize, &'static str, &'static str) {
    const MAX_STATUS_LINE: usize = 128;
    if len == 0 {
        return (0, 0, "", "empty");
    }
    let scan_cap = if len < MAX_STATUS_LINE { len } else { MAX_STATUS_LINE };
    let mut line_end = scan_cap;
    let mut i = 0usize;
    while i < scan_cap {
        let b = buf[i];
        if b == b'\n' || b == b'\r' {
            line_end = i;
            break;
        }
        i += 1;
    }
    if line_end == scan_cap {
        if len >= MAX_STATUS_LINE {
            return (0, line_end, "", "status_line_too_long");
        }
        return (0, line_end, "", "missing_line_ending");
    }
    if line_end < 12 {
        return (0, line_end, "", "status_line_too_short");
    }
    if buf[0] != b'H' || buf[1] != b'T' || buf[2] != b'T' || buf[3] != b'P' || buf[4] != b'/' || buf[5] != b'1' || buf[6] != b'.' {
        return (0, line_end, "", "bad_http_prefix");
    }
    let version = if buf[7] == b'0' {
        "HTTP/1.0"
    } else if buf[7] == b'1' {
        "HTTP/1.1"
    } else {
        return (0, line_end, "", "unsupported_http_version");
    };
    if buf[8] != b' ' {
        return (0, line_end, "", "missing_status_space");
    }
    let d0 = buf[9];
    let d1 = buf[10];
    let d2 = buf[11];
    if !d0.is_ascii_digit() || !d1.is_ascii_digit() || !d2.is_ascii_digit() {
        return (0, line_end, "", "status_digits_invalid");
    }
    if line_end > 12 && buf[12] != b' ' {
        return (0, line_end, "", "missing_reason_separator");
    }
    let status = ((d0 - b'0') as u16) * 100 + ((d1 - b'0') as u16) * 10 + ((d2 - b'0') as u16);
    (status, line_end, version, "")
}

unsafe fn dns_source3_try_parse_and_cache(pkt_buf: u64, rx_len: usize) -> u32 {
    if rx_len < 54 {
        serial_println!("[sexnet.dns.malformed.reject] reason=rx_too_short ok=1");
        return 0;
    }
    let et0 = core::ptr::read_volatile((pkt_buf + 12) as *const u8);
    let et1 = core::ptr::read_volatile((pkt_buf + 13) as *const u8);
    if et0 != 0x08 || et1 != 0x00 {
        return 0;
    }
    let ihl = ((core::ptr::read_volatile((pkt_buf + 14) as *const u8) & 0x0F) as usize) * 4;
    if ihl < 20 || (14 + ihl + 8) > rx_len {
        serial_println!("[sexnet.dns.malformed.reject] reason=ipv4_ihl_bounds ok=1");
        return 0;
    }
    let proto = core::ptr::read_volatile((pkt_buf + 23) as *const u8);
    if proto != 17 {
        return 0;
    }
    let src0 = core::ptr::read_volatile((pkt_buf + 26) as *const u8);
    let src1 = core::ptr::read_volatile((pkt_buf + 27) as *const u8);
    let src2 = core::ptr::read_volatile((pkt_buf + 28) as *const u8);
    let src3 = core::ptr::read_volatile((pkt_buf + 29) as *const u8);
    if src0 != SEXNET_DNS_SERVER_IPV4[0]
        || src1 != SEXNET_DNS_SERVER_IPV4[1]
        || src2 != SEXNET_DNS_SERVER_IPV4[2]
        || src3 != SEXNET_DNS_SERVER_IPV4[3]
    {
        return 0;
    }
    let udp_base = 14 + ihl;
    let src_port = ((core::ptr::read_volatile((pkt_buf + udp_base as u64) as *const u8) as u16) << 8)
        | (core::ptr::read_volatile((pkt_buf + udp_base as u64 + 1) as *const u8) as u16);
    if src_port != SEXNET_DNS_SERVER_PORT {
        return 0;
    }
    let udp_len = ((core::ptr::read_volatile((pkt_buf + udp_base as u64 + 4) as *const u8) as u16) << 8)
        | (core::ptr::read_volatile((pkt_buf + udp_base as u64 + 5) as *const u8) as u16);
    if udp_len < 8 {
        serial_println!("[sexnet.dns.malformed.reject] reason=udp_len_small ok=1");
        return 0;
    }
    let dns_len = (udp_len as usize) - 8;
    let dns_base = udp_base + 8;
    if dns_base + dns_len > rx_len || dns_len < 12 {
        serial_println!("[sexnet.dns.malformed.reject] reason=dns_bounds ok=1");
        return 0;
    }
    let txid = ((core::ptr::read_volatile((pkt_buf + dns_base as u64) as *const u8) as u16) << 8)
        | (core::ptr::read_volatile((pkt_buf + dns_base as u64 + 1) as *const u8) as u16);
    if txid != SEXNET_DNS_TXID {
        return 0;
    }
    let flags = ((core::ptr::read_volatile((pkt_buf + dns_base as u64 + 2) as *const u8) as u16) << 8)
        | (core::ptr::read_volatile((pkt_buf + dns_base as u64 + 3) as *const u8) as u16);
    let qr = if (flags & 0x8000) != 0 { 1u16 } else { 0u16 };
    let rcode = (flags & 0x000F) as u16;
    if qr == 0 {
        serial_println!("[sexnet.dns.malformed.reject] reason=qr_not_set ok=1");
        return 0;
    }
    if rcode != 0 {
        serial_println!("[sexnet.dns.malformed.reject] reason=rcode_nonzero ok=1");
        return 0;
    }
    let qdcount = ((core::ptr::read_volatile((pkt_buf + dns_base as u64 + 4) as *const u8) as u16) << 8)
        | (core::ptr::read_volatile((pkt_buf + dns_base as u64 + 5) as *const u8) as u16);
    let ancount = ((core::ptr::read_volatile((pkt_buf + dns_base as u64 + 6) as *const u8) as u16) << 8)
        | (core::ptr::read_volatile((pkt_buf + dns_base as u64 + 7) as *const u8) as u16);
    serial_println!(
        "[sexnet.dns.source3.rx.parse] txid=0x1234 qr={} rcode={} ancount={} ok=1",
        qr,
        rcode,
        ancount
    );

    let mut off = dns_base + 12;
    if qdcount > 0 {
        let mut q_iter = 0u32;
        loop {
            if q_iter >= 64 {
                serial_println!("[sexnet.dns.malformed.reject] reason=qname_loop_limit ok=1");
                return 0;
            }
            if off >= dns_base + dns_len {
                serial_println!("[sexnet.dns.malformed.reject] reason=qname_oob ok=1");
                return 0;
            }
            let lab = core::ptr::read_volatile((pkt_buf + off as u64) as *const u8);
            off += 1;
            if lab == 0 {
                break;
            }
            if (lab & 0xC0) != 0 {
                serial_println!("[sexnet.dns.malformed.reject] reason=qname_compression_unsupported ok=1");
                return 0;
            }
            let step = lab as usize;
            if off + step > dns_base + dns_len {
                serial_println!("[sexnet.dns.malformed.reject] reason=qname_label_oob ok=1");
                return 0;
            }
            off += step;
            q_iter += 1;
        }
        if off + 4 > dns_base + dns_len {
            serial_println!("[sexnet.dns.malformed.reject] reason=question_tail_oob ok=1");
            return 0;
        }
        off += 4;
    }

    let mut ai = 0u32;
    while ai < 2 && (ai as u16) < ancount {
        if off + 12 > dns_base + dns_len {
            serial_println!("[sexnet.dns.malformed.reject] reason=answer_header_oob ok=1");
            return 0;
        }
        let n0 = core::ptr::read_volatile((pkt_buf + off as u64) as *const u8);
        if (n0 & 0xC0) == 0xC0 {
            if off + 2 > dns_base + dns_len {
                serial_println!("[sexnet.dns.malformed.reject] reason=answer_name_ptr_oob ok=1");
                return 0;
            }
            off += 2;
        } else {
            let mut name_iter = 0u32;
            loop {
                if name_iter >= 64 {
                    serial_println!("[sexnet.dns.malformed.reject] reason=answer_name_loop_limit ok=1");
                    return 0;
                }
                if off >= dns_base + dns_len {
                    serial_println!("[sexnet.dns.malformed.reject] reason=answer_name_oob ok=1");
                    return 0;
                }
                let lab = core::ptr::read_volatile((pkt_buf + off as u64) as *const u8);
                off += 1;
                if lab == 0 {
                    break;
                }
                if (lab & 0xC0) != 0 {
                    serial_println!("[sexnet.dns.malformed.reject] reason=answer_name_bad_compression ok=1");
                    return 0;
                }
                let step = lab as usize;
                if off + step > dns_base + dns_len {
                    serial_println!("[sexnet.dns.malformed.reject] reason=answer_name_label_oob ok=1");
                    return 0;
                }
                off += step;
                name_iter += 1;
            }
        }
        if off + 10 > dns_base + dns_len {
            serial_println!("[sexnet.dns.malformed.reject] reason=answer_fields_oob ok=1");
            return 0;
        }
        let typ = ((core::ptr::read_volatile((pkt_buf + off as u64) as *const u8) as u16) << 8)
            | (core::ptr::read_volatile((pkt_buf + off as u64 + 1) as *const u8) as u16);
        let cls = ((core::ptr::read_volatile((pkt_buf + off as u64 + 2) as *const u8) as u16) << 8)
            | (core::ptr::read_volatile((pkt_buf + off as u64 + 3) as *const u8) as u16);
        let ttl = ((core::ptr::read_volatile((pkt_buf + off as u64 + 4) as *const u8) as u32) << 24)
            | ((core::ptr::read_volatile((pkt_buf + off as u64 + 5) as *const u8) as u32) << 16)
            | ((core::ptr::read_volatile((pkt_buf + off as u64 + 6) as *const u8) as u32) << 8)
            | (core::ptr::read_volatile((pkt_buf + off as u64 + 7) as *const u8) as u32);
        let rdlen = ((core::ptr::read_volatile((pkt_buf + off as u64 + 8) as *const u8) as u16) << 8)
            | (core::ptr::read_volatile((pkt_buf + off as u64 + 9) as *const u8) as u16);
        off += 10;
        if off + (rdlen as usize) > dns_base + dns_len {
            serial_println!("[sexnet.dns.malformed.reject] reason=rdata_oob ok=1");
            return 0;
        }
        if typ == 1 && cls == 1 && rdlen == 4 {
            let a0 = core::ptr::read_volatile((pkt_buf + off as u64) as *const u8);
            let a1 = core::ptr::read_volatile((pkt_buf + off as u64 + 1) as *const u8);
            let a2 = core::ptr::read_volatile((pkt_buf + off as u64 + 2) as *const u8);
            let a3 = core::ptr::read_volatile((pkt_buf + off as u64 + 3) as *const u8);
            serial_println!(
                "[sexnet.dns.source3.answer.a] idx={} addr={}.{}.{}.{} ttl={} ok=1",
                ai,
                a0,
                a1,
                a2,
                a3,
                ttl
            );
            let mut ins = 0usize;
            while ins < 4 {
                if DNS_A_CACHE_VALID[ins] == 0 {
                    break;
                }
                ins += 1;
            }
            if ins >= 4 {
                ins = 0;
            }
            DNS_A_CACHE_IP[ins] = [a0, a1, a2, a3];
            DNS_A_CACHE_TTL[ins] = ttl;
            DNS_A_CACHE_VALID[ins] = 1;
            serial_println!(
                "[sexnet.dns.source3.cache.insert] idx={} addr={}.{}.{}.{} ok=1",
                ins,
                a0,
                a1,
                a2,
                a3
            );
        }
        off += rdlen as usize;
        ai += 1;
    }
    1
}

// --------------------------------------------------------------------------
// TCP state machine (Phase G)
// --------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum TcpState { Closed, SynSent, Established, FailedRst, FailedTimeout }

static TCP_STATE: Mutex<TcpState> = Mutex::new(TcpState::Closed);
static mut TCP_LOCAL_PORT: u16 = 7777;
static mut TCP_REMOTE_PORT: u16 = 18081;
static mut TCP_LOCAL_SEQ: u32 = 42;
static mut TCP_REMOTE_SEQ: u32 = 0;
static mut TCP_REMOTE_IP: [u8; 4] = [10, 0, 2, 2]; // gateway
static mut TCP_SYN_COUNT: u32 = 0;
static mut TCP_ACK_COUNT: u32 = 0;
static mut TCP_RST_COUNT: u32 = 0;
static mut TCP_TIMEOUT_COUNT: u32 = 0;

// --------------------------------------------------------------------------
// PDX dispatch
// --------------------------------------------------------------------------

fn handle_call(syscall_id: u64, arg0: u64, arg1: u64) -> u64 {
    match syscall_id {
        SEXNET_GET_STATUS => {
            if arg0 == SEXNET_HTTP_PROOF_LEN {
                let len = unsafe { PROOF_LEN };
                serial_println!("[sexnet.packed_text.len] len={}", len);
                return len as u64;
            }
            if arg0 == SEXNET_HTTP_PROOF_CHUNK {
                let idx = arg1 as usize;
                let start = idx.saturating_mul(8);
                let proof_len = unsafe { PROOF_LEN };
                if start >= proof_len {
                    return u64::MAX;
                }
                let end = core::cmp::min(start + 8, proof_len);
                let bytes = end - start;
                let mut packed = 0u64;
                let mut i = 0usize;
                while i < bytes {
                    let b = unsafe { PROOF_BUF[start + i] };
                    packed |= (b as u64) << (i * 8);
                    i += 1;
                }
                serial_println!("[sexnet.packed_text.chunk] idx={} bytes={}", idx, bytes);
                return packed;
            }
            if arg0 == SEXNET_HTTP_BODY_LEN {
                let body_len = unsafe { BODY_LEN };
                if body_len > 0 {
                    serial_println!("[sexnet.body_text.len] len={}", body_len);
                    return body_len as u64;
                }
                serial_println!("[sexnet.body_text.len] len={}", BODY_TEXT.len());
                return BODY_TEXT.len() as u64;
            }
            if arg0 == SEXNET_HTTP_BODY_CHUNK {
                let idx = arg1 as usize;
                let start = idx.saturating_mul(8);
                let body_len = unsafe { BODY_LEN };
                if body_len > 0 {
                    if start >= body_len {
                        return u64::MAX;
                    }
                    let end = core::cmp::min(start + 8, body_len);
                    let bytes = end - start;
                    let mut packed = 0u64;
                    let mut i = 0usize;
                    while i < bytes {
                        let b = unsafe { BODY_BUF[start + i] };
                        packed |= (b as u64) << (i * 8);
                        i += 1;
                    }
                    serial_println!("[sexnet.body_text.chunk] idx={} bytes={}", idx, bytes);
                    return packed;
                }
                if start >= BODY_TEXT.len() {
                    return u64::MAX;
                }
                let end = core::cmp::min(start + 8, BODY_TEXT.len());
                let bytes = end - start;
                let mut packed = 0u64;
                let mut i = 0usize;
                while i < bytes {
                    packed |= (BODY_TEXT[start + i] as u64) << (i * 8);
                    i += 1;
                }
                serial_println!("[sexnet.body_text.chunk] idx={} bytes={}", idx, bytes);
                return packed;
            }
            // The normal service has no implemented connection control path.
            // Cached/sample body bytes never establish transport connectivity.
            0
        }

        // Arguments are data, never authority to dereference a global address.
        // These controls have no real implementation and cannot claim success.
        SEXNET_SCAN_WIFI|SEXNET_CONNECT|SEXNET_DISCONNECT|SEXNET_VPN_UP|SEXNET_VPN_DOWN=>SEXNET_ERR_UNSUPPORTED,
        SEXNET_GET_IP => 0,
        SEXNET_DNS_RESOLVE => {
            let host_id = arg0;
            if host_id != 1 {
                serial_println!(
                    "[browser.dns.resolve.miss] host_id={} ok=1 reason=unsupported_host",
                    host_id
                );
                return 0;
            }

            let mut idx = 0usize;
            while idx < 4 {
                let (valid, ttl, ip) = unsafe {
                    (
                        DNS_A_CACHE_VALID[idx],
                        DNS_A_CACHE_TTL[idx],
                        DNS_A_CACHE_IP[idx],
                    )
                };
                if valid != 0 && ttl != 0 {
                    let packed = u32::from_be_bytes(ip) as u64;
                    serial_println!(
                        "[browser.dns.resolve.ok] addr={}.{}.{}.{} ok=1",
                        ip[0],
                        ip[1],
                        ip[2],
                        ip[3]
                    );
                    return packed;
                }
                idx += 1;
            }

            serial_println!("[browser.dns.resolve.miss] host_id=1 ok=1 reason=cache_miss");
            0
        }
        _ => u64::MAX,
    }
}

// --------------------------------------------------------------------------
// Entry
// --------------------------------------------------------------------------

fn command_probe() {
    use sex_pdx::pci_command as w;
    // Read-only normal-profile probe. No device activation, ring or DMA work.
    for (slot,set,clear) in [(0,0,0),((1u64<<32)|sex_pdx::SLOT_NIC,2,4),
        (sex_pdx::SLOT_NIC,1,0),(sex_pdx::SLOT_NIC,1u64<<32,0),
        (sex_pdx::SLOT_NIC,w::MEMORY as u64,w::MEMORY as u64)] {
        assert_eq!(sex_pdx::device_command(slot,set,clear),Err(w::DENIED),"NIC_COMMAND_AUTHORITY_PROBE");
    }
    match sex_pdx::device_command(sex_pdx::SLOT_NIC,0,0) {
        Ok(r)=>{
            assert!(r.before==r.after&&!r.changed,"NIC_COMMAND_QUERY_MUTATION");
            sex_pdx::serial_record!("[sexnet.nic.command.ready] before={} after={} requested_bits=0 changed=0 denied=5 ok=1",r.before,r.after);
        },
        Err(error)=>sex_pdx::serial_record!("[sexnet.nic.command.unavailable] status={} requested_bits=0 denied=5 ok=1",error),
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    sex_rt::heap_init();
    let mut restriction=sex_pdx::restricted_helper_provider::Provider::new();
    restriction.initialize(&restricted::JOURNAL,&mut restricted::Kernel);
    restricted::publish(&restriction);
    command_probe();
    for slot in [0,(1u64<<32)|sex_pdx::SLOT_NIC,sex_pdx::SLOT_DMA_REGION,sex_pdx::SLOT_DISPLAY] {
        assert_eq!(sex_pdx::device_identity(slot),Err(sex_pdx::pci_command::DENIED),"NIC_BOOT_IDENTITY_PROBE");
    }
    sex_pdx::serial_record!("[sexnet.nic.identity.denied] requests=4 output_zero=1 ok=1");
    let mut dma_pool = None;
    let raw = unsafe { sys_net_diag(0) };
    let status = (raw >> 32) as u32;
    let source = ((raw >> 16) & 0xFF) as u8;
    let bytes = (raw & 0xFFFF) as u16;
    serial_println!(
        "[net.diag.syscall.call] syscall=52 status={} bytes={} source={}",
        status,
        bytes,
        source
    );
    unsafe {
        proof_build(status, bytes, source);
    }
    let proof_len = unsafe { PROOF_LEN };
    serial_println!(
        "[sexnet.dynamic_text.set] status={} bytes={} source={} len={} ok=1",
        status,
        bytes,
        source,
        proof_len
    );
    if source == 2 {
        serial_println!("[legacy.source2.dns.not_used] source=2 dns=0 ok=1");
        let blen_raw = unsafe { sys_net_diag(1) };
        let blen = core::cmp::min(blen_raw as usize, 64usize);
        if blen > 0 {
            serial_println!("[sexnet.body.fetch.begin] len={}", blen);
            let chunks = (blen + 7) / 8;
            let mut ci = 0usize;
            while ci < chunks {
                let packed = unsafe { sys_net_diag(2 + ci as u64) };
                let mut bi = 0usize;
                while bi < 8 {
                    let idx = ci * 8 + bi;
                    if idx >= blen {
                        break;
                    }
                    let byte = ((packed >> (bi * 8)) & 0xFF) as u8;
                    let sane = if byte == b'\r' || byte == b'\n' { b' ' } else { byte };
                    unsafe {
                        BODY_BUF[idx] = sane;
                    }
                    bi += 1;
                }
                ci += 1;
            }
            unsafe {
                BODY_LEN = blen;
            }
            serial_println!("[sexnet.dynamic_body.set] len={} source=2 ok=1", blen);
        }
    }
    serial_println!("[sexnet.boot] ok=1 reason=passive_spawn");
    serial_println!("[sexnet.passive.ready] network=0 dns=0 tcp=0 http=0 tls=0 ok=1 reason=app_connectivity_offline");
    serial_println!("[sexnet.passive.spawn.done] ok=1 spawned=1 browser_network=0");
    if SEXNET_PROOF_PROFILE_ENABLED {
        diag_proof::run_proof_profile(&mut dma_pool);
    } else {
        serial_println!("[boot.default.profile] proofs=light ok=1 reason=sexnet_proof_profile_not_set");
        serial_println!("[sexnet.passive.ready.fast] network=0 dns=0 tcp=0 http=0 tls=0 ok=1");
    }
    // Ring3 probes execute the real self-only timed-wait frontend; invalid
    // intervals and every spare field must fail before a task can park.
    for (ticks,extra) in [(0,0),(65,0),(u64::MAX,0),(1,1),(1,2),(1,3),(1,4)]{
        let result:u64;
        unsafe{core::arch::asm!("syscall",inlateout("rax")70u64=>result,in("rdi")ticks,
            in("rsi")if extra==1{15u64}else{0},in("rdx")if extra==2{15u64}else{0},
            in("r10")if extra==3{15u64}else{0},in("r8")if extra==4{15u64}else{0},out("rcx")_,out("r11")_);}
        assert_eq!(result,sex_pdx::ERR_CAP_INVALID,"SELF_WAIT_FRONTEND_PROBE");
    }
    sex_pdx::serial_record!("[sexnet.wait.authority] invalid_intervals=3 spare_arguments=4 ok=1");
    for(slot,extra)in[(0,0),(sex_pdx::SLOT_NET,0),(sex_pdx::SLOT_NIC|(1u64<<32),0),(sex_pdx::SLOT_NIC,1),(sex_pdx::SLOT_NIC,2),(sex_pdx::SLOT_NIC,3),(sex_pdx::SLOT_NIC,4)]{
        let(status,a,b,c,d):(u64,u64,u64,u64,u64);
        unsafe{core::arch::asm!("syscall",inlateout("rax")sex_pdx::network_config::SYS_CONFIG=>status,in("rdi")slot,
            inlateout("rsi")if extra==1{1u64}else{0}=>a,inlateout("rdx")if extra==2{1u64}else{0}=>b,
            inlateout("r10")if extra==3{1u64}else{0}=>c,inlateout("r8")if extra==4{1u64}else{0}=>d,
            out("rcx")_,out("r11")_);}
        assert_eq!([status,a,b,c,d],[sex_pdx::pci_command::DENIED,0,0,0,0],"BOOT_NETWORK_FRONTEND_DENIAL");
    }
    sex_pdx::serial_record!("[sexnet.network.config.denied] requests=7 output_zero=1 ok=1");
    let network_config_result=sex_pdx::device_network_config(sex_pdx::SLOT_NIC);
    // No network card of our own: the settings come with the USB adapter region instead.
    let usb_config=network_config_result.is_err().then(||sex_pdx::device_network_config(sex_pdx::usb_net::SLOT).ok()).flatten();
    let network_config=network_config_result.ok().or(usb_config);
    if let Some(config)=network_config{let w=config.to_words();sex_pdx::serial_record!("[sexnet.network.config] words={:x},{:x},{:x},{:x} origin=held_boot_nic immutable=1 route=metadata",w[0],w[1],w[2],w[3]);}
    else{sex_pdx::serial_record!("[sexnet.network.config.unavailable] network=0 fallback=0");}
    let source_denials=unsafe { &mut SOURCE_DENIALS };
    let denial_bytes=core::mem::size_of::<source_denial::Outbox>();
    assert!(denial_bytes<4096,"SOURCE_DENIAL_STORAGE_BUDGET");
    sex_pdx::serial_record!("[net.source.denial.storage] bytes={} owners={} slots={} bound=4096 public=1",denial_bytes,source_denial::OWNERS_PER_KIND,source_denial::TOTAL_SLOTS);
    let mut app_custody=sex_pdx::app_lifecycle::ServiceCustody::new();
    let mut outbound=jobs::Machine::new();
    let mut outbound_changes=0u64;
    let mut dns=dns_jobs::Machine::new();
    let source_bindings=load_source_bindings();
    let mut seed=entropy::Machine::new();
    let mut clock=certificate_time::Machine::new();
    let mut trust=trust_policy::Machine::new();
    let mut dns_changes=0u64;
    // Finite, non-reused job tickets retain their first submitted frame even
    // after an earlier stream consumed the device's ordinary sample budget.
    let mut last_job_egress=0u32;
    let mut last_dns_egress=0u32;
    // Exclusive profiles: never alias a normal driver and the historical proof
    // driver's pool/queues over the same immutable BOOT device reservation.
    let mut ethernet:Option<link::Link<nic::Live>>=None;
    let mut device = if SEXNET_PROOF_PROFILE_ENABLED {None} else if network_config.is_none(){
        sex_pdx::serial_record!("[sexnet.nic.prepare.unavailable] status={} dma=0 packets=0",network_config_result.err().unwrap_or(sex_pdx::pci_command::DENIED));None
    } else {
        match nic::Live::open() {
            Ok(hardware) => Some(nic::Device::new(hardware, sex_pdx::get_ticks())),
            Err(status) => match virtio_net::Driver::open() {
                Ok(v) => {
                    let m = v.mac;
                    sex_pdx::serial_record!("[sexnet.virtio.ready] vendor=1af4 product=1041 rx={} tx={} mac={:02x}{:02x}{:02x}{:02x}{:02x}{:02x} dma_region=2 used={}",
                        v.rx_count(), v.tx_count(), m[0], m[1], m[2], m[3], m[4], m[5], virtio_net::USED_BYTES);
                    ethernet = Some(link::Link::Virtio(v));
                    None
                },
                Err(_) => {
                    sex_pdx::serial_record!("[sexnet.nic.prepare.unavailable] status={} dma=0 packets=0",status);
                    None
                },
            },
        }
    };
    // Intel Wi-Fi (stages W2-W3): power up and initialise the firmware beside the wired NIC.
    let mut wifi=wifi::Wifi::open(sex_pdx::get_ticks());
    let mut usb_look=0u64;
    let mut pending_packet:Option<sex_net::Frame>=None;
    let mut transport:Option<sex_net::Engine<'static>>=None;
    let mut wifi_transport=false;
    let mut transport_changes=0u64;
    let mut transfer_changes=0u64;
    let mut timed_waits=0u64;
    let mut net_irq=irq_wait::NetIrq::default();
    let mut web=web::Service::new();let mut web_replies:[Option<(u32,u64)>;16]=[None;16];
    loop {
        restriction.poll(&mut restricted::Kernel,|effect|match effect {
            sex_pdx::restricted_helper_provider::Effect::Scrub(subject)=>{
                if let Some(owner)=outbound.owner().filter(|owner|owner.pd==subject.pd){outbound.retire(owner,&mut ClientWire(transport.as_mut(),false));}
                if let Some(owner)=dns.owner().filter(|owner|owner.pd==subject.pd){dns.retire(owner,&mut DnsWire(transport.as_mut()));}
                web.quarantine(subject.pd,transport.as_mut());
                for slot in web_replies.iter_mut(){if slot.is_some_and(|(pd,_)|pd==subject.pd){*slot=None;}}
                source_denials.retire(source_denial::Identity{pd:subject.pd,task:subject.task});
                if pending_packet.as_ref().is_some_and(|f|!packet_owned_live(f,&outbound,&dns,network_config.as_ref())){pending_packet=None;}
                restricted::scrub(subject)
            },
            sex_pdx::restricted_helper_provider::Effect::Install(_)|sex_pdx::restricted_helper_provider::Effect::Expire(_)=>true,
        });
        restricted::publish(&restriction);
        let preparing = if let Some(dev) = device.as_mut() {
            let before = dev.phase();
            if dev.pending() { dev.advance(sex_pdx::get_ticks()); }
            if dev.phase() != before {
                sex_pdx::serial_record!("[sexnet.nic.prepare] from={:?} to={:?} failure={:?} status={} mac={:02x}{:02x}{:02x}{:02x}{:02x}{:02x} dma=0 packets=0",before,dev.phase(),dev.failure(),dev.status,dev.mac[0],dev.mac[1],dev.mac[2],dev.mac[3],dev.mac[4],dev.mac[5]);
            }
            dev.pending()
        } else { false };
        let preparing = preparing | match wifi.as_mut() {
            Some(w) if w.pending() => { w.advance(sex_pdx::get_ticks()); w.pending() }
            _ => false,
        };
        if device.as_ref().is_some_and(|dev|dev.phase()==nic::Phase::Quiescent) {
            let (hardware,mac)=device.take().unwrap().into_quiescent().expect("NIC_PREPARATION_CUSTODY");
            ethernet=Some(link::Link::Pci(ethernet::Driver::new(hardware,mac,sex_pdx::get_ticks())));
        }
        // The USB adapter was pulled out: forget it and its connections; a new one starts afresh.
        if ethernet.as_ref().is_some_and(|l|matches!(l,link::Link::Usb(_))&&!l.active()){
            ethernet=None;transport=None;pending_packet=None;web.reset_link();
            sex_pdx::serial_record!("[sexnet.usb.link.gone]");
        }
        // A USB network adapter, when there is no card of our own: looked for every 100 ticks.
        if ethernet.is_none()&&device.is_none()&&usb_config.is_some()&&sex_pdx::get_ticks()>=usb_look{
            usb_look=sex_pdx::get_ticks()+100;
            if let Some(usb)=link::Usb::open(){
                let m=usb.mac;
                sex_pdx::serial_record!("[sexnet.usb.link] mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",m[0],m[1],m[2],m[3],m[4],m[5]);
                ethernet=Some(link::Link::Usb(usb));
            }
        }
        let mut polling=false;
        if let Some(owner)=outbound.owner(){
            if network_owner(owner.pd)!=Some(owner){outbound.retire(owner,&mut ClientWire(transport.as_mut(),false));}
        }
        if let Some(owner)=dns.owner(){if network_owner(owner.pd)!=Some(owner){dns.retire(owner,&mut DnsWire(transport.as_mut()));}}
        maintain_seed_source(&mut seed,&source_bindings);
        // Released DNS observations retain no active socket. Check their exact
        // live identities and nominal-tick expiry even on transport-offline turns.
        dns.maintain_records(sex_pdx::get_ticks(),|owner|network_owner(owner.pd)==Some(owner));
        if pending_packet.as_ref().is_some_and(|f|!packet_owned_live(f,&outbound,&dns,network_config.as_ref())){pending_packet=None;}
        // Several frames each turn, not one: a download needs a frame in and an ACK
        // out for every 1.4 KB, and a turn costs a yield or a timer wait.
        // Stage W5e: a connected Wi-Fi link takes the IP stack (the wired port is set
        // aside while it is up); it gives it back when the link goes down.
        let wifi_up=wifi.as_ref().is_some_and(|w|w.link_up());
        if wifi_up&&!wifi_transport{
            if let (Some(config),Some(mac))=(network_config,wifi.as_ref().and_then(|w|w.link_mac())){
                pending_packet=None;drop(transport.take());web.reset();
                transport=Some(new_engine(config,mac,0x7365786f735f7769));
                wifi_transport=true;
                sex_pdx::serial_record!("[sexnet.wifi.transport] up=1 mac={:02x}{:02x}{:02x}{:02x}{:02x}{:02x} wired_set_aside={}",mac[0],mac[1],mac[2],mac[3],mac[4],mac[5],ethernet.is_some() as u8);
            } else { sex_pdx::serial_record!("[sexnet.wifi.transport] up=0 reason=no_network_config"); }
        } else if !wifi_up&&wifi_transport{
            if let Some(engine)=transport.as_mut(){engine.stop(sex_net::Error::Stopped);}
            transport=None;pending_packet=None;wifi_transport=false;web.reset();
            // A running wired port takes the IP stack back at once (its own start
            // only happens on the move to Running, which is long past).
            let wired=match (ethernet.as_ref().filter(|d|d.phase()==ethernet::Phase::Running),network_config) {
                (Some(driver),Some(config))=>{transport=Some(new_engine(config,driver.mac(),0x7365786f735f3736));true}
                _=>false,
            };
            sex_pdx::serial_record!("[sexnet.wifi.transport] up=0 reason=link_down wired={}",wired as u8);
        }
        // The wired card's interrupt (MSI or MSI-X vector 0 of SLOT_NIC): take the bit
        // and clear the card's causes before draining the ring; arm it once the card runs.
        if net_irq.armed {
            let bits=sex_pdx::device::irq_take();
            if net_irq.took(bits){if let Some(d)=ethernet.as_mut().filter(|l|l.has_irq()){d.acknowledge_interrupts();}}
            if !ethernet.as_ref().is_some_and(|l|l.active()&&l.has_irq()){
                let _=sex_pdx::device::irq_mask(sex_pdx::SLOT_NIC,0);net_irq.reset();
                sex_pdx::serial_record!("[sexnet.irq] armed=0 reason=link_gone polling=1");
            }
        } else if net_irq.may_arm() {
            if let Some(d)=ethernet.as_mut().filter(|l|l.has_irq()&&l.phase()==ethernet::Phase::Running){
                use sex_pdx::device::Mode;
                match sex_pdx::device::at_slot(sex_pdx::SLOT_NIC).filter(|l|l.vectors>0&&l.mode!=Mode::None){
                    Some(lease)=>{
                        if !d.arm_interrupts(lease.mode==Mode::MsiX){
                            net_irq.gave_up=true;
                            sex_pdx::serial_record!("[sexnet.irq] armed=0 mode={} model={:?} reason=registers polling=1",lease.mode.name(),d.model());
                        }else{match sex_pdx::device::irq_unmask(sex_pdx::SLOT_NIC,0){
                            Ok(())=>{net_irq.armed();sex_pdx::serial_record!("[sexnet.irq] armed=1 mode={} model={:?} quiet_ticks={} polling=0",lease.mode.name(),d.model(),irq_wait::QUIET_TICKS);},
                            Err(e)=>{d.disarm_interrupts();net_irq.gave_up=true;sex_pdx::serial_record!("[sexnet.irq] armed=0 mode={} unmask_error={:#x} polling=1",lease.mode.name(),e);},
                        }}
                    },
                    None=>{net_irq.gave_up=true;sex_pdx::serial_record!("[sexnet.irq] armed=0 mode=none model={:?} polling=1",d.model());},
                }
            }
        }
        let mut burst=0u32;let mut burst_full=false;
        loop {
            let mut progressed=false;
            if wifi_transport { if let (Some(w),Some(engine))=(wifi.as_mut(),transport.as_mut()) {
                // One frame a turn into the stack, the rest wait in the link's queue.
                let receive=engine.can_receive();
                progressed|=w.link_receive(|frame|receive&&engine.submit_frame(frame).is_ok());
                engine.advance(sex_pdx::get_ticks());
                web.pump(unsafe{&mut *(engine as *mut sex_net::Engine<'static>)});
                let duplex=outbound.is_duplex();
                outbound.advance(sex_pdx::get_ticks(),&mut ClientWire(Some(&mut *engine),duplex));
                dns.advance(sex_pdx::get_ticks(),&mut DnsWire(Some(&mut *engine)));
                if engine.failure().is_some(){pending_packet=None;}
                else if pending_packet.is_none(){pending_packet=engine.take_frame();}
                if pending_packet.as_ref().is_some_and(|f|!packet_owned_live(f,&outbound,&dns,network_config.as_ref())){pending_packet=None;}
                if w.link_ready(){
                    if let Some(packet)=pending_packet.take(){progressed|=w.link_send(&packet.bytes[..packet.length]);}
                }
                polling=true;
            }}
            if let Some(driver)=ethernet.as_mut().filter(|_|!wifi_transport) {
                let before=driver.phase();
                let now_tick=sex_pdx::get_ticks();
                // Fast batched RX drain when Running: pull up to 16 frames per wakeup with
                // a single refill/tail update and zero intermediate Frame copies on virtio-net.
                if before==ethernet::Phase::Running {
                    // Reclaim TX completions first without popping RX yet.
                    if let Some(ethernet::Event::Transmitted{sequence,index,length,hash})=driver.advance_with_receive(now_tick,false) {
                        progressed=true;
                        if sequence<=64||sequence.is_power_of_two(){sex_pdx::serial_record!("[sexnet.ether.tx.done] sequence={} index={} length={} hash={:#x}",sequence,index,length,hash);}
                    }
                    if let Some(engine)=transport.as_mut() {
                        let mut silent_irq=false;
                        let drained=driver.drain_rx_batch(now_tick,16,|sequence,index,bytes|{
                            if !engine.can_receive(){return false;}
                            if net_irq.received()==irq_wait::Verdict::Silent{
                                let _=sex_pdx::device::irq_mask(sex_pdx::SLOT_NIC,0);
                                silent_irq=true;
                                sex_pdx::serial_record!("[sexnet.irq.silent] missed={} wakes=0 polling=1",irq_wait::SILENT_LIMIT);
                            }
                            if sequence<=64||sequence.is_power_of_two(){sex_pdx::serial_record!("[sexnet.ether.rx] sequence={} index={} length={} hash={:#x}",sequence,index,bytes.len(),ethernet::fingerprint(bytes));}
                            engine.submit_frame(bytes).is_ok()
                        });
                        if drained>0{progressed=true;}
                        if silent_irq{driver.disarm_interrupts();}
                    }
                } else {
                let receive=transport.as_ref().is_none_or(|engine|engine.can_receive());
                let event=driver.advance_with_receive(now_tick,receive);progressed|=event.is_some();
                if driver.phase()!=before {
                    sex_pdx::serial_record!("[sexnet.ether.phase] from={:?} to={:?} failure={:?}",before,driver.phase(),driver.failure());
                    if driver.phase()==ethernet::Phase::Running {
                        sex_pdx::serial_record!("[sexnet.ether.ready] model={:?} region=2 budget=262144 used=221184 descriptors=96/8 buffer=2048 polling=cooperative timing_verified={} network=0 dns=0 tcp=0 http=0 tls=0",driver.model(),driver.timing_verified() as u8);
                        let mut packet=sex_net::Frame{length:60,bytes:[0;sex_net::MAX_FRAME]};
                        packet.bytes[..60].copy_from_slice(&arp::request_configured(driver.mac(),&network_config.expect("BOOT_NETWORK_CONFIG")).expect("BOOT_ARP_CONFIG"));pending_packet=Some(packet);
                        transport=Some(new_engine(network_config.expect("BOOT_NETWORK_CONFIG"),driver.mac(),0x7365786f735f3736));
                        let gateway=network_config.expect("BOOT_NETWORK_CONFIG").gateway;
                        sex_pdx::serial_record!("[sexnet.route.ready] gateway={}.{}.{}.{} default=1 routes=1 route_capacity={} neighbors={} discovery_ms=1000 expiry_ms=60000 heap=0 authority=held_boot_nic",gateway[0],gateway[1],gateway[2],gateway[3],sex_net::ROUTE_CAPACITY,sex_net::NEIGHBOR_CAPACITY);
                        sex_pdx::serial_record!("[sexnet.transport.ready] implementation=smoltcp0.14.0 flows=1 rx=4096 tx=4096 turn=256 port=46076 no_std=1 heap=0 diagnostic_listener=1 predictable_seed=1 app_network=0 dns=0 http=0 tls=0");
                        sex_pdx::serial_record!("[sexnet.dns.ready] jobs=1 host=probe.sexos.test peer_port=46079 datagram=512 retries=0 service_data=1");
                        sex_pdx::serial_record!("[sexnet.jobs.ready] app_jobs=1 outbound_flows=1 rx=4096 tx=4096 client_port_base=48000 peer_port=46078 service_data=1");
                    }
                }
                match event {
                    Some(ethernet::Event::Received{sequence,index,frame})=>{
                        if net_irq.received()==irq_wait::Verdict::Silent{
                            let _=sex_pdx::device::irq_mask(sex_pdx::SLOT_NIC,0);
                            driver.disarm_interrupts();
                            sex_pdx::serial_record!("[sexnet.irq.silent] missed={} wakes=0 polling=1",irq_wait::SILENT_LIMIT);
                        }
                        if sequence<=64||sequence.is_power_of_two(){sex_pdx::serial_record!("[sexnet.ether.rx] sequence={} index={} length={} hash={:#x}",sequence,index,frame.length,ethernet::fingerprint(&frame.bytes[..frame.length]));}
                        if let Some(engine)=transport.as_mut(){
                            engine.submit_frame(&frame.bytes[..frame.length]).expect("PROTOCOL_RX_CUSTODY");
                        }
                    },
                    Some(ethernet::Event::Transmitted{sequence,index,length,hash})=>{
                        if sequence<=64||sequence.is_power_of_two(){sex_pdx::serial_record!("[sexnet.ether.tx.done] sequence={} index={} length={} hash={:#x}",sequence,index,length,hash);}
                    },
                    Some(ethernet::Event::Dropped{index,length,status,errors})=>{
                        if driver.dropped()<=64||driver.dropped().is_power_of_two(){sex_pdx::serial_record!("[sexnet.ether.rx.drop] index={} length={} status={} errors={} total={}",index,length,status,errors,driver.dropped());}
                    },None=>{},
                }
                }
                if let Some(engine)=transport.as_mut(){
                    let before=engine.state();let stats=engine.statistics();let failure=engine.failure();
                    engine.advance(sex_pdx::get_ticks());let after=engine.statistics();
                    if engine.state()!=before {
                        transport_changes=transport_changes.saturating_add(1);
                        if transport_changes<=64||transport_changes.is_power_of_two(){sex_pdx::serial_record!("[sexnet.transport.state] from={:?} to={:?} flow={} received={} queued={} receive_hash={:#x} queue_hash={:#x}",before,engine.state(),after.flow,after.flow_received,after.flow_queued,after.flow_receive_hash,after.flow_queue_hash);}
                    }
                    if after.received!=stats.received||after.queued!=stats.queued {
                        transfer_changes=transfer_changes.saturating_add(1);
                        if transfer_changes<=64||transfer_changes.is_power_of_two(){sex_pdx::serial_record!("[sexnet.transport.bytes] flow={} received={} queued={} receive_hash={:#x} queue_hash={:#x} scope=private_custody_not_delivery",after.flow,after.flow_received,after.flow_queued,after.flow_receive_hash,after.flow_queue_hash);}
                    }
                    web.pump(unsafe{&mut *(engine as *mut sex_net::Engine<'static>)});
                    if engine.failure()!=failure{sex_pdx::serial_record!("[sexnet.transport.failed] error={:?}",engine.failure());}
                    let previous=outbound.snapshot();
                    let duplex=outbound.is_duplex();
                    outbound.advance(sex_pdx::get_ticks(),&mut ClientWire(Some(&mut *engine),duplex));
                    let current=outbound.snapshot();
                    if previous.state!=current.state{
                        outbound_changes=outbound_changes.saturating_add(1);
                        if outbound_changes<=64||outbound_changes.is_power_of_two(){sex_pdx::serial_record!("[net.job.state] owner={:?} ticket={} from={:?} to={:?} staged={} queued={} received={} scope=private_job",outbound.owner(),current.ticket,previous.state,current.state,current.staged,current.sent,current.received);}
                    }
                    let before_dns=dns.state();dns.advance(sex_pdx::get_ticks(),&mut DnsWire(Some(&mut *engine)));
                    if before_dns!=dns.state(){dns_changes=dns_changes.saturating_add(1);if dns_changes<=64||dns_changes.is_power_of_two(){sex_pdx::serial_record!("[net.dns.state] owner={:?} ticket={} from={:?} to={:?} scope=controlled_query",dns.owner(),dns.ticket(),before_dns,dns.state());}}
                    // Transport stop also revokes private egress already collected
                    // here. Submitted DMA remains in the driver's custody.
                    if engine.failure().is_some(){pending_packet=None;}
                    else if pending_packet.is_none(){pending_packet=engine.take_frame();}
                }
                if pending_packet.as_ref().is_some_and(|f|!packet_owned_live(f,&outbound,&dns,network_config.as_ref())){pending_packet=None;}
                let transport_healthy=transport.as_ref().is_some_and(|engine|engine.failure().is_none());
                if transport_healthy&&driver.phase()==ethernet::Phase::Running {
                    // Batched TX submission: drain up to 16 egress frames per wakeup with a
                    // single virtio-net TX doorbell flush at the end of the batch.
                    let mut tx_batch=0usize;
                    while tx_batch<16 && !driver.busy() {
                        if pending_packet.is_none() {
                            if let Some(engine)=transport.as_mut() {
                                pending_packet=engine.take_frame();
                                if pending_packet.as_ref().is_some_and(|f|!packet_owned_live(f,&outbound,&dns,network_config.as_ref())){pending_packet=None;}
                            }
                        }
                        let Some(packet)=pending_packet.take() else { break };
                        match driver.send_deferred(&packet.bytes[..packet.length],sex_pdx::get_ticks()){
                            Ok((sequence,index,length,hash))=>{progressed=true;tx_batch+=1;
                                let sampled=sequence<=64||sequence.is_power_of_two();
                                if sampled{sex_pdx::serial_record!("[sexnet.ether.tx.submit] sequence={} index={} length={} hash={:#x}",sequence,index,length,hash);}
                                if let Some(ticket)=network_config.as_ref().and_then(|c|packet.dns_ticket(c)){
                                    if sampled||ticket>last_dns_egress{sex_pdx::serial_record!("[net.dns.egress.submit] ticket={} sequence={} length={} hash={:#x} scope=dma_admission_not_response",ticket,sequence,length,hash);}
                                    last_dns_egress=last_dns_egress.max(ticket);
                                }
                                if let Some(ticket)=network_config.as_ref().and_then(|c|packet.client_ticket(c)){
                                    if sampled||ticket>last_job_egress{sex_pdx::serial_record!("[net.job.egress.submit] ticket={} sequence={} length={} hash={:#x} scope=dma_admission_not_delivery",ticket,sequence,length,hash);}
                                    last_job_egress=last_job_egress.max(ticket);
                                }
                            },
                            Err(error)=>{sex_pdx::serial_record!("[sexnet.ether.send.failed] error={:?} retry=0",error);break;}
                        }
                    }
                    driver.flush_tx();
                }
                polling=driver.active();
                if !polling{pending_packet=None;if let Some(engine)=transport.as_mut(){engine.stop(sex_net::Error::Stopped);}}
            }
            burst+=1;
            if !progressed||!polling||burst>=NET_BURST{burst_full=progressed&&polling&&burst>=NET_BURST;break;}
        }
        if let Some((owner,word))=outbound.pending_reply(){
            if network_owner(owner.pd)!=Some(owner){outbound.retire(owner,&mut ClientWire(transport.as_mut(),false));}
            else if pdx_reply(owner.pd,word)==0{outbound.reply_accepted();}
            else{outbound.reply_deferred();}
        }
        if let Some((owner,word))=dns.pending_reply(){
            if network_owner(owner.pd)!=Some(owner){dns.retire(owner,&mut DnsWire(transport.as_mut()));}
            else if pdx_reply(owner.pd,word)==0{dns.reply_accepted();}else{dns.reply_deferred();}
        }
        poll_source_receipts(&mut seed,&mut clock,&mut trust);
        poll_source_denials(source_denials);
        for slot in web_replies.iter_mut(){if let Some((pd,word))=*slot{if restricted::denied(pd)||pdx_reply(pd,word)==0{*slot=None;}}}
        let reply_pending=web_replies.iter().any(Option::is_some)||outbound.pending_reply().is_some()||dns.pending_reply().is_some()||seed.pending_reply().is_some()||clock.pending_reply().is_some()||trust.pending_reply().is_some()||source_denials.pending_reply().is_some();
        let pending=restriction.pending()||preparing||polling||reply_pending||seed.busy();
        let req = if pending {
            // One message per device turn; no startup polling loop can starve
            // cleanup or ordinary service calls. try_listen yields when empty.
            match sex_pdx::pdx_try_listen_raw(0) {
                Some(req) => { sex_pdx::sys_yield(); req },
                None => {
                    // A full burst with frames still waiting: straight back to the
                    // ring (try-listen already yielded once), no 2-tick stall.
                    if burst_full{continue;}
                    // Interrupt armed and nothing else to do: sleep until a frame,
                    // an IPC message or the transport's next timer granule.
                    if net_irq.armed&&!wifi_transport&&!restriction.pending()&&!preparing&&!reply_pending&&!seed.busy(){
                        sex_pdx::sys_wait_self_ticks(irq_wait::QUIET_TICKS).expect("BOOT_SELF_WAIT_AUTHORITY");
                        let bits=sex_pdx::device::irq_take();net_irq.slept(bits);
                        if net_irq.took(bits){if let Some(d)=ethernet.as_mut().filter(|l|l.has_irq()){d.acknowledge_interrupts();}}
                        continue;
                    }
                    // Existing try-listen yields once; then bounded own-task
                    // wait retains IPC publication and guarantees a later poll.
                    let before=sex_pdx::get_ticks();
                    sex_pdx::sys_wait_self_ticks(2).expect("BOOT_SELF_WAIT_AUTHORITY");
                    let after=sex_pdx::get_ticks();timed_waits=timed_waits.saturating_add(1);
                    if timed_waits<=32||timed_waits.is_power_of_two(){sex_pdx::serial_record!("[sexnet.receive.wait] before={} after={} ticks=2 count={} kind=timer_assisted_poll irq=0 device={} reply_pending={}",before,after,timed_waits,(preparing||polling)as u8,reply_pending as u8);}
                    continue;
                },
            }
        } else if device.is_none()&&usb_config.is_some() {
            // Waiting for a USB adapter to be plugged in (or to forget one pulled out):
            // look again every 100 ticks.
            match sex_pdx::pdx_try_listen_raw(0) {
                Some(req) => req,
                None => { let _ = sex_pdx::sys_wait_self_ticks(100); continue; }
            }
        } else { unsafe { pdx_listen_raw(0) } };
        if req.type_id==sex_pdx::power::OP_DEVICE_SLEEP&&req.caller_pd==0{sex_pdx::serial_record!("[sexnet.sleep] asleep={}",req.arg0);continue;}
        if restriction.message(sex_pdx::restricted_helper_provider::Message{caller:sex_pdx::restricted_helper::Subject{pd:req.caller_pd,task:req.caller_task},opcode:req.type_id,words:[req.arg0,req.arg1,req.arg2]},&restricted::JOURNAL,&mut restricted::Kernel){restricted::publish(&restriction);continue;}
        if restricted::denied(req.caller_pd){
            if req.type_id==sex_pdx::web::OP{let _=pdx_reply(req.caller_pd,sex_pdx::web::reply((req.arg0&0xff_ffff) as u32,sex_pdx::web::DENIED,0));}
            continue;
        }
        if let Some((n,acked))=app_custody.reborn(&mut sex_pdx::app_lifecycle::KernelAuthority,req.type_id,req.caller_pd as u64,[req.arg0,req.arg1,req.arg2]){
            sex_pdx::serial_record!("[net.app.reborn.ack] target={} task={} ok={}",n.target_pd,n.task_id,acked as u8);continue;
        }
        if req.type_id==sex_pdx::app_lifecycle::OP_APP_EXIT {
            if let Some((n,acked))=app_custody.receive(&mut sex_pdx::app_lifecycle::KernelAuthority,
                req.type_id,req.caller_pd as u64,[req.arg0,req.arg1,req.arg2],|notice| {
                    outbound.retire(jobs::Identity{pd:notice.target_pd,task:notice.task_id},&mut ClientWire(transport.as_mut(),false));
                    web.retire(jobs::Identity{pd:notice.target_pd,task:notice.task_id},transport.as_mut());
                    for slot in web_replies.iter_mut(){if slot.is_some_and(|(pd,_)|pd==notice.target_pd){*slot=None;}}
                    dns.retire(jobs::Identity{pd:notice.target_pd,task:notice.task_id},&mut DnsWire(transport.as_mut()));
                    seed.retire(sex_pdx::entropy_seed::Identity{pd:notice.target_pd,task:notice.task_id});
                    clock.retire(sex_pdx::clock_source::Identity{pd:notice.target_pd,task:notice.task_id});
                    trust.retire(sex_pdx::trust_source::Identity{pd:notice.target_pd,task:notice.task_id});
                    source_denials.retire(source_denial::Identity{pd:notice.target_pd,task:notice.task_id});
                    sex_pdx::serial_record!("[trust.policy.retired] target={} task={} before_cleanup_ack=1",notice.target_pd,notice.task_id);
                    sex_pdx::serial_record!("[certificate.time.retired] target={} task={} before_cleanup_ack=1 high_water_retained=1",notice.target_pd,notice.task_id);
                    sex_pdx::serial_record!("[entropy.seed.retired] target={} task={} before_cleanup_ack=1 private_payload=erased",notice.target_pd,notice.task_id);
                    if pending_packet.as_ref().is_some_and(|f|!packet_owned_live(f,&outbound,&dns,network_config.as_ref())){pending_packet=None;}
                    sex_pdx::serial_record!("[net.dns.records.retired] target={} task={} remaining={} before_cleanup_ack=1",notice.target_pd,notice.task_id,dns.owned_records(jobs::Identity{pd:notice.target_pd,task:notice.task_id}));
                }) {
                // Private job custody and collected owner egress are gone before ACK.
                // Already-submitted DMA and shared protocol caches stay service-owned.
                sex_pdx::serial_record!("[net.app.cleanup.ack] target={} task={} client_leases=0 shared_cache=retained ok={}",n.target_pd,n.task_id,acked as u8);
            }
            continue;
        }
        if req.type_id==sex_pdx::program_store::OP_BIND&&req.caller_pd==3&&req.caller_task==3&&!restricted::denied(req.arg0 as u32){web.bind(req.arg0 as u32,req.arg1 as u32);continue}
        if app_custody.is_retired(req.caller_pd) {continue}
        if req.type_id==sex_pdx::wifi_status::OP{
            // The desktop's view of Wi-Fi (Spindle's `wifi`): one word, answered at once.
            pdx_reply(req.caller_pd,wifi::request(wifi.as_mut(),req.caller_pd as u32,req.arg0,req.arg1,req.arg2,sex_pdx::get_ticks()));
            continue;
        }
        if req.type_id==sex_pdx::network_time::OP{
            // Shell turns network time on or off, or asks again; anyone may ask how it went.
            use sex_pdx::network_time as nt;
            let reply=match req.arg0{
                nt::SET_ENABLED if req.caller_pd==3=>{web.time.set_enabled(req.arg1!=0);nt::OK},
                nt::SYNC_NOW if req.caller_pd==3=>{web.time.sync_now();nt::OK},
                nt::STATUS=>web.time.status(sex_pdx::get_ticks()),
                _=>nt::DENIED,
            };
            pdx_reply(req.caller_pd,reply);
            continue;
        }
        if req.type_id==sex_pdx::web::OP{
            let word=match network_request_owner(req.caller_pd,req.caller_task){
                Some(owner)=>web.handle(owner,req.arg0,req.arg1,transport.as_mut()),
                None=>sex_pdx::web::reply((req.arg0&0xFF_FFFF)as u32,sex_pdx::web::DENIED,0),
            };
            if pdx_reply(req.caller_pd,word)!=0{
                let idx=web_replies.iter().position(|s|s.is_some_and(|(pd,_)|pd==req.caller_pd))
                    .or_else(||web_replies.iter().position(|s|s.is_none()));
                if let Some(i)=idx{web_replies[i]=Some((req.caller_pd,word));}
            }
            continue;
        }

        if req.type_id==sex_pdx::trust_policy::OP{
            let request=sex_pdx::trust_policy::Request::decode([req.arg0,req.arg1,req.arg2]);
            if let (Some(owner),Ok(request))=(network_request_owner(req.caller_pd,req.caller_task),request){
                if retain_source_denial(source_denials,source_denial::Kind::Trust,owner,request.seq){continue;}
                let binding=source_binding::lookup(&source_bindings,owner.pd,owner.task).copied();
                let identity=sex_pdx::trust_source::Identity{pd:owner.pd,task:owner.task};
                let mut observed=None;
                if !trust.handle(identity,request,||{
                    let result=binding.map_or(Err(sex_pdx::trust_source::DENIED),|b|sex_pdx::trust_info(b.trust_slot()));
                    observed=result.ok();result
                }){
                    sex_pdx::serial_record!("[trust.policy.backpressure] owner={} task={} seq={} effects=0",owner.pd,owner.task,request.seq);
                }
                if let Some(info)=observed.filter(|info|info.valid()&&info.consumer==identity){
                    sex_pdx::serial_record!("[trust.policy.snapshot] owner={} task={} seq={} profile={} root_bytes={} origin=held_boot_grant",owner.pd,owner.task,request.seq,info.profile,info.root_bytes);
                }
            }else{
                let seq=(req.arg0&sex_pdx::trust_policy::MAX_SEQ as u64)as u32;
                if seq!=0{pdx_reply(req.caller_pd,sex_pdx::trust_policy::error(seq,sex_pdx::trust_policy::INVALID));}
            }
            continue;
        }

        if req.type_id==sex_pdx::certificate_time::OP{
            let request=sex_pdx::certificate_time::Request::decode([req.arg0,req.arg1,req.arg2]);
            if let (Some(owner),Ok(request))=(network_request_owner(req.caller_pd,req.caller_task),request){
                if retain_source_denial(source_denials,source_denial::Kind::CertificateTime,owner,request.seq){continue;}
                let binding=source_binding::lookup(&source_bindings,owner.pd,owner.task).copied();
                let identity=sex_pdx::clock_source::Identity{pd:owner.pd,task:owner.task};
                let before=clock.snapshot();let mut sampled=false;
                if !clock.handle(identity,request,binding.map(|b|b.clock_info()),||{sampled=true;binding.map_or(Err(sex_pdx::clock_source::DENIED),|b|sex_pdx::clock_snapshot(b.clock_slot()))}){
                    sex_pdx::serial_record!("[certificate.time.backpressure] owner={} task={} seq={} effects=0",owner.pd,owner.task,request.seq);
                }
                if sampled{
                    if let Some((target,word))=clock.pending_reply(){
                        if target==identity{if let Ok(seconds)=sex_pdx::certificate_time::decode_reply(word,request.seq){
                            sex_pdx::serial_record!("[certificate.time.snapshot] owner={} task={} seq={} seconds={} source=q35_cmos_utc precision=1 receipt=retained",owner.pd,owner.task,request.seq,seconds);
                        }}
                    }
                }
                if !before.rollback&&clock.snapshot().rollback{sex_pdx::serial_record!("[certificate.time.rollback] owner={} task={} seq={} blocked_until_boot=1 last_good_fallback=0",owner.pd,owner.task,request.seq);}
            }else{
                let seq=(req.arg0&sex_pdx::certificate_time::MAX_SEQ as u64)as u32;
                if seq!=0{pdx_reply(req.caller_pd,sex_pdx::certificate_time::error(seq,sex_pdx::certificate_time::INVALID));}
            }
            continue;
        }

        if req.type_id==sex_pdx::entropy_seed::OP{
            let request=sex_pdx::entropy_seed::Request::decode([req.arg0,req.arg1,req.arg2]);
            if let (Some(owner),Ok(request))=(network_request_owner(req.caller_pd,req.caller_task),request){
                if retain_source_denial(source_denials,source_denial::Kind::Entropy,owner,request.seq){continue;}
                let binding=source_binding::lookup(&source_bindings,owner.pd,owner.task).copied();
                let before=seed.snapshot();
                let identity=sex_pdx::entropy_seed::Identity{pd:owner.pd,task:owner.task};
                if !seed.handle(identity,request,sex_pdx::get_ticks(),binding.map(|b|b.entropy_info())){sex_pdx::serial_record!("[entropy.seed.backpressure] owner={} task={} seq={} effects=0",owner.pd,owner.task,request.seq);}
                let after=seed.snapshot();
                if after.owner==Some(identity)&&before.ticket!=after.ticket{sex_pdx::serial_record!("[entropy.seed.admitted] owner={} task={} ticket={} bytes=32 source=held_boot_grant",owner.pd,owner.task,after.ticket);}
                let released=seed.pending_reply().is_some_and(|(target,word)|target==identity&&sex_pdx::entropy_seed::decode_reply(word,request.seq)==Ok(0));
                if request.kind==sex_pdx::entropy_seed::RELEASE&&before.owner==Some(identity)&&before.ticket==request.ticket&&after.owner.is_none()&&released{sex_pdx::serial_record!("[entropy.seed.released] owner={} task={} ticket={} service_payload=erased receipt=retained",owner.pd,owner.task,request.ticket);}
            }else{
                let seq=(req.arg0&sex_pdx::entropy_seed::MAX_SEQ as u64)as u32;
                if seq!=0{pdx_reply(req.caller_pd,sex_pdx::entropy_seed::error(seq,sex_pdx::entropy_seed::INVALID));}
            }
            continue;
        }

        if req.type_id==sex_pdx::network_job::OP{
            let request=sex_pdx::network_job::Request::decode([req.arg0,req.arg1,req.arg2]);
            if let (Some(owner),Ok(request))=(network_request_owner(req.caller_pd,req.caller_task),request){
                let now=sex_pdx::get_ticks();
                // DNS is data under the held route. It cannot expand this fixed
                // controlled endpoint policy or mint any communication authority.
                let tls_admitted=request.kind!=sex_pdx::network_job::BEGIN_DUPLEX_RESOLVED||
                    sex_pdx::trust_info(sex_pdx::trust_source::SLOT).is_ok_and(|info|info.valid()&&info.consumer==sex_pdx::trust_source::Identity{pd:owner.pd,task:owner.task})
                    &&network_config.is_some_and(|config|config.tls_endpoint().is_some());
                let admission=dns.resolved(owner,request.a as u32,now)
                    .filter(|_|tls_admitted)
                    .filter(|record|network_config.is_some_and(|config|record.address==config.http))
                    .map(|r|jobs::Resolution{owner:r.owner,generation:r.generation,address:r.address,observed_tick:r.observed_tick,expires_tick:r.expires_tick})
                    .ok_or(sex_pdx::network_job::DENIED);
                let before=outbound.snapshot().ticket;
                let before_state=outbound.snapshot().state;
                let before_stream=outbound.stream_snapshot();
                let duplex=outbound.is_duplex();
                if !outbound.handle_resolved(owner,request,now,dns.owner().is_some(),admission,&mut ClientWire(transport.as_mut(),duplex)){
                    // Valid clients serialize one request per receipt. A second
                    // same-owner request cannot overwrite its reserved receipt.
                    sex_pdx::serial_record!("[net.job.request.backpressure] owner={} seq={} effects=0 pending_receipt=retained",owner.pd,request.seq);
                }
                if before!=outbound.snapshot().ticket {
                    if let Some(r)=outbound.resolution(){sex_pdx::serial_record!("[net.job.resolved.admitted] owner={} task={} ticket={} dns_generation={} observed={} expires={} now={} fixed=1 at_begin=1",owner.pd,owner.task,outbound.snapshot().ticket,r.generation,r.observed_tick,r.expires_tick,now);}
                }
                if request.kind==sex_pdx::network_job::BEGIN_DUPLEX_RESOLVED && before!=outbound.snapshot().ticket && outbound.is_duplex(){
                    sex_pdx::serial_record!("[net.job.duplex.admitted] owner={} task={} ticket={} kind=10 ring=1024 tx_ring=4096 max_wire=32768 peer_port=46080 trust_profile=1 authority=held_boot_route",owner.pd,owner.task,outbound.snapshot().ticket);
                }
                if request.kind==sex_pdx::network_job::BEGIN_STREAM_RESOLVED && before!=outbound.snapshot().ticket && outbound.stream_snapshot().is_some() {
                    sex_pdx::serial_record!("[net.job.stream.admitted] owner={} task={} ticket={} kind=9 ring={} max_wire={} total_ticks={} idle_ticks={} authority=held_route",owner.pd,owner.task,outbound.snapshot().ticket,sex_pdx::network_job::STREAM_RING_BYTES,sex_pdx::network_job::MAX_STREAM_BYTES,sex_pdx::network_job::STREAM_TOTAL_TICKS,sex_pdx::network_job::STREAM_IDLE_TICKS);
                }
                if let (Some(old),Some(new))=(before_stream,outbound.stream_snapshot()) {
                    if new.consumed>old.consumed && (old.consumed==0 || old.consumed/1024!=new.consumed/1024) {
                        sex_pdx::serial_record!("[net.job.stream.drain] owner={} task={} ticket={} produced={} consumed={} buffered={} ring={} state_before={:?} receipt=retained not_delivery=1",owner.pd,owner.task,outbound.snapshot().ticket,new.produced,new.consumed,new.buffered,sex_pdx::network_job::STREAM_RING_BYTES,before_state);
                    }
                }
            }else{
                // Invalid traffic cannot reserve/mutate a job. This rejection
                // carries no effect receipt; a full reply queue remains bounded.
                pdx_reply(req.caller_pd,sex_pdx::network_job::error((req.arg0&0xFFFFFF)as u32,sex_pdx::network_job::DENIED));
            }
            continue;
        }
        if req.type_id==sex_pdx::network_dns::OP{
            let request=sex_pdx::network_dns::Request::decode([req.arg0,req.arg1,req.arg2]);
            if let (Some(owner),Ok(request))=(network_request_owner(req.caller_pd,req.caller_task),request){
                if !dns.handle(owner,request,sex_pdx::get_ticks(),outbound.owner().is_some(),&mut DnsWire(transport.as_mut())){sex_pdx::serial_record!("[net.dns.request.backpressure] owner={} seq={} effects=0 pending_receipt=retained",owner.pd,request.seq);}
            }else{pdx_reply(req.caller_pd,sex_pdx::network_dns::error((req.arg0&0xFFFFFF)as u32,sex_pdx::network_dns::DENIED));}
            continue;
        }
        let result = handle_call(req.type_id, req.arg0, req.arg1);
        pdx_reply(req.caller_pd, result);
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    sex_pdx::serial_record!("[sexnet.fatal] {}",info);
    // Ending lets the kernel start a fresh run in its place.
    sex_pdx::task_finish(1);
}
