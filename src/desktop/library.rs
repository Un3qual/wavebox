mod analysis;
mod backup;
mod device;
mod duplicates;
mod files;
mod folder_columns;
mod link;
mod local;
mod m3u;
mod migration;
mod navigation;
mod palette;
mod queue;
mod related;
mod split;
mod strips;
mod tags;
mod track_actions;
mod usb;
mod volumes;

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
};

use gpui::{
    AsyncApp, Context, Div, Entity, FocusHandle, ScrollStrategy, SharedString, Stateful, Task,
    UniformListScrollHandle, WeakEntity, Window, div, prelude::*, px, rgb,
};

use crate::{
    CatalogPlaylist, CatalogTrack, SmartPlaylistRules,
    catalog::{CatalogPage, catalog_navigation, catalog_playlist_candidates},
    catalog_tracks, import_rekordbox_playlist, rekordbox_playlist_paths,
};

use super::{
    ACCENT, Browser, LINE, MUTED, PreviewDeck, SELECTED, SURFACE, TextField, ToolbarMenu, TrackId,
    TrackPane, TrackRow, dialog,
};
pub(super) use local::{Change, PlaylistWrite};
pub(super) use navigation::Category;
pub(super) use related::RelatedRank;
pub(super) use strips::STRIP_WIDTH;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrackSource {
    AllTracks,
    Playlist(i64),
    Related,
}

impl TrackSource {
    fn playlist_id(self) -> Option<i64> {
        match self {
            Self::Playlist(id) => Some(id),
            _ => None,
        }
    }

    fn read_rows(self, catalog: &Path) -> crate::catalog::Result<BrowseRows> {
        let (tracks, rules) = if let Some(id) = self.playlist_id() {
            // Keep all candidates so metadata and preparation edits can change membership.
            catalog_playlist_candidates(catalog, id)?
        } else if catalog.try_exists()? {
            (catalog_tracks(catalog)?, None)
        } else {
            return Ok(Vec::new().into());
        };
        Ok(BrowseRows::catalog(tracks, rules))
    }
}

pub(super) struct BrowserPane {
    source: TrackSource,
    folders: folder_columns::FolderColumns,
    pub(super) browser: Browser,
    pub(super) search: Entity<TextField>,
    pub(super) focus: FocusHandle,
    pub(super) scroll: UniformListScrollHandle,
    load: Option<Task<()>>,
    error: Option<String>,
}

impl BrowserPane {
    pub(super) fn new(pane: TrackPane, window: &mut Window, cx: &mut Context<PreviewDeck>) -> Self {
        let (id, placeholder) = match pane {
            TrackPane::Main => ("track-search", "Search tracks"),
            TrackPane::Split => ("split-search", "Search right pane"),
        };
        let search = cx.new(|cx| TextField::new(id, "TrackSearch", placeholder, window, cx));
        cx.observe(&search, move |deck, input, cx| {
            let pane = deck.pane_mut(pane);
            if pane.browser.filter(&input.read(cx).text) {
                pane.reveal(ScrollStrategy::Top);
                cx.notify();
            }
        })
        .detach();
        Self {
            source: TrackSource::AllTracks,
            folders: folder_columns::FolderColumns::default(),
            browser: Browser::default(),
            search,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            load: None,
            error: None,
        }
    }

    fn playlist_id(&self) -> Option<i64> {
        self.source.playlist_id()
    }

    pub(super) fn reveal(&self, strategy: ScrollStrategy) {
        if let Some(row) = self.browser.selected_visible() {
            self.scroll.scroll_to_item(row, strategy);
        }
    }
}

pub(super) struct Library {
    pub path: PathBuf,
    pub playlists: Vec<CatalogPlaylist>,
    pub message: Option<String>,
    pub busy: bool,
    pub(super) rekordbox_report: Option<crate::RekordboxMigrationReport>,
    files: files::FileBrowser,
    tags: tags::Tags,
    pub(super) related: Option<related::RelatedTracks>,
    restore_related_selection: Option<(TrackSource, TrackId)>,
    import: Option<ImportPicker>,
    m3u_issues: Vec<crate::M3uIssue>,
    playlist_search: Entity<TextField>,
    pub(super) name: Entity<TextField>,
    pub(super) organizer: local::Organizer,
    palette: palette::PlaylistPalette,
    queue: queue::SetQueue,
    navigation: navigation::Navigation,
    queue_focus: FocusHandle,
    link: link::LinkDiscovery,
    #[cfg(target_os = "macos")]
    rx3_usb: link::Rx3Usb,
    usb_options: bool,
    usb_sync_mode: bool,
    usb_settings: Option<crate::UsbMySettingsProfile>,
    usb_edit_settings: bool,
    usb_selected: HashSet<i64>,
    devices: volumes::DeviceWorkspace,
    usb_review: Option<usb::UsbReview>,
    pub exported: Option<PathBuf>,
    pub missing: Option<Vec<crate::MissingMediaTrack>>,
    pub device_review: Option<device::DeviceView>,
    pub(in crate::desktop) duplicates: Option<duplicates::DuplicateReview>,
    pub analysis: analysis::BatchAnalysis,
    pub(super) split_open: bool,
    pub(super) strips: strips::PreviewStrips,
    pub(super) track_menu: Option<track_actions::TrackMenu>,
    collapsed_folders: HashMap<String, HashSet<Vec<String>>>,
}

