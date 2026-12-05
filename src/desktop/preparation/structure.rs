mod transitions;

use transitions::{AudioChange, audio_changes};

use std::{collections::HashSet, fs::File, io::Read, path::Path, sync::Arc};

use gpui::{Context, PathPromptOptions, canvas, div, fill, prelude::*, px, rgb, uniform_list};

use crate::{
    GridAnchor, MarkKind, PositionMark, TrackPreparation,
    catalog::{
        Result,
        structure::{self, LabelKind, StructureLabel},
    },
};

use super::{
    super::{
        MUTED, PreviewDeck, TrackId, WELL, WaveRange,
        beatgrid::BeatGrid,
        header_button,
        wave_colors::{WaveView, paint_playhead},
        waveform::WaveArea,
    },
    SelectAfterSave, ensure_memory_cue, position_label,
};

const PHRASE_BEATS: i32 = 32;
const MAX_GUIDES: usize = 512;
const MAX_LABELS: usize = 256;
const MAX_FILE_BYTES: u64 = 128 * 1024;
const PHRASE_COLOR: u32 = 0x8ec8e4;
const VOCAL_COLOR: u32 = 0xc4a5ff;
const AUDIO_CHANGE_COLOR: u32 = 0xecc879;

#[derive(Default)]
pub(super) struct StructureEditor {
    labels: Arc<[StructureLabel]>,
    ready: bool,
    busy: bool,
    analysis: Option<AudioAnalysis>,
    analyzing: bool,
}

struct AudioAnalysis {
    grid: Vec<GridAnchor>,
    changes: Arc<[AudioChange]>,
}

fn parse_labels(text: &str, duration_us: i64) -> Result<Vec<StructureLabel>> {
    let mut labels = Vec::new();
    for (index, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parsed = (|| {
            let mut fields = line.splitn(3, '\t');
            let micros = |raw: &str| {
                let seconds = raw.trim().parse::<f64>().ok()?;
                (seconds.is_finite() && seconds >= 0.0)
                    .then(|| (seconds * 1_000_000.0).round() as i64)
            };
            let start_us = micros(fields.next()?)?;
            let end_us = micros(fields.next()?)?;
            let (kind, name) = fields.next()?.split_once(':')?;
            let kind = if kind.trim().eq_ignore_ascii_case("phrase") {
                LabelKind::Phrase
            } else if kind.trim().eq_ignore_ascii_case("vocal") {
                LabelKind::Vocal
            } else {
                return None;
            };
            let name = name.trim();
            (start_us < duration_us
                && end_us >= start_us
                && end_us <= duration_us
                && !name.is_empty()
                && !name.chars().any(char::is_control)
                && name.chars().count() <= 120)
                .then(|| StructureLabel {
                    kind,
                    start_us,
                    end_us,
                    name: name.to_owned(),
                })
        })();
        let Some(label) = parsed else {
            return Err(format!(
                "Invalid label on line {}. Use start seconds, end seconds and Phrase: or Vocal: followed by a name.",
                index + 1
            ).into());
        };
        if labels.len() >= MAX_LABELS {
            return Err(format!("Use no more than {MAX_LABELS} labels").into());
        }
        labels.push(label);
    }
    if labels.is_empty() {
        return Err("The file has no phrase or vocal labels".into());
    }
    labels.sort_by(|a, b| {
        (a.start_us, a.end_us, a.kind as u8, a.name.as_str()).cmp(&(
            b.start_us,
            b.end_us,
            b.kind as u8,
            b.name.as_str(),
        ))
    });
    labels.dedup();
    Ok(labels)
}

fn read_labels(path: &Path, duration_us: i64) -> Result<Vec<StructureLabel>> {
    let mut contents = String::new();
    File::open(path)?
        .take(MAX_FILE_BYTES + 1)
        .read_to_string(&mut contents)?;
    if contents.len() as u64 > MAX_FILE_BYTES {
        return Err("Use a label file smaller than 128 KiB".into());
    }
    parse_labels(&contents, duration_us)
}

