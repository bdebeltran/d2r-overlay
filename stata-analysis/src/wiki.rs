pub struct Table {
    pub form: &'static str,
    pub short: &'static str,
    pub base_frames: u32,
    pub needed: &'static [u32],
}

impl Table {
    pub fn fastest(&self) -> u32 {
        self.base_frames + 1 - self.needed.len() as u32
    }

    pub fn needed_for(&self, frames: u32) -> Option<u32> {
        let i = self.base_frames.checked_sub(frames)?;
        self.needed.get(i as usize).copied()
    }

    pub fn label(&self, stat: Breakpoint) -> &'static str {
        if self.short.is_empty() {
            stat.name()
        } else {
            self.short
        }
    }
}

pub struct MergedRow {
    pub frames: u32,
    pub needed: Vec<Option<u32>>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Breakpoint {
    Fcr,
    Fhr,
    Fbr,
}

impl Breakpoint {
    pub fn name(self) -> &'static str {
        match self {
            Self::Fcr => "FCR",
            Self::Fhr => "FHR",
            Self::Fbr => "FBR",
        }
    }

    pub fn rate_name(self) -> &'static str {
        match self {
            Self::Fcr => "Casts / s",
            Self::Fhr | Self::Fbr => "Seconds",
        }
    }

    pub fn rate(self, frames: u32) -> String {
        match self {
            Self::Fcr => format!("{:.2}", GAME_FPS / frames as f32),
            Self::Fhr | Self::Fbr => format!("{:.2}", frames as f32 / GAME_FPS),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Topic {
    Breakpoints(Breakpoint),
    Merc,
    Cube,
    Runes,
}

pub const TOPICS: [Topic; 6] = [
    Topic::Breakpoints(Breakpoint::Fcr),
    Topic::Breakpoints(Breakpoint::Fhr),
    Topic::Breakpoints(Breakpoint::Fbr),
    Topic::Merc,
    Topic::Cube,
    Topic::Runes,
];

pub const WIKI_LAYOUT: u32 = 1;

pub fn from_old_layout(topic: usize, page: usize) -> (usize, usize) {
    let at = |topic: Topic| TOPICS.iter().position(|&t| t == topic).unwrap_or(0);
    let cube = |page: CubePage| {
        let sub = CUBE_PAGES.iter().position(|&p| p == page).unwrap_or(0);
        (at(Topic::Cube), sub)
    };
    match (topic, page) {
        (4, _) => cube(CubePage::Sockets),
        (5, _) => cube(CubePage::Crafting),
        (6, 1) => cube(CubePage::Sunders),
        (6, _) => cube(CubePage::General),
        (7, _) => (at(Topic::Runes), 0),
        other => other,
    }
}

impl Topic {
    pub fn tab(self) -> &'static str {
        match self {
            Self::Breakpoints(stat) => stat.name(),
            Self::Merc => "A2 merc",
            Self::Cube => "Cube",
            Self::Runes => "Runes",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Breakpoints(Breakpoint::Fcr) => "FCR breakpoints",
            Self::Breakpoints(Breakpoint::Fhr) => "FHR breakpoints",
            Self::Breakpoints(Breakpoint::Fbr) => "FBR breakpoints",
            Self::Merc => "Act 2 mercenary weapon",
            Self::Cube => "Horadric Cube",
            Self::Runes => "Rune prices",
        }
    }

    pub fn pages(self) -> &'static [&'static str] {
        match self {
            Self::Cube => &CUBE_PAGE_TABS,
            _ => &[],
        }
    }

    pub fn about(self, page: usize) -> &'static str {
        match self {
            Self::Cube => CubePage::at(page).about(),
            Self::Breakpoints(Breakpoint::Fcr) => {
                "Faster cast rate needed per cast, in frames of 25 a second"
            }
            Self::Breakpoints(Breakpoint::Fhr) => {
                "Faster hit recovery needed per hit recovery, in frames of 25 a second"
            }
            Self::Breakpoints(Breakpoint::Fbr) => {
                "Faster block rate needed per block, in frames of 25 a second"
            }
            Self::Merc => "Bases for Infinity and Insight, with their hidden stats",
            Self::Runes => "What each rune sells for, in Ist, Ber and Perfect Amethyst",
        }
    }

    pub fn shows_sockets(topic: usize, page: usize) -> bool {
        TOPICS.get(topic) == Some(&Self::Cube) && CubePage::at(page) == CubePage::Sockets
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CubePage {
    General,
    Sockets,
    Crafting,
    Sunders,
}

pub const CUBE_PAGES: [CubePage; 4] = [
    CubePage::General,
    CubePage::Sockets,
    CubePage::Crafting,
    CubePage::Sunders,
];
const CUBE_PAGE_TABS: [&str; 4] = ["General", "Sockets", "Crafting", "Sunders"];

impl CubePage {
    pub fn at(page: usize) -> Self {
        CUBE_PAGES.get(page).copied().unwrap_or(CUBE_PAGES[0])
    }

    pub fn about(self) -> &'static str {
        match self {
            Self::General => "Upgrading, rerolling and repairing items, and the respec token",
            Self::Sockets => "Adding sockets in the cube and by Larzuk, and emptying them",
            Self::Crafting => "The crafted items worth making in the cube",
            Self::Sunders => {
                "A Latent sunder charm made Renewed: its mildest penalty and five more stats"
            }
        }
    }
}

