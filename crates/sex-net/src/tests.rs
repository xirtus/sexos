//! Actual smoltcp-backed production engine, independent raw packet peer.
extern crate std;
use super::*;
use std::{boxed::Box,vec,vec::Vec};
const BASELINE:sex_net_config::Config=sex_net_config::Config::CONTROLLED;
const OUR:[u8;6]=[0x52,0x54,0,0x12,0x34,0x56];const PEER:[u8;6]=[2,0,0,0,0,1];const PEER_IP:[u8;4]=[10,0,2,2];
fn sum(bytes:&[u8])->u16{let mut s=0u32;for c in bytes.chunks(2){s+=u16::from_be_bytes([c[0],*c.get(1).unwrap_or(&0)])as u32;}while s>>16!=0{s=(s&0xffff)+(s>>16);}!(s as u16)}
fn engine()->Engine<'static>{engine_with(BASELINE)}
fn engine_with(config:sex_net_config::Config)->Engine<'static>{Engine::new(config,OUR,0,0x7365786f735f3736,Box::leak(Box::new([0;FLOW_BYTES])),Box::leak(Box::new([0;FLOW_BYTES])),Box::leak(Box::new([0;FLOW_BYTES])),Box::leak(Box::new([0;FLOW_BYTES])),Box::leak(Box::new([DnsMetadata::EMPTY])),Box::leak(Box::new([0;DNS_BYTES])),Box::leak(Box::new([DnsMetadata::EMPTY])),Box::leak(Box::new([0;DNS_BYTES]))).unwrap()}
fn arp()->Vec<u8>{arp_for(PEER_IP,LOCAL)}
fn arp_for(peer:[u8;4],local:[u8;4])->Vec<u8>{let mut v=vec![0u8;60];v[..6].fill(255);v[6..12].copy_from_slice(&PEER);v[12..22].copy_from_slice(&[8,6,0,1,8,0,6,4,0,1]);v[22..28].copy_from_slice(&PEER);v[28..32].copy_from_slice(&peer);v[38..42].copy_from_slice(&local);v}
fn tcp(seq:u32,ack:u32,flags:u8,body:&[u8])->Vec<u8>{
 tcp_for(PEER_IP,LOCAL,62000,PORT,seq,ack,flags,body)
}

// Raw remote endpoints share only a local gateway. Different link identities
// ensure an ingress peer cannot accidentally stand in for next-hop discovery.
const ROUTED:sex_net_config::Config=sex_net_config::Config{dns:[198,51,100,53],http:[203,0,113,9],..BASELINE};
const GATEWAY_MAC:[u8;6]=[2,0,0,0,0,2];
fn gateway_reply(c:sex_net_config::Config,mac:[u8;6])->Vec<u8>{
 let mut p=arp_for(c.gateway,c.local);p[..6].copy_from_slice(&OUR);p[6..12].copy_from_slice(&mac);
 p[20..22].copy_from_slice(&[0,2]);p[22..28].copy_from_slice(&mac);p[32..38].copy_from_slice(&OUR);p
}
fn gateway_query(frame:&Frame,c:sex_net_config::Config){
 let p=&frame.bytes[..frame.length];assert_eq!(&p[..6],&[255;6]);assert_eq!(&p[12..14],&[8,6]);
 assert_eq!(&p[20..22],&[0,1]);assert_eq!(&p[28..32],&c.local);assert_eq!(&p[38..42],&c.gateway);
}
fn via_gateway(frame:&Frame,peer:[u8;4],mac:[u8;6]){
 assert_eq!(&frame.bytes[..6],&mac);assert_eq!(&frame.bytes[6..12],&OUR);
 assert_eq!(&frame.bytes[12..14],&[8,0]);assert_eq!(&frame.bytes[26..30],&ROUTED.local);assert_eq!(&frame.bytes[30..34],&peer);
}
#[test]fn exactly_one_immutable_default_route_uses_checked_onlink_gateway(){
 let mut e=engine_with(ROUTED);let r=e.iface.routes().get_default_ipv4_route().unwrap();
 assert_eq!(r.via_router,IpAddress::v4(10,0,2,2));assert!(r.expires_at.is_none());
 e.iface.routes_mut().update(|routes|assert_eq!(routes.len(),1));
 assert_eq!(NEIGHBOR_CAPACITY,8);assert_eq!(ROUTE_CAPACITY,2);
}
#[test]fn offlink_tcp_discovers_gateway_and_retains_exact_peer_tuple_and_ticket(){
 let c=ROUTED;let mut e=engine_with(c);let mut now=0;e.begin_client(7).unwrap();
 gateway_query(&tick(&mut e,&mut now).unwrap(),c);
 // Off-link ARP and the peer's different ingress MAC cannot supply a gateway.
 e.submit_frame(&arp_for(c.http,c.local)).unwrap();assert!(tick(&mut e,&mut now).is_none());
 e.submit_frame(&gateway_reply(c,GATEWAY_MAC)).unwrap();let syn=tick(&mut e,&mut now).unwrap();
 via_gateway(&syn,c.http,GATEWAY_MAC);assert_eq!(syn.client_ticket(&c),Some(7));let s=parse(&syn).unwrap();assert_eq!(s.flags&2,2);
 let server=s.seq.wrapping_add(1);e.submit_frame(&tcp_for(c.http,c.local,c.http_port,c.source_base+7,900,server,0x12,&[])).unwrap();
 let ack=tick(&mut e,&mut now).unwrap();via_gateway(&ack,c.http,GATEWAY_MAC);assert_eq!(e.client_state(),State::Established);
 assert_eq!(e.client_send(b"configured remote"),Ok(17));let packet=tick(&mut e,&mut now).unwrap();via_gateway(&packet,c.http,GATEWAY_MAC);assert_eq!(parse(&packet).unwrap().body,b"configured remote");
 e.submit_frame(&tcp_for(c.http,c.local,c.http_port,c.source_base+7,901,server+17,0x18,b"real answer")).unwrap();tick(&mut e,&mut now);
 let mut out=[0;32];assert_eq!(e.client_receive(&mut out),Ok(11));assert_eq!(&out[..11],b"real answer");
}
#[test]fn offlink_dns_uses_gateway_without_weakening_source_response_binding(){
 let c=ROUTED;let mut e=engine_with(c);let mut now=0;e.begin_dns(9).unwrap();gateway_query(&tick(&mut e,&mut now).unwrap(),c);
 e.submit_frame(&gateway_reply(c,GATEWAY_MAC)).unwrap();let query=tick(&mut e,&mut now).unwrap();via_gateway(&query,c.dns,GATEWAY_MAC);
 assert_eq!(query.dns_ticket(&c),Some(9));let(a,b,p)=parse_udp(&query).unwrap();assert_eq!((a,b),(48009,c.dns_port));assert_eq!(&p[12..],sex_net_config::DNS_QUESTION);
 let mut out=[0xA5;DNS_BYTES];e.submit_frame(&udp(c.http,c.local,c.dns_port,48009,b"foreign")).unwrap();tick(&mut e,&mut now);assert_eq!(e.dns_receive(&mut out),Ok(None));assert_eq!(out,[0xA5;DNS_BYTES]);
 e.submit_frame(&udp(c.dns,c.local,c.dns_port,48009,b"answer")).unwrap();tick(&mut e,&mut now);assert_eq!(e.dns_receive(&mut out),Ok(Some(6)));assert_eq!(&out[..6],b"answer");
}
#[test]fn missing_gateway_has_rate_limited_discovery_and_no_broadcast_ip_fallback(){
 let c=ROUTED;let mut e=engine_with(c);let mut now=0;e.begin_dns(1).unwrap();gateway_query(&tick(&mut e,&mut now).unwrap(),c);
 let mut queries=1;for _ in 0..3500{if let Some(frame)=tick(&mut e,&mut now){gateway_query(&frame,c);queries+=1;}}
 assert!((2..=4).contains(&queries));assert_eq!(e.dns_receive(&mut[0;DNS_BYTES]),Ok(None));
 e.dns_abort();for _ in 0..2500{assert!(tick(&mut e,&mut now).is_none());}
}
#[test]fn cancel_before_gateway_answer_keeps_old_reset_tagged_and_new_jobs_distinct(){
 let c=ROUTED;
 for dns in [false,true]{let mut e=engine_with(c);let mut now=0;
  if dns{e.begin_dns(1).unwrap();}else{e.begin_client(1).unwrap();}gateway_query(&tick(&mut e,&mut now).unwrap(),c);
  if dns{e.dns_abort();}else{e.client_abort();}
  e.submit_frame(&gateway_reply(c,GATEWAY_MAC)).unwrap();
  for _ in 0..8{if let Some(frame)=tick(&mut e,&mut now){
   // TCP abort may produce a private RST. It MUST retain the old ticket so
   // the parent's live-job fence discards it before DMA admission. DNS close
   // cannot replay a query; neither protocol may resurrect payload or SYN.
   assert!(!dns);assert_eq!(frame.client_ticket(&c),Some(1));assert_eq!(frame.dns_ticket(&c),None);
   let reset=parse(&frame).unwrap();assert_eq!(reset.flags&4,4);assert_eq!(reset.flags&2,0);assert!(reset.body.is_empty());
  }}
  if dns{e.begin_dns(2).unwrap();}else{e.begin_client(2).unwrap();}
  let frame=tick(&mut e,&mut now).unwrap();via_gateway(&frame,if dns{c.dns}else{c.http},GATEWAY_MAC);
  assert_eq!(if dns{frame.dns_ticket(&c)}else{frame.client_ticket(&c)},Some(2));
 }
}
#[test]fn gateway_neighbor_expiry_requires_fresh_discovery_then_accepts_new_mac(){
 let c=ROUTED;let mut e=engine_with(c);let mut now=0;e.submit_frame(&gateway_reply(c,GATEWAY_MAC)).unwrap();assert!(tick(&mut e,&mut now).is_none());
 e.begin_dns(1).unwrap();let first=tick(&mut e,&mut now).unwrap();via_gateway(&first,c.dns,GATEWAY_MAC);e.dns_abort();
 // Time is captured input. No clock getter or wall-clock assumption is used.
 now=60_002;e.advance(now);assert!(!e.has_frame());e.begin_dns(2).unwrap();gateway_query(&tick(&mut e,&mut now).unwrap(),c);
 let new_mac=[2,0,0,0,0,3];e.submit_frame(&gateway_reply(c,new_mac)).unwrap();let fresh=tick(&mut e,&mut now).unwrap();via_gateway(&fresh,c.dns,new_mac);assert_eq!(fresh.dns_ticket(&c),Some(2));
}
#[test]fn finite_neighbor_pressure_evicts_gateway_then_rediscovers_without_peer_redirection(){
 let c=ROUTED;let mut e=engine_with(c);let mut now=0;e.submit_frame(&gateway_reply(c,GATEWAY_MAC)).unwrap();tick(&mut e,&mut now);
 for i in 32..48{e.submit_frame(&arp_for([10,0,2,i],c.local)).unwrap();let reply=tick(&mut e,&mut now).unwrap();assert_eq!(&reply.bytes[38..42],&[10,0,2,i]);}
 e.begin_dns(4).unwrap();gateway_query(&tick(&mut e,&mut now).unwrap(),c);
 e.submit_frame(&gateway_reply(c,GATEWAY_MAC)).unwrap();let query=tick(&mut e,&mut now).unwrap();via_gateway(&query,c.dns,GATEWAY_MAC);assert_eq!(query.dns_ticket(&c),Some(4));
}
#[test]fn stopped_transport_discards_neighbor_pending_data_and_late_gateway_reply(){
 let c=ROUTED;let mut e=engine_with(c);let mut now=0;e.begin_dns(1).unwrap();gateway_query(&tick(&mut e,&mut now).unwrap(),c);
 e.stop(Error::Stopped);assert_eq!(e.submit_frame(&gateway_reply(c,GATEWAY_MAC)),Err(Error::Stopped));
 for _ in 0..8{assert!(tick(&mut e,&mut now).is_none());}assert_eq!(e.begin_client(2),Err(Error::Stopped));assert_eq!(e.begin_dns(2),Err(Error::Stopped));
}
fn tcp_for(source:[u8;4],destination:[u8;4],source_port:u16,destination_port:u16,seq:u32,ack:u32,flags:u8,body:&[u8])->Vec<u8>{
 let mut v=vec![0;54+body.len()];v[..6].copy_from_slice(&OUR);v[6..12].copy_from_slice(&PEER);v[12..14].copy_from_slice(&[8,0]);
 let total=(40+body.len())as u16;v[14]=0x45;v[16..18].copy_from_slice(&total.to_be_bytes());v[20]=0x40;v[22]=64;v[23]=6;v[26..30].copy_from_slice(&source);v[30..34].copy_from_slice(&destination);let check=sum(&v[14..34]);v[24..26].copy_from_slice(&check.to_be_bytes());
 v[34..36].copy_from_slice(&source_port.to_be_bytes());v[36..38].copy_from_slice(&destination_port.to_be_bytes());v[38..42].copy_from_slice(&seq.to_be_bytes());v[42..46].copy_from_slice(&ack.to_be_bytes());v[46]=5<<4;v[47]=flags;v[48..50].copy_from_slice(&4096u16.to_be_bytes());v[54..].copy_from_slice(body);
 let mut pseudo=Vec::from(&v[26..34]);pseudo.extend_from_slice(&[0,6]);pseudo.extend_from_slice(&((20+body.len())as u16).to_be_bytes());pseudo.extend_from_slice(&v[34..]);let check=sum(&pseudo);v[50..52].copy_from_slice(&check.to_be_bytes());v
}
struct Segment{seq:u32,ack:u32,flags:u8,body:Vec<u8>}
fn parse(frame:&Frame)->Option<Segment>{let v=&frame.bytes[..frame.length];if v.get(12..14)!=Some(&[8,0]){return None;}let ih=(v[14]&15)as usize*4;let total=u16::from_be_bytes([v[16],v[17]])as usize;assert_eq!(sum(&v[14..14+ih]),0);assert!(total+14<=v.len());if v[23]!=6{return None;}let start=14+ih;let mut pseudo=Vec::from(&v[26..34]);pseudo.extend_from_slice(&[0,6]);pseudo.extend_from_slice(&((total-ih)as u16).to_be_bytes());pseudo.extend_from_slice(&v[start..14+total]);assert_eq!(sum(&pseudo),0);let th=(v[start+12]>>4)as usize*4;Some(Segment{seq:u32::from_be_bytes(v[start+4..start+8].try_into().unwrap()),ack:u32::from_be_bytes(v[start+8..start+12].try_into().unwrap()),flags:v[start+13],body:v[start+th..14+total].to_vec()})}
fn tick(e:&mut Engine<'_>,now:&mut u64)->Option<Frame>{*now+=1;let old=e.statistics();e.advance(*now);let new=e.statistics();assert!(new.received-old.received<=TURN_BYTES as u64);assert!(new.queued-old.queued<=TURN_BYTES as u64);e.take_frame()}
fn established()->(Engine<'static>,u64,u32,u32){let mut e=engine();let mut now=0;e.submit_frame(&arp()).unwrap();let reply=tick(&mut e,&mut now).unwrap();assert_eq!(&reply.bytes[20..22],&[0,2]);
 let seq=0xfffffff0;e.submit_frame(&tcp(seq,0,2,&[])).unwrap();let synack=parse(&tick(&mut e,&mut now).unwrap()).unwrap();assert_eq!(synack.flags&0x12,0x12);assert_eq!(synack.ack,seq+1);let client=seq+1;let server=synack.seq.wrapping_add(1);
 e.submit_frame(&tcp(client,server,0x10,&[])).unwrap();tick(&mut e,&mut now);assert_eq!(e.state(),State::Established);assert_eq!(e.statistics().flow,1);(e,now,client,server)}
fn deliver(e:&mut Engine<'_>,now:&mut u64,client:u32,server:&mut u32,expected:usize)->Vec<u8>{let mut out=Vec::new();for _ in 0..1000{if let Some(f)=tick(e,now){if let Some(s)=parse(&f){if !s.body.is_empty(){assert_eq!(s.seq,*server);*server=server.wrapping_add(s.body.len()as u32);out.extend_from_slice(&s.body);e.submit_frame(&tcp(client,*server,0x10,&[])).unwrap();}}}if out.len()==expected&&e.can_receive(){break;}}assert_eq!(out.len(),expected);out}
#[test]fn actual_tcp_handshake_and_more_than_buffer_capacity_echo_wrap_with_bounded_turns(){let(mut e,mut now,mut client,mut server)=established();let payload:Vec<u8>=(0..12289).map(|n|(n*17)as u8).collect();let mut echoed=Vec::new();for bytes in payload.chunks(512){e.submit_frame(&tcp(client,server,0x18,bytes)).unwrap();client=client.wrapping_add(bytes.len()as u32);echoed.extend_from_slice(&deliver(&mut e,&mut now,client,&mut server,bytes.len()));}assert_eq!(echoed,payload);let s=e.statistics();assert_eq!(s.flow_received,12289);assert_eq!(s.flow_queued,12289);assert_eq!(s.flow_receive_hash,hash(BASIS,&payload));assert_eq!(s.flow_queue_hash,s.flow_receive_hash);}
#[test]fn invalid_checksum_or_ipv4_fragment_cannot_reach_application_custody(){let(mut e,mut now,client,server)=established();for which in 0..3{let mut p=tcp(client,server,0x18,b"not accepted");match which{0=>p[24]^=1,1=>p[50]^=1,_=>{p[20]=0x20;p[24]=0;p[25]=0;let c=sum(&p[14..34]);p[24..26].copy_from_slice(&c.to_be_bytes());}}e.submit_frame(&p).unwrap();for _ in 0..4{tick(&mut e,&mut now);}assert_eq!(e.statistics().received,0);assert_eq!(e.statistics().queued,0);}}
#[test]fn receive_and_transmit_backpressure_never_overwrite_a_pending_private_frame(){let mut e=engine();let p=arp();e.submit_frame(&p).unwrap();assert_eq!(e.submit_frame(&p),Err(Error::Busy));e.advance(1);assert!(e.has_frame());e.submit_frame(&p).unwrap();let packets=e.statistics().packets;for now in 2..10{e.advance(now);assert_eq!(e.statistics().packets,packets);}let first=e.take_frame().unwrap();e.advance(10);let second=e.take_frame().unwrap();assert_eq!(&first.bytes[..first.length],&second.bytes[..second.length]);}
#[test]fn clock_reversal_stops_protocol_without_emitting_or_accepting_more_packets(){let(mut e,mut now,client,server)=established();e.submit_frame(&tcp(client,server,0x18,b"private")).unwrap();tick(&mut e,&mut now);e.advance(now-1);assert_eq!(e.failure(),Some(Error::Clock));assert!(!e.has_frame());assert_eq!(e.submit_frame(&arp()),Err(Error::Stopped));let stats=e.statistics();for n in now..now+100{e.advance(n);}assert_eq!(e.statistics(),stats);}
#[test]fn lost_segment_is_retransmitted_with_same_sequence_without_duplicate_application_consumption(){let(mut e,mut now,client,server)=established();let body=b"real transport retransmission";e.submit_frame(&tcp(client,server,0x18,body)).unwrap();let mut first=None;for _ in 0..20{if let Some(f)=tick(&mut e,&mut now){if let Some(s)=parse(&f){if !s.body.is_empty(){first=Some(s);break;}}}}let first=first.unwrap();assert_eq!(first.seq,server);let stats=e.statistics();now+=1500;let duplicate=parse(&tick(&mut e,&mut now).unwrap()).unwrap();assert_eq!(duplicate.seq,first.seq);assert_eq!(duplicate.body,first.body);assert_eq!(e.statistics().received,stats.received);assert_eq!(e.statistics().queued,stats.queued);}
#[test]fn malformed_lengths_and_station_address_are_rejected_before_processing(){let mut e=engine();for n in [0,13,1515]{assert_eq!(e.submit_frame(&vec![0;n]),Err(Error::Length));}assert_eq!(e.statistics().packets,0);}

#[test]fn outgoing_client_frames_keep_unique_job_identity_through_abort_and_reconnect(){
 let mut e=engine();let mut now=0;e.submit_frame(&arp()).unwrap();tick(&mut e,&mut now);
 e.begin_client(1).unwrap();let first=tick(&mut e,&mut now).unwrap();let s=parse(&first).unwrap();assert_eq!(s.flags&2,2);assert_eq!(first.client_ticket(&BASELINE),Some(1));assert_eq!(u16::from_be_bytes(first.bytes[36..38].try_into().unwrap()),CLIENT_REMOTE_PORT);
 e.client_abort();e.begin_client(2).unwrap();let second=tick(&mut e,&mut now).unwrap();assert_eq!(second.client_ticket(&BASELINE),Some(2));assert_eq!(first.client_ticket(&BASELINE),Some(1));assert_ne!(&first.bytes[34..36],&second.bytes[34..36]);
 e.client_abort();assert_eq!(e.client_state(),State::Closed);assert!(!e.has_frame());assert_eq!(e.state(),State::Listen);
}
#[test]fn client_bounds_and_stop_cannot_create_another_wire_flow(){
 let mut e=engine();for ticket in[0,17536,u32::MAX]{assert_eq!(e.begin_client(ticket),Err(Error::Length));assert_eq!(e.client_state(),State::Closed);}
 assert_eq!(e.client_send(&[0;TURN_BYTES+1]),Err(Error::Length));assert_eq!(e.client_receive(&mut[0;TURN_BYTES+1]),Err(Error::Length));e.stop(Error::Stopped);assert_eq!(e.begin_client(1),Err(Error::Stopped));assert_eq!(e.client_send(b"x"),Err(Error::Stopped));assert!(!e.has_frame());
}

