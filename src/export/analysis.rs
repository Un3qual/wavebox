use std::error::Error;
use std::fs;
use std::ops::Range;
use std::path::Path;

use rbox::anlz::{
    Anlz, AnlzString, AnlzTag, BeatGrid, ColorIndex, Cue, CueList, CueListType, CueStatus, CueType,
    ExtBeat, ExtendedBeatGrid, ExtendedCue, ExtendedCueList, Header, TinyWaveformColumn,
    TinyWaveformPreview, VBR, Waveform3BandCalibration, Waveform3BandColumn, Waveform3BandDetail,
    Waveform3BandPreview, WaveformColorDetail, WaveformColorDetailColumn, WaveformColorPreview,
    WaveformColorPreviewColumn, WaveformColumn, WaveformDetail, WaveformPreview,
};

use super::PreparedTrack;

const DETAIL_PER_SECOND: u32 = 150;

pub(crate) struct Preparation {
    pub bpm: u16,
    pub downbeat_ms: u32,
    pub hot_cue_ms: u32,
    pub memory_cue_ms: u32,
    pub saved_loop_ms: Range<u32>,
}

pub(super) fn write_analysis(root: &Path, track: &PreparedTrack) -> Result<(), Box<dyn Error>> {
    let prep = &track.preparation;
    let duration_ms = u32::try_from(i64::from(track.duration_secs) * 1_000)?;
    validate_loop(track.title, duration_ms, &prep.saved_loop_ms)?;
    for (field, time) in [
        ("downbeat", prep.downbeat_ms),
        ("hot cue", prep.hot_cue_ms),
        ("memory cue", prep.memory_cue_ms),
    ] {
        if time >= duration_ms {
            return Err(format!("{}: {field} falls outside the track", track.title).into());
        }
    }
    let grid = BeatGrid::new_static_bpm(f64::from(prep.bpm), prep.downbeat_ms, duration_ms - 1)
        .map_err(|error| format!("{}: beatgrid: {error}", track.title))?;
    let extended_grid = extended_grid(&grid)?;
    let hot = [Marker::point(1, prep.hot_cue_ms)];
    let memory = [
        Marker::point(0, prep.memory_cue_ms),
        Marker {
            slot: 0,
            time: prep.saved_loop_ms.start,
            loop_end: Some(prep.saved_loop_ms.end),
        },
    ];
    let peaks = waveform_peaks(&root.join("Contents").join(track.file_name))?;
    let preview = resample_peaks(&peaks, 400);
    let broad_preview = resample_peaks(&peaks, 1_200);

    let audio_path = track.audio_path();
    let analysis_path = track.analysis_path();
    let path = root.join(analysis_path.trim_start_matches('/'));
    fs::create_dir_all(path.parent().ok_or("missing analysis directory")?)?;

    let mut dat = Anlz::new_dat(&path)?;
    dat.set_path(&audio_path)?;
    // The fixture uses PCM, so there is no MPEG seek index.
    dat.set_vbr(VBR {
        u1: 0,
        index: [0; 400],
        u2: 0,
    })?;
    dat.set_beat_grid(grid)?;
    dat.set_waveform_preview(WaveformPreview::new(monochrome(&preview)))?;
    dat.set_tiny_waveform_preview(TinyWaveformPreview::new(
        resample_peaks(&peaks, 100)
            .into_iter()
            .map(|peak| TinyWaveformColumn::new().with_height((peak / 8).max(1)))
            .collect(),
    ))?;
    dat.set_hot_cues(cue_list(CueListType::HotCues, &hot)?)?;
    dat.set_memory_cues(cue_list(CueListType::MemoryCues, &memory)?)?;
    dat.dump()?;

    let mut ext = Anlz::new_ext(&path)?;
    ext.set_path(&audio_path)?;
    ext.set_waveform_detail(WaveformDetail::new(monochrome(&peaks)))?;
    ext.set_hot_cues(CueList::new(CueListType::HotCues, Vec::new()))?;
    ext.set_memory_cues(CueList::new(CueListType::MemoryCues, Vec::new()))?;
    ext.set_extended_hot_cues(extended_cues(CueListType::HotCues, &hot))?;
    ext.set_extended_memory_cues(extended_cues(CueListType::MemoryCues, &memory))?;
    ext.set_extended_beat_grid(extended_grid)?;
    ext.set_waveform_color_detail(WaveformColorDetail::new(
        peaks
            .iter()
            .map(|&peak| {
                WaveformColorDetailColumn::new()
                    .with_height((peak / 4).max(2))
                    .with_blue(7)
                    .with_green(4)
            })
            .collect(),
    ))?;
    ext.set_waveform_color_preview(WaveformColorPreview::new(
        broad_preview
            .iter()
            .map(|&peak| WaveformColorPreviewColumn {
                mono_max: peak as i8,
                mono_min: -(peak as i8),
                energy_low_wide: if track.tone_hz <= 400 { peak } else { 0 },
                energy_low: if track.tone_hz <= 200 { peak } else { 0 },
                energy_mid: if track.tone_hz > 200 { peak } else { 0 },
                energy_high: 0,
            })
            .collect(),
    ))?;
    ext.dump()?;

    let mut three_band = Anlz::new_2ex(&path)?;
    three_band.set_path(&audio_path)?;
    three_band.set_waveform_3band_detail(Waveform3BandDetail::new(band_columns(
        &peaks,
        track.tone_hz,
    )))?;
    three_band.set_waveform_3band_preview(Waveform3BandPreview::new(band_columns(
        &broad_preview,
        track.tone_hz,
    )))?;
    three_band.set_waveform_3band_calibration(Waveform3BandCalibration {
        low_gain: 100,
        mid_gain: 100,
        high_gain: 100,
    })?;
    three_band.dump()?;
    Ok(())
}

