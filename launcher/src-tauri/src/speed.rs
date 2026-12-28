//! How fast a graphics chip is beside the RTX 4050 Laptop, the one card the
//! settings are tuned on. From PassMark's G3D marks of 2026-12-24
//! (videocardbenchmark.net), which know nothing of this game or of ray
//! tracing: good for putting cards in order, no promise of a frame rate.

/// What a card can take on, against the tuned one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Pace {
    Below,
    Same,
    Ahead,
    Fast,
    Top,
}

fn drawn(speed: u32, wide: bool) -> u32 {
    if wide { speed * 2 / 3 } else { speed }
}

/// In the slower half of [`Pace::Ahead`], where 30 frames a second in the city
/// have little to spare.
pub(crate) fn near(speed: Option<u32>, wide: bool) -> bool {
    speed.is_some_and(|speed| (130..150).contains(&drawn(speed, wide)))
}

impl Pace {
    /// `wide` is an output above 1080p: more to draw, so the same chip counts
    /// for two thirds. The steps are a judgement. The tuned card runs the city
    /// at about 24 frames a second, so 130 is what brings it to 30.
    pub fn of(speed: Option<u32>, wide: bool) -> Self {
        let Some(speed) = speed else { return Self::Same };
        match drawn(speed, wide) {
            0..90 => Self::Below,
            90..130 => Self::Same,
            130..175 => Self::Ahead,
            175..240 => Self::Fast,
            _ => Self::Top,
        }
    }

    pub fn below(self) -> Self {
        match self {
            Self::Below | Self::Same => Self::Below,
            Self::Ahead => Self::Same,
            Self::Fast => Self::Ahead,
            Self::Top => Self::Fast,
        }
    }
}

/// The RTX 4050 Laptop's own marks: what 100 percent is.
const TUNED: u32 = 14_188;

