//! Preflight of a separately attached, read-only development Servo disk.

use super::super::mount_flags::{verify, ST_NODEV, ST_NOEXEC, ST_NOSUID, ST_RDONLY};
use super::{disk_has_required_geometry, mount_id, open_read, Mapping, MountGuard, MOUNT_FLAGS};
#[cfg(nagi_dev_servo_media)]
use super::{SystemMount, PRODUCT_KEY};
use nagi_system_service_launch::{VerifiedDevelopmentServoMedia, MAX_SIGNED_SERVO_MEDIA_BYTES};
use rustix::fs::{
    fchmod, fcntl_add_seals, fcntl_get_seals, memfd_create, openat2, MemfdFlags, Mode, OFlags,
    ResolveFlags, SealFlags,
};
use sha2::{Digest, Sha256};
use std::ffi::{CStr, CString};
use std::fs::{self, File};
use std::num::NonZeroU64;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt};
use std::sync::Arc;

const MAPPING_NAME: &[u8] = b"nagi-development-servo";
const MOUNT_PATH: &str = "/nagi-servo";
const MOUNT_TARGET: &CStr = c"/nagi-servo";
const CHUNK_BYTES: usize = 64 * 1024;
// The dedicated Servo development boot uses the third read-only virtio disk.
// The build excludes the E-4 mode, which uses that slot for its own medium.
#[cfg(nagi_dev_servo_media)]
const SERVO_DISK: &str = "/dev/vdc";
#[cfg(nagi_dev_servo_media)]
const SIGNED_DESCRIPTOR: &str = "/nagi-development-servo-media.signed";
#[cfg(nagi_dev_servo_media)]
const SELECTED_GENERATION: u64 = 1;
#[cfg(nagi_dev_servo_media)]
const MAX_IMAGE_BYTES: u64 = 384 * 1024 * 1024;

const EXECUTABLE_SEALS: SealFlags = SealFlags::WRITE
    .union(SealFlags::SHRINK)
    .union(SealFlags::GROW)
    .union(SealFlags::EXEC)
    .union(SealFlags::SEAL);

pub(in crate::linux_init) struct VerifiedServoDisk {
    disk: File,
    device_number: u64,
    descriptor: VerifiedDevelopmentServoMedia,
}

