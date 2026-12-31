//! Golden-fixture acceptance for the lane conversion (ADR-0059).
//!
//! The fixture is an estate.data envelope (`ohlcv.conversion.v1`);
//! cases are read through conformance-kit path access and compared
//! with its `compare_scalar` at zero tolerance: the nearest gate is a
//! declared policy, and the fixture pins the policy's outputs.

use bar_store_kit::Bar;
use conformance_kit::{compare_scalar, Fixture};

const FIXTURE: &str = include_str!("fixtures/conversion.json");

#[test]
fn golden_conversion_cases() {
    let fx = Fixture::from_json_str(FIXTURE).unwrap();
    assert!(fx.is_envelope());
    assert_eq!(fx.kind(), "ohlcv.conversion.v1");
    assert_eq!(fx.ver(), 1);
    assert_eq!(fx.field_f64(&["scale"]).unwrap(), 1.0e8);

    for case in ["case_1", "case_2", "case_3", "case_4"] {
        let px_key = format!("{case}_px");
        let scaled_key = format!("{case}_scaled");
        let px = fx.field_f64(&[px_key.as_str()]).unwrap();
        let scaled = fx.field_f64(&[scaled_key.as_str()]).unwrap();

        let bar = Bar::new(1, px, px, px, px, 1.0).unwrap();
        let candle = ohlcv_kit::to_candle(&bar).unwrap();
        let cmp = compare_scalar(scaled, candle.open as f64, 0.0);
        assert!(
            cmp.passed && cmp.abs_error == 0.0,
            "{case}: scaled {scaled} vs {} (abs_error {})",
            candle.open,
            cmp.abs_error
        );
    }
}

#[test]
fn exact_gate_agrees_with_fixture_on_binary_fractions() {
    let fx = Fixture::from_json_str(FIXTURE).unwrap();
    // case_3 (99.25 = 99 + 1/4) is exactly representable at 1e8: both
    // gates must produce the same scaled integer.
    let px = fx.field_f64(&["case_3_px"]).unwrap();
    let scaled = fx.field_f64(&["case_3_scaled"]).unwrap();
    let bar = Bar::new(7, px, px, px, px, 1.0).unwrap();
    let exact = ohlcv_kit::to_candle_exact(&bar).unwrap();
    let nearest = ohlcv_kit::to_candle(&bar).unwrap();
    assert_eq!(exact.open, nearest.open);
    assert_eq!(exact.open as f64, scaled);
}
