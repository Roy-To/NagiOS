//! Separate read-only model mount for the development boot path.

use super::{
    disk_has_required_geometry, mount_id, open_read, Mapping, MountGuard, SystemMount, MOUNT_FLAGS,
};
use nagi_system_service_launch::{DevelopmentModelWorker, VerifiedDevelopmentModelMedia};
use rustix::fs::{openat2, Mode, OFlags, ResolveFlags};
use sha2::{Digest, Sha256};
use std::ffi::{CStr, CString};
use std::fs::{self, File};
use std::io::Read;
use std::num::NonZeroU64;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt};
use std::sync::Arc;

const MAPPING_NAME: &[u8] = b"nagi-development-model";
const MOUNT_PATH: &str = "/nagi-model";
const MOUNT_TARGET: &CStr = c"/nagi-model";
// The fixed #1504 worker pair is below 7 MiB. Bound the staging allocation.
const MAX_WORKER_BYTES: u64 = 16 * 1024 * 1024;

const SIGNED_DESCRIPTOR: &str = "/nagi-development-model-media.signed";
const MODEL_DISK: &str = "/dev/vdc";
const SELECTED_GENERATION: u64 = 1;
const MAX_SIGNED_DESCRIPTOR: u64 = 4096 + 64;

/// The one-shot development image binds its medium to the already authenticated
/// and mounted System. The same throwaway boot signer uses a separate model
/// descriptor domain. The runtime accepts neither a key nor a disk path from Home.
pub(in crate::linux_init) fn mount_from_boot(
    system: &SystemMount,
    key: &[u8; 32],
) -> Result<DevelopmentModelMount, &'static str> {
    let descriptor = open_read(SIGNED_DESCRIPTOR).map_err(|_| "model_descriptor_unavailable")?;
    let bytes = read_descriptor(descriptor)?;
    let descriptor = VerifiedDevelopmentModelMedia::verify(
        &bytes,
        key,
        system.metadata.image_sha256(),
        SELECTED_GENERATION,
    )
    .map_err(|_| "model_descriptor_rejected")?;
    let disk = open_read(MODEL_DISK).map_err(|_| "model_disk_unavailable")?;
    DevelopmentModelMount::mount(disk, descriptor)
}

fn read_descriptor(file: File) -> Result<Vec<u8>, &'static str> {
    if !file.metadata().is_ok_and(|info| info.is_file()) {
        return Err("model_descriptor_unavailable");
    }
    let mut bytes = Vec::new();
    file.take(MAX_SIGNED_DESCRIPTOR + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "model_descriptor_unavailable")?;
    if bytes.len() as u64 > MAX_SIGNED_DESCRIPTOR {
        return Err("model_descriptor_too_large");
    }
    Ok(bytes)
}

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

/// A selected worker and model verified through one immutable mounted generation.
/// The process owner holds this value through exact child reap.
pub(in crate::linux_init) struct DevelopmentModelPayloads {
    model: File,
    model_length: NonZeroU64,
    executable: Vec<u8>,
    worker_pin: (&'static str, String),
    mount: Arc<DevelopmentModelMount>,
}

impl DevelopmentModelPayloads {
    pub(in crate::linux_init) fn verify_while(
        mount: Arc<DevelopmentModelMount>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self, &'static str> {
        let profile = worker_profile([
            // Rust's AVX feature detection includes the OS XCR0 state check.
            std::arch::is_x86_feature_detected!("avx"),
            std::arch::is_x86_feature_detected!("avx2"),
            std::arch::is_x86_feature_detected!("bmi2"),
            std::arch::is_x86_feature_detected!("f16c"),
            std::arch::is_x86_feature_detected!("fma"),
            std::arch::is_x86_feature_detected!("sse4.2"),
        ]);
        let filename = profile.filename();
        let worker_pin = mount.descriptor.worker_file(profile);
        if worker_pin.size_bytes() > MAX_WORKER_BYTES {
            return Err("model_worker_executable_too_large");
        }

        let worker = open_payload(&mount.root, filename)?;
        let mut executable = Vec::new();
        executable
            .try_reserve_exact(worker_pin.size_bytes() as usize)
            .map_err(|_| "model_worker_allocation_failed")?;
        verify_payload(
            &worker,
            worker_pin.size_bytes(),
            worker_pin.sha256(),
            &cancelled,
            |chunk| {
                executable.extend_from_slice(chunk);
            },
        )?;

        let model_pin = mount.descriptor.model_file();
        let model = open_payload(&mount.root, VerifiedDevelopmentModelMedia::MODEL_FILENAME)?;
        verify_payload(
            &model,
            model_pin.size_bytes(),
            model_pin.sha256(),
            cancelled,
            |_| {},
        )?;
        let model_length =
            NonZeroU64::new(model_pin.size_bytes()).ok_or("model_payload_invalid")?;
        let worker_pin = (filename, worker_pin.sha256().to_owned());
        Ok(Self {
            model,
            model_length,
            executable,
            worker_pin,
            mount,
        })
    }