struct PhraseGuide {
    start_us: i64,
    full: bool,
}

fn first_boundary(grid: &BeatGrid<'_>, width: i32) -> Option<f64> {
    let first = grid.phrase_start(0.0, width)?;
    if first < 0.0 {
        grid.offset(first, width, true)
    } else {
        Some(first)
    }
}

fn phrase_guides(anchors: &[GridAnchor], duration_us: i64) -> Vec<PhraseGuide> {
    let grid = BeatGrid(anchors);
    let Some(mut phrase) = first_boundary(&grid, PHRASE_BEATS) else {
        return Vec::new();
    };
    let mut guides = Vec::new();
    while guides.len() < MAX_GUIDES
        && phrase.is_finite()
        && (0..duration_us).contains(&(phrase.round() as i64))
    {
        let Some(next) = grid
            .offset(phrase, PHRASE_BEATS, true)
            .filter(|next| *next > phrase)
        else {
            break;
        };
        guides.push(PhraseGuide {
            start_us: phrase.round() as i64,
            full: next.round() <= duration_us as f64,
        });
        phrase = next;
    }
    if guides.len() == MAX_GUIDES
        && let Some(end) = grid.phrase_start(duration_us as f64, PHRASE_BEATS)
        && let Some(start) = grid.offset(end, -PHRASE_BEATS, true)
        && let Some(last) = guides.last()
        && start.round() as i64 > last.start_us
    {
        guides.push(PhraseGuide {
            start_us: start.round() as i64,
            full: true,
        });
    }
    guides
}

#[derive(Clone, Copy)]
enum CueSource {
    Imported(LabelKind),
    Audio,
    Grid,
}

impl CueSource {
    fn badge(self) -> Option<(&'static str, u32)> {
        match self {
            Self::Imported(LabelKind::Phrase) => Some(("Phrase label", PHRASE_COLOR)),
            Self::Imported(LabelKind::Vocal) => Some(("Vocal label", VOCAL_COLOR)),
            Self::Audio => Some(("Audio change", AUDIO_CHANGE_COLOR)),
            Self::Grid => None,
        }
    }
}

struct CueSuggestion {
    name: String,
    source: CueSource,
    start_us: i64,
    end_us: i64,
    can_save: bool,
}

fn cue_suggestions(
    guides: &[PhraseGuide],
    labels: &[StructureLabel],
    audio_changes: &[AudioChange],
    marks: &[PositionMark],
    duration_us: i64,
) -> Vec<CueSuggestion> {
    let mut positions: HashSet<_> = marks
        .iter()
        .filter(|mark| mark.kind == MarkKind::Cue)
        .map(|mark| mark.start_us)
        .collect();
    let mut suggestions: Vec<_> = labels
        .iter()
        .filter(|label| label.start_us < duration_us)
        .map(|label| CueSuggestion {
            name: label.name.clone(),
            source: CueSource::Imported(label.kind),
            start_us: label.start_us,
            end_us: label.end_us.min(duration_us),
            can_save: positions.insert(label.start_us),
        })
        .collect();
    for change in audio_changes {
        if !suggestions
            .iter()
            .any(|suggestion| suggestion.start_us == change.start_us)
        {
            suggestions.push(CueSuggestion {
                name: if change.rises {
                    "Level rise"
                } else {
                    "Level drop"
                }
                .into(),
                source: CueSource::Audio,
                start_us: change.start_us,
                end_us: change.start_us,
                can_save: positions.insert(change.start_us),
            });
        }
    }
    for (name, guide) in [
        ("First grid phrase", guides.first()),
        (
            "Last full grid phrase",
            guides.iter().rfind(|guide| guide.full),
        ),
    ] {
        if let Some(guide) = guide
            && !suggestions
                .iter()
                .any(|suggestion| suggestion.start_us == guide.start_us)
        {
            suggestions.push(CueSuggestion {
                name: name.into(),
                source: CueSource::Grid,
                start_us: guide.start_us,
                end_us: guide.start_us,
                can_save: positions.insert(guide.start_us),
            });
        }
    }
    suggestions.sort_by_key(|suggestion| suggestion.start_us);
    suggestions
}