impl VerifiedServoDisk {
    /// Prepare the fixed medium only after the running System is authenticated.
    #[cfg(nagi_dev_servo_media)]
    pub(in crate::linux_init) fn mount_from_boot(
        system: &SystemMount,
    ) -> Result<VerifiedServoWorker, &'static str> {
        let servo_key = include_bytes!(concat!(
            env!("OUT_DIR"),
            "/linux-development-servo-public-key"
        ));
        if servo_key == PRODUCT_KEY {
            return Err("servo_descriptor_requires_separate_key");
        }
        let descriptor =
            open_read(SIGNED_DESCRIPTOR).map_err(|_| "servo_descriptor_unavailable")?;
        let bytes = read_descriptor(&descriptor)?;
        let descriptor = VerifiedDevelopmentServoMedia::verify(
            &bytes,
            servo_key,
            system.metadata.image_sha256(),
            SELECTED_GENERATION,
        )
        .map_err(|_| "servo_descriptor_rejected")?;
        if descriptor.image_size_bytes() > MAX_IMAGE_BYTES {
            return Err("servo_disk_exceeds_boot_budget");
        }
        let disk = open_read(SERVO_DISK).map_err(|_| "servo_disk_unavailable")?;
        Self::verify_disk(disk, descriptor)?.mount()
    }

    fn verify_disk(
        disk: File,
        descriptor: VerifiedDevelopmentServoMedia,
    ) -> Result<Self, &'static str> {
        let length = descriptor.image_size_bytes();
        let info = disk.metadata().map_err(|_| "servo_disk_unavailable")?;
        if !info.file_type().is_block_device() || !disk_has_required_geometry(&disk, length) {
            return Err("servo_disk_geometry_or_readonly_mismatch");
        }
        match verify_digest(&disk, length, descriptor.image_sha256()) {
            Ok(true) => {}
            Ok(false) => return Err("servo_disk_digest_mismatch"),
            Err(_) => return Err("servo_disk_read_failed"),
        }
        Ok(Self {
            disk,
            device_number: info.rdev(),
            descriptor,
        })
    }

    /// Called by the boot owner before any consumer can access the mountpoint.
    pub(in crate::linux_init) fn mount(self) -> Result<VerifiedServoWorker, &'static str> {
        let root = open_read("/").map_err(|_| "servo_mountpoint_unavailable")?;
        let target = open_read(MOUNT_PATH).map_err(|_| "servo_mountpoint_unavailable")?;
        let root_id = mount_id(&root).map_err(|_| "servo_mountpoint_unavailable")?;
        if !target
            .metadata()
            .is_ok_and(|info| info.is_dir() && info.uid() == 0 && info.mode() & 0o022 == 0)
            || mount_id(&target).map_err(|_| "servo_mountpoint_unavailable")? != root_id
            || fs::read_dir(MOUNT_PATH)
                .map_err(|_| "servo_mountpoint_unavailable")?
                .next()
                .is_some()
        {
            return Err("servo_mountpoint_not_empty_root_directory");
        }

        let parameters = self.descriptor.verity_parameters(
            libc::major(self.device_number),
            libc::minor(self.device_number),
        );
        let mapping = Mapping::activate(MAPPING_NAME, self.descriptor.sectors(), &parameters)?;
        let device = open_read(format!("/dev/dm-{}", libc::minor(mapping.dev)))
            .map_err(|_| "servo_mapping_unavailable")?;
        if !device
            .metadata()
            .is_ok_and(|info| info.file_type().is_block_device() && info.rdev() == mapping.dev)
        {
            return Err("servo_mapping_device_mismatch");
        }

        let source = CString::new(format!("/proc/self/fd/{}", device.as_raw_fd()))
            .expect("a numeric descriptor contains no NUL");
        // SAFETY: the strings are terminated and source names the held block FD.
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
            return Err("servo_verity_mount_failed");
        }
        let guard = MountGuard(MOUNT_TARGET);
        let mounted = open_read(MOUNT_PATH).map_err(|_| "servo_mount_unavailable")?;
        let stat = rustix::fs::fstatfs(&mounted).map_err(|_| "servo_mount_verification_failed")?;
        let required = ST_RDONLY | ST_NOSUID | ST_NODEV | ST_NOEXEC;
        if mount_id(&mounted).map_err(|_| "servo_mount_verification_failed")? == root_id
            || stat.f_type != 0xef53
            || verify(required, stat.f_flags as u64).is_err()
            || !mounted
                .metadata()
                .is_ok_and(|info| info.dev() == mapping.dev)
        {
            return Err("servo_mount_verification_failed");
        }

        let worker = openat2(
            &mounted,
            VerifiedDevelopmentServoMedia::WORKER_FILENAME,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )
        .map(File::from)
        .map_err(|_| "servo_worker_unavailable")?;
        verify_worker(
            &worker,
            self.descriptor.worker_size_bytes(),
            self.descriptor.worker_sha256(),
        )?;
        Ok(VerifiedServoWorker {
            worker,
            _mount: guard,
            _mapping: mapping,
            _disk: self.disk,
            descriptor: self.descriptor,
        })
    }
}

pub(in crate::linux_init) struct VerifiedServoWorker {
    // Close the worker before unmounting, removing the mapping and closing the disk.
    worker: File,
    _mount: MountGuard,
    _mapping: Mapping,
    _disk: File,
    descriptor: VerifiedDevelopmentServoMedia,
}

