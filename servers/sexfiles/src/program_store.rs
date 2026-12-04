//! Reads a named program from the disk store into the BOOT image region. Only
//! Shell asks, and the kernel checks whatever arrives; a hash here catches bad disks.
use crate::backends::diskfs::DiskFs;
use sex_pdx::memory_region::{QUERY_VIEW, READ, WRITE};
use sex_pdx::program_store as store;
const BLOCK_BYTES: usize = sex_pdx::BLOCK_MAX_XFER as usize;
fn read(lba: u64, bytes: u64, out: &mut [u8], buf_va: u64) -> Result<(), u32> {
    if DiskFs::diskfs_block_read(lba * store::SECTOR as u64, bytes, sex_pdx::SLOT_BUF_LEND) != 0 { return Err(store::IO); }
    let view = unsafe { core::slice::from_raw_parts(buf_va as *const u8, bytes as usize) };
    out[..bytes as usize].copy_from_slice(view);
    Ok(())
}
static mut DIRECTORY: [u8; store::SECTOR * store::MAX_DIRECTORY_SECTORS] = [0; store::SECTOR * store::MAX_DIRECTORY_SECTORS];
/// The store program the image region was last filled with: (name, len, hash). Only a
/// hint: a later load of the same entry re-hashes the region and reads the disk again
/// unless it still hashes to the directory's value, so nothing else that wrote the
/// region (a ticket, `/bin`, media, another image job) can be passed off as this program.
static mut LAST_IMAGE: Option<([u64; 2], u32, u64)> = None;
/// `requester`: the program Shell starts a ticket for, 0 for Spindle.
/// The system terminal (apps/term, `/bin/spindle`): see `try_load`.
const TERMINAL: &[u8] = b"spindle";
pub fn load(name: [u64; 2], requester: u32) -> u64 {
    // A run with arguments arrives as a ticket for `/bin/NAME`; without that file it is
    // the store's program NAME, still with its arguments.
    match try_load(name, true, requester) {
        Ok((len, true)) => store::loaded_with_network(len),
        Ok((len, false)) => store::loaded(len),
        Err(error) => {
            crate::fs_service::load_failed();
            store::failed(error)
        }
    }
}
/// Image bytes only: never consume an unrelated prepared ticket or loaded latch.
pub fn load_unbound(name:[u64;2])->u64 {
    match try_load(name,false,0) { Ok((len,_))=>store::loaded(len),Err(error)=>store::failed(error) }
}
fn try_load(mut name: [u64; 2], remember:bool, requester: u32) -> Result<(u32, bool), u32> {
    let _writer = crate::restricted_image::writer().ok_or(store::IMAGE_BUSY)?;
    // Whatever happens below, the region stops holding the remembered program unless the
    // disk store path proves it again.
    let last = unsafe { core::ptr::replace(core::ptr::addr_of_mut!(LAST_IMAGE), None) };
    if !remember && name[0]==store::TICKET { return Err(store::NOT_FOUND); }
    // The region is as large as BOOT made it for this machine (store::image_bytes).
    let room = sex_pdx::memory_region_info(store::IMAGE_SLOT_FILES).map_err(|_| store::IO)?.length;
    let view = sex_pdx::memory_region_view(store::IMAGE_SLOT_FILES, 0, room, QUERY_VIEW | READ | WRITE).map_err(|_| store::IO)?;
    let image = unsafe { core::slice::from_raw_parts_mut(view.virtual_address as *mut u8, room as usize) };
    // A ticket names a path Spindle prepared. A bare name tries the program directory.
    // Shell asks by bare name only for the person's own launches (Spotlight, the Control
    // Hub, the SilkBar): the system terminal opened that way may start programs, as one
    // opened with Spindle's `spindle` command does. Programs' runs come as tickets.
    let terminal = remember && name[0] != store::TICKET && Some(name) == store::pack_name(TERMINAL);
    let (found, store_name) = if name[0] == store::TICKET {
        crate::fs_service::read_ticket(name[1], requester, image)
    } else {
        let (a, b) = (name[0].to_le_bytes(), name[1].to_le_bytes());
        let mut bytes = [0u8; store::NAME_BYTES];
        bytes[..8].copy_from_slice(&a);
        bytes[8..].copy_from_slice(&b);
        let len = bytes.iter().position(|b| *b == 0).unwrap_or(store::NAME_BYTES);
        let found = if remember { crate::fs_service::read_named(&bytes[..len], image) }
            else { crate::fs_service::read_named_unbound(&bytes[..len], image) };
        (found, Some(name))
    };
    let own_stream_tube = remember && requester == 0 && store_name == store::pack_name(store::STREAM_TUBE);
    let stream_tube_network = |image: &[u8], len: u32| {
        own_stream_tube && crate::fs_service::stream_tube_network(&image[..len as usize])
    };
    match found {
        crate::fs_service::Program::Loaded(len) => {
            if terminal { crate::fs_service::grant_terminal_launch(); }
            return Ok((len, stream_tube_network(image, len)));
        }
        crate::fs_service::Program::Failed(error) => return Err(error),
        crate::fs_service::Program::Absent if name[0] == store::TICKET => match store_name {
            Some(packed) => name = packed,
            None => return Err(store::NOT_FOUND),
        },
        crate::fs_service::Program::Absent => {}
    }
    match try_load_from_disk_store(name, remember, image, last) {
        Ok(len) => {
            if terminal { crate::fs_service::grant_terminal_launch(); }
            Ok((len, stream_tube_network(image, len)))
        }
        Err(err) if matches!(err, store::NOT_FOUND | store::IO) => {
            // Live USB / removable media fallback: search mounted `/media/<vol>/programs/<name>`.
            let (a, b) = (name[0].to_le_bytes(), name[1].to_le_bytes());
            let mut bytes = [0u8; store::NAME_BYTES];
            bytes[..8].copy_from_slice(&a); bytes[8..].copy_from_slice(&b);
            let len = bytes.iter().position(|b| *b == 0).unwrap_or(store::NAME_BYTES);
            match crate::fs_service::read_media_program(&bytes[..len], image, remember) {
                crate::fs_service::Program::Loaded(sz) => Ok((sz, false)),
                crate::fs_service::Program::Failed(code) => Err(code),
                crate::fs_service::Program::Absent => Err(err),
            }
        }
        Err(err) => Err(err),
    }
}

