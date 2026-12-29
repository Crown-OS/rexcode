//! Register the desktop faces once, before CrownUI measures its first row.
//! The original faces are distributed under the SIL Open Font License in
//! fonts/Geist-OFL.txt. The package installs a copy alongside its notices.
use crownui::prelude::AppConfig;

const SANS: &[&[u8]] = &[
    include_bytes!("../fonts/Geist.ttf"),
    include_bytes!("../fonts/Geist-Italic.ttf"),
    include_bytes!("../fonts/Geist-Medium.ttf"),
    include_bytes!("../fonts/Geist-SemiBold.ttf"),
    include_bytes!("../fonts/Geist-Bold.ttf"),
];
const MONO: &[&[u8]] = &[
    include_bytes!("../fonts/GeistMono.ttf"),
    include_bytes!("../fonts/GeistMono-Medium.ttf"),
];

/// Install Geist and Geist Mono as named families. User preferences can
/// still select a system face for either family.
pub fn register(mut config: AppConfig) -> AppConfig {
    for (family, faces) in [("Geist", SANS), ("Geist Mono", MONO)] {
        for face in faces {
            config = config.font(face.to_vec(), Some(family));
        }
    }
    config
}
