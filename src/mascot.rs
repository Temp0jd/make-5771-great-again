use std::sync::OnceLock;

use eframe::egui;

/// Identifiers for the 17 embedded chibi Morimens emoji stickers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum MascotId {
    KeeperHi = 0,
    RamonaPoint = 1,
    ErikaOk = 2,
    WandaWork = 3,
    TuruSleep = 4,
    KekesiCry = 5,
    LuotanEasy = 6,
    OgierSalute = 7,
    AgrippaWatch = 8,
    KeeperMe = 9,
    CelestePray = 10,
    DexterCheers = 11,
    RamonaPro = 12,
    BrownDunno = 13,
    HiloVanish = 14,
    KekesiGrudge = 15,
    WincorRun = 16,
}

impl MascotId {
    pub const ALL_LABELED: &[(Self, &str)] = &[
        (Self::KeeperHi, "守密人·招呼"),
        (Self::KeeperMe, "守密人·是我"),
        (Self::RamonaPoint, "拉蒙娜·指示"),
        (Self::RamonaPro, "拉蒙娜·专业"),
        (Self::ErikaOk, "艾瑞卡·OK"),
        (Self::WandaWork, "旺达·忙碌"),
        (Self::WincorRun, "温科尔·冲刺"),
        (Self::DexterCheers, "德克斯特·干杯"),
        (Self::LuotanEasy, "洛坦·轻松"),
        (Self::OgierSalute, "奥吉尔·敬礼"),
        (Self::AgrippaWatch, "阿格里帕·观察"),
        (Self::CelestePray, "赛蕾丝特·祈祷"),
        (Self::TuruSleep, "图鲁·摸鱼"),
        (Self::BrownDunno, "布朗·摊手"),
        (Self::HiloVanish, "希洛·撤退"),
        (Self::KekesiCry, "柯克丝·落泪"),
        (Self::KekesiGrudge, "柯克丝·怨念"),
    ];
}

const ENTRIES: [(&str, &[u8]); 17] = [
    ("keeper-hi", include_bytes!("../assets/emoji/keeper-hi.png")),
    (
        "ramona-point",
        include_bytes!("../assets/emoji/ramona-point.png"),
    ),
    ("erika-ok", include_bytes!("../assets/emoji/erika-ok.png")),
    (
        "wanda-work",
        include_bytes!("../assets/emoji/wanda-work.png"),
    ),
    (
        "turu-sleep",
        include_bytes!("../assets/emoji/turu-sleep.png"),
    ),
    (
        "kekesi-cry",
        include_bytes!("../assets/emoji/kekesi-cry.png"),
    ),
    (
        "luotan-easy",
        include_bytes!("../assets/emoji/luotan-easy.png"),
    ),
    (
        "ogier-salute",
        include_bytes!("../assets/emoji/ogier-salute.png"),
    ),
    (
        "agrippa-watch",
        include_bytes!("../assets/emoji/agrippa-watch.png"),
    ),
    ("keeper-me", include_bytes!("../assets/emoji/keeper-me.png")),
    (
        "celeste-pray",
        include_bytes!("../assets/emoji/celeste-pray.png"),
    ),
    (
        "dexter-cheers",
        include_bytes!("../assets/emoji/dexter-cheers.png"),
    ),
    (
        "ramona-pro",
        include_bytes!("../assets/emoji/ramona-pro.png"),
    ),
    (
        "brown-dunno",
        include_bytes!("../assets/emoji/brown-dunno.png"),
    ),
    (
        "hilo-vanish",
        include_bytes!("../assets/emoji/hilo-vanish.png"),
    ),
    (
        "kekesi-grudge",
        include_bytes!("../assets/emoji/kekesi-grudge.png"),
    ),
    (
        "wincor-run",
        include_bytes!("../assets/emoji/wincor-run.png"),
    ),
];

/// Chibi Morimens emoji embedded into the binary for UI decoration.
///
/// Textures are decoded lazily on first render so startup only pays for the
/// stickers visible on the active page instead of all 17 PNGs upfront.
///
/// These are official 《忘却前夜》(Morimens) battle emojis, sourced from the
/// community wiki mirror for personal fan use only — do not redistribute
/// commercially. Replace or remove the `assets/emoji/` files if the project
/// is ever published beyond personal use.
pub struct Mascots {
    slots: [OnceLock<egui::TextureHandle>; 17],
}

impl Mascots {
    pub fn new(_ctx: &egui::Context) -> Self {
        Self {
            slots: std::array::from_fn(|_| OnceLock::new()),
        }
    }

    /// Returns the lazily decoded GPU texture for `id`.
    pub fn get(&self, ctx: &egui::Context, id: MascotId) -> &egui::TextureHandle {
        let idx = id as usize;
        self.slots[idx].get_or_init(|| {
            let (name, bytes) = ENTRIES[idx];
            load(ctx, name, bytes)
        })
    }
}

fn load(ctx: &egui::Context, name: &str, bytes: &[u8]) -> egui::TextureHandle {
    let image = decode(name, bytes).into_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let color_image = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    ctx.load_texture(
        format!("mascot-{name}"),
        color_image,
        egui::TextureOptions::LINEAR,
    )
}

fn decode(name: &str, bytes: &[u8]) -> image::DynamicImage {
    image::load_from_memory(bytes)
        .unwrap_or_else(|error| panic!("内嵌表情 {name} 解码失败：{error}"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn embedded_emojis_decode_with_enabled_image_formats() {
        for (name, bytes) in super::ENTRIES {
            super::decode(name, bytes);
        }
    }
}
