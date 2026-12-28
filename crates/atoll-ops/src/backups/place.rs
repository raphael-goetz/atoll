//! Where backups could go on this machine. Only looks, never writes: the person
//! who sets backups up may choose something else.

use std::{
    fs,
    path::{Path, PathBuf},
};

use schemars::JsonSchema;
use serde::Serialize;

/// Less than this is no place for backups.
const ROOM: u64 = 1 << 30;

/// A folder that does not exist yet, or is empty.
#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub(super) struct Suggestion {
    /// Full path on the host, outside the data folder.
    path: String,
    /// Free space there in bytes.
    free_bytes: u64,
    /// The folder survives a broken data disk.
    other_disk: bool,
}

struct Volume {
    device: String,
    mount: PathBuf,
    free: u64,
    /// Files can be written, and stay after a restart.
    durable: bool,
}

/// The disk a partition is on, as far as its name tells.
fn drive(device: &str) -> &str {
    let name = device.strip_prefix("/dev/").unwrap_or(device);
    let end = name.trim_end_matches(|c: char| c.is_ascii_digit());
    if end.len() == name.len() {
        return name;
    }
    // disk3s5, nvme0n1p2 and mmcblk0p1 separate the partition with a letter,
    // sda1 does not. Without a partition, nvme0n1 and disk3 stay whole.
    for (prefix, mark) in [("disk", 's'), ("nvme", 'p'), ("mmcblk", 'p')] {
        if let Some(rest) = name.strip_prefix(prefix) {
            return rest
                .find(mark)
                .map_or(name, |at| &name[..prefix.len() + at]);
        }
    }
    if ["sd", "hd", "vd", "xvd"].iter().any(|p| end.starts_with(p)) {
        end
    } else {
        name
    }
}

/// Where people and desktops mount disks for files. A system partition is no
/// place for backups.
fn for_files(mount: &Path) -> bool {
    [
        "/mnt",
        "/media",
        "/run/media",
        "/Volumes",
        "/srv",
        "/data",
        "/backup",
        "/backups",
    ]
    .iter()
    .any(|root| mount.starts_with(root))
}

fn choose(data: &Path, volumes: &[Volume], usable: impl Fn(&Path) -> bool) -> Option<Suggestion> {
    let own = volumes
        .iter()
        .filter(|volume| data.starts_with(&volume.mount))
        .max_by_key(|volume| volume.mount.components().count())?;
    let free_name = |parent: &Path, name: &str| {
        (1..10)
            .map(|n| match n {
                1 => parent.join(name),
                n => parent.join(format!("{name}-{n}")),
            })
            .find(|path| match fs::read_dir(path) {
                Ok(mut entries) => entries.next().is_none(),
                Err(error) => error.kind() == std::io::ErrorKind::NotFound,
            })
    };
    let elsewhere = volumes
        .iter()
        .filter(|volume| {
            volume.durable
                && volume.free >= ROOM
                && drive(&volume.device) != drive(&own.device)
                && for_files(&volume.mount)
                && !volume.mount.starts_with(data)
                && usable(&volume.mount)
        })
        .max_by_key(|volume| volume.free);
    if let Some(volume) = elsewhere
        && let Some(path) = free_name(&volume.mount, "atoll-backups")
    {
        return Some(Suggestion {
            path: path.to_string_lossy().into_owned(),
            free_bytes: volume.free,
            other_disk: true,
        });
    }
    let parent = data.parent().filter(|parent| usable(parent))?;
    Some(Suggestion {
        path: free_name(parent, "backups")?.to_string_lossy().into_owned(),
        free_bytes: own.free,
        other_disk: false,
    })
}

/// Whether the owner of the data folder may write here, without trying it.
/// Group rights are left out, so this can miss a folder but names none in vain.
#[cfg(unix)]
fn writable(folder: &Path, data: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(folder), Ok(data)) = (fs::metadata(folder), fs::metadata(data)) else {
        return false;
    };
    let owner = data.uid();
    folder.is_dir()
        && (owner == 0
            || folder.mode() & 0o003 == 0o003
            || (folder.uid() == owner && folder.mode() & 0o300 == 0o300))
}

