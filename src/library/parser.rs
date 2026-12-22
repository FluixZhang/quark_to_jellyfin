use std::sync::OnceLock;

use regex::Regex;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedMedia {
    pub title: String,
    pub year: Option<i64>,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    pub episode_end: Option<i64>,
    pub tmdb_id: Option<String>,
    pub imdb_id: Option<String>,
}

fn re_tmdb() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)[\[\{]\s*tmdb(?:id)?\s*[:=-]\s*(\d+)\s*[\]\}]").unwrap())
}

fn re_imdb() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)[\[\{]\s*imdb(?:id)?\s*[:=-]\s*(tt\d+)\s*[\]\}]").unwrap())
}

fn re_sxx_exx() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[^a-z0-9])S(\d{1,2})\s*[-_.]?\s*E(\d{1,4})(?:\s*[-~]\s*E?(\d{1,4})|E(\d{1,4}))?").unwrap()
    })
}

fn re_x_ep() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(\d{1,2})x(\d{1,4})(?:$|[^a-z0-9])").unwrap())
}

fn re_cn_s_e() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"第\s*(\d{1,2})\s*季.*?第\s*(\d{1,4})\s*[集话話]").unwrap())
}

fn re_cn_e() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"第\s*(\d{1,4})\s*[集话話]").unwrap())
}

fn re_ep_only() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(?:^|[^a-z0-9])EP?(\d{1,4})(?:$|[^a-z0-9])").unwrap())
}

fn re_ep_range_dir() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(?:EP|E|S\d{1,2}E)(\d{1,3})\s*[-~]\s*(?:EP|E)?(\d{1,3})(?:$|[^a-z0-9])").unwrap())
}

fn re_dash_num() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:\s+-\s+|\[\s*)(\d{1,4})(?:\s*\]|\s|$)").unwrap())
}

fn re_leading_num() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*(\d{1,4})(?:\s|[（(._-]|$)").unwrap())
}

fn re_trailing_ep_num() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // Matches trailing episode number on a bracket/tech-stripped title, e.g.
    // "Hellsing Ultimate 01", "Anime.Name.02", "Show 03v2", "Hellsing Ultimate 10 END"
    RE.get_or_init(|| {
        Regex::new(r"(?i)[\s._-]+(\d{1,3})(?:v\d)?(?:[\s._-]+(?:end|fin|final|完结|完))?\s*$").unwrap()
    })
}

fn re_year() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:^|[^0-9])((?:19|20)\d{2})(?:$|[^0-9])").unwrap())
}

fn re_season_dir() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:season\s*[-_.]?\s*(\d{1,2})|s(\d{1,2})|第\s*(\d{1,2})\s*[季部])(?:$|[\s._\-\[\(【])").unwrap()
    })
}

fn re_cn_season_prefix() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^第\s*([一二三四五六七八九十])\s*[季部](?:$|[\s._\-\[\(【])").unwrap())
}

fn re_folder_sequel() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?:[\p{Han}])\s*(\d{1,2})(?:$|[\s._\-\(\[【])").unwrap()
    })
}

fn re_folder_cn_season() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"第\s*(\d{1,2}|[一二三四五六七八九十])\s*[季部]").unwrap())
}

fn re_folder_roman() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:^|[\s._-])(Ⅱ|Ⅲ|Ⅳ|Ⅴ|II|III|IV)(?:$|[\s._-])").unwrap())
}

fn re_rating() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:^|[\s._-])\d\.\d(?:$|[\s._-])").unwrap())
}

fn cn_num(s: &str) -> Option<i64> {
    if let Ok(n) = s.parse::<i64>() {
        return Some(n);
    }
    match s {
        "一" => Some(1),
        "二" => Some(2),
        "三" => Some(3),
        "四" => Some(4),
        "五" => Some(5),
        "六" => Some(6),
        "七" => Some(7),
        "八" => Some(8),
        "九" => Some(9),
        "十" => Some(10),
        _ => None,
    }
}

fn re_brackets() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(\[[^\]]*\]|【[^】]*】|\{[^}]*\})").unwrap())
}

fn re_tech_tags() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[\s._-])(2160p|1080p|720p|480p|4k|8k|hdr10\+?|hdr|dv|dolby[\s._-]?vision|remux|bluray|blu-ray|bdrip|web-dl|webdl|webrip|hdtv|h\.?265|x265|hevc|h\.?264|x264|avc|av1|aac|ac3|eac3|dts(?:-hd)?|truehd|atmos|flac|10bit|60fps|mp4|mkv|剧版|全集|完结|未删减|国粤双语|国语|中字)(?:$|[\s._-])").unwrap()
    })
}