fn validate_loop(title: &str, duration_ms: u32, span: &Range<u32>) -> Result<(), Box<dyn Error>> {
    if span.end > duration_ms || span.end <= span.start {
        return Err(
            format!("{title}: loop end must follow its start and fit within the track").into(),
        );
    }
    Ok(())
}

fn extended_grid(grid: &BeatGrid) -> Result<ExtendedBeatGrid, Box<dyn Error>> {
    let first = grid.beats.first().ok_or("empty fixture beatgrid")?.clone();
    let last = grid.beats.last().ok_or("empty fixture beatgrid")?.clone();
    let checksum = grid.beats.iter().fold(0_u32, |sum, beat| {
        sum.wrapping_add(u32::from(beat.beat_number) + u32::from(beat.tempo))
            .wrapping_add(beat.time)
    });
    Ok(ExtendedBeatGrid::new(
        0x0100_0002,
        [first, last],
        vec![ExtBeat { microseconds: 0 }; grid.beats.len()],
        checksum,
    ))
}

struct Marker {
    slot: u32,
    time: u32,
    loop_end: Option<u32>,
}

impl Marker {
    fn point(slot: u32, time: u32) -> Self {
        Self {
            slot,
            time,
            loop_end: None,
        }
    }

    fn cue_type(&self) -> CueType {
        if self.loop_end.is_some() {
            CueType::Loop
        } else {
            CueType::Point
        }
    }
}

fn cue_list(kind: CueListType, markers: &[Marker]) -> Result<CueList, Box<dyn Error>> {
    let memory = kind == CueListType::MemoryCues;
    let mut cues = Vec::new();
    for (index, marker) in markers.iter().enumerate() {
        cues.push(Cue {
            header: Header {
                tag: AnlzTag::Cue,
                size: 28,
                total_size: 56,
            },
            hot_cue: marker.slot,
            status: if marker.loop_end.is_some() {
                CueStatus::Active
            } else {
                CueStatus::Disabled
            },
            order_first: if memory && index > 0 {
                (index - 1).try_into()?
            } else {
                u16::MAX
            },
            order_last: if memory && index + 1 < markers.len() {
                (index + 1).try_into()?
            } else {
                u16::MAX
            },
            cue_type: marker.cue_type(),
            time: marker.time,
            loop_time: marker.loop_end.unwrap_or(u32::MAX),
            u4: 0,
            u5: 0,
            u6: 0,
            u7: 0,
        });
    }
    let mut list = CueList::new(kind, cues);
    if memory {
        list.memory_count = i32::try_from(markers.len())? - 1;
    }
    Ok(list)
}

