use std::{
    collections::{HashMap, HashSet},
    io,
    path::PathBuf,
};

use gpui::{Context, div, prelude::*, px, rgb};

use super::PreviewDeck;
use crate::catalog::usb_preferences;
use crate::desktop::{MUTED, SELECTED, header_button};

#[cfg(target_os = "macos")]
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct DriveId {
    pub(super) root: PathBuf,
    device: String,
    volume_uuid: Option<String>,
}

pub(super) struct MountedDrive {
    pub(super) id: DriveId,
    pub(super) filesystem: String,
    pub(super) read_only: bool,
    pub(super) capacity: Option<(u64, u64)>,
}

impl MountedDrive {
    pub(super) fn sync_layout(&self) -> Option<bool> {
        if self.read_only {
            return None;
        }
        match self.filesystem.as_str() {
            "hfs" => Some(true),
            "msdos" | "exfat" => Some(false),
            _ => None,
        }
    }

    pub(super) fn name(&self) -> String {
        self.id
            .root
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}

#[derive(Default)]
pub(super) struct DeviceWorkspace {
    roots: Vec<MountedDrive>,
    pub(super) selected: Option<DriveId>,
    playlists: HashMap<DriveId, HashSet<i64>>,
    loading: bool,
    error: Option<String>,
}

impl DeviceWorkspace {
    pub(super) fn drive(&self) -> Option<&MountedDrive> {
        let selected = self.selected.as_ref()?;
        self.roots.iter().find(|drive| &drive.id == selected)
    }

    fn unique_volume(&self, uuid: &str) -> Option<&DriveId> {
        let mut candidates = self
            .roots
            .iter()
            .filter(|drive| drive.id.volume_uuid.as_deref() == Some(uuid));
        let candidate = candidates.next()?;
        candidates.next().is_none().then_some(&candidate.id)
    }

    fn saved_volume<'a>(&self, id: &'a DriveId) -> Option<&'a str> {
        let uuid = id.volume_uuid.as_deref()?;
        (self.unique_volume(uuid) == Some(id)).then_some(uuid)
    }
}

impl PreviewDeck {
    pub(super) fn default_usb_selection(&self) -> HashSet<i64> {
        self.library
            .playlist_id()
            .into_iter()
            .filter(|id| {
                self.library
                    .playlists
                    .iter()
                    .any(|p| p.id == *id && !p.is_collection())
            })
            .collect()
    }

