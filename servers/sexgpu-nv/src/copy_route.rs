// SPDX-License-Identifier: GPL-3.0-only
use sex_gpu_nv::{chip::Chip, fifo::CopyRoute, rm::{Session, StaticInfo}, Error};
use sex_pdx::{nvidia_gpu as n, serial_record as log};
use super::{Bar0, vtd_guard::GuardClock};

pub(super) fn select_route(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut GuardClock,
    info: &StaticInfo, chip: Chip, requested: Option<u8>, label: &str,
) -> Result<Option<CopyRoute>, Error> {
    let mut routes = [const { None::<CopyRoute> }; n::COPY_ENGINE_COUNT as usize];
    let mut base = 0;
    loop {
        let page = session.fifo_devices(bar0, clock, info, base)?;
        for route in page.copy_routes() {
            let index = route.index as usize;
            if routes[index].is_some() || routes.iter().flatten().any(|other| {
                other.descriptor == route.descriptor
                    || (other.runlist == route.runlist) != (other.runlist_base == route.runlist_base)
            }) {
                return Err(Error::Gsp("conflicting R535 copy route identity"));
            }
            routes[index] = Some(route);
        }
        let Some(next) = page.next_base() else { break };
        base = next;
    }
    for route in routes.into_iter().flatten()
        .filter(|route| requested.is_none_or(|index| route.index == u32::from(index)))
    {
        let caps = match session.physical_copy_caps(bar0, clock, info, &route) {
            Ok(caps) => caps,
            Err(Error::Rm { status, .. }) => {
                log!("{} ce={} unavailable rm_status={:#x}", label, route.index, status);
                continue;
            }
            Err(error) => return Err(error),
        };
        if caps.supports_async_sysmem_copy() && route.ga104_geometry(bar0, chip).is_ok() {
            return Ok(Some(route)); // Automatic selection prefers the lowest qualified CE.
        }
    }
    Ok(None)
}
