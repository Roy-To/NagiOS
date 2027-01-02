use super::*;
use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

fn space(blocks: u64, free: u64, available: u64) -> Space {
    Space {
        blocks,
        free,
        available,
        block_size: 4096,
    }
}

#[test]
fn the_reserve_covers_starts_after_ext4_keeps_its_own_share() {
    // A 128 MiB volume has 32768 blocks, of which ext4 keeps 655. About
    // 27600 are left after the journal and the other metadata.
    assert!(space(27_600, 0, 0).reserve_size() >= 655 + HELD_FOR_STARTS);
    // The share stops growing at 4096 blocks.
    assert_eq!(
        space(100_000_000, 0, 0).reserve_size(),
        4096 + HELD_FOR_STARTS
    );
}

#[test]
fn a_start_releases_only_when_it_needs_to_and_fills_only_when_there_is_plenty() {
    let size = space(27_600, 0, 0).reserve_size();
    let least = ext4_internal_reserve(27_600) + START_BLOCKS;
    for (free, available, held, expected) in [
        (0, 0, size, Step::Release),
        (least - 1, 0, size, Step::Release),
        // A start cut short while filling left some of the blocks.
        (0, 0, 1, Step::Release),
        (0, 0, 0, Step::Nothing),
        (least, 0, size, Step::Nothing),
        // What was given back is not taken again while space is short.
        (size, 0, 0, Step::Nothing),
        (20_000, size + LEFT_AFTER_FILL - 1, 0, Step::Nothing),
        (20_000, size + LEFT_AFTER_FILL, 0, Step::Fill),
        (20_000, size + LEFT_AFTER_FILL - 1, 1, Step::Fill),
        (20_000, 18_000, size, Step::Nothing),
    ] {
        assert_eq!(
            next_step(space(27_600, free, available), held),
            expected,
            "free={free} available={available} held={held}"
        );
    }
}

#[test]
fn a_file_that_is_not_the_reserve_is_left_alone() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let directory = TestDirectory::new("foreign");
    let root = File::open(&directory.0).unwrap();
    let reserve = directory.0.join(RESERVE_FILE);
    let other = directory.0.join("other");
    std::fs::write(&other, b"kept").unwrap();
    std::fs::set_permissions(&other, PermissionsExt::from_mode(0o600)).unwrap();

    symlink(&other, &reserve).unwrap();
    assert!(prepare(&root).is_err());
    std::fs::remove_file(&reserve).unwrap();

    std::fs::hard_link(&other, &reserve).unwrap();
    assert!(prepare(&root).is_err());
    std::fs::remove_file(&reserve).unwrap();

    std::fs::write(&reserve, b"kept").unwrap();
    std::fs::set_permissions(&reserve, PermissionsExt::from_mode(0o644)).unwrap();
    assert!(prepare(&root).is_err());

    assert_eq!(std::fs::read(&other).unwrap(), b"kept");
    assert_eq!(std::fs::read(&reserve).unwrap(), b"kept");
}

#[test]
fn saves_do_not_run_when_the_limit_cannot_be_set() {
    let mut served = false;
    let result = serve_limited(
        |allowed| {
            assert!(!allowed);
            Err(io::ErrorKind::PermissionDenied.into())
        },
        || served = true,
    );
    assert!(result.is_err());
    assert!(!served);

    assert!(serve_limited(|_| Ok(()), || served = true).is_ok());
    assert!(served);
}

#[test]
fn no_request_follows_a_deletion_that_could_not_restore_the_limit() {
    // Serve a deletion between two saves, as the Files owner does.
    let serve = |restores: bool| {
        let mut deletion = DeletionAccess {
            set_access: |allowed: bool| match allowed || restores {
                true => Ok(()),
                false => Err(io::ErrorKind::PermissionDenied.into()),
            },
            limited: true,
        };
        let mut done = Vec::new();
        for request in ["save", "delete", "save", "delete"] {
            if deletion.check_limited().is_err() {
                break;
            }
            if request == "delete" {
                deletion.with(|| done.push(request));
            } else {
                done.push(request);
            }
        }
        done
    };
    assert_eq!(serve(true), ["save", "delete", "save", "delete"]);
    assert_eq!(serve(false), ["save", "delete"]);
}

