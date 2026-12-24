use super::ResumeGapDetector;
use std::time::{Duration, Instant, SystemTime};

#[test]
fn resume_detection_requires_a_real_wall_vs_monotonic_gap() {
    let monotonic = Instant::now();
    let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
    let mut detector = ResumeGapDetector {
        last_wall: wall,
        last_monotonic: monotonic,
    };
    assert!(!detector.check(
        wall + Duration::from_secs(10),
        monotonic + Duration::from_secs(10),
    ));
    assert!(!detector.check(
        wall + Duration::from_secs(12),
        monotonic + Duration::from_secs(11),
    ));
    assert!(detector.check(
        wall + Duration::from_secs(240),
        monotonic + Duration::from_secs(12),
    ));
    assert!(!detector.check(
        wall + Duration::from_secs(241),
        monotonic + Duration::from_secs(13),
    ));
}