// This peer independently builds Ethernet/IPv4/UDP, including the pseudo-header
// checksum. It does not use the production codec or smoltcp packet emit helpers.
fn udp(source:[u8;4],destination:[u8;4],source_port:u16,destination_port:u16,body:&[u8])->Vec<u8>{
 let mut v=vec![0;42+body.len()];v[..6].copy_from_slice(&OUR);v[6..12].copy_from_slice(&PEER);v[12..14].copy_from_slice(&[8,0]);
 v[14]=0x45;v[16..18].copy_from_slice(&((28+body.len())as u16).to_be_bytes());v[20]=0x40;v[22]=64;v[23]=17;
 v[26..30].copy_from_slice(&source);v[30..34].copy_from_slice(&destination);let check=sum(&v[14..34]);v[24..26].copy_from_slice(&check.to_be_bytes());
 v[34..36].copy_from_slice(&source_port.to_be_bytes());v[36..38].copy_from_slice(&destination_port.to_be_bytes());
 v[38..40].copy_from_slice(&((8+body.len())as u16).to_be_bytes());v[42..].copy_from_slice(body);
 let mut pseudo=Vec::from(&v[26..34]);pseudo.extend_from_slice(&[0,17]);pseudo.extend_from_slice(&((8+body.len())as u16).to_be_bytes());pseudo.extend_from_slice(&v[34..]);
 let check=match sum(&pseudo){0=>0xFFFF,n=>n};v[40..42].copy_from_slice(&check.to_be_bytes());v
}
fn parse_udp(frame:&Frame)->Option<(u16,u16,Vec<u8>)>{
 let v=&frame.bytes[..frame.length];if v.get(12..14)!=Some(&[8,0])||v[23]!=17{return None;}
 let ih=(v[14]&15)as usize*4;let total=u16::from_be_bytes([v[16],v[17]])as usize;let offset=14+ih;
 assert_eq!(sum(&v[14..offset]),0);assert!(14+total<=v.len());assert!(total>=ih+8);
 assert_eq!(u16::from_be_bytes([v[offset+4],v[offset+5]])as usize,total-ih);
 let mut pseudo=Vec::from(&v[26..34]);pseudo.extend_from_slice(&[0,17]);pseudo.extend_from_slice(&((total-ih)as u16).to_be_bytes());pseudo.extend_from_slice(&v[offset..14+total]);assert_eq!(sum(&pseudo),0);
 Some((u16::from_be_bytes([v[offset],v[offset+1]]),u16::from_be_bytes([v[offset+2],v[offset+3]]),v[offset+8..14+total].to_vec()))
}
fn dns_ready()->(Engine<'static>,u64){let mut e=engine();let mut now=0;e.submit_frame(&arp()).unwrap();tick(&mut e,&mut now);(e,now)}
#[test]fn actual_dns_query_has_independent_checked_udp_headers_and_exact_wire_bytes(){
 let(mut e,mut now)=dns_ready();e.begin_dns(1).unwrap();let frame=tick(&mut e,&mut now).unwrap();
 assert_eq!(&frame.bytes[26..30],&LOCAL);assert_eq!(&frame.bytes[30..34],&PEER_IP);
 let(src,dst,body)=parse_udp(&frame).unwrap();assert_eq!((src,dst),(48001,DNS_REMOTE_PORT));
 assert_eq!(body,b"\x00\x01\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x05probe\x05sexos\x04test\x00\x00\x01\x00\x01");
 assert_eq!(frame.dns_ticket(&BASELINE),Some(1));assert_eq!(frame.client_ticket(&BASELINE),None);
}
#[test]fn dns_receives_one_full_datagram_and_never_replays_it(){
 let(mut e,mut now)=dns_ready();e.begin_dns(1).unwrap();tick(&mut e,&mut now);
 let body:Vec<u8>=(0..DNS_BYTES).map(|n|(n*7)as u8).collect();e.submit_frame(&udp(PEER_IP,LOCAL,DNS_REMOTE_PORT,48001,&body)).unwrap();tick(&mut e,&mut now);
 let mut out=[0;DNS_BYTES];assert_eq!(e.dns_receive(&mut out),Ok(Some(DNS_BYTES)));assert_eq!(&out[..],&body);
 out.fill(0xA5);assert_eq!(e.dns_receive(&mut out),Ok(None));assert_eq!(out,[0xA5;DNS_BYTES]);
}
#[test]fn wrong_dns_source_or_local_tuple_is_discarded_without_exposing_bytes(){
 let(mut e,mut now)=dns_ready();e.begin_dns(1).unwrap();tick(&mut e,&mut now);
 for(source,destination,source_port,destination_port)in[
  ([10,0,2,3],LOCAL,DNS_REMOTE_PORT,48001),(PEER_IP,LOCAL,DNS_REMOTE_PORT+1,48001),
  (PEER_IP,[10,0,2,16],DNS_REMOTE_PORT,48001),(PEER_IP,LOCAL,DNS_REMOTE_PORT,48002)]{
  e.submit_frame(&udp(source,destination,source_port,destination_port,b"foreign datagram")).unwrap();tick(&mut e,&mut now);
  let mut out=[0xA5;DNS_BYTES];assert_eq!(e.dns_receive(&mut out),Ok(None));assert_eq!(out,[0xA5;DNS_BYTES]);
 }
 e.submit_frame(&udp(PEER_IP,LOCAL,DNS_REMOTE_PORT,48001,b"accepted")).unwrap();tick(&mut e,&mut now);
 let mut out=[0;DNS_BYTES];assert_eq!(e.dns_receive(&mut out),Ok(Some(8)));assert_eq!(&out[..8],b"accepted");
}
#[test]fn dns_abort_rebind_has_fresh_id_and_port_and_old_frame_keeps_identity(){
 let(mut e,mut now)=dns_ready();e.begin_dns(1).unwrap();let first=tick(&mut e,&mut now).unwrap();
 e.dns_abort();e.begin_dns(2).unwrap();let second=tick(&mut e,&mut now).unwrap();
 let(a,_,first_body)=parse_udp(&first).unwrap();let(b,_,second_body)=parse_udp(&second).unwrap();
 assert_eq!((a,b),(48001,48002));assert_eq!(&first_body[..2],&[0,1]);assert_eq!(&second_body[..2],&[0,2]);
 assert_eq!(first.dns_ticket(&BASELINE),Some(1));assert_eq!(second.dns_ticket(&BASELINE),Some(2));
 e.submit_frame(&udp(PEER_IP,LOCAL,DNS_REMOTE_PORT,48001,b"old response")).unwrap();tick(&mut e,&mut now);
 let mut out=[0xA5;DNS_BYTES];assert_eq!(e.dns_receive(&mut out),Ok(None));assert_eq!(out,[0xA5;DNS_BYTES]);
 e.begin_dns(3).unwrap();e.advance(now+1);assert!(e.has_frame());e.dns_abort();assert!(!e.has_frame());
 assert!(!e.flows.get::<udp::Socket>(e.dns_handle).is_open());
}
#[test]fn invalid_dns_tickets_cannot_abort_or_mutate_valid_pending_query(){
 let(mut e,mut now)=dns_ready();e.begin_dns(1).unwrap();
 for ticket in[0,17536,u32::MAX]{assert_eq!(e.begin_dns(ticket),Err(Error::Length));}
 let frame=tick(&mut e,&mut now).unwrap();assert_eq!(frame.dns_ticket(&BASELINE),Some(1));assert_eq!(parse_udp(&frame).unwrap().2[..2],[0,1]);
 e.begin_dns(17535).unwrap();let frame=tick(&mut e,&mut now).unwrap();assert_eq!(parse_udp(&frame).unwrap().0,u16::MAX);
 assert_eq!(frame.dns_ticket(&BASELINE),Some(17535));
 e.stop(Error::Stopped);assert_eq!(e.begin_dns(1),Err(Error::Stopped));
 assert_eq!(e.dns_receive(&mut[0;DNS_BYTES]),Err(Error::Stopped));assert!(!e.has_frame());assert!(!e.flows.get::<udp::Socket>(e.dns_handle).is_open());
}
#[test]fn udp_query_is_not_automatically_replayed_on_timeout_or_later_ticks(){
 let(mut e,mut now)=dns_ready();e.begin_dns(1).unwrap();assert!(parse_udp(&tick(&mut e,&mut now).unwrap()).is_some());
 for _ in 0..20{now+=1000;if let Some(frame)=tick(&mut e,&mut now){assert!(parse_udp(&frame).is_none());}}
 assert_eq!(e.flows.get::<udp::Socket>(e.dns_handle).send_queue(),0);
}
#[test]fn udp_metadata_capacity_and_checksums_bound_response_custody(){
 let(mut e,mut now)=dns_ready();e.begin_dns(1).unwrap();tick(&mut e,&mut now);
 e.submit_frame(&udp(PEER_IP,LOCAL,DNS_REMOTE_PORT,48001,b"first")).unwrap();tick(&mut e,&mut now);
 e.submit_frame(&udp(PEER_IP,LOCAL,DNS_REMOTE_PORT,48001,b"second")).unwrap();tick(&mut e,&mut now);
 let mut out=[0;DNS_BYTES];assert_eq!(e.dns_receive(&mut out),Ok(Some(5)));assert_eq!(&out[..5],b"first");assert_eq!(e.dns_receive(&mut out),Ok(None));
 for which in 0..4{
  let mut packet=udp(PEER_IP,LOCAL,DNS_REMOTE_PORT,48001,if which==3{&[0;DNS_BYTES+1]}else{b"bad"});
  match which{0=>packet[24]^=1,1=>packet[40]^=1,2=>packet[38..40].copy_from_slice(&u16::MAX.to_be_bytes()),_=>{}}
  e.submit_frame(&packet).unwrap();tick(&mut e,&mut now);assert_eq!(e.dns_receive(&mut out),Ok(None));
 }
}
#[test]fn aborting_tcp_and_dns_preserves_other_protocols_collected_frame(){
 let(mut e,mut now)=dns_ready();e.begin_client(1).unwrap();now+=1;e.advance(now);assert!(e.has_frame());
 e.begin_dns(1).unwrap();e.dns_abort();let tcp=e.take_frame().unwrap();assert_eq!(tcp.client_ticket(&BASELINE),Some(1));assert_eq!(tcp.dns_ticket(&BASELINE),None);
 let(mut e,mut now)=dns_ready();e.begin_dns(2).unwrap();now+=1;e.advance(now);assert!(e.has_frame());e.client_abort();
 let dns=e.take_frame().unwrap();assert_eq!(dns.dns_ticket(&BASELINE),Some(2));assert_eq!(dns.client_ticket(&BASELINE),None);
}