fn re_spaces() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\s._]+").unwrap())
}

pub fn extract_ids(text: &str) -> (Option<String>, Option<String>) {
    let tmdb = re_tmdb()
        .captures(text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string());
    let imdb = re_imdb()
        .captures(text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string());
    (tmdb, imdb)
}

pub fn parse_season_dir(dir_name: &str) -> Option<i64> {
    let t = dir_name.trim();
    let lower = t.to_ascii_lowercase();
    if matches!(lower.as_str(), "specials" | "special" | "sp" | "ova" | "extras") {
        return Some(0);
    }
    if let Some(c) = re_season_dir().captures(t) {
        for i in 1..=3 {
            if let Some(m) = c.get(i) {
                if let Ok(n) = m.as_str().parse::<i64>() {
                    return Some(n);
                }
            }
        }
    }
    if let Some(c) = re_cn_season_prefix().captures(t) {
        if let Some(n) = c.get(1).and_then(|m| cn_num(m.as_str())) {
            return Some(n);
        }
    }
    None
}

/// Extract a season/sequel hint from a series folder name, e.g.
/// `神探狄仁杰3.8.2.Detective.Dee.Ⅲ...` -> `Some(3)`.
pub fn extract_folder_season_hint(raw: &str) -> Option<i64> {
    if let Some(c) = re_folder_cn_season().captures(raw) {
        if let Some(n) = c.get(1).and_then(|m| cn_num(m.as_str())) {
            if (1..=20).contains(&n) {
                return Some(n);
            }
        }
    }
    if let Some(c) = re_folder_sequel().captures(raw) {
        if let Some(n) = c.get(1).and_then(|m| m.as_str().parse::<i64>().ok()) {
            if (2..=20).contains(&n) {
                return Some(n);
            }
        }
    }
    if let Some(c) = re_folder_roman().captures(raw) {
        let n = match c.get(1).map(|m| m.as_str()).unwrap_or("") {
            "Ⅱ" | "II" => Some(2),
            "Ⅲ" | "III" => Some(3),
            "Ⅳ" | "IV" => Some(4),
            "Ⅴ" => Some(5),
            _ => None,
        };
        if n.is_some() {
            return n;
        }
    }
    None
}

/// Build deduplicated search query candidates ordered from most specific to cleanest base title.
pub fn search_title_candidates(raw_folder_or_name: &str) -> Vec<String> {
    let cleaned_raw = re_rating().replace_all(raw_folder_or_name, " ");
    let (cleaned, _, _, _) = clean_title(&cleaned_raw);
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: &str| {
        let t = s.trim();
        if !t.is_empty() && !out.iter().any(|x| x.eq_ignore_ascii_case(t)) {
            out.push(t.to_string());
        }
    };

    // Strip leading/trailing CJK-only segment for bilingual titles like "神探狄仁杰3 Detective Dee Ⅲ"
    let first_cjk: String = cleaned
        .split_whitespace()
        .take_while(|w| w.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)))
        .collect::<Vec<_>>()
        .join(" ");

    let stripped_seq = |s: &str| -> String {
        let s = re_folder_cn_season().replace_all(s, " ");
        let s = re_folder_roman().replace_all(&s, " ");
        let trimmed = s.trim();
        // Strip trailing 1-2 digit sequel number right after a CJK character or space
        let bytes = trimmed.as_bytes();
        let mut end = bytes.len();
        while end > 0 && bytes[end - 1].is_ascii_digit() {
            end -= 1;
        }
        if end < bytes.len() && bytes.len() - end <= 2 {
            let num: i64 = trimmed[end..].parse().unwrap_or(0);
            if (2..=20).contains(&num) && end > 0 {
                return trimmed[..end].trim().to_string();
            }
        }
        trimmed.to_string()
    };

    if !first_cjk.is_empty() {
        push(&stripped_seq(&first_cjk));
        push(&first_cjk);
    }
    push(&stripped_seq(&cleaned));
    push(&cleaned);
    out
}