    pub(super) fn refresh_devices(&mut self, cx: &mut Context<Self>) {
        if self.library.devices.loading {
            return;
        }
        self.library.devices.loading = true;
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async { mounted_drives() })
                .await;
            let _ = view.update(cx, |deck, cx| {
                let devices = &mut deck.library.devices;
                devices.loading = false;
                match result {
                    Ok(drives) => {
                        devices.roots = drives;
                        devices.error = None;
                        if let Some(previous) = &devices.selected
                            && devices.drive().is_none()
                        {
                            if let Some(moved) = previous
                                .volume_uuid
                                .as_deref()
                                .and_then(|uuid| devices.unique_volume(uuid))
                            {
                                devices.selected = Some(moved.clone());
                                deck.clear_device_preview();
                            } else {
                                deck.select_device(None, cx);
                            }
                        }
                    }
                    Err(error) => {
                        devices.roots.clear();
                        devices.error = Some(format!("Could not list volumes. {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn select_device(&mut self, id: Option<&DriveId>, cx: &mut Context<Self>) {
        if self.library.busy || self.library.devices.selected.as_ref() == id {
            return;
        }
        let default = self.default_usb_selection();
        let devices = &mut self.library.devices;
        if let Some(previous) = std::mem::replace(&mut devices.selected, id.cloned()) {
            devices
                .playlists
                .insert(previous, std::mem::take(&mut self.library.usb_selected));
        }
        let remembered = id.map_or(Ok(None), |id| {
            if let Some(choices) = devices.playlists.remove(id) {
                return Ok(Some(choices));
            }
            devices.saved_volume(id).map_or(Ok(None), |volume| {
                usb_preferences::load(&self.library.path, volume)
            })
        });
        self.clear_device_preview();
        self.library.usb_selected = match remembered {
            Ok(choices) => choices.unwrap_or(default),
            Err(error) => {
                self.library.message =
                    Some(format!("Could not load playlists for this USB. {error}"));
                default
            }
        };
        self.library.usb_selected.retain(|id| {
            self.library
                .playlists
                .iter()
                .any(|playlist| playlist.id == *id && !playlist.is_collection())
        });
        cx.notify();
    }

    fn clear_device_preview(&mut self) {
        self.library.sync_plan = None;
        self.library.device_review = None;
        self.library.usb_adoption = None;
        self.library.usb_check_issues.clear();
        self.library.message = None;
    }

    pub(super) fn remember_usb_selection(&mut self) {
        let devices = &self.library.devices;
        if let Some(volume) = devices
            .selected
            .as_ref()
            .and_then(|id| devices.saved_volume(id))
            && let Err(error) =
                usb_preferences::save(&self.library.path, volume, &self.library.usb_selected)
        {
            self.library.message = Some(format!(
                "Could not remember playlists for this USB. {error}"
            ));
        }
    }

    fn eject_device(&mut self, id: DriveId, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        self.library.sync_plan = None;
        self.library.usb_adoption = None;
        self.library.busy = true;
        self.library.message = Some("Ejecting volume…".into());
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { id.eject() })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.library.busy = false;
                deck.library.message = Some(match result {
                    Ok(()) => {
                        deck.library.device_review = None;
                        "Volume ejected".into()
                    }
                    Err(error) => format!("Could not eject volume. {error}"),
                });
                deck.refresh_devices(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn mounted_devices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let devices = &self.library.devices;
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(div().flex_1().text_xs().child("Mounted volumes"))
                    .child(
                        header_button("refresh-usb-devices", "Refresh")
                            .h_6()
                            .px_1()
                            .text_xs()
                            .on_click(cx.listener(|deck, _, _, cx| deck.refresh_devices(cx))),
                    ),
            )
            .when(devices.roots.is_empty(), |panel| {
                panel.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(if devices.loading {
                            "Looking for volumes…".to_owned()
                        } else {
                            devices
                                .error
                                .clone()
                                .unwrap_or_else(|| "No mounted devices".into())
                        }),
                )
            })
            .child(
                div()
                    .id("mounted-usb-devices")
                    .overflow_y_scroll()
                    .max_h(px(88.0))
                    .child(
                        header_button("other-usb-folder", "Other folder")
                            .w_full()
                            .h_6()
                            .px_1()
                            .text_xs()
                            .when(devices.selected.is_none(), |button| {
                                button.bg(rgb(SELECTED))
                            })
                            .on_click(cx.listener(|deck, _, _, cx| deck.select_device(None, cx))),
                    )
                    .children(devices.roots.iter().enumerate().map(|(index, drive)| {
                        let id = drive.id.clone();
                        header_button(("mounted-usb-device", index), drive.name())
                            .w_full()
                            .h_6()
                            .px_1()
                            .text_xs()
                            .truncate()
                            .when(devices.selected.as_ref() == Some(&id), |button| {
                                button.bg(rgb(SELECTED))
                            })
                            .on_click(
                                cx.listener(move |deck, _, _, cx| {
                                    deck.select_device(Some(&id), cx)
                                }),
                            )
                    })),
            );

        if let Some(drive) = devices.drive() {
            let drive_id = drive.id.clone();
            let mut details = match drive.filesystem.as_str() {
                "hfs" => "HFS+".to_owned(),
                "msdos" => "FAT".to_owned(),
                "exfat" => "exFAT".to_owned(),
                other => other.to_owned(),
            };
            if drive.read_only {
                details.push_str(" · Read-only");
            }
            if let Some((free, total)) = drive.capacity {
                let gib = 1_073_741_824.0;
                details.push_str(&format!(
                    " · {:.1}/{:.1} GiB free",
                    free as f64 / gib,
                    total as f64 / gib
                ));
            }
            panel = panel
                .child(div().text_xs().text_color(rgb(MUTED)).child(details))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .child(
                            header_button("inspect-mounted-usb", "Inspect")
                                .h_6()
                                .px_1()
                                .text_xs()
                                .on_click(cx.listener(|deck, _, _, cx| {
                                    deck.review_usb_from_workspace(false, cx)
                                })),
                        )
                        .child(
                            header_button("browse-mounted-usb", "Playlists")
                                .h_6()
                                .px_1()
                                .text_xs()
                                .on_click(cx.listener(|deck, _, _, cx| {
                                    deck.review_usb_from_workspace(true, cx)
                                })),
                        )
                        .child(
                            header_button("recover-mounted-usb", "Recover")
                                .h_6()
                                .px_1()
                                .text_xs()
                                .on_click(cx.listener(|deck, _, _, cx| {
                                    let selected = deck.library.devices.selected.clone();
                                    deck.choose_sync_drive(None, selected, cx);
                                })),
                        )
                        .child(
                            header_button("eject-mounted-usb", "Eject")
                                .h_6()
                                .px_1()
                                .text_xs()
                                .on_click(cx.listener(move |deck, _, _, cx| {
                                    deck.eject_device(drive_id.clone(), cx)
                                })),
                        ),
                );
        } else {
            panel = panel.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        header_button("inspect-usb", "Inspect USB…")
                            .h_6()
                            .px_1()
                            .text_xs()
                            .on_click(cx.listener(|deck, _, _, cx| deck.choose_inspect_device(cx))),
                    )
                    .child(
                        header_button("import-usb-playlist", "USB playlists…")
                            .h_6()
                            .px_1()
                            .text_xs()
                            .on_click(
                                cx.listener(|deck, _, _, cx| deck.choose_import_usb_playlist(cx)),
                            ),
                    ),
            );
        }
        panel
    }
}