struct ImportPicker {
    source: PathBuf,
    paths: Vec<Vec<String>>,
}

#[derive(Clone, Copy)]
enum PlaylistItem<'a> {
    Folder(&'a [String]),
    Playlist(&'a CatalogPlaylist),
}

impl<'a> PlaylistItem<'a> {
    fn path(self) -> &'a [String] {
        match self {
            Self::Folder(path) => path,
            Self::Playlist(playlist) => &playlist.path,
        }
    }
}

pub(super) struct PlaylistTree<'a> {
    entries: Vec<(Option<&'a str>, PlaylistItem<'a>)>,
    sources: BTreeSet<&'a str>,
    path_counts: HashMap<&'a [String], usize>,
}

impl<'a> PlaylistTree<'a> {
    fn new(native_folders: &'a [Vec<String>], playlists: &'a [CatalogPlaylist]) -> Self {
        let mut entries = Vec::new();
        let mut paths = HashSet::new();
        let mut sources = BTreeSet::new();
        let mut path_counts = HashMap::new();
        for playlist in playlists {
            let source = (!playlist.is_native()).then_some(playlist.source.as_str());
            if let Some(source) = source.filter(|_| !playlist.is_collection()) {
                sources.insert(source);
            }
            for depth in 1..playlist.path.len() {
                let folder = &playlist.path[..depth];
                if paths.insert((source, folder)) {
                    entries.push((source, PlaylistItem::Folder(folder)));
                }
            }
            entries.push((source, PlaylistItem::Playlist(playlist)));
            *path_counts.entry(playlist.path.as_slice()).or_insert(0) += 1;
        }
        for path in native_folders {
            for depth in 1..=path.len() {
                let folder = &path[..depth];
                if paths.insert((None, folder)) {
                    entries.push((None, PlaylistItem::Folder(folder)));
                }
            }
        }
        Self {
            entries,
            sources,
            path_counts,
        }
    }

    fn children<'b>(
        &'b self,
        parent: &'b [String],
    ) -> impl Iterator<Item = (Option<&'a str>, PlaylistItem<'a>)> + Clone + 'b {
        self.entries.iter().copied().filter(move |(_, item)| {
            item.path()
                .split_last()
                .is_some_and(|(_, path)| path == parent)
        })
    }

    fn source_label<'b>(&self, source: &'b str) -> &'b str {
        source
            .match_indices(std::path::is_separator)
            .rev()
            .map(|(index, _)| &source[index + 1..])
            .find(|suffix| {
                !suffix.is_empty()
                    && !self
                        .sources
                        .iter()
                        .any(|&other| other != source && Path::new(other).ends_with(suffix))
            })
            .unwrap_or(source)
    }

    fn source_caption<'b>(&self, playlist: &'b CatalogPlaylist) -> Option<&'b str> {
        (self
            .path_counts
            .get(playlist.path.as_slice())
            .copied()
            .unwrap_or(0)
            > 1)
        .then(|| {
            if playlist.is_native() {
                "Wavebox"
            } else {
                self.source_label(&playlist.source)
            }
        })
    }
}

impl Library {
    pub(super) fn playlist_tree(&self) -> PlaylistTree<'_> {
        PlaylistTree::new(&self.organizer.folders, &self.playlists)
    }

    pub fn new(path: PathBuf, window: &mut Window, cx: &mut Context<PreviewDeck>) -> Self {
        let playlist_search = cx.new(|cx| {
            TextField::new(
                "playlist-search",
                "TrackFilter",
                "Find playlists",
                window,
                cx,
            )
        });
        cx.observe(&playlist_search, |_, _, cx| cx.notify())
            .detach();
        Self {
            path,
            playlists: Vec::new(),
            message: None,
            busy: false,
            rekordbox_report: None,
            files: files::FileBrowser::default(),
            tags: tags::Tags::new(window, cx),
            related: None,
            restore_related_selection: None,
            import: None,
            m3u_issues: Vec::new(),
            playlist_search,
            name: cx.new(|cx| TextField::new("playlist-name", "PlaylistName", "Name", window, cx)),
            organizer: local::Organizer::default(),
            palette: palette::PlaylistPalette::default(),
            queue: queue::SetQueue::default(),
            queue_focus: cx.focus_handle(),
            link: link::LinkDiscovery::default(),
            #[cfg(target_os = "macos")]
            rx3_usb: link::Rx3Usb::default(),
            usb_options: false,
            usb_sync_mode: false,
            usb_settings: None,
            usb_edit_settings: false,
            usb_selected: HashSet::new(),
            devices: volumes::DeviceWorkspace::default(),
            usb_review: None,
            exported: None,
            missing: None,
            device_review: None,
            duplicates: None,
            analysis: analysis::BatchAnalysis::default(),
            split_open: false,
            strips: strips::PreviewStrips::default(),
            navigation: navigation::Navigation::default(),
            track_menu: None,
            collapsed_folders: HashMap::new(),
        }
    }
}