    pub(in crate::linux_init) fn generation(&self) -> u64 {
        self.mount.descriptor.generation()
    }

    pub(in crate::linux_init) fn executable(&self) -> &[u8] {
        &self.executable
    }

    pub(in crate::linux_init) fn worker_pin(&self) -> (&'static str, &str) {
        (self.worker_pin.0, &self.worker_pin.1)
    }

    pub(in crate::linux_init) fn model(&self) -> std::io::Result<(File, NonZeroU64)> {
        Ok((self.model.try_clone()?, self.model_length))
    }
}

fn worker_profile(features: [bool; 6]) -> DevelopmentModelWorker {
    if features.into_iter().all(|available| available) {
        DevelopmentModelWorker::Avx2
    } else {
        DevelopmentModelWorker::Baseline
    }
}

fn open_payload(root: &File, filename: &str) -> Result<File, &'static str> {
    openat2(
        root,
        filename,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )
    .map(File::from)
    .map_err(|_| "model_payload_unavailable")
}

fn verify_payload(
    file: &File,
    length: u64,
    sha256: &str,
    cancelled: impl Fn() -> bool,
    mut retain: impl FnMut(&[u8]),
) -> Result<(), &'static str> {
    if !file
        .metadata()
        .is_ok_and(|info| info.is_file() && info.len() == length)
    {
        return Err("model_payload_invalid");
    }

    let mut buffer = [0; 64 * 1024];
    let mut sha = Sha256::new();
    let mut offset = 0;
    while offset < length {
        if cancelled() {
            return Err("model_payload_cancelled");
        }
        let count = (length - offset).min(buffer.len() as u64) as usize;
        let chunk = &mut buffer[..count];
        file.read_exact_at(chunk, offset)
            .map_err(|_| "model_payload_read_failed")?;
        sha.update(&*chunk);
        retain(chunk);
        offset += count as u64;
    }
    if format!("{:x}", sha.finalize()) != sha256 {
        return Err("model_payload_digest_mismatch");
    }
    Ok(())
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
    fn avx2_requires_every_compiled_feature() {
        assert_eq!(worker_profile([true; 6]).filename(), "engine-x86_64-avx2");
        for omitted in 0..6 {
            let mut features = [true; 6];
            features[omitted] = false;
            assert_eq!(worker_profile(features).filename(), "engine-x86_64");
        }
    }

    #[test]
    fn preserves_the_verified_bytes_and_enforces_digest_and_length() {
        use std::io::{Seek, Write};
        let mut file = File::from(
            rustix::fs::memfd_create(c"model-payload-test", rustix::fs::MemfdFlags::CLOEXEC)
                .unwrap(),
        );
        file.write_all(b"abc").unwrap();
        let mut retained = Vec::new();
        verify_payload(
            &file,
            3,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            || false,
            |chunk| retained.extend_from_slice(chunk),
        )
        .unwrap();
        assert_eq!(retained, b"abc");
        assert_eq!(file.stream_position().unwrap(), 3);
        assert_eq!(
            verify_payload(&file, 3, "", || true, |_| panic!("cancelled read")),
            Err("model_payload_cancelled")
        );
        assert_eq!(
            verify_payload(&file, 2, "", || false, |_| {}),
            Err("model_payload_invalid")
        );
        assert_eq!(
            verify_payload(&file, 3, "", || false, |_| {}),
            Err("model_payload_digest_mismatch")
        );
    }

    #[test]
    fn descriptor_read_rejects_nonfiles_and_bytes_past_the_limit() {
        assert_eq!(
            read_descriptor(open_read("/dev/null").unwrap()),
            Err("model_descriptor_unavailable")
        );
        let file = File::from(
            rustix::fs::memfd_create(c"model-descriptor-test", rustix::fs::MemfdFlags::CLOEXEC)
                .unwrap(),
        );
        file.set_len(MAX_SIGNED_DESCRIPTOR + 1).unwrap();
        assert_eq!(read_descriptor(file), Err("model_descriptor_too_large"));
    }

    #[test]
    fn model_uses_its_own_mapping_and_mount_target() {
        assert_ne!(MAPPING_NAME, super::super::DEVICE_MAPPER_NAME);
        assert_ne!(MOUNT_PATH, super::super::MOUNT_PATH);
        assert_eq!(MOUNT_TARGET.to_bytes(), MOUNT_PATH.as_bytes());
    }
}