pub struct ClassTables {
    pub class: &'static str,
    pub fcr: &'static [Table],
    pub fhr: &'static [Table],
    pub fbr: &'static [Table],
}

impl ClassTables {
    pub fn tables(&self, stat: Breakpoint) -> &'static [Table] {
        match stat {
            Breakpoint::Fcr => self.fcr,
            Breakpoint::Fhr => self.fhr,
            Breakpoint::Fbr => self.fbr,
        }
    }

    pub fn merged(&self, stat: Breakpoint) -> Vec<MergedRow> {
        let tables = self.tables(stat);
        let (Some(slowest), Some(fastest)) = (
            tables.iter().map(|t| t.base_frames).max(),
            tables.iter().map(Table::fastest).min(),
        ) else {
            return Vec::new();
        };
        (fastest..=slowest)
            .rev()
            .map(|frames| MergedRow {
                frames,
                needed: tables.iter().map(|t| t.needed_for(frames)).collect(),
            })
            .collect()
    }
}

pub const RUNES: [&str; 33] = [
    "El", "Eld", "Tir", "Nef", "Eth", "Ith", "Tal", "Ral", "Ort", "Thul", "Amn", "Sol", "Shael",
    "Dol", "Hel", "Io", "Lum", "Ko", "Fal", "Lem", "Pul", "Um", "Mal", "Ist", "Gul", "Vex", "Ohm",
    "Lo", "Sur", "Ber", "Jah", "Cham", "Zod",
];

pub const GAME_FPS: f32 = 25.0;

const fn usual(base_frames: u32, needed: &'static [u32]) -> Table {
    form("", "", base_frames, needed)
}

const fn form(
    form: &'static str,
    short: &'static str,
    base_frames: u32,
    needed: &'static [u32],
) -> Table {
    Table {
        form,
        short,
        base_frames,
        needed,
    }
}

const FCR_15: &[u32] = &[0, 9, 18, 30, 48, 75, 125];
const FCR_13: &[u32] = &[0, 9, 20, 37, 63, 105, 200];
const RECOVERY_11: &[u32] = &[0, 6, 13, 20, 32, 52, 86, 174, 600];
const RECOVERY_9: &[u32] = &[0, 7, 15, 27, 48, 86, 200];
const FHR_13: &[u32] = &[0, 5, 10, 16, 26, 39, 56, 86, 152, 377];
const FHR_15: &[u32] = &[0, 5, 9, 14, 20, 30, 42, 60, 86, 142, 280];
const RECOVERY_7: &[u32] = &[0, 9, 20, 42, 86, 280];
const FBR_5: &[u32] = &[0, 13, 32, 86, 600];

