// Negative secondary mip curves adapted from larp-more-better v0.8.0
// (b72e757, sampler.rs). Only adjust the component already supplied by the title.
#[derive(Clone, Copy)]
pub(super) enum Curve {
    FullBias,
    Nyquist,
}

impl Curve {
    pub(super) fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "nvidia" => Some(Self::FullBias),
            "nyquist" => Some(Self::Nyquist),
            _ => None,
        }
    }

    pub(super) fn offset(self, ratio: Option<f32>, secondary: f32) -> f32 {
        if !secondary.is_finite() || secondary >= 0.0 {
            return 0.0;
        }
        let second = secondary.max(-2.0);
        let scale = ratio.filter(|r| r.is_finite() && *r > 0.2)
            .unwrap_or_else(|| (second + 1.0).min(0.0).exp2());
        let log = scale.log2();
        let delta = if scale >= 0.99 {
            1.0
        } else {
            let target = match self {
                Self::FullBias => log - 0.95 * ((0.99 - scale) / (0.99 - 0.85)).clamp(0.0, 1.0),
                Self::Nyquist => log.clamp(-1.0, 0.0),
            };
            (target - (log - 1.0).clamp(-2.0, 0.0)).clamp(-1.0, 1.0)
        };
        delta.min(-second)
    }
}

#[cfg(test)]
mod tests {
    use super::Curve::*;

    #[test]
    fn quality_and_performance_match_lmb() {
        for scale in [2.0_f32 / 3.0, 0.58, 0.5, 1.0 / 3.0] {
            let second = (scale.log2() - 1.0).max(-2.0);
            let full = second + FullBias.offset(Some(scale), second);
            let soft = second + Nyquist.offset(Some(scale), second);
            assert!((full - (scale.log2() - 0.95)).abs() < 1e-5);
            assert!((soft - scale.log2().max(-1.0)).abs() < 1e-5);
        }
    }

    /// `unbiased_gradients` in `shaders/replace/d4f7cbbbf181e452.pixel.hlsl`
    /// takes back this sum of the title's bias and the curve.
    #[test]
    fn the_road_replacement_takes_the_whole_bias_back() {
        for scale in [1.0_f32, 0.98, 0.95, 0.9, 0.77, 2.0 / 3.0, 0.58, 0.5, 1.0 / 3.0] {
            let second = (scale.log2() - 1.0).max(-2.0);
            let bias = second + FullBias.offset(Some(scale), second);
            let longer = if scale < 0.99 {
                ((0.95 * ((0.99 - scale) / 0.14).clamp(0.0, 1.0)).exp2() / scale).clamp(1.0, 8.0)
            } else {
                1.0
            };
            assert!((longer.log2() + bias).abs() < 1e-4, "{scale}: {bias} {longer}");
        }
        let shader = include_str!("../../../../shaders/replace/d4f7cbbbf181e452.pixel.hlsl");
        assert!(shader.contains("exp2(0.95f * saturate((0.99f - scale) / 0.14f)) / scale, 1.0f, 8.0f"));
    }

    #[test]
    fn protects_native_and_invalid_inputs() {
        for curve in [FullBias, Nyquist] {
            for second in [0.0, 1.0, f32::NAN, f32::NEG_INFINITY] {
                assert_eq!(curve.offset(None, second), 0.0);
            }
            assert_eq!(curve.offset(Some(1.0), -1.0), 1.0);
            assert_eq!(curve.offset(None, -0.25), 0.25);
        }
        assert!(super::Curve::parse("unknown").is_none());
    }
}