fn extended_cues(kind: CueListType, markers: &[Marker]) -> ExtendedCueList {
    ExtendedCueList::new(
        kind,
        markers
            .iter()
            .map(|marker| {
                let (label, loop_numerator, loop_denominator) = if marker.loop_end.is_some() {
                    ("Four-beat loop", 4, 1)
                } else if marker.slot == 0 {
                    ("Memory", 0, 0)
                } else {
                    ("Hot A", 0, 0)
                };
                ExtendedCue {
                    header: Header {
                        tag: AnlzTag::ExtendedCue,
                        size: 16,
                        total_size: 0,
                    },
                    hot_cue: marker.slot,
                    cue_type: marker.cue_type(),
                    time: marker.time,
                    loop_time: marker.loop_end.unwrap_or(u32::MAX),
                    color: ColorIndex::None,
                    u3: 1,
                    u4: 0,
                    u5: 0,
                    loop_numerator,
                    loop_denominator,
                    comment: AnlzString::with_padding(label.to_owned(), 1),
                    hot_cue_color_index: 0,
                    hot_cue_color_rgb: if marker.slot == 0 {
                        (0, 0, 0)
                    } else {
                        (26, 255, 0)
                    },
                    trailing_data: vec![0; 40],
                }
            })
            .collect(),
    )
}

fn waveform_peaks(path: &Path) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut wav = hound::WavReader::open(path)?;
    let spec = wav.spec();
    let window = (spec.sample_rate / DETAIL_PER_SECOND) as usize * usize::from(spec.channels);
    let mut peaks = Vec::new();
    let mut peak = 0;
    for (index, sample) in wav.samples::<i16>().enumerate() {
        peak = peak.max(sample?.unsigned_abs());
        if (index + 1) % window == 0 {
            peaks.push((peak >> 8).min(127) as u8);
            peak = 0;
        }
    }
    if peaks.is_empty() {
        return Err("fixture audio has no waveform frames".into());
    }
    Ok(peaks)
}

fn resample_peaks(peaks: &[u8], width: usize) -> Vec<u8> {
    (0..width)
        .map(|column| {
            let start = column * peaks.len() / width;
            let end = ((column + 1) * peaks.len()).div_ceil(width);
            peaks[start..end].iter().copied().max().unwrap_or(0)
        })
        .collect()
}

fn monochrome(peaks: &[u8]) -> Vec<WaveformColumn> {
    peaks
        .iter()
        .map(|&peak| {
            WaveformColumn::new()
                .with_height((peak / 4).max(2))
                .with_whiteness(5)
        })
        .collect()
}

// These peaks belong to generated single tones, so their band is known.
fn band_columns(peaks: &[u8], tone_hz: u16) -> Vec<Waveform3BandColumn> {
    peaks
        .iter()
        .map(|&peak| {
            let column = Waveform3BandColumn::new();
            if tone_hz <= 200 {
                column.with_low(peak)
            } else {
                column.with_mid(peak)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{write_fresh_export, write_libraries};

    #[test]
    fn rejects_unrepresentable_preparation() -> Result<(), Box<dyn Error>> {
        let parent = tempfile::tempdir()?;
        let source = crate::export_fixture(parent.path())?;
        let track = PreparedTrack {
            id: 101,
            title: "Intro",
            file_name: "01 Intro.wav",
            file_size: 1_411_244,
            duration_secs: 8,
            sample_rate: 44_100,
            bit_depth: 16,
            bitrate: 1_411,
            tone_hz: 220,
            preparation: Preparation {
                bpm: 120,
                downbeat_ms: 500,
                hot_cue_ms: 1_000,
                memory_cue_ms: 1_500,
                saved_loop_ms: 2_000..8_001,
            },
        };
        let result = write_fresh_export(parent.path(), |root| {
            fs::create_dir(root.join("Contents"))?;
            fs::copy(
                source.join("Contents/01 Intro.wav"),
                root.join("Contents/01 Intro.wav"),
            )?;
            write_libraries(root, "Invalid prep", &[track])
        });
        let error = result.unwrap_err().to_string();
        assert!(error.contains("Intro") && error.contains("loop end"));
        let entries = fs::read_dir(source.parent().unwrap())?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(entries, [source]);
        Ok(())
    }
}