/// G3D marks by the name people use. Laptop chips from AMD and Intel have
/// names of their own; NVIDIA's share the desktop card's, so they come apart.
const CARDS: &[(&str, u32)] = &[
    // Only laptops have the RTX 2050, and its name does not say so.
    ("RTX 2050", 7_732),
    ("RTX 2060", 14_068), ("RTX 2060 12GB", 15_905), ("RTX 2060 SUPER", 16_450), ("RTX 2070", 16_058),
    ("RTX 2070 SUPER", 18_124), ("RTX 2080", 18_562), ("RTX 2080 SUPER", 19_384), ("RTX 2080 Ti", 21_394),
    ("TITAN RTX", 19_844),
    ("RTX 3050", 12_446), ("RTX 3050 6GB", 10_741), ("RTX 3060", 16_693), ("RTX 3060 Ti", 20_203),
    ("RTX 3070", 22_055), ("RTX 3070 Ti", 23_153), ("RTX 3080", 24_959), ("RTX 3080 Ti", 26_708),
    ("RTX 3090", 26_452), ("RTX 3090 Ti", 29_181),
    ("RTX 4060", 19_475), ("RTX 4060 Ti", 22_514), ("RTX 4070", 26_851), ("RTX 4070 SUPER", 29_944),
    ("RTX 4070 Ti", 31_521), ("RTX 4070 Ti SUPER", 31_855), ("RTX 4080", 34_449), ("RTX 4080 SUPER", 34_222),
    ("RTX 4090", 38_012), ("RTX 4090 D", 31_138),
    ("RTX 5050", 16_622), ("RTX 5060", 20_571), ("RTX 5060 Ti", 21_626), ("RTX 5070", 28_689),
    ("RTX 5070 Ti", 32_341), ("RTX 5080", 35_661), ("RTX 5090", 39_054), ("RTX 5090 D", 42_507),
    ("RTX 5090 D v2", 35_531),
    ("Quadro RTX 3000", 10_610), ("Quadro RTX 4000", 14_819), ("Quadro RTX 5000", 15_206),
    ("Quadro RTX 6000", 17_745), ("Quadro RTX 8000", 19_283),
    ("RTX A1000", 10_742), ("RTX A2000", 13_605), ("RTX A4000", 19_256), ("RTX A4500", 20_627),
    ("RTX A5000", 22_825), ("RTX A5500", 21_255), ("RTX A6000", 22_606),
    ("RTX 2000 Ada Generation", 16_970), ("RTX 4000 Ada Generation", 23_608),
    ("RTX 4000 SFF Ada Generation", 20_535), ("RTX 4500 Ada Generation", 27_947),
    ("RTX 5000 Ada Generation", 31_073), ("RTX 5880 Ada Generation", 25_096),
    ("RTX 6000 Ada Generation", 28_603),
    ("RTX PRO 2000 Blackwell", 20_422), ("RTX PRO 4000 Blackwell", 27_498),
    ("RTX PRO 4500 Blackwell", 32_957), ("RTX PRO 5000 Blackwell", 32_363),
    ("RTX PRO 6000 Blackwell Workstation Edition", 37_524),
    ("RTX PRO 6000 Blackwell Max-Q Workstation Edition", 31_854),
    ("RX 6300", 5_407), ("RX 6400", 7_760), ("RX 6500 XT", 9_618), ("RX 6600", 15_027),
    ("RX 6600 LE", 13_872), ("RX 6600 XT", 16_450), ("RX 6650 XT", 17_095), ("RX 6700", 18_833),
    ("RX 6700 XT", 19_717), ("RX 6750 XT", 20_710), ("RX 6750 GRE", 18_944), ("RX 6800", 22_048),
    ("RX 6800 XT", 25_137), ("RX 6900 XT", 26_633), ("RX 6950 XT", 28_088),
    ("RX 7400", 11_897), ("RX 7600", 16_426), ("RX 7600 XT", 17_383), ("RX 7650 GRE", 17_895),
    ("RX 7700", 20_130), ("RX 7700 XT", 22_805), ("RX 7800 XT", 24_490), ("RX 7900 GRE", 27_455),
    ("RX 7900 XT", 29_147), ("RX 7900 XTX", 31_466),
    ("RX 9060", 17_641), ("RX 9060 XT", 19_733), ("RX 9070 GRE", 23_054), ("RX 9070", 25_381),
    ("RX 9070 XT", 26_938),
    ("PRO W6400", 8_341), ("PRO W6600", 14_990), ("PRO W6800", 20_755), ("PRO W7500", 13_260),
    ("PRO W7600", 16_717), ("PRO W7700", 22_826), ("PRO W7800", 27_086), ("PRO W7900", 27_689),
    ("Arc A310", 5_463), ("Arc A380", 6_349), ("Arc A580", 12_066), ("Arc A750", 12_618),
    ("Arc A770", 13_391), ("Arc B570", 14_305), ("Arc B580", 16_093), ("Arc Pro A60", 9_909),
    ("Arc Pro B50", 12_873), ("Arc Pro B60", 14_690), ("Arc Pro B65", 17_939), ("Arc Pro B70", 18_775),
    ("RX 6300M", 5_363), ("RX 6450M", 6_601), ("RX 6500M", 7_284), ("RX 6550M", 9_675), ("RX 6600M", 13_765),
    ("RX 6600S", 13_650), ("RX 6650M", 15_249), ("RX 6650M XT", 16_081), ("RX 6700M", 13_665),
    ("RX 6700S", 14_923), ("RX 6800S", 15_578), ("RX 6850M XT", 17_499),
    ("RX 7600M", 10_937), ("RX 7600M XT", 15_010), ("RX 7600S", 15_648), ("RX 7700S", 15_495),
    ("RX 7800M", 17_446), ("RX 7900M", 22_220), ("8050S", 16_444), ("8060S", 18_084),
    ("Arc A530M", 8_010), ("Arc A730M", 9_808), ("Arc A770M", 11_935),
];
const NVIDIA_LAPTOP: &[(&str, u32)] = &[
    ("RTX 2050", 7_732), ("RTX 2060", 11_353), ("RTX 2060 with Max-Q Design", 9_583),
    ("RTX 2070 with Max-Q Design", 11_419), ("RTX 2070 SUPER with Max-Q Design", 13_078),
    ("RTX 2080", 15_014), ("RTX 2080 with Max-Q Design", 12_424),
    ("RTX 3050", 11_719), ("RTX 3050 4GB", 9_496), ("RTX 3050 6GB", 10_124), ("RTX 3050 A", 10_758),
    ("RTX 3050 Ti", 10_063), ("RTX 3060", 13_089), ("RTX 3070", 14_993), ("RTX 3070 Ti", 17_226),
    ("RTX 3080", 16_019), ("RTX 3080 Ti", 18_792),
    ("RTX 4050", 14_188), ("RTX 4060", 17_311), ("RTX 4070", 19_459), ("RTX 4080", 24_737),
    ("RTX 4090", 27_021),
    ("RTX 5050", 13_932), ("RTX 5060", 16_788), ("RTX 5070", 19_205), ("RTX 5070 Ti", 22_537),
    ("RTX 5080", 26_402), ("RTX 5090", 28_452),
    ("RTX A1000", 9_380), ("RTX A1000 6GB", 10_001), ("RTX A2000", 9_381), ("RTX A2000 8GB", 10_320),
    ("RTX A4000", 14_541), ("RTX A4500", 16_762), ("RTX A5000", 16_411), ("RTX A5500", 17_139),
    ("RTX 500 Ada Generation", 11_197), ("RTX 2000 Ada Generation", 14_793),
    ("RTX 3000 Ada Generation", 16_073), ("RTX 3500 Ada Generation", 19_579),
    ("RTX 4000 Ada Generation", 21_746), ("RTX 5000 Ada Generation", 23_169),
    ("RTX PRO 500 Blackwell Generation", 12_890), ("RTX PRO 1000 Blackwell Generation", 14_589),
    ("RTX PRO 2000 Blackwell Generation", 16_427), ("RTX PRO 3000 Blackwell Generation", 21_028),
    ("RTX PRO 4000 Blackwell Generation", 22_842), ("RTX PRO 5000 Blackwell Generation", 24_511),
];
/// What a chip without memory of its own counts for: well below any card here.
const SHARED: u32 = 50;