impl PreviewDeck {
    pub(super) fn pane(&self, pane: TrackPane) -> &BrowserPane {
        match pane {
            TrackPane::Main => &self.main,
            TrackPane::Split => &self.split,
        }
    }

    pub(super) fn pane_mut(&mut self, pane: TrackPane) -> &mut BrowserPane {
        match pane {
            TrackPane::Main => &mut self.main,
            TrackPane::Split => &mut self.split,
        }
    }

    fn close_split(&mut self) {
        self.library.split_open = false;
        self.split.folders.open = false;
        self.split.load = None;
    }

    pub(super) fn visible_panes(&self) -> impl Iterator<Item = &BrowserPane> {
        std::iter::once(&self.main).chain(self.library.split_open.then_some(&self.split))
    }

    pub(super) fn playlist_id(&self) -> Option<i64> {
        self.main.playlist_id()
    }

    pub(super) fn active_playlist(&self) -> Option<&CatalogPlaylist> {
        let id = self.playlist_id()?;
        self.library
            .playlists
            .iter()
            .find(|playlist| playlist.id == id)
    }

    fn open_library_source(&mut self, source: TrackSource) {
        self.main.source = source;
        self.library.track_menu = None;
        if source != TrackSource::Related {
            self.library.related = None;
        }
        self.library.import = None;
        self.library.m3u_issues.clear();
        self.library.organizer.cancel_edit();
        self.library.missing = None;
        self.library.device_review = None;
        self.library.duplicates = None;
        self.library.usb_options = false;
        self.library.usb_review = None;
        self.library.exported = None;
        self.library.message = None;
    }

    pub(super) fn take_related_selection(&mut self) -> Option<TrackId> {
        let (source, id) = self.library.restore_related_selection.take()?;
        (self.main.source == source).then_some(id)
    }

    pub(super) fn related_tracks(&self) -> Option<&related::RelatedTracks> {
        self.library
            .related
            .as_ref()
            .filter(|_| self.main.source == TrackSource::Related)
    }
}

pub(super) fn default_catalog_path() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let data = if cfg!(target_os = "macos") {
        home.map(|home| home.join("Library/Application Support"))
    } else if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| home.map(|home| home.join(".local/share")))
    };
    data.unwrap_or_else(|| PathBuf::from("."))
        .join("Wavebox/catalog.sqlite")
}

pub(super) struct BrowseRows {
    pub rows: Vec<TrackRow>,
    pub rules: Option<SmartPlaylistRules>,
}

impl BrowseRows {
    fn catalog(tracks: Vec<CatalogTrack>, rules: Option<SmartPlaylistRules>) -> Self {
        Self {
            rows: tracks.into_iter().map(TrackRow::from).collect(),
            rules,
        }
    }
}

impl From<Vec<TrackRow>> for BrowseRows {
    fn from(rows: Vec<TrackRow>) -> Self {
        Self { rows, rules: None }
    }
}

fn playlist_label(path: &[String]) -> String {
    if path.is_empty() {
        "Collection".to_owned()
    } else {
        path.join(" › ")
    }
}

pub(super) fn prepare_catalog(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}

impl PreviewDeck {
    pub(super) fn restore_catalog(&mut self, cx: &mut Context<Self>) {
        let catalog = self.library.path.clone();
        self.library_work(
            "Reading library…",
            move || catalog_navigation(&catalog, |_| Ok(Some(CatalogPage::Initial))),
            |deck, result, cx| {
                let rows = result.and_then(|navigation| {
                    deck.library.organizer.folders = navigation.folders;
                    deck.library.playlists = navigation.playlists;
                    navigation.rows
                });
                match rows {
                    Ok(Some((tracks, rules))) => deck.show_track_source(
                        deck.library
                            .playlists
                            .first()
                            .map_or(TrackSource::AllTracks, |playlist| {
                                TrackSource::Playlist(playlist.id)
                            }),
                        BrowseRows::catalog(tracks, rules),
                        cx,
                    ),
                    Ok(None) => deck.library.message = None,
                    Err(error) => {
                        deck.library.message = Some(format!("Could not open catalog: {error}"))
                    }
                }
            },
            cx,
        );
    }