pub const CLASSES: [ClassTables; 9] = [
    ClassTables {
        class: "Amazon",
        fcr: &[usual(19, &[0, 7, 14, 22, 32, 48, 68, 99, 152])],
        fhr: &[usual(11, RECOVERY_11)],
        fbr: &[
            form(
                "One-handed swinging weapons",
                "1H swing",
                17,
                &[0, 4, 6, 11, 15, 23, 29, 40, 56, 80, 120, 200, 480],
            ),
            form("Other weapons", "Other", 5, FBR_5),
        ],
    },
    ClassTables {
        class: "Assassin",
        fcr: &[usual(16, &[0, 8, 16, 27, 42, 65, 102, 174])],
        fhr: &[usual(9, RECOVERY_9)],
        fbr: &[usual(5, FBR_5)],
    },
    ClassTables {
        class: "Barbarian",
        fcr: &[usual(13, FCR_13)],
        fhr: &[usual(9, RECOVERY_9)],
        fbr: &[usual(7, RECOVERY_7)],
    },
    ClassTables {
        class: "Druid",
        fcr: &[
            form("Human form", "Human", 18, &[0, 4, 10, 19, 30, 46, 68, 99, 163]),
            form("Werebear", "Werebear", 16, &[0, 7, 15, 26, 40, 63, 99, 163]),
            form("Werewolf", "Werewolf", 16, &[0, 6, 14, 26, 40, 60, 95, 157]),
        ],
        fhr: &[
            form(
                "Human form, one-handed swinging weapons",
                "1H swing",
                14,
                &[0, 3, 7, 13, 19, 29, 42, 63, 99, 174, 456],
            ),
            form("Human form, other weapons", "Other", 13, FHR_13),
            form(
                "Werebear",
                "Werebear",
                13,
                &[0, 5, 10, 16, 24, 37, 54, 86, 152, 360],
            ),
            form("Werewolf", "Werewolf", 7, RECOVERY_7),
        ],
        fbr: &[
            form("Human form", "Human", 11, RECOVERY_11),
            form("Werebear", "Werebear", 12, &[0, 5, 10, 16, 27, 40, 65, 109, 223]),
            form("Werewolf", "Werewolf", 9, RECOVERY_9),
        ],
    },
    ClassTables {
        class: "Necromancer",
        fcr: &[
            form("Human form", "Human", 15, FCR_15),
            form(
                "Vampire form",
                "Vampire",
                23,
                &[0, 6, 11, 18, 24, 35, 48, 65, 86, 120, 180],
            ),
        ],
        fhr: &[
            form("Human form", "Human", 13, FHR_13),
            form(
                "Vampire form",
                "Vampire",
                15,
                &[0, 2, 6, 10, 16, 24, 34, 48, 72, 117],
            ),
        ],
        fbr: &[usual(11, RECOVERY_11)],
    },
    ClassTables {
        class: "Paladin",
        fcr: &[usual(15, FCR_15)],
        fhr: &[
            form(
                "Spears and staves",
                "Spears",
                13,
                &[0, 3, 7, 13, 20, 32, 48, 75, 129, 280],
            ),
            form("Other weapons", "Other", 9, RECOVERY_9),
        ],
        fbr: &[
            form("Without Holy Shield", "Usual", 5, FBR_5),
            form("Holy Shield", "Holy Shield", 2, &[0, 86]),
        ],
    },
    ClassTables {
        class: "Sorceress",
        fcr: &[
            form("Other skills", "Other", 13, FCR_13),
            form(
                "Lightning, Chain Lightning",
                "Lightning",
                19,
                &[0, 7, 15, 23, 35, 52, 78, 117, 194],
            ),
        ],
        fhr: &[usual(15, FHR_15)],
        fbr: &[usual(9, RECOVERY_9)],
    },
    ClassTables {
        class: "Warlock",
        fcr: &[usual(15, FCR_15)],
        fhr: &[usual(13, FHR_13)],
        fbr: &[usual(11, RECOVERY_11)],
    },
    ClassTables {
        class: "Mercenaries",
        fcr: &[form(
            "Act 3 Iron Wolf",
            "Act 3",
            17,
            &[0, 8, 15, 26, 39, 58, 86, 138],
        )],
        fhr: &[
            form("Act 1 Rogue", "Act 1", 11, RECOVERY_11),
            form("Act 2 Desert mercenary", "Act 2", 15, FHR_15),
            form(
                "Act 3 Iron Wolf",
                "Act 3",
                17,
                &[0, 5, 8, 13, 18, 24, 32, 46, 63, 86, 133, 232, 600],
            ),
            form("Act 5 Barbarian", "Act 5", 9, RECOVERY_9),
        ],
        fbr: &[],
    },
];

