//! What a provider's live stream is and what to call it, ported from the Compose app (ChannelNameNormalizer,
//! LiveClassifier, LiveFinder): the provider lists every quality and package of a channel as a stream of its own, next
//! to numbered event slots, 24/7 loops and divider rows. A `Class` says which it is and which channel it belongs to.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind { Channel, Slot, Loop, Header }

#[derive(Clone, Debug)]
pub struct Class {
    pub kind: Kind,
    pub region: String,
    pub genre: &'static str,
    pub service: Option<&'static str>,
    /// The channel as it reads on a tile ("BBC One").
    pub name: String,
    /// The channel this stream is a copy of: "GB:bbc1". Copies share it.
    pub key: String,
    /// 500 8K, 400 4K, 300 Full HD, 200 HD, 100 SD, 0 when the name doesn't say.
    pub quality: i32,
}

macro_rules! re {
    ($pattern:expr) => {{
        static RE: std::sync::OnceLock<regex_lite::Regex> = std::sync::OnceLock::new();
        RE.get_or_init(|| regex_lite::Regex::new($pattern).expect("a valid pattern"))
    }};
}
pub(super) use re;

/// Superscript and modifier letters to plain ones: "ᴴᴰ" → "HD".
pub fn plain(raw: &str) -> String {
    const FROM: &str = "ᴬᴮꟲᴰᴱꟳᴳᴴᴵᴶᴷᴸᴹᴺᴼᴾꟴᴿᵀᵁⱽᵂᔆᵃᵇᶜᵈᵉᶠᵍʰᶦʲᵏˡᵐⁿᵒᵖʳˢᵗᵘᵛʷˣʸᶻ⁰¹²³⁴⁵⁶⁷⁸⁹";
    const TO: &str = "ABCDEFGHIJKLMNOPQRTUVWSabcdefghijklmnoprstuvwxyz0123456789";
    if raw.is_ascii() { return raw.to_string(); }
    raw.chars().map(|c| FROM.chars().position(|f| f == c).and_then(|i| TO.as_bytes().get(i)).map_or(c, |b| *b as char)).collect()
}

fn quality_of(token: &str) -> Option<i32> {
    Some(match token {
        "8K" => 500,
        "4K" | "UHD" | "FUHD" | "2160P" | "3840P" => 400,
        "FHD" | "1080" | "1080P" | "FULLHD" => 300,
        "HD" | "720P" | "720" => 200,
        "SD" | "LQ" | "480P" | "576P" => 100,
        _ => return None,
    })
}

fn is_marker(token: &str) -> bool {
    matches!(token, "RAW" | "HEVC" | "H265" | "H.265" | "H264" | "H.264" | "AV1" | "50FPS" | "60FPS" | "25FPS" | "30FPS" | "FPS"
        | "HDR" | "DOLBY" | "VISION" | "PLUS" | "VIP" | "HDTV")
}

/// The words of a name without its quality and codec tags, and the best quality those tags name.
fn tidy(name: &str) -> (String, i32) {
    let (mut quality, mut kept) = (0, Vec::new());
    let clean: String = name.chars().map(|c| if c.is_alphanumeric() || " &+.-/:|()'".contains(c) { c } else { ' ' }).collect();
    for token in clean.split([' ', '\t', '/']) {
        let bare = token.trim_matches(|c: char| ".,:;|-()[]".contains(c));
        if bare.is_empty() { continue; }
        let upper = bare.to_uppercase();
        if let Some(q) = quality_of(&upper) { quality = quality.max(q); } else if !is_marker(&upper) { kept.push(bare); }
    }
    (kept.join(" "), quality)
}

/// A provider's name without its leading service, language and country tags ("CA EN: NBA TV", "UK: SKY: …").
fn untagged(raw: &str) -> String {
    let two = re!(r"^\s*[A-Z]{2}\s+[A-Z]{2}\s*:\s*");
    let lead = re!(r"^\s*[A-Za-z0-9&+]{2,8}(?:-[A-Za-z]+)?\s*:\s*");
    let country = re!(r"^\s*(?:[\[(][A-Z]{2,3}[\])]\s*[|:-]?|[A-Z]{2,3}\s*[|-])\s*");
    let first = two.replace(raw, "").into_owned();
    let second = lead.replace(&first, "").into_owned();
    let third = lead.replace(&second, "").into_owned();
    let name = country.replace(&third, "").into_owned();
    if name.trim().is_empty() { raw.to_string() } else { name }
}