#[cfg(target_os = "macos")]
fn parse_mount(line: &str) -> Option<MountedDrive> {
    let (location, options) = line.rsplit_once(" (")?;
    let (device, root) = location.split_once(" on ")?;
    let identifier = device.strip_prefix("/dev/disk")?;
    if identifier.is_empty()
        || !identifier.bytes().next()?.is_ascii_digit()
        || !identifier
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b's')
    {
        return None;
    }
    let root = PathBuf::from(root);
    if root.parent()? != Path::new("/Volumes") {
        return None;
    }
    let mut options = options.strip_suffix(')')?.split(", ");
    let filesystem = options.next()?.to_owned();
    let read_only = options.any(|option| option == "read-only");
    Some(MountedDrive {
        id: DriveId {
            root,
            device: device.to_owned(),
            volume_uuid: None,
        },
        filesystem,
        read_only,
        capacity: None,
    })
}

pub(super) fn mounted_drives() -> io::Result<Vec<MountedDrive>> {
    #[cfg(target_os = "macos")]
    {
        let mut drives = drive_mounts()?;
        for drive in &mut drives {
            if matches!(drive.filesystem.as_str(), "hfs" | "msdos" | "exfat") {
                drive.id.volume_uuid = drive.id.read_volume_uuid();
            }
            drive.capacity = rustix::fs::statvfs(&drive.id.root).ok().map(|stats| {
                (
                    stats.f_bavail.saturating_mul(stats.f_frsize),
                    stats.f_blocks.saturating_mul(stats.f_frsize),
                )
            });
        }
        drives.sort_by(|a, b| a.id.root.cmp(&b.id.root));
        Ok(drives)
    }
    #[cfg(not(target_os = "macos"))]
    Ok(Vec::new())
}

#[cfg(target_os = "macos")]
fn drive_mounts() -> io::Result<Vec<MountedDrive>> {
    let output = checked_output(Command::new("/sbin/mount").output()?)?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(parse_mount)
        .filter(|drive| {
            fs::symlink_metadata(&drive.id.root).is_ok_and(|metadata| metadata.is_dir())
        })
        .collect())
}

impl DriveId {
    pub(super) fn check_mounted(&self) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        if drive_mounts()?
            .iter()
            .any(|drive| drive.id.root == self.root && drive.id.device == self.device)
            && (self.volume_uuid.is_none() || self.read_volume_uuid() == self.volume_uuid)
        {
            return Ok(());
        }
        Err(io::Error::other(
            "This volume is no longer mounted at the same location. Refresh Devices.",
        ))
    }

    #[cfg(target_os = "macos")]
    fn disk_info(&self) -> io::Result<Output> {
        checked_output(
            Command::new("/usr/sbin/diskutil")
                .args(["info", "-plist", &self.device])
                .output()?,
        )
    }

    #[cfg(target_os = "macos")]
    fn read_volume_uuid(&self) -> Option<String> {
        let info = self.disk_info().ok()?;
        volume_uuid(std::str::from_utf8(&info.stdout).ok()?, &self.root)
    }

    pub(super) fn eject(&self) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        {
            self.check_mounted()?;
            let output = self.disk_info()?;
            let xml = String::from_utf8_lossy(&output.stdout);
            if !external_mount(&xml, &self.root) {
                return Err(io::Error::other(
                    "macOS could not verify this as an external volume. Eject it in Finder.",
                ));
            }
            checked_output(
                Command::new("/usr/sbin/diskutil")
                    .args(["eject", &self.device])
                    .output()?,
            )?;
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        Err(io::Error::other(
            "Use your system’s volume manager to eject this device.",
        ))
    }
}

#[cfg(target_os = "macos")]
fn disk_plist(plist: &str) -> Result<roxmltree::Document<'_>, roxmltree::Error> {
    roxmltree::Document::parse_with_options(
        plist,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
}

