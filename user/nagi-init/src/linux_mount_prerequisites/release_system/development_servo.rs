//! Preflight of a separately attached, read-only development Servo disk.

use super::{disk_has_required_geometry, SystemMount, PRODUCT_KEY};
use nagi_system_service_launch::{VerifiedDevelopmentServoMedia, MAX_SIGNED_SERVO_MEDIA_BYTES};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::num::NonZeroU64;
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt};

pub(in crate::linux_init) struct VerifiedServoDisk {
    disk: File,
    device_number: u64,
    descriptor: VerifiedDevelopmentServoMedia,
}

impl VerifiedServoDisk {
    /// The development boot owner supplies the selected disk, descriptor,
    /// independently trusted Servo key, generation, and the disk budget.
    /// The authenticated disk remains open for the eventual mapping owner.
    pub(in crate::linux_init) fn verify(
        system: &SystemMount,
        servo_key: &[u8; 32],
        selected_generation: NonZeroU64,
        max_image_bytes: NonZeroU64,
        signed_descriptor: File,
        disk: File,
    ) -> Result<Self, &'static str> {
        if servo_key == PRODUCT_KEY {
            return Err("servo_descriptor_requires_separate_key");
        }
        let bytes = read_descriptor(&signed_descriptor)?;
        let descriptor = VerifiedDevelopmentServoMedia::verify(
            &bytes,
            servo_key,
            system.metadata.image_sha256(),
            selected_generation.get(),
        )
        .map_err(|_| "servo_descriptor_rejected")?;

        let length = descriptor.image_size_bytes();
        if length > max_image_bytes.get() {
            return Err("servo_disk_exceeds_boot_budget");
        }
        let info = disk.metadata().map_err(|_| "servo_disk_unavailable")?;
        if !info.file_type().is_block_device() || !disk_has_required_geometry(&disk, length) {
            return Err("servo_disk_geometry_or_readonly_mismatch");
        }
        verify_digest(&disk, length, descriptor.image_sha256())?;
        Ok(Self {
            disk,
            device_number: info.rdev(),
            descriptor,
        })
    }

    pub(in crate::linux_init) fn into_parts(self) -> (File, u64, VerifiedDevelopmentServoMedia) {
        (self.disk, self.device_number, self.descriptor)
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

fn verify_digest(disk: &File, length: u64, expected: &str) -> Result<(), &'static str> {
    let mut buffer = [0; 64 * 1024];
    let mut digest = Sha256::new();
    let mut offset = 0;
    while offset < length {
        let count = (length - offset).min(buffer.len() as u64) as usize;
        let chunk = &mut buffer[..count];
        disk.read_exact_at(chunk, offset)
            .map_err(|_| "servo_disk_read_failed")?;
        digest.update(&*chunk);
        offset += count as u64;
    }
    if format!("{:x}", digest.finalize()) != expected {
        return Err("servo_disk_digest_mismatch");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{remove_file, OpenOptions};
    use std::io::{Seek, Write};
    use std::os::unix::fs::OpenOptionsExt;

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
    fn verifies_multiple_chunks_without_moving_the_disk_cursor() {
        let mut disk = fixture_file("disk");
        let bytes = vec![7; 128 * 1024 + 13];
        disk.write_all(&bytes).unwrap();
        let expected = format!("{:x}", Sha256::digest(&bytes));

        assert_eq!(verify_digest(&disk, bytes.len() as u64, &expected), Ok(()));
        assert_eq!(disk.stream_position().unwrap(), bytes.len() as u64);

        disk.write_at(b"x", 64 * 1024).unwrap();
        assert_eq!(
            verify_digest(&disk, bytes.len() as u64, &expected),
            Err("servo_disk_digest_mismatch"),
        );
        disk.set_len(64 * 1024).unwrap();
        assert_eq!(
            verify_digest(&disk, bytes.len() as u64, &expected),
            Err("servo_disk_read_failed"),
        );
    }
}
