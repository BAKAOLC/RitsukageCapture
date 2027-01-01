use super::*;

fn scene(root: &Path, script: &str, requirement: Requirement) -> Result<Source> {
    let preset = crate::rgscript::read_preset(script, None)?;
    let scene = Scene::new(&preset);
    Source::new(
        scene,
        preset.layout.unwrap(),
        root.to_owned(),
        30,
        false,
        requirement,
    )
}

#[test]
fn mixed_layers_filter_associated_colors_and_reuse_static_frames() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let pixels = [8., 0., 0., 0., 0., 10.]
        .map(|v| f16::from_f32(v).to_le_bytes())
        .as_flattened()
        .to_vec();
    let image = desktop::HdrImage::new(2, 1, pixels, 80.);
    ritsukage_recording::write_hdr_exr(
        &image,
        Some(&[255, 0]),
        fs::File::create(folder.path().join("exposure.exr"))?,
    )?;
    RgbaImage::from_pixel(1, 1, Rgba([255; 4])).save(folder.path().join("label.png"))?;
    let source = scene(
        folder.path(),
        r#"preset "mixed" {
        layout(4,1){
            region "hdr"{ source file "exposure.exr";place(0,0,3,1); }
            region "label"{source file "label.png";place(0,0,1,1);}
        }
        script {}
    }"#,
        Requirement::All,
    )?;
    source
        .scene
        .update("opacity", &[json!("label"), json!(0.5)])?;
    let mut rgba = Vec::new();
    let read =
        |n, output: &mut Vec<u16>| source.compose(Duration::from_millis(n), Duration::ZERO, output);
    assert!(read(0, &mut rgba)?);
    let value = |i: usize| f16::from_bits(rgba[i]).to_f32();
    assert!((value(0) - (4. + 203. / 160.)).abs() < 0.005);
    assert!((value(1) - 203. / 160.).abs() < 0.005);
    assert_eq!([value(4), value(5), value(6), value(7)], [8., 0., 0., 0.5]);
    assert_eq!(value(15), 0.);
    assert!(!read(35, &mut rgba)?);
    source.scene.update(
        "move",
        &[json!("label"), json!(3), json!(0), json!(1), json!(1)],
    )?;
    assert!(source.next(Duration::from_millis(70), Duration::ZERO, &mut rgba)?);
    assert_eq!(rgba[0], f16::from_f32(8.).to_bits());
    assert_eq!(rgba[4], f16::from_f32(4.).to_bits());
    source
        .scene
        .update("visible", &[json!("hdr"), json!(false)])?;
    assert!(read(105, &mut rgba).is_err());
    Ok(())
}

#[test]
fn hdr_fallback_keeps_crop_seek_and_variable_frame_times() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("scene.hdr.png");
    let mut writer =
        ritsukage_image_codecs::HdrAnimationWriter::new(fs::File::create(path)?, 2, 1)?;
    writer.push(&[0, 0, 0, 49152, 49152, 49152], 0)?;
    writer.push(&[0, 0, 0, 32768, 32768, 32768], 90)?;
    writer.finish(150)?;
    let source = scene(
        dir.path(),
        r#"preset "fallback" {
        layout(1,1){
            region "main" { source file "missing.png";missing source "fallback"; }
            region "fallback" { source file "scene.hdr.png"; }
        }
        script {}
    }"#,
        Requirement::First,
    )?;
    source
        .scene
        .update("visible", &[json!("fallback"), json!(false)])?;
    source.scene.update(
        "crop",
        &[json!("fallback"), json!(1), json!(0), json!(1), json!(1)],
    )?;
    let mut frame = Vec::new();
    let mut value = |ms| -> anyhow::Result<f32> {
        source.next(Duration::from_millis(ms), Duration::ZERO, &mut frame)?;
        Ok(f16::from_bits(frame[0]).to_f32())
    };
    let high = value(0)?;
    assert!(high > 10.);
    assert_eq!(value(89)?, high);
    assert!(value(90)? < 2.);
    assert_eq!(value(150)?, high);
    source.scene.update(
        "playback",
        &[json!("fallback"), json!({"position":0.1,"paused":true})],
    )?;
    assert!(value(320)? < 2.);
    Ok(())
}
