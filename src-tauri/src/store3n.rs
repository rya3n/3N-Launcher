//! Loja 3N (`3N Store`) — curated catalog of recompiled classics and
//! exclusive PC ports with direct download, progress tracking in Downloads,
//! local executable linking, and SteamGridDB + GitHub fallback artwork.
//!
//! Only public GitHub release URLs and artwork URLs are referenced here; no
//! ROMs, local paths, credentials, or user data are stored in the catalog.

use crate::util::{now_ms, send};
use crate::{launcher, library, metadata, sgdb, storage, winapi};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, LazyLock, Mutex,
    },
    time::{Duration, Instant, SystemTime},
};
use tauri::AppHandle;
use tokio::io::AsyncWriteExt;

const ART_MEM_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const ART_DISK_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const MIN_EXE_BYTES: u64 = 64 * 1024;
const PROGRESS_EMIT_MS: u64 = 250;

pub struct CatalogEntry {
    pub slug: &'static str,
    pub name: &'static str,
    pub shelf: &'static str,
    pub platform: &'static str,
    pub featured: bool,
    pub developers: &'static [&'static str],
    pub publisher: &'static str,
    pub released_pt: &'static str,
    pub released_en: &'static str,
    pub released_ms: i64,
    pub sgdb_query: &'static str,
    pub download_url: &'static str,
    pub repo_url: &'static str,
    pub release_url: &'static str,
    pub folder_name: &'static str,
    pub exe_name: &'static str,
    pub download_size: u64,
    pub disk_size: u64,
    pub genres_pt: &'static str,
    pub genres_en: &'static str,
    pub short_pt: &'static str,
    pub short_en: &'static str,
    pub about_pt: &'static str,
    pub about_en: &'static str,
    pub features_pt: &'static str,
    pub features_en: &'static str,
    pub legal_pt: &'static str,
    pub legal_en: &'static str,
    pub minimum_pt: &'static str,
    pub minimum_en: &'static str,
    pub recommended_pt: &'static str,
    pub recommended_en: &'static str,
    pub languages_pt: &'static str,
    pub languages_en: &'static str,
    pub controller: &'static str,
    pub fallback_wide: &'static str,
    pub fallback_hero: &'static str,
    pub fallback_capsule: &'static str,
    pub screenshots: &'static [(&'static str, &'static str)],
    pub is_zip: bool,
    pub auto_fullscreen_class: Option<&'static str>,
    pub auto_fullscreen_title_hint: Option<&'static str>,
}

const DKC_SCREENSHOTS: &[(&str, &str)] = &[
    (
        "https://mario.wiki.gallery/images/8/83/Jungle_Hijinxs_SNES.png",
        "https://mario.wiki.gallery/images/8/83/Jungle_Hijinxs_SNES.png",
    ),
    (
        "https://mario.wiki.gallery/images/5/5d/Mine_Cart_Carnage_SNES.png",
        "https://mario.wiki.gallery/images/5/5d/Mine_Cart_Carnage_SNES.png",
    ),
    (
        "https://mario.wiki.gallery/images/4/4c/Coral_Capers_SNES.png",
        "https://mario.wiki.gallery/images/4/4c/Coral_Capers_SNES.png",
    ),
    (
        "https://mario.wiki.gallery/images/6/65/Snow_Barrel_Blast_5.png",
        "https://mario.wiki.gallery/images/6/65/Snow_Barrel_Blast_5.png",
    ),
    (
        "https://mario.wiki.gallery/images/b/b1/KRoolFight-SNES.png",
        "https://mario.wiki.gallery/images/b/b1/KRoolFight-SNES.png",
    ),
    (
        "https://mario.wiki.gallery/images/6/65/DKCMap.png",
        "https://mario.wiki.gallery/images/6/65/DKCMap.png",
    ),
];

const SMW_SCREENSHOTS: &[(&str, &str)] = &[
    (
        "https://mario.wiki.gallery/images/0/0c/Donut_Plains_1.png",
        "https://mario.wiki.gallery/images/0/0c/Donut_Plains_1.png",
    ),
    (
        "https://mario.wiki.gallery/images/0/02/BowserSMW.png",
        "https://mario.wiki.gallery/images/0/02/BowserSMW.png",
    ),
    (
        "https://mario.wiki.gallery/images/a/ac/Blue_Switch_Palace.png",
        "https://mario.wiki.gallery/images/a/ac/Blue_Switch_Palace.png",
    ),
    (
        "https://mario.wiki.gallery/images/6/6f/Big_Hothead_and_Lil%27_Sparky.png",
        "https://mario.wiki.gallery/images/6/6f/Big_Hothead_and_Lil%27_Sparky.png",
    ),
    (
        "https://mario.wiki.gallery/images/5/52/1-Up_Chamber.png",
        "https://mario.wiki.gallery/images/5/52/1-Up_Chamber.png",
    ),
];

const ALTTP_SCREENSHOTS: &[(&str, &str)] = &[
    (
        "https://cdn.wikimg.net/en/zeldawiki/images/1/12/ALttP_Hyrule_Castle.png",
        "https://cdn.wikimg.net/en/zeldawiki/images/1/12/ALttP_Hyrule_Castle.png",
    ),
    (
        "https://cdn.wikimg.net/en/zeldawiki/images/6/6d/Agahnim_Fight.png",
        "https://cdn.wikimg.net/en/zeldawiki/images/6/6d/Agahnim_Fight.png",
    ),
    (
        "https://cdn.wikimg.net/en/zeldawiki/images/a/ac/ALttP_Castle_Dungeon.png",
        "https://cdn.wikimg.net/en/zeldawiki/images/a/ac/ALttP_Castle_Dungeon.png",
    ),
    (
        "https://cdn.wikimg.net/en/zeldawiki/images/6/61/ALttP_Chain_Chomps.png",
        "https://cdn.wikimg.net/en/zeldawiki/images/6/61/ALttP_Chain_Chomps.png",
    ),
    (
        "https://cdn.wikimg.net/en/zeldawiki/images/8/83/ALttP_Bomb_Shop.png",
        "https://cdn.wikimg.net/en/zeldawiki/images/8/83/ALttP_Bomb_Shop.png",
    ),
];

const OOT_SCREENSHOTS: &[(&str, &str)] = &[
    (
        "https://cdn.wikimg.net/en/zeldawiki/images/d/dc/OoT_Hyrule_Field.png",
        "https://cdn.wikimg.net/en/zeldawiki/images/d/dc/OoT_Hyrule_Field.png",
    ),
    (
        "https://cdn.wikimg.net/en/zeldawiki/images/0/0b/OoT_Kokiri_Forest.png",
        "https://cdn.wikimg.net/en/zeldawiki/images/0/0b/OoT_Kokiri_Forest.png",
    ),
    (
        "https://cdn.wikimg.net/en/zeldawiki/images/9/9b/OoT_Temple_of_Time.png",
        "https://cdn.wikimg.net/en/zeldawiki/images/9/9b/OoT_Temple_of_Time.png",
    ),
    (
        "https://cdn.wikimg.net/en/zeldawiki/images/f/f7/Block_puzzle_OoT.jpg",
        "https://cdn.wikimg.net/en/zeldawiki/images/f/f7/Block_puzzle_OoT.jpg",
    ),
    (
        "https://cdn.wikimg.net/en/zeldawiki/images/b/b4/Blue_fire.jpg",
        "https://cdn.wikimg.net/en/zeldawiki/images/b/b4/Blue_fire.jpg",
    ),
];

const MM_SCREENSHOTS: &[(&str, &str)] = &[
    (
        "https://cdn.wikimg.net/en/zeldawiki/images/e/e8/MM_Termina_Field.png",
        "https://cdn.wikimg.net/en/zeldawiki/images/e/e8/MM_Termina_Field.png",
    ),
    (
        "https://cdn.wikimg.net/en/zeldawiki/images/6/6b/Anju%27s_Wedding_3.png",
        "https://cdn.wikimg.net/en/zeldawiki/images/6/6b/Anju%27s_Wedding_3.png",
    ),
    (
        "https://cdn.wikimg.net/en/zeldawiki/images/0/03/Aroma%27s_Office.png",
        "https://cdn.wikimg.net/en/zeldawiki/images/0/03/Aroma%27s_Office.png",
    ),
    (
        "https://cdn.wikimg.net/en/zeldawiki/images/f/f9/Arrow_puzzle_MM.jpg",
        "https://cdn.wikimg.net/en/zeldawiki/images/f/f9/Arrow_puzzle_MM.jpg",
    ),
    (
        "https://cdn.wikimg.net/en/zeldawiki/images/f/fb/AstralObseravtorySG.jpg",
        "https://cdn.wikimg.net/en/zeldawiki/images/f/fb/AstralObseravtorySG.jpg",
    ),
];

const MK64_SCREENSHOTS: &[(&str, &str)] = &[
    (
        "https://mario.wiki.gallery/images/e/e4/BowserandLuigiRacingonBowser%27sCastleintheMK64DemoMovie.png",
        "https://mario.wiki.gallery/images/e/e4/BowserandLuigiRacingonBowser%27sCastleintheMK64DemoMovie.png",
    ),
    (
        "https://mario.wiki.gallery/images/f/f3/BowserRacingonMarioRacewayinMK64DemoMovie%28EU%29.png",
        "https://mario.wiki.gallery/images/f/f3/BowserRacingonMarioRacewayinMK64DemoMovie%28EU%29.png",
    ),
    (
        "https://mario.wiki.gallery/images/4/47/BowserRacingonWarioStadiumintheMK64DemoMovie.png",
        "https://mario.wiki.gallery/images/4/47/BowserRacingonWarioStadiumintheMK64DemoMovie.png",
    ),
    (
        "https://mario.wiki.gallery/images/3/39/D.K.%27s_Jungle_Parkway_1.png",
        "https://mario.wiki.gallery/images/3/39/D.K.%27s_Jungle_Parkway_1.png",
    ),
    (
        "https://mario.wiki.gallery/images/b/b7/D.K.%27s_Jungle_Parkway_2.png",
        "https://mario.wiki.gallery/images/b/b7/D.K.%27s_Jungle_Parkway_2.png",
    ),
];

const SF64_SCREENSHOTS: &[(&str, &str)] = &[
    (
        "https://cdn.wikimg.net/en/strategywiki/images/d/d2/Star_Fox_64_Planet_Map.png",
        "https://cdn.wikimg.net/en/strategywiki/images/d/d2/Star_Fox_64_Planet_Map.png",
    ),
    (
        "https://cdn.wikimg.net/en/strategywiki/images/9/9a/SF64_Daniel_Chaviers_map_to_Andross.png",
        "https://cdn.wikimg.net/en/strategywiki/images/9/9a/SF64_Daniel_Chaviers_map_to_Andross.png",
    ),
    (
        "https://raw.githubusercontent.com/HarbourMasters/Starship/main/nx-logo.jpg",
        "https://raw.githubusercontent.com/HarbourMasters/Starship/main/nx-logo.jpg",
    ),
];

const UNLEASHED_SCREENSHOTS: &[(&str, &str)] = &[
    (
        "https://raw.githubusercontent.com/hedge-dev/UnleashedRecompResources/main/images/installer/raw/install_001.png",
        "https://raw.githubusercontent.com/hedge-dev/UnleashedRecompResources/main/images/installer/raw/install_001.png",
    ),
    (
        "https://raw.githubusercontent.com/hedge-dev/UnleashedRecompResources/main/images/installer/raw/install_002.png",
        "https://raw.githubusercontent.com/hedge-dev/UnleashedRecompResources/main/images/installer/raw/install_002.png",
    ),
    (
        "https://raw.githubusercontent.com/hedge-dev/UnleashedRecompResources/main/images/installer/raw/install_003.png",
        "https://raw.githubusercontent.com/hedge-dev/UnleashedRecompResources/main/images/installer/raw/install_003.png",
    ),
    (
        "https://raw.githubusercontent.com/hedge-dev/UnleashedRecompResources/main/images/installer/raw/install_004.png",
        "https://raw.githubusercontent.com/hedge-dev/UnleashedRecompResources/main/images/installer/raw/install_004.png",
    ),
    (
        "https://raw.githubusercontent.com/hedge-dev/UnleashedRecompResources/main/images/installer/raw/install_005.png",
        "https://raw.githubusercontent.com/hedge-dev/UnleashedRecompResources/main/images/installer/raw/install_005.png",
    ),
    (
        "https://raw.githubusercontent.com/hedge-dev/UnleashedRecompResources/main/images/installer/raw/install_006.png",
        "https://raw.githubusercontent.com/hedge-dev/UnleashedRecompResources/main/images/installer/raw/install_006.png",
    ),
];

