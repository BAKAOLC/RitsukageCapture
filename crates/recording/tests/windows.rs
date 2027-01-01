#![cfg(windows)]
use ritsukage_recording::{Job, Options};

#[test]
#[ignore = "Uses D3D11 and the system graphics device or WARP"]
fn paired_animation_keeps_scene_highlights_and_time() -> anyhow::Result<()> {
    use ritsukage_recording::{ColorMode, HdrFrameSource, StartGroup};
    use ritsukage_review::Reader;
    use std::time::Duration;

    struct Scene;
    impl HdrFrameSource for Scene {
        fn dimensions(&self) -> (u32, u32) {
            (17, 9)
        }

        fn next(
            &self,
            elapsed: Duration,
            _: Duration,
            rgba: &mut Vec<u16>,
        ) -> anyhow::Result<bool> {
            let white = half::f16::from_f32(8.0).to_bits();
            let level = if elapsed.is_zero() { white } else { 0 };
            if rgba.first() == Some(&level) {
                return Ok(false);
            }
            *rgba = [level, level, level, half::f16::ONE.to_bits()].repeat(17 * 9);
            Ok(true)
        }
    }

    let directory = tempfile::tempdir()?;
    let path = directory.path().join("color.apng");
    let group = StartGroup::default();
    let options = Options {
        color: ColorMode::Both,
        fps: 10,
        duration_ms: Some(480),
        path: path.clone(),
        ..Options::default()
    };
    let job = group.prepare_hdr_with_factory(options, || Ok(Box::new(Scene)));
    group.start(|| Ok::<_, anyhow::Error>(()))?;
    let report = job.wait()?;
    assert!(report.paired);
    let sdr = Reader::open(&path)?;
    let mut hdr = Reader::open_color(&path.with_extension("hdr.png"), true)?;
    assert_eq!(hdr.info.duration_ms, 480);
    assert_eq!((hdr.info.width, hdr.info.height), (17, 9));
    assert_eq!(sdr.animation_frame_ends(), hdr.animation_frame_ends());
    let mut pixels = Vec::new();
    hdr.read_hdr_at(0, &mut pixels)?;
    assert!(half::f16::from_bits(pixels[0]).to_f32() > 7.9);
    hdr.read_hdr_at(479, &mut pixels)?;
    assert_eq!(pixels[0], 0);
    Ok(())
}

#[test]
#[ignore = "Requires an interactive Windows graphics session"]
fn records_real_screen_to_mp4() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("recording-job.mp4");
    let job = Job::start(Options {
        fps: 30,
        duration_ms: Some(1_000),
        path: path.clone(),
        system: Some(100),
        ..Options::default()
    });
    let report = job.wait().expect("recording job");
    println!("report={report:?}");
    assert!(report.frames >= 1);
    assert_eq!(report.duration_ms, 1_000);
    assert_eq!(report.disk_bytes, std::fs::metadata(path).unwrap().len());
}
