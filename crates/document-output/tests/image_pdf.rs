use flate2::read::ZlibDecoder;
use image::{Rgba, RgbaImage};
use ritsukage_document_output::*;
use std::io::{Cursor, Read};

#[test]
fn automatic_orientation_and_paginated_slices_preserve_every_pixel() {
    let mut opts = DocumentOutputOptions {
        paper_size: DocumentPaperSize::A4,
        page_mode: DocumentPageMode::Paginate,
        margins: DocumentMargins::uniform(10.),
        ..Default::default()
    };
    let vertical = page_layouts(1200, 5000, &opts).unwrap();
    assert_eq!(vertical.len(), 3);
    assert!(vertical[0].width_points < vertical[0].height_points);
    for pair in vertical.windows(2) {
        assert!((pair[0].source_y + pair[0].source_height - pair[1].source_y).abs() < 1e-6);
    }
    assert!((vertical.iter().map(|p| p.source_height).sum::<f64>() - 5000.).abs() < 1e-6);
    opts.pagination_direction = DocumentPaginationDirection::Horizontal;
    let horizontal = page_layouts(5000, 1200, &opts).unwrap();
    assert_eq!(horizontal.len(), vertical.len());
    assert!(horizontal[0].width_points > horizontal[0].height_points);
    for (v, h) in vertical.iter().zip(horizontal) {
        assert!((v.source_y - h.source_x).abs() < 1e-6);
        assert!((v.destination_height - h.destination_width).abs() < 1e-6);
    }
    opts.margins = DocumentMargins::uniform(110.);
    assert!(page_layouts(5000, 1200, &opts).is_err());
}

#[test]
fn default_preserves_single_page_for_long_screenshots() {
    let pages = page_layouts(1000, 120_000, &Default::default()).unwrap();
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].height_points, 14_400.);
    assert_eq!(pages[0].source_height, 120_000.);
    assert_eq!(pages[0].width_points, 120.);
}

#[test]
fn pdf_shares_the_original_across_pages_and_has_valid_cross_references() {
    let image = RgbaImage::from_pixel(100, 3100, Rgba([0, 0, 255, 255]));
    let options = DocumentOutputOptions {
        paper_size: DocumentPaperSize::Letter,
        page_mode: DocumentPageMode::Paginate,
        ..Default::default()
    };
    let mut out = Cursor::new(Vec::new());
    let pages = write_image_pdf(&mut out, &image, &options).unwrap();
    assert_eq!(pages, 3);
    let bytes = out.into_inner();
    let source = String::from_utf8_lossy(&bytes);
    assert_eq!(source.matches("/Subtype /Image").count(), 1);
    assert_eq!(source.matches("/Im Do").count(), pages);
    let xref: usize = source
        .rsplit_once("startxref\n")
        .unwrap()
        .1
        .lines()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let table = std::str::from_utf8(&bytes[xref..]).unwrap();
    assert!(table.starts_with("xref\n0 11\n"));
    for (index, line) in table.lines().skip(3).take(10).enumerate() {
        let offset: usize = line[..10].parse().unwrap();
        assert!(bytes[offset..].starts_with(format!("{} 0 obj\n", index + 1).as_bytes()));
    }
}

#[test]
fn image_stream_uses_png_sub_and_composites_transparency_on_paper() {
    let image = RgbaImage::from_raw(2, 1, vec![1, 2, 3, 0, 250, 150, 50, 255]).unwrap();
    let options = DocumentOutputOptions {
        background: [200, 100, 250],
        ..Default::default()
    };
    let mut out = Cursor::new(Vec::new());
    write_image_pdf(&mut out, &image, &options).unwrap();
    let bytes = out.into_inner();
    let start = bytes.windows(7).position(|s| s == b"stream\n").unwrap() + 7;
    let mut rgb = Vec::new();
    ZlibDecoder::new(&bytes[start..])
        .read_to_end(&mut rgb)
        .unwrap();
    assert_eq!(rgb, [1, 200, 100, 250, 50, 50, 56]);
}

#[test]
fn batch_export_encodes_jpeg_and_refuses_to_clobber() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("screen.png");
    RgbaImage::from_pixel(16, 12, Rgba([1, 2, 3, 255]))
        .save(&source)
        .unwrap();
    let dest = dir.path().join("screen.pdf");
    let opts = DocumentOutputOptions {
        lossless: false,
        quality: 75,
        ..Default::default()
    };
    let info = save_images_pdf(&dest, &[&source, &source], &opts).unwrap();
    assert_eq!(info.pages, 2);
    let bytes = std::fs::read(&dest).unwrap();
    assert_eq!(info.bytes, bytes.len() as u64);
    assert_eq!(
        String::from_utf8_lossy(&bytes)
            .matches("/DCTDecode")
            .count(),
        2
    );
    assert!(matches!(
        save_images_pdf(&dest, &[&source], &opts),
        Err(DocumentError::AlreadyExists(_))
    ));
}

#[test]
fn imports_encoded_photo_with_exif_orientation_and_original_script_options() {
    use image::{codecs::jpeg::JpegEncoder, ExtendedColorType, ImageEncoder};
    let mut encoded = Vec::new();
    let mut jpeg = JpegEncoder::new(&mut encoded);
    // Little-endian TIFF with one EXIF orientation tag, 90 degrees clockwise.
    jpeg.set_exif_metadata(vec![
        73, 73, 42, 0, 8, 0, 0, 0, 1, 0, 18, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0,
    ])
    .unwrap();
    jpeg.set_icc_profile(moxcms::ColorProfile::new_srgb().encode().unwrap())
        .unwrap();
    jpeg.encode(&[64; 8 * 16 * 3], 8, 16, ExtendedColorType::Rgb8)
        .unwrap();
    let options: DocumentOutputOptions = serde_json::from_value(serde_json::json!({
        "paperSize": "Letter", "background": "#402010"
    }))
    .unwrap();
    assert_eq!(options.background, [64, 32, 16]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.pdf");
    save_encoded_image_pdf(&path, &encoded, &options).unwrap();
    let bytes = std::fs::read(path).unwrap();
    let pdf = String::from_utf8_lossy(&bytes);
    assert!(pdf.contains("/Width 16 /Height 8"));
    assert!(pdf.contains("/MediaBox [0 0 792.000000 612.000000]"));
}
