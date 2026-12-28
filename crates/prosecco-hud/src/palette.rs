//! Prosecco's own colours. Coral is kept for trouble and for changes that
//! still wait, so it never appears as decoration.

/// Red, green and blue as the screen shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colour(pub [u8; 3]);

const fn hex(v: u32) -> Colour {
    Colour([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// Behind everything.
pub const NIGHT: Colour = hex(0x060a0f);
/// The selected row and other raised surfaces.
pub const CARD: Colour = hex(0x14202a);
/// Hairlines.
pub const LINE: Colour = hex(0x26333f);
/// The outline of keys and buttons.
pub const EDGE: Colour = hex(0x5c7182);
/// The wine: the one accent.
pub const ICE: Colour = hex(0x7cc4eb);
/// Text on the accent.
pub const INK: Colour = hex(0x06131c);
pub const CORAL: Colour = hex(0xff9a85);
pub const TEXT: Colour = hex(0xeaf3f9);
pub const SOFT: Colour = hex(0xc6d6e1);
pub const MUTED: Colour = hex(0x9db2c2);

/// The parts of the card's memory, from the bottom of the glass up.
pub const LAYERS: [Colour; 7] =
    [hex(0x7cc4eb), hex(0x4f9ccb), hex(0xa9dbf5), hex(0x3b78a3), hex(0xddeffa), hex(0x6f8fb8), hex(0x2f5674)];