pub const CATALOG: &[CatalogEntry] = &[
    CatalogEntry {
        slug: "donkey-kong-country",
        name: "Donkey Kong Country",
        shelf: "snes",
        platform: "snes",
        featured: true,
        developers: &["Rare", "rya3n (Port PC · DKC1Recomp)"],
        publisher: "Loja 3N",
        released_pt: "21 de nov. de 1994 (PC: 2026)",
        released_en: "Nov 21, 1994 (PC: 2026)",
        released_ms: 785376000000,
        sgdb_query: "Donkey Kong Country",
        download_url: "https://github.com/rya3n/donkey-kong-country-pc/releases/download/v0.1.0-beta.2/Donkey.Kong.Country.exe",
        repo_url: "https://github.com/rya3n/donkey-kong-country-pc",
        release_url: "https://github.com/rya3n/donkey-kong-country-pc/releases/tag/v0.1.0-beta.2",
        folder_name: "Donkey Kong Country",
        exe_name: "Donkey Kong Country.exe",
        download_size: 5_122_560,
        disk_size: 5_122_560,
        genres_pt: "Plataforma, Aventura, Ação",
        genres_en: "Platformer, Adventure, Action",
        short_pt: "King K. Rool e os Kremlings roubaram o estoque de bananas da Ilha Donkey Kong! Encare selvas, minas, recifes e geleiras com Donkey e Diddy Kong nesta edição recompilada nativamente para PC e totalmente traduzida para português.",
        short_en: "King K. Rool and the Kremlings stole the banana hoard from Donkey Kong Island! Brave jungles, mines, reefs, and glaciers with Donkey and Diddy Kong in this natively recompiled PC edition fully translated into Brazilian Portuguese.",
        about_pt: "# A aventura clássica, agora nativa para PC\nUm dos maiores clássicos de plataforma de todos os tempos retorna como um port nativo para Windows. Quando o temido King K. Rool e sua tropa de Kremlings invadem a Ilha Donkey Kong e roubam todo o estoque de bananas, cabe a Donkey Kong e Diddy Kong recuperar o tesouro.\n\nAlterne a qualquer momento entre a força de Donkey Kong e a agilidade de Diddy Kong para superar fases icônicas — das trilhas da selva às corridas alucinantes em carrinhos de mina, cavernas submersas e montanhas congeladas — até o confronto final no convés do Gang-Plank Galleon.\n\n# Principais destaques\nExplore 6 mundos repletos de fases secretas, salas de bônus e as letras K-O-N-G.\nConte com a ajuda dos amigos animais: Rambi, Expresso, Enguarde, Winky e Squawks.\nTrilha sonora lendária e jogabilidade fiel ao Super Nintendo original.\n\n# Edição PC (Recompilado)\nExecutável nativo para Windows x64 recompilado a partir do projeto DKC1Recomp, com tradução completa para Português do Brasil, áudio ajustado, suporte direto a controles DualShock 4 e XInput (Xbox), salvamento local na cabana da Candy e alternância entre tela cheia (F11) e proporção 4:3 ou preencher (F6).\n\n# Requisito para jogar\nO executável não inclui a ROM original. Coloque sua própria cópia sem cabeçalho de Donkey Kong Country (USA) (Rev 1).sfc na pasta do jogo para abrir direto, ou selecione o arquivo na janela do jogo.",
        about_en: "# The Classic Adventure, Now Native on PC\nOne of the greatest platforming classics of all time returns as a native Windows port. When the feared King K. Rool and his Kremling army raid Donkey Kong Island and steal the entire banana hoard, Donkey Kong and Diddy Kong must embark on an island-spanning journey to take it back.\n\nSwap on the fly between Donkey Kong's strength and Diddy Kong's agility across iconic stages — from lush jungle trails to blistering mine cart runs, sunken coral reefs, and icy peaks — all the way to the final showdown aboard Gang-Plank Galleon.\n\n# Key Highlights\nExplore 6 worlds packed with secret stages, bonus rooms, and hidden K-O-N-G letters.\nTeam up with animal buddies: Rambi, Expresso, Enguarde, Winky, and Squawks.\nLegendary soundtrack and gameplay faithful to the original Super Nintendo release.\n\n# PC Edition (Recompiled)\nNative Windows x64 executable recompiled from the public DKC1Recomp project, featuring a complete Brazilian Portuguese translation, tuned audio, direct DualShock 4 and XInput (Xbox) controller support, local saving at Candy's Save Point, and instant fullscreen (F11) and 4:3 / stretch (F6) toggles.\n\n# Requirement\nThe executable does not include the original ROM. Place your own headerless copy of Donkey Kong Country (USA) (Rev 1).sfc in the game folder to launch directly, or select the file in the game window.",
        features_pt: "Um jogador, Port nativo para PC (Windows x64), Suporte completo a controle (Xbox / DualShock 4), Tela cheia e proporção 4:3, Salvamento local, Tradução completa em Português (Brasil)",
        features_en: "Single-player, Native PC port (Windows x64), Full controller support (Xbox / DualShock 4), Fullscreen & 4:3 aspect toggle, Local saves, Full Brazilian Portuguese translation",
        legal_pt: "Port nativo independente para PC baseado no projeto DKC1Recomp (uso não comercial). Donkey Kong Country é marca de Nintendo / Rare.",
        legal_en: "Independent native PC port based on the DKC1Recomp project (non-commercial use). Donkey Kong Country is a trademark of Nintendo / Rare.",
        minimum_pt: "# Mínimos\nSO: Windows 10 (64 bits)\nProcessador: Dual-core 2.0 GHz ou superior\nMemória: 512 MB de RAM\nPlaca de vídeo: Compatível com DirectX / OpenGL\nArmazenamento: 15 MB de espaço disponível\nControle: Teclado, XInput (Xbox) ou DualShock 4",
        minimum_en: "# Minimum\nOS: Windows 10 (64-bit)\nProcessor: Dual-core 2.0 GHz or better\nMemory: 512 MB RAM\nGraphics: DirectX / OpenGL compatible GPU\nStorage: 15 MB available space\nInput: Keyboard, XInput (Xbox), or DualShock 4",
        recommended_pt: "# Recomendados\nSO: Windows 10 / 11 (64 bits)\nProcessador: Quad-core 2.5 GHz ou superior\nMemória: 2 GB de RAM\nPlaca de vídeo: GPU dedicada ou integrada moderna\nArmazenamento: 50 MB de espaço disponível\nControle: DualSense, DualShock 4 ou Controle Xbox",
        recommended_en: "# Recommended\nOS: Windows 10 / 11 (64-bit)\nProcessor: Quad-core 2.5 GHz or better\nMemory: 2 GB RAM\nGraphics: Modern dedicated or integrated GPU\nStorage: 50 MB available space\nInput: DualSense, DualShock 4, or Xbox Controller",
        languages_pt: "Interface e legendas:\nPortuguês (Brasil) — Tradução completa (menus, diálogos, dicas e créditos)\nInglês (original)",
        languages_en: "Interface and subtitles:\nPortuguese (Brazil) — Full translation (menus, dialogues, hints, and credits)\nEnglish (original)",
        controller: "full",
        fallback_wide: "https://raw.githubusercontent.com/rya3n/donkey-kong-country-pc/main/docs/assets/readme/capa-snes.svg",
        fallback_hero: "https://raw.githubusercontent.com/rya3n/donkey-kong-country-pc/main/docs/assets/readme/cabana-de-salvamento.webp",
        fallback_capsule: "https://raw.githubusercontent.com/rya3n/donkey-kong-country-pc/main/docs/assets/readme/capa-snes.svg",
        screenshots: DKC_SCREENSHOTS,
        is_zip: false,
        auto_fullscreen_class: Some("DkcRev1ExperimentalWindow"),
        auto_fullscreen_title_hint: Some("F11"),
    },
    CatalogEntry {
        slug: "super-mario-world",
        name: "Super Mario World",
        shelf: "snes",
        platform: "snes",
        featured: true,
        developers: &["Nintendo", "snesrev (Port PC · smw)"],
        publisher: "Loja 3N",
        released_pt: "21 de nov. de 1990 (PC: 2023)",
        released_en: "Nov 21, 1990 (PC: 2023)",
        released_ms: 659145600000,
        sgdb_query: "Super Mario World",
        download_url: "https://github.com/snesrev/smw/releases/download/v0.1/smw_0.1.zip",
        repo_url: "https://github.com/snesrev/smw",
        release_url: "https://github.com/snesrev/smw/releases/tag/v0.1",
        folder_name: "Super Mario World",
        exe_name: "smw.exe",
        download_size: 1_782_579,
        disk_size: 5_242_880,
        genres_pt: "Plataforma, Aventura",
        genres_en: "Platformer, Adventure",
        short_pt: "Explore Dinosaur Land ao lado de Mario, Luigi e Yoshi neste clássico eterno do Super Nintendo, agora em port nativo para Windows com suporte a controles modernos e opções de vídeo aprimoradas.",
        short_en: "Explore Dinosaur Land with Mario, Luigi, and Yoshi in this timeless Super Nintendo classic, now as a native Windows port with modern controller support and enhanced video options.",
        about_pt: "# Dinosaur Land nativa no PC\nReimplementação nativa em C do clássico Super Mario World para Windows x64, oferecendo resposta instantânea, desempenho leve e fidelidade total às 96 saídas secretas e fases icônicas do original.\n\n# Principais destaques\nJogue com Mario, Luigi e Yoshi por mundos cheios de segredos.\nSuporte nativo a controles modernos via SDL2 e teclado.\nOpções de proporção de tela e filtros gráficos em `smw.ini`.\n\n# Requisito para jogar\nO pacote não inclui a ROM original. Siga o `README.md` na pasta do jogo e forneça sua própria cópia de Super Mario World (`smw.sfc`) para gerar os assets locais.",
        about_en: "# Dinosaur Land Native on PC\nNative C reimplementation of the classic Super Mario World for Windows x64, delivering instant responsiveness, ultra-lightweight performance, and full fidelity to all 96 exits of the original.\n\n# Key Highlights\nPlay as Mario, Luigi, and Yoshi across worlds packed with secrets.\nNative modern controller and keyboard support via SDL2.\nAspect ratio and shader/filter options in `smw.ini`.\n\n# Requirement\nThe archive does not include the original ROM. Follow `README.md` inside the game folder and supply your own copy of Super Mario World (`smw.sfc`) to extract local assets.",
        features_pt: "Um jogador, Port nativo para PC (Windows x64), Suporte a controle (SDL2), Tela cheia, Salvamento local",
        features_en: "Single-player, Native PC port (Windows x64), Controller support (SDL2), Fullscreen, Local saves",
        legal_pt: "Projeto independente de código aberto (snesrev/smw). Super Mario World é marca registrada da Nintendo.",
        legal_en: "Independent open-source project (snesrev/smw). Super Mario World is a registered trademark of Nintendo.",
        minimum_pt: "# Mínimos\nSO: Windows 10 (64 bits)\nProcessador: Dual-core 1.8 GHz\nMemória: 512 MB de RAM\nPlaca de vídeo: Compatível com OpenGL / DirectX\nArmazenamento: 10 MB de espaço disponível",
        minimum_en: "# Minimum\nOS: Windows 10 (64-bit)\nProcessor: Dual-core 1.8 GHz\nMemory: 512 MB RAM\nGraphics: OpenGL / DirectX compatible GPU\nStorage: 10 MB available space",
        recommended_pt: "# Recomendados\nSO: Windows 10 / 11 (64 bits)\nProcessador: Dual-core 2.5 GHz ou superior\nMemória: 2 GB de RAM\nPlaca de vídeo: GPU dedicada ou integrada moderna\nArmazenamento: 50 MB de espaço disponível",
        recommended_en: "# Recommended\nOS: Windows 10 / 11 (64-bit)\nProcessor: Dual-core 2.5 GHz or better\nMemory: 2 GB RAM\nGraphics: Modern dedicated or integrated GPU\nStorage: 50 MB available space",
        languages_pt: "Interface e textos:\nInglês (original)",
        languages_en: "Interface and text:\nEnglish (original)",
        controller: "full",
        fallback_wide: "https://mario.wiki.gallery/images/0/0c/Donut_Plains_1.png",
        fallback_hero: "https://mario.wiki.gallery/images/0/0c/Donut_Plains_1.png",
        fallback_capsule: "https://mario.wiki.gallery/images/0/0c/Donut_Plains_1.png",
        screenshots: SMW_SCREENSHOTS,
        is_zip: true,
        auto_fullscreen_class: None,
        auto_fullscreen_title_hint: None,
    },
    CatalogEntry {
        slug: "zelda-a-link-to-the-past",
        name: "The Legend of Zelda: A Link to the Past",
        shelf: "snes",
        platform: "snes",
        featured: true,
        developers: &["Nintendo", "snesrev (Port PC · zelda3)"],
        publisher: "Loja 3N",
        released_pt: "21 de nov. de 1991 (PC: 2023)",
        released_en: "Nov 21, 1991 (PC: 2023)",
        released_ms: 690681600000,
        sgdb_query: "The Legend of Zelda: A Link to the Past",
        download_url: "https://github.com/snesrev/zelda3/releases/download/v0.3/zelda3_v0.3.zip",
        repo_url: "https://github.com/snesrev/zelda3",
        release_url: "https://github.com/snesrev/zelda3/releases/tag/v0.3",
        folder_name: "The Legend of Zelda - A Link to the Past",
        exe_name: "zelda3.exe",
        download_size: 1_887_436,
        disk_size: 6_291_456,
        genres_pt: "Ação, Aventura, RPG",
        genres_en: "Action, Adventure, RPG",
        short_pt: "Salve Hyrule e atravesse o Mundo da Luz e o Mundo das Trevas nesta obra-prima do SNES recompilada nativamente para PC com suporte opcional a widescreen e áudio aprimorado.",
        short_en: "Save Hyrule across the Light and Dark Worlds in this SNES masterpiece natively recompiled for PC with optional widescreen support and enhanced audio.",
        about_pt: "# Hyrule recompilada para PC\nReimplementação nativa em C de A Link to the Past para Windows x64, preservando a jogabilidade e a trilha lendária com melhorias opcionais como tela widescreen, troca rápida de itens e suporte nativo a controles modernos.\n\n# Principais destaques\nExplore os mundos da Luz e das Trevas com todas as masmorras e segredos.\nSuporte a controles modernos via SDL2 e resolução ajustável.\nConfiguração simples através de `zelda3.ini`.\n\n# Requisito para jogar\nO pacote não inclui a ROM original. Siga o `README.md` na pasta do jogo e use sua própria cópia de A Link to the Past (`zelda3.sfc`) para extrair os assets locais.",
        about_en: "# Hyrule Recompiled for PC\nNative C reimplementation of A Link to the Past for Windows x64, preserving classic gameplay and music with optional enhancements like widescreen, quick item switching, and modern controller support.\n\n# Key Highlights\nExplore the Light and Dark Worlds with every dungeon and secret intact.\nModern controller support via SDL2 and customizable display resolution.\nSimple configuration via `zelda3.ini`.\n\n# Requirement\nThe archive does not include the original ROM. Follow `README.md` inside the game folder and use your own copy of A Link to the Past (`zelda3.sfc`) to extract local assets.",
        features_pt: "Um jogador, Port nativo para PC (Windows x64), Widescreen opcional, Suporte a controle (SDL2), Salvamento local",
        features_en: "Single-player, Native PC port (Windows x64), Optional widescreen, Controller support (SDL2), Local saves",
        legal_pt: "Projeto independente de código aberto (snesrev/zelda3). The Legend of Zelda é marca registrada da Nintendo.",
        legal_en: "Independent open-source project (snesrev/zelda3). The Legend of Zelda is a registered trademark of Nintendo.",
        minimum_pt: "# Mínimos\nSO: Windows 10 (64 bits)\nProcessador: Dual-core 1.8 GHz\nMemória: 512 MB de RAM\nPlaca de vídeo: Compatível com OpenGL / DirectX\nArmazenamento: 15 MB de espaço disponível",
        minimum_en: "# Minimum\nOS: Windows 10 (64-bit)\nProcessor: Dual-core 1.8 GHz\nMemory: 512 MB RAM\nGraphics: OpenGL / DirectX compatible GPU\nStorage: 15 MB available space",
        recommended_pt: "# Recomendados\nSO: Windows 10 / 11 (64 bits)\nProcessador: Dual-core 2.5 GHz ou superior\nMemória: 2 GB de RAM\nPlaca de vídeo: GPU dedicada ou integrada moderna\nArmazenamento: 50 MB de espaço disponível",
        recommended_en: "# Recommended\nOS: Windows 10 / 11 (64-bit)\nProcessor: Dual-core 2.5 GHz or better\nMemory: 2 GB RAM\nGraphics: Modern dedicated or integrated GPU\nStorage: 50 MB available space",
        languages_pt: "Interface e textos:\nInglês (original)",
        languages_en: "Interface and text:\nEnglish (original)",
        controller: "full",
        fallback_wide: "https://cdn.wikimg.net/en/zeldawiki/images/1/12/ALttP_Hyrule_Castle.png",
        fallback_hero: "https://cdn.wikimg.net/en/zeldawiki/images/1/12/ALttP_Hyrule_Castle.png",
        fallback_capsule: "https://cdn.wikimg.net/en/zeldawiki/images/1/12/ALttP_Hyrule_Castle.png",
        screenshots: ALTTP_SCREENSHOTS,
        is_zip: true,
        auto_fullscreen_class: None,
        auto_fullscreen_title_hint: None,
    },
    CatalogEntry {
        slug: "zelda-ocarina-of-time",
        name: "The Legend of Zelda: Ocarina of Time",
        shelf: "n64",
        platform: "n64",
        featured: true,
        developers: &["Nintendo", "Harbour Masters (Ship of Harkinian)"],
        publisher: "Loja 3N",
        released_pt: "21 de nov. de 1998 (PC: 2026)",
        released_en: "Nov 21, 1998 (PC: 2026)",
        released_ms: 911606400000,
        sgdb_query: "The Legend of Zelda: Ocarina of Time",
        download_url: "https://github.com/HarbourMasters/Shipwright/releases/download/9.3.3/SoH-Dewey-Delta-Win64.zip",
        repo_url: "https://github.com/HarbourMasters/Shipwright",
        release_url: "https://github.com/HarbourMasters/Shipwright/releases/tag/9.3.3",
        folder_name: "Ship of Harkinian",
        exe_name: "soh.exe",
        download_size: 73_295_462,
        disk_size: 160_000_000,
        genres_pt: "Ação, Aventura",
        genres_en: "Action, Adventure",
        short_pt: "O clássico épico do Nintendo 64 através do Ship of Harkinian: port nativo para Windows com taxa de quadros destravada, câmera livre, widescreen, suporte a mods e controles modernos.",
        short_en: "The iconic Nintendo 64 classic powered by Ship of Harkinian: native Windows port with unlocked framerate, free camera, widescreen, mod support, and modern controllers.",
        about_pt: "# Ship of Harkinian (Port nativo de PC)\nVivencie Ocarina of Time como nunca antes no Windows x64. O Ship of Harkinian traz desempenho nativo, alta taxa de quadros, widescreen, câmera livre no analógico direito, melhorias de qualidade de vida, randomizer integrado e suporte a pacotes de textura.\n\n# Principais destaques\nTaxa de quadros destravada (60/120+ FPS) e widescreen nativo.\nCâmera livre, giroscópio e suporte completo a controles modernos.\nRandomizer e suporte a mods e texturas em alta definição.\n\n# Requisito para jogar\nO pacote não inclui a ROM original. Ao abrir `soh.exe`, aponte para sua própria ROM compatível de Ocarina of Time para gerar o arquivo de assets localmente.",
        about_en: "# Ship of Harkinian (Native PC Port)\nExperience Ocarina of Time like never before on Windows x64. Ship of Harkinian offers native performance, high framerates, widescreen, right-stick free camera, quality-of-life options, a built-in randomizer, and HD texture pack support.\n\n# Key Highlights\nUnlocked framerate (60/120+ FPS) and native widescreen.\nFree camera, gyro aiming, and full modern controller support.\nBuilt-in randomizer and support for mods and HD textures.\n\n# Requirement\nThe archive does not include the original ROM. On first launch of `soh.exe`, provide your own compatible Ocarina of Time ROM to generate local assets.",
        features_pt: "Um jogador, Port nativo para PC (Windows x64), 60/120+ FPS e Widescreen, Câmera livre, Randomizer integrado, Suporte a mods e controle",
        features_en: "Single-player, Native PC port (Windows x64), 60/120+ FPS & Widescreen, Free camera, Built-in randomizer, Mod & controller support",
        legal_pt: "Projeto independente de código aberto (HarbourMasters/Shipwright). The Legend of Zelda é marca registrada da Nintendo.",
        legal_en: "Independent open-source project (HarbourMasters/Shipwright). The Legend of Zelda is a registered trademark of Nintendo.",
        minimum_pt: "# Mínimos\nSO: Windows 10 (64 bits)\nProcessador: Dual-core 2.2 GHz\nMemória: 2 GB de RAM\nPlaca de vídeo: Compatível com DirectX 11 / OpenGL 4\nArmazenamento: 250 MB de espaço disponível",
        minimum_en: "# Minimum\nOS: Windows 10 (64-bit)\nProcessor: Dual-core 2.2 GHz\nMemory: 2 GB RAM\nGraphics: DirectX 11 / OpenGL 4 compatible GPU\nStorage: 250 MB available space",
        recommended_pt: "# Recomendados\nSO: Windows 10 / 11 (64 bits)\nProcessador: Quad-core 3.0 GHz ou superior\nMemória: 4 GB de RAM\nPlaca de vídeo: GPU dedicada ou integrada moderna\nArmazenamento: 1 GB de espaço disponível (com mods/texturas)",
        recommended_en: "# Recommended\nOS: Windows 10 / 11 (64-bit)\nProcessor: Quad-core 3.0 GHz or better\nMemory: 4 GB RAM\nGraphics: Modern dedicated or integrated GPU\nStorage: 1 GB available space (with mods/textures)",
        languages_pt: "Interface e textos:\nInglês (original, com suporte a mods de tradução)",
        languages_en: "Interface and text:\nEnglish (original, supports translation mods)",
        controller: "full",
        fallback_wide: "https://cdn.wikimg.net/en/zeldawiki/images/d/dc/OoT_Hyrule_Field.png",
        fallback_hero: "https://cdn.wikimg.net/en/zeldawiki/images/d/dc/OoT_Hyrule_Field.png",
        fallback_capsule: "https://cdn.wikimg.net/en/zeldawiki/images/d/dc/OoT_Hyrule_Field.png",
        screenshots: OOT_SCREENSHOTS,
        is_zip: true,
        auto_fullscreen_class: None,
        auto_fullscreen_title_hint: None,
    },
    CatalogEntry {
        slug: "zelda-majoras-mask",
        name: "The Legend of Zelda: Majora's Mask",
        shelf: "n64",
        platform: "n64",
        featured: true,
        developers: &["Nintendo", "Zelda64Recomp (Port PC · RT64)"],
        publisher: "Loja 3N",
        released_pt: "27 de abr. de 2000 (PC: 2025)",
        released_en: "Apr 27, 2000 (PC: 2025)",
        released_ms: 956793600000,
        sgdb_query: "The Legend of Zelda: Majora's Mask",
        download_url: "https://github.com/Zelda64Recomp/Zelda64Recomp/releases/download/v1.2.2/Zelda64Recompiled-v1.2.2-Windows.zip",
        repo_url: "https://github.com/Zelda64Recomp/Zelda64Recomp",
        release_url: "https://github.com/Zelda64Recomp/Zelda64Recomp/releases/tag/v1.2.2",
        folder_name: "Zelda 64 Recompiled",
        exe_name: "Zelda64Recompiled.exe",
        download_size: 28_940_697,
        disk_size: 75_000_000,
        genres_pt: "Ação, Aventura",
        genres_en: "Action, Adventure",
        short_pt: "A recompilação estática de Majora's Mask com renderizador RT64: widescreen, altas taxas de quadros, latência ultrabaixa, giroscópio e suporte a pacotes de textura em alta definição.",
        short_en: "Static recompilation of Majora's Mask powered by RT64: widescreen, high framerates, ultra-low latency, gyro aiming, and HD texture pack support.",
        about_pt: "# Zelda 64: Recompiled (RT64)\nRecompilação estática nativa para Windows x64 que entrega Majora's Mask com nitidez moderna, suporte nativo a monitores ultrawide, taxas de quadros elevadas sem alterar a física do jogo, salvamento rápido e suporte a mods e texturas.\n\n# Principais destaques\nRenderizador RT64 com alta resolução, widescreen e ultrawide.\nTaxa de quadros elevada e controles responsivos (incluindo giroscópio).\nSuporte direto a pacotes de textura em alta definição e mods.\n\n# Requisito para jogar\nO pacote não inclui a ROM original. Na primeira execução de `Zelda64Recompiled.exe`, selecione sua própria ROM US de Majora's Mask.",
        about_en: "# Zelda 64: Recompiled (RT64)\nNative Windows x64 static recompilation bringing Majora's Mask to modern displays with widescreen/ultrawide support, high framerates without breaking physics, low input latency, and mod/texture pack support.\n\n# Key Highlights\nRT64 renderer with high resolution, widescreen, and ultrawide.\nHigh framerate and responsive controls (including gyro aiming).\nDirect support for HD texture packs and community mods.\n\n# Requirement\nThe archive does not include the original ROM. On first launch of `Zelda64Recompiled.exe`, select your own US Majora's Mask ROM.",
        features_pt: "Um jogador, Recompilação estática nativa (Windows x64), Widescreen e Ultrawide, Altos FPS (RT64), Suporte a controle e mods",
        features_en: "Single-player, Native static recompilation (Windows x64), Widescreen & Ultrawide, High FPS (RT64), Controller & mod support",
        legal_pt: "Projeto independente de código aberto (Zelda64Recomp/Zelda64Recomp). The Legend of Zelda é marca registrada da Nintendo.",
        legal_en: "Independent open-source project (Zelda64Recomp/Zelda64Recomp). The Legend of Zelda is a registered trademark of Nintendo.",
        minimum_pt: "# Mínimos\nSO: Windows 10 (64 bits)\nProcessador: Quad-core 2.5 GHz\nMemória: 4 GB de RAM\nPlaca de vídeo: Compatível com Vulkan / DirectX 12\nArmazenamento: 150 MB de espaço disponível",
        minimum_en: "# Minimum\nOS: Windows 10 (64-bit)\nProcessor: Quad-core 2.5 GHz\nMemory: 4 GB RAM\nGraphics: Vulkan / DirectX 12 compatible GPU\nStorage: 150 MB available space",
        recommended_pt: "# Recomendados\nSO: Windows 10 / 11 (64 bits)\nProcessador: Quad-core 3.2 GHz ou superior\nMemória: 8 GB de RAM\nPlaca de vídeo: GPU dedicada compatível com Vulkan / DX12\nArmazenamento: 500 MB de espaço disponível",
        recommended_en: "# Recommended\nOS: Windows 10 / 11 (64-bit)\nProcessor: Quad-core 3.2 GHz or better\nMemory: 8 GB RAM\nGraphics: Dedicated Vulkan / DX12 GPU\nStorage: 500 MB available space",
        languages_pt: "Interface e textos:\nInglês (original, com suporte a mods de tradução)",
        languages_en: "Interface and text:\nEnglish (original, supports translation mods)",
        controller: "full",
        fallback_wide: "https://cdn.wikimg.net/en/zeldawiki/images/e/e8/MM_Termina_Field.png",
        fallback_hero: "https://cdn.wikimg.net/en/zeldawiki/images/e/e8/MM_Termina_Field.png",
        fallback_capsule: "https://cdn.wikimg.net/en/zeldawiki/images/e/e8/MM_Termina_Field.png",
        screenshots: MM_SCREENSHOTS,
        is_zip: true,
        auto_fullscreen_class: None,
        auto_fullscreen_title_hint: None,
    },
    CatalogEntry {
        slug: "mario-kart-64",
        name: "Mario Kart 64",
        shelf: "n64",
        platform: "n64",
        featured: false,
        developers: &["Nintendo", "Harbour Masters (SpaghettiKart)"],
        publisher: "Loja 3N",
        released_pt: "14 de dez. de 1996 (PC: 2026)",
        released_en: "Dec 14, 1996 (PC: 2026)",
        released_ms: 850521600000,
        sgdb_query: "Mario Kart 64",
        download_url: "https://github.com/HarbourMasters/SpaghettiKart/releases/download/1.0.0/spaghetti-windows.zip",
        repo_url: "https://github.com/HarbourMasters/SpaghettiKart",
        release_url: "https://github.com/HarbourMasters/SpaghettiKart/releases/tag/1.0.0",
        folder_name: "Mario Kart 64",
        exe_name: "Spaghettify.exe",
        download_size: 7_759_462,
        disk_size: 25_000_000,
        genres_pt: "Corrida, Arcade, Multijogador",
        genres_en: "Racing, Arcade, Multiplayer",
        short_pt: "Acelere pelas pistas clássicas do N64 no port nativo SpaghettiKart com widescreen, altas taxas de quadros, tela dividida local e suporte moderno a controles.",
        short_en: "Race across classic N64 tracks in the native SpaghettiKart PC port featuring widescreen, high framerates, local split-screen, and modern controller support.",
        about_pt: "# SpaghettiKart (Port nativo de Mario Kart 64)\nO clássico de corrida do Nintendo 64 roda nativamente no Windows x64 com resolução aprimorada, suporte a widescreen, taxa de quadros fluida e compatibilidade moderna com controles Xbox e PlayStation.\n\n# Principais destaques\nModos Grand Prix, Time Trials, Versus e Battle em tela dividida.\nWidescreen e alta taxa de quadros nativos.\nSuporte a mods e pistas customizadas.\n\n# Requisito para jogar\nO pacote não inclui a ROM original. Na primeira execução de `Spaghettify.exe`, forneça sua própria ROM compatível de Mario Kart 64.",
        about_en: "# SpaghettiKart (Native Mario Kart 64 PC Port)\nThe Nintendo 64 racing classic runs natively on Windows x64 with enhanced resolution, widescreen support, smooth framerates, and modern Xbox and PlayStation controller compatibility.\n\n# Key Highlights\nGrand Prix, Time Trials, Versus, and Battle modes in split-screen.\nNative widescreen and high framerate rendering.\nSupport for community mods and custom tracks.\n\n# Requirement\nThe archive does not include the original ROM. On first launch of `Spaghettify.exe`, provide your own compatible Mario Kart 64 ROM.",
        features_pt: "Um jogador e Multijogador local (até 4), Port nativo para PC (Windows x64), Widescreen, Suporte a controle",
        features_en: "Single-player & Local multiplayer (up to 4), Native PC port (Windows x64), Widescreen, Controller support",
        legal_pt: "Projeto independente de código aberto (HarbourMasters/SpaghettiKart). Mario Kart 64 é marca registrada da Nintendo.",
        legal_en: "Independent open-source project (HarbourMasters/SpaghettiKart). Mario Kart 64 is a registered trademark of Nintendo.",
        minimum_pt: "# Mínimos\nSO: Windows 10 (64 bits)\nProcessador: Dual-core 2.2 GHz\nMemória: 2 GB de RAM\nPlaca de vídeo: Compatível com DirectX 11 / OpenGL 4\nArmazenamento: 100 MB de espaço disponível",
        minimum_en: "# Minimum\nOS: Windows 10 (64-bit)\nProcessor: Dual-core 2.2 GHz\nMemory: 2 GB RAM\nGraphics: DirectX 11 / OpenGL 4 compatible GPU\nStorage: 100 MB available space",
        recommended_pt: "# Recomendados\nSO: Windows 10 / 11 (64 bits)\nProcessador: Quad-core 2.8 GHz ou superior\nMemória: 4 GB de RAM\nPlaca de vídeo: GPU dedicada ou integrada moderna\nArmazenamento: 300 MB de espaço disponível",
        recommended_en: "# Recommended\nOS: Windows 10 / 11 (64-bit)\nProcessor: Quad-core 2.8 GHz or better\nMemory: 4 GB RAM\nGraphics: Modern dedicated or integrated GPU\nStorage: 300 MB available space",
        languages_pt: "Interface e textos:\nInglês (original)",
        languages_en: "Interface and text:\nEnglish (original)",
        controller: "full",
        fallback_wide: "https://mario.wiki.gallery/images/3/39/D.K.%27s_Jungle_Parkway_1.png",
        fallback_hero: "https://mario.wiki.gallery/images/3/39/D.K.%27s_Jungle_Parkway_1.png",
        fallback_capsule: "https://mario.wiki.gallery/images/3/39/D.K.%27s_Jungle_Parkway_1.png",
        screenshots: MK64_SCREENSHOTS,
        is_zip: true,
        auto_fullscreen_class: None,
        auto_fullscreen_title_hint: None,
    },
    CatalogEntry {
        slug: "star-fox-64",
        name: "Star Fox 64",
        shelf: "n64",
        platform: "n64",
        featured: false,
        developers: &["Nintendo", "Harbour Masters (Starship)"],
        publisher: "Loja 3N",
        released_pt: "27 de abr. de 1997 (PC: 2025)",
        released_en: "Apr 27, 1997 (PC: 2025)",
        released_ms: 862099200000,
        sgdb_query: "Star Fox 64",
        download_url: "https://github.com/HarbourMasters/Starship/releases/download/v2.0.0/Starship-Barnard-Alfa-Windows.zip",
        repo_url: "https://github.com/HarbourMasters/Starship",
        release_url: "https://github.com/HarbourMasters/Starship/releases/tag/v2.0.0",
        folder_name: "Star Fox 64",
        exe_name: "Starship.exe",
        download_size: 4_194_304,
        disk_size: 16_000_000,
        genres_pt: "Ação, Nave / Shoot 'em up",
        genres_en: "Action, Rail Shooter",
        short_pt: "Comande a equipe Star Fox pelo Sistema Lylat no port nativo Starship para Windows, com suporte a widescreen, altos FPS e controles modernos.",
        short_en: "Lead the Star Fox team across the Lylat System in the native Starship PC port with widescreen, high framerates, and modern controller support.",
        about_pt: "# Starship (Port nativo de Star Fox 64)\nO clássico de combate espacial do Nintendo 64 ganha vida em execução nativa no Windows x64 com desempenho liso, suporte a widescreen, alta taxa de quadros e controles modernos.\n\n# Principais destaques\nCampanha completa com rotas alternativas pelo Sistema Lylat.\nWidescreen e taxas de quadros elevadas sem comprometer a jogabilidade.\nSuporte nativo a controles Xbox e PlayStation.\n\n# Requisito para jogar\nO pacote não inclui a ROM original. Na primeira execução de `Starship.exe`, forneça sua própria ROM compatível de Star Fox 64.",
        about_en: "# Starship (Native Star Fox 64 PC Port)\nThe Nintendo 64 space-combat classic runs natively on Windows x64 with smooth performance, widescreen support, high framerates, and modern controls.\n\n# Key Highlights\nFull campaign with branching routes across the Lylat System.\nWidescreen and high framerate support faithful to the original feel.\nNative Xbox and PlayStation controller support.\n\n# Requirement\nThe archive does not include the original ROM. On first launch of `Starship.exe`, provide your own compatible Star Fox 64 ROM.",
        features_pt: "Um jogador, Port nativo para PC (Windows x64), Widescreen, Altos FPS, Suporte a controle",
        features_en: "Single-player, Native PC port (Windows x64), Widescreen, High FPS, Controller support",
        legal_pt: "Projeto independente de código aberto (HarbourMasters/Starship). Star Fox 64 é marca registrada da Nintendo.",
        legal_en: "Independent open-source project (HarbourMasters/Starship). Star Fox 64 is a registered trademark of Nintendo.",
        minimum_pt: "# Mínimos\nSO: Windows 10 (64 bits)\nProcessador: Dual-core 2.2 GHz\nMemória: 2 GB de RAM\nPlaca de vídeo: Compatível com DirectX 11 / OpenGL 4\nArmazenamento: 80 MB de espaço disponível",
        minimum_en: "# Minimum\nOS: Windows 10 (64-bit)\nProcessor: Dual-core 2.2 GHz\nMemory: 2 GB RAM\nGraphics: DirectX 11 / OpenGL 4 compatible GPU\nStorage: 80 MB available space",
        recommended_pt: "# Recomendados\nSO: Windows 10 / 11 (64 bits)\nProcessador: Quad-core 2.8 GHz ou superior\nMemória: 4 GB de RAM\nPlaca de vídeo: GPU dedicada ou integrada moderna\nArmazenamento: 250 MB de espaço disponível",
        recommended_en: "# Recommended\nOS: Windows 10 / 11 (64-bit)\nProcessor: Quad-core 2.8 GHz or better\nMemory: 4 GB RAM\nGraphics: Modern dedicated or integrated GPU\nStorage: 250 MB available space",
        languages_pt: "Interface e áudio:\nInglês (original)",
        languages_en: "Interface and audio:\nEnglish (original)",
        controller: "full",
        fallback_wide: "https://cdn.wikimg.net/en/strategywiki/images/d/d2/Star_Fox_64_Planet_Map.png",
        fallback_hero: "https://cdn.wikimg.net/en/strategywiki/images/d/d2/Star_Fox_64_Planet_Map.png",
        fallback_capsule: "https://cdn.wikimg.net/en/strategywiki/images/d/d2/Star_Fox_64_Planet_Map.png",
        screenshots: SF64_SCREENSHOTS,
        is_zip: true,
        auto_fullscreen_class: None,
        auto_fullscreen_title_hint: None,
    },
    CatalogEntry {
        slug: "sonic-unleashed",
        name: "Sonic Unleashed",
        shelf: "hd",
        platform: "xbox360",
        featured: true,
        developers: &["Sonic Team", "hedge-dev (Unleashed Recompiled)"],
        publisher: "Loja 3N",
        released_pt: "18 de nov. de 2008 (PC: 2025)",
        released_en: "Nov 18, 2008 (PC: 2025)",
        released_ms: 1226966400000,
        sgdb_query: "Sonic Unleashed",
        download_url: "https://github.com/hedge-dev/UnleashedRecomp/releases/download/v1.0.3/UnleashedRecomp-Windows.zip",
        repo_url: "https://github.com/hedge-dev/UnleashedRecomp",
        release_url: "https://github.com/hedge-dev/UnleashedRecomp/releases/tag/v1.0.3",
        folder_name: "Sonic Unleashed",
        exe_name: "UnleashedRecomp.exe",
        download_size: 53_372_518,
        disk_size: 140_000_000,
        genres_pt: "Ação, Plataforma, Velocidade",
        genres_en: "Action, Platformer, Speed",
        short_pt: "Recompilação nativa para PC da versão de Xbox 360 de Sonic Unleashed: altas taxas de quadros, ultrawide, áudio surround, suporte a mods e gráficos em resolução moderna.",
        short_en: "Native PC static recompilation of the Xbox 360 edition of Sonic Unleashed: high framerates, ultrawide, surround audio, mod support, and crisp modern resolutions.",
        about_pt: "# Unleashed Recompiled (Xbox 360 nativo no PC)\nA aclamada aventura diurna e noturna de Sonic chega ao Windows x64 por meio de recompilação estática nativa. Corra em alta velocidade por Apotos, Spagonia, Rooftop Run e mais com gráficos em alta definição, taxas de quadros elevadas e tempos de carregamento mínimos.\n\n# Principais destaques\nSuporte nativo a 60/120+ FPS, resoluções altas e ultrawide.\nCompatível com controles DualSense, DualShock 4 e Xbox.\nSuporte a mods, DLCs e melhorias gráficas opcionais.\n\n# Requisito para jogar\nO pacote não inclui os arquivos do jogo original. Ao abrir `UnleashedRecomp.exe`, forneça seu próprio dump da versão Xbox 360 (Title Update incluído, se desejar) pelo assistente de instalação integrado.",
        about_en: "# Unleashed Recompiled (Native Xbox 360 PC Port)\nSonic's high-speed daytime and nighttime globe-trotting adventure runs natively on Windows x64 via static recompilation, delivering high resolutions, unlocked framerates, and minimal load times.\n\n# Key Highlights\nNative 60/120+ FPS, high resolutions, and ultrawide support.\nFull DualSense, DualShock 4, and Xbox controller compatibility.\nSupport for community mods, DLCs, and optional visual upgrades.\n\n# Requirement\nThe archive does not include original game files. On first launch of `UnleashedRecomp.exe`, supply your own Xbox 360 game dump via the built-in installer wizard.",
        features_pt: "Um jogador, Recompilação estática nativa (Windows x64), 60/120+ FPS e Ultrawide, Suporte a mods e controle",
        features_en: "Single-player, Native static recompilation (Windows x64), 60/120+ FPS & Ultrawide, Mod & controller support",
        legal_pt: "Projeto independente de código aberto (hedge-dev/UnleashedRecomp). Sonic Unleashed é marca registrada da SEGA.",
        legal_en: "Independent open-source project (hedge-dev/UnleashedRecomp). Sonic Unleashed is a registered trademark of SEGA.",
        minimum_pt: "# Mínimos\nSO: Windows 10 (64 bits)\nProcessador: Quad-core 3.0 GHz (suporte a AVX)\nMemória: 8 GB de RAM\nPlaca de vídeo: Compatível com DirectX 12 / Vulkan (2 GB VRAM)\nArmazenamento: 10 GB de espaço disponível (com arquivos do jogo)",
        minimum_en: "# Minimum\nOS: Windows 10 (64-bit)\nProcessor: Quad-core 3.0 GHz (AVX support)\nMemory: 8 GB RAM\nGraphics: DirectX 12 / Vulkan GPU (2 GB VRAM)\nStorage: 10 GB available space (with game files)",
        recommended_pt: "# Recomendados\nSO: Windows 10 / 11 (64 bits)\nProcessador: 6+ núcleos 3.5 GHz ou superior\nMemória: 16 GB de RAM\nPlaca de vídeo: GPU dedicada moderna (4+ GB VRAM)\nArmazenamento: 15 GB de espaço disponível (SSD)",
        recommended_en: "# Recommended\nOS: Windows 10 / 11 (64-bit)\nProcessor: 6+ core 3.5 GHz or better\nMemory: 16 GB RAM\nGraphics: Modern dedicated GPU (4+ GB VRAM)\nStorage: 15 GB available space (SSD)",
        languages_pt: "Interface e legendas:\nInglês, Espanhol, Francês, Alemão, Italiano e Japonês (conforme dump original)",
        languages_en: "Interface and subtitles:\nEnglish, Spanish, French, German, Italian, and Japanese (per original dump)",
        controller: "full",
        fallback_wide: "https://raw.githubusercontent.com/hedge-dev/UnleashedRecompResources/main/images/installer/raw/install_001.png",
        fallback_hero: "https://raw.githubusercontent.com/hedge-dev/UnleashedRecompResources/main/images/installer/raw/install_001.png",
        fallback_capsule: "https://raw.githubusercontent.com/hedge-dev/UnleashedRecompResources/main/images/game_icon.png",
        screenshots: UNLEASHED_SCREENSHOTS,
        is_zip: true,
        auto_fullscreen_class: None,
        auto_fullscreen_title_hint: None,
    },
];

