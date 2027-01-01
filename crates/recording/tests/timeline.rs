use anyhow::Result;
use image::{
    codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder},
    AnimationDecoder,
};
use ritsukage_recording::desktop::CaptureError;
use ritsukage_recording::{Cancelled, Command, Frame, FrameSource, Job, Options, Report};
use std::{
    cell::Cell,
    fs,
    io::Cursor,
    path::Path,
    thread,
    time::{Duration, Instant},
};

struct Still(Cell<bool>);

impl FrameSource for Still {
    fn next(&self, _timeout: Duration) -> Result<Option<Frame>> {
        Ok((!self.0.replace(true)).then(|| Frame {
            width: 11,
            height: 7,
            raw: [60, 100, 200, 255].repeat(11 * 7),
        }))
    }
}

fn start(path: &Path, duration_ms: Option<u64>) -> Job {
    Job::start_with_factory(
        Options {
            path: path.to_owned(),
            duration_ms,
            divisor: 2,
            fps: 50,
            quality: 100,
            ..Options::default()
        },
        || Ok(Box::new(Still(Cell::new(false)))),
    )
}

fn wait_for(job: &Job, condition: impl Fn(Report) -> bool) -> Report {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let report = job.progress();
        if condition(report) {
            return report;
        }
        assert!(
            !job.done() && Instant::now() < deadline,
            "job progress: {report:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn only_a_closed_source_finishes_the_accepted_frames() {
    struct Interrupted(Still, bool);
    impl FrameSource for Interrupted {
        fn next(&self, timeout: Duration) -> Result<Option<Frame>> {
            match self.0.next(timeout)? {
                Some(frame) => Ok(Some(frame)),
                None if self.1 => Err(CaptureError::SourceClosed.into()),
                None => Err(CaptureError::Source("capture failed".into()).into()),
            }
        }
    }

    let directory = tempfile::tempdir().unwrap();
    for closed in [false, true] {
        let path = directory.path().join("record.apng");
        let job = Job::start_with_factory(
            Options {
                path: path.clone(),
                ..Options::default()
            },
            move || Ok(Box::new(Interrupted(Still(Cell::new(false)), closed))),
        );
        if closed {
            let report = job.wait().unwrap();
            assert!(report.source_lost);
            assert_eq!(report.frames, 1);
            let frame = PngDecoder::new(Cursor::new(fs::read(path).unwrap()))
                .unwrap()
                .apng()
                .unwrap()
                .into_frames()
                .next()
                .unwrap()
                .unwrap();
            assert_eq!(frame.buffer().dimensions(), (11, 7));
        } else {
            assert!(matches!(
                job.wait().unwrap_err().downcast_ref::<CaptureError>(),
                Some(CaptureError::Source(_))
            ));
            assert!(!path.exists());
        }
    }
}

#[test]
fn static_capture_preserves_duration_and_odd_dimensions_in_all_animations() {
    let directory = tempfile::tempdir().unwrap();
    for ext in ["gif", "apng", "webp"] {
        let path = directory.path().join(format!("capture.{ext}"));
        let report = start(&path, Some(120)).wait().unwrap();
        let data = fs::read(&path).unwrap();
        assert_eq!(report.disk_bytes, data.len() as u64);
        assert_eq!((report.frames, report.duration_ms), (1, 120));
        let input = Cursor::new(&data);
        let decoded = match ext {
            "gif" => GifDecoder::new(input).unwrap().into_frames(),
            "apng" => PngDecoder::new(input)
                .unwrap()
                .apng()
                .unwrap()
                .into_frames(),
            _ => WebPDecoder::new(input).unwrap().into_frames(),
        }
        .collect_frames()
        .unwrap();
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].buffer().dimensions(), (5, 3));
        let (num, den) = decoded[0].delay().numer_denom_ms();
        assert_eq!(num, 120 * den, "{ext}");
    }
}

