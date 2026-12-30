//! Separate read-only model mount for the development boot path.

use super::{disk_has_required_geometry, mount_id, open_read, Mapping, MountGuard, MOUNT_FLAGS};
use nagi_system_service_launch::VerifiedDevelopmentModelMedia;
use std::ffi::{CStr, CString};
use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt};

const MAPPING_NAME: &[u8] = b"nagi-development-model";
const MOUNT_PATH: &str = "/nagi-model";
const MOUNT_TARGET: &CStr = c"/nagi-model";

pub(in crate::linux_init) struct DevelopmentModelMount {
    // Close the root, unmount, remove the mapping, then release the source device.
    root: File,
    _mount: MountGuard,
    _mapping: Mapping,
    _disk: File,
    descriptor: VerifiedDevelopmentModelMedia,
}

impl DevelopmentModelMount {
    /// Only the trusted development boot owner supplies the already opened disk
    /// and the descriptor authenticated against the current System and generation.
    pub(in crate::linux_init) fn mount(
        disk: File,
        descriptor: VerifiedDevelopmentModelMedia,
    ) -> Result<Self, &'static str> {
        let disk_number = checked_disk_number(&disk, descriptor.image_size_bytes())?;
        let root = open_read("/").map_err(|_| "model_mountpoint_unavailable")?;
        let target = open_read(MOUNT_PATH).map_err(|_| "model_mountpoint_unavailable")?;
        let root_id = mount_id(&root).map_err(|_| "model_mountpoint_unavailable")?;
        if !target
            .metadata()
            .is_ok_and(|info| info.is_dir() && info.uid() == 0 && info.mode() & 0o022 == 0)
            || mount_id(&target).map_err(|_| "model_mountpoint_unavailable")? != root_id
            || fs::read_dir(MOUNT_PATH)
                .map_err(|_| "model_mountpoint_unavailable")?
                .next()
                .is_some()
        {
            return Err("model_mountpoint_not_empty_root_directory");
        }

        let parameters =
            descriptor.verity_parameters(libc::major(disk_number), libc::minor(disk_number));
        let mapping = Mapping::activate(MAPPING_NAME, descriptor.sectors(), &parameters)?;
        let device = open_read(format!("/dev/dm-{}", libc::minor(mapping.dev)))
            .map_err(|_| "model_mapping_unavailable")?;
        if !device
            .metadata()
            .is_ok_and(|info| info.file_type().is_block_device() && info.rdev() == mapping.dev)
        {
            return Err("model_mapping_device_mismatch");
        }

        let source = CString::new(format!("/proc/self/fd/{}", device.as_raw_fd()))
            .expect("a numeric descriptor contains no NUL");
        // SAFETY: these C strings are terminated and source denotes the verified open device.
        if unsafe {
            libc::mount(
                source.as_ptr(),
                MOUNT_TARGET.as_ptr(),
                c"ext4".as_ptr(),
                MOUNT_FLAGS,
                c"noload".as_ptr().cast(),
            )
        } != 0
        {
            return Err("model_verity_mount_failed");
        }
        let guard = MountGuard(MOUNT_TARGET);
        let mounted = open_read(MOUNT_PATH).map_err(|_| "model_mount_unavailable")?;
        let stat = rustix::fs::fstatfs(&mounted).map_err(|_| "model_mount_verification_failed")?;
        use super::super::mount_flags::{verify, ST_NODEV, ST_NOEXEC, ST_NOSUID, ST_RDONLY};
        let required = ST_RDONLY | ST_NOSUID | ST_NODEV | ST_NOEXEC;
        if mount_id(&mounted).map_err(|_| "model_mount_verification_failed")? == root_id
            || stat.f_type != 0xef53
            || verify(required, stat.f_flags as u64).is_err()
            || !mounted
                .metadata()
                .is_ok_and(|info| info.dev() == mapping.dev)
        {
            return Err("model_mount_verification_failed");
        }

        Ok(Self {
            root: mounted,
            _mount: guard,
            _mapping: mapping,
            _disk: disk,
            descriptor,
        })
    }
}

fn checked_disk_number(disk: &File, expected_size: u64) -> Result<u64, &'static str> {
    let info = disk.metadata().map_err(|_| "model_disk_unavailable")?;
    if !info.file_type().is_block_device() || !disk_has_required_geometry(disk, expected_size) {
        return Err("model_disk_geometry_or_readonly_mismatch");
    }
    Ok(info.rdev())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn does_not_accept_a_character_device_even_when_its_path_is_read_only() {
        let disk = open_read("/dev/null").unwrap();
        assert_eq!(
            checked_disk_number(&disk, 4096),
            Err("model_disk_geometry_or_readonly_mismatch")
        );
    }

    #[test]
    fn model_uses_its_own_mapping_and_mount_target() {
        assert_ne!(MAPPING_NAME, super::super::DEVICE_MAPPER_NAME);
        assert_ne!(MOUNT_PATH, super::super::MOUNT_PATH);
        assert_eq!(MOUNT_TARGET.to_bytes(), MOUNT_PATH.as_bytes());
    }
}
