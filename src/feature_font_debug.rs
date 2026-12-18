//! Whether Settings → Appearance offers Font colors, the font debugging switch
//! that draws each piece of text in a color for the font setting it comes
//! from (src/font_colors.rs; 29 Oct). Off, the row isn't drawn and the setting
//! is ignored wherever it's read; a saved choice is kept, for when it's on
//! again. Off for launch (asked for 2026-12-18).

pub const ENABLED: bool = false;