pub struct MercBase {
    pub name: &'static str,
    pub spear: bool,
    pub damage: (u32, u32),
    pub wsm: i32,
    pub str: u32,
    pub dex: u32,
    pub level: u32,
    pub max_sockets: u32,
}

impl MercBase {
    pub fn eth_damage(&self) -> (u32, u32) {
        (self.damage.0 * 3 / 2, self.damage.1 * 3 / 2)
    }

    pub fn eth_average(&self) -> f32 {
        let (min, max) = self.eth_damage();
        (min + max) as f32 / 2.0
    }

    pub fn eth_requirements(&self) -> (u32, u32) {
        (self.str.saturating_sub(10), self.dex.saturating_sub(10))
    }

    pub fn eth_merc_level(&self) -> Option<u32> {
        let (str, dex) = self.eth_requirements();
        (MERC_MIN_LEVEL..=MERC_MAX_LEVEL)
            .find(|&level| {
                let (s, d) = merc_stats(level);
                s >= str && d >= dex
            })
            .map(|level| level.max(self.level))
    }
}

const fn base(
    name: &'static str,
    spear: bool,
    damage: (u32, u32),
    wsm: i32,
    (str, dex): (u32, u32),
    level: u32,
    max_sockets: u32,
) -> MercBase {
    MercBase {
        name,
        spear,
        damage,
        wsm,
        str,
        dex,
        level,
        max_sockets,
    }
}

pub const ELITE_BASES: [MercBase; 9] = [
    base("Thresher", false, (12, 141), -10, (152, 118), 53, 5),
    base("Giant Thresher", false, (40, 114), -10, (188, 140), 66, 6),
    base("Great Poleaxe", false, (46, 127), 0, (179, 99), 63, 6),
    base("Cryptic Axe", false, (33, 150), 10, (165, 103), 59, 5),
    base("Colossus Voulge", false, (17, 165), 10, (210, 55), 48, 4),
    base("Mancatcher", true, (42, 92), -20, (132, 134), 55, 5),
    base("Stygian Pike", true, (29, 144), 0, (168, 97), 49, 4),
    base("Ghost Spear", true, (18, 155), 0, (122, 163), 62, 6),
    base("War Pike", true, (33, 178), 20, (165, 106), 66, 6),
];

pub const EXCEPTIONAL_BASES: [MercBase; 5] = [
    base("Battle Scythe", false, (18, 45), -10, (82, 82), 25, 5),
    base("Grim Scythe", false, (30, 70), -10, (140, 140), 25, 6),
    base("Bill", false, (14, 53), 0, (95, 0), 25, 4),
    base("Bec-de-Corbin", false, (13, 85), 0, (133, 91), 25, 6),
    base("Partizan", false, (34, 75), 10, (113, 67), 23, 5),
];

const MERC_MIN_LEVEL: u32 = 9;
const MERC_MAX_LEVEL: u32 = 98;

pub fn merc_stats(level: u32) -> (u32, u32) {
    let (from, str, dex) = match level {
        75.. => (75, 173, 139),
        43.. => (43, 117, 91),
        _ => (MERC_MIN_LEVEL, 57, 40),
    };
    let up = level.saturating_sub(from);
    (str + up * 14 / 8, dex + up * 12 / 8)
}

fn attack_rate(ias: u32, wsm: i32) -> u32 {
    let eias = (120 * ias / (120 + ias)) as i32 - wsm;
    (100 + eias).clamp(15, 175) as u32
}

pub fn jab_frames(ias: u32, wsm: i32) -> u32 {
    3584u32.div_ceil(256 * attack_rate(ias, wsm) / 100)
}

const MAX_IAS: u32 = 250;

pub fn ias_breakpoints(wsm: i32, frames: fn(u32, i32) -> u32) -> Vec<(u32, u32)> {
    let mut steps: Vec<(u32, u32)> = Vec::new();
    for ias in 0..=MAX_IAS {
        let f = frames(ias, wsm);
        if steps.last().is_none_or(|&(_, last)| f < last) {
            steps.push((ias, f));
        }
    }
    steps
}