pub fn clean_title(raw: &str) -> (String, Option<i64>, Option<String>, Option<String>) {
    let (tmdb, imdb) = extract_ids(raw);
    let mut s = re_brackets().replace_all(raw, " ").to_string();
    // Strip trailing "(2)" duplicate copy markers
    if let Some(idx) = s.rfind('(') {
        let tail = &s[idx..];
        if tail.len() <= 5 && tail.ends_with(')') && tail[1..tail.len() - 1].chars().all(|c| c.is_ascii_digit()) {
            s.truncate(idx);
        }
    }
    let year = re_year()
        .captures(&s)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<i64>().ok());

    // Cut at first technical tag or EP range
    let mut cut_at = s.len();
    if let Some(m) = re_tech_tags().find(&s) {
        cut_at = cut_at.min(m.start());
    }
    if let Some(m) = re_ep_range_dir().find(&s) {
        cut_at = cut_at.min(m.start());
    }
    if let Some(y) = year {
        let ys = format!("({y})");
        if let Some(idx) = s.find(&ys) {
            cut_at = cut_at.min(idx);
        }
    }
    let head = if cut_at > 0 && cut_at <= s.len() {
        &s[..cut_at]
    } else {
        &s
    };
    let mut title = re_spaces().replace_all(head, " ").trim().to_string();
    if let Some(y) = year {
        let ys = y.to_string();
        if title.ends_with(&ys) && title.len() > ys.len() + 1 {
            title = title[..title.len() - ys.len()].trim_end_matches(&[' ', '-', '.', '('][..]).trim().to_string();
        }
    }
    if title.is_empty() {
        title = re_spaces().replace_all(raw, " ").trim().to_string();
    }
    (title, year, tmdb, imdb)
}