/// The name without tags and quality marks ("UK: BBC ONE FHD" → "BBC ONE"), and its quality.
pub fn clean(raw: &str) -> (String, i32) {
    let folded = plain(raw.trim());
    let (name, quality) = tidy(&untagged(&folded));
    if name.is_empty() { (raw.trim().to_string(), quality) } else { (name, quality) }
}

/// Letters and digits only, number words as digits: "BBC One", "BBC1" and "bbc-one" are all "bbc1".
pub fn key(name: &str) -> String {
    let mut spaced = String::with_capacity(name.len() + 4);
    let mut lower = false;
    for c in name.chars() {
        if lower && c.is_ascii_uppercase() { spaced.push(' '); }
        lower = c.is_ascii_lowercase();
        spaced.push(c);
    }
    spaced.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).map(|w| match w {
        "one" => "1", "two" => "2", "three" => "3", "four" => "4", "five" => "5", "six" => "6", "seven" => "7", "eight" => "8", "nine" => "9", w => w,
    }).collect()
}

const ACRONYMS: [&str; 45] = ["ESPN", "ESPN2", "ESPNU", "CNBC", "MSNBC", "HGTV", "WWE", "NBA", "NFL", "NHL", "MLB", "UFC", "PBS", "QVC", "HSN", "AMC",
    "TLC", "BET", "CMT", "TCM", "FXX", "TBS", "TNT", "HBO", "MTV", "VH1", "CNN", "ABC", "NBC", "CBS", "BBC", "ITV", "SBS", "NHK", "RTE", "TVNZ",
    "PTC", "ETV", "NDTV", "WION", "BLAZE", "DAZN", "NASCAR", "TSN", "UKTV"];
const SHORT_WORDS: [&str; 46] = ["PIT", "JR", "THE", "AND", "OF", "FOR", "ONE", "TWO", "NEW", "OLD", "FOX", "SKY", "BAY", "LAS", "LOS", "SAN", "ART", "KID", "GO", "MY",
    "BIG", "TOP", "HIT", "POP", "GEO", "AAJ", "HUM", "WAR", "CAR", "DOG", "PET", "LAW", "AIR", "SEA", "SUN", "BOX", "ON", "IN", "IT", "TO", "AT", "NOW", "MAX", "RED", "SCI", "FI"];

fn capital(word: &str) -> String {
    let mut c = word.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase()).unwrap_or_default()
}

/// Shouting into title case, acronyms and call signs kept: "SKY SPORTS F1" → "Sky Sports F1".
pub fn display(name: &str) -> String {
    let shouting = !name.chars().any(|c| c.is_lowercase());
    name.split(' ').map(|word| {
        let bare = word.trim_matches(|c: char| "(),.".contains(c));
        match bare.to_uppercase().as_str() {
            "BEIN" => return "beIN".to_string(), "MOTOGP" => return "MotoGP".into(), "INDYCAR" => return "IndyCar".into(), _ => {}
        }
        if !shouting { return word.to_string(); }
        if SHORT_WORDS.contains(&bare) { return capital(word); }
        let call = bare.len() >= 3 && bare.len() <= 4 && matches!(bare.as_bytes()[0], b'K' | b'W') && bare.bytes().all(|b| b.is_ascii_uppercase());
        // "FILM4" is a word with a number; "ITV2" and "BBC1" are initials with one.
        let letters = bare.trim_end_matches(|c: char| c.is_ascii_digit());
        if letters.len() >= 4 && letters.len() < bare.len() && letters.bytes().all(|b| b.is_ascii_uppercase()) && !ACRONYMS.contains(&bare) && !ACRONYMS.contains(&letters) { return capital(word); }
        if let Some((a, b)) = bare.split_once('&').filter(|(a, b)| a.len() + b.len() > 4) { return format!("{}&{}", capital(a), capital(b)); }
        if bare.chars().count() <= 3 || ACRONYMS.contains(&bare) || call || bare.contains(['-', '+', '&']) || bare.chars().any(|c| c.is_ascii_digit()) { word.to_string() }
        else { capital(word) }
    }).collect::<Vec<_>>().join(" ")
}

/// A shouted show title in title case, little words small: "MALCOLM IN THE MIDDLE" → "Malcolm in the Middle".
fn title(name: &str) -> String {
    if name.chars().any(|c| c.is_lowercase()) { return name.to_string(); }
    name.split(' ').enumerate().map(|(i, w)| if i > 0 && ["IN", "THE", "OF", "AND", "A", "TO", "AT", "ON", "FOR"].contains(&w) { w.to_lowercase() } else if ACRONYMS.contains(&w) { w.to_string() } else { capital(w) }).collect::<Vec<_>>().join(" ")
}