const ALTERNATE:sex_net_config::Config=sex_net_config::Config{
 local:[192,168,44,17],prefix:24,gateway:[192,168,44,1],dns:[192,168,44,1],
 http:[192,168,44,2],listen_port:46086,http_port:46088,dns_port:46089,..BASELINE
};
fn configured_ready(config:sex_net_config::Config)->(Engine<'static>,u64){
 let mut e=engine_with(config);let mut now=0;
 for peer in [config.dns,config.http]{e.submit_frame(&arp_for(peer,config.local)).unwrap();let reply=tick(&mut e,&mut now).unwrap();
  assert_eq!(&reply.bytes[20..22],&[0,2]);assert_eq!(&reply.bytes[28..32],&config.local);assert_eq!(&reply.bytes[38..42],&peer);
 }
 assert_eq!(e.iface.routes().get_default_ipv4_route().unwrap().via_router,IpAddress::v4(config.gateway[0],config.gateway[1],config.gateway[2],config.gateway[3]));(e,now)
}
#[test]fn alternate_arp_listener_echo_and_rearm_use_configured_local_address_and_port(){
 let c=ALTERNATE;let(mut e,mut now)=configured_ready(c);let client=101;
 e.submit_frame(&tcp_for(c.http,c.local,62000,c.listen_port,client,0,2,&[])).unwrap();
 let frame=tick(&mut e,&mut now).unwrap();let synack=parse(&frame).unwrap();assert_eq!(synack.flags&0x12,0x12);
 assert_eq!(&frame.bytes[26..30],&c.local);assert_eq!(&frame.bytes[30..34],&c.http);
 assert_eq!(u16::from_be_bytes(frame.bytes[34..36].try_into().unwrap()),c.listen_port);
 assert_eq!(frame.client_ticket(&c),None);let server=synack.seq.wrapping_add(1);
 e.submit_frame(&tcp_for(c.http,c.local,62000,c.listen_port,client+1,server,0x10,&[])).unwrap();tick(&mut e,&mut now);assert_eq!(e.state(),State::Established);
 e.submit_frame(&tcp_for(c.http,c.local,62000,c.listen_port,client+1,server,0x18,b"alternate echo")).unwrap();
 let mut echo=Vec::new();for _ in 0..10{if let Some(frame)=tick(&mut e,&mut now){if let Some(segment)=parse(&frame){echo.extend_from_slice(&segment.body);}}if echo.len()==14{break;}}
 assert_eq!(echo,b"alternate echo");assert_eq!(e.statistics().flow_received,14);
 e.submit_frame(&tcp_for(c.http,c.local,62000,c.listen_port,client+15,server+14,0x14,&[])).unwrap();tick(&mut e,&mut now);assert_eq!(e.state(),State::Listen);
 e.submit_frame(&tcp_for(c.http,c.local,62001,c.listen_port,200,0,2,&[])).unwrap();
 let frame=tick(&mut e,&mut now).unwrap();assert_eq!(parse(&frame).unwrap().flags&0x12,0x12);assert_eq!(u16::from_be_bytes(frame.bytes[34..36].try_into().unwrap()),c.listen_port);
}
#[test]fn alternate_outbound_tcp_uses_configured_http_tuple_and_rejects_foreign_tuples(){
 let c=ALTERNATE;let(mut e,mut now)=configured_ready(c);e.begin_client(7).unwrap();let first=tick(&mut e,&mut now).unwrap();let syn=parse(&first).unwrap();
 assert_eq!(syn.flags&2,2);assert_eq!(&first.bytes[26..30],&c.local);assert_eq!(&first.bytes[30..34],&c.http);
 assert_eq!(u16::from_be_bytes(first.bytes[34..36].try_into().unwrap()),c.source_base+7);
 assert_eq!(u16::from_be_bytes(first.bytes[36..38].try_into().unwrap()),c.http_port);
 assert_eq!(first.client_ticket(&c),Some(7));assert_eq!(first.client_ticket(&BASELINE),None);assert_eq!(first.dns_ticket(&c),None);
 let server=syn.seq.wrapping_add(1);let peer=901;
 e.submit_frame(&tcp_for(c.http,c.local,c.http_port,c.source_base+7,peer,server,0x12,&[])).unwrap();tick(&mut e,&mut now);assert_eq!(e.client_state(),State::Established);
 for(source,destination,source_port,destination_port)in[
  (c.dns,c.local,c.http_port,c.source_base+7),(c.http,c.local,c.http_port+1,c.source_base+7),
  (c.http,[192,168,44,18],c.http_port,c.source_base+7),(c.http,c.local,c.http_port,c.source_base+8)]{
  e.submit_frame(&tcp_for(source,destination,source_port,destination_port,peer+1,server,0x18,b"foreign")).unwrap();tick(&mut e,&mut now);
  let mut out=[0xA5;16];assert_eq!(e.client_receive(&mut out),Ok(0));assert_eq!(out,[0xA5;16]);assert_eq!(e.client_state(),State::Established);
 }
 e.submit_frame(&tcp_for(c.http,c.local,c.http_port,c.source_base+7,peer+1,server,0x18,b"accepted")).unwrap();tick(&mut e,&mut now);
 let mut out=[0;16];assert_eq!(e.client_receive(&mut out),Ok(8));assert_eq!(&out[..8],b"accepted");
 e.client_abort();e.begin_client(8).unwrap();let second=tick(&mut e,&mut now).unwrap();assert_eq!(second.client_ticket(&c),Some(8));assert_eq!(first.client_ticket(&c),Some(7));
}
#[test]fn alternate_dns_query_and_response_binding_use_configured_addresses_and_ports(){
 let c=ALTERNATE;let(mut e,mut now)=configured_ready(c);e.begin_dns(9).unwrap();let first=tick(&mut e,&mut now).unwrap();
 assert_eq!(&first.bytes[26..30],&c.local);assert_eq!(&first.bytes[30..34],&c.dns);
 let(source,destination,query)=parse_udp(&first).unwrap();assert_eq!((source,destination),(c.source_base+9,c.dns_port));
 assert_eq!(&query[..12],b"\x00\x09\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00");assert_eq!(&query[12..],sex_net_config::DNS_QUESTION);
 assert_eq!(first.dns_ticket(&c),Some(9));assert_eq!(first.dns_ticket(&BASELINE),None);assert_eq!(first.client_ticket(&c),None);
 for(source,destination,source_port,destination_port)in[
  (c.http,c.local,c.dns_port,c.source_base+9),(c.dns,c.local,c.dns_port+1,c.source_base+9),
  (c.dns,[192,168,44,18],c.dns_port,c.source_base+9),(c.dns,c.local,c.dns_port,c.source_base+10)]{
  e.submit_frame(&udp(source,destination,source_port,destination_port,b"foreign")).unwrap();tick(&mut e,&mut now);
  let mut out=[0xA5;DNS_BYTES];assert_eq!(e.dns_receive(&mut out),Ok(None));assert_eq!(out,[0xA5;DNS_BYTES]);
 }
 e.submit_frame(&udp(c.dns,c.local,c.dns_port,c.source_base+9,b"accepted")).unwrap();tick(&mut e,&mut now);
 let mut out=[0;DNS_BYTES];assert_eq!(e.dns_receive(&mut out),Ok(Some(8)));assert_eq!(&out[..8],b"accepted");
 e.dns_abort();e.begin_dns(10).unwrap();let second=tick(&mut e,&mut now).unwrap();assert_eq!(second.dns_ticket(&c),Some(10));assert_eq!(first.dns_ticket(&c),Some(9));
}
#[test]fn configured_prefix_prefers_onlink_peers_across_slash24_over_default_route(){
 let c=sex_net_config::Config{prefix:23,dns:[192,168,45,1],http:[192,168,45,2],..ALTERNATE};
 let(mut e,mut now)=configured_ready(c);e.begin_client(1).unwrap();let frame=tick(&mut e,&mut now).unwrap();assert!(parse(&frame).is_some());assert_eq!(&frame.bytes[30..34],&c.http);
 let(mut e,mut now)=configured_ready(c);e.begin_dns(1).unwrap();let frame=tick(&mut e,&mut now).unwrap();assert!(parse_udp(&frame).is_some());assert_eq!(&frame.bytes[30..34],&c.dns);
 assert_eq!(e.iface.ip_addrs(),&[IpCidr::new(IpAddress::v4(192,168,44,17),23)]);assert_eq!(e.iface.routes().get_default_ipv4_route().unwrap().via_router,IpAddress::v4(c.gateway[0],c.gateway[1],c.gateway[2],c.gateway[3]));
}
#[test]fn invalid_config_is_rejected_before_borrowed_buffer_effects_and_classification(){
 for config in[
  sex_net_config::Config{prefix:0,..ALTERNATE},sex_net_config::Config{profile:2,..ALTERNATE},
  sex_net_config::Config{http:[224,0,0,2],..ALTERNATE},sex_net_config::Config{dns_port:0,..ALTERNATE},
  sex_net_config::Config{source_base:47999,..ALTERNATE},sex_net_config::Config{listen_port:48000,..ALTERNATE}]{
  let(mut rx,mut tx,mut client_rx,mut client_tx)=([0xA1;FLOW_BYTES],[0xA2;FLOW_BYTES],[0xA3;FLOW_BYTES],[0xA4;FLOW_BYTES]);
  let(mut dns_rx,mut dns_tx)=([0xA5;DNS_BYTES],[0xA6;DNS_BYTES]);let mut rxmeta=[DnsMetadata::EMPTY];let mut txmeta=[DnsMetadata::EMPTY];
  assert_eq!(Engine::new(config,[0;6],u64::MAX,0,&mut rx,&mut tx,&mut client_rx,&mut client_tx,&mut rxmeta,&mut dns_rx,&mut txmeta,&mut dns_tx).err(),Some(Error::Config));
  assert_eq!(rx,[0xA1;FLOW_BYTES]);assert_eq!(tx,[0xA2;FLOW_BYTES]);assert_eq!(client_rx,[0xA3;FLOW_BYTES]);assert_eq!(client_tx,[0xA4;FLOW_BYTES]);assert_eq!(dns_rx,[0xA5;DNS_BYTES]);assert_eq!(dns_tx,[0xA6;DNS_BYTES]);
  let(mut e,mut now)=configured_ready(ALTERNATE);e.begin_client(1).unwrap();let tcp=tick(&mut e,&mut now).unwrap();assert_eq!(tcp.client_ticket(&config),None);
  e.client_abort();e.begin_dns(1).unwrap();let dns=tick(&mut e,&mut now).unwrap();assert_eq!(dns.dns_ticket(&config),None);
 }
}