pub const WSM_GROUPS: [(i32, &str); 5] = [
    (-20, "Mancatcher"),
    (-10, "Thresher, Giant Thresher"),
    (0, "Great Poleaxe, Stygian Pike, Ghost Spear"),
    (10, "Cryptic Axe, Colossus Voulge"),
    (20, "War Pike"),
];

pub const GEAR_IAS: [(&str, u32); 7] = [
    ("None", 0),
    ("Andariel's Visage", 20),
    ("Andariel's + IAS jewel", 35),
    ("Treachery", 45),
    ("Treachery + helm jewel", 60),
    ("Treachery + Andariel's", 65),
    ("Treachery + Andariel's + jewel", 80),
];

pub const MERC_PICKS: [(&str, &str); 5] = [
    (
        "Eth Thresher",
        "the usual pick: fast, the lowest Str of the fast elites",
    ),
    (
        "Eth Giant Thresher",
        "as fast, a little more damage, much more Str",
    ),
    (
        "Eth Great Poleaxe, Cryptic Axe",
        "harder hits, slower: good with little IAS",
    ),
    (
        "Mancatcher",
        "the fastest and cheapest, the weakest hits; a spear, so no Insight",
    ),
    (
        "Colossus Voulge",
        "Larzuk always gives it exactly 4 sockets, but it is slow and needs 200 Str",
    ),
];

pub const MERC_FACTS: [&str; 8] = [
    "Infinity needs merc level 63 (66 on a Giant Thresher or War Pike), Insight 27",
    "Merc items never lose durability: ethereal is +50% damage for free",
    "Str/Dex without gear: 117/91 at level 43, 173/139 at 75, 213/173 at 98",
    "Auras: Normal Prayer, Defiance, Blessed Aim; Nightmare and Hell all six (with Thorns, Holy Freeze, Might)",
    "Spears take Infinity but not Insight; a Hyperion Spear holds only 3 sockets",
    "Larzuk gives the most sockets: 4 only on Colossus Voulge and Stygian Pike; else a dropped 4-socket base, or cube Ral + Amn + Perfect Amethyst with a normal base",
    "About 82% of his attacks are Jabs, 2 hits each; frames per Jab is what IAS buys",
    "IAS: Andariel's Visage 20, an IAS jewel 15, Treachery 45; Infinity and Insight none",
];

pub struct Recipe {
    pub name: &'static str,
    pub ingredients: &'static str,
    pub result: &'static str,
}

const fn recipe(name: &'static str, ingredients: &'static str, result: &'static str) -> Recipe {
    Recipe {
        name,
        ingredients,
        result,
    }
}

pub const SOCKET_RECIPES: [Recipe; 4] = [
    recipe("Weapon", "Ral + Amn + Perfect Amethyst", ""),
    recipe("Body armor", "Tal + Thul + Perfect Topaz", ""),
    recipe("Helm", "Ral + Thul + Perfect Sapphire", ""),
    recipe("Shield", "Tal + Amn + Perfect Ruby", ""),
];

pub const RARE_SOCKET: Recipe = recipe(
    "Rare item",
    "3 Perfect Skull + Stone of Jordan",
    "an unsocketed rare gets 1 socket",
);

pub const UNSOCKET: Recipe = recipe(
    "Any socketed item",
    "Hel + Scroll of Town Portal",
    "the sockets stay, what is in them is destroyed; a runeword goes back to its plain base",
);