/// Region codes as the app writes them (the provider's "UK" is GB).
fn normal_region(code: &str) -> String { match code { "UK" => "GB".into(), "USA" => "US".into(), c => c.into() } }

const INDIA: [&str; 15] = ["HINDI", "TAMIL", "TELUGU", "TELEGU", "PUNJABI", "MALAYALAM", "MARATHI", "KANNADA", "BENGALI", "BANGAL", "GUJARATI", "BHOJPURI",
    "ODISHA", "INDIA", "BOLLYWOOD"];

fn region(prefix: &str, theme: &str, name: &str) -> String {
    if prefix == "ASIA" {
        for (word, code) in [("PAKISTAN", "PK"), ("BANGLADESH", "BD"), ("NEPAL", "NP"), ("SINHALA", "LK"), ("UK", "GB")] { if theme.contains(word) { return code.into(); } }
        if INDIA.iter().any(|w| theme.contains(w)) { return "IN".into(); }
    }
    if !["4K", "8K", "VIP", "TS", "WT", "ASIA", "FOR ADULTS", "24/7", ""].contains(&prefix) { return normal_region(prefix); }
    if let Some(m) = re!(r"^([A-Z]{2,3})(?:-[A-Z]+)?\s*[:|]").captures(&name.to_uppercase()) { return normal_region(&m[1]); }
    prefix.to_string()
}

const SERVICES: [(&str, &str); 17] = [("PRIME", "Prime Video"), ("AT&T", "AT&T"), ("TUBI", "Tubi"), ("ROKU", "Roku"), ("PEACOCK", "Peacock"), ("NETFLIX", "Netflix"),
    ("HULU", "Hulu"), ("DISNEY+", "Disney+"), ("HBO MAX", "HBO Max"), ("PARAMOUNT+", "Paramount+"), ("PLUTO", "Pluto TV"), ("SAMSUNG", "Samsung TV Plus"),
    ("YUPP", "YuppTV"), ("BBC IPLAYER", "BBC iPlayer"), ("ITV X", "ITVX"), ("9NOW", "9Now"), ("ONEPLAY", "OnePlay")];

/// A US or Canadian local station's call sign, only when a network is named too ("NBC WSTM Syracuse" → "WSTM").
pub fn call_sign(name: &str) -> Option<String> {
    let upper = plain(name).to_uppercase();
    let words: Vec<&str> = upper.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    const NETWORKS: [&str; 15] = ["NBC", "CBS", "FOX", "ABC", "CW", "PBS", "TELEMUNDO", "UNIVISION", "UNIMAS", "MYNETWORK", "ION", "CTV", "GLOBAL", "CITY", "CBC"];
    const NOT: [&str; 21] = ["WEST", "WILD", "KIDS", "WWE", "WNBA", "WIDE", "WEEK", "WAVE", "WIRE", "WINE", "WISE", "WEB", "KING", "CITY", "CBS", "CBC", "CTV", "CITV", "CNN", "CNBC", "CMT"];
    if !words.iter().any(|w| NETWORKS.contains(w)) { return None; }
    words.iter().find(|w| {
        let letters = w.bytes().all(|b| b.is_ascii_uppercase());
        let shape = matches!(w.as_bytes()[0], b'K' | b'W') && (3..=4).contains(&w.len()) || w.as_bytes()[0] == b'C' && w.len() == 4;
        letters && shape && !NOT.contains(w)
    }).map(|w| w.to_string())
}

