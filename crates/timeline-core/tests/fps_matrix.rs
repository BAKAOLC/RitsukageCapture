use ritsukage_timeline_core::{GifQuantizer, Timeline};
#[test]
fn accepts_requested_fps_matrix() {
    for fps in [24, 30, 48, 50, 60, 100] {
        let mut timeline = Timeline::new(fps).unwrap();
        timeline.push(0, 0).unwrap();
        timeline.push(1_000_000_000u64 / fps as u64, 1).unwrap();
        assert_eq!(timeline.fps(), fps);
        let mut q = GifQuantizer::for_fps(fps).unwrap();
        let _ = q.push_delay_ms(1);
    }
}
#[test]
fn handles_short_and_long_delays() {
    let mut q = GifQuantizer::for_fps(60).unwrap();
    for delay in [1, 20, 33, 34, 70_000] {
        let _ = q.push_delay_ms(delay);
    }
    assert!(q.total_centiseconds() > 0);
}