pub fn lib_id(slug: &str) -> String {
    format!("store3n-{slug}")
}

pub fn store_appid(slug: &str) -> String {
    format!("store3n:{slug}")
}

fn find_entry(slug: &str) -> Option<&'static CatalogEntry> {
    let clean = slug.trim().trim_start_matches("store3n:");
    CATALOG.iter().find(|e| e.slug.eq_ignore_ascii_case(clean))
}

fn is_pt(lang: &str) -> bool {
    matches!(lang, "pt" | "brazilian" | "pt-BR" | "pt-br")
}

/* ------------------------------------------------------------------ */
/* Artwork enrichment + caching (SteamGridDB with GitHub raw fallback) */
/* ------------------------------------------------------------------ */

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ResolvedArt {
    capsule: Option<String>,
    hero: Option<String>,
    local_hero: Option<String>,
    logo: Option<String>,
    header: Option<String>,
    grid: Option<String>,
    // Candidate lists for downloading into local library artwork cache.
    heroes: Vec<String>,
    logos: Vec<String>,
    capsules: Vec<String>,
    grids: Vec<String>,
}

static ART_MEM: LazyLock<Mutex<HashMap<String, (Instant, ResolvedArt)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Drop in-memory artwork cache during in-game sleep.
pub fn trim_cache() {
    let mut m = ART_MEM.lock().unwrap();
    m.clear();
    m.shrink_to_fit();
}