impl VerifiedServoWorker {
    /// Use the launch owner's shmem budget. The source mount stays noexec.
    pub(in crate::linux_init) fn stage(
        self: &Arc<Self>,
        max_executable_bytes: NonZeroU64,
    ) -> Result<StagedServoExecutable, &'static str> {
        let file = stage_executable(
            &self.worker,
            self.descriptor.worker_size_bytes(),
            self.descriptor.worker_sha256(),
            max_executable_bytes,
        )?;
        Ok(StagedServoExecutable {
            file,
            _media: Arc::clone(self),
        })
    }
}

pub(in crate::linux_init) struct StagedServoExecutable {
    file: File,
    // Keep authenticated source and mount ownership through exact child reap.
    _media: Arc<VerifiedServoWorker>,
}

impl StagedServoExecutable {
    pub(in crate::linux_init) fn file(&self) -> &File {
        &self.file
    }
}

fn stage_executable(
    source: &File,
    length: u64,
    expected: &str,
    max_executable_bytes: NonZeroU64,
) -> Result<File, &'static str> {
    if !(1..=max_executable_bytes.get()).contains(&length) {
        return Err("servo_worker_exceeds_staging_budget");
    }
    let executable = memfd_create(
        c"nagi-development-servo-executable",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING | MemfdFlags::EXEC,
    )
    .map(File::from)
    .map_err(|_| "servo_worker_staging_unavailable")?;

    copy_worker(source, &executable, length)?;
    fchmod(&executable, Mode::from_raw_mode(0o555))
        .map_err(|_| "servo_worker_staging_mode_failed")?;
    fcntl_add_seals(&executable, EXECUTABLE_SEALS).map_err(|_| "servo_worker_sealing_failed")?;
    let seals = fcntl_get_seals(&executable).map_err(|_| "servo_worker_sealing_failed")?;
    if !seals.contains(EXECUTABLE_SEALS) {
        return Err("servo_worker_sealing_failed");
    }
    // Verify the sealed file itself, then hand off that same descriptor.
    verify_worker(&executable, length, expected)?;
    // SAFETY: The verified length is fixed and F_SEAL_WRITE prevents changes.
    unsafe { validate_immutable_executable(&executable, length) }?;
    Ok(executable)
}

/// The file must have exactly this length and remain immutable during the call.
unsafe fn validate_immutable_executable(file: &File, length: u64) -> Result<(), &'static str> {
    let length = isize::try_from(length)
        .ok()
        .filter(|&length| length > 0)
        .ok_or("servo_worker_format_unavailable")? as usize;
    // SAFETY: The caller supplies a fixed file extent. The mapping is read-only.
    let address = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            length,
            libc::PROT_READ,
            libc::MAP_PRIVATE,
            file.as_raw_fd(),
            0,
        )
    };
    if address == libc::MAP_FAILED {
        return Err("servo_worker_format_unavailable");
    }
    let result = if address.is_null() {
        Err("servo_worker_format_unavailable")
    } else {
        // SAFETY: The mapping covers the slice and the file cannot change.
        let image = unsafe { std::slice::from_raw_parts(address.cast::<u8>(), length) };
        crate::linux_init::validate_static_x86_64_elf(image)
            .map_err(|_| "servo_worker_format_rejected")
    };
    // SAFETY: The mapping is still live and the slice is no longer borrowed.
    if unsafe { libc::munmap(address, length) } != 0 {
        return Err("servo_worker_format_unavailable");
    }
    result
}

fn copy_worker(source: &File, destination: &File, length: u64) -> Result<(), &'static str> {
    let mut buffer = [0; CHUNK_BYTES];
    let mut offset = 0;
    while offset < length {
        let count = (length - offset).min(buffer.len() as u64) as usize;
        let chunk = &mut buffer[..count];
        source
            .read_exact_at(chunk, offset)
            .map_err(|_| "servo_worker_read_failed")?;
        destination
            .write_all_at(chunk, offset)
            .map_err(|_| "servo_worker_staging_write_failed")?;
        offset += count as u64;
    }
    Ok(())
}

