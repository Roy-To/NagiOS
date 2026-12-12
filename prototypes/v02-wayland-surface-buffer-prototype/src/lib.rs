//! Host-only model of a Smithay per-WlSurface buffer pair.
//!
//! A product caller must supply SurfaceOwnerBinding from the existing trusted
//! C2 Desktop composition after C1 Session and exact C3 process validation.
//! Nothing in this prototype authenticates a Wayland client or creates a C1
//! Session. The RGBA commit method models an already-authorized surface commit;
//! it is not a new app wire protocol or a product entry point.

use std::sync::Arc;
#[cfg(feature = "smithay-integration")]
use std::sync::Mutex;

use nagi_desktop_surface_contract::{
    SurfaceLeaseState, SurfaceOwnerBinding, BYTES_PER_PIXEL, MAX_FRAME_BYTES, MAX_SURFACE_HEIGHT,
    MAX_SURFACE_WIDTH,
};
#[cfg(feature = "smithay-integration")]
use smithay::reexports::wayland_server::protocol::{
    wl_buffer::WlBuffer, wl_shm::Format as ShmFormat, wl_surface::WlSurface,
};
#[cfg(feature = "smithay-integration")]
use smithay::wayland::compositor::{
    add_post_commit_hook, with_states, BufferAssignment, HookId, SurfaceAttributes,
};
#[cfg(feature = "smithay-integration")]
use smithay::wayland::shm::{with_buffer_contents, BufferData};

/// A committed CPU RGBA8 snapshot for one C2 surface generation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SurfaceBuffer {
    pub frame_id: u64,
    pub width: u16,
    pub height: u16,
    pub pixels: Arc<[u8]>,
}

/// A host-side per-surface buffer slot stored in Smithay's WlSurface data map.
///
/// The C2 owner binding is retained in full so a reused Wayland object cannot
/// adopt an older Session, process generation, or C2 surface generation.
#[derive(Debug)]
pub struct SurfaceBufferSlot {
    owner: SurfaceOwnerBinding,
    max_width: u16,
    max_height: u16,
    lifecycle: SurfaceLeaseState,
    last_frame_id: u64,
    front: Option<SurfaceBuffer>,
    back: Option<SurfaceBuffer>,
    quarantined: Vec<SurfaceBuffer>,
    #[cfg(feature = "smithay-integration")]
    commit_hook: std::sync::Weak<()>,
}

impl SurfaceBufferSlot {
    pub fn new(
        owner: SurfaceOwnerBinding,
        max_width: u16,
        max_height: u16,
    ) -> Result<Self, SurfaceBufferError> {
        validate_dimensions(max_width, max_height, MAX_SURFACE_WIDTH, MAX_SURFACE_HEIGHT)?;
        Ok(Self {
            owner,
            max_width,
            max_height,
            lifecycle: SurfaceLeaseState::Active,
            last_frame_id: 0,
            front: None,
            back: None,
            quarantined: Vec::new(),
            #[cfg(feature = "smithay-integration")]
            commit_hook: std::sync::Weak::new(),
        })
    }

    pub const fn lifecycle(&self) -> SurfaceLeaseState {
        self.lifecycle
    }

    /// Expose only the active front buffer. A revoked surface is never visible.
    pub fn front_buffer(&self) -> Option<&SurfaceBuffer> {
        (self.lifecycle == SurfaceLeaseState::Active)
            .then_some(self.front.as_ref())
            .flatten()
    }

    /// Return the inactive slot for tests and host-only diagnostics.
    pub fn back_buffer(&self) -> Option<&SurfaceBuffer> {
        (self.lifecycle == SurfaceLeaseState::Active)
            .then_some(self.back.as_ref())
            .flatten()
    }

    /// Accept a buffer only after the trusted Desktop caller has associated
    /// this commit with the retained owner. App-provided identity is not used.
    pub fn commit_rgba(
        &mut self,
        authenticated_owner: &SurfaceOwnerBinding,
        frame_id: u64,
        width: u16,
        height: u16,
        pixels: &[u8],
    ) -> Result<(), SurfaceBufferError> {
        self.ensure_active()?;
        if authenticated_owner != &self.owner {
            return Err(SurfaceBufferError::UnauthorizedOwner);
        }
        if frame_id == 0 || frame_id <= self.last_frame_id {
            return Err(SurfaceBufferError::FrameSequenceNotIncreasing);
        }
        validate_dimensions(width, height, self.max_width, self.max_height)?;
        let expected_len = expected_rgba_bytes(width, height)?;
        if pixels.len() != expected_len {
            return Err(SurfaceBufferError::InvalidPixelLength);
        }

        self.back = Some(SurfaceBuffer {
            frame_id,
            width,
            height,
            pixels: Arc::from(pixels),
        });
        std::mem::swap(&mut self.front, &mut self.back);
        self.last_frame_id = frame_id;
        Ok(())
    }