// IPv6 on the open side: SLAAC, neighbor discovery, TCP and UDP to a raw peer.
const PREFIX6:[u8;8]=[0xfd,0,0,0x5e,0,0,0,1];
const PEER_LL6:[u8;16]=[0xfe,0x80,0,0,0,0,0,0,0,0,0,0,0,0,0,1];
const PEER6:[u8;16]=[0xfd,0,0,0x5e,0,0,0,1,0,0,0,0,0,0,0,1];
const OUR6:[u8;16]=[0xfd,0,0,0x5e,0,0,0,1,0x50,0x54,0,0xff,0xfe,0x12,0x34,0x56];
const ALL_NODES:[u8;16]=[0xff,2,0,0,0,0,0,0,0,0,0,0,0,0,0,1];
/// A frame from the peer: IPv6 with `next` and its payload, the upper checksum filled in.
fn ip6(dst_mac:[u8;6],src:[u8;16],dst:[u8;16],next:u8,payload:&[u8],hop:u8)->Vec<u8>{
 let mut p=payload.to_vec();let at=match next{58=>2,6=>16,_=>6};p[at..at+2].fill(0);
 let mut pseudo=Vec::from(&src[..]);pseudo.extend_from_slice(&dst);pseudo.extend_from_slice(&(p.len()as u32).to_be_bytes());pseudo.extend_from_slice(&[0,0,0,next]);pseudo.extend_from_slice(&p);
 let check=sum(&pseudo);p[at..at+2].copy_from_slice(&check.to_be_bytes());
 let mut v=Vec::from(&dst_mac[..]);v.extend_from_slice(&PEER);v.extend_from_slice(&[0x86,0xdd,0x60,0,0,0]);v.extend_from_slice(&(p.len()as u16).to_be_bytes());v.push(next);v.push(hop);
 v.extend_from_slice(&src);v.extend_from_slice(&dst);v.extend_from_slice(&p);v
}
struct Six{next:u8,src:[u8;16],dst:[u8;16],body:Vec<u8>}
fn parse6(f:&Frame)->Option<Six>{
 let v=&f.bytes[..f.length];if v.get(12..14)!=Some(&[0x86,0xdd]){return None;}
 let n=u16::from_be_bytes([v[18],v[19]])as usize;let (src,dst):([u8;16],[u8;16])=(v[22..38].try_into().unwrap(),v[38..54].try_into().unwrap());
 let body=v[54..54+n].to_vec();
 let mut pseudo=Vec::from(&src[..]);pseudo.extend_from_slice(&dst);pseudo.extend_from_slice(&(n as u32).to_be_bytes());pseudo.extend_from_slice(&[0,0,0,v[20]]);pseudo.extend_from_slice(&body);
 assert_eq!(sum(&pseudo),0,"upper-layer checksum");
 Some(Six{next:v[20],src,dst,body})
}
fn router_advert()->Vec<u8>{
 let mut b=vec![134,0,0,0,64,0,0x07,0x08,0,0,0,0,0,0,0,0,1,1];b.extend_from_slice(&PEER);
 b.extend_from_slice(&[3,4,64,0xc0]);b.extend_from_slice(&86400u32.to_be_bytes());b.extend_from_slice(&14400u32.to_be_bytes());b.extend_from_slice(&[0;4]);b.extend_from_slice(&PREFIX6);b.extend_from_slice(&[0;8]);
 ip6([0x33,0x33,0,0,0,1],PEER_LL6,ALL_NODES,58,&b,255)
}
fn attached()->(Engine<'static>,u64){
 let mut e=engine();
 let b=OpenBuffers{dns_rx_meta:Box::leak(Box::new([DnsMetadata::EMPTY;2])),dns_rx:Box::leak(Box::new([0u8;1024])),dns_tx_meta:Box::leak(Box::new([DnsMetadata::EMPTY;2])),dns_tx:Box::leak(Box::new([0u8;1024]))};
 e.open_attach(b).unwrap();(e,1)
}
/// Ticks, answering neighbor solicitations for the peer; gives every other IPv6 frame.
fn run6(e:&mut Engine<'static>,now:&mut u64,turns:usize)->Vec<Six>{
 let mut out=Vec::new();
 for _ in 0..turns{
  let Some(f)=tick(e,now) else{continue};let Some(s)=parse6(&f) else{continue};
  if s.next==58&&s.body[0]==135&&(s.body[8..24]==PEER6||s.body[8..24]==PEER_LL6||s.body[8..24]==RESOLVER6){
   let mut na=vec![136,0,0,0,0xe0,0,0,0];na.extend_from_slice(&s.body[8..24]);na.extend_from_slice(&[2,1]);na.extend_from_slice(&PEER);
   let target:[u8;16]=s.body[8..24].try_into().unwrap();e.submit_frame(&ip6(OUR,target,s.src,58,&na,255)).unwrap();continue;
  }
  out.push(s);
 }
 out
}
fn slaac()->(Engine<'static>,u64){
 let(mut e,mut now)=attached();
 let sent=run6(&mut e,&mut now,8);
 let rs=sent.iter().find(|s|s.next==58&&s.body[0]==133).expect("router solicitation");
 assert_eq!(rs.src,[0xfe,0x80,0,0,0,0,0,0,0x50,0x54,0,0xff,0xfe,0x12,0x34,0x56]);assert_eq!(rs.dst[..2],[0xff,2]);
 assert!(!e.open_ready());assert_eq!(e.open_global6(),None);
 e.submit_frame(&router_advert()).unwrap();run6(&mut e,&mut now,8);
 (e,now)
}
#[test]fn open_side_solicits_a_router_and_takes_a_slaac_address_and_default_route(){
 let(e,_)=slaac();