#[test]
fn a_deletion_runs_without_the_reserve_and_stays_limited() {
    let mut calls = Vec::new();
    let mut deletion = DeletionAccess {
        set_access: |allowed: bool| {
            calls.push(allowed);
            match allowed {
                true => Err(io::ErrorKind::PermissionDenied.into()),
                false => Ok(()),
            }
        },
        limited: true,
    };
    assert_eq!(deletion.with(|| 7), 7);
    assert!(deletion.check_limited().is_ok());
    assert_eq!(calls, [true, false]);
}

#[test]
fn a_refused_save_is_reported_once_and_only_when_there_was_no_room() {
    let mut refused = RefusedSaves::new();
    let room = |available| move || Ok(space(27_600, 2_000, available));
    assert_eq!(refused.check(room(LEAST_FOR_A_SAVE)), None);
    assert_eq!(
        refused.check(|| Err(io::ErrorKind::PermissionDenied.into())),
        None
    );
    assert_eq!(refused.check(room(LEAST_FOR_A_SAVE - 1)), Some(15));
    assert_eq!(refused.check(room(0)), None);
}

#[test]
#[ignore = "needs root, a loop device and ext4"]
fn a_full_ext4_volume_keeps_room_for_starts_and_deletions_but_not_saves() {
    let directory = TestDirectory::new("ext4");
    let volume = LoopVolume::mount(&directory.0);
    let mut root = volume.root();
    let file = |name: &str| volume.mounted.join(name);

    assert_eq!(prepare(&root).unwrap(), Reserve::Held);
    assert_eq!(prepare(&root).unwrap(), Reserve::Held);
    std::fs::write(file("kept"), b"kept").unwrap();

    // Saves stop at the blocks only root may use.
    let saves = file("saves");
    std::thread::scope(|scope| {
        scope.spawn(|| {
            set_reserve_access(false).unwrap();
            write_until_full(&saves);
        });
    });
    let space = Space::read(&root).unwrap();
    assert!(space.available < LEAST_FOR_A_SAVE, "{space:?}");
    assert!(!space.too_little_to_start(), "{space:?}");
    assert_eq!(prepare(&root).unwrap(), Reserve::Held);

    // Fill the rest the way nothing in the product can, then start again.
    write_until_full(&file("outside"));
    assert!(Space::read(&root).unwrap().too_little_to_start());
    assert!(write_blocks(&file("before"), START_BLOCKS).is_err());
    std::fs::remove_file(file("before")).unwrap();
    drop(root);
    volume.remount();
    root = volume.root();
    assert_eq!(prepare(&root).unwrap(), Reserve::Released);
    write_blocks(&file("start"), START_BLOCKS).unwrap();

    // Saves cannot use what was given back. A deletion can, and only then.
    std::thread::scope(|scope| {
        scope.spawn(|| {
            set_reserve_access(false).unwrap();
            assert!(write_blocks(&file("save"), 1).is_err());
            DeletionAccess::new()
                .with(|| write_blocks(&file("index"), 1))
                .unwrap();
            assert!(write_blocks(&file("save"), 1).is_err());
        });
    });

    // Deleting brings back both the saves and, at the next start, the reserve.
    std::fs::remove_file(&saves).unwrap();
    drop(root);
    volume.remount();
    root = volume.root();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            set_reserve_access(false).unwrap();
            write_blocks(&file("save"), 1).unwrap();
        });
    });
    assert_eq!(prepare(&root).unwrap(), Reserve::Held);
    assert_eq!(std::fs::read(file("kept")).unwrap(), b"kept");
}