pub const LARZUK: [(&str, &str); 3] = [
    ("Normal, superior", "the base's max at its item level"),
    ("Magic", "1 or 2, even odds"),
    ("Rare, set, unique, crafted", "1"),
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BaseKind {
    BodyArmor,
    Helm,
    Shield,
    Sword,
    Axe,
    Mace,
    Polearm,
    Spear,
}

pub const BASE_COLUMNS: [&str; 4] = ["Armor", "Swords", "Axes, maces", "Polearms, spears"];

impl BaseKind {
    pub fn column(self) -> usize {
        match self {
            Self::BodyArmor | Self::Helm | Self::Shield => 0,
            Self::Sword => 1,
            Self::Axe | Self::Mace => 2,
            Self::Polearm | Self::Spear => 3,
        }
    }
}

pub struct SocketBase {
    pub name: &'static str,
    pub kind: BaseKind,
    pub max: u32,
    pub tiers: [u32; 3],
    pub level: u32,
}

const fn socket_base(
    name: &'static str,
    kind: BaseKind,
    max: u32,
    tiers: [u32; 3],
    level: u32,
) -> SocketBase {
    SocketBase {
        name,
        kind,
        max,
        tiers,
        level,
    }
}

pub const BANDS: [&str; 3] = ["ilvl 1-25", "26-40", "41+"];

const SHIELD: [u32; 3] = [3, 3, 4];
const PALADIN_SHIELD: [u32; 3] = [3, 4, 4];
const HELM: [u32; 3] = [2, 2, 3];
const SIX: [u32; 3] = [3, 4, 6];
const AXE: [u32; 3] = [4, 5, 6];

pub const SOCKET_BASES: [SocketBase; 24] = [
    socket_base("Archon Plate", BaseKind::BodyArmor, 4, SIX, 84),
    socket_base("Dusk Shroud", BaseKind::BodyArmor, 4, SIX, 65),
    socket_base("Wire Fleece", BaseKind::BodyArmor, 4, SIX, 70),
    socket_base("Mage Plate", BaseKind::BodyArmor, 3, SIX, 60),
    socket_base("Shako", BaseKind::Helm, 2, HELM, 58),
    socket_base("Bone Visage", BaseKind::Helm, 3, HELM, 84),
    socket_base("Monarch", BaseKind::Shield, 4, SHIELD, 72),
    socket_base("Sacred Targe", BaseKind::Shield, 4, PALADIN_SHIELD, 63),
    socket_base("Sacred Rondache", BaseKind::Shield, 4, PALADIN_SHIELD, 70),
    socket_base("Crystal Sword", BaseKind::Sword, 6, SIX, 11),
    socket_base("Broad Sword", BaseKind::Sword, 4, SIX, 15),
    socket_base("Phase Blade", BaseKind::Sword, 6, SIX, 73),
    socket_base("Colossus Blade", BaseKind::Sword, 6, SIX, 85),
    socket_base("Berserker Axe", BaseKind::Axe, 6, AXE, 85),
    socket_base("Flail", BaseKind::Mace, 5, SIX, 19),
    socket_base("Thresher", BaseKind::Polearm, 5, SIX, 71),
    socket_base("Giant Thresher", BaseKind::Polearm, 6, SIX, 85),
    socket_base("Great Poleaxe", BaseKind::Polearm, 6, SIX, 84),
    socket_base("Cryptic Axe", BaseKind::Polearm, 5, SIX, 79),
    socket_base("Colossus Voulge", BaseKind::Polearm, 4, SIX, 64),
    socket_base("Mancatcher", BaseKind::Spear, 5, SIX, 74),
    socket_base("Stygian Pike", BaseKind::Spear, 4, SIX, 66),
    socket_base("Ghost Spear", BaseKind::Spear, 6, SIX, 83),
    socket_base("War Pike", BaseKind::Spear, 6, SIX, 85),
];

impl SocketBase {
    pub fn max_at(&self, band: usize) -> u32 {
        self.max.min(self.tiers[band.min(2)])
    }

    pub fn drops_in(&self, band: usize) -> bool {
        let top = [25, 40, u32::MAX];
        top.get(band).is_some_and(|&top| self.level <= top)
    }

    pub fn find(name: &str) -> Option<usize> {
        (SOCKET_BASES.iter()).position(|b| b.name.eq_ignore_ascii_case(name))
    }
}

pub fn socket_odds(max: u32) -> Vec<(u32, f32)> {
    (1..=max.clamp(1, 6))
        .map(|n| {
            let rolls = if n == max { 7 - max } else { 1 };
            (n, rolls as f32 / 6.0)
        })
        .collect()
}

pub struct Craft {
    pub name: &'static str,
    pub ingredients: &'static str,
    pub mods: &'static str,
}

pub const CRAFTS: [Craft; 5] = [
    Craft {
        name: "Caster amulet",
        ingredients: "Magic amulet + jewel + Ral + Perfect Amethyst",
        mods: "5-10% FCR, 4-10% mana regen, +10-20 mana",
    },
    Craft {
        name: "Blood gloves",
        ingredients: "Magic Heavy Gloves + jewel + Nef + Perfect Ruby",
        mods: "5-10% crushing blow, 1-3% life leech, +10-20 life",
    },
    Craft {
        name: "Caster ring",
        ingredients: "Magic ring + jewel + Amn + Perfect Amethyst",
        mods: "4-10% mana regen, +10-20 mana, +1-5 energy",
    },
    Craft {
        name: "Blood ring",
        ingredients: "Magic ring + jewel + Sol + Perfect Ruby",
        mods: "1-3% life leech, +10-20 life, +1-5 strength",
    },
    Craft {
        name: "Blood amulet",
        ingredients: "Magic amulet + jewel + Amn + Perfect Ruby",
        mods: "5-10% faster run/walk, 1-4% life leech, +10-20 life",
    },
];

pub fn crafted_ilvl(character: u32, base: u32) -> u32 {
    (character / 2 + base / 2).min(99)
}

pub const CRAFT_AFFIXES: [(u32, [u32; 4]); 4] = [
    (1, [40, 20, 20, 20]),
    (31, [0, 60, 20, 20]),
    (51, [0, 0, 80, 20]),
    (71, [0, 0, 0, 100]),
];

pub fn base_ilvl_for(character: u32, ilvl: u32) -> Option<u32> {
    (1..=99).find(|&base| crafted_ilvl(character, base) >= ilvl)
}

pub const CUBE_RECIPES: [(&str, &[Recipe]); 4] = [
    (
        "Upgrade a unique or set item",
        &[
            recipe(
                "Weapon, normal to exceptional",
                "Ral + Sol + Perfect Emerald",
                "",
            ),
            recipe(
                "Weapon, exceptional to elite",
                "Lum + Pul + Perfect Emerald",
                "",
            ),
            recipe(
                "Armor, normal to exceptional",
                "Tal + Shael + Perfect Diamond",
                "",
            ),
            recipe(
                "Armor, exceptional to elite",
                "Ko + Lem + Perfect Diamond",
                "",
            ),
        ],
    ),
    (
        "Upgrade a rare item",
        &[
            recipe(
                "Weapon, normal to exceptional",
                "Ort + Amn + Perfect Sapphire",
                "",
            ),
            recipe(
                "Weapon, exceptional to elite",
                "Fal + Um + Perfect Sapphire",
                "",
            ),
            recipe(
                "Armor, normal to exceptional",
                "Ral + Thul + Perfect Amethyst",
                "",
            ),
            recipe(
                "Armor, exceptional to elite",
                "Ko + Pul + Perfect Amethyst",
                "",
            ),
        ],
    ),
    (
        "Reroll",
        &[
            recipe(
                "Magic item",
                "3 Perfect gems (any)",
                "a new magic item of the same base and item level: grand charms",
            ),
            recipe(
                "Rare item",
                "Perfect Skull + Stone of Jordan",
                "a new rare of the same base, item level from yours and the old item's",
            ),
            recipe(
                "Rare item, cheap",
                "6 Perfect Skull",
                "a new rare of the same base at a lower item level",
            ),
        ],
    ),
    (
        "Repair and other",
        &[
            recipe(
                "Repair",
                "Weapon + Ort · armor + Ral",
                "full durability; add a chipped (weapon) or flawed (armor) gem to recharge too; not ethereal items",
            ),
            recipe(
                "Token of Absolution",
                "Twisted Essence of Suffering + Charged Essence of Hatred + Burning Essence of Terror + Festering Essence of Destruction",
                "a token that resets skills and stats; the essences drop from Andariel or Duriel, Mephisto, Diablo and Baal",
            ),
        ],
    ),
];

pub struct Sunder {
    pub charm: &'static str,
    pub ingredients: &'static str,
    pub penalty: &'static str,
    pub latent: (i32, i32),
    pub element: &'static str,
}

impl Sunder {
    pub fn renewed(&self) -> i32 {
        self.latent.1
    }

    pub fn is_penalty(&self, roll: crate::catalog::StatRoll) -> bool {
        let (harshest, mildest) = self.latent;
        (roll.min, roll.max) == (mildest.unsigned_abs(), harshest.unsigned_abs())
    }
}

pub fn latent(name: &str) -> Option<&'static Sunder> {
    let charm = name.strip_prefix("Latent ")?;
    SUNDER_RECIPES.iter().find(|s| s.charm.eq_ignore_ascii_case(charm))
}