assert_eq!(e.open_global6(),Some(OUR6));assert_eq!(e.open_router6(),Some(PEER_LL6));assert!(e.open_ready());
 let a=e.open_addresses();assert!(a.contains(&(Address::V6(OUR6),64)));assert!(a.iter().all(|(a,_)|matches!(a,Address::V6(_))),"no lease, no IPv4: {a:?}");
}
#[test]fn the_controlled_engine_sends_no_ipv6_until_the_open_side_starts(){
 let mut e=engine();let mut now=0;
 for _ in 0..50{if let Some(f)=tick(&mut e,&mut now){assert!(parse6(&f).is_none());}}
}
#[test]fn tcp_connects_to_an_ipv6_peer_from_the_slaac_address_and_carries_bytes(){
 let(mut e,mut now)=slaac();let flow=e.open_add_flow().unwrap();
 e.open_connect(flow,Address::V6(PEER6),7).unwrap();
 let syn=run6(&mut e,&mut now,8).into_iter().find(|s|s.next==6).expect("SYN");
 assert_eq!((syn.src,syn.dst),(OUR6,PEER6));assert_eq!(syn.body[13]&0x12,2);
 let port=u16::from_be_bytes([syn.body[0],syn.body[1]]);let seq=u32::from_be_bytes(syn.body[4..8].try_into().unwrap());
 let seg=|s:u32,a:u32,flags:u8,data:&[u8]|{let mut t=vec![0u8;20];t[0..2].copy_from_slice(&7u16.to_be_bytes());t[2..4].copy_from_slice(&port.to_be_bytes());t[4..8].copy_from_slice(&s.to_be_bytes());t[8..12].copy_from_slice(&a.to_be_bytes());t[12]=5<<4;t[13]=flags;t[14..16].copy_from_slice(&8192u16.to_be_bytes());t.extend_from_slice(data);ip6(OUR,PEER6,OUR6,6,&t,64)};
 e.submit_frame(&seg(500,seq+1,0x12,&[])).unwrap();run6(&mut e,&mut now,4);
 assert_eq!(e.open_state(flow),OpenState::Open);
 assert_eq!(e.open_send(flow,b"over six"),Ok(8));
 assert_eq!(e.open_send_queue(flow),Ok(8));
 let data=run6(&mut e,&mut now,8).into_iter().find(|s|s.next==6&&s.body.len()>20).expect("data");assert_eq!(&data.body[20..],b"over six");
 // A packet on the wire is still queued until the peer acknowledges it.
 assert_eq!(e.open_send_queue(flow),Ok(8));
 e.submit_frame(&seg(501,seq+9,0x18,b"back")).unwrap();run6(&mut e,&mut now,4);
 assert_eq!(e.open_send_queue(flow),Ok(0));
 let mut out=[0u8;16];assert_eq!(e.open_receive(flow,&mut out),Ok(4));assert_eq!(&out[..4],b"back");
 assert_eq!(e.open_peer(flow),Some((Address::V6(PEER6),7)));
 // A burst on a program socket shares one cumulative ACK across two segments.
 run6(&mut e, &mut now, 8);
 let mut incoming_seq = 505;
 let payload = [0x5a; 1200];
 for _ in 0..4 {
     for index in 0..2 {
         e.submit_frame(&seg(incoming_seq, seq + 9, 0x10, &payload)).unwrap();
         incoming_seq += payload.len() as u32;
         let packets = run6(&mut e, &mut now, 1);
         let acks: Vec<_> = packets.iter().filter(|p| p.next == 6).collect();
         if index == 0 {
             assert!(acks.is_empty(), "first segment waits for a cumulative ACK");
         } else {
             assert_eq!(acks.len(), 1);
             assert_eq!(&acks[0].body[8..12], &incoming_seq.to_be_bytes());
         }
     }
 }
 e.submit_frame(&seg(incoming_seq, seq + 9, 0x10, b"x")).unwrap();
 let trailing = run6(&mut e, &mut now, 5);
 let ack = trailing.iter().find(|p| p.next == 6).expect("trailing ACK within four ms");
 assert_eq!(&ack.body[8..12], &(incoming_seq + 1).to_be_bytes());
 // Shut down, the flow sends its FIN and, closed, is left to finish rather than reset.
 e.open_shutdown(flow);let fin=run6(&mut e,&mut now,4).into_iter().find(|s|s.next==6).expect("FIN");assert_eq!(fin.body[13]&1,1);
 e.open_close(flow);assert_eq!(e.open_state(flow),OpenState::Open);assert!(!e.open_idle(flow));
}
#[test]
fn open_tcp_advertises_its_full_receive_window_across_driver_turns() {
    let (mut engine, mut now) = slaac();
    let flows: Vec<_> = (0..=32).map(|_| engine.open_add_flow().unwrap()).collect();
    assert_open_window(&mut engine, &mut now, flows[31], 7, 5, 1024 * 1024);
    assert_open_window(&mut engine, &mut now, flows[32], 8, 3, 256 * 1024);
}

fn assert_open_window(
    engine: &mut Engine<'static>,
    now: &mut u64,
    flow: usize,
    peer_port: u16,
    expected_shift: u8,
    expected_window: usize,
) {
    use smoltcp::wire::{TcpOption, TcpPacket};

    engine.open_connect(flow, Address::V6(PEER6), peer_port).unwrap();
    let syn = run6(engine, now, 8)
        .into_iter()
        .find(|packet| packet.next == 6 && packet.body[13] == 2)
        .expect("TCP SYN");
    let syn = TcpPacket::new_checked(syn.body.as_slice()).unwrap();
    let mut options = syn.options();
    let mut advertised_shift = None;
    while !options.is_empty() {
        let (remaining, option) = TcpOption::parse(options).unwrap();
        options = remaining;
        if let TcpOption::WindowScale(shift) = option {
            advertised_shift = Some(shift);
            break;
        }
    }
    assert_eq!(advertised_shift, Some(expected_shift));
    assert_eq!(syn.window_len(), u16::MAX);

    let mut syn_ack = [0u8; 24];
    syn_ack[..2].copy_from_slice(&peer_port.to_be_bytes());
    syn_ack[2..4].copy_from_slice(&syn.src_port().to_be_bytes());
    syn_ack[4..8].copy_from_slice(&500u32.to_be_bytes());
    syn_ack[8..12].copy_from_slice(&(syn.seq_number().0 as u32).wrapping_add(1).to_be_bytes());
    syn_ack[12] = 6 << 4;
    syn_ack[13] = 0x12;
    syn_ack[14..16].copy_from_slice(&8192u16.to_be_bytes());
    syn_ack[20..].copy_from_slice(&[3, 3, 0, 0]); // Window Scale 0, then EOL.
    engine.submit_frame(&ip6(OUR, PEER6, OUR6, 6, &syn_ack, 64)).unwrap();
    let ack = run6(engine, now, 4)
        .into_iter()
        .find(|packet| packet.next == 6 && packet.body[13] == 0x10)
        .expect("TCP ACK");
    let ack = TcpPacket::new_checked(ack.body.as_slice()).unwrap();
    assert_eq!(usize::from(ack.window_len()) << expected_shift, expected_window);
    assert_eq!(engine.open_state(flow), OpenState::Open);
}
#[test]fn unresolved_ipv4_discovery_cannot_starve_a_new_ipv6_connection(){
 let(mut e,mut now)=slaac();
 // The fixed BOOT HTTP client precedes program sockets in SocketSet. This
 // IPv6-only link deliberately has no IPv4 gateway answering its ARP.
 e.begin_client(1).unwrap();
 let first=tick(&mut e,&mut now).expect("IPv4 neighbor request");gateway_query(&first,BASELINE);
 let flow=e.open_add_flow().unwrap();e.open_connect(flow,Address::V6(PEER6),7).unwrap();
 let packets=run6(&mut e,&mut now,4000);
 let syn=packets.iter().find(|s|s.next==6&&s.body[13]&2!=0).expect("IPv6 SYN must progress despite unanswered IPv4 ARP");
 assert_eq!((syn.src,syn.dst),(OUR6,PEER6));
 assert_eq!(e.client_state(),State::SynSent,"IPv4 retry remains live, not cancelled to manufacture IPv6 progress");
}
#[test]fn ipv4_needs_a_lease_and_ipv6_a_global_address(){
 let(mut e,_)=attached();let flow=e.open_add_flow().unwrap();
 assert_eq!(e.open_connect(flow,Address::V4([10,0,2,2]),80),Err(Error::Config));
 assert_eq!(e.open_connect(flow,Address::V6(PEER6),80),Err(Error::Config));
}
#[test]fn udp_binds_program_ports_only_and_echoes_over_ipv6(){
 let(mut e,mut now)=slaac();let a=e.open_add_udp().unwrap();let b=e.open_add_udp().unwrap();
 let port=e.open_udp_bind(a,0).unwrap();assert!((UDP_PORT_BASE..=UDP_PORT_LAST).contains(&port));
 for bad in [68,PROGRAM_PORT_MAX+1,OPEN_PORT_BASE,46079,48001,port]{assert_eq!(e.open_udp_bind(b,bad),Err(Error::Busy),"{bad}");}
 assert_eq!(e.open_udp_bind(b,5353),Ok(5353));
 assert_eq!(e.open_udp_send(a,Address::V6(PEER6),7,&[0;UDP_PAYLOAD_V6+1]),Err(Error::Length));
 assert_eq!(e.open_udp_send(a,Address::V6(PEER6),7,b"ping"),Ok(true));
 let d=run6(&mut e,&mut now,8).into_iter().find(|s|s.next==17).expect("datagram");
 assert_eq!((d.src,d.dst),(OUR6,PEER6));assert_eq!(&d.body[8..],b"ping");assert_eq!(u16::from_be_bytes([d.body[0],d.body[1]]),port);
 let mut u=vec![0,7];u.extend_from_slice(&port.to_be_bytes());u.extend_from_slice(&12u16.to_be_bytes());u.extend_from_slice(&[0,0]);u.extend_from_slice(b"pong");
 e.submit_frame(&ip6(OUR,PEER6,OUR6,17,&u,64)).unwrap();run6(&mut e,&mut now,2);
 let mut out=[0u8;8];assert_eq!(e.open_udp_receive(a,&mut out),Ok(Some((Address::V6(PEER6),7,4))));assert_eq!(&out[..4],b"pong");
 assert_eq!(e.open_udp_receive(a,&mut out),Ok(None));assert_eq!(e.open_udp_receive(b,&mut out),Ok(None));
}
#[test]fn a_listening_flow_takes_an_ipv6_connection_and_one_port_has_one_listener(){
 let(mut e,mut now)=slaac();let l=e.open_add_flow().unwrap();let other=e.open_add_flow().unwrap();
 assert_eq!(e.open_listen(l,OPEN_PORT_BASE),Err(Error::Busy));
 e.open_listen(l,7070).unwrap();assert_eq!(e.open_listen(other,7070),Err(Error::Busy));
 assert_eq!(e.open_state(l),OpenState::Opening);assert!(!e.open_connected(l));
 let mut t=vec![0u8;20];t[0..2].copy_from_slice(&41000u16.to_be_bytes());t[2..4].copy_from_slice(&7070u16.to_be_bytes());t[4..8].copy_from_slice(&900u32.to_be_bytes());t[12]=5<<4;t[13]=2;t[14..16].copy_from_slice(&8192u16.to_be_bytes());
 e.submit_frame(&ip6(OUR,PEER6,OUR6,6,&t,64)).unwrap();
 let synack=run6(&mut e,&mut now,8).into_iter().find(|s|s.next==6).expect("SYN-ACK");assert_eq!(synack.body[13]&0x12,0x12);
 let ours=u32::from_be_bytes(synack.body[4..8].try_into().unwrap());
 t[4..8].copy_from_slice(&901u32.to_be_bytes());t[8..12].copy_from_slice(&(ours+1).to_be_bytes());t[13]=0x10;
 e.submit_frame(&ip6(OUR,PEER6,OUR6,6,&t,64)).unwrap();run6(&mut e,&mut now,2);
 assert!(e.open_connected(l));assert_eq!(e.open_peer(l),Some((Address::V6(PEER6),41000)));
 // Once the first has its peer, another flow may listen on the port again.
 e.open_listen(other,7070).unwrap();
}
fn answer(query:&[u8],data:&[u8])->Vec<u8>{
 let mut r=query.to_vec();r[2]=0x81;r[3]=0x80;r[7]=1;let kind=&query[query.len()-4..query.len()-2];
 r.extend_from_slice(&[0xc0,0x0c]);r.extend_from_slice(kind);r.extend_from_slice(&[0,1,0,0,0,60]);r.extend_from_slice(&(data.len()as u16).to_be_bytes());r.extend_from_slice(data);r
}
fn resolving()->(Engine<'static>,u64,Vec<(u16,Vec<u8>)>){
 let(mut e,mut now)=slaac();e.submit_frame(&arp()).unwrap();tick(&mut e,&mut now);
 e.open.as_mut().unwrap().lease=Some(Lease{address:LOCAL,prefix:24,gateway:Some(PEER_IP),dns:Some(PEER_IP)});
 e.open_resolve_all(b"both.example").unwrap();
 let mut queries=Vec::new();for _ in 0..8{if let Some(f)=tick(&mut e,&mut now){if let Some((port,53,q))=parse_udp(&f){queries.push((port,q));}}}
 (e,now,queries)
}
#[test]fn resolving_asks_both_families_once_ipv6_works_and_waits_briefly_for_the_second(){
 let(mut e,mut now,q)=resolving();
 assert_eq!(q.len(),2);assert_eq!(&q[0].1[q[0].1.len()-4..],&[0,1,0,1]);assert_eq!(&q[1].1[q[1].1.len()-4..],&[0,28,0,1]);
 e.submit_frame(&udp(PEER_IP,LOCAL,53,q[0].0,&answer(&q[0].1,&[192,0,2,7]))).unwrap();tick(&mut e,&mut now);
 assert_eq!(e.open_resolved_all(),Ok(None));
 e.submit_frame(&udp(PEER_IP,LOCAL,53,q[1].0,&answer(&q[1].1,&PEER6))).unwrap();tick(&mut e,&mut now);
 assert_eq!(e.open_resolved_all(),Ok(Some(Answers{v6:Some(PEER6),v4:Some([192,0,2,7])})));
 // Only IPv4 answers: it is used once the resolution delay has passed.
 let(mut e,mut now,q)=resolving();
 e.submit_frame(&udp(PEER_IP,LOCAL,53,q[0].0,&answer(&q[0].1,&[192,0,2,8]))).unwrap();tick(&mut e,&mut now);
 assert_eq!(e.open_resolved_all(),Ok(None));
 now+=RESOLUTION_DELAY_MS;e.advance(now);
 assert_eq!(e.open_resolved_all(),Ok(Some(Answers{v6:None,v4:Some([192,0,2,8])})));
 // The IPv4-only question of old asks A alone.
 e.open_resolve(b"old.example").unwrap();let mut n=0;for _ in 0..8{if let Some(f)=tick(&mut e,&mut now){if parse_udp(&f).is_some(){n+=1;}}}assert_eq!(n,1);
}