fn cache_file(app: &AppHandle) -> PathBuf {
    launcher(app).dirs.data.join("store3n-cache").join("art-v2.json")
}

fn preview_art_id(slug: &str) -> String {
    format!("_store3n-{slug}")
}

fn local_hero_exists(app: &AppHandle, slug: &str, url: &str) -> bool {
    let prefix = format!("app://art/{}/", preview_art_id(slug));
    let Some(filename) = url.strip_prefix(&prefix) else { return false };
    !filename.is_empty() && launcher(app).dirs.art.join(preview_art_id(slug)).join(filename).is_file()
}

async fn ensure_local_hero(app: &AppHandle, entry: &CatalogEntry, art: &mut ResolvedArt) -> bool {
    if let Some(existing) = art.local_hero.as_deref() {
        if local_hero_exists(app, entry.slug, existing) {
            return false;
        }
        art.local_hero = None;
    }

    let mut urls = Vec::new();
    for u in &art.heroes {
        if !urls.contains(u) {
            urls.push(u.clone());
        }
    }
    if let Some(u) = &art.hero {
        if !urls.contains(u) {
            urls.push(u.clone());
        }
    }
    let fb = entry.fallback_hero.to_string();
    if !urls.contains(&fb) {
        urls.push(fb);
    }

    let preview_id = preview_art_id(entry.slug);
    let dir = launcher(app).dirs.art.join(&preview_id);
    if tokio::fs::create_dir_all(&dir).await.is_err() {
        return false;
    }
    if let Some(filename) = metadata::download(&urls, &dir.join("hero")).await {
        art.local_hero = Some(format!("app://art/{preview_id}/{filename}"));
        return true;
    }
    false
}

fn read_disk_art(path: &Path) -> HashMap<String, ResolvedArt> {
    let Ok(meta) = std::fs::metadata(path) else { return HashMap::new() };
    let Ok(modified) = meta.modified() else { return HashMap::new() };
    if SystemTime::now().duration_since(modified).map(|a| a >= ART_DISK_TTL).unwrap_or(true) {
        return HashMap::new();
    }
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write_disk_art(path: &Path, map: &HashMap<String, ResolvedArt>) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec(map) {
        let _ = crate::util::atomic_write(path, bytes);
    }
}

static DISK_ART_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

fn merge_disk_art_sync(path: &Path, slug: &str, art: ResolvedArt) {
    let _guard = DISK_ART_LOCK.lock().unwrap();
    let mut disk = read_disk_art(path);
    disk.insert(slug.to_string(), art);
    write_disk_art(path, &disk);
}

async fn read_disk_art_entry(path: PathBuf, slug: String) -> Option<ResolvedArt> {
    tokio::task::spawn_blocking(move || {
        let _guard = DISK_ART_LOCK.lock().unwrap();
        read_disk_art(&path).remove(&slug)
    })
    .await
    .ok()
    .flatten()
}