    /// Import an already-committed mandatory Wayland SHM format into this
    /// owner's CPU snapshot slot. The caller remains responsible for handling
    /// the Wayland buffer release event before allowing the client to reuse it.
    #[cfg(feature = "smithay-integration")]
    pub fn commit_wl_shm_buffer(
        &mut self,
        authenticated_owner: &SurfaceOwnerBinding,
        buffer: &WlBuffer,
    ) -> Result<(), SurfaceBufferError> {
        self.ensure_active()?;
        if authenticated_owner != &self.owner {
            return Err(SurfaceBufferError::UnauthorizedOwner);
        }
        let frame_id = self
            .last_frame_id
            .checked_add(1)
            .ok_or(SurfaceBufferError::FrameSequenceExhausted)?;
        let max_width = self.max_width;
        let max_height = self.max_height;
        let (width, height, pixels) = with_buffer_contents(buffer, |ptr, len, data| {
            copy_wl_shm_rgba(ptr, len, data, max_width, max_height)
        })
        .map_err(|_| SurfaceBufferError::ShmBufferUnavailable)??;

        self.commit_rgba(authenticated_owner, frame_id, width, height, &pixels)
    }

    /// Apply the current buffer assignment from a committed WlSurface.
    ///
    /// Call this from a Smithay post-commit hook, after `SurfaceAttributes`
    /// becomes current and before the normal `CompositorHandler::commit` runs.
    /// The normal handler must still call Smithay's
    /// `on_commit_buffer_handler` first. This method copies bytes only; it does
    /// not send `wl_buffer.release` or retain the WlBuffer. Smithay remains the
    /// release owner through its renderer buffer state.
    #[cfg(feature = "smithay-integration")]
    pub fn commit_wl_surface_state(
        &mut self,
        surface: &WlSurface,
        authenticated_owner: &SurfaceOwnerBinding,
    ) -> Result<SurfaceCommitOutcome, SurfaceBufferError> {
        self.ensure_active()?;
        if authenticated_owner != &self.owner {
            return Err(SurfaceBufferError::UnauthorizedOwner);
        }

        enum CurrentBufferAssignment {
            Unchanged,
            Removed,
            New(WlBuffer),
        }

        let assignment = with_states(surface, |states| {
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            match attributes.current().buffer.as_ref() {
                None => CurrentBufferAssignment::Unchanged,
                Some(BufferAssignment::Removed) => CurrentBufferAssignment::Removed,
                Some(BufferAssignment::NewBuffer(buffer)) => {
                    CurrentBufferAssignment::New(buffer.clone())
                }
            }
        });

        match assignment {
            CurrentBufferAssignment::Unchanged => Ok(SurfaceCommitOutcome::Unchanged),
            CurrentBufferAssignment::Removed => {
                self.front = None;
                self.back = None;
                Ok(SurfaceCommitOutcome::Detached)
            }
            CurrentBufferAssignment::New(buffer) => {
                self.commit_wl_shm_buffer(authenticated_owner, &buffer)?;
                Ok(SurfaceCommitOutcome::Imported)
            }
        }
    }

    /// Hide both buffers and keep them quarantined until the exact retained C3
    /// owner has been reaped and confirmed by the caller.
    pub fn revoke(&mut self) -> Result<(), SurfaceBufferError> {
        self.ensure_active()?;
        self.lifecycle = SurfaceLeaseState::RevokedAwaitingExactReap;
        if let Some(buffer) = self.front.take() {
            self.quarantined.push(buffer);
        }
        if let Some(buffer) = self.back.take() {
            self.quarantined.push(buffer);
        }
        Ok(())
    }

    /// Release quarantined buffers only for the same complete C2 owner binding.
    pub fn confirm_exact_reap(
        &mut self,
        reaped_owner: &SurfaceOwnerBinding,
    ) -> Result<(), SurfaceBufferError> {
        if reaped_owner != &self.owner {
            return Err(SurfaceBufferError::ReapDoesNotMatchOwner);
        }
        if self.lifecycle != SurfaceLeaseState::RevokedAwaitingExactReap {
            return Err(SurfaceBufferError::InvalidLifecycleTransition);
        }
        self.quarantined.clear();
        self.lifecycle = SurfaceLeaseState::Retired;
        Ok(())
    }