// IPv6-only networks: resolvers from router advertisements (RDNSS) and stateless DHCPv6.
const RESOLVER6:[u8;16]=[0xfd,0,0,0x5e,0,0,0,1,0,0,0,0,0,0,0,0x53];
const DHCP_RESOLVER6:[u8;16]=[0xfd,0,0,0x5e,0,0,0,2,0,0,0,0,0,0,0,0x53];
const OUR_LL6:[u8;16]=[0xfe,0x80,0,0,0,0,0,0,0x50,0x54,0,0xff,0xfe,0x12,0x34,0x56];
/// A router advertisement with flags `mo` (M 0x80, O 0x40) and an RDNSS option when `rdnss` has a lifetime.
fn advert(mo:u8,rdnss:Option<u32>)->Vec<u8>{
 let mut b=vec![134,0,0,0,64,mo,0x07,0x08,0,0,0,0,0,0,0,0,1,1];b.extend_from_slice(&PEER);
 b.extend_from_slice(&[3,4,64,0xc0]);b.extend_from_slice(&86400u32.to_be_bytes());b.extend_from_slice(&14400u32.to_be_bytes());b.extend_from_slice(&[0;4]);b.extend_from_slice(&PREFIX6);b.extend_from_slice(&[0;8]);
 if let Some(life)=rdnss{b.extend_from_slice(&[25,3,0,0]);b.extend_from_slice(&life.to_be_bytes());b.extend_from_slice(&RESOLVER6);}
 ip6([0x33,0x33,0,0,0,1],PEER_LL6,ALL_NODES,58,&b,255)
}
fn slaac_with(frame:Vec<u8>)->(Engine<'static>,u64,Vec<Six>){
 let(mut e,mut now)=attached();run6(&mut e,&mut now,8);
 e.submit_frame(&frame).unwrap();let out=run6(&mut e,&mut now,8);(e,now,out)
}
fn udp6(src:[u8;16],dst:[u8;16],sport:u16,dport:u16,body:&[u8])->Vec<u8>{
 let mut u=sport.to_be_bytes().to_vec();u.extend_from_slice(&dport.to_be_bytes());u.extend_from_slice(&((8+body.len())as u16).to_be_bytes());u.extend_from_slice(&[0,0]);u.extend_from_slice(body);
 ip6(OUR,src,dst,17,&u,64)
}
#[test]fn rdnss_gives_an_ipv6_only_network_its_resolver_and_aaaa_lookups_use_it(){
 let(mut e,mut now,_)=slaac_with(advert(0,Some(600)));
 assert_eq!(e.open_lease(),None);assert_eq!(e.open_resolver(),Some(Address::V6(RESOLVER6)));
 e.open_resolve_all(b"six.example").unwrap();
 let qs:Vec<Six>=run6(&mut e,&mut now,8).into_iter().filter(|s|s.next==17).collect();
 assert_eq!(qs.len(),2,"A and AAAA");for q in &qs{assert_eq!((q.src,q.dst),(OUR6,RESOLVER6));assert_eq!(u16::from_be_bytes([q.body[2],q.body[3]]),53);}
 let aaaa=qs.iter().find(|q|q.body[q.body.len()-4..]==[0,28,0,1]).unwrap();let a=qs.iter().find(|q|q.body[q.body.len()-4..]==[0,1,0,1]).unwrap();
 let port=u16::from_be_bytes([aaaa.body[0],aaaa.body[1]]);
 e.submit_frame(&udp6(RESOLVER6,OUR6,53,port,&answer(&aaaa.body[8..],&PEER6))).unwrap();run6(&mut e,&mut now,2);
 // A from the wrong source is ignored; the right one says there is no IPv4 address.
 let mut none=a.body[8..].to_vec();none[2]=0x81;none[3]=0x83;
 e.submit_frame(&udp6(PEER6,OUR6,53,port,&answer(&a.body[8..],&[192,0,2,1]))).unwrap();run6(&mut e,&mut now,2);
 e.submit_frame(&udp6(RESOLVER6,OUR6,53,port,&none)).unwrap();run6(&mut e,&mut now,2);
 assert_eq!(e.open_resolved_all(),Ok(Some(Answers{v6:Some(PEER6),v4:None})));
}
#[test]fn rdnss_lifetimes_expire_and_zero_removes_the_resolver(){
 let(mut e,mut now,_)=slaac_with(advert(0,Some(2)));
 assert_eq!(e.open_resolver(),Some(Address::V6(RESOLVER6)));
 now+=2000;e.advance(now);assert_eq!(e.open_resolver(),None,"lifetime ran out");
 e.submit_frame(&advert(0,Some(600))).unwrap();run6(&mut e,&mut now,4);assert_eq!(e.open_resolver(),Some(Address::V6(RESOLVER6)));
 e.submit_frame(&advert(0,Some(0))).unwrap();run6(&mut e,&mut now,4);assert_eq!(e.open_resolver(),None,"lifetime 0 withdraws it");
 // The leased IPv4 resolver comes first on a dual-stack network.
 e.submit_frame(&advert(0,Some(600))).unwrap();run6(&mut e,&mut now,4);
 e.open.as_mut().unwrap().lease=Some(Lease{address:LOCAL,prefix:24,gateway:Some(PEER_IP),dns:Some(PEER_IP)});
 assert_eq!(e.open_resolver(),Some(Address::V4(PEER_IP)));assert_eq!(e.open_resolvers6()[0],Some(RESOLVER6));
}
#[test]fn forged_adverts_are_ignored(){
 for bad in 0..3{
  let mut f=advert(0x40,Some(600));
  match bad{0=>f[21]=64,1=>{f[22..38].copy_from_slice(&PEER6);},_=>{let n=f.len();f[n-1]^=1;}}
  assert_eq!(v6config::router_advert(&f),None,"{bad}");
 }
 let a=v6config::router_advert(&advert(0x40,Some(600))).unwrap();assert!(a.other&&!a.managed);assert_eq!(a.resolvers[0],Some((RESOLVER6,600)));
}
fn dhcp6_reply(xid:&[u8],resolver:[u8;16],refresh:Option<u32>,client:[u8;6])->Vec<u8>{
 let mut m=vec![7];m.extend_from_slice(xid);
 m.extend_from_slice(&[0,1,0,10]);m.extend_from_slice(&v6config::duid(client));
 m.extend_from_slice(&[0,2,0,10,0,3,0,1]);m.extend_from_slice(&PEER);
 m.extend_from_slice(&[0,23,0,16]);m.extend_from_slice(&resolver);
 if let Some(r)=refresh{m.extend_from_slice(&[0,32,0,4]);m.extend_from_slice(&r.to_be_bytes());}
 m
}
#[test]fn the_other_config_flag_starts_stateless_dhcpv6_for_resolvers(){
 let(mut e,mut now,out)=slaac_with(advert(0x40,None));
 assert_eq!(e.open_resolver(),None);
 let req=out.into_iter().find(|s|s.next==17).expect("Information-Request");
 assert_eq!((req.src,req.dst),(OUR_LL6,v6config::ALL_SERVERS));
 assert_eq!(u16::from_be_bytes([req.body[0],req.body[1]]),546);assert_eq!(u16::from_be_bytes([req.body[2],req.body[3]]),547);
 let m=&req.body[8..];assert_eq!(m[0],11);
 assert!(m.windows(4).any(|w|w==[0,6,0,4]),"asks for options");assert!(m.windows(10).any(|w|w==v6config::duid(OUR)),"names itself by DUID-LL");
 // No answer: it asks again, waiting about twice as long each time.
 let mut at=Vec::new();for _ in 0..9000{now+=1;e.advance(now);if let Some(f)=e.take_frame(){if parse6(&f).is_some_and(|s|s.next==17){at.push(now);}}}
 assert!(at.len()>=3,"{at:?}");let (g1,g2)=(at[1]-at[0],at[2]-at[1]);assert!(g2>=g1*17/10,"backoff {g1} then {g2}");
 // A reply for another transaction or client does nothing; the right one gives the resolver.
 let xid=m[1..4].to_vec();
 e.submit_frame(&udp6(PEER_LL6,OUR_LL6,547,546,&dhcp6_reply(&[9,9,9],DHCP_RESOLVER6,None,OUR))).unwrap();run6(&mut e,&mut now,2);
 e.submit_frame(&udp6(PEER_LL6,OUR_LL6,547,546,&dhcp6_reply(&xid,DHCP_RESOLVER6,None,PEER))).unwrap();run6(&mut e,&mut now,2);
 assert_eq!(e.open_resolver(),None);
 let latest=at.last().copied().unwrap();let _=latest;
 // Elapsed time moved on, but the transaction id stays for the whole exchange.
 e.submit_frame(&udp6(PEER_LL6,OUR_LL6,547,546,&dhcp6_reply(&xid,DHCP_RESOLVER6,Some(700),OUR))).unwrap();run6(&mut e,&mut now,2);
 assert_eq!(e.open_resolver(),Some(Address::V6(DHCP_RESOLVER6)));
 // Asked again only when the refresh time is up.
 let mut asked=0;for _ in 0..1000{now+=1;e.advance(now);if e.take_frame().and_then(|f|parse6(&f)).is_some_and(|s|s.next==17){asked+=1;}}assert_eq!(asked,0);
 now+=700_000;e.advance(now);let again=run6(&mut e,&mut now,4).into_iter().find(|s|s.next==17).expect("refresh");assert_eq!(again.body[8],11);
}

// A port's backlog: many peers connect before the program accepts any.
fn syn6(sport:u16,dport:u16,seq:u32,ack:u32,flags:u8)->Vec<u8>{
 let mut t=vec![0u8;20];t[0..2].copy_from_slice(&sport.to_be_bytes());t[2..4].copy_from_slice(&dport.to_be_bytes());t[4..8].copy_from_slice(&seq.to_be_bytes());t[8..12].copy_from_slice(&ack.to_be_bytes());t[12]=5<<4;t[13]=flags;t[14..16].copy_from_slice(&8192u16.to_be_bytes());
 ip6(OUR,PEER6,OUR6,6,&t,64)
}
#[test]fn sixty_four_peers_connect_at_once_to_a_backlog_and_each_is_accepted(){
 let(mut e,mut now)=slaac();
 const N:usize=64;let flows:Vec<usize>=(0..N).map(|_|e.open_add_flow().unwrap()).collect();
 for f in &flows{e.open_listen_group(*f,8080,1).unwrap();}
 assert_eq!(e.open_backlog(1),N);
 // Another group, or a plain listener, can't take the port.
 let other=e.open_add_flow().unwrap();assert_eq!(e.open_listen(other,8080),Err(Error::Busy));assert_eq!(e.open_listen_group(other,8080,2),Err(Error::Busy));
 let mut ours=std::collections::HashMap::new();
 for i in 0..N as u16{
  e.submit_frame(&syn6(41000+i,8080,1000,0,2)).unwrap();
  for s in run6(&mut e,&mut now,3){if s.next==6&&s.body[13]&0x12==0x12{ours.insert(u16::from_be_bytes([s.body[2],s.body[3]]),u32::from_be_bytes(s.body[4..8].try_into().unwrap()));}}
 }
 assert_eq!(ours.len(),N,"every SYN answered");assert_eq!(e.open_accepted(1),None);
 for (port,seq) in &ours{e.submit_frame(&syn6(*port,8080,1001,seq+1,0x10)).unwrap();run6(&mut e,&mut now,1);}
 let mut peers=std::collections::HashSet::new();
 while let Some(f)=e.open_accepted(1){e.open_take(f);peers.insert(e.open_peer(f).unwrap().1);}
 assert_eq!(peers.len(),N);assert_eq!(e.open_backlog(1),0);
 // Refilled, the backlog takes the next peer.
 e.open_listen_group(other,8080,1).unwrap();e.submit_frame(&syn6(42000,8080,5,0,2)).unwrap();
 assert!(run6(&mut e,&mut now,3).iter().any(|s|s.next==6&&s.body[13]&0x12==0x12));
}
#[test]fn a_thousand_datagrams_arrive_without_loss_and_a_burst_queues(){
 let(mut e,mut now)=slaac();let s=e.open_add_udp().unwrap();e.open_udp_bind(s,9000).unwrap();
 let mut got=0u32;let mut out=[0u8;64];
 for i in 0..1000u32{
  e.submit_frame(&udp6(PEER6,OUR6,5000,9000,&i.to_be_bytes())).unwrap();run6(&mut e,&mut now,1);
  if i%50==49{while let Ok(Some((_,_,n)))=e.open_udp_receive(s,&mut out){assert_eq!(&out[..n],&got.to_be_bytes());got+=1;}}
 }
 assert_eq!(got,1000);
 // A burst the size of the queue waits whole for a program that reads late.
 for i in 0..UDP_PACKETS as u32{e.submit_frame(&udp6(PEER6,OUR6,5000,9000,&[i as u8;1000])).unwrap();run6(&mut e,&mut now,1);}
 let mut n=0;while let Ok(Some(_))=e.open_udp_receive(s,&mut out){n+=1;}assert_eq!(n,UDP_PACKETS);
}

