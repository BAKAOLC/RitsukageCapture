use ritsukage_capture_core::{CaptureError, RecordingPipeline};
use ritsukage_frame_core::{FrameGeometry, FramePool, PixelFormat};
#[test]
fn queue_is_bounded_and_cancelled() {
    let pool = FramePool::new(
        FrameGeometry {
            width: 1,
            height: 1,
            format: PixelFormat::Rgba8,
        },
        1,
    )
    .unwrap();
    let pipeline = RecordingPipeline::new(pool.clone(), 1).unwrap();
    let frame = pool.try_acquire(0, 0).unwrap();
    pipeline.submit(frame).unwrap();
    let queued = pipeline.queue().recv().unwrap();
    drop(queued);
    pipeline.cancel();
    let frame = pool.try_acquire(0, 1).unwrap();
    assert!(matches!(
        pipeline.submit(frame),
        Err(CaptureError::Canceled)
    ));
}