pub fn parse_episode_filename(stem: &str, default_season: Option<i64>, aggressive: bool) -> ParsedMedia {
    let (tmdb_id, imdb_id) = extract_ids(stem);
    let mut season = None;
    let mut episode = None;
    let mut episode_end = None;
    let mut title_cut = stem.len();

    let mut override_title: Option<String> = None;

    if let Some(c) = re_sxx_exx().captures(stem) {
        season = c.get(1).and_then(|m| m.as_str().parse().ok());
        episode = c.get(2).and_then(|m| m.as_str().parse().ok());
        episode_end = c
            .get(3)
            .or_else(|| c.get(4))
            .and_then(|m| m.as_str().parse().ok());
        if let Some(m) = c.get(0) {
            title_cut = title_cut.min(m.start());
        }
    } else if let Some(c) = re_x_ep().captures(stem) {
        season = c.get(1).and_then(|m| m.as_str().parse().ok());
        episode = c.get(2).and_then(|m| m.as_str().parse().ok());
        if let Some(m) = c.get(0) {
            title_cut = title_cut.min(m.start());
        }
    } else if let Some(c) = re_cn_s_e().captures(stem) {
        season = c.get(1).and_then(|m| m.as_str().parse().ok());
        episode = c.get(2).and_then(|m| m.as_str().parse().ok());
        if let Some(m) = c.get(0) {
            title_cut = title_cut.min(m.start());
        }
    } else if let Some(c) = re_cn_e().captures(stem) {
        episode = c.get(1).and_then(|m| m.as_str().parse().ok());
        if let Some(m) = c.get(0) {
            title_cut = title_cut.min(m.start());
        }
    } else if let Some(c) = re_ep_only().captures(stem) {
        episode = c.get(1).and_then(|m| m.as_str().parse().ok());
        if let Some(m) = c.get(0) {
            title_cut = title_cut.min(m.start());
        }
    } else if aggressive {
        if let Some(c) = re_dash_num().captures(stem) {
            episode = c.get(1).and_then(|m| m.as_str().parse().ok());
        } else if let Some(c) = re_leading_num().captures(stem) {
            episode = c.get(1).and_then(|m| m.as_str().parse().ok());
        } else {
            // Strip fansub/codec brackets and tech tags, then look for a trailing 1-3 digit episode number
            // e.g. "[SAIO-Raws] Hellsing Ultimate 01 [BD 1920x1080 HEVC-10bit OPUS ASSx2]" -> "Hellsing Ultimate 01"
            let no_brackets = re_brackets().replace_all(stem, " ");
            let cut_at = re_tech_tags()
                .find(&no_brackets)
                .map(|m| m.start())
                .unwrap_or(no_brackets.len());
            let candidate = no_brackets[..cut_at].trim();
            if let Some(c) = re_trailing_ep_num().captures(candidate) {
                if let Some(n) = c.get(1).and_then(|m| m.as_str().parse::<i64>().ok()) {
                    if (1..=1999).contains(&n) {
                        episode = Some(n);
                        if let Some(m) = c.get(0) {
                            let base = candidate[..m.start()].trim();
                            if !base.is_empty() {
                                override_title = Some(re_spaces().replace_all(base, " ").trim().to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    if season.is_none() && episode.is_some() {
        season = Some(default_season.unwrap_or(1));
    }

    let prefix = if title_cut > 0 { &stem[..title_cut] } else { stem };
    let (cleaned_title, year, t2, i2) = clean_title(prefix);
    let title = override_title.unwrap_or(cleaned_title);

    ParsedMedia {
        title,
        year,
        season,
        episode,
        episode_end,
        tmdb_id: tmdb_id.or(t2),
        imdb_id: imdb_id.or(i2),
    }
}

pub fn detect_subtitle_language(file_name: &str) -> (Option<String>, String) {
    let lower = file_name.to_ascii_lowercase();
    if lower.contains(".chs") || lower.contains(".zh-cn") || lower.contains(".sc.") || lower.contains("简体") {
        (Some("chi".to_string()), "简体中文".to_string())
    } else if lower.contains(".cht") || lower.contains(".zh-tw") || lower.contains(".tc.") || lower.contains("繁体") {
        (Some("chi".to_string()), "繁體中文".to_string())
    } else if lower.contains(".zh") || lower.contains(".chi") || lower.contains("中文") {
        (Some("chi".to_string()), "中文".to_string())
    } else if lower.contains(".en") || lower.contains(".eng") {
        (Some("eng".to_string()), "English".to_string())
    } else if lower.contains(".ja") || lower.contains(".jpn") {
        (Some("jpn".to_string()), "日本語".to_string())
    } else {
        (None, file_name.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_quark_names() {
        let p = parse_episode_filename("良陈美锦.S01E33", None, true);
        assert_eq!(p.season, Some(1));
        assert_eq!(p.episode, Some(33));
        assert_eq!(p.title, "良陈美锦");

        let p2 = parse_episode_filename("20（上）", Some(1), true);
        assert_eq!(p2.season, Some(1));
        assert_eq!(p2.episode, Some(20));

        let (t, y, _, _) = clean_title("少年歌行 (2022)");
        assert_eq!(t, "少年歌行");
        assert_eq!(y, Some(2022));

        let (t2, _, _, _) = clean_title("少年白马醉春风 剧版 4k");
        assert_eq!(t2, "少年白马醉春风");

        let (t3, _, _, _) = clean_title("神探狄仁杰3.8.2.Detective.Dee.Ⅲ.EP01-48.2008.2160p.WEB-DL.AVC.AAC");
        assert!(t3.contains("神探狄仁杰3"));

        let (_, _, tmdb, _) = clean_title("Test Show [tmdbid=12345] (2024)");
        assert_eq!(tmdb.as_deref(), Some("12345"));

        assert_eq!(parse_season_dir("Season 02"), Some(2));
        assert_eq!(parse_season_dir("第二季"), Some(2));
        assert_eq!(parse_season_dir("第 1 季 - 2160p WEB-DL H265 AAC"), Some(1));
        assert_eq!(parse_season_dir("Specials"), Some(0));
        assert_eq!(
            extract_folder_season_hint("神探狄仁杰3.8.2.Detective.Dee.Ⅲ.EP01-48.2008.2160p"),
            Some(3)
        );
        let cands = search_title_candidates("神探狄仁杰3.8.2.Detective.Dee.Ⅲ.EP01-48.2008.2160p");
        assert!(cands.iter().any(|c| c == "神探狄仁杰"));

        // Fansub / anime trailing episode numbers without dash
        let p3 = parse_episode_filename(
            "[SAIO-Raws] Hellsing Ultimate 01 [BD 1920x1080 HEVC-10bit OPUS ASSx2]",
            Some(1),
            true,
        );
        assert_eq!(p3.season, Some(1));
        assert_eq!(p3.episode, Some(1));
        assert_eq!(p3.title, "Hellsing Ultimate");

        let p4 = parse_episode_filename(
            "[SAIO-Raws] Hellsing Ultimate 07 [BD 1920x1080 HEVC-10bit OPUS ASSx2]",
            Some(1),
            true,
        );
        assert_eq!(p4.episode, Some(7));

        let p4_end = parse_episode_filename(
            "[SAIO-Raws] Hellsing Ultimate 10 END [BD 1920x1080 HEVC-10bit OPUS ASSx2]",
            Some(1),
            true,
        );
        assert_eq!(p4_end.season, Some(1));
        assert_eq!(p4_end.episode, Some(10));
        assert_eq!(p4_end.title, "Hellsing Ultimate");

        let p5 = parse_episode_filename("[SubGroup] Anime.Name.12v2 [1080p]", Some(1), true);
        assert_eq!(p5.episode, Some(12));

        let p6 = parse_episode_filename("Some Show 05 1080p HEVC", Some(2), true);
        assert_eq!(p6.season, Some(2));
        assert_eq!(p6.episode, Some(5));

        // 4-digit year must NOT be mistaken for an episode number
        let p7 = parse_episode_filename("Movie Title (2022) [1080p]", None, true);
        assert_eq!(p7.episode, None);
    }
}