async fn merge_disk_art_entry(path: PathBuf, slug: String, art: ResolvedArt) {
    let _ = tokio::task::spawn_blocking(move || {
        merge_disk_art_sync(&path, &slug, art);
    })
    .await;
}

async fn resolve_art(app: &AppHandle, entry: &CatalogEntry) -> ResolvedArt {
    let cached = ART_MEM.lock().unwrap().get(entry.slug).cloned();
    if let Some((at, mut art)) = cached {
        if at.elapsed() < ART_MEM_TTL {
            let hero_ok = art
                .local_hero
                .as_deref()
                .is_some_and(|u| local_hero_exists(app, entry.slug, u));
            if hero_ok {
                return art;
            }
            if ensure_local_hero(app, entry, &mut art).await {
                ART_MEM.lock().unwrap().insert(entry.slug.to_string(), (Instant::now(), art.clone()));
            }
            return art;
        }
    }

    let path = cache_file(app);
    if let Some(mut art) = read_disk_art_entry(path.clone(), entry.slug.to_string()).await {
        if ensure_local_hero(app, entry, &mut art).await {
            merge_disk_art_entry(path.clone(), entry.slug.to_string(), art.clone()).await;
        }
        ART_MEM.lock().unwrap().insert(entry.slug.to_string(), (Instant::now(), art.clone()));
        return art;
    }

    let (sgdb_key, data_dir) = {
        let l = launcher(app);
        let key = l.settings.lock().unwrap().data["sgdbKey"].as_str().unwrap_or("").to_string();
        (key, l.dirs.data.clone())
    };

    let mut art = ResolvedArt::default();
    if let Some(access) = sgdb::access(&sgdb_key) {
        if let Some(c) = metadata::sgdb_candidates(&access, None, entry.sgdb_query, &data_dir, false).await {
            art.capsule = c.capsule.first().cloned();
            art.hero = c.hero.first().cloned();
            art.logo = c.logo.first().cloned();
            art.grid = c.grid.first().cloned();
            art.header = c.hero.first().cloned().or_else(|| c.banner.first().cloned());
            art.heroes = c.hero.into_iter().take(4).collect();
            art.logos = c.logo.into_iter().take(4).collect();
            art.capsules = c.capsule.into_iter().take(4).collect();
            art.grids = c.grid.into_iter().take(3).collect();
        }
    }

    // Cache the hero locally under `_store3n-<slug>` so the PS5 hero drift,
    // sideways wipe, and scrim tint extraction run with full CORS access.
    ensure_local_hero(app, entry, &mut art).await;

    // Only persist to disk and memory when we actually retrieved SGDB URLs so a temporary
    // offline startup doesn't pin empty fallbacks for 24h.
    let got_any = art.capsule.is_some() || art.hero.is_some() || art.logo.is_some() || art.grid.is_some();
    if got_any {
        merge_disk_art_entry(path, entry.slug.to_string(), art.clone()).await;
        ART_MEM.lock().unwrap().insert(entry.slug.to_string(), (Instant::now(), art.clone()));
    }
    art
}

/* ------------------------------------------------------------------ */
/* JSON builders                                                       */
/* ------------------------------------------------------------------ */

fn build_item(entry: &CatalogEntry, art: &ResolvedArt, lang: &str) -> Value {
    let pt = is_pt(lang);
    let short = if pt { entry.short_pt } else { entry.short_en };
    let genres = if pt { entry.genres_pt } else { entry.genres_en };
    let released = if pt { entry.released_pt } else { entry.released_en };
    let developer = entry.developers.join(", ");
    let categories: Vec<&str> = genres.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();

    let capsule = art.capsule.as_deref().unwrap_or(entry.fallback_capsule);
    let has_capsule = art.capsule.is_some();
    let hero = art
        .local_hero
        .as_deref()
        .or(art.hero.as_deref())
        .unwrap_or(entry.fallback_hero);
    let header = if art.hero.is_some() {
        art.local_hero
            .as_deref()
            .or(art.header.as_deref())
            .unwrap_or(entry.fallback_wide)
    } else {
        art.header.as_deref().unwrap_or(entry.fallback_wide)
    };
    let logo = art.logo.as_deref();

    let screenshots: Vec<Value> = entry
        .screenshots
        .iter()
        .map(|(full, thumb)| json!({ "full": full, "thumb": thumb }))
        .collect();

    json!({
        "appid": store_appid(entry.slug),
        "slug": entry.slug,
        "source": "store3n",
        "name": entry.name,
        "short": short,
        "developer": developer,
        "publisher": entry.publisher,
        "categories": categories,
        "released": released,
        "comingSoon": false,
        "repoUrl": entry.repo_url,
        "releaseUrl": entry.release_url,
        "downloadSize": entry.download_size,
        "diskSize": entry.disk_size,
        "price": {
            "free": true,
            "discount": 0,
            "original": Value::Null,
            "final": Value::Null,
        },
        "art": {
            "hasCapsule": has_capsule,
            "capsule": capsule,
            "header": header,
            "main": header,
            "hero": hero,
            "hero2x": hero,
            "background": hero,
            "hasHero": true,
            "logo": logo,
        },
        "screenshots": screenshots,
    })
}

fn build_product(entry: &CatalogEntry, art: &ResolvedArt, lang: &str) -> Value {
    let pt = is_pt(lang);
    let item = build_item(entry, art, lang);
    json!({
        "item": item,
        "name": entry.name,
        "short": if pt { entry.short_pt } else { entry.short_en },
        "about": if pt { entry.about_pt } else { entry.about_en },
        "released": if pt { entry.released_pt } else { entry.released_en },
        "comingSoon": false,
        "developers": entry.developers,
        "publishers": [entry.publisher],
        "genres": if pt { entry.genres_pt } else { entry.genres_en },
        "controller": entry.controller,
        "features": if pt { entry.features_pt } else { entry.features_en },
        "legal": if pt { entry.legal_pt } else { entry.legal_en },
        "languages": if pt { entry.languages_pt } else { entry.languages_en },
        "minimum": if pt { entry.minimum_pt } else { entry.minimum_en },
        "recommended": if pt { entry.recommended_pt } else { entry.recommended_en },
        "free": true,
        "repoUrl": entry.repo_url,
        "releaseUrl": entry.release_url,
        "downloadSize": entry.download_size,
        "diskSize": entry.disk_size,
    })
}

fn search_score(entry: &CatalogEntry, q_lower: &str) -> i32 {
    let name_l = entry.name.to_lowercase();
    let slug_l = entry.slug.to_lowercase();
    let devs_l = entry.developers.join(" ").to_lowercase();
    let platform_aliases = match entry.platform {
        "snes" => "super nintendo snes",
        "n64" => "nintendo 64 n64",
        "xbox360" => "xbox 360 hd xbox360",
        _ => "",
    };
    let slug_alias = match entry.slug {
        "donkey-kong-country" => "dkc",
        "super-mario-world" => "smw",
        "zelda-a-link-to-the-past" => "alttp zelda3",
        "zelda-ocarina-of-time" => "oot soh ship of harkinian",
        "zelda-majoras-mask" => "mm zelda64recomp",
        "mario-kart-64" => "mk64 spaghettikart",
        "star-fox-64" => "sf64 starship",
        "sonic-unleashed" => "unleashedrecomp",
        _ => "",
    };
    let hay = format!(
        "{name_l} {slug_l} {devs_l} {} {platform_aliases} {slug_alias} {} {} {} {}",
        entry.platform.to_lowercase(),
        entry.genres_pt.to_lowercase(),
        entry.genres_en.to_lowercase(),
        entry.short_pt.to_lowercase(),
        entry.short_en.to_lowercase(),
    );

    if q_lower.is_empty() {
        return 0;
    }
    let acronym: String = name_l.split_whitespace().filter_map(|w| w.chars().next()).collect();
    if name_l == q_lower || acronym == q_lower || slug_alias.split_whitespace().any(|a| a == q_lower) {
        return 100;
    }
    if name_l.starts_with(q_lower) || slug_l.starts_with(q_lower) {
        return 80;
    }
    if name_l.contains(q_lower) || slug_l.contains(q_lower) {
        return 60;
    }
    let tokens: Vec<&str> = q_lower.split_whitespace().filter(|t| !t.is_empty()).collect();
    if !tokens.is_empty() && tokens.iter().all(|t| hay.contains(t) || acronym.contains(t)) {
        return 40;
    }
    0
}

/* ------------------------------------------------------------------ */
/* Public Store Catalog API                                            */
/* ------------------------------------------------------------------ */

pub async fn shelves(app: &AppHandle, lang: &str) -> Result<Value, String> {
    let arts = futures_util::future::join_all(CATALOG.iter().map(|e| resolve_art(app, e))).await;
    let mut featured = Vec::new();
    let mut snes = Vec::new();
    let mut n64 = Vec::new();
    let mut hd = Vec::new();
    let mut all = Vec::new();
    for (entry, art) in CATALOG.iter().zip(arts.iter()) {
        let item = build_item(entry, art, lang);
        if entry.featured {
            featured.push(item.clone());
        }
        match entry.shelf {
            "snes" => snes.push(item.clone()),
            "n64" => n64.push(item.clone()),
            "hd" => hd.push(item.clone()),
            _ => {}
        }
        all.push(item);
    }
    Ok(json!({
        "featured": featured,
        "snes": snes,
        "n64": n64,
        "hd": hd,
        "all": all,
    }))
}

pub async fn featured(app: &AppHandle, lang: &str) -> Result<Value, String> {
    let entries: Vec<&'static CatalogEntry> = CATALOG.iter().filter(|e| e.featured).collect();
    let arts = futures_util::future::join_all(entries.iter().map(|e| resolve_art(app, e))).await;
    let items: Vec<Value> = entries
        .iter()
        .zip(arts.iter())
        .map(|(e, art)| build_item(e, art, lang))
        .collect();
    Ok(json!({ "items": items }))
}

pub async fn search(app: &AppHandle, query: &str, lang: &str) -> Result<Value, String> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Ok(json!({ "items": [] }));
    }
    let mut scored: Vec<(i32, &'static CatalogEntry)> = CATALOG
        .iter()
        .filter_map(|e| {
            let s = search_score(e, &q);
            (s > 0).then_some((s, e))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(b.1.name)));

    let arts = futures_util::future::join_all(scored.iter().map(|(_, e)| resolve_art(app, e))).await;
    let items: Vec<Value> = scored
        .iter()
        .zip(arts.iter())
        .map(|((_, e), art)| build_item(e, art, lang))
        .collect();
    Ok(json!({ "items": items }))
}

pub async fn product(app: &AppHandle, slug: &str, appid: &str, lang: &str) -> Result<Value, String> {
    let key = if !slug.trim().is_empty() { slug } else { appid };
    let entry = find_entry(key).ok_or_else(|| "Game not found in 3N Store.".to_string())?;
    let art = resolve_art(app, entry).await;
    Ok(build_product(entry, &art, lang))
}

/* ------------------------------------------------------------------ */
/* Downloads & Local Linking                                           */
/* ------------------------------------------------------------------ */

#[derive(Clone)]
struct ActiveDownload {
    slug: String,
    name: String,
    base_dir: String,
    status: String,
    phase: String,
    done: u64,
    total: u64,
    speed: f64,
    eta: f64,
    error: Option<String>,
    cancel: Arc<AtomicBool>,
}

impl ActiveDownload {
    fn to_json(&self) -> Value {
        json!({
            "appid": store_appid(&self.slug),
            "gameId": lib_id(&self.slug),
            "name": self.name,
            "source": "store3n",
            "store3n": true,
            "install": true,
            "status": self.status,
            "phase": self.phase,
            "done": self.done,
            "total": self.total,
            "speed": self.speed,
            "eta": self.eta,
            "error": self.error,
        })
    }
}

static DOWNLOADS: LazyLock<Mutex<HashMap<String, ActiveDownload>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn download_items() -> Vec<Value> {
    DOWNLOADS.lock().unwrap().values().map(ActiveDownload::to_json).collect()
}

pub fn any_active() -> bool {
    !DOWNLOADS.lock().unwrap().is_empty()
}

fn emit_downloads(app: &AppHandle) {
    send(app, "downloads:state", crate::steamdownloads::public_state(app));
}

fn retry_base_dir(map: &HashMap<String, ActiveDownload>, slug: &str) -> Result<String, String> {
    let cur = map.get(slug).ok_or_else(|| "Download not found.".to_string())?;
    if cur.status != "error" {
        return Err("This game is already downloading.".into());
    }
    if cur.base_dir.trim().is_empty() {
        return Err("Choose where to install it.".into());
    }
    Ok(cur.base_dir.clone())
}

fn is_current_attempt(map: &HashMap<String, ActiveDownload>, slug: &str, cancel: &Arc<AtomicBool>) -> bool {
    map.get(slug).is_some_and(|d| Arc::ptr_eq(&d.cancel, cancel))
}

fn should_cleanup_cancelled(map: &HashMap<String, ActiveDownload>, slug: &str) -> bool {
    !map.contains_key(slug)
}

pub async fn control(app: &AppHandle, slug: &str, action: &str) -> Result<(), String> {
    let clean = slug.trim().trim_start_matches("store3n:");
    match action {
        "cancel" => {
            let removed = DOWNLOADS.lock().unwrap().remove(clean);
            if let Some(d) = removed {
                d.cancel.store(true, Ordering::SeqCst);
                if !d.base_dir.trim().is_empty() {
                    if let Some(entry) = find_entry(clean) {
                        let (install_dir, default_exe_path) = install_target_paths(&d.base_dir, entry);
                        let part_path = if entry.is_zip {
                            install_dir.join(format!("{}.zip.part", entry.slug))
                        } else {
                            default_exe_path.with_extension("exe.part")
                        };
                        let _ = tokio::fs::remove_file(&part_path).await;
                        let _ = tokio::fs::remove_dir(&install_dir).await;
                    }
                }
            }
            emit_downloads(app);
            Ok(())
        }
        "retry" => {
            let base_dir = {
                let map = DOWNLOADS.lock().unwrap();
                retry_base_dir(&map, clean)?
            };
            install(app, clean, &base_dir).await?;
            Ok(())
        }
        _ => Err("Unsupported download action.".into()),
    }
}

fn install_target_paths(base_dir: &str, entry: &CatalogEntry) -> (PathBuf, PathBuf) {
    let install_dir = PathBuf::from(base_dir.trim()).join(entry.folder_name);
    let exe_path = install_dir.join(entry.exe_name);
    (install_dir, exe_path)
}

pub async fn install_info(app: &AppHandle, slug: &str) -> Result<Value, String> {
    let entry = find_entry(slug).ok_or_else(|| "Game not found in 3N Store.".to_string())?;
    let mut libraries = Vec::new();
    for d in storage::drives(app).await.as_array().into_iter().flatten() {
        let root = d["root"].as_str().unwrap_or("");
        if root.len() < 2 {
            continue;
        }
        let path = crate::util::join(&[root, "3N Games"]);
        libraries.push(json!({
            "path": path,
            "drive": root.chars().take(2).collect::<String>().to_uppercase(),
            "free": d["free"],
            "total": d["total"],
        }));
    }
    Ok(json!({
        "libraries": libraries,
        "size": entry.disk_size,
        "download": entry.download_size,
        "steamRunning": false,
        "gameRunning": false,
        "via": "store3n",
    }))
}