/// In percent of the tuned card. `card` is the name people use: "RTX 4050
/// Laptop". `None` for one that is not listed; a name that only looks like a
/// listed one is another card.
pub(crate) fn of(card: &str, laptop: bool) -> Option<u32> {
    let laptop = laptop || card.contains("Laptop") || card.contains("with Max-Q");
    let plain = card.replace("Laptop", "").split_whitespace().collect::<Vec<_>>().join(" ");
    let find = |name: &str| {
        let own = if laptop && name.contains("RTX") { NVIDIA_LAPTOP } else { CARDS };
        own.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)).map(|&(_, marks)| marks * 100 / TUNED)
    };
    // "RTX 4060 Ti 16GB" is the same chip; the "RTX 3050 6GB" is not, and is listed.
    find(&plain).or_else(|| find(plain.rsplit_once(' ').filter(|(_, size)| is_size(size))?.0))
        .or_else(|| shared(&plain).then_some(SHARED))
}

/// "6GB", as in "RTX 3050 6GB".
pub(crate) fn is_size(word: &str) -> bool {
    word.to_ascii_uppercase().strip_suffix("GB").is_some_and(|n| n.parse::<u32>().is_ok())
}

/// Graphics that are part of the processor: "780M", "Arc 140V", "UHD 770".
fn shared(card: &str) -> bool {
    let lower = card.to_ascii_lowercase();
    let model = lower.strip_prefix("arc").unwrap_or(&lower).split_whitespace().next().unwrap_or_default();
    let digits = model.trim_end_matches(char::is_alphabetic);
    lower.starts_with("uhd") || lower.starts_with("iris") || matches!(&*lower, "arc" | "amd radeon(tm) graphics" | "amd radeon graphics")
        || digits.len() == 3 && digits.bytes().all(|b| b.is_ascii_digit()) && matches!(&model[3..], "m" | "v" | "t")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_is_found_by_its_whole_name() {
        for (card, laptop, speed) in [
            ("RTX 4050 Laptop", true, Some(100)),
            ("RTX 4060", false, Some(137)),
            ("RTX 4060 Ti", false, Some(158)),
            ("RTX 4060 Ti 16GB", false, Some(158)),
            ("RTX 4070", false, Some(189)),
            ("RTX 4070 Super", false, Some(211)),
            ("RTX 4070 Ti SUPER", false, Some(224)),
            // The laptop chips are much slower than the cards they are named after.
            ("RTX 4060 Laptop", false, Some(122)),
            ("RTX 4070 Laptop", true, Some(137)),
            ("RTX 4080 Laptop", true, Some(174)),
            ("RTX 4090 Laptop", true, Some(190)),
            ("RTX 3050 6GB Laptop", true, Some(71)),
            ("RTX 2070 with Max-Q Design", false, Some(80)),
            ("RTX PRO 6000 Blackwell Max-Q Workstation Edition", false, Some(224)),
            ("RTX A2000 12GB", false, Some(95)),
            ("RX 7600M XT", false, Some(105)),
            ("Arc A770M", false, Some(84)),
            // Part of the processor, however much memory it was lent.
            ("780M", false, Some(50)),
            ("Arc 140V", false, Some(50)),
            ("Arc", false, Some(50)),
            ("UHD 770", false, Some(50)),
            ("RTX 4060 with Max-Q Design", false, None),
            ("RTX 6070", false, None),
            ("GTX 1660", false, None),
            ("", false, None),
        ] {
            assert_eq!(of(card, laptop), speed, "{card}");
        }
    }

    #[test]
    fn paces_follow_the_speed_and_an_unknown_card_is_taken_for_the_tuned_one() {
        assert_eq!([54, 88, 90, 100, 137, 189, 268].map(|s| Pace::of(Some(s), false)),
            [Pace::Below, Pace::Below, Pace::Same, Pace::Same, Pace::Ahead, Pace::Fast, Pace::Top]);
        assert_eq!(Pace::of(Some(137), true), Pace::Same);
        assert_eq!([false, true].map(|wide| Pace::of(None, wide)), [Pace::Same; 2]);
        assert!(Pace::Below < Pace::Top);
    }
}