pub const SUNDER_RECIPES: [Sunder; 6] = [
    Sunder {
        charm: "Rotting Fissure",
        ingredients: "Ko + Perfect Emerald + Western Worldstone Shard",
        penalty: "Poison Resist",
        latent: (-90, -70),
        element: "+5-15% to Poison Skill Damage or -5-10% to Enemy Poison Resistance",
    },
    Sunder {
        charm: "Cold Rupture",
        ingredients: "Lum + Perfect Sapphire + Eastern Worldstone Shard",
        penalty: "Cold Resist",
        latent: (-90, -70),
        element: "+5-15% to Cold Skill Damage or -5-10% to Enemy Cold Resistance",
    },
    Sunder {
        charm: "Crack of the Heavens",
        ingredients: "Fal + Perfect Topaz + Southern Worldstone Shard",
        penalty: "Lightning Resist",
        latent: (-90, -70),
        element: "+5-15% to Lightning Skill Damage or -5-10% to Enemy Lightning Resistance",
    },
    Sunder {
        charm: "Flame Rift",
        ingredients: "Io + Perfect Ruby + Deep Worldstone Shard",
        penalty: "Fire Resist",
        latent: (-90, -70),
        element: "+5-15% to Fire Skill Damage or -5-10% to Enemy Fire Resistance",
    },
    Sunder {
        charm: "Bone Break",
        ingredients: "Pul + Perfect Amethyst + Northern Worldstone Shard",
        penalty: "Physical Damage Received Reduced by",
        latent: (-20, -10),
        element: "+75-100% Enhanced Damage or -5-10% to Enemy Physical Damage Resistance",
    },
    Sunder {
        charm: "Black Cleft",
        ingredients: "Mal + Perfect Diamond + Southern Worldstone Shard + Deep Worldstone Shard + Northern Worldstone Shard",
        penalty: "Magic Resist",
        latent: (-65, -45),
        element: "+10-15% to Magic Skill Damage or -5-10% to Enemy Magic Resistance",
    },
];