pub async fn install(app: &AppHandle, slug: &str, base_dir: &str) -> Result<Value, String> {
    let entry = find_entry(slug).ok_or_else(|| "Game not found in 3N Store.".to_string())?;
    let base = base_dir.trim().to_string();
    if base.is_empty() {
        return Err("Choose where to install it.".into());
    }

    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut map = DOWNLOADS.lock().unwrap();
        if let Some(cur) = map.get(entry.slug) {
            if cur.status != "error" {
                return Err("This game is already downloading.".into());
            }
        }
        map.insert(
            entry.slug.to_string(),
            ActiveDownload {
                slug: entry.slug.to_string(),
                name: entry.name.to_string(),
                base_dir: base.clone(),
                status: "downloading".into(),
                phase: "preparing".into(),
                done: 0,
                total: entry.download_size,
                speed: 0.0,
                eta: 0.0,
                error: None,
                cancel: cancel.clone(),
            },
        );
    }
    emit_downloads(app);

    let app_bg = app.clone();
    let attempt_id = now_ms();
    tauri::async_runtime::spawn(async move {
        let (install_dir, default_exe_path) = install_target_paths(&base, entry);
        let dir_existed = install_dir.exists();
        let part_path = if entry.is_zip {
            install_dir.join(format!("{}-{attempt_id}.zip.part", entry.slug))
        } else {
            install_dir.join(format!("{}-{attempt_id}.exe.part", entry.slug))
        };
        let res = run_download(&app_bg, entry, &install_dir, &default_exe_path, &part_path, &cancel).await;
        if cancel.load(Ordering::SeqCst) {
            let _ = tokio::fs::remove_file(&part_path).await;
            if !dir_existed && should_cleanup_cancelled(&DOWNLOADS.lock().unwrap(), entry.slug) {
                let _ = tokio::fs::remove_dir(&install_dir).await;
            }
            return;
        }
        match res {
            Ok(()) => {
                let current = {
                    let mut map = DOWNLOADS.lock().unwrap();
                    if let Some(d) = map.get_mut(entry.slug).filter(|d| Arc::ptr_eq(&d.cancel, &cancel)) {
                        d.status = "installing".into();
                        d.phase = "installing".into();
                        d.speed = 0.0;
                        d.eta = 0.0;
                        true
                    } else {
                        false
                    }
                };
                if !current {
                    let _ = tokio::fs::remove_file(&part_path).await;
                    return;
                }
                emit_downloads(&app_bg);
                let final_exe = if entry.is_zip {
                    let zip_p = part_path.clone();
                    let dir_p = install_dir.clone();
                    let staging_p = install_dir.with_file_name(format!(".{}-staging-{attempt_id}", entry.folder_name));
                    let expected = entry.exe_name;
                    let cancel_bg = cancel.clone();
                    let extracted = tokio::task::spawn_blocking(move || {
                        let res = extract_zip_into_install(&zip_p, &staging_p, &dir_p, expected, &cancel_bg);
                        let _ = std::fs::remove_dir_all(&staging_p);
                        res
                    })
                    .await
                    .map_err(|e| format!("Extraction failed: {e}"))
                    .and_then(|r| r);
                    let _ = tokio::fs::remove_file(&part_path).await;
                    if cancel.load(Ordering::SeqCst) {
                        if !dir_existed && should_cleanup_cancelled(&DOWNLOADS.lock().unwrap(), entry.slug) {
                            let _ = tokio::fs::remove_dir_all(&install_dir).await;
                        }
                        return;
                    }
                    match extracted {
                        Ok(p) => p,
                        Err(err) => {
                            let updated = {
                                let mut map = DOWNLOADS.lock().unwrap();
                                if let Some(d) = map.get_mut(entry.slug).filter(|d| Arc::ptr_eq(&d.cancel, &cancel)) {
                                    d.status = "error".into();
                                    d.phase = String::new();
                                    d.speed = 0.0;
                                    d.eta = 0.0;
                                    d.error = Some(err.clone());
                                    true
                                } else {
                                    false
                                }
                            };
                            if !updated {
                                return;
                            }
                            emit_downloads(&app_bg);
                            send(
                                &app_bg,
                                "notify",
                                json!({
                                    "error": true,
                                    "title": format!("Can't download {}", entry.name),
                                    "body": err,
                                    "icon": "info",
                                    "kind": "downloads",
                                    "gameId": lib_id(entry.slug),
                                }),
                            );
                            return;
                        }
                    }
                } else {
                    default_exe_path
                };
                if cancel.load(Ordering::SeqCst) {
                    if !dir_existed && should_cleanup_cancelled(&DOWNLOADS.lock().unwrap(), entry.slug) {
                        let _ = tokio::fs::remove_dir_all(&install_dir).await;
                    }
                    return;
                }
                if let Err(err) = register_and_cache_art(&app_bg, entry, &final_exe, &install_dir, false).await {
                    let updated = {
                        let mut map = DOWNLOADS.lock().unwrap();
                        if let Some(d) = map.get_mut(entry.slug).filter(|d| Arc::ptr_eq(&d.cancel, &cancel)) {
                            d.status = "error".into();
                            d.phase = String::new();
                            d.speed = 0.0;
                            d.eta = 0.0;
                            d.error = Some(err.clone());
                            true
                        } else {
                            false
                        }
                    };
                    if updated {
                        emit_downloads(&app_bg);
                        send(
                            &app_bg,
                            "notify",
                            json!({
                                "error": true,
                                "title": format!("Can't download {}", entry.name),
                                "body": err,
                                "icon": "info",
                                "kind": "downloads",
                                "gameId": lib_id(entry.slug),
                            }),
                        );
                    }
                    return;
                }
                let removed = {
                    let mut map = DOWNLOADS.lock().unwrap();
                    if is_current_attempt(&map, entry.slug, &cancel) {
                        map.remove(entry.slug);
                        true
                    } else {
                        false
                    }
                };
                if !removed {
                    return;
                }
                emit_downloads(&app_bg);
                send(
                    &app_bg,
                    "notify",
                    json!({
                        "title": "Download complete",
                        "body": entry.name,
                        "icon": "check",
                        "kind": "downloads",
                        "gameId": lib_id(entry.slug),
                        "completedDownload": store_appid(entry.slug),
                    }),
                );
            }
            Err(err) => {
                let _ = tokio::fs::remove_file(&part_path).await;
                let updated = {
                    let mut map = DOWNLOADS.lock().unwrap();
                    if let Some(d) = map.get_mut(entry.slug).filter(|d| Arc::ptr_eq(&d.cancel, &cancel)) {
                        d.status = "error".into();
                        d.phase = String::new();
                        d.speed = 0.0;
                        d.eta = 0.0;
                        d.error = Some(err.clone());
                        true
                    } else {
                        false
                    }
                };
                if !updated {
                    return;
                }
                emit_downloads(&app_bg);
                send(
                    &app_bg,
                    "notify",
                    json!({
                        "error": true,
                        "title": format!("Can't download {}", entry.name),
                        "body": err,
                        "icon": "info",
                        "kind": "downloads",
                        "gameId": lib_id(entry.slug),
                    }),
                );
            }
        }
    });

    Ok(json!({
        "started": true,
        "appid": store_appid(entry.slug),
        "gameId": lib_id(entry.slug),
    }))
}

async fn run_download(
    app: &AppHandle,
    entry: &CatalogEntry,
    install_dir: &Path,
    exe_path: &Path,
    part_path: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    tokio::fs::create_dir_all(install_dir)
        .await
        .map_err(|e| format!("Could not create install folder: {e}"))?;

    let mut res = tokio::time::timeout(
        Duration::from_secs(25),
        metadata::client().get(entry.download_url).send(),
    )
    .await
    .map_err(|_| "Network connection timed out.".to_string())?
    .map_err(|e| format!("Network error: {e}"))?;

    if !res.status().is_success() {
        return Err(format!("Server returned HTTP {}", res.status().as_u16()));
    }

    let total = res.content_length().unwrap_or(entry.download_size);
    let mut file = tokio::fs::File::create(part_path)
        .await
        .map_err(|e| format!("Could not write file: {e}"))?;

    let started = Instant::now();
    let mut last_emit = Instant::now();
    let mut done: u64 = 0;

    if let Some(d) = DOWNLOADS.lock().unwrap().get_mut(entry.slug).filter(|d| Arc::ptr_eq(&d.cancel, cancel)) {
        d.phase = String::new();
        d.total = total;
    }
    emit_downloads(app);

    loop {
        if cancel.load(Ordering::SeqCst) {
            drop(file);
            let _ = tokio::fs::remove_file(part_path).await;
            return Ok(());
        }
        let next = tokio::time::timeout(Duration::from_secs(45), res.chunk())
            .await
            .map_err(|_| "Download timed out waiting for data.".to_string())?
            .map_err(|e| format!("Download interrupted: {e}"))?;
        let Some(chunk) = next else { break };
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("Could not write file: {e}"))?;
        done += chunk.len() as u64;

        if last_emit.elapsed() >= Duration::from_millis(PROGRESS_EMIT_MS) {
            let elapsed = started.elapsed().as_secs_f64().max(0.05);
            let speed = done as f64 / elapsed;
            let eta = if total > done && speed > 1.0 {
                (total - done) as f64 / speed
            } else {
                0.0
            };
            if let Some(d) = DOWNLOADS.lock().unwrap().get_mut(entry.slug).filter(|d| Arc::ptr_eq(&d.cancel, cancel)) {
                d.done = done;
                d.total = total.max(done);
                d.speed = speed;
                d.eta = eta;
            }
            emit_downloads(app);
            last_emit = Instant::now();
        }
    }

    file.flush()
        .await
        .map_err(|e| format!("Could not flush file: {e}"))?;
    drop(file);

    if done < MIN_EXE_BYTES {
        return Err("Downloaded file is unexpectedly small or incomplete.".into());
    }

    if !entry.is_zip {
        if exe_path.exists() {
            let _ = tokio::fs::remove_file(exe_path).await;
        }
        tokio::fs::rename(part_path, exe_path)
            .await
            .map_err(|e| format!("Could not finalize executable: {e}"))?;
    }

    if let Some(d) = DOWNLOADS.lock().unwrap().get_mut(entry.slug).filter(|d| Arc::ptr_eq(&d.cancel, cancel)) {
        d.done = done;
        d.total = done;
        d.speed = 0.0;
        d.eta = 0.0;
    }
    emit_downloads(app);
    Ok(())
}

fn dir_size(dir: &Path) -> u64 {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    let mut total = 0u64;
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    for entry in rd.flatten() {
        let path = entry.path();
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                continue;
            }
            if meta.is_file() {
                total = total.saturating_add(meta.len());
            } else if meta.is_dir() {
                total = total.saturating_add(dir_size(&path));
            }
        }
    }
    total
}

fn collect_exes(dir: &Path, depth: usize, out: &mut Vec<(PathBuf, u64)>) {
    if depth > 2 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_file() {
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            {
                out.push((path, meta.len()));
            }
        } else if meta.is_dir() {
            collect_exes(&path, depth + 1, out);
        }
    }
}

const MAX_ZIP_ENTRIES: usize = 20_000;
const MAX_ZIP_BYTES: u64 = 8 * 1024 * 1024 * 1024;

fn copy_dir_overlay(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("Could not create directory: {e}"))?;
    for entry in std::fs::read_dir(src).map_err(|e| format!("Could not read staging directory: {e}"))? {
        let entry = entry.map_err(|e| format!("Could not read directory entry: {e}"))?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let ty = entry.file_type().map_err(|e| format!("Could not inspect entry: {e}"))?;
        if ty.is_dir() {
            copy_dir_overlay(&from, &to)?;
        } else if ty.is_file() {
            if to.exists() {
                let _ = std::fs::remove_file(&to);
            }
            if std::fs::rename(&from, &to).is_err() {
                std::fs::copy(&from, &to).map_err(|e| format!("Could not move extracted file: {e}"))?;
            }
        }
    }
    Ok(())
}

fn extract_zip_into_install(
    zip_path: &Path,
    staging_dir: &Path,
    install_dir: &Path,
    expected_exe: &str,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    let _ = std::fs::remove_dir_all(staging_dir);
    extract_zip_and_locate_exe_with_cancel(zip_path, staging_dir, expected_exe, cancel)?;
    if cancel.load(Ordering::SeqCst) {
        return Err("Cancelled.".into());
    }
    copy_dir_overlay(staging_dir, install_dir)?;
    let mut exes = Vec::new();
    collect_exes(install_dir, 0, &mut exes);
    if let Some((exact, _)) = exes.iter().find(|(p, _)| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(expected_exe))
    }) {
        return Ok(exact.clone());
    }
    exes.into_iter()
        .filter(|(p, _)| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
            !name.starts_with("unins") && !name.starts_with("vcredist") && !name.starts_with("dxsetup") && !name.starts_with("crash")
        })
        .max_by_key(|(_, sz)| *sz)
        .map(|(p, _)| p)
        .ok_or_else(|| "No executable found inside downloaded archive.".to_string())
}

#[cfg(test)]
fn extract_zip_and_locate_exe(zip_path: &Path, install_dir: &Path, expected_exe: &str) -> Result<PathBuf, String> {
    extract_zip_and_locate_exe_with_cancel(zip_path, install_dir, expected_exe, &AtomicBool::new(false))
}

fn extract_zip_and_locate_exe_with_cancel(
    zip_path: &Path,
    install_dir: &Path,
    expected_exe: &str,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    use std::io::Read;
    use std::path::Component;
    let file = std::fs::File::open(zip_path).map_err(|e| format!("Could not open downloaded archive: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("Invalid ZIP archive: {e}"))?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err("Archive contains too many files.".into());
    }

    // Check if all safe file entries live under a single top-level wrapper folder.
    let mut common_root: Option<String> = None;
    let mut single_wrapper = true;
    let mut saw_file = false;
    for i in 0..archive.len() {
        let Ok(entry) = archive.by_index(i) else { continue };
        if entry.is_dir() {
            continue;
        }
        let Some(enclosed) = entry.enclosed_name() else { continue };
        let comps: Vec<Component<'_>> = enclosed.components().collect();
        if comps.len() < 2 {
            single_wrapper = false;
            break;
        }
        let first = comps[0].as_os_str().to_string_lossy().to_string();
        match &common_root {
            None => common_root = Some(first),
            Some(existing) if existing != &first => {
                single_wrapper = false;
                break;
            }
            Some(_) => {}
        }
        saw_file = true;
    }
    let strip_root = single_wrapper && saw_file;

    std::fs::create_dir_all(install_dir).map_err(|e| format!("Could not create install folder: {e}"))?;
    let mut total_written = 0u64;
    for i in 0..archive.len() {
        if cancel.load(Ordering::SeqCst) {
            return Err("Cancelled.".into());
        }
        let mut entry = archive.by_index(i).map_err(|e| format!("Could not read archive entry: {e}"))?;
        let Some(enclosed) = entry.enclosed_name() else {
            // Skip any path-traversal or absolute entries.
            continue;
        };
        let rel = if strip_root {
            let mut comps = enclosed.components();
            comps.next();
            let stripped = comps.as_path();
            if stripped.as_os_str().is_empty() {
                continue;
            }
            stripped.to_path_buf()
        } else {
            enclosed
        };
        let out_path = install_dir.join(&rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|e| format!("Could not create directory: {e}"))?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("Could not create parent directory: {e}"))?;
            }
            let remaining = MAX_ZIP_BYTES.saturating_sub(total_written);
            if remaining == 0 {
                return Err("Extracted archive exceeds size limit.".into());
            }
            let mut out_file = std::fs::File::create(&out_path).map_err(|e| format!("Could not extract file: {e}"))?;
            let copied = std::io::copy(&mut (&mut entry).take(remaining.saturating_add(1)), &mut out_file)
                .map_err(|e| format!("Could not write extracted file: {e}"))?;
            total_written = total_written.saturating_add(copied);
            if total_written > MAX_ZIP_BYTES {
                return Err("Extracted archive exceeds size limit.".into());
            }
        }
    }

    let mut exes = Vec::new();
    collect_exes(install_dir, 0, &mut exes);
    if let Some((exact, _)) = exes.iter().find(|(p, _)| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(expected_exe))
    }) {
        return Ok(exact.clone());
    }
    let fallback = exes
        .into_iter()
        .filter(|(p, _)| {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            !name.starts_with("unins")
                && !name.starts_with("vcredist")
                && !name.starts_with("dxsetup")
                && !name.starts_with("crash")
        })
        .max_by_key(|(_, sz)| *sz)
        .map(|(p, _)| p);
    fallback.ok_or_else(|| "No executable found inside downloaded archive.".to_string())
}