#[cfg(not(unix))]
fn writable(folder: &Path, _: &Path) -> bool {
    fs::metadata(folder).is_ok_and(|entry| entry.is_dir() && !entry.permissions().readonly())
}

pub(super) fn suggest(data: &Path) -> Option<Suggestion> {
    let disks = sysinfo::Disks::new_with_refreshed_list().ok()?;
    let volumes: Vec<_> = disks
        .iter()
        .map(|disk| {
            let system = disk.file_system().to_string_lossy().to_lowercase();
            Volume {
                device: disk.name().to_string_lossy().into_owned(),
                mount: disk.mount_point().to_owned(),
                free: disk.available_space(),
                durable: !disk.is_read_only()
                    && !["tmpfs", "ramfs", "overlay", "squashfs"].contains(&system.as_str()),
            }
        })
        .collect();
    choose(data, &volumes, |folder| writable(folder, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(device: &str, mount: &str, gib: u64) -> Volume {
        Volume {
            device: device.into(),
            mount: mount.into(),
            free: gib << 30,
            durable: true,
        }
    }

    #[test]
    fn another_disk_wins_and_partitions_of_the_same_one_do_not_count() {
        let data = Path::new("/home/ada/.atoll/control");
        let mut volumes = vec![
            volume("/dev/nvme0n1p2", "/", 400),
            volume("/dev/nvme0n1p3", "/mnt/same", 900),
            volume("/dev/sda1", "/boot/efi", 800),
            volume("/dev/sdb1", "/mnt/small", 0),
            volume("/dev/sdc1", "/media/ada/stick", 50),
            volume("/dev/sdd1", "/mnt/big", 700),
        ];
        let chosen = choose(data, &volumes, |_| true).unwrap();
        assert_eq!(chosen.path, "/mnt/big/atoll-backups");
        assert_eq!(chosen.free_bytes, 700 << 30);
        assert!(chosen.other_disk);
        // One that this program cannot write is no suggestion.
        let chosen = choose(data, &volumes, |path| path != Path::new("/mnt/big")).unwrap();
        assert_eq!(chosen.path, "/media/ada/stick/atoll-backups");
        volumes[4].durable = false;
        volumes[5].durable = false;
        let chosen = choose(data, &volumes, |_| true).unwrap();
        assert_eq!(chosen.path, "/home/ada/.atoll/backups");
        assert_eq!((chosen.free_bytes, chosen.other_disk), (400 << 30, false));
        assert_eq!(choose(data, &volumes, |_| false), None);
        assert_eq!(choose(data, &[], |_| true), None);
    }

    #[test]
    fn partitions_belong_to_their_disk() {
        for (device, disk) in [
            ("/dev/sda1", "sda"),
            ("/dev/sda", "sda"),
            ("/dev/nvme0n1p2", "nvme0n1"),
            ("/dev/nvme0n1", "nvme0n1"),
            ("/dev/mmcblk0p1", "mmcblk0"),
            ("/dev/disk3s5s1", "disk3"),
            ("/dev/disk3", "disk3"),
            ("/dev/mapper/vg-home2", "mapper/vg-home2"),
            ("nas:/share1", "nas:/share1"),
        ] {
            assert_eq!(drive(device), disk);
        }
    }

    #[test]
    fn a_folder_in_use_is_left_alone_and_none_is_made() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("control");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(root.path().join("backups/objects")).unwrap();
        let volumes = [volume("/dev/sda1", "/", 5)];
        let chosen = choose(&data, &volumes, |folder| writable(folder, &data)).unwrap();
        let expected = root.path().join("backups-2");
        assert_eq!(Path::new(&chosen.path), expected);
        assert!(!expected.exists());
    }
}