    pub(super) fn library_task<T: 'static>(
        &mut self,
        work: impl AsyncFnOnce(&WeakEntity<Self>, &mut AsyncApp) -> T + 'static,
        finish: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.library.busy = true;
        self.run_task(
            work,
            move |deck, result, cx| {
                deck.library.busy = false;
                finish(deck, result, cx);
            },
            cx,
        );
    }

    pub(super) fn library_work<T: Send + 'static>(
        &mut self,
        progress: impl Into<String>,
        work: impl FnOnce() -> T + Send + 'static,
        finish: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.library.message = Some(progress.into());
        self.library_task(dialog::background(work), finish, cx);
    }

    pub(super) fn choose_rekordbox(&mut self, cx: &mut Context<Self>) {
        if self.library.busy {
            return;
        }
        self.library.message = None;
        let chooser = dialog::open(
            cx,
            dialog::Open::Either,
            "Choose Rekordbox XML, master.db, or a library backup ZIP or folder",
        );
        self.library_task(
            dialog::work(chooser, |source| {
                if migration::is_rekordbox_database(&source) {
                    return Ok((source, None));
                }
                rekordbox_playlist_paths(&source).map(|paths| (source, Some(paths)))
            }),
            |deck, result, cx| match result {
                Ok(Some((source, None))) => deck.import_collection(source, cx),
                Ok(Some((source, Some(paths)))) => {
                    deck.library.import = Some(ImportPicker { source, paths });
                }
                Ok(None) => {}
                Err(error) => {
                    deck.library.message = Some(format!("Could not open Rekordbox source: {error}"))
                }
            },
            cx,
        );
    }

    fn import_selected(&mut self, source: PathBuf, path: Vec<String>, cx: &mut Context<Self>) {
        self.write_playlist(PlaylistWrite::ImportPlaylist, cx, move |catalog| {
            prepare_catalog(&catalog)?;
            let report = import_rekordbox_playlist(&source, &catalog, &path)?;
            let mut change = Change::open(report.playlist_id);
            change.import_analysis = Some(analysis::AnalysisScope::playlists([report.playlist_id]));
            change.message = (!report.warnings.is_empty()).then(|| {
                let media = report
                    .warnings
                    .iter()
                    .filter(|warning| matches!(warning.kind, "missing_media" | "unavailable_media"))
                    .count();
                let unsupported = report.warnings.len() - media;
                match (media, unsupported) {
                    (0, _) => format!("{unsupported} unsupported position marks"),
                    (_, 0) => format!("{media} unavailable tracks"),
                    (_, _) => format!(
                        "{media} unavailable tracks · {unsupported} unsupported position marks"
                    ),
                }
            });
            Ok(change)
        });
    }

    pub(in crate::desktop) fn refresh_sampler_import(&mut self, cx: &mut Context<Self>) {
        if self.main.source == TrackSource::AllTracks {
            self.open_all_tracks(cx);
        }
        self.refresh_split_browser(cx);
    }

    pub(super) fn open_all_tracks(&mut self, cx: &mut Context<Self>) {
        self.read_pane_source(TrackPane::Main, TrackSource::AllTracks, false, cx);
    }

    pub(super) fn open_playlist(&mut self, id: i64, cx: &mut Context<Self>) {
        self.read_pane_source(TrackPane::Main, TrackSource::Playlist(id), false, cx);
    }

    fn read_pane_source(
        &mut self,
        pane: TrackPane,
        mut source: TrackSource,
        refresh: bool,
        cx: &mut Context<Self>,
    ) {
        let main = pane == TrackPane::Main;
        if main && self.library.busy {
            return;
        }
        let progress = if let TrackSource::Playlist(id) = source {
            match self
                .library
                .playlists
                .iter()
                .find(|playlist| playlist.id == id)
            {
                Some(playlist) => playlist
                    .smart_rules
                    .as_ref()
                    .map(|_| "Reading smart playlist…"),
                None if refresh => {
                    source = TrackSource::AllTracks;
                    Some("Reading library…")
                }
                None => return,
            }
        } else {
            Some("Reading library…")
        };
        let catalog = self.library.path.clone();
        if main {
            if progress.is_none() {
                self.finish_pane_read(pane, source, refresh, source.read_rows(&catalog), cx);
                return;
            }
            self.library.busy = true;
            self.library.message = progress.map(str::to_owned);
        } else {
            let split = &mut self.split;
            split.folders.open = false;
            if split.source != source {
                // The old rows belong to the previous source.
                split.browser.replace(Vec::new());
            }
            split.source = source;
            split.error = None;
        }
        self.pane_mut(pane).load = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { source.read_rows(&catalog) })
                .await;
            let _ = view.update(cx, |deck, cx| {
                deck.pane_mut(pane).load = None;
                if main {
                    deck.library.busy = false;
                }
                deck.finish_pane_read(pane, source, refresh, result, cx);
            });
        }));
        cx.notify();
    }

    fn finish_pane_read(
        &mut self,
        pane: TrackPane,
        source: TrackSource,
        refresh: bool,
        rows: crate::catalog::Result<BrowseRows>,
        cx: &mut Context<Self>,
    ) {
        let main = pane == TrackPane::Main;
        match rows {
            Ok(rows) if main => self.show_track_source(source, rows, cx),
            Ok(rows) => {
                let pane = self.pane_mut(pane);
                if refresh {
                    pane.browser.reload_rows(rows);
                    pane.reveal(ScrollStrategy::Center);
                } else {
                    pane.browser.open_rows(rows);
                    pane.browser.filter(&pane.search.read(cx).text);
                    pane.reveal(ScrollStrategy::Top);
                }
            }
            Err(error) => {
                let status = if main {
                    &mut self.library.message
                } else {
                    &mut self.split.error
                };
                let target = if main && source.playlist_id().is_some() {
                    "playlist"
                } else {
                    "tracks"
                };
                *status = Some(format!("Could not read {target}: {error}"));
            }
        }
        cx.notify();
    }

    fn show_track_source(&mut self, source: TrackSource, rows: BrowseRows, cx: &mut Context<Self>) {
        let label = if let Some(id) = source.playlist_id() {
            self.select_playlist(Some(id), None, false)
        } else {
            self.open_library_source(source);
            "All Tracks".into()
        };
        self.replace_tracks(label, rows, cx);
    }

    fn select_playlist(
        &mut self,
        id: Option<i64>,
        folder: Option<Vec<String>>,
        editing: bool,
    ) -> String {
        if let Some(id) = id {
            let source = TrackSource::Playlist(id);
            if editing {
                self.main.source = source;
            } else {
                self.open_library_source(source);
            }
        }
        let library = &mut self.library;
        let playlist = library.playlists.iter().find(|entry| Some(entry.id) == id);
        if let Some(folder) = folder.or_else(|| {
            let playlist = playlist.filter(|playlist| playlist.is_native())?;
            Some(playlist.path.split_last()?.1.to_vec())
        }) {
            if editing && let Some(collapsed) = library.collapsed_folders.get_mut("") {
                for depth in 1..=folder.len() {
                    collapsed.remove(&folder[..depth]);
                }
            }
            library.organizer.selected_folder = folder;
        }
        playlist.map_or_else(String::new, |playlist| {
            self.main.folders.reveal(playlist);
            playlist_label(&playlist.path)
        })
    }

    fn sidebar_frame() -> gpui::Div {
        div()
            .w(px(super::LIBRARY_WIDTH))
            .flex_none()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(gpui::rgba(0x131315c4))
            .border_r_1()
            .border_color(rgb(LINE))
    }

    pub(super) fn library_tools_menu(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .child(self.toolbar_item(
                "import-xml",
                "Import Rekordbox…",
                |deck, _, cx| deck.choose_rekordbox(cx),
                cx,
            ))
            .when(!self.performance.active, |menu| {
                menu.child(self.toolbar_item(
                    "import-apple-music-xml",
                    "Import Apple Music XML…",
                    |deck, _, cx| deck.choose_apple_music_xml(cx),
                    cx,
                ))
                .child(self.toolbar_item(
                    "import-m3u-playlist",
                    "Import playlist file…",
                    |deck, _, cx| deck.choose_import_playlist_file(cx),
                    cx,
                ))
                .child(div().my_1().border_t_1().border_color(rgb(LINE)))
                .child(self.toolbar_item(
                    "export-rekordbox-xml",
                    "Export Rekordbox XML…",
                    |deck, _, cx| deck.choose_export_rekordbox_collection(cx),
                    cx,
                ))
                .child(self.duplicate_review_button(cx))
                .child(self.toolbar_item(
                    "catalog-backup",
                    "Catalog backup…",
                    |deck, window, cx| deck.choose_catalog_backup(window, cx),
                    cx,
                ))
            })
    }

    fn open_pane_source(
        &mut self,
        pane: TrackPane,
        source: TrackSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if pane == TrackPane::Main && source == TrackSource::AllTracks {
            self.clear_collection_focus();
        }
        self.read_pane_source(pane, source, false, cx);
        self.pane(pane).focus.focus(window, cx);
    }

    fn all_tracks_row(&self, pane: TrackPane, cx: &mut Context<Self>) -> Stateful<Div> {
        let (id, source) = match pane {
            TrackPane::Main => ("all-tracks", self.main.source),
            TrackPane::Split => ("split-source-option", self.split.source),
        };
        let row = library_row((id, 0), "All Tracks".into())
            .flex_none()
            .when(source == TrackSource::AllTracks, |row| {
                row.bg(rgb(SELECTED)).text_color(rgb(ACCENT))
            })
            .on_click(cx.listener(move |deck, _, window, cx| {
                deck.open_pane_source(pane, TrackSource::AllTracks, window, cx)
            }));
        self.external_audio_drop_target(row, None, cx)
    }

    fn catalog_playlist_row(
        &self,
        kind: &'static str,
        playlist: &CatalogPlaylist,
        title: impl gpui::IntoElement,
        pane: TrackPane,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = playlist.id;
        let active = match pane {
            TrackPane::Main => self.playlist_id(),
            TrackPane::Split => self.split.playlist_id(),
        };
        let row = library_row_frame((kind, id as usize))
            .child(title)
            .when(active == Some(id), |row| {
                row.bg(rgb(SELECTED)).text_color(rgb(ACCENT))
            })
            .on_click(cx.listener(move |deck, _, window, cx| {
                deck.open_pane_source(pane, TrackSource::Playlist(id), window, cx)
            }));
        if playlist.is_native() && playlist.smart_rules.is_none() {
            self.playlist_track_drop_target(row, id, cx)
        } else {
            row
        }
    }

    fn sidebar_playlist_rows(
        &self,
        tree: &PlaylistTree<'_>,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::Stateful<gpui::Div>> {
        use navigation::Pin;
        let mut entries = tree.entries.clone();
        // Imported order follows the catalog. Match the organizer's path order for native lists.
        entries.sort_by(|(left, a), (right, b)| match (left, right) {
            (None, None) => a.path().cmp(b.path()),
            _ => right.is_some().cmp(&left.is_some()),
        });
        let mut rows = Vec::new();
        let mut native_root = false;
        for (index, (source, item)) in entries.into_iter().enumerate() {
            if source.is_none() && !native_root {
                native_root = true;
                rows.push(
                    library_row(("native-root", 0), "Wavebox root".into())
                        .text_color(rgb(MUTED))
                        .on_click(cx.listener(|deck, _, _, cx| {
                            if !deck.library.busy {
                                deck.library.organizer.selected_folder.clear();
                                cx.notify();
                            }
                        })),
                );
            }
            let path = item.path();
            let collapsed = self
                .library
                .collapsed_folders
                .get(source.unwrap_or_default());
            if (1..path.len())
                .any(|depth| collapsed.is_some_and(|set| set.contains(&path[..depth])))
            {
                continue;
            }
            let name = path.last().map_or("Collection", String::as_str);
            let indent = px(8.0 + path.len().saturating_sub(1).min(5) as f32 * 9.0);
            rows.push(match item {
                PlaylistItem::Folder(path) => {
                    let native = source.is_none();
                    let selected = native && self.library.organizer.selected_folder == path;
                    let path = path.to_vec();
                    let pin = Pin::Folder {
                        source: source.map(str::to_owned),
                        path: path.clone(),
                    };
                    let source = source.unwrap_or_default().to_owned();
                    let toggle_path = path.clone();
                    let toggle = cx.listener(move |deck, _, _, cx| {
                        if native {
                            cx.stop_propagation();
                        }
                        let folders = deck
                            .library
                            .collapsed_folders
                            .entry(source.clone())
                            .or_default();
                        if !folders.remove(&toggle_path) {
                            folders.insert(toggle_path.clone());
                        }
                        cx.notify();
                    });
                    let marker = if collapsed.is_some_and(|set| set.contains(path.as_slice())) {
                        "▸"
                    } else {
                        "▾"
                    };
                    let chevron = div()
                        .id("folder-chevron")
                        .w_4()
                        .flex_none()
                        .text_center()
                        .child(marker);
                    let row = library_row_frame(("sidebar-folder", index))
                        .pl(indent)
                        .gap_1()
                        .text_color(rgb(if selected { ACCENT } else { MUTED }))
                        .when(selected, |row| row.bg(rgb(SURFACE)));
                    let (row, chevron) = if native {
                        (
                            row.on_click(cx.listener(move |deck, _, _, cx| {
                                if !deck.library.busy {
                                    deck.library.organizer.selected_folder.clone_from(&path);
                                    cx.notify();
                                }
                            })),
                            chevron.on_click(toggle),
                        )
                    } else {
                        (row.on_click(toggle), chevron)
                    };
                    row.child(chevron)
                        .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
                        .child(self.pin_button(pin, cx))
                }
                PlaylistItem::Playlist(playlist) => {
                    let caption = tree.source_caption(playlist).filter(|_| source.is_some());
                    let title = div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(name.to_owned()))
                        .when_some(caption, |title, label| {
                            title.child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(label.to_owned()),
                            )
                        });
                    self.catalog_playlist_row(
                        "sidebar-playlist",
                        playlist,
                        title,
                        TrackPane::Main,
                        cx,
                    )
                    .pl(indent)
                    .when(caption.is_some(), |row| row.h_11())
                    .child(self.pin_button(Pin::Playlist(playlist.id), cx))
                    .when(
                        playlist.is_native() && playlist.smart_rules.is_some(),
                        |row| row.child(div().text_xs().text_color(rgb(MUTED)).child("Smart")),
                    )
                }
            });
        }
        rows
    }

    pub(super) fn library_panel(
        &self,
        tree: &PlaylistTree<'_>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if self.library.usb_options && !self.performance.active && self.library.import.is_none() {
            return Self::sidebar_frame()
                .child(
                    div()
                        .h(px(41.0))
                        .flex_none()
                        .px_3()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(super::icon(super::Icon::Disc, MUTED))
                        .child(div().flex_1().child("Devices"))
                        .child(
                            super::header_button("close-devices", "Back")
                                .h_7()
                                .px_1()
                                .on_click(
                                    cx.listener(|deck, _, _, cx| deck.toggle_usb_options(cx)),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("usb-devices-workspace")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(self.usb_options(cx)),
                )
                .child(self.link_discovery_panel(cx));
        }
        let playlist_query = self
            .library
            .playlist_search
            .read(cx)
            .text
            .trim()
            .to_lowercase();
        let showing_m3u_issues = !self.library.m3u_issues.is_empty();
        let show_search = self.library.import.is_none()
            && self.library.organizer.destination.is_none()
            && !showing_m3u_issues;
        let mut content = div()
            .id("library-options")
            .overflow_y_scroll()
            .flex_1()
            .min_h_0()
            .px_2();
        let label = if let Some(ImportPicker { source, paths }) = &self.library.import {
            let collection = source.clone();
            content = content.child(
                library_row(("xml-collection", 0), "Import whole collection".into()).on_click(
                    cx.listener(move |deck, _, _, cx| {
                        deck.import_collection(collection.clone(), cx)
                    }),
                ),
            );
            content = content.children(paths.iter().enumerate().map(|(index, path)| {
                let source = source.clone();
                let path = path.clone();
                library_row(("xml-playlist", index), playlist_label(&path).into()).on_click(
                    cx.listener(move |deck, _, _, cx| {
                        deck.import_selected(source.clone(), path.clone(), cx);
                    }),
                )
            }));
            "Import Rekordbox"
        } else if let Some(destination) = &self.library.organizer.destination {
            content = content.children(self.destination_rows(destination, cx));
            match destination {
                local::Destination::Move { .. } => "Move playlist to",
                local::Destination::Copy { .. } => "Copy tracks to",
            }
        } else if showing_m3u_issues {
            content = content.children(self.m3u_issue_rows());
            "Playlist file issues"
        } else if !playlist_query.is_empty() {
            content = content.child(self.playlist_palette_panel(cx));
            let matches = self
                .library
                .playlists
                .iter()
                .filter_map(|playlist| {
                    let title = playlist_label(&playlist.path);
                    let searchable = title.to_lowercase();
                    playlist_query
                        .split_whitespace()
                        .all(|word| searchable.contains(word))
                        .then_some((playlist, title))
                })
                .collect::<Vec<_>>();
            if matches.is_empty() {
                content = content.child(
                    div()
                        .p_2()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("No matching playlists"),
                );
            }
            content = content.children(matches.into_iter().map(|(playlist, mut title)| {
                if let Some(source) = tree.source_caption(playlist) {
                    title.push_str(" · ");
                    title.push_str(source);
                }
                self.catalog_playlist_row(
                    "playlist-search-result",
                    playlist,
                    div().flex_1().min_w_0().truncate().child(title),
                    TrackPane::Main,
                    cx,
                )
            }));
            "Library"
        } else {
            content = content
                .child(self.all_tracks_row(TrackPane::Main, cx))
                .child(self.pinned_rows(tree, cx))
                .child(self.category_panel(cx))
                .child(self.related_tracks_row(cx))
                .when(!self.performance.active, |sidebar| {
                    sidebar
                        .child(self.local_files_row(cx))
                        .child(self.folder_columns_toggle(cx))
                })
                .child(
                    div()
                        .pt_3()
                        .pb_1()
                        .px_2()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child("Playlists"),
                )
                .child(self.playlist_palette_panel(cx));
            content = content.children(self.sidebar_playlist_rows(tree, cx));
            if self.library.playlists.is_empty() && self.library.organizer.folders.is_empty() {
                content = content.child(
                    div()
                        .px_3()
                        .pt_2()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child("No saved playlists"),
                );
            }
            "Library"
        };

        Self::sidebar_frame()
            .child(
                div()
                    .h(px(41.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(super::icon(super::Icon::Playlist, MUTED))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .when(
                        self.library.import.is_none()
                            && self.library.organizer.destination.is_none(),
                        |header| {
                            header
                                .child(
                                    super::icon_button(
                                        "new-folder",
                                        super::Icon::FolderPlus,
                                        "New Wavebox folder",
                                    )
                                    .on_click(cx.listener(
                                        |deck, _, window, cx| deck.start_folder_name(window, cx),
                                    )),
                                )
                                .child(
                                    super::icon_button(
                                        "new-playlist",
                                        super::Icon::Plus,
                                        "New playlist",
                                    )
                                    .on_click(cx.listener(
                                        |deck, _, window, cx| deck.start_playlist_name(window, cx),
                                    )),
                                )
                        },
                    ),
            )
            .when(self.library.organizer.naming(), |sidebar| {
                sidebar.child(self.playlist_name_row(cx))
            })
            .when(show_search, |sidebar| {
                sidebar.child(
                    div()
                        .flex()
                        .items_center()
                        .px_2()
                        .pb_1()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.library.playlist_search.clone()),
                        )
                        .when(!playlist_query.is_empty(), |search| {
                            search.child(
                                super::icon_button(
                                    "clear-playlist-search",
                                    super::Icon::Close,
                                    "Clear playlist search",
                                )
                                .on_click(cx.listener(
                                    |deck, _, window, cx| {
                                        deck.library.playlist_search.update(cx, |field, cx| {
                                            field.set_text(String::new(), cx)
                                        });
                                        deck.library
                                            .playlist_search
                                            .read(cx)
                                            .focus
                                            .clone()
                                            .focus(window, cx);
                                    },
                                )),
                            )
                        }),
                )
            })
            .child(content)
            .child(
                div()
                    .p_2()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .when(show_search, |footer| {
                        footer
                            .when(!self.performance.active, |footer| {
                                footer.child(
                                    super::icon_label("devices", super::Icon::Disc, "Devices")
                                        .w_full()
                                        .h_7()
                                        .px_2()
                                        .text_xs()
                                        .justify_start()
                                        .on_click(cx.listener(|deck, _, _, cx| {
                                            if !deck.library.busy {
                                                deck.library.usb_sync_mode = true;
                                                deck.toggle_usb_options(cx);
                                            }
                                        })),
                                )
                            })
                            .child(
                                self.toolbar_menu_button(ToolbarMenu::LibraryTools, cx)
                                    .w_full()
                                    .justify_between(),
                            )
                    })
                    .when(!show_search, |footer| {
                        footer.child(if self.library.organizer.destination.is_some() {
                            super::icon_label(
                                "cancel-playlist-destination",
                                super::Icon::Close,
                                "Cancel",
                            )
                            .w_full()
                            .on_click(cx.listener(|deck, _, _, cx| {
                                if !deck.library.busy {
                                    deck.library.organizer.destination = None;
                                    cx.notify();
                                }
                            }))
                        } else if self.library.import.is_some() {
                            super::icon_label("cancel-import", super::Icon::Close, "Cancel import")
                                .w_full()
                                .on_click(cx.listener(|deck, _, _, cx| {
                                    if !deck.library.busy {
                                        deck.library.import = None;
                                        cx.notify();
                                    }
                                }))
                        } else {
                            super::icon_label(
                                "dismiss-m3u-issues",
                                super::Icon::Close,
                                "Back to playlists",
                            )
                            .w_full()
                            .on_click(cx.listener(|deck, _, _, cx| {
                                deck.library.m3u_issues.clear();
                                cx.notify();
                            }))
                        })
                    }),
            )
    }
}

