//! The recycle bin's own artwork: a macOS Big Sur-style translucent cylindrical
//! bin whose contents rise as the bin fills, then overflow at the rim.
//!
//! The five PNGs in `assets/trash-{0..4}.png` are baked by
//! `scripts/bake-trash-icons.py` from `yeyushengfan258/BigSur-icon-theme`
//! (GPL-3.0-or-later, compatible with Winova's AGPL-3.0-or-later): level 0 is
//! the theme's empty cylindrical bin, level 4 its overflowing one, and 1–3
//! fill it from the bottom using the full icon's own contents behind the empty
//! bin's silhouette. The same artwork is used in the Dock and on the desktop.
//!
//! Tiers are chosen from the item count `SHQueryRecycleBin` reports (already
//! computed off the UI thread by both callers); nobody re-reads the bin here.

use std::sync::OnceLock;

use muelle_shell::icons::IconImage;

use crate::file_manager;

/// How the dock names the bin's artwork variant for each tier, and the string
/// `Visuals` caches it under. Stable: the on-disk icon cache keys on these.
const VARIANTS: [&str; 5] = ["vacia", "nivel-1", "nivel-2", "nivel-3", "llena"];

/// Highest valid fill tier index (full/overflowing bin).
pub const MAX_TIER: usize = VARIANTS.len() - 1;

/// The name the dock writes under the artwork when the shell's own display
/// name is not read (the recycle bin item is not a file on disk).
pub const NAME: &str = "回收站";

const ARTWORK: [&[u8]; 5] = [
    include_bytes!("../assets/trash-0.png"),
    include_bytes!("../assets/trash-1.png"),
    include_bytes!("../assets/trash-2.png"),
    include_bytes!("../assets/trash-3.png"),
    include_bytes!("../assets/trash-4.png"),
];

/// A fill tier for the bin's item count: empty, a few, some, many, full.
#[must_use]
pub fn tier_for(items: u64) -> usize {
    match items {
        0 => 0,
        1..=2 => 1,
        3..=9 => 2,
        10..=39 => 3,
        _ => MAX_TIER,
    }
}

/// The variant string for `tier`, naming the artwork in `Visuals`' cache.
#[must_use]
pub fn variant(tier: usize) -> &'static str {
    VARIANTS[tier.min(MAX_TIER)]
}

/// Parses a bin variant string (including the legacy `"empty"` / `"full"`
/// names) into its tier index, or `None` if `variant` is not a bin variant.
#[must_use]
pub fn parse_variant(variant: &str) -> Option<usize> {
    if let Some(index) = VARIANTS.iter().position(|candidate| *candidate == variant) {
        return Some(index);
    }
    match variant {
        "empty" => Some(0),
        "full" => Some(MAX_TIER),
        _ => None,
    }
}

/// The tier a cached variant string stands for.
#[must_use]
pub fn tier_of_variant(variant: &str) -> usize {
    parse_variant(variant).unwrap_or(0)
}

/// The icon for `tier`, premultiplied BGRA, decoded on first use.
#[must_use]
pub fn icon(tier: usize) -> Option<&'static IconImage> {
    static ICONS: OnceLock<[Option<IconImage>; 5]> = OnceLock::new();
    let icons = ICONS.get_or_init(|| ARTWORK.map(file_manager::decode));
    icons[tier.min(MAX_TIER)].as_ref()
}

/// Whether `variant` is one of the bin's; lets the icon pipeline route only
/// the bin's requests here and leave every other id to the shell cache.
#[must_use]
pub fn is_trash_variant(variant: &str) -> bool {
    parse_variant(variant).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tier_has_artwork_and_a_variant() {
        for tier in 0..VARIANTS.len() {
            let icon = icon(tier).expect("baked artwork decodes");
            assert_eq!((icon.width, icon.height), (256, 256));
            assert_eq!(icon.bgra.len(), 256 * 256 * 4);
            assert_eq!(tier_of_variant(variant(tier)), tier);
            assert!(is_trash_variant(variant(tier)));
        }
        // Out-of-range tiers clamp instead of panicking.
        assert!(icon(99).is_some());
        assert_eq!(variant(99), VARIANTS[MAX_TIER]);
    }

    #[test]
    fn legacy_variants_map_to_expected_tiers() {
        assert!(is_trash_variant("empty"));
        assert!(is_trash_variant("full"));
        assert_eq!(tier_of_variant("empty"), 0);
        assert_eq!(tier_of_variant("full"), MAX_TIER);
        assert!(!is_trash_variant("other"));
        assert_eq!(parse_variant("other"), None);
    }

    #[test]
    fn tiers_grow_with_the_bin_contents() {
        assert_eq!(tier_for(0), 0);
        assert_eq!(tier_for(1), 1);
        assert_eq!(tier_for(2), 1);
        assert_eq!(tier_for(3), 2);
        assert_eq!(tier_for(9), 2);
        assert_eq!(tier_for(10), 3);
        assert_eq!(tier_for(39), 3);
        assert_eq!(tier_for(40), 4);
        assert_eq!(tier_for(100_000), 4);
    }
}
