use qrcode::render::unicode::Dense1x2;
use qrcode::{Color, QrCode};

/// The QR code for [`Host::url`](crate::Host::url).
pub struct Qr {
    code: QrCode,
}

impl Qr {
    pub(crate) fn new(url: &str) -> Self {
        // Hostnames are at most 253 bytes, far below a QR code's capacity.
        let code = QrCode::new(url).expect("the URL fits in a QR code");
        Self { code }
    }

    /// The code drawn with Unicode blocks, for printing to a terminal.
    pub fn to_string(&self) -> String {
        // Swapped colours, so the code scans on dark terminals.
        self.code
            .render::<Dense1x2>()
            .dark_color(Dense1x2::Light)
            .light_color(Dense1x2::Dark)
            .build()
    }

    /// Modules per side, without the quiet zone.
    pub fn size(&self) -> usize {
        self.code.width()
    }

    /// For drawing the code as a texture in the game.
    ///
    /// Leave a light border of at least four modules around the code.
    ///
    /// # Panics
    ///
    /// If `x` or `y` is not less than [`Qr::size`].
    pub fn is_dark(&self, x: usize, y: usize) -> bool {
        assert!(x < self.size() && y < self.size(), "outside the QR code");
        self.code[(x, y)] == Color::Dark
    }
}

impl std::fmt::Debug for Qr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Qr").field("size", &self.size()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws() {
        let qr = Qr::new("https://192.168.1.20:8443/#00112233445566778899aabbccddeeff");
        assert!(qr.size() >= 21);
        // Finder pattern corners are dark.
        assert!(qr.is_dark(0, 0));
        assert!(qr.is_dark(qr.size() - 1, 0));
        assert!(!qr.to_string().is_empty());
    }
}