    fn ensure_active(&self) -> Result<(), SurfaceBufferError> {
        if self.lifecycle == SurfaceLeaseState::Active {
            Ok(())
        } else {
            Err(SurfaceBufferError::Revoked)
        }
    }

    #[cfg(feature = "smithay-integration")]
    fn matches_assignment(
        &self,
        owner: &SurfaceOwnerBinding,
        max_width: u16,
        max_height: u16,
    ) -> bool {
        &self.owner == owner && self.max_width == max_width && self.max_height == max_height
    }
}

/// Errors from this host-only adapter. They do not define a product wire error.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SurfaceBufferError {
    InvalidDimensions,
    FrameTooLarge,
    InvalidPixelLength,
    FrameSequenceNotIncreasing,
    UnauthorizedOwner,
    Revoked,
    InvalidLifecycleTransition,
    ReapDoesNotMatchOwner,
    SurfaceAssignmentMismatch,
    StatePoisoned,
    #[cfg(feature = "smithay-integration")]
    SurfaceSlotNotAttached,
    #[cfg(feature = "smithay-integration")]
    CommitHookAlreadyRegistered,
    #[cfg(feature = "smithay-integration")]
    ShmBufferUnavailable,
    #[cfg(feature = "smithay-integration")]
    UnsupportedShmFormat,
    #[cfg(feature = "smithay-integration")]
    InvalidShmBuffer,
    #[cfg(feature = "smithay-integration")]
    FrameSequenceExhausted,
}

/// Result of applying the current Smithay surface buffer assignment.
#[cfg(feature = "smithay-integration")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SurfaceCommitOutcome {
    Unchanged,
    Detached,
    Imported,
}

/// Register a single importer for this WlSurface in Smithay's post-commit phase.
/// A second registration is rejected until the previous hook is removed.
///
/// The surface must already have a slot from [`attach_to_wl_surface`], and
/// `D` must be the compositor state type used to create Smithay's
/// `CompositorState`. Keep the returned hook ID and remove it with
/// `remove_post_commit_hook` when revoking the surface. The normal compositor
/// commit callback must still call Smithay's `on_commit_buffer_handler` first;
/// that handler remains the owner of `wl_buffer.release`.
#[cfg(feature = "smithay-integration")]
pub fn register_wl_surface_commit_hook<D, F>(
    surface: &WlSurface,
    authenticated_owner: SurfaceOwnerBinding,
    on_commit: F,
) -> Result<HookId, SurfaceBufferError>
where
    D: 'static,
    F: Fn(Result<SurfaceCommitOutcome, SurfaceBufferError>) + Send + Sync + 'static,
{
    let slot = with_states(surface, |states| {
        states
            .data_map
            .get::<Arc<Mutex<SurfaceBufferSlot>>>()
            .cloned()
    })
    .ok_or(SurfaceBufferError::SurfaceSlotNotAttached)?;
    let registration = Arc::new(());
    {
        let mut slot = slot.lock().map_err(|_| SurfaceBufferError::StatePoisoned)?;
        slot.ensure_active()?;
        if slot.owner != authenticated_owner {
            return Err(SurfaceBufferError::UnauthorizedOwner);
        }
        if slot.commit_hook.upgrade().is_some() {
            return Err(SurfaceBufferError::CommitHookAlreadyRegistered);
        }
        slot.commit_hook = Arc::downgrade(&registration);
    }

    Ok(add_post_commit_hook::<D, _>(
        surface,
        move |_state, _display, surface| {
            // Smithay drops this token with the hook, including any in-flight calls.
            let _keep_alive = &registration;
            let result = slot
                .lock()
                .map_err(|_| SurfaceBufferError::StatePoisoned)
                .and_then(|mut slot| slot.commit_wl_surface_state(surface, &authenticated_owner));
            on_commit(result);
        },
    ))
}