fn verify_worker(file: &File, length: u64, expected: &str) -> Result<(), &'static str> {
    if !file
        .metadata()
        .is_ok_and(|info| info.is_file() && info.len() == length && info.mode() & 0o111 != 0)
    {
        return Err("servo_worker_metadata_mismatch");
    }
    match verify_digest(file, length, expected) {
        Ok(true) => Ok(()),
        Ok(false) => Err("servo_worker_digest_mismatch"),
        Err(_) => Err("servo_worker_read_failed"),
    }
}

fn read_descriptor(file: &File) -> Result<Vec<u8>, &'static str> {
    let info = file
        .metadata()
        .map_err(|_| "servo_descriptor_unavailable")?;
    if !info.is_file() {
        return Err("servo_descriptor_unavailable");
    }
    let length = info.len();
    if !(1..=MAX_SIGNED_SERVO_MEDIA_BYTES as u64).contains(&length) {
        return Err("servo_descriptor_rejected");
    }
    let mut bytes = vec![0; length as usize];
    file.read_exact_at(&mut bytes, 0)
        .map_err(|_| "servo_descriptor_unavailable")?;
    if file
        .read_at(&mut [0], length)
        .map_err(|_| "servo_descriptor_unavailable")?
        != 0
    {
        return Err("servo_descriptor_rejected");
    }
    Ok(bytes)
}