pub const RENEWED_STATS: [&str; 4] = [
    "14-25% magic find or 20-55% extra gold",
    "+10-65 life or +10-75 mana",
    "5-10% faster run/walk, 12-24% faster hit recovery (3 in 5) or +3-8 all attributes",
    "Magic Damage Reduced by 5-10 or Damage Reduced by 5-10",
];

#[derive(Debug, PartialEq)]
pub enum Ingredient<'a> {
    Between(&'static str),
    Item(Option<&'a str>, &'a str),
}

pub fn ingredient_pieces(ingredients: &str) -> Vec<Ingredient<'_>> {
    let mut pieces = Vec::new();
    for (i, group) in ingredients.split(" · ").enumerate() {
        if i > 0 {
            pieces.push(Ingredient::Between(" · "));
        }
        for (j, part) in group.split(" + ").enumerate() {
            if j > 0 {
                pieces.push(Ingredient::Between(" + "));
            }
            pieces.push(match part.split_once(' ') {
                Some((count, name)) if count.parse::<u32>().is_ok() => {
                    Ingredient::Item(Some(count), name)
                }
                _ => Ingredient::Item(None, part),
            });
        }
    }
    pieces
}

pub fn icon_of(ingredient: &str) -> &str {
    match ingredient {
        "Stone of Jordan" | "Magic ring" => "Ring",
        "Magic amulet" => "Amulet",
        "Magic Heavy Gloves" => "Heavy Gloves",
        _ if ingredient.starts_with("Latent ") => "Grand Charm",
        _ => ingredient,
    }
}

pub const CRAFT_LEVELS: [u32; 5] = [99, 95, 90, 85, 80];