pub async fn link_local(app: &AppHandle, slug: &str, exe_path: &str) -> Result<Value, String> {
    let entry = find_entry(slug).ok_or_else(|| "Game not found in 3N Store.".to_string())?;
    let trimmed = exe_path.trim();
    if trimmed.is_empty() {
        return Err("Choose a game executable.".into());
    }
    let resolved = crate::util::resolve(trimmed);
    let path = PathBuf::from(&resolved);
    if !path.is_file() {
        return Err("Selected file does not exist.".into());
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "exe" | "bat" | "cmd" | "lnk") {
        return Err("Select a valid executable (.exe, .bat, .cmd, .lnk).".into());
    }
    let install_dir = path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));

    let game = register_and_cache_art(app, entry, &path, &install_dir, true).await?;
    send(
        app,
        "notify",
        json!({
            "title": "Game added",
            "body": entry.name,
            "icon": "library",
            "kind": "library",
            "gameId": lib_id(entry.slug),
        }),
    );
    Ok(game)
}

fn reuse_preview_hero(preview_dir: &Path, dest_dir: &Path, art_map: &mut serde_json::Map<String, Value>) {
    let Ok(entries) = std::fs::read_dir(preview_dir) else { return };
    let Some(src) = entries
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_file() && p.file_stem().and_then(|s| s.to_str()) == Some("hero"))
    else {
        return;
    };
    let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("jpg");
    for key in ["hero", "banner"] {
        if art_map.contains_key(key) {
            continue;
        }
        let name = format!("{key}.{ext}");
        if std::fs::copy(&src, dest_dir.join(&name)).is_ok() {
            art_map.insert(key.into(), json!(name));
        }
    }
}

async fn register_and_cache_art(
    app: &AppHandle,
    entry: &'static CatalogEntry,
    exe_path: &Path,
    install_dir: &Path,
    linked_local: bool,
) -> Result<Value, String> {
    let id = lib_id(entry.slug);
    let exe_str = exe_path.to_string_lossy().to_string();
    let dir_str = install_dir.to_string_lossy().to_string();
    let size_on_disk = if entry.is_zip && !linked_local {
        let dir_for_size = install_dir.to_path_buf();
        let s = tauri::async_runtime::spawn_blocking(move || dir_size(&dir_for_size))
            .await
            .unwrap_or(0);
        if s > 0 { s } else { entry.disk_size }
    } else {
        std::fs::metadata(exe_path).map(|m| m.len()).unwrap_or(entry.disk_size)
    };

    let art_dir = library::art_path(app, &id);
    let _ = tokio::fs::create_dir_all(&art_dir).await;

    let mut existing_custom = serde_json::Map::new();
    let mut existing_art = serde_json::Map::new();
    if let Some(prev) = library::find(app, &id) {
        if let Some(c) = prev.get("customArt").and_then(Value::as_object) {
            existing_custom = c.clone();
        }
        if let Some(a) = prev.get("art").and_then(Value::as_object) {
            existing_art = a.clone();
        }
    }

    let mut art_map = serde_json::Map::new();
    for k in ["hero", "logo", "capsule", "banner", "grid", "icon"] {
        let is_custom = existing_custom.get(k).and_then(Value::as_bool) == Some(true);
        if let Some(v) = existing_art.get(k) {
            let exists_on_disk = v
                .as_str()
                .map(|f| !f.is_empty() && art_dir.join(f).is_file())
                .unwrap_or(false);
            if is_custom || exists_on_disk {
                art_map.insert(k.into(), v.clone());
            }
        }
    }

    // Reuse locally cached preview hero for both hero and banner in <1 ms (zero network wait).
    let preview_dir = launcher(app).dirs.art.join(preview_art_id(entry.slug));
    reuse_preview_hero(&preview_dir, &art_dir, &mut art_map);

    if !art_map.contains_key("icon") {
        let exe_for_icon = exe_path.to_path_buf();
        let out = art_dir.join("icon.png");
        let made = tauri::async_runtime::spawn_blocking(move || {
            winapi::exe_icon_png(&exe_for_icon).and_then(|png| std::fs::write(&out, png).ok())
        })
        .await
        .ok()
        .flatten();
        if made.is_some() {
            art_map.insert("icon".into(), json!("icon.png"));
        }
    }

    let shots: Vec<Value> = entry
        .screenshots
        .iter()
        .map(|(full, thumb)| json!({ "full": full, "thumb": thumb }))
        .collect();

    let meta = json!({
        "title": entry.name,
        "description": entry.short_pt,
        "developer": entry.developers.join(", "),
        "publisher": entry.publisher,
        "released": entry.released_ms,
    });

    let launch = json!({
        "type": "exe",
        "target": exe_str,
        "args": "",
        "cwd": dir_str,
    });

    let saved_game = {
        let l = launcher(app);
        let mut lib = l.library.lock().unwrap();
        if let Some(ex) = lib.data["excluded"].as_array_mut() {
            ex.retain(|x| x.as_str() != Some(&id));
        }
        let games = lib.data["games"].as_array_mut().ok_or("Library unavailable")?;
        if let Some(existing) = games.iter_mut().find(|g| g["id"].as_str() == Some(&id)) {
            let obj = existing.as_object_mut().ok_or("Invalid game entry")?;
            obj.insert("source".into(), json!("store3n"));
            obj.insert("store3nSlug".into(), json!(entry.slug));
            obj.insert("platform".into(), json!(entry.platform));
            obj.insert("installed".into(), json!(true));
            obj.insert("hidden".into(), json!(false));
            obj.insert("exe".into(), json!(exe_str));
            obj.insert("path".into(), json!(exe_str));
            obj.insert("installDir".into(), json!(dir_str));
            obj.insert("linkedLocal".into(), json!(linked_local));
            obj.insert("sizeOnDisk".into(), json!(size_on_disk));
            obj.insert("launch".into(), launch.clone());
            obj.insert("direct".into(), launch);
            obj.insert("directSafe".into(), json!(true));
            obj.insert("noSteamMatch".into(), json!(true));
            obj.insert("art".into(), Value::Object(art_map));
            obj.insert("artVersion".into(), json!(now_ms()));
            obj.insert("meta".into(), meta);
            obj.insert("screenshots".into(), Value::Array(shots));
            obj.insert("metaStatus".into(), json!("ok"));
            existing.clone()
        } else {
            let ng = json!({
                "id": id,
                "name": entry.name,
                "source": "store3n",
                "store3nSlug": entry.slug,
                "platform": entry.platform,
                "installed": true,
                "exe": exe_str,
                "path": exe_str,
                "installDir": dir_str,
                "linkedLocal": linked_local,
                "sizeOnDisk": size_on_disk,
                "launch": launch.clone(),
                "direct": launch,
                "directSafe": true,
                "noSteamMatch": true,
                "addedAt": now_ms(),
                "lastPlayed": 0,
                "playtime": 0,
                "launchCount": 0,
                "favorite": false,
                "hidden": false,
                "category": "game",
                "art": Value::Object(art_map),
                "artVersion": now_ms(),
                "meta": meta,
                "screenshots": Value::Array(shots),
                "metaStatus": "ok",
            });
            games.push(ng.clone());
            ng
        }
    };

    library::bump_version(app);
    let _ = launcher(app).library.lock().unwrap().save();
    library::publish(app, true);

    // Download remaining SteamGridDB artwork in the background without delaying the Play button.
    let app_bg = app.clone();
    tauri::async_runtime::spawn(async move {
        cache_missing_art_bg(app_bg, entry).await;
    });

    Ok(saved_game)
}

async fn cache_missing_art_bg(app: AppHandle, entry: &'static CatalogEntry) {
    let id = lib_id(entry.slug);
    let Some(prev) = library::find(&app, &id) else { return };
    let art_dir = library::art_path(&app, &id);

    let custom = prev
        .get("customArt")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let existing_art = prev
        .get("art")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let has_slot = |k: &str| {
        if custom.get(k).and_then(Value::as_bool) == Some(true) {
            return true;
        }
        existing_art
            .get(k)
            .and_then(Value::as_str)
            .map(|f| !f.is_empty() && art_dir.join(f).is_file())
            .unwrap_or(false)
    };

    let need_hero = !has_slot("hero");
    let need_logo = !has_slot("logo");
    let need_capsule = !has_slot("capsule");
    let need_banner = !has_slot("banner");
    let need_grid = !has_slot("grid");
    if !(need_hero || need_logo || need_capsule || need_banner || need_grid) {
        return;
    }

    let resolved_art = resolve_art(&app, entry).await;
    let _ = tokio::fs::create_dir_all(&art_dir).await;

    let hero_urls = if !resolved_art.heroes.is_empty() {
        resolved_art.heroes.clone()
    } else {
        vec![entry.fallback_hero.to_string()]
    };
    let logo_urls = resolved_art.logos.clone();
    let capsule_urls = if !resolved_art.capsules.is_empty() {
        resolved_art.capsules.clone()
    } else {
        vec![entry.fallback_hero.to_string()]
    };
    let grid_urls = if !resolved_art.grids.is_empty() {
        resolved_art.grids.clone()
    } else {
        vec![entry.fallback_hero.to_string()]
    };

    let grab = |k: &'static str, urls: Vec<String>, needed: bool| {
        let dest = art_dir.join(k);
        async move {
            if !needed || urls.is_empty() {
                return (k, None);
            }
            (k, metadata::download(&urls, &dest).await)
        }
    };

    let (r_hero, r_logo, r_cap, r_grid) = tokio::join!(
        grab("hero", hero_urls.clone(), need_hero),
        grab("logo", logo_urls, need_logo),
        grab("capsule", capsule_urls, need_capsule),
        grab("grid", grid_urls, need_grid),
    );

    let mut additions = serde_json::Map::new();
    for (k, file) in [r_hero, r_logo, r_cap, r_grid] {
        if let Some(f) = file {
            additions.insert(k.into(), json!(f));
        }
    }

    // Copy hero locally to banner to avoid downloading the same image twice.
    if need_banner {
        let hero_file = additions
            .get("hero")
            .and_then(Value::as_str)
            .or_else(|| existing_art.get("hero").and_then(Value::as_str))
            .map(str::to_string);
        let mut copied = false;
        if let Some(hf) = hero_file {
            let src = art_dir.join(&hf);
            if src.is_file() {
                let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("jpg");
                let bname = format!("banner.{ext}");
                if tokio::fs::copy(&src, art_dir.join(&bname)).await.is_ok() {
                    additions.insert("banner".into(), json!(bname));
                    copied = true;
                }
            }
        }
        if !copied {
            if let Some(f) = metadata::download(&hero_urls, &art_dir.join("banner")).await {
                additions.insert("banner".into(), json!(f));
            }
        }
    }

    if additions.is_empty() {
        return;
    }

    let updated = {
        let l = launcher(&app);
        let mut lib = l.library.lock().unwrap();
        let Some(games) = lib.data["games"].as_array_mut() else { return };
        let Some(existing) = games.iter_mut().find(|g| g["id"].as_str() == Some(&id)) else { return };
        let Some(obj) = existing.as_object_mut() else { return };
        let custom_now = obj.get("customArt").and_then(Value::as_object).cloned().unwrap_or_default();
        let mut art_now = obj.get("art").and_then(Value::as_object).cloned().unwrap_or_default();
        let mut changed = false;
        for (k, v) in additions {
            if custom_now.get(&k).and_then(Value::as_bool) != Some(true) {
                art_now.insert(k, v);
                changed = true;
            }
        }
        if changed {
            obj.insert("art".into(), Value::Object(art_now));
            obj.insert("artVersion".into(), json!(now_ms()));
        }
        changed
    };

    if updated {
        library::bump_version(&app);
        let _ = launcher(&app).library.lock().unwrap().save();
        library::publish(&app, true);
    }
}

fn auto_fullscreen_spec(game: &Value) -> Option<(&'static str, Option<&'static str>)> {
    if game["source"].as_str() != Some("store3n") {
        return None;
    }
    let slug = game["store3nSlug"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| game["id"].as_str().and_then(|id| id.strip_prefix("store3n-")))?;
    let entry = find_entry(slug)?;
    let class = entry.auto_fullscreen_class?;
    Some((class, entry.auto_fullscreen_title_hint))
}