fn genre(theme: &str, name: &str, local: bool) -> &'static str {
    let has = |words: &[&str]| words.iter().any(|w| theme.contains(w));
    let named = |words: &[&str]| words.iter().any(|w| name.contains(w));
    if local || ["NBC", "FOX ", "CBS", "ABC", "CW ", "TELEMUNDO NETWORK", "SPECTRUM NETWORK"].iter().any(|n| theme.starts_with(n)) { "local" }
    else if has(&["NEWS", "WEATHER", "BUSINESS"]) { "news" }
    else if has(&["SPORT", "SOCCER", "FOOTBALL", "CRICKET", "NBA", "NFL", "NHL", "MLB", "RACING", "GOLF", "TENNIS", "RUGBY", "AFL", "NRL", "UFC", "PPV", "ESPN", "BOXING", "FORMULA 1"]) { "sports" }
    else if has(&["KIDS", "CARTOON", "CHILD", "FAMILY"]) { "kids" }
    else if has(&["CINEMA", "MOVIE", "FILM"]) { "movies" }
    else if has(&["DOCU", "DOCS", "SCIENCE", "EDUCATION"]) { "documentary" }
    else if has(&["MUSIC"]) { "music" }
    else if has(&["RELIGI"]) { "religious" }
    else if has(&["LIFESTYLE", "COOKING", "TRAVEL", "SHOP"]) { "lifestyle" }
    else if named(&["NEWS", "CNN", "MSNBC", "CNBC", "FRANCE 24", "AL JAZEERA", "BLOOMBERG"]) { "news" }
    else if named(&["SPORT", "ESPN", "CRICKET", "GOLF CH", "RACING", "TNT SPORTS", "DAZN"]) { "sports" }
    else if named(&["KIDS", "CARTOON", "JUNIOR", "NICK JR", "NICKELODEON", "DISNEY", "CBEEBIES", "CBBC"]) { "kids" }
    else if named(&["MOVIE", "CINEMA", "FILM"]) { "movies" }
    else if named(&["DISCOVERY", "NATIONAL GEO", "NAT GEO", "HISTORY", "ANIMAL PLANET", "BBC EARTH", "DOCUMENTAR", "SKY NATURE"]) { "documentary" }
    else if has(&["ENTERTAINMENT", "GENERAL"]) { "entertainment" }
    else { "other" }
}

fn kind(name: &str, theme: &str, prefix: &str) -> Kind {
    let trimmed = name.trim();
    if name.contains("###") || ["===", "***", "---", "★★★"].iter().any(|m| trimmed.starts_with(m)) { return Kind::Header; }
    if trimmed.starts_with("24/7") || theme.contains("24/7") || prefix == "24/7" { return Kind::Loop; }
    let event_theme = theme.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| matches!(w, "PPV" | "EVENT" | "EVENTS" | "REPLAY"));
    if !event_theme { return Kind::Channel; }
    // Team and regional channels sit in PPV categories too ("US: MLB TAMPA BAY RAYS").
    let upper = name.to_uppercase();
    let channel = re!(r"^[A-Z]{2,3}\s*:").is_match(&upper) && !upper.contains('|') && !re!(r"\b(PPV|EVENT)\b").is_match(&upper)
        && !matchup(&upper) && !re!(r"\b\d{1,4}\s*$").is_match(&upper);
    if channel { Kind::Channel } else { Kind::Slot }
}

/// "Lakers vs Suns", "76ers at Lakers", "A @ B".
pub fn matchup(name: &str) -> bool { re!(r"(?i)\S\s+(v|vs|vs\.|at|@)\s+\S").is_match(name) }

const LANGUAGES: [&str; 13] = ["HINDI", "TAMIL", "TELUGU", "TELEGU", "PUNJABI", "MALAYALAM", "MARATHI", "KANNADA", "BENGALI", "GUJARATI", "BHOJPURI", "ODIA", "URDU"];

pub fn classify(raw: &str, category: &str) -> Class {
    let folded = plain(raw).trim().to_string();
    let category = plain(category).to_uppercase();
    let (prefix, theme) = category.split_once('|').map(|(a, b)| (a.trim(), b.trim())).unwrap_or(("", category.trim()));
    let kind = kind(&folded, theme, prefix);
    let region = region(prefix, theme, &folded);
    let (cleaned, quality) = clean(&folded);
    let call = if kind == Kind::Channel && (region == "US" || region == "CA") { call_sign(&folded) } else { None };
    let language = folded.split_once(':').map(|(tag, _)| tag.trim().to_uppercase()).filter(|t| LANGUAGES.contains(&t.as_str()));
    let mut name = display(&cleaned);
    if kind == Kind::Loop { name = title(re!(r"(?i)^24[/ ]7\s*[:|-]?\s*").replace(&cleaned, "").trim()); }
    if let Some(l) = &language { name.push_str(&format!(" · {}", capital(l))); }
    let id = key(&cleaned);
    let key = match (&call, id.is_empty()) {
        (Some(c), _) => format!("{region}:call:{c}"),
        (_, true) => format!("{region}:name:{folded}"),
        _ => format!("{region}:{}{id}", language.as_ref().map(|l| format!("{l}:")).unwrap_or_default()),
    };
    let key = if kind == Kind::Loop { format!("loop:{key}") } else { key };
    let service = SERVICES.iter().find(|(word, _)| theme.contains(word)).map(|(_, name)| *name);
    Class { kind, genre: genre(theme, &cleaned.to_uppercase(), call.is_some()), region, service, name, key, quality }
}
