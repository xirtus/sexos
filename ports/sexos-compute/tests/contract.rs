// SPDX-License-Identifier: MIT

use sexos_compute::resource::{self as wire, Action, Method, Wire};
use sexos_compute::submit;
use sexos_compute::{
    Backend, BackendError, Device, Error, Exchange, Inventory, Placement, PointState, MAX_OBJECT,
    PAGE, VA_START,
};
use std::{cell::Cell, collections::BTreeMap, rc::Rc};

const OWNER: (u32, u32) = (7, 9);
const GUARD: u32 = 0x513b_a710;
const SENTINEL: u32 = 0xdeca_fbad;

#[derive(Default)]
struct Controls {
    requests: Cell<usize>,
    epoch: Cell<u32>,
    writes: Cell<usize>,
    lose_submit_reply: Cell<bool>,
    bad_free_reply: Cell<bool>,
    fail_second_read: Cell<bool>,
}

struct Backing {
    bytes: Vec<u8>,
    va: Option<u64>,
    placement: Placement,
}

struct FakeService {
    control: Rc<Controls>,
    context: Option<wire::Context>,
    next_context: u16,
    objects: BTreeMap<u64, Backing>,
    queue: Option<submit::Queue>,
    pending: Option<submit::Submission>,
    polls: usize,
    bound_add_one: bool,
    downloads: usize,
}

impl FakeService {
    fn new() -> (Self, Rc<Controls>) {
        let control = Rc::new(Controls::default());
        control.epoch.set(1);
        (
            Self {
                control: control.clone(),
                context: None,
                next_context: 1,
                objects: BTreeMap::new(),
                queue: None,
                pending: None,
                polls: 0,
                bound_add_one: true,
                downloads: 0,
            },
            control,
        )
    }
}

impl Backend for FakeService {
    fn inventory(&mut self) -> Result<Inventory, BackendError> {
        Ok(Inventory {
            chipset: 0x174,
            epoch: self.control.epoch.get(),
            resource_v2: true,
            bound_add_one: self.bound_add_one,
        })
    }

    fn resource(&mut self, request: Wire, bytes: Exchange<'_>) -> Result<u64, BackendError> {
        self.control.requests.set(self.control.requests.get() + 1);
        let epoch = self.control.epoch.get();
        if request.args[0] == (wire::VERSION << 32) | Method::Open as u64 {
            assert!(self.context.is_none());
            let context = wire::Context::open(OWNER, epoch, self.next_context, request).unwrap();
            self.next_context += 1;
            let token = context.token();
            self.queue = Some(submit::Queue::new(&context, OWNER, epoch).unwrap());
            self.context = Some(context);
            self.pending = None;
            self.polls = 0;
            return Ok(token);
        }
        let mut closed = false;
        let result = self
            .context
            .as_mut()
            .unwrap()
            .transact(OWNER, epoch, request, |action| {
                match action {
                    Action::Allocate {
                        handle,
                        placement,
                        bytes,
                    } => {
                        self.objects.insert(
                            handle,
                            Backing {
                                bytes: vec![0; bytes as usize],
                                va: None,
                                placement,
                            },
                        );
                    }
                    Action::Free { handle } => {
                        assert!(self.objects.remove(&handle).is_some());
                    }
                    Action::Bind { handle, va, .. } => {
                        self.objects.get_mut(&handle).unwrap().va = Some(va)
                    }
                    Action::Unbind { handle, .. } => {
                        self.objects.get_mut(&handle).unwrap().va = None
                    }
                    Action::Upload { handle, transfer } => {
                        let Exchange::Upload(bytes) = bytes else {
                            panic!("missing upload exchange")
                        };
                        assert_eq!(transfer.staging_offset, submit::TRANSFER_STAGING_OFFSET);
                        assert!(submit::transfer_clear_of_record(transfer.staging_offset, transfer.bytes));
                        assert_eq!(transfer.bytes as usize, bytes.len());
                        let start = transfer.object_offset as usize;
                        self.objects.get_mut(&handle).unwrap().bytes[start..start + bytes.len()]
                            .copy_from_slice(bytes);
                    }
                    Action::Download { handle, transfer } => {
                        let Exchange::Download(bytes) = bytes else {
                            panic!("missing download exchange")
                        };
                        assert_eq!(transfer.staging_offset, submit::TRANSFER_STAGING_OFFSET);
                        assert!(submit::transfer_clear_of_record(transfer.staging_offset, transfer.bytes));
                        assert_eq!(transfer.bytes as usize, bytes.len());
                        let start = transfer.object_offset as usize;
                        self.downloads += 1;
                        if self.control.fail_second_read.get() && self.downloads == 2 {
                            bytes.fill(0xff);
                            return Err(wire::Error::Busy);
                        }
                        bytes.copy_from_slice(
                            &self.objects[&handle].bytes[start..start + bytes.len()],
                        );
                    }
                    Action::Close => closed = true,
                }
                Ok(())
            });
        if closed {
            self.context = None;
        }
        if self.control.bad_free_reply.get()
            && request.args[0] == (wire::VERSION << 32) | Method::Free as u64
        {
            return Ok(99);
        }
        Ok(result.unwrap_or_else(|error| error as u64))
    }