// The resolver cache: answers kept for their TTL, a name with no address for a short while.
fn answer_ttl(query:&[u8],data:&[u8],ttl:u32)->Vec<u8>{let mut r=answer(query,data);let n=r.len();r[n-6-data.len()..n-2-data.len()].copy_from_slice(&ttl.to_be_bytes());r}
fn queries(e:&mut Engine<'static>,now:&mut u64)->Vec<(u16,Vec<u8>)>{let mut v=Vec::new();for _ in 0..8{if let Some(f)=tick(e,now){if let Some((port,53,q))=parse_udp(&f){v.push((port,q));}}}v}
#[test]fn answers_are_cached_for_their_ttl_and_then_asked_again(){
 let(mut e,mut now,q)=resolving();
 e.submit_frame(&udp(PEER_IP,LOCAL,53,q[0].0,&answer_ttl(&q[0].1,&[192,0,2,7],120))).unwrap();tick(&mut e,&mut now);
 e.submit_frame(&udp(PEER_IP,LOCAL,53,q[1].0,&answer_ttl(&q[1].1,&PEER6,60))).unwrap();tick(&mut e,&mut now);
 let both=Some(Answers{v6:Some(PEER6),v4:Some([192,0,2,7])});
 assert_eq!(e.open_resolved_all(),Ok(both));assert_eq!(e.open_cache_len(),1);
 // Asked again, in any letter case: answered at once, nothing sent.
 e.open_resolve_all(b"BOTH.example").unwrap();assert_eq!(e.open_resolved_all(),Ok(both));assert!(queries(&mut e,&mut now).is_empty());
 e.open_resolve(b"both.example").unwrap();assert_eq!(e.open_resolved(),Ok(Some([192,0,2,7])));
 // The shorter TTL (60 s) rules: after it, the resolver is asked again.
 now+=60_000;e.advance(now);e.submit_frame(&arp()).unwrap();tick(&mut e,&mut now);e.open_resolve_all(b"both.example").unwrap();assert_eq!(queries(&mut e,&mut now).len(),2);
}
#[test]fn a_name_with_no_address_is_remembered_briefly_and_ipv4_only_answers_dont_stand_for_both(){
 let(mut e,mut now,q)=resolving();
 for (port,query) in &q{let mut r=query.clone();r[2]=0x81;r[3]=0x83;e.submit_frame(&udp(PEER_IP,LOCAL,53,*port,&r)).unwrap();tick(&mut e,&mut now);}
 assert_eq!(e.open_resolved_all(),Err(Error::Protocol));
 e.open_resolve_all(b"both.example").unwrap();assert_eq!(e.open_resolved_all(),Err(Error::Protocol));assert!(queries(&mut e,&mut now).is_empty());
 now+=CACHE_NEGATIVE_TTL as u64*1000;e.advance(now);e.submit_frame(&arp()).unwrap();tick(&mut e,&mut now);e.open_resolve_all(b"both.example").unwrap();assert_eq!(queries(&mut e,&mut now).len(),2);
 // An A-only lookup is cached, but a later lookup wanting AAAA too still asks.
 e.open_resolve(b"four.example").unwrap();let q=queries(&mut e,&mut now);assert_eq!(q.len(),1);
 e.submit_frame(&udp(PEER_IP,LOCAL,53,q[0].0,&answer_ttl(&q[0].1,&[192,0,2,9],300))).unwrap();tick(&mut e,&mut now);
 assert_eq!(e.open_resolved(),Ok(Some([192,0,2,9])));
 e.open_resolve(b"four.example").unwrap();assert!(queries(&mut e,&mut now).is_empty());assert_eq!(e.open_resolved(),Ok(Some([192,0,2,9])));
 e.open_resolve_all(b"four.example").unwrap();assert_eq!(queries(&mut e,&mut now).len(),2);
 e.open_cache_flush();assert_eq!(e.open_cache_len(),0);
}
/// One IPv4 flow whose peer never answers ARP (it timed out, or was let go) must not keep
/// the interface's one neighbor discovery slot: an IPv6 connect after SLAAC still sends
/// its neighbor solicitation and SYN. (The IPv6 gate's `[talk.failed] error=Connect`.)
#[test]fn an_ipv4_flow_to_a_silent_peer_does_not_starve_ipv6_neighbor_discovery(){
 for abort in[false,true]{
  let(mut e,mut now)=slaac();e.begin_client(1).unwrap();
  for _ in 0..if abort{1500}else{6000}{tick(&mut e,&mut now);}
  if abort{assert_eq!(e.client_state(),State::SynSent);e.client_abort();}
  let flow=e.open_add_flow().unwrap();e.open_connect(flow,Address::V6(PEER6),7).unwrap();
  let syn=run6(&mut e,&mut now,4000).into_iter().find(|s|s.next==6);
  assert!(syn.is_some_and(|s|s.dst==PEER6&&s.body[13]&0x12==2),"abort={abort}: no IPv6 SYN");
 }
}
#[test]fn adapter_multi_frame_burst_batching_and_bounded_backpressure(){
 let mut e=engine();
 // Controlled engine defaults to single-frame private backpressure.
 assert_eq!(e.burst_capacity(),1);
 // Scale to 8-frame burst batching.
 e.set_burst_capacity(8);
 assert_eq!(e.burst_capacity(),8);
 let reqs:Vec<Vec<u8>>=(0..10u8).map(|i|arp_for([10,0,2,40+i],LOCAL)).collect();
 let slices:Vec<&[u8]>=reqs.iter().map(|v|v.as_slice()).collect();
 // Bounded ring accepts 8 of 10 frames without overwriting earlier frames.
 assert_eq!(e.submit_frames(&slices),Ok(8));
 assert_eq!(e.rx_queued(),8);
 assert!(!e.can_receive());
 assert_eq!(e.submit_frame(&reqs[8]),Err(Error::Busy));
 // A single advance() turn processes the entire 8-frame RX burst and emits 8 ARP replies!
 e.advance(1);
 assert_eq!(e.rx_queued(),0);
 assert_eq!(e.tx_queued(),8);
 assert_eq!(e.statistics().packets,8);
 let mut replies=Vec::new();
 assert_eq!(e.take_frames(&mut replies,8),8);
 assert_eq!(e.tx_queued(),0);
 for(i,reply)in replies.iter().enumerate(){
  assert_eq!(&reply.bytes[20..22],&[0,2]);
  assert_eq!(&reply.bytes[38..42],&[10,0,2,40+i as u8]);
 }
 // Capacity clamps cleanly to ADAPTER_MAX_BURST.
 e.set_burst_capacity(999);
 assert_eq!(e.burst_capacity(),ADAPTER_MAX_BURST);
}
#[test]fn secure_dot_and_doh_populate_shared_dns_cache_with_ttls_and_stats(){
 let(mut e,mut now,_)=resolving();
 // Default mode is Plain; switching to DoT and DoH preserves the shared cache.
 assert_eq!(e.open_dns_mode(),dns_secure::Mode::Plain);
 let dot=dns_secure::PRESETS[0].1;
 e.set_open_dns_mode(dot);
 assert_eq!(e.open_dns_mode(),dot);
 assert_eq!(e.open_cache_lookup(b"secure.example",true),Ok(None));
 let s0=e.open_cache_stats();
 assert_eq!(s0.misses,2); // 1 from resolving() + 1 from open_cache_lookup
 let mut lookup=dns_secure::Lookup::new(dot,b"secure.example",true,0x101).unwrap();
 let req=lookup.request();
 let n=u16::from_be_bytes([req[0],req[1]]) as usize;
 let (qa,rest)=req[2..].split_at(n);
 let qaaaa=&rest[2..];
 let mut wire=Vec::new();
 for m in [answer_ttl(qa,&[203,0,113,10],90),answer_ttl(qaaaa,&PEER6,45)]{
  wire.extend_from_slice(&(m.len() as u16).to_be_bytes());
  wire.extend_from_slice(&m);
 }
 let ans=lookup.receive(&wire).unwrap().unwrap();
 assert_eq!(lookup.ttl(),45);
 e.open_cache_store_secure(b"secure.example",&lookup,ans).unwrap();
 // Now both secure cache lookup and plain open_resolve_all hit without wire traffic!
 assert_eq!(e.open_cache_lookup(b"SECURE.EXAMPLE",true),Ok(Some(ans)));
 e.open_resolve_all(b"secure.example").unwrap();
 assert_eq!(e.open_resolved_all(),Ok(Some(ans)));
 assert!(queries(&mut e,&mut now).is_empty());
 let s1=e.open_cache_stats();
 assert_eq!(s1.hits,2);
 assert_eq!(s1.entries,1);
 // After 45s TTL expires, cache lookup misses again.
 now+=45_000;e.advance(now);
 assert_eq!(e.open_cache_lookup(b"secure.example",true),Ok(None));
 // DoH lookup populates cache with its TTL too.
 let doh=dns_secure::PRESETS[1].2;
 e.set_open_dns_mode(doh);
 let mut hlookup=dns_secure::Lookup::new(doh,b"doh.example",false,1).unwrap();
 let hreq=hlookup.request();
 let hdr_end=hreq.windows(4).position(|w|w==b"\r\n\r\n").unwrap()+4;
 let body=answer_ttl(&hreq[hdr_end..],&[198,51,100,22],120);
 let mut resp=alloc::format!("HTTP/1.1 200 OK\r\nContent-Type: application/dns-message\r\nContent-Length: {}\r\n\r\n",body.len()).into_bytes();
 resp.extend_from_slice(&body);
 let hans=hlookup.receive(&resp).unwrap().unwrap();
 assert_eq!(hlookup.ttl(),120);
 e.open_cache_store_secure(b"doh.example",&hlookup,hans).unwrap();
 assert_eq!(e.open_cache_lookup(b"doh.example",false),Ok(Some(hans)));
 assert_eq!(e.open_cache_stats().hits,3);
}
#[test]fn concurrent_open_flows_keep_tether_alive_while_second_client_transfers(){
 let(mut e,mut now,_)=resolving();
 // Flow 0: long-lived Spindle tether connection to PEER_IP:7177.
 let tether=e.open_add_flow().unwrap();
 assert_eq!(tether,0);
 e.open_connect(tether,Address::V4(PEER_IP),7177).unwrap();
 e.open_keep_alive(tether,true);
 let mut t_sport=0u16;let mut t_seq=0u32;
 for _ in 0..8{if let Some(f)=tick(&mut e,&mut now){if let Some(s)=parse(&f){if s.flags&2!=0&&u16::from_be_bytes(f.bytes[36..38].try_into().unwrap())==7177{
  t_sport=u16::from_be_bytes(f.bytes[34..36].try_into().unwrap());t_seq=s.seq.wrapping_add(1);break;
 }}}}
 assert_ne!(t_sport,0);
 let mut t_peer=1000u32;
 e.submit_frame(&tcp_for(PEER_IP,LOCAL,7177,t_sport,t_peer,t_seq,0x12,&[])).unwrap();
 t_peer+=1;tick(&mut e,&mut now);
 assert_eq!(e.open_state(tether),OpenState::Open);
 // Tether sends its greeting.
 assert_eq!(e.open_send(tether,b"SEXOS-TETHER 1\n"),Ok(15));
 let mut got_tether=Vec::new();
 for _ in 0..8{if let Some(f)=tick(&mut e,&mut now){if let Some(s)=parse(&f){if u16::from_be_bytes(f.bytes[34..36].try_into().unwrap())==t_sport&&!s.body.is_empty(){
  got_tether.extend_from_slice(&s.body);t_seq=t_seq.wrapping_add(s.body.len() as u32);
 }}}}
 assert_eq!(&got_tether,b"SEXOS-TETHER 1\n");
 e.submit_frame(&tcp_for(PEER_IP,LOCAL,7177,t_sport,t_peer,t_seq,0x10,&[])).unwrap();
 tick(&mut e,&mut now);

 // Flow 1: second concurrent client (Tailor / Kaleidoscope / fetch) connects to PEER_IP:443 while tether stays open!
 let client=e.open_add_flow().unwrap();
 assert_eq!(client,1);
 e.open_connect(client,Address::V4(PEER_IP),443).unwrap();
 let mut c_sport=0u16;let mut c_seq=0u32;
 for _ in 0..8{if let Some(f)=tick(&mut e,&mut now){if let Some(s)=parse(&f){if s.flags&2!=0&&u16::from_be_bytes(f.bytes[36..38].try_into().unwrap())==443{
  c_sport=u16::from_be_bytes(f.bytes[34..36].try_into().unwrap());c_seq=s.seq.wrapping_add(1);break;
 }}}}
 assert_ne!(c_sport,0);assert_ne!(c_sport,t_sport);
 let mut c_peer=5000u32;
 e.submit_frame(&tcp_for(PEER_IP,LOCAL,443,c_sport,c_peer,c_seq,0x12,&[])).unwrap();
 c_peer+=1;tick(&mut e,&mut now);
 assert_eq!(e.open_state(client),OpenState::Open);
 assert_eq!(e.open_state(tether),OpenState::Open);

 // Second client sends a request and receives a response while tether simultaneously receives a remote command!
 assert_eq!(e.open_send(client,b"GET / HTTP/1.1\r\n\r\n"),Ok(18));
 let mut got_req=Vec::new();
 for _ in 0..8{if let Some(f)=tick(&mut e,&mut now){if let Some(s)=parse(&f){if u16::from_be_bytes(f.bytes[34..36].try_into().unwrap())==c_sport&&!s.body.is_empty(){
  got_req.extend_from_slice(&s.body);c_seq=c_seq.wrapping_add(s.body.len() as u32);
 }}}}
 assert_eq!(&got_req,b"GET / HTTP/1.1\r\n\r\n");
 e.submit_frame(&tcp_for(PEER_IP,LOCAL,443,c_sport,c_peer,c_seq,0x18,b"HTTP/1.1 200 OK\r\n\r\nOK")).unwrap();
 e.submit_frame(&tcp_for(PEER_IP,LOCAL,7177,t_sport,t_peer,t_seq,0x18,b"hw wifi\n")).unwrap();
 for _ in 0..4{tick(&mut e,&mut now);}
 let mut c_buf=[0u8;64];let cn=e.open_receive(client,&mut c_buf).unwrap();
 assert_eq!(&c_buf[..cn],b"HTTP/1.1 200 OK\r\n\r\nOK");
 let mut t_buf=[0u8;64];let tn=e.open_receive(tether,&mut t_buf).unwrap();
 assert_eq!(&t_buf[..tn],b"hw wifi\n");

 // Closing the second client leaves the tether flow completely unaffected and still transmitting!
 e.open_close(client);
 for _ in 0..4{tick(&mut e,&mut now);}
 assert_eq!(e.open_state(tether),OpenState::Open);
 assert_eq!(e.open_send(tether,b"wifi: connected\n"),Ok(16));
 let mut got_reply=Vec::new();
 for _ in 0..8{if let Some(f)=tick(&mut e,&mut now){if let Some(s)=parse(&f){if u16::from_be_bytes(f.bytes[34..36].try_into().unwrap())==t_sport&&!s.body.is_empty(){
  got_reply.extend_from_slice(&s.body);
 }}}}
 assert_eq!(&got_reply,b"wifi: connected\n");
}
#[test]fn loopback_tcp_connect_and_data_round_trip(){
 let(mut e,mut now,_)=resolving();
 let server=e.open_add_flow().unwrap();
 let client=e.open_add_flow().unwrap();
 e.open_listen(server,8990).unwrap();
 e.open_connect(client,Address::V4([127,0,0,1]),8990).unwrap();
 for _ in 0..16{
  now+=1;e.advance(now);
  // Loopback traffic must stay internal and never leak to external NIC TX.
  while let Some(f)=e.take_frame(){
   let b=&f.bytes[..f.length];
   if b.len()>=34&&b[12..14]==[8,0]&&b[14]>>4==4{
    assert_ne!(&b[30..34],&e.network.local);
    assert_ne!(b[30],127);
   }
  }
  if e.open_state(server)==OpenState::Open&&e.open_state(client)==OpenState::Open{break;}
 }
 assert_eq!(e.open_state(server),OpenState::Open);
 assert_eq!(e.open_state(client),OpenState::Open);
 assert!(e.open_connected(server));

 let req=b"GET /stream HTTP/1.1\r\nHost: 127.0.0.1:8990\r\n\r\n";
 assert_eq!(e.open_send(client,req),Ok(req.len()));
 let mut got_req=Vec::new();
 for _ in 0..16{
  now+=1;e.advance(now);
  let mut buf=[0u8;128];
  let n=e.open_receive(server,&mut buf).unwrap();
  got_req.extend_from_slice(&buf[..n]);
  if got_req.len()==req.len(){break;}
 }
 assert_eq!(&got_req,req);

 let resp=b"HTTP/1.1 206 Partial Content\r\nContent-Length: 4\r\n\r\nMOOV";
 assert_eq!(e.open_send(server,resp),Ok(resp.len()));
 let mut got_resp=Vec::new();
 for _ in 0..16{
  now+=1;e.advance(now);
  let mut buf=[0u8;128];
  let n=e.open_receive(client,&mut buf).unwrap();
  got_resp.extend_from_slice(&buf[..n]);
  if got_resp.len()==resp.len(){break;}
 }
 assert_eq!(&got_resp,resp);
}


