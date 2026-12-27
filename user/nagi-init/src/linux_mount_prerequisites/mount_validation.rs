//! Pure fail-closed checks shared by release mount owners and host fixtures.

pub(super) const EXT4_SUPERBLOCK_OFFSET: u64 = 1024;
pub(super) const EXT4_SUPERBLOCK_BYTES: usize = 1024;
const LINUX_BLOCK_SIZE_SECTOR_BYTES: u64 = 512;
const EXT4_SUPERBLOCK_END_BYTES: u64 = EXT4_SUPERBLOCK_OFFSET + EXT4_SUPERBLOCK_BYTES as u64;
const EXT4_SUPERBLOCK_END_SECTORS: u64 =
    EXT4_SUPERBLOCK_END_BYTES.div_ceil(LINUX_BLOCK_SIZE_SECTOR_BYTES);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum CandidateCountFailure {
    NoExt4Candidate,
    FilesystemUuidMismatch,
    DeviceAmbiguous,
}

/// Stable, non-secret diagnostics for the release Data device scan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DataScanFailure {
    SysfsEnumeration,
    SysfsEntryUnreadable,
    DeviceNodeUnavailable,
    Ext4SuperblockUnreadable,
    NoExt4Candidate,
}

impl DataScanFailure {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::SysfsEnumeration => "sysfs_enumeration_failed",
            Self::SysfsEntryUnreadable => "sysfs_entry_unreadable",
            Self::DeviceNodeUnavailable => "device_node_unavailable",
            Self::Ext4SuperblockUnreadable => "ext4_superblock_unreadable",
            Self::NoExt4Candidate => "ext4_candidate_not_found",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DeviceNodeOperation {
    NodeMetadata,
    Open,
    FdMetadata,
}

impl DeviceNodeOperation {
    const fn label(self) -> &'static str {
        match self {
            Self::NodeMetadata => "node_metadata",
            Self::Open => "open",
            Self::FdMetadata => "fd_metadata",
        }
    }
}

/// Build a fixed-format diagnostic without including paths, errno, or an
/// unbounded sysfs name in PID 1's serial output.
pub(super) fn device_node_failure_diagnostic(name: &str, operation: DeviceNodeOperation) -> String {
    let class = block_device_class(name);
    let candidate = if safe_diagnostic_candidate(name) {
        name
    } else {
        "omitted"
    };
    format!(
        "nagi-init: Data scan failed (device_class={class} candidate={candidate} operation={})",
        operation.label()
    )
}

/// Class labels describe Linux block-node name families, not verified hardware.
fn block_device_class(name: &str) -> &'static str {
    if has_alphanumeric_suffix(name, "vd") {
        "virtio_block"
    } else if has_alphanumeric_suffix(name, "xvd") {
        "xen_block"
    } else if has_alphanumeric_suffix(name, "sd") {
        "scsi_block"
    } else if let Some(suffix) = name.strip_prefix("sr") {
        if !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit()) {
            "optical_block"
        } else {
            "other_block"
        }
    } else if has_alphanumeric_suffix(name, "nvme") {
        "nvme_block"
    } else if has_alphanumeric_suffix(name, "mmcblk") {
        "mmc_block"
    } else if has_alphanumeric_suffix(name, "loop") {
        "loop_block"
    } else {
        "other_block"
    }
}

fn has_alphanumeric_suffix(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix).is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

fn safe_diagnostic_candidate(name: &str) -> bool {
    name.len() <= 32
        && !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'!' | b'_' | b'-'))
}

/// Gate the ext4 UUID read using Linux block `size` (512-byte sectors).
/// `read_ext4_uuid` reads the superblock range, so a short device is skipped.
pub(super) fn probe_ext4_candidate<T, E>(
    size_512b_sectors: u64,
    probe: impl FnOnce() -> Result<Option<T>, E>,
) -> Result<Option<T>, E> {
    if size_512b_sectors < EXT4_SUPERBLOCK_END_SECTORS {
        return Ok(None);
    }
    probe()
}