fn verify_digest(file: &File, length: u64, expected: &str) -> std::io::Result<bool> {
    let mut buffer = [0; CHUNK_BYTES];
    let mut digest = Sha256::new();
    let mut offset = 0;
    while offset < length {
        let count = (length - offset).min(buffer.len() as u64) as usize;
        let chunk = &mut buffer[..count];
        file.read_exact_at(chunk, offset)?;
        digest.update(&*chunk);
        offset += count as u64;
    }
    Ok(format!("{:x}", digest.finalize()) == expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux_init::process_lifecycle_tests::synthetic_static_elf;
    use std::fs::{remove_file, OpenOptions};
    use std::io::{Seek, Write};
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    fn fixture_file(name: &str) -> File {
        let path = std::env::temp_dir().join(format!("nagi-servo-{name}-{}", std::process::id()));
        let file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        remove_file(path).unwrap();
        file
    }

    #[test]
    fn reads_the_entire_descriptor_from_zero_with_a_fixed_size_limit() {
        let mut file = fixture_file("descriptor");
        assert_eq!(read_descriptor(&file), Err("servo_descriptor_rejected"));

        file.write_all(b"complete descriptor").unwrap();
        assert_eq!(read_descriptor(&file).unwrap(), b"complete descriptor");
        assert_eq!(file.stream_position().unwrap(), 19);

        file.set_len((MAX_SIGNED_SERVO_MEDIA_BYTES + 1) as u64)
            .unwrap();
        assert_eq!(read_descriptor(&file), Err("servo_descriptor_rejected"));
    }

    #[test]
    fn staging_copy_is_bounded_and_preserves_source_cursor() {
        let data: Vec<u8> = (0..CHUNK_BYTES * 2 + 13)
            .map(|index| (index % 251) as u8)
            .collect();
        let mut source = fixture_file("stage-source");
        source.write_all(&data).unwrap();
        let destination = fixture_file("stage-destination");
        let length = data.len() as u64;
        let digest = format!("{:x}", Sha256::digest(&data));
        copy_worker(&source, &destination, length).unwrap();
        assert_eq!(destination.metadata().unwrap().len(), length);
        assert!(verify_digest(&destination, length, &digest).unwrap());
        assert_eq!(source.stream_position().unwrap(), length);
        assert_eq!(
            copy_worker(&source, &destination, length + 1),
            Err("servo_worker_read_failed"),
        );
        assert_eq!(
            stage_executable(
                &source,
                length,
                &digest,
                NonZeroU64::new(length - 1).unwrap()
            )
            .unwrap_err(),
            "servo_worker_exceeds_staging_budget",
        );
    }

    #[test]
    fn kernel_seals_protect_the_verified_executable() {
        let mut source = fixture_file("seal-source");
        let image = synthetic_static_elf();
        source.write_all(&image).unwrap();
        let digest = format!("{:x}", Sha256::digest(image));
        let length = image.len() as u64;
        let budget = NonZeroU64::new(length).unwrap();
        let executable = stage_executable(&source, length, &digest, budget).unwrap();
        assert!(fcntl_get_seals(&executable)
            .unwrap()
            .contains(EXECUTABLE_SEALS));
        assert!(executable.write_at(b"W", 0).is_err());
        assert!(executable.set_len(length - 1).is_err());
        assert!(executable.set_len(length + 1).is_err());
        assert!(fchmod(&executable, Mode::from_raw_mode(0o444)).is_err());

        source.write_at(&[3], 64).unwrap(); // PT_INTERP in place of PT_LOAD.
        assert_eq!(
            stage_executable(&source, length, &digest, budget).unwrap_err(),
            "servo_worker_digest_mismatch",
        );
        let mut changed = image;
        changed[64] = 3;
        let changed_digest = format!("{:x}", Sha256::digest(changed));
        assert_eq!(
            stage_executable(&source, length, &changed_digest, budget).unwrap_err(),
            "servo_worker_format_rejected",
        );
        assert!(verify_worker(&executable, length, &digest).is_ok());
    }

    #[test]
    fn immutable_format_check_requires_static_executable_with_valid_extent() {
        let mut file = fixture_file("format-source");
        let image = synthetic_static_elf();
        file.write_all(&image).unwrap();
        let length = image.len() as u64;
        // SAFETY: This test owns the only open descriptor to the unlinked file
        // and does not mutate it while validation runs.
        assert_eq!(
            unsafe { validate_immutable_executable(&file, length) },
            Ok(())
        );
        file.set_len(length - 1).unwrap();
        assert_eq!(
            unsafe { validate_immutable_executable(&file, length - 1) },
            Err("servo_worker_format_rejected"),
        );
    }

    #[test]
    fn worker_requires_executable_regular_file_exact_length_and_digest() {
        let mut worker = fixture_file("worker");
        worker.write_all(b"worker fixture").unwrap();
        let digest = format!("{:x}", Sha256::digest(b"worker fixture"));
        assert_eq!(
            verify_worker(&worker, 14, &digest),
            Err("servo_worker_metadata_mismatch"),
        );
        worker
            .set_permissions(fs::Permissions::from_mode(0o555))
            .unwrap();
        assert_eq!(verify_worker(&worker, 14, &digest), Ok(()));
        assert_eq!(worker.stream_position().unwrap(), 14);
        assert_eq!(
            verify_worker(&worker, 13, &digest),
            Err("servo_worker_metadata_mismatch"),
        );
        worker.write_at(b"W", 0).unwrap();
        assert_eq!(
            verify_worker(&worker, 14, &digest),
            Err("servo_worker_digest_mismatch"),
        );
    }

    #[test]
    fn verifies_multiple_chunks_without_moving_the_disk_cursor() {
        let mut disk = fixture_file("disk");
        let bytes = vec![7; 128 * 1024 + 13];
        disk.write_all(&bytes).unwrap();
        let expected = format!("{:x}", Sha256::digest(&bytes));

        assert!(verify_digest(&disk, bytes.len() as u64, &expected).unwrap());
        assert_eq!(disk.stream_position().unwrap(), bytes.len() as u64);

        disk.write_at(b"x", 64 * 1024).unwrap();
        assert!(!verify_digest(&disk, bytes.len() as u64, &expected).unwrap());
        disk.set_len(64 * 1024).unwrap();
        assert_eq!(
            verify_digest(&disk, bytes.len() as u64, &expected)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::UnexpectedEof,
        );
    }
}
