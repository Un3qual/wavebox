use std::{
    collections::{HashMap, HashSet},
    io,
    path::PathBuf,
};

use gpui::{Context, div, prelude::*, px, rgb};

use super::PreviewDeck;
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
        self.library.usb_selected = id
            .and_then(|id| devices.playlists.remove(id))
            .unwrap_or(default);
        self.library.sync_plan = None;
        self.library.device_review = None;
        self.library.usb_adoption = None;
        self.library.usb_check_issues.clear();
        self.library.message = None;
        cx.notify();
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
        },
        filesystem,
        read_only,
        capacity: None,
    })
}

pub(super) fn mounted_drives() -> io::Result<Vec<MountedDrive>> {
    #[cfg(target_os = "macos")]
    {
        let output = checked_output(Command::new("/sbin/mount").output()?)?;
        let mut drives: Vec<_> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(parse_mount)
            .filter(|drive| {
                fs::symlink_metadata(&drive.id.root).is_ok_and(|metadata| metadata.is_dir())
            })
            .collect();
        for drive in &mut drives {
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

impl DriveId {
    pub(super) fn check_mounted(&self) -> io::Result<()> {
        if mounted_drives()?.iter().any(|drive| &drive.id == self) {
            Ok(())
        } else {
            Err(io::Error::other(
                "This volume is no longer mounted at the same location. Refresh Devices.",
            ))
        }
    }

    pub(super) fn eject(&self) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        {
            self.check_mounted()?;
            let output = checked_output(
                Command::new("/usr/sbin/diskutil")
                    .args(["info", "-plist", &self.device])
                    .output()?,
            )?;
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
fn external_mount(plist: &str, root: &Path) -> bool {
    let Ok(document) = roxmltree::Document::parse_with_options(
        plist,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    ) else {
        return false;
    };
    let Some(dict) = document.root_element().first_element_child() else {
        return false;
    };
    let value = |key| {
        dict.children()
            .find(|node| node.has_tag_name("key") && node.text() == Some(key))
            .and_then(|node| node.next_sibling_element())
    };
    value("Internal").is_some_and(|node| node.has_tag_name("false"))
        && value("MountPoint")
            .and_then(|node| node.text())
            .is_some_and(|mount| Path::new(mount) == root)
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
}