/// Copy a bounded, already-managed wl_shm buffer while Smithay keeps the pool
/// mapping alive. Do not create a slice from `ptr`: the shared memory can be
/// changed by the client while this callback runs.
#[cfg(feature = "smithay-integration")]
fn copy_wl_shm_rgba(
    ptr: *const u8,
    pool_len: usize,
    data: BufferData,
    max_width: u16,
    max_height: u16,
) -> Result<(u16, u16, Vec<u8>), SurfaceBufferError> {
    let width = u16::try_from(data.width).map_err(|_| SurfaceBufferError::InvalidShmBuffer)?;
    let height = u16::try_from(data.height).map_err(|_| SurfaceBufferError::InvalidShmBuffer)?;
    validate_dimensions(width, height, max_width, max_height)?;
    if !matches!(data.format, ShmFormat::Argb8888 | ShmFormat::Xrgb8888) {
        return Err(SurfaceBufferError::UnsupportedShmFormat);
    }

    let row_bytes = usize::from(width)
        .checked_mul(4)
        .ok_or(SurfaceBufferError::InvalidShmBuffer)?;
    let stride = usize::try_from(data.stride).map_err(|_| SurfaceBufferError::InvalidShmBuffer)?;
    let offset = usize::try_from(data.offset).map_err(|_| SurfaceBufferError::InvalidShmBuffer)?;
    if stride < row_bytes {
        return Err(SurfaceBufferError::InvalidShmBuffer);
    }
    let final_row_start = usize::from(height - 1)
        .checked_mul(stride)
        .and_then(|row_offset| offset.checked_add(row_offset))
        .ok_or(SurfaceBufferError::InvalidShmBuffer)?;
    let required_pool_len = final_row_start
        .checked_add(row_bytes)
        .ok_or(SurfaceBufferError::InvalidShmBuffer)?;
    if required_pool_len > pool_len || required_pool_len > isize::MAX as usize || ptr.is_null() {
        return Err(SurfaceBufferError::InvalidShmBuffer);
    }

    let mut pixels = vec![0; expected_rgba_bytes(width, height)?];
    for y in 0..usize::from(height) {
        let source_row = offset + y * stride;
        let target_row = y * usize::from(width) * 4;
        for x in 0..usize::from(width) {
            let source = source_row + x * 4;
            // Reading each byte avoids constructing a shared reference to
            // client-owned memory and supports either native-endian byte order.
            let value = u32::from_ne_bytes(unsafe {
                [
                    ptr.add(source).read(),
                    ptr.add(source + 1).read(),
                    ptr.add(source + 2).read(),
                    ptr.add(source + 3).read(),
                ]
            });
            let target = target_row + x * 4;
            pixels[target] = (value >> 16) as u8;
            pixels[target + 1] = (value >> 8) as u8;
            pixels[target + 2] = value as u8;
            pixels[target + 3] = match data.format {
                ShmFormat::Argb8888 => (value >> 24) as u8,
                ShmFormat::Xrgb8888 => u8::MAX,
                _ => unreachable!("format checked before reading SHM contents"),
            };
        }
    }

    Ok((width, height, pixels))
}

/// Attach one buffer slot to Smithay's data map for this WlSurface.
///
/// This is called by a future compositor owner on its compositor thread. The
/// owner binding must come from C2; it must never be reconstructed from client
/// supplied Wayland object data.
#[cfg(feature = "smithay-integration")]
pub fn attach_to_wl_surface(
    surface: &WlSurface,
    owner: SurfaceOwnerBinding,
    max_width: u16,
    max_height: u16,
) -> Result<Arc<Mutex<SurfaceBufferSlot>>, SurfaceBufferError> {
    let candidate = Arc::new(Mutex::new(SurfaceBufferSlot::new(
        owner.clone(),
        max_width,
        max_height,
    )?));
    let slot = with_states(surface, |surface_data| {
        Arc::clone(
            surface_data
                .data_map
                .get_or_insert_threadsafe(|| Arc::clone(&candidate)),
        )
    });

    let stored = slot.lock().map_err(|_| SurfaceBufferError::StatePoisoned)?;
    if !stored.matches_assignment(&owner, max_width, max_height) {
        return Err(SurfaceBufferError::SurfaceAssignmentMismatch);
    }
    drop(stored);
    Ok(slot)
}

fn validate_dimensions(
    width: u16,
    height: u16,
    max_width: u16,
    max_height: u16,
) -> Result<(), SurfaceBufferError> {
    if width == 0 || height == 0 || width > max_width || height > max_height {
        return Err(SurfaceBufferError::InvalidDimensions);
    }
    if width > MAX_SURFACE_WIDTH || height > MAX_SURFACE_HEIGHT {
        return Err(SurfaceBufferError::InvalidDimensions);
    }
    expected_rgba_bytes(width, height)?;
    Ok(())
}