#[test]
fn adding_and_erasing_ink_restores_static_frames_after_direct_submission() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("annotated.apng");
    let job = Job::start_with_factory(
        Options {
            path: path.clone(),
            fps: 50,
            ..Options::default()
        },
        || Ok(Box::new(Still(Cell::new(false)))),
    );
    wait_for(&job, |r| r.frames == 1);
    let mut layer = image::RgbaImage::new(11, 7);
    layer.put_pixel(3, 1, image::Rgba([240, 60, 100, 128]));
    layer.put_pixel(8, 5, image::Rgba([255, 0, 0, 255]));
    job.set_annotation(Some(layer));
    wait_for(&job, |r| r.frames == 2);
    job.set_annotation(None);
    wait_for(&job, |r| r.frames == 3);
    job.send(Command::Stop);
    job.wait().unwrap();
    let frames = PngDecoder::new(Cursor::new(fs::read(path).unwrap()))
        .unwrap()
        .apng()
        .unwrap()
        .into_frames()
        .collect_frames()
        .unwrap();
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0].buffer(), frames[2].buffer());
    let ink = frames[1].buffer();
    assert_eq!(ink[(3, 1)].0, [150, 80, 150, 255]);
    assert_eq!(ink[(8, 5)].0, [255, 0, 0, 255]);
    assert_eq!(ink[(4, 1)].0, [60, 100, 200, 255]);
}

#[test]
fn resume_continues_the_same_timeline_and_stop_works_while_paused() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("record.apng");
    let job = start(&path, None);
    wait_for(&job, |report| report.frames > 0);
    job.send(Command::Pause);
    let paused = wait_for(&job, |report| report.paused);
    thread::sleep(Duration::from_millis(60));
    assert_eq!(job.progress().duration_ms, paused.duration_ms);
    job.send(Command::Resume);
    wait_for(&job, |report| {
        !report.paused && report.duration_ms > paused.duration_ms
    });
    job.send(Command::Pause);
    let paused = wait_for(&job, |report| report.paused);
    job.send(Command::Stop);
    let report = job.wait().unwrap();
    assert_eq!(report.duration_ms, paused.duration_ms);
    assert!(!report.paused && !report.finalizing);
    let input = Cursor::new(fs::read(path).unwrap());
    let frame = PngDecoder::new(input)
        .unwrap()
        .apng()
        .unwrap()
        .into_frames()
        .next()
        .unwrap()
        .unwrap();
    let (num, den) = frame.delay().numer_denom_ms();
    assert_eq!(u64::from(num), report.duration_ms * u64::from(den));
}

#[test]
fn failed_camera_change_during_pause_keeps_static_recording_alive() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("camera-change.apng");
    let job = Job::start_with_factory(
        Options {
            path: path.clone(),
            fps: 50,
            ..Options::default()
        },
        || Ok(Box::new(Still(Cell::new(false)))),
    );
    wait_for(&job, |report| report.frames == 1);
    job.send(Command::Pause);
    wait_for(&job, |report| report.paused);
    // An empty enabled configuration fails validation before touching hardware.
    job.set_camera(&ritsukage_recording::camera::CameraOptions {
        enabled: true,
        ..Default::default()
    });
    job.send(Command::Resume);
    wait_for(&job, |report| report.frames >= 2);
    assert!(job.take_camera_error().is_some());
    job.send(Command::Stop);
    job.wait().unwrap();
    let frames = PngDecoder::new(Cursor::new(fs::read(path).unwrap()))
        .unwrap()
        .apng()
        .unwrap()
        .into_frames()
        .collect_frames()
        .unwrap();
    assert_eq!(
        frames.last().unwrap().buffer()[(1, 1)].0,
        [60, 100, 200, 255]
    );
}

#[test]
fn cancelling_a_paused_recording_removes_temporary_output() {
    let directory = tempfile::tempdir().unwrap();
    let job = start(&directory.path().join("cancel.gif"), None);
    wait_for(&job, |report| report.frames > 0);
    job.send(Command::Pause);
    wait_for(&job, |report| report.paused);
    job.send(Command::Cancel);
    assert!(job.wait().unwrap_err().is::<Cancelled>());
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
}

#[test]
fn cancelling_during_countdown_does_not_open_devices() {
    let directory = tempfile::tempdir().unwrap();
    let job = Job::start_with_factory(
        Options {
            path: directory.path().join("never.mp4"),
            delay_ms: 60_000,
            ..Options::default()
        },
        || panic!("countdown cancelled"),
    );
    job.send(Command::Pause);
    wait_for(&job, |report| report.paused);
    job.send(Command::Cancel);
    assert!(job.wait().unwrap_err().is::<Cancelled>());
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
}

#[test]
fn a_file_created_while_recording_is_preserved() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("race.apng");
    let job = start(&path, None);
    wait_for(&job, |report| report.frames > 0);
    fs::write(&path, b"existing").unwrap();
    job.send(Command::Stop);
    assert!(job.wait().is_err());
    assert_eq!(fs::read(&path).unwrap(), b"existing");
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}
