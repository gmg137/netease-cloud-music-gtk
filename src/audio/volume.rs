//
// Distributed under terms of the GPL-3.0-or-later license.
//

// Keep the ScaleButton's 0..10 range (and its keyboard step sizes).
// GStreamer recommends a cubic volume scale for GUI sliders; the player,
// GSettings and MPRIS continue to use linear gain.
const SLIDER_MAX: f64 = 10.0;

pub(crate) fn slider_to_linear(value: f64) -> f64 {
    (value / SLIDER_MAX).clamp(0.0, 1.0).powi(3)
}

pub(crate) fn linear_to_slider(value: f64) -> f64 {
    value.clamp(0.0, 1.0).cbrt() * SLIDER_MAX
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_and_low_volume() {
        assert_eq!(slider_to_linear(0.0), 0.0);
        assert_eq!(slider_to_linear(SLIDER_MAX), 1.0);
        assert_eq!(slider_to_linear(5.0), 0.125);
        // One existing keyboard step (0.5/10) now corresponds to
        // 0.0125% linear gain instead of a jump to 5%.
        let step = slider_to_linear(0.5);
        assert!((step - 0.000125).abs() < 1e-12);
        assert!(slider_to_linear(0.1) > 0.0);
        assert!(slider_to_linear(0.1) < step);
    }

    #[test]
    fn round_trip_is_monotonic_and_preserves_linear_settings() {
        let mut previous = -1.0;
        for i in 0..=1000 {
            let slider = i as f64 / 100.0;
            let gain = slider_to_linear(slider);
            assert!(gain > previous);
            assert!((linear_to_slider(gain) - slider).abs() < 1e-12);
            previous = gain;
        }
        for gain in [0.0, 0.000001, 0.005, 0.125, 0.5, 1.0] {
            assert!((slider_to_linear(linear_to_slider(gain)) - gain).abs() < 1e-12);
        }
    }

    #[test]
    fn displayed_range_clamps_without_amplifying() {
        assert_eq!(linear_to_slider(-1.0), 0.0);
        assert_eq!(linear_to_slider(2.0), SLIDER_MAX);
        assert_eq!(slider_to_linear(-1.0), 0.0);
        assert_eq!(slider_to_linear(11.0), 1.0);
    }
}