/// Keep optical `srN` nodes out of the release Data scan. The closure holds
/// all per-device sysfs reads and `/dev` opens so an excluded node is untouched.
pub(super) fn probe_data_block_candidate<T, E>(
    name: &str,
    probe: impl FnOnce() -> Result<Option<T>, E>,
) -> Result<Option<T>, E> {
    if block_device_class(name) == "optical_block" {
        return Ok(None);
    }
    probe()
}

pub(super) fn require_single_uuid_match(
    matches: usize,
    saw_ext4_candidate: bool,
) -> Result<(), CandidateCountFailure> {
    match matches {
        0 if saw_ext4_candidate => Err(CandidateCountFailure::FilesystemUuidMismatch),
        0 => Err(CandidateCountFailure::NoExt4Candidate),
        1 => Ok(()),
        _ => Err(CandidateCountFailure::DeviceAmbiguous),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct MountIdentityObservation {
    pub(super) parent_mount_id: u64,
    pub(super) data_mount_id: u64,
    pub(super) selected_rdev: u64,
    pub(super) mounted_dev: u64,
    pub(super) filesystem_magic: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum MountIdentityFailure {
    MountIdUnavailable,
    MountIdNotDistinct,
    DeviceMismatch,
    WrongFilesystem,
}

pub(super) fn verify_mount_identity(
    observed: MountIdentityObservation,
) -> Result<(), MountIdentityFailure> {
    if observed.parent_mount_id == 0 || observed.data_mount_id == 0 {
        return Err(MountIdentityFailure::MountIdUnavailable);
    }
    if observed.parent_mount_id == observed.data_mount_id {
        return Err(MountIdentityFailure::MountIdNotDistinct);
    }
    if observed.selected_rdev == 0 || observed.mounted_dev != observed.selected_rdev {
        return Err(MountIdentityFailure::DeviceMismatch);
    }
    if observed.filesystem_magic != 0xef53 {
        return Err(MountIdentityFailure::WrongFilesystem);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        device_node_failure_diagnostic, probe_data_block_candidate, probe_ext4_candidate,
        require_single_uuid_match, verify_mount_identity, CandidateCountFailure, DataScanFailure,
        DeviceNodeOperation, MountIdentityFailure, MountIdentityObservation,
    };

    #[test]
    fn ext4_scan_skips_empty_and_too_small_devices_before_probe() {
        for sectors in [0, 1, 3] {
            let mut probed = false;
            let result = probe_ext4_candidate(sectors, || {
                probed = true;
                Ok::<_, &'static str>(Some(()))
            });
            assert_eq!(result, Ok(None));
            assert!(!probed, "{sectors} sectors must not be read");
        }
    }

    #[test]
    fn ext4_scan_probes_minimum_capacity_and_propagates_read_failure() {
        let mut probed = false;
        let result = probe_ext4_candidate(4, || {
            probed = true;
            Ok::<_, &'static str>(Some("candidate"))
        });
        assert_eq!(result, Ok(Some("candidate")));
        assert!(probed);

        let unreadable = probe_ext4_candidate(4, || Err::<Option<()>, _>("device unreadable"));
        assert_eq!(unreadable, Err("device unreadable"));
    }

    #[test]
    fn data_scan_skips_optical_candidates_before_sysfs_or_device_io() {
        for name in ["sr0", "sr10"] {
            let mut touched = false;
            let result = probe_data_block_candidate(name, || {
                touched = true;
                probe_ext4_candidate(4, || Err::<Option<()>, _>("open failed"))
            });
            assert_eq!(result, Ok(None), "{name} is outside the Data scan");
            assert!(!touched, "{name} must not reach sysfs or /dev I/O");
        }
    }

    #[test]
    fn data_scan_propagates_open_failure_for_normal_virtio_candidate() {
        let result = probe_data_block_candidate("vdb", || {
            probe_ext4_candidate(4, || Err::<Option<()>, _>("open failed"))
        });
        assert_eq!(result, Err("open failed"));
    }

    #[test]
    fn uuid_scan_requires_exactly_one_candidate_and_classifies_zero_matches() {
        assert_eq!(require_single_uuid_match(1, true), Ok(()));
        assert_eq!(
            require_single_uuid_match(0, true),
            Err(CandidateCountFailure::FilesystemUuidMismatch)
        );
        assert_eq!(
            require_single_uuid_match(0, false),
            Err(CandidateCountFailure::NoExt4Candidate)
        );
        assert_eq!(
            require_single_uuid_match(2, true),
            Err(CandidateCountFailure::DeviceAmbiguous)
        );
    }

    #[test]
    fn data_scan_failure_labels_are_fixed_distinct_and_non_secret() {
        let labels = [
            DataScanFailure::SysfsEnumeration.label(),
            DataScanFailure::SysfsEntryUnreadable.label(),
            DataScanFailure::DeviceNodeUnavailable.label(),
            DataScanFailure::Ext4SuperblockUnreadable.label(),
            DataScanFailure::NoExt4Candidate.label(),
        ];
        assert_eq!(
            labels,
            [
                "sysfs_enumeration_failed",
                "sysfs_entry_unreadable",
                "device_node_unavailable",
                "ext4_superblock_unreadable",
                "ext4_candidate_not_found",
            ]
        );
        for (index, label) in labels.iter().enumerate() {
            assert!(label
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'));
            assert!(labels[index + 1..].iter().all(|other| other != label));
        }
    }

    #[test]
    fn device_node_diagnostics_classify_known_candidates_and_failed_operations() {
        assert_eq!(
            device_node_failure_diagnostic("vda", DeviceNodeOperation::NodeMetadata),
            "nagi-init: Data scan failed (device_class=virtio_block candidate=vda operation=node_metadata)"
        );
        assert_eq!(
            device_node_failure_diagnostic("vdb", DeviceNodeOperation::Open),
            "nagi-init: Data scan failed (device_class=virtio_block candidate=vdb operation=open)"
        );
        assert_eq!(
            device_node_failure_diagnostic("sr0", DeviceNodeOperation::FdMetadata),
            "nagi-init: Data scan failed (device_class=optical_block candidate=sr0 operation=fd_metadata)"
        );
        assert_eq!(
            device_node_failure_diagnostic("sda", DeviceNodeOperation::Open),
            "nagi-init: Data scan failed (device_class=scsi_block candidate=sda operation=open)"
        );
        assert_eq!(
            device_node_failure_diagnostic("nvme0n1", DeviceNodeOperation::Open),
            "nagi-init: Data scan failed (device_class=nvme_block candidate=nvme0n1 operation=open)"
        );
    }

    #[test]
    fn device_node_diagnostics_omit_unbounded_or_path_like_names() {
        let path_like = device_node_failure_diagnostic("../../secret", DeviceNodeOperation::Open);
        assert_eq!(
            path_like,
            "nagi-init: Data scan failed (device_class=other_block candidate=omitted operation=open)"
        );
        assert!(!path_like.contains("secret"));
        assert!(!path_like.contains("/"));

        let long_name = "a".repeat(33);
        let long = device_node_failure_diagnostic(&long_name, DeviceNodeOperation::FdMetadata);
        assert!(long.ends_with("candidate=omitted operation=fd_metadata)"));
        assert!(long.len() < 128);
    }

    #[test]
    fn mounted_root_must_match_uuid_candidate_device_and_be_a_distinct_ext4_mount() {
        let observed = MountIdentityObservation {
            parent_mount_id: 1,
            data_mount_id: 2,
            selected_rdev: 0x801,
            mounted_dev: 0x801,
            filesystem_magic: 0xef53,
        };
        assert_eq!(verify_mount_identity(observed), Ok(()));
        assert_eq!(
            verify_mount_identity(MountIdentityObservation {
                data_mount_id: 0,
                ..observed
            }),
            Err(MountIdentityFailure::MountIdUnavailable)
        );
        assert_eq!(
            verify_mount_identity(MountIdentityObservation {
                data_mount_id: observed.parent_mount_id,
                ..observed
            }),
            Err(MountIdentityFailure::MountIdNotDistinct)
        );
        assert_eq!(
            verify_mount_identity(MountIdentityObservation {
                mounted_dev: 0x802,
                ..observed
            }),
            Err(MountIdentityFailure::DeviceMismatch)
        );
        assert_eq!(
            verify_mount_identity(MountIdentityObservation {
                filesystem_magic: 0x6969,
                ..observed
            }),
            Err(MountIdentityFailure::WrongFilesystem)
        );
    }
}