impl PreviewDeck {
    pub(super) fn load_structure(&mut self, cx: &mut Context<Self>) {
        if self.editor.structure.ready || self.editor.structure.busy {
            return;
        }
        let Some(TrackId::Catalog(id)) = self.loaded.as_ref().map(|loaded| loaded.track.id) else {
            return;
        };
        self.editor.structure.busy = true;
        let generation = self.editor.generation;
        let catalog = self.library.path.clone();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { structure::load(&catalog, id) })
                .await;
            let _ = view.update(cx, |deck, cx| {
                if generation == deck.editor.generation {
                    deck.editor.structure.busy = false;
                    match result {
                        Ok(labels) => {
                            deck.editor.structure.labels = labels.into();
                            deck.editor.structure.ready = true;
                        }
                        Err(error) => {
                            deck.editor.notice =
                                Some(format!("Could not read structure labels: {error}"));
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn import_structure(&mut self, cx: &mut Context<Self>) {
        if !self.editor.structure.ready || self.editor.structure.busy || self.load.is_some() {
            return;
        }
        let Some(loaded) = self.loaded.as_ref() else {
            return;
        };
        let TrackId::Catalog(id) = loaded.track.id else {
            return;
        };
        let duration_us = loaded.audio.duration_at(loaded.audio.frames).as_micros() as i64;
        let generation = self.editor.generation;
        let catalog = self.library.path.clone();
        let before = self.editor.structure.labels.clone();
        self.editor.structure.busy = true;
        self.editor.notice = None;
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose phrase or vocal labels in a TSV text file".into()),
        });
        cx.spawn(async move |view, cx| {
            let result: Result<_> = async {
                let Some(path) = chooser
                    .await
                    .map_err(|error| error.to_string())?
                    .map_err(|error| error.to_string())?
                    .and_then(|paths| paths.into_iter().next())
                else {
                    return Ok(None);
                };
                let active = view
                    .update(cx, |deck, _| {
                        generation == deck.editor.generation && deck.load.is_none()
                    })
                    .unwrap_or(false);
                if !active {
                    return Ok(None);
                }
                cx.background_executor()
                    .spawn(async move {
                        let labels = read_labels(&path, duration_us)?;
                        structure::save(&catalog, id, &before, &labels)?;
                        Ok(Some(labels))
                    })
                    .await
            }
            .await;
            let _ = view.update(cx, |deck, cx| {
                if generation == deck.editor.generation {
                    deck.editor.structure.busy = false;
                    match result {
                        Ok(Some(labels)) => {
                            deck.editor.notice = Some(format!("Imported {} labels", labels.len()));
                            deck.editor.structure.labels = labels.into();
                        }
                        Ok(None) => {}
                        Err(error) => {
                            deck.editor.notice = Some(format!("Could not import labels: {error}"));
                            deck.editor.structure.ready = false;
                            deck.load_structure(cx);
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn find_audio_changes(&mut self, cx: &mut Context<Self>) {
        if self.editor.structure.analyzing || self.load.is_some() {
            return;
        }
        let Some(loaded) = self.loaded.as_ref() else {
            return;
        };
        let Some(prep) = loaded
            .preparation
            .as_ref()
            .filter(|prep| !prep.grid.is_empty())
        else {
            return;
        };
        let waveform = loaded.audio.waveform.clone();
        let duration_us = loaded.audio.duration_at(loaded.audio.frames).as_micros() as i64;
        let grid = prep.grid.clone();
        let generation = self.editor.generation;
        self.editor.structure.analyzing = true;
        self.editor.notice = None;
        cx.spawn(async move |view, cx| {
            let analysis = cx
                .background_executor()
                .spawn(async move {
                    let changes = audio_changes(&grid, duration_us, &waveform);
                    AudioAnalysis {
                        grid,
                        changes: changes.into(),
                    }
                })
                .await;
            let _ = view.update(cx, |deck, cx| {
                if generation == deck.editor.generation {
                    deck.editor.structure.analyzing = false;
                    if deck
                        .preparation()
                        .is_some_and(|prep| prep.grid == analysis.grid)
                    {
                        if analysis.changes.is_empty() {
                            deck.editor.notice =
                                Some("No sustained level changes found at bar boundaries".into());
                        }
                        deck.editor.structure.analysis = Some(analysis);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn accept_structure_cue(&mut self, position: i64, name: String, cx: &mut Context<Self>) {
        let Some(prep) = self.preparation() else {
            return;
        };
        if prep
            .marks
            .iter()
            .any(|mark| mark.kind == MarkKind::Cue && mark.start_us == position)
        {
            return;
        }
        let mut edited = prep.clone();
        let index = ensure_memory_cue(&mut edited.marks, position, name);
        self.save_preparation(
            edited,
            SelectAfterSave::Cue(super::CueTarget::Memory(index)),
            cx,
        );
    }

    pub(super) fn render_structure(
        &self,
        prep: &TrackPreparation,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let panel = div().flex().flex_col().gap_1();
        let Some(loaded) = self.loaded.as_ref() else {
            return panel;
        };
        let duration_us = loaded.audio.duration_at(loaded.audio.frames).as_micros() as i64;
        let played = self.transport.frame() as f64 / loaded.audio.frames as f64;
        let waveform = loaded.audio.waveform.clone();
        let appearance = self
            .wave_colors
            .appearance(self.performance.wave_color_mode());
        let editor = &self.editor.structure;
        let labels = editor.labels.clone();
        let guides = phrase_guides(&prep.grid, duration_us);
        let changes = editor
            .analysis
            .as_ref()
            .filter(|analysis| prep.grid == analysis.grid)
            .map(|analysis| analysis.changes.clone())
            .unwrap_or_default();
        let rows = cue_suggestions(&guides, &labels, &changes, &prep.marks, duration_us);
        let import_label = if labels.is_empty() {
            "Import labels…"
        } else {
            "Replace labels…"
        };
        let can_import = editor.ready && !editor.busy && self.load.is_none();
        let can_save = !self.editor.saving && self.load.is_none();
        let can_analyze = !prep.grid.is_empty() && !editor.analyzing && self.load.is_none();
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                header_button("structure-import-labels", import_label)
                    .h_6()
                    .text_xs()
                    .when(!can_import, |button| button.opacity(0.45).cursor_default())
                    .when(can_import, |button| {
                        button.on_click(cx.listener(|deck, _, _, cx| deck.import_structure(cx)))
                    }),
            )
            .child(
                header_button(
                    "structure-find-audio-changes",
                    if editor.analyzing {
                        "Finding audio changes…"
                    } else {
                        "Find audio changes"
                    },
                )
                .h_6()
                .text_xs()
                .when(!can_analyze, |button| button.opacity(0.45).cursor_default())
                .when(can_analyze, |button| {
                    button.on_click(cx.listener(|deck, _, _, cx| deck.find_audio_changes(cx)))
                }),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(if editor.busy {
                        "Reading labels…"
                    } else {
                        "TSV columns are start seconds, end seconds, and a Phrase: or Vocal: label"
                    }),
            )
            .when(!guides.is_empty(), |row| {
                row.child(
                    div()
                        .ml_auto()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("32-beat guides"),
                )
            });
        panel
            .child(header)
            .child(
                div().h_8().bg(rgb(WELL)).overflow_hidden().child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let area = WaveArea::from(bounds);
                            appearance.paint(
                                window,
                                area,
                                &waveform,
                                WaveRange::default(),
                                WaveView::Overview { position: played },
                            );
                            if duration_us <= 0 {
                                return;
                            }
                            let mark = |time: i64| area.mark(time as f64 / duration_us as f64);
                            for guide in &guides {
                                window.paint_quad(fill(
                                    area.region(
                                        mark(guide.start_us),
                                        px(0.0),
                                        px(1.0),
                                        area.cross_extent(),
                                    ),
                                    rgb(MUTED),
                                ));
                            }
                            for change in changes.iter() {
                                window.paint_quad(fill(
                                    area.region(
                                        mark(change.start_us),
                                        area.cross_extent() - px(5.0),
                                        px(2.0),
                                        px(5.0),
                                    ),
                                    rgb(AUDIO_CHANGE_COLOR),
                                ));
                            }
                            for label in labels.iter().filter(|label| label.start_us < duration_us)
                            {
                                let (depth, color) = match label.kind {
                                    LabelKind::Phrase => (px(0.0), PHRASE_COLOR),
                                    LabelKind::Vocal => (px(4.0), VOCAL_COLOR),
                                };
                                let start = mark(label.start_us);
                                let width = (mark(label.end_us) - start).max(px(2.0));
                                window.paint_quad(fill(
                                    area.region(start, depth, width, px(3.0)),
                                    rgb(color),
                                ));
                            }
                            paint_playhead(window, area, played);
                        },
                    )
                    .size_full(),
                ),
            )
            .when(rows.is_empty(), |panel| {
                panel.child(
                    div()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child("Add a beatgrid or import labels to review cue suggestions"),
                )
            })
            .when(!rows.is_empty(), |panel| {
                let visible = rows.len().min(4);
                panel.child(
                    uniform_list(
                        "structure-cue-suggestions",
                        rows.len(),
                        cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                            range
                                .filter_map(|index| rows.get(index).map(|row| (index, row)))
                                .map(|(index, row)| {
                                    let start = row.start_us;
                                    let time = position_label(start);
                                    let time = if row.end_us > start {
                                        format!("{time}–{}", position_label(row.end_us))
                                    } else {
                                        time
                                    };
                                    let name = row.name.clone();
                                    div()
                                        .h_7()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .text_xs()
                                        .when_some(row.source.badge(), |div, (label, color)| {
                                            div.child(
                                                gpui::div().text_color(rgb(color)).child(label),
                                            )
                                        })
                                        .child(
                                            div().flex_1().min_w_0().truncate().child(name.clone()),
                                        )
                                        .child(div().text_color(rgb(MUTED)).child(time))
                                        .child(
                                            header_button(("structure-preview", index), "Preview")
                                                .h_6()
                                                .on_click(cx.listener(move |deck, _, _, cx| {
                                                    if deck.load.is_none() {
                                                        deck.jump_to(start, cx);
                                                        if deck.error.is_none()
                                                            && !deck.transport.is_playing()
                                                        {
                                                            deck.toggle(cx);
                                                        }
                                                    }
                                                })),
                                        )
                                        .when(row.can_save && can_save, |div| {
                                            div.child(
                                                header_button(
                                                    ("structure-save-cue", index),
                                                    "Save memory cue",
                                                )
                                                .h_6()
                                                .on_click(cx.listener(move |deck, _, _, cx| {
                                                    deck.accept_structure_cue(
                                                        start,
                                                        name.clone(),
                                                        cx,
                                                    );
                                                })),
                                            )
                                        })
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .h(px(28.0 * visible as f32)),
                )
            })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{create_native_playlist, save_track_preparation};

    #[test]
    fn imports_labeled_spans_and_stores_them_without_editing_cues() -> crate::catalog::Result<()> {
        let directory = tempfile::tempdir()?;
        let catalog = directory.path().join("tracks.sqlite");
        let media = directory.path().join("track.wav");
        let mut writer = hound::WavWriter::create(
            &media,
            hound::WavSpec {
                channels: 1,
                sample_rate: 44_100,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )?;
        writer.write_sample(1_i16)?;
        writer.finalize()?;
        let playlist = create_native_playlist(&catalog, "Annotated")?;
        crate::add_local_audio(&catalog, playlist, &[media])?;
        let id = crate::catalog_playlist_tracks(&catalog, playlist)?[0].id;
        let path = directory.path().join("labels.tsv");
        std::fs::write(&path, "8.0\t10.25\tVocal: Verse\r\n0\t0\tPhrase: Intro\n")?;
        let labels = read_labels(&path, 12_000_000)?;
        assert_eq!(
            labels
                .iter()
                .map(|marker| (marker.start_us, marker.end_us, marker.kind))
                .collect::<Vec<_>>(),
            [
                (0, 0, LabelKind::Phrase),
                (8_000_000, 10_250_000, LabelKind::Vocal)
            ]
        );
        structure::save(&catalog, id, &[], &labels)?;
        assert_eq!(structure::load(&catalog, id)?, labels);
        assert!(structure::save(&catalog, id, &[], &labels[..1]).is_err());
        let mut prep = crate::catalog_track_preparation(&catalog, id)?;
        assert!(prep.marks.is_empty());
        let suggestions = cue_suggestions(&[], &labels, &[], &prep.marks, 12_000_000);
        assert_eq!(
            suggestions
                .iter()
                .map(|suggestion| (suggestion.start_us, suggestion.can_save))
                .collect::<Vec<_>>(),
            [(0, true), (8_000_000, true)]
        );
        super::super::ensure_memory_cue(&mut prep.marks, 8_000_000, "Verse".into());
        save_track_preparation(
            &catalog,
            id,
            crate::PreparationEdit::Marks {
                before: &[],
                after: &prep.marks,
            },
        )?;
        let suggestions = cue_suggestions(&[], &labels, &[], &prep.marks, 12_000_000);
        assert!(!suggestions[1].can_save);
        let shorter_media = cue_suggestions(&[], &labels, &[], &prep.marks, 7_000_000);
        assert_eq!(shorter_media.len(), 1);
        assert_eq!(shorter_media[0].start_us, 0);
        Ok(())
    }

    #[test]
    fn refuses_unknown_labels_reversed_ranges_and_out_of_bounds_times() {
        for labels in [
            "0\t1\tActivity: synth",
            "1\t0\tVocal: Verse",
            "0\t12.001\tVocal: Verse",
            "NaN\t1\tPhrase: Drop",
            "0\t1\tVocal:",
        ] {
            assert!(parse_labels(labels, 12_000_000).is_err(), "{labels}");
        }
    }

    #[test]
    fn dense_imported_grid_limits_visible_guides_without_losing_the_last_phrase() {
        let grid = [crate::GridAnchor {
            start_us: 0,
            bpm: 60_000_000.0,
            meter: "4/4".into(),
            beat: 1,
        }];
        let guides = phrase_guides(&grid, 1_000_000);
        assert!(guides.len() < 1_000);
        assert_eq!(guides.last().map(|guide| guide.start_us), Some(999_968));
    }

    #[test]
    fn phrase_guides_use_grid_phase_and_suggest_last_complete_phrase() {
        let grid = [crate::GridAnchor {
            start_us: 1_000_000,
            bpm: 120.0,
            meter: "4/4".into(),
            beat: 1,
        }];
        let guides = phrase_guides(&grid, 49_000_000);
        assert_eq!(
            guides
                .iter()
                .map(|guide| guide.start_us)
                .collect::<Vec<_>>(),
            [1_000_000, 17_000_000, 33_000_000]
        );
        let suggestions = cue_suggestions(&guides, &[], &[], &[], 49_000_000);
        assert_eq!(
            suggestions
                .iter()
                .map(|suggestion| suggestion.start_us)
                .collect::<Vec<_>>(),
            [1_000_000, 33_000_000]
        );
        assert!(phrase_guides(&[], 49_000_000).is_empty());
    }
}