fn library_row(id: (&'static str, usize), title: SharedString) -> gpui::Stateful<gpui::Div> {
    library_row_frame(id).child(div().w_full().min_w_0().truncate().child(title))
}

fn library_row_frame(id: (&'static str, usize)) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .px_2()
        .h_7()
        .text_sm()
        .rounded_sm()
        .cursor_pointer()
        .hover(|row| row.bg(rgb(SURFACE)))
}

fn library_review_panel() -> Div {
    div().flex().flex_col().flex_1().min_w_0().min_h_0()
}

fn library_review_header(title: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .px_3()
        .h(px(41.0))
        .border_b_1()
        .border_color(rgb(LINE))
        .child(title)
}

fn close_library_review(
    id: &'static str,
    dismiss: fn(&mut Library),
    cx: &mut Context<PreviewDeck>,
) -> Stateful<Div> {
    super::header_button(id, "Close").on_click(cx.listener(move |deck, _, _, cx| {
        if !deck.library.busy {
            dismiss(&mut deck.library);
            cx.notify();
        }
    }))
}

#[cfg(test)]
mod tests {
    use diesel::{Connection, SqliteConnection, connection::SimpleConnection};

    use super::*;
    use crate::{catalog_playlist_tracks, create_smart_playlist, import_rekordbox_collection};

    #[test]
    fn imported_smart_playlist_browses_only_its_source_collection() -> crate::catalog::Result<()> {
        let directory = tempfile::tempdir()?;
        let catalog = directory.path().join("catalog.sqlite");
        let source = directory.path().join("source.xml");
        std::fs::write(
            &source,
            r#"<DJ_PLAYLISTS><COLLECTION Entries="2">
                <TRACK TrackID="1" Name="House One" Location="file:///tmp/house-one.wav"/>
                <TRACK TrackID="2" Name="Techno" Location="file:///tmp/techno.wav"/>
            </COLLECTION></DJ_PLAYLISTS>"#,
        )?;
        let original = import_rekordbox_collection(&source, &catalog)?;
        let other = directory.path().join("other.xml");
        std::fs::write(
            &other,
            r#"<DJ_PLAYLISTS><COLLECTION Entries="1">
                <TRACK TrackID="1" Name="House Two" Location="file:///tmp/house-two.wav"/>
            </COLLECTION></DJ_PLAYLISTS>"#,
        )?;
        import_rekordbox_collection(&other, &catalog)?;
        let rules = SmartPlaylistRules {
            query: "House".into(),
            ..Default::default()
        };
        let id = create_smart_playlist(&catalog, "House", &[], &rules)?;
        {
            let mut db = SqliteConnection::establish(catalog.to_str().unwrap())?;
            // Construct the source marker written when Rekordbox smart rules are imported.
            db.batch_execute(&format!(
                "CREATE TABLE IF NOT EXISTS rekordbox_smart_rules (
                     playlist_id INTEGER PRIMARY KEY REFERENCES playlists(id), rules_json TEXT
                 );
                 UPDATE playlists SET source_id = (SELECT source_id FROM playlists WHERE id = {})
                    WHERE id = {id};
                 INSERT INTO rekordbox_smart_rules SELECT playlist_id, rules_json
                    FROM smart_playlist_rules WHERE playlist_id = {id};",
                original.collection_id
            ))?;
        }
        let candidates = TrackSource::Playlist(id).read_rows(&catalog)?;
        assert_eq!(
            candidates
                .rows
                .iter()
                .map(|row| row.title.as_str())
                .collect::<Vec<_>>(),
            ["House One", "Techno"]
        );
        let mut browser = crate::desktop::Browser::default();
        assert_eq!(candidates.rules.as_ref(), Some(&rules));
        browser.replace_smart(candidates.rows, candidates.rules.unwrap());
        let displayed: Vec<_> = browser
            .matches
            .iter()
            .map(|&index| browser.tracks[index].id)
            .collect();
        let exported: Vec<_> = catalog_playlist_tracks(&catalog, id)?
            .into_iter()
            .map(|track| crate::desktop::TrackId::Catalog(track.id))
            .collect();
        assert!(displayed == exported);
        Ok(())
    }
}
