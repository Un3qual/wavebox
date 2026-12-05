use std::fs;

use wavebox::{
    ArtworkEdit, ArtworkFormat, ArtworkImage, add_local_audio, catalog_playlist_tracks,
    catalog_track_artwork, copy_catalog, create_native_playlist, edit_track_artwork,
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 4, 0,
    0, 0, 181, 28, 12, 2, 0, 0, 0, 11, 73, 68, 65, 84, 120, 218, 99, 252, 255, 31, 0, 3, 3, 2, 0,
    239, 162, 167, 91, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

#[test]
fn embedded_art_and_catalog_overrides_follow_the_track_without_editing_audio() -> Result {
    let dir = tempfile::tempdir()?;
    let audio = dir.path().join("Album Track.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 44_100,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&audio, spec)?;
    for _ in 0..22_050 {
        writer.write_sample(256_i16)?;
    }
    writer.finalize()?;
    let pcm = fs::read(&audio)?;
    let mut apic = b"\0image/png\0\x03\0".to_vec();
    apic.extend_from_slice(PNG);
    let mut tagged = b"ID3\x03\0\0\0\0\0".to_vec();
    tagged.push((10 + apic.len()).try_into()?);
    tagged.extend_from_slice(b"APIC");
    tagged.extend_from_slice(&u32::try_from(apic.len())?.to_be_bytes());
    tagged.extend_from_slice(&[0, 0]);
    tagged.extend_from_slice(&apic);
    tagged.extend_from_slice(&pcm);
    fs::write(&audio, &tagged)?;

    let catalog = dir.path().join("catalog.sqlite");
    let playlist = create_native_playlist(&catalog, "Cover art")?;
    add_local_audio(&catalog, playlist, std::slice::from_ref(&audio))?;
    let id = catalog_playlist_tracks(&catalog, playlist)?[0].id;
    let image = catalog_track_artwork(&catalog, id)?.ok_or("Missing embedded cover")?;
    assert_eq!(image.format(), ArtworkFormat::Png);
    assert_eq!(image.bytes(), PNG);

    edit_track_artwork(&catalog, id, ArtworkEdit::Hide)?;
    assert!(catalog_track_artwork(&catalog, id)?.is_none());
    edit_track_artwork(&catalog, id, ArtworkEdit::UseEmbedded)?;
    assert_eq!(catalog_track_artwork(&catalog, id)?, Some(image));

    assert!(ArtworkImage::from_bytes(b"not a picture".to_vec()).is_err());
    let image = ArtworkImage::from_bytes(PNG.to_vec())?;
    edit_track_artwork(&catalog, id, ArtworkEdit::Set(&image))?;
    assert_eq!(fs::read(&audio)?, tagged);
    let copied = copy_catalog(&catalog, &dir.path().join("portable.sqlite"))?;
    fs::rename(&audio, dir.path().join("Unlinked audio.wav"))?;
    assert_eq!(catalog_track_artwork(&copied, id)?, Some(image));
    Ok(())
}