    fn submit(
        &mut self,
        request: submit::Wire,
        record: &[u8; submit::MAX_RECORD_BYTES],
    ) -> Result<u64, BackendError> {
        self.control.requests.set(self.control.requests.get() + 1);
        let epoch = self.control.epoch.get();
        let result = self.queue.as_mut().unwrap().submit(
            self.context.as_ref().unwrap(),
            OWNER,
            epoch,
            request,
            record,
            |submission| {
                let page = &self.objects[&submission.binding.handle];
                assert_eq!(page.va, Some(VA_START));
                assert_eq!(page.placement, Placement::Local);
                assert_eq!(page.bytes.len(), PAGE as usize);
                let seed = read_word(&page.bytes, 0);
                let sentinel = if seed.wrapping_add(1) == SENTINEL {
                    !SENTINEL
                } else {
                    SENTINEL
                };
                assert_eq!(read_word(&page.bytes, 4), sentinel);
                assert_eq!(read_word(&page.bytes, 8), GUARD);
                assert!(page.bytes[12..].iter().all(|&byte| byte == 0));
                assert!(self.pending.replace(submission).is_none());
                Ok(())
            },
        );
        if result.is_ok() && self.control.lose_submit_reply.get() {
            return Err(BackendError::Uncertain);
        }
        Ok(result.unwrap_or_else(|error| error as u64))
    }

    fn poll(&mut self, request: submit::Wire) -> Result<u64, BackendError> {
        self.control.requests.set(self.control.requests.get() + 1);
        let epoch = self.control.epoch.get();
        let queue = self.queue.as_mut().unwrap();
        let context = self.context.as_ref().unwrap();
        let status = queue.poll(context, OWNER, epoch, request);
        if status == Ok(0) {
            self.polls += 1;
            if self.polls >= 3 {
                let launch = self.pending.take().unwrap();
                let page = &mut self.objects.get_mut(&launch.binding.handle).unwrap().bytes;
                let output = read_word(page, 0).wrapping_add(1);
                page[4..8].copy_from_slice(&output.to_le_bytes());
                self.control.writes.set(self.control.writes.get() + 1);
                queue
                    .complete(OWNER, epoch, launch.token, launch.point, true)
                    .unwrap();
                return Ok(queue.poll(context, OWNER, epoch, request).unwrap());
            }
        }
        Ok(status.unwrap_or_else(|error| error as u64))
    }
}

fn read_word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn fixture_page(seed: u32) -> [u8; PAGE as usize] {
    let sentinel = if seed.wrapping_add(1) == SENTINEL {
        !SENTINEL
    } else {
        SENTINEL
    };
    let mut bytes = [0; PAGE as usize];
    bytes[0..4].copy_from_slice(&seed.to_le_bytes());
    bytes[4..8].copy_from_slice(&sentinel.to_le_bytes());
    bytes[8..12].copy_from_slice(&GUARD.to_le_bytes());
    bytes
}

#[test]
fn runs_one_context_bound_add_one_and_retires_every_allocation() {
    let (mut backend, control) = FakeService::new();
    let device = Device::discover(&mut backend).unwrap();
    let mut ctx = device.open(&mut backend).unwrap();
    let data = ctx.allocate(PAGE, Placement::Local).unwrap();
    let other = ctx.allocate(2 * PAGE, Placement::Gart).unwrap();
    assert_eq!(ctx.bind(data, VA_START + 1), Err(Error::Invalid));
    ctx.bind(data, VA_START).unwrap();
    assert_eq!(ctx.bind(other, VA_START), Err(Error::Busy));
    ctx.bind(other, VA_START + PAGE).unwrap();

    let seed = u32::MAX;
    let input = fixture_page(seed);
    let traffic = [0x86; PAGE as usize + 17];
    ctx.copy_h2d(data, 0, &input).unwrap();
    ctx.copy_h2d(other, 11, &traffic).unwrap();
    let mut roundtrip = [0; PAGE as usize + 17];
    ctx.copy_d2h(other, 11, &mut roundtrip).unwrap();
    assert_eq!(roundtrip, traffic);
    assert_eq!(ctx.launch_add_one(other), Err(Error::Invalid));
    let fence = ctx.launch_add_one(data).unwrap();
    assert_eq!(fence.point(), 1);
    assert_eq!(control.writes.get(), 0);
    assert_eq!(ctx.poll(fence), Ok(PointState::Pending));
    assert_eq!(control.writes.get(), 0);
    let before = control.requests.get();
    assert_eq!(ctx.copy_d2h(data, 0, &mut roundtrip[..4]), Err(Error::Busy));
    assert_eq!(ctx.unbind(data), Err(Error::Busy));
    assert_eq!(ctx.free(data), Err(Error::Busy));
    assert_eq!(ctx.close(), Err(Error::Busy));
    assert_eq!(control.requests.get(), before);
    assert_eq!(ctx.synchronize(fence, 1), Err(Error::Timeout));
    assert_eq!(control.writes.get(), 0);
    ctx.synchronize(fence, 1).unwrap();
    assert_eq!(control.writes.get(), 1);
    assert_eq!(ctx.poll(fence), Ok(PointState::Complete));
    let mut readback = [0; PAGE as usize];
    ctx.copy_d2h(data, 0, &mut readback).unwrap();
    let mut expected = input;
    expected[4..8].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(readback, expected);
    assert_eq!(ctx.launch_add_one(data), Err(Error::Busy));

    ctx.unbind(data).unwrap();
    ctx.free(data).unwrap();
    ctx.unbind(other).unwrap();
    ctx.free(other).unwrap();
    ctx.close().unwrap();
    assert_eq!(ctx.poll(fence), Err(Error::Stale));
    drop(ctx);

    let mut next = device.open(&mut backend).unwrap();
    let new_data = next.allocate(PAGE, Placement::Local).unwrap();
    assert_ne!(new_data, data);
    assert_eq!(next.copy_h2d(data, 0, &input), Err(Error::Stale));
    assert_eq!(next.poll(fence), Err(Error::Stale));
}