fn expected_rgba_bytes(width: u16, height: u16) -> Result<usize, SurfaceBufferError> {
    let bytes = usize::from(width)
        .checked_mul(usize::from(height))
        .and_then(|pixels| pixels.checked_mul(BYTES_PER_PIXEL))
        .ok_or(SurfaceBufferError::FrameTooLarge)?;
    if bytes > MAX_FRAME_BYTES {
        return Err(SurfaceBufferError::FrameTooLarge);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(surface_id: u64, generation: u64) -> SurfaceOwnerBinding {
        SurfaceOwnerBinding::new("session-host-fixture", 41, 7, surface_id, generation).unwrap()
    }

    fn commit(
        slot: &mut SurfaceBufferSlot,
        owner: &SurfaceOwnerBinding,
        frame_id: u64,
        pixel: [u8; 4],
    ) {
        slot.commit_rgba(owner, frame_id, 1, 1, &pixel).unwrap();
    }

    #[test]
    fn each_surface_keeps_an_independent_front_and_back_buffer_pair() {
        let owner_a = owner(11, 3);
        let owner_b = owner(12, 4);
        let mut surface_a = SurfaceBufferSlot::new(owner_a.clone(), 64, 64).unwrap();
        let mut surface_b = SurfaceBufferSlot::new(owner_b.clone(), 64, 64).unwrap();

        commit(&mut surface_a, &owner_a, 1, [1, 2, 3, 4]);
        commit(&mut surface_b, &owner_b, 1, [9, 8, 7, 6]);
        commit(&mut surface_a, &owner_a, 2, [5, 4, 3, 2]);

        let a_front = surface_a.front_buffer().unwrap();
        let a_back = surface_a.back_buffer().unwrap();
        let b_front = surface_b.front_buffer().unwrap();
        assert_eq!((a_front.frame_id, &*a_front.pixels), (2, &[5, 4, 3, 2][..]));
        assert_eq!((a_back.frame_id, &*a_back.pixels), (1, &[1, 2, 3, 4][..]));
        assert_eq!((b_front.frame_id, &*b_front.pixels), (1, &[9, 8, 7, 6][..]));
        assert!(surface_b.back_buffer().is_none());
        assert!(!Arc::ptr_eq(&a_front.pixels, &b_front.pixels));
    }

    #[test]
    fn invalid_stale_or_over_assigned_commit_does_not_replace_the_visible_buffer() {
        let binding = owner(21, 8);
        let mut slot = SurfaceBufferSlot::new(binding.clone(), 2, 2).unwrap();
        commit(&mut slot, &binding, 4, [0xaa, 0xbb, 0xcc, 0xdd]);
        let before = slot.front_buffer().unwrap().clone();

        assert_eq!(
            slot.commit_rgba(&binding, 5, 2, 1, &[0; 4]),
            Err(SurfaceBufferError::InvalidPixelLength)
        );
        assert_eq!(
            slot.commit_rgba(&binding, 5, 3, 1, &[0; 12]),
            Err(SurfaceBufferError::InvalidDimensions)
        );
        assert_eq!(
            slot.commit_rgba(&binding, 4, 1, 1, &[1, 1, 1, 1]),
            Err(SurfaceBufferError::FrameSequenceNotIncreasing)
        );
        assert_eq!(slot.front_buffer(), Some(&before));
    }

    #[test]
    fn different_owner_cannot_replace_a_surface_buffer() {
        let binding = owner(26, 8);
        let foreign = owner(27, 8);
        let mut slot = SurfaceBufferSlot::new(binding.clone(), 2, 2).unwrap();
        commit(&mut slot, &binding, 4, [0xaa, 0xbb, 0xcc, 0xdd]);
        let before = slot.front_buffer().unwrap().clone();

        assert_eq!(
            slot.commit_rgba(&foreign, 5, 1, 1, &[1, 2, 3, 4]),
            Err(SurfaceBufferError::UnauthorizedOwner)
        );
        assert_eq!(slot.front_buffer(), Some(&before));
    }

    #[test]
    fn revoke_hides_buffers_until_matching_exact_reap() {
        let binding = owner(31, 9);
        let foreign = owner(31, 10);
        let mut slot = SurfaceBufferSlot::new(binding.clone(), 8, 8).unwrap();
        commit(&mut slot, &binding, 1, [0x5a; 4]);

        slot.revoke().unwrap();
        assert_eq!(
            slot.lifecycle(),
            SurfaceLeaseState::RevokedAwaitingExactReap
        );
        assert!(slot.front_buffer().is_none());
        assert_eq!(slot.quarantined.len(), 1);
        assert_eq!(
            slot.confirm_exact_reap(&foreign),
            Err(SurfaceBufferError::ReapDoesNotMatchOwner)
        );
        assert_eq!(slot.quarantined.len(), 1);
        assert_eq!(
            slot.commit_rgba(&binding, 2, 1, 1, &[0x11; 4]),
            Err(SurfaceBufferError::Revoked)
        );

        slot.confirm_exact_reap(&binding).unwrap();
        assert_eq!(slot.lifecycle(), SurfaceLeaseState::Retired);
        assert!(slot.quarantined.is_empty());
    }
}