fn try_load_from_disk_store(name: [u64; 2], remember: bool, image: &mut [u8], last: Option<([u64; 2], u32, u64)>) -> Result<u32, u32> {
    let buf_va = crate::vfs::diskfs_bridge_get_buf_va();
    if buf_va == 0 || buf_va == u64::MAX { return Err(store::IO); }
    // The directory: its first sector says how many follow.
    let directory = unsafe { &mut *core::ptr::addr_of_mut!(DIRECTORY) };
    read(store::DIRECTORY_LBA, store::SECTOR as u64, &mut directory[..store::SECTOR], buf_va)?;
    let sectors = store::directory_sectors(&directory[..store::SECTOR]).ok_or(store::NOT_FOUND)?;
    let mut have = 1;
    while have < sectors {
        let take = (sectors - have).min(BLOCK_BYTES / store::SECTOR);
        let at = have * store::SECTOR;
        let mut block = [0u8; BLOCK_BYTES];
        read(store::DIRECTORY_LBA + have as u64, (take * store::SECTOR) as u64, &mut block, buf_va)?;
        directory[at..at + take * store::SECTOR].copy_from_slice(&block[..take * store::SECTOR]);
        have += take;
    }
    let entry = store::find(&directory[..sectors * store::SECTOR], name).ok_or(store::NOT_FOUND)?;
    if entry.len == 0 || entry.len as usize > image.len() { return Err(store::TOO_LARGE); }
    if entry.lba < store::DIRECTORY_LBA + sectors as u64 { return Err(store::CORRUPT); }
    let len = entry.len as usize;
    // The same program again (closed and opened, a second window): when the region still
    // hashes to the directory's value it already holds exactly these bytes.
    if last == Some((name, entry.len, entry.hash)) && store::fnv(&image[..len]) == entry.hash {
        unsafe { LAST_IMAGE = last; }
        sex_pdx::serial_record!("[files.program.read] bytes={} lba={} kept=1", len, entry.lba);
        remember_store_name(name, remember);
        return Ok(entry.len);
    }
    // One command per shared-buffer run (up to 128 KiB), copied straight into the image:
    // a page at a time, a 26 MiB program cost 6,600 drive round trips.
    let run = (crate::vfs::diskfs_bridge_buf_len() as usize & !(store::SECTOR - 1)).max(BLOCK_BYTES);
    let (mut lba, mut done) = (entry.lba, 0usize);
    while done < len {
        // The drive transfers whole sectors; the last one may be only partly the file's.
        let bytes = (len - done).next_multiple_of(store::SECTOR).min(run);
        if DiskFs::diskfs_block_read(lba * store::SECTOR as u64, bytes as u64, sex_pdx::SLOT_BUF_LEND) != 0 { return Err(store::IO); }
        let used = (len - done).min(bytes);
        image[done..done + used].copy_from_slice(unsafe { core::slice::from_raw_parts(buf_va as *const u8, used) });
        done += used;
        lba += (bytes / store::SECTOR) as u64;
    }
    if store::fnv(&image[..len]) != entry.hash {
        sex_pdx::serial_record!("[files.program.corrupt] bytes={}", len);
        return Err(store::CORRUPT);
    }
    unsafe { LAST_IMAGE = Some((name, entry.len, entry.hash)); }
    sex_pdx::serial_record!("[files.program.read] bytes={} lba={}", len, entry.lba);
    remember_store_name(name, remember);
    Ok(entry.len)
}
fn remember_store_name(name: [u64; 2], remember: bool) {
    let packed = [name[0].to_le_bytes(), name[1].to_le_bytes()].concat();
    if remember { crate::fs_service::loaded_from_store(&packed[..packed.iter().position(|b| *b == 0).unwrap_or(store::NAME_BYTES)]); }
}