#[test]
fn validates_limits_and_keeps_a_failed_chunk_out_of_the_caller_buffer() {
    let (mut backend, control) = FakeService::new();
    let device = Device::discover(&mut backend).unwrap();
    let mut ctx = device.open(&mut backend).unwrap();
    assert_eq!(
        ctx.allocate(MAX_OBJECT + PAGE, Placement::Local),
        Err(Error::Invalid)
    );
    let a = ctx.allocate(MAX_OBJECT, Placement::Local).unwrap();
    assert_eq!(ctx.allocate(MAX_OBJECT, Placement::Local), Err(Error::Busy));
    let mut extra = Vec::new();
    for _ in 0..5 {
        extra.push(ctx.allocate(PAGE, Placement::Gart).unwrap());
    }
    assert_eq!(ctx.allocate(PAGE, Placement::Local), Err(Error::Busy));
    assert_eq!(ctx.copy_h2d(a, u64::MAX, &[1, 2]), Err(Error::Invalid));
    assert_eq!(
        ctx.copy_h2d(a, MAX_OBJECT - 1, &[1, 2]),
        Err(Error::Invalid)
    );

    let data = [0x5a; PAGE as usize + 1];
    ctx.copy_h2d(a, 0, &data).unwrap();
    control.fail_second_read.set(true);
    let mut dest = [7; PAGE as usize + 1];
    assert_eq!(ctx.copy_d2h(a, 0, &mut dest), Err(Error::Busy));
    assert_eq!(&dest[..submit::TRANSFER_CHUNK_BYTES], &data[..submit::TRANSFER_CHUNK_BYTES]);
    assert!(dest[submit::TRANSFER_CHUNK_BYTES..].iter().all(|&byte| byte == 7));
}

#[test]
fn refuses_unqualified_inventory_and_never_replays_uncertain_requests() {
    let (mut backend, control) = FakeService::new();
    backend.bound_add_one = false;
    assert_eq!(Device::discover(&mut backend), Err(Error::Unsupported));
    assert_eq!(control.requests.get(), 0);
    backend.bound_add_one = true;
    let device = Device::discover(&mut backend).unwrap();
    let mut ctx = device.open(&mut backend).unwrap();
    let data = ctx.allocate(PAGE, Placement::Local).unwrap();
    ctx.bind(data, VA_START).unwrap();
    ctx.copy_h2d(data, 0, &fixture_page(17)).unwrap();
    control.lose_submit_reply.set(true);
    assert_eq!(ctx.launch_add_one(data), Err(Error::Lost));
    let before = control.requests.get();
    assert_eq!(ctx.launch_add_one(data), Err(Error::Lost));
    assert_eq!(ctx.unbind(data), Err(Error::Lost));
    assert_eq!(ctx.close(), Err(Error::Lost));
    assert_eq!(control.requests.get(), before);
}

#[test]
fn quarantines_stale_epochs_and_malformed_success_replies() {
    let (mut backend, control) = FakeService::new();
    let mut ctx = Device::discover(&mut backend)
        .unwrap()
        .open(&mut backend)
        .unwrap();
    let object = ctx.allocate(PAGE, Placement::Local).unwrap();
    control.epoch.set(2);
    let before = control.requests.get();
    assert_eq!(ctx.free(object), Err(Error::Lost));
    assert_eq!(control.requests.get(), before);

    let (mut backend, control) = FakeService::new();
    let mut ctx = Device::discover(&mut backend)
        .unwrap()
        .open(&mut backend)
        .unwrap();
    let object = ctx.allocate(PAGE, Placement::Local).unwrap();
    control.bad_free_reply.set(true);
    assert_eq!(ctx.free(object), Err(Error::Protocol));
    assert_eq!(ctx.free(object), Err(Error::Lost));
    assert_eq!(ctx.close(), Err(Error::Lost));
}