/// For Loja 3N games that launch windowed and support native F11 borderless fullscreen
/// (such as Donkey Kong Country), wait until the main game window is ready and post VK_F11
/// once (guarded by `winapi::has_caption` so it never toggles fullscreen off).
pub fn maybe_auto_fullscreen(game: &Value) {
    let Some((class, title_hint)) = auto_fullscreen_spec(game) else { return };
    tauri::async_runtime::spawn(async move {
        const VK_F11: u32 = 0x7A;
        let started = Instant::now();
        let mut seen_window = false;
        loop {
            if started.elapsed() >= Duration::from_secs(60) {
                break;
            }
            let h = winapi::find_window_by_class(class);
            if h == 0 {
                if seen_window || started.elapsed() >= Duration::from_secs(15) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            seen_window = true;
            if !winapi::is_visible(h) {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            if let Some(hint) = title_hint {
                if !winapi::window_text(h).contains(hint) {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    continue;
                }
            }
            if !winapi::has_caption(h) {
                break;
            }
            // Brief grace period so the game's message loop is pumping after UpdateControlsTitle().
            tokio::time::sleep(Duration::from_millis(100)).await;
            for _ in 0..4 {
                if !winapi::is_window(h) || !winapi::has_caption(h) {
                    break;
                }
                let _ = winapi::post_key_down(h, VK_F11);
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            if winapi::is_window(h) && !winapi::has_caption(h) {
                winapi::allow_set_foreground(h);
            }
            break;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_contains_donkey_kong_country_with_public_urls_and_real_screenshots() {
        let entry = find_entry("donkey-kong-country").expect("DKC entry missing");
        assert_eq!(entry.name, "Donkey Kong Country");
        assert_eq!(entry.platform, "snes");
        assert!(entry.featured);
        assert_eq!(
            entry.download_url,
            "https://github.com/rya3n/donkey-kong-country-pc/releases/download/v0.1.0-beta.2/Donkey.Kong.Country.exe"
        );
        assert!(entry.repo_url.starts_with("https://github.com/rya3n/donkey-kong-country-pc"));
        assert!(entry.fallback_wide.starts_with("https://raw.githubusercontent.com/rya3n/"));
        assert!(entry.fallback_hero.starts_with("https://raw.githubusercontent.com/rya3n/"));
        assert_eq!(entry.screenshots.len(), 6);
        assert!(entry
            .screenshots
            .iter()
            .all(|(full, thumb)| full.starts_with("https://mario.wiki.gallery/images/") && full == thumb));
        assert_eq!(lib_id(entry.slug), "store3n-donkey-kong-country");
        assert_eq!(store_appid(entry.slug), "store3n:donkey-kong-country");
    }

    #[test]
    fn search_matches_name_acronym_platform_and_developer() {
        let dkc = find_entry("donkey-kong-country").unwrap();
        assert!(search_score(dkc, "donkey") >= 60);
        assert!(search_score(dkc, "dkc") >= 40);
        assert!(search_score(dkc, "snes") > 0);
        assert!(search_score(dkc, "super nintendo") > 0);
        assert!(search_score(dkc, "rare") > 0);
        assert_eq!(search_score(dkc, "elden ring"), 0);
    }

    #[test]
    fn build_item_and_product_prefer_local_hero_and_expose_full_store_cards() {
        let dkc = find_entry("donkey-kong-country").unwrap();
        let fallback = ResolvedArt::default();
        let item_pt = build_item(dkc, &fallback, "brazilian");
        assert_eq!(item_pt["source"], "store3n");
        assert_eq!(item_pt["appid"], "store3n:donkey-kong-country");
        assert_eq!(item_pt["art"]["hasCapsule"], false);
        assert_eq!(item_pt["art"]["header"], dkc.fallback_wide);
        assert_eq!(item_pt["art"]["hero"], dkc.fallback_hero);
        assert_eq!(item_pt["screenshots"].as_array().unwrap().len(), 6);
        assert!(item_pt["short"].as_str().unwrap().contains("King K. Rool"));

        let prod_pt = build_product(dkc, &fallback, "brazilian");
        for field in [
            "about",
            "developers",
            "publishers",
            "released",
            "genres",
            "controller",
            "features",
            "minimum",
            "recommended",
            "languages",
            "legal",
        ] {
            assert!(prod_pt.get(field).is_some(), "missing field {field}");
        }
        assert!(prod_pt["about"].as_str().unwrap().contains("# A aventura clássica"));
        assert!(prod_pt["minimum"].as_str().unwrap().contains("# Mínimos"));
        assert!(prod_pt["recommended"].as_str().unwrap().contains("# Recomendados"));
        assert!(prod_pt["languages"].as_str().unwrap().contains("Português (Brasil)"));
        assert!(prod_pt["features"].as_str().unwrap().contains("Um jogador"));
        assert!(prod_pt["legal"].as_str().unwrap().contains("DKC1Recomp"));

        let sgdb = ResolvedArt {
            capsule: Some("https://cdn2.steamgriddb.com/grid/dkc.png".into()),
            hero: Some("https://cdn2.steamgriddb.com/hero/dkc.jpg".into()),
            local_hero: Some("app://art/_store3n-donkey-kong-country/hero.jpg".into()),
            logo: Some("https://cdn2.steamgriddb.com/logo/dkc.png".into()),
            header: Some("https://cdn2.steamgriddb.com/hero/dkc.jpg".into()),
            grid: Some("https://cdn2.steamgriddb.com/grid/dkc-sq.png".into()),
            ..Default::default()
        };
        let prod_en = build_product(dkc, &sgdb, "english");
        assert_eq!(prod_en["free"], true);
        assert_eq!(prod_en["item"]["art"]["hasCapsule"], true);
        assert_eq!(prod_en["item"]["art"]["capsule"], "https://cdn2.steamgriddb.com/grid/dkc.png");
        assert_eq!(prod_en["item"]["art"]["logo"], "https://cdn2.steamgriddb.com/logo/dkc.png");
        assert_eq!(
            prod_en["item"]["art"]["hero"],
            "app://art/_store3n-donkey-kong-country/hero.jpg"
        );
        assert_eq!(
            prod_en["item"]["art"]["main"],
            "app://art/_store3n-donkey-kong-country/hero.jpg"
        );
        assert!(prod_en["about"].as_str().unwrap().contains("# The Classic Adventure"));
        assert!(prod_en["minimum"].as_str().unwrap().contains("# Minimum"));
        assert!(prod_en["recommended"].as_str().unwrap().contains("# Recommended"));
        assert!(prod_en["languages"].as_str().unwrap().contains("Portuguese (Brazil)"));
    }

    #[test]
    fn install_target_paths_joins_folder_and_exe() {
        let dkc = find_entry("donkey-kong-country").unwrap();
        let (dir, exe) = install_target_paths(r"D:\3N Games", dkc);
        assert_eq!(dir, PathBuf::from(r"D:\3N Games").join("Donkey Kong Country"));
        assert_eq!(exe, dir.join("Donkey Kong Country.exe"));
    }

    #[test]
    fn active_download_json_shape_matches_downloads_view() {
        let d = ActiveDownload {
            slug: "donkey-kong-country".into(),
            name: "Donkey Kong Country".into(),
            base_dir: r"D:\3N Games".into(),
            status: "downloading".into(),
            phase: String::new(),
            done: 1024,
            total: 4096,
            speed: 512.0,
            eta: 6.0,
            error: None,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let j = d.to_json();
        assert_eq!(j["appid"], "store3n:donkey-kong-country");
        assert_eq!(j["gameId"], "store3n-donkey-kong-country");
        assert_eq!(j["source"], "store3n");
        assert_eq!(j["store3n"], true);
        assert_eq!(j["install"], true);
        assert_eq!(j["status"], "downloading");
    }

    #[test]
    fn retry_base_dir_allows_only_failed_downloads_with_folder() {
        let make = |status: &str, base_dir: &str| ActiveDownload {
            slug: "donkey-kong-country".into(),
            name: "Donkey Kong Country".into(),
            base_dir: base_dir.into(),
            status: status.into(),
            phase: String::new(),
            done: 0,
            total: 4096,
            speed: 0.0,
            eta: 0.0,
            error: None,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let mut map = HashMap::new();
        assert!(retry_base_dir(&map, "donkey-kong-country").is_err());

        map.insert("donkey-kong-country".into(), make("downloading", r"D:\3N Games"));
        assert!(retry_base_dir(&map, "donkey-kong-country").is_err());

        map.insert("donkey-kong-country".into(), make("error", "   "));
        assert!(retry_base_dir(&map, "donkey-kong-country").is_err());

        map.insert("donkey-kong-country".into(), make("error", r"D:\3N Games"));
        assert_eq!(retry_base_dir(&map, "donkey-kong-country").unwrap(), r"D:\3N Games");
    }

    #[test]
    fn reuse_preview_hero_copies_local_file_for_hero_and_banner_only_when_missing() {
        let base = std::env::temp_dir().join(format!("3n-store3n-test-{}", now_ms()));
        let preview = base.join("preview");
        let dest = base.join("dest");
        std::fs::create_dir_all(&preview).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(preview.join("hero.jpg"), b"fake-jpeg").unwrap();

        let mut art_map = serde_json::Map::new();
        reuse_preview_hero(&preview, &dest, &mut art_map);
        assert_eq!(art_map.get("hero").and_then(Value::as_str), Some("hero.jpg"));
        assert_eq!(art_map.get("banner").and_then(Value::as_str), Some("banner.jpg"));
        assert!(dest.join("hero.jpg").is_file());
        assert!(dest.join("banner.jpg").is_file());

        let mut existing = serde_json::Map::new();
        existing.insert("hero".into(), json!("custom-hero.png"));
        let dest2 = base.join("dest2");
        std::fs::create_dir_all(&dest2).unwrap();
        reuse_preview_hero(&preview, &dest2, &mut existing);
        assert_eq!(existing.get("hero").and_then(Value::as_str), Some("custom-hero.png"));
        assert_eq!(existing.get("banner").and_then(Value::as_str), Some("banner.jpg"));
        assert!(!dest2.join("hero.jpg").exists());
        assert!(dest2.join("banner.jpg").is_file());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn auto_fullscreen_spec_matches_dkc_only() {
        let dkc_by_slug = json!({
            "id": "custom-id",
            "source": "store3n",
            "store3nSlug": "donkey-kong-country",
        });
        assert_eq!(
            auto_fullscreen_spec(&dkc_by_slug),
            Some(("DkcRev1ExperimentalWindow", Some("F11")))
        );

        let dkc_by_id = json!({
            "id": "store3n-donkey-kong-country",
            "source": "store3n",
        });
        assert_eq!(
            auto_fullscreen_spec(&dkc_by_id),
            Some(("DkcRev1ExperimentalWindow", Some("F11")))
        );

        assert_eq!(auto_fullscreen_spec(&json!({ "id": "steam-123", "source": "steam" })), None);
        assert_eq!(auto_fullscreen_spec(&json!({ "id": "epic-abc", "source": "epic" })), None);
        assert_eq!(
            auto_fullscreen_spec(&json!({ "id": "store3n-other", "source": "store3n", "store3nSlug": "other" })),
            None
        );
    }

    #[test]
    fn catalog_entries_have_valid_public_urls_and_shelves() {
        let expected_slugs = [
            "donkey-kong-country",
            "super-mario-world",
            "zelda-a-link-to-the-past",
            "zelda-ocarina-of-time",
            "zelda-majoras-mask",
            "mario-kart-64",
            "star-fox-64",
            "sonic-unleashed",
        ];
        assert_eq!(CATALOG.len(), expected_slugs.len());
        let allowed_hosts = [
            "https://mario.wiki.gallery/",
            "https://cdn.wikimg.net/",
            "https://raw.githubusercontent.com/",
        ];
        for slug in expected_slugs {
            let e = find_entry(slug).unwrap_or_else(|| panic!("missing catalog entry {slug}"));
            assert!(["snes", "n64", "hd"].contains(&e.shelf), "invalid shelf {}", e.shelf);
            assert!(e.download_url.starts_with("https://"), "bad download_url for {slug}");
            assert!(e.repo_url.starts_with("https://github.com/"), "bad repo_url for {slug}");
            assert!(e.release_url.starts_with("https://github.com/"), "bad release_url for {slug}");
            assert!(e.fallback_wide.starts_with("https://"), "bad fallback_wide for {slug}");
            assert!(e.fallback_hero.starts_with("https://"), "bad fallback_hero for {slug}");
            assert!(e.fallback_capsule.starts_with("https://"), "bad fallback_capsule for {slug}");
            assert!(!e.screenshots.is_empty(), "no screenshots for {slug}");
            for (full, thumb) in e.screenshots {
                assert!(allowed_hosts.iter().any(|h| full.starts_with(h)), "disallowed screenshot host: {full}");
                assert_eq!(full, thumb);
            }
        }
    }

    #[test]
    fn search_matches_new_platforms_and_titles() {
        let hits = |q: &str| -> Vec<&'static str> {
            let ql = q.to_lowercase();
            CATALOG
                .iter()
                .filter(|e| search_score(e, &ql) > 0)
                .map(|e| e.slug)
                .collect()
        };
        assert!(hits("zelda").contains(&"zelda-ocarina-of-time"));
        assert!(hits("zelda").contains(&"zelda-majoras-mask"));
        assert!(hits("zelda").contains(&"zelda-a-link-to-the-past"));
        assert!(hits("n64").contains(&"mario-kart-64"));
        assert!(hits("nintendo 64").contains(&"star-fox-64"));
        assert!(hits("sonic").contains(&"sonic-unleashed"));
        assert!(hits("xbox 360").contains(&"sonic-unleashed"));
        assert!(hits("mario kart").contains(&"mario-kart-64"));
        assert!(hits("star fox").contains(&"star-fox-64"));
    }

    #[test]
    fn extract_zip_and_locate_exe_strips_single_wrapper_and_blocks_traversal() {
        use std::io::Write;
        let base = std::env::temp_dir().join(format!("3n-zip-test-{}", now_ms()));
        let install_dir = base.join("install");
        let zip_path = base.join("test.zip");
        std::fs::create_dir_all(&base).unwrap();

        {
            let f = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("SoH-Wrapper/soh.exe", opts).unwrap();
            zw.write_all(b"MZ-fake-exe").unwrap();
            zw.start_file("SoH-Wrapper/readme.txt", opts).unwrap();
            zw.write_all(b"hello").unwrap();
            zw.start_file("../evil.txt", opts).unwrap();
            zw.write_all(b"nope").unwrap();
            zw.finish().unwrap();
        }

        let found = extract_zip_and_locate_exe(&zip_path, &install_dir, "soh.exe").unwrap();
        assert_eq!(found, install_dir.join("soh.exe"));
        assert!(install_dir.join("soh.exe").is_file());
        assert!(install_dir.join("readme.txt").is_file());
        assert!(!base.join("evil.txt").exists());
        assert!(!install_dir.join("SoH-Wrapper").exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn merge_disk_art_preserves_other_entries_on_parallel_writes() {
        let base = std::env::temp_dir().join(format!("3n-art-merge-test-{}", now_ms()));
        let path = base.join("art-v2.json");
        let a1 = ResolvedArt {
            hero: Some("https://example.com/a.jpg".into()),
            ..Default::default()
        };
        let a2 = ResolvedArt {
            hero: Some("https://example.com/b.jpg".into()),
            ..Default::default()
        };
        merge_disk_art_sync(&path, "game-a", a1);
        merge_disk_art_sync(&path, "game-b", a2);

        let loaded = read_disk_art(&path);
        assert_eq!(loaded.get("game-a").and_then(|a| a.hero.as_deref()), Some("https://example.com/a.jpg"));
        assert_eq!(loaded.get("game-b").and_then(|a| a.hero.as_deref()), Some("https://example.com/b.jpg"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn extract_zip_aborts_immediately_when_cancelled() {
        let base = std::env::temp_dir().join(format!("3n-zip-cancel-test-{}", now_ms()));
        std::fs::create_dir_all(&base).unwrap();
        let zip_path = base.join("test.zip");
        let install_dir = base.join("out");
        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("game.exe", opts).unwrap();
            std::io::Write::write_all(&mut zw, b"MZ").unwrap();
            zw.finish().unwrap();
        }
        let cancel = AtomicBool::new(true);
        let res = extract_zip_and_locate_exe_with_cancel(&zip_path, &install_dir, "game.exe", &cancel);
        assert!(res.is_err());
        assert!(!install_dir.join("game.exe").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