fn write_blocks(path: &Path, blocks: u64) -> io::Result<()> {
    let mut file = File::create(path)?;
    for _ in 0..blocks {
        file.write_all(&[0x5a; 4096])?;
    }
    file.sync_all()
}

fn write_until_full(path: &Path) {
    let mut file = File::create(path).unwrap();
    // Freed and delayed blocks settle only after a sync, so try again after it.
    for _ in 0..3 {
        let error = loop {
            if let Err(error) = file.write_all(&[0x5a; 4096]) {
                break error;
            }
        };
        assert_eq!(error.kind(), io::ErrorKind::StorageFull, "{error}");
        file.sync_all().unwrap();
    }
}

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("nagi-start-reserve-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An ext4 volume on a loop device, mounted with the options Data uses.
struct LoopVolume {
    device: File,
    device_path: std::ffi::CString,
    mounted: PathBuf,
}

impl LoopVolume {
    const SET_FD: libc::Ioctl = 0x4c00;
    const CLEAR_FD: libc::Ioctl = 0x4c01;
    const GET_FREE: libc::Ioctl = 0x4c82;

    fn mount(directory: &Path) -> Self {
        let mut image = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(directory.join("image"))
            .unwrap();
        image.set_len(32 << 20).unwrap();
        for line in include_str!("linux_data_start_reserve_ext4.txt").lines() {
            if line.starts_with('#') {
                continue;
            }
            let (offset, hex) = line.split_once(' ').unwrap();
            let bytes: Vec<u8> = (0..hex.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
                .collect();
            image
                .seek(SeekFrom::Start(u64::from_str_radix(offset, 16).unwrap()))
                .unwrap();
            image.write_all(&bytes).unwrap();
        }
        image.sync_all().unwrap();

        let control = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/loop-control")
            .unwrap();
        // SAFETY: both descriptors are open, and these requests take integers.
        let number = unsafe { libc::ioctl(control.as_raw_fd(), Self::GET_FREE) };
        assert!(number >= 0, "{}", io::Error::last_os_error());
        let device_path = format!("/dev/loop{number}");
        let device = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&device_path)
            .unwrap();
        // SAFETY: as above.
        let set = unsafe { libc::ioctl(device.as_raw_fd(), Self::SET_FD, image.as_raw_fd()) };
        assert_eq!(set, 0, "{}", io::Error::last_os_error());
        let mounted = directory.join("data");
        std::fs::create_dir(&mounted).unwrap();
        let volume = Self {
            device,
            device_path: std::ffi::CString::new(device_path).unwrap(),
            mounted,
        };
        volume.attach();
        volume
    }

    fn target(&self) -> std::ffi::CString {
        std::ffi::CString::new(self.mounted.to_str().unwrap()).unwrap()
    }

    fn attach(&self) {
        let target = self.target();
        // SAFETY: every string is NUL-terminated and outlives the call.
        let mounted = unsafe {
            libc::mount(
                self.device_path.as_ptr(),
                target.as_ptr(),
                c"ext4".as_ptr(),
                0,
                MOUNT_OPTIONS.as_ptr().cast(),
            )
        };
        assert_eq!(mounted, 0, "{}", io::Error::last_os_error());
    }

    fn remount(&self) {
        // SAFETY: the target is NUL-terminated and this value mounted it.
        let unmounted = unsafe { libc::umount2(self.target().as_ptr(), 0) };
        assert_eq!(unmounted, 0, "{}", io::Error::last_os_error());
        self.attach();
    }

    fn root(&self) -> File {
        File::open(&self.mounted).unwrap()
    }
}

impl Drop for LoopVolume {
    fn drop(&mut self) {
        // SAFETY: this value mounted the target and attached the device.
        unsafe {
            libc::umount2(self.target().as_ptr(), libc::MNT_DETACH);
            libc::ioctl(self.device.as_raw_fd(), Self::CLEAR_FD);
        }
    }
}