#[cfg(target_os = "macos")]
fn plist_value<'a, 'input>(
    document: &'a roxmltree::Document<'input>,
    key: &str,
) -> Option<roxmltree::Node<'a, 'input>> {
    document
        .root_element()
        .first_element_child()?
        .children()
        .find(|node| node.has_tag_name("key") && node.text() == Some(key))?
        .next_sibling_element()
}

#[cfg(target_os = "macos")]
fn known_mount(document: &roxmltree::Document<'_>, root: &Path) -> bool {
    plist_value(document, "MountPoint")
        .and_then(|node| node.text())
        .is_some_and(|mount| Path::new(mount) == root)
}

#[cfg(target_os = "macos")]
fn external_mount(plist: &str, root: &Path) -> bool {
    disk_plist(plist).is_ok_and(|document| {
        plist_value(&document, "Internal").is_some_and(|node| node.has_tag_name("false"))
            && known_mount(&document, root)
    })
}

#[cfg(target_os = "macos")]
fn volume_uuid(plist: &str, root: &Path) -> Option<String> {
    let document = disk_plist(plist).ok()?;
    let uuid = plist_value(&document, "VolumeUUID")?.text()?;
    (known_mount(&document, root)
        && uuid.len() == 36
        && uuid != "00000000-0000-0000-0000-000000000000"
        && uuid.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        }))
    .then(|| uuid.to_ascii_uppercase())
}

#[cfg(target_os = "macos")]
fn checked_output(output: Output) -> io::Result<Output> {
    if output.status.success() {
        Ok(output)
    } else {
        Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ))
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn mount_listing_recognizes_usb_filesystems_and_ignores_network_and_system_mounts() {
        let hfs =
            parse_mount("/dev/disk9s1 on /Volumes/Show (Side B) (hfs, local, journaled)").unwrap();
        assert_eq!(hfs.id.root, Path::new("/Volumes/Show (Side B)"));
        assert_eq!(hfs.sync_layout(), Some(true));
        let fat = parse_mount("/dev/disk8s1 on /Volumes/Tracks (msdos, local, read-only)").unwrap();
        assert_eq!(fat.sync_layout(), None);
        assert!(parse_mount("/dev/disk3s1 on / (apfs, local, read-only)").is_none());
        assert!(parse_mount("//dj@host/Share on /Volumes/Share (smbfs, nodev)").is_none());
    }

    #[test]
    fn eject_requires_diskutil_to_confirm_the_same_external_mount() {
        let plist = |internal: &str| {
            format!(
                "<?xml version=\"1.0\"?><!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\"><plist><dict><key>Internal</key><{internal}/><key>MountPoint</key><string>/Volumes/A &amp; B</string></dict></plist>"
            )
        };
        assert!(external_mount(&plist("false"), Path::new("/Volumes/A & B")));
        assert!(!external_mount(&plist("true"), Path::new("/Volumes/A & B")));
        assert!(!external_mount(
            &plist("false"),
            Path::new("/Volumes/Other")
        ));
    }

    #[test]
    fn remounted_volume_keeps_its_identity_and_clones_are_ambiguous() {
        let mut before = parse_mount("/dev/disk4s1 on /Volumes/Set (msdos, local)").unwrap();
        let mut after = parse_mount("/dev/disk5s1 on /Volumes/Renamed (msdos, local)").unwrap();
        let info = |root: &Path| {
            format!(
                "<plist><dict><key>MountPoint</key><string>{}</string><key>VolumeUUID</key><string>4ee20d77-02cb-3c78-8974-1c090abf7dd8</string></dict></plist>",
                root.display()
            )
        };
        before.id.volume_uuid = volume_uuid(&info(&before.id.root), &before.id.root);
        after.id.volume_uuid = volume_uuid(&info(&after.id.root), &after.id.root);
        assert_ne!(before.id, after.id);
        let expected = "4EE20D77-02CB-3C78-8974-1C090ABF7DD8";
        assert_eq!(after.id.volume_uuid.as_deref(), Some(expected));
        assert_eq!(volume_uuid(&info(&after.id.root), &before.id.root), None);
        let mut workspace = DeviceWorkspace {
            selected: Some(before.id.clone()),
            roots: vec![after],
            ..DeviceWorkspace::default()
        };
        assert_eq!(
            workspace.unique_volume(expected),
            Some(&workspace.roots[0].id)
        );
        workspace.roots.push(before);
        assert_eq!(workspace.unique_volume(expected), None);
        assert_eq!(workspace.saved_volume(&workspace.roots[0].id), None);
    }
}
