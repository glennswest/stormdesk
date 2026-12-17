//! Requests Smithay 0.7.0 would panic on, refused before they reach it (#59).
//!
//! Two protocol requests a client can send panic Smithay 0.7.0's handlers, which would end the
//! session for every client:
//!
//! - `wl_shm_pool.resize` to a size of 0 or less: the handler posts the protocol error, then goes
//!   on and unwraps the size as a non-zero one.
//! - `wl_subsurface.place_above` (or `place_below`) naming the subsurface itself as the sibling:
//!   the reorder inserts it one past the end of its parent's list when it is the topmost.
//!
//! The protocol makes both an error (`wl_shm.invalid_fd` for the size; `wl_subsurface.bad_surface`
//! for a sibling that is neither a sibling nor the parent), so this module posts that error and
//! does not hand the request on. Every other request of these two interfaces goes to Smithay
//! unchanged. Smithay's own fixes for both land after 0.7.0; when a release with them is taken,
//! this module can go.
#![forbid(unsafe_code)]

use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_shm_pool::{self, WlShmPool};
use smithay::reexports::wayland_server::protocol::wl_subsurface::{self, WlSubsurface};
use smithay::reexports::wayland_server::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_region, wl_shm, wl_subcompositor, wl_surface,
};
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, Resource, delegate_dispatch,
    delegate_global_dispatch,
};
use smithay::wayland::compositor::{
    CompositorState, RegionUserData, SubsurfaceUserData, SurfaceUserData,
};
use smithay::wayland::shm::{ShmBufferUserData, ShmPoolUserData, ShmState};

use crate::state::State;

/// Whether a pool request is one Smithay 0.7.0 panics on.
fn bad_resize(request: &wl_shm_pool::Request) -> bool {
    matches!(request, wl_shm_pool::Request::Resize { size } if *size <= 0)
}

impl Dispatch<WlShmPool, ShmPoolUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        pool: &WlShmPool,
        request: wl_shm_pool::Request,
        data: &ShmPoolUserData,
        dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if bad_resize(&request) {
            pool.post_error(wl_shm::Error::InvalidFd, "invalid wl_shm_pool size");
            return;
        }
        <ShmState as Dispatch<WlShmPool, ShmPoolUserData, Self>>::request(
            state, client, pool, request, data, dh, data_init,
        );
    }

    fn destroyed(state: &mut Self, client: ClientId, pool: &WlShmPool, data: &ShmPoolUserData) {
        <ShmState as Dispatch<WlShmPool, ShmPoolUserData, Self>>::destroyed(
            state, client, pool, data,
        );
    }
}

impl Dispatch<WlSubsurface, SubsurfaceUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        subsurface: &WlSubsurface,
        request: wl_subsurface::Request,
        data: &SubsurfaceUserData,
        dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let sibling = match &request {
            wl_subsurface::Request::PlaceAbove { sibling }
            | wl_subsurface::Request::PlaceBelow { sibling } => Some(sibling),
            _ => None,
        };
        if sibling.is_some_and(|s| s.id() == data.surface().id()) {
            subsurface.post_error(
                wl_subsurface::Error::BadSurface,
                "a subsurface cannot be placed relative to itself",
            );
            return;
        }
        <CompositorState as Dispatch<WlSubsurface, SubsurfaceUserData, Self>>::request(
            state, client, subsurface, request, data, dh, data_init,
        );
    }

    fn destroyed(
        state: &mut Self,
        client: ClientId,
        subsurface: &WlSubsurface,
        data: &SubsurfaceUserData,
    ) {
        <CompositorState as Dispatch<WlSubsurface, SubsurfaceUserData, Self>>::destroyed(
            state, client, subsurface, data,
        );
    }
}

// The rest of what `delegate_shm!` and `delegate_compositor!` would delegate, unchanged.
delegate_global_dispatch!(State: [wl_shm::WlShm: ()] => ShmState);
delegate_dispatch!(State: [wl_shm::WlShm: ()] => ShmState);
delegate_dispatch!(State: [wl_buffer::WlBuffer: ShmBufferUserData] => ShmState);

delegate_global_dispatch!(State: [wl_compositor::WlCompositor: ()] => CompositorState);
delegate_global_dispatch!(State: [wl_subcompositor::WlSubcompositor: ()] => CompositorState);
delegate_dispatch!(State: [wl_compositor::WlCompositor: ()] => CompositorState);
delegate_dispatch!(State: [wl_surface::WlSurface: SurfaceUserData] => CompositorState);
delegate_dispatch!(State: [wl_region::WlRegion: RegionUserData] => CompositorState);
delegate_dispatch!(State: [wl_callback::WlCallback: ()] => CompositorState);
delegate_dispatch!(State: [wl_subcompositor::WlSubcompositor: ()] => CompositorState);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_non_positive_resizes_are_refused() {
        assert!(bad_resize(&wl_shm_pool::Request::Resize { size: 0 }));
        assert!(bad_resize(&wl_shm_pool::Request::Resize { size: -4096 }));
        assert!(!bad_resize(&wl_shm_pool::Request::Resize { size: 4096 }));
    }
}