// The browser's ICE checks go to its own IPv6 link-local address first, then its IPv4
// one, from the same socket: the first must not hold the second.
#[test]fn loopback_udp_to_own_link_local_then_v4(){
 let(mut e,mut now,_)=resolving();
 let a=e.open_add_udp().unwrap();let b=e.open_add_udp().unwrap();
 let pa=e.open_udp_bind(a,0).unwrap();let pb=e.open_udp_bind(b,0).unwrap();
 let v6=e.iface.ip_addrs().iter().find_map(|c|match c{IpCidr::Ipv6(c)=>Some(c.address().octets()),_=>None}).expect("link-local address");
 let local=e.network.local;
 assert_eq!(e.open_udp_send(a,Address::V6(v6),pb,b"six"),Ok(true));
 assert_eq!(e.open_udp_send(a,Address::V4(local),pb,b"four"),Ok(true));
 let mut out=[0u8;16];let mut got=alloc::vec::Vec::new();
 for _ in 0..32{
  now+=1;e.advance(now);
  while e.take_frame().is_some(){}
  while let Ok(Some((from,port,n)))=e.open_udp_receive(b,&mut out){got.push((from,port,out[..n].to_vec()));}
  if got.len()==2{break;}
 }
 assert_eq!(got,alloc::vec![(Address::V6(v6),pa,b"six".to_vec()),(Address::V4(local),pa,b"four".to_vec())]);
}
#[test]fn loopback_udp_to_own_leased_address(){
 let(mut e,mut now,_)=resolving();
 let a=e.open_add_udp().unwrap();let b=e.open_add_udp().unwrap();
 let pa=e.open_udp_bind(a,0).unwrap();let pb=e.open_udp_bind(b,0).unwrap();
 let local=e.network.local;
 assert_eq!(e.open_udp_send(a,Address::V4(local),pb,b"ping"),Ok(true));
 let mut out=[0u8;16];let mut got=None;
 for _ in 0..16{
  now+=1;e.advance(now);
  while let Some(f)=e.take_frame(){let bb=&f.bytes[..f.length];if bb.len()>=34&&bb[12..14]==[8,0]{assert_ne!(&bb[30..34],&local,"self-addressed UDP left on the NIC");}}
  if let Ok(Some(r))=e.open_udp_receive(b,&mut out){got=Some(r);break;}
 }
 assert_eq!(got,Some((Address::V4(local),pa,4)));assert_eq!(&out[..4],b"ping");
}

// A server that thinks for minutes before answering (Zebra writing a reply) and a client
// that waits in silence: both ends stay open past the 30 s timeout, which counts only
// while something is outstanding. Then a graceful close sends everything queued before
// the FIN, so the client reads the whole reply.
#[test]fn loopback_server_keep_alive_outlives_silence_and_closes_gracefully(){
 for keep in [false,true]{
  let(mut e,mut now,_)=resolving();
  let server=e.open_add_flow().unwrap();
  let client=e.open_add_flow().unwrap();
  e.open_listen(server,8991).unwrap();
  e.open_connect(client,Address::V4([127,0,0,1]),8991).unwrap();
  for _ in 0..16{now+=1;e.advance(now);while e.take_frame().is_some(){}if e.open_connected(server)&&e.open_state(client)==OpenState::Open{break;}}
  assert!(e.open_connected(server));
  if keep{e.open_keep_alive(server,true);}
  let req=b"POST /v1/chat/completions HTTP/1.1\r\n\r\n";
  assert_eq!(e.open_send(client,req),Ok(req.len()));
  let mut got=Vec::new();
  for _ in 0..16{now+=1;e.advance(now);while e.take_frame().is_some(){}let mut b=[0u8;128];let n=e.open_receive(server,&mut b).unwrap();got.extend_from_slice(&b[..n]);if got.len()==req.len(){break;}}
  assert_eq!(&got,req);
  // 90 s of thinking, nothing written either way.
  for _ in 0..900{now+=100;e.advance(now);while e.take_frame().is_some(){}}
  // Silence with nothing outstanding never ends a flow, with keep-alives or without.
  assert_eq!(e.open_state(server),OpenState::Open,"keep-alives {keep}");
  assert_eq!(e.open_state(client),OpenState::Open);
  // The reply, larger than one window's worth of segments, then a graceful close.
  let reply:Vec<u8>=(0..6000u32).map(|i|b'a'+(i%26) as u8).collect();
  let mut at=0;let mut back=Vec::new();
  for _ in 0..400{
   if at<reply.len(){at+=e.open_send(server,&reply[at..]).unwrap();if at==reply.len(){e.open_shutdown(server);e.open_close(server);}}
   now+=1;e.advance(now);while e.take_frame().is_some(){}
   let mut b=[0u8;1500];let n=e.open_receive(client,&mut b).unwrap();back.extend_from_slice(&b[..n]);
   if back.len()==reply.len()&&e.open_state(client)==OpenState::Closed{break;}
  }
  assert_eq!(back.len(),reply.len());assert_eq!(back,reply);
 }
}

// Data a peer never acknowledges still ends the flow after 30 s: the timeout is off only
// while nothing is outstanding.
#[test]fn unacknowledged_data_still_times_out(){
 let(mut e,mut now,_)=resolving();
 let flow=e.open_add_flow().unwrap();
 e.open_connect(flow,Address::V4(PEER_IP),9000).unwrap();
 let mut sport=0u16;let mut seq=0u32;
 for _ in 0..8{if let Some(f)=tick(&mut e,&mut now){if let Some(s)=parse(&f){if s.flags&2!=0{sport=u16::from_be_bytes(f.bytes[34..36].try_into().unwrap());seq=s.seq.wrapping_add(1);break;}}}}
 assert_ne!(sport,0);
 e.submit_frame(&tcp_for(PEER_IP,LOCAL,9000,sport,7000,seq,0x12,&[])).unwrap();
 tick(&mut e,&mut now);
 assert_eq!(e.open_state(flow),OpenState::Open);
 // 60 s of quiet with nothing outstanding: still open.
 for _ in 0..600{now+=100;e.advance(now);while e.take_frame().is_some(){}}
 assert_eq!(e.open_state(flow),OpenState::Open,"an idle flow never times out");
 // Data the peer never acknowledges: ended within the timeout and retries.
 assert_eq!(e.open_send(flow,b"hello"),Ok(5));
 for _ in 0..400{now+=100;e.advance(now);while e.take_frame().is_some(){}}
 assert_eq!(e.open_state(flow),OpenState::Closed,"unacknowledged data times out");
}

#[test]
fn site_local_source_prefers_routed_ipv4_for_global_destinations() {
    let global = [0x20; 16];
    let mut local = [0; 16];
    local[..2].copy_from_slice(&[0xfe, 0xc0]);
    let v4 = Some([192, 0, 2, 1]);
    let both = Answers { v4, v6: Some(global) };
    assert_eq!(both.ordered(Some(local), true), [v4.map(Address::V4), Some(Address::V6(global))]);
    for (source, routed) in [(global, true), (local, false)] {
        assert_eq!(both.ordered(Some(source), routed)[0], Some(Address::V6(global)));
    }
    let nearby = Answers { v4, v6: Some(local) };
    assert_eq!(nearby.ordered(Some(local), true)[0], Some(Address::V6(local)));
    let only6 = Answers { v4: None, ..both };
    assert_eq!(only6.ordered(Some(local), true).into_iter().flatten().next(), Some(Address::V6(global)));
}
