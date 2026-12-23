use serde_json::{json, Map, Value};

use crate::db::models::{LibraryRow, MediaItemRow, MediaSubtitleRow, UserDataRow};
use crate::util::{normalize_jellyfin_date, unix_to_rfc3339};

pub fn library_view_dto(lib: &LibraryRow, server_id: &str, primary_image_tag: Option<&str>) -> Value {
    let mut image_tags = Map::new();
    if let Some(tag) = primary_image_tag {
        image_tags.insert("Primary".into(), json!(tag));
    }
    json!({
        "Id": lib.id,
        "Name": lib.name,
        "ServerId": server_id,
        "Type": "CollectionFolder",
        "CollectionType": lib.collection_type,
        "IsFolder": true,
        "Path": lib.quark_path,
        "ImageTags": Value::Object(image_tags),
        "BackdropImageTags": [],
        "LocationType": "FileSystem",
        "UserData": {
            "PlaybackPositionTicks": 0,
            "PlayCount": 0,
            "IsFavorite": false,
            "Played": false,
            "Key": lib.id,
            "ItemId": lib.id
        }
    })
}

/// Quark API returns `duration` in seconds (e.g. 2726 for ~45m), even though the DB column
/// is named `duration_ms`. Convert safely to Jellyfin ticks (1s = 10_000_000 ticks).
pub fn duration_to_ticks(raw: i64) -> i64 {
    if raw <= 0 {
        return 0;
    }
    if raw < 100_000 {
        raw * 10_000_000
    } else {
        raw * 10_000
    }
}

pub fn duration_to_secs(raw: i64) -> f64 {
    (duration_to_ticks(raw) as f64) / 10_000_000.0
}

/// Estimate total media bitrate (bps) from probed streams or file_size / duration.
pub fn estimate_source_bitrate(
    item: &MediaItemRow,
    probed: Option<&[crate::streaming::probe::ProbedStream]>,
) -> i64 {
    if let Some(ps) = probed {
        let mut video_br = 0i64;
        let mut audio_br = 0i64;
        for s in ps {
            if let Some(br) = s.bit_rate.filter(|&b| b > 0) {
                match s.codec_type.as_str() {
                    "video" if video_br == 0 => video_br = br,
                    "audio" if audio_br == 0 => audio_br = br,
                    _ => {}
                }
            }
        }
        if video_br > 0 {
            return (video_br + audio_br.max(192_000)).min(200_000_000);
        }
    }
    let dur_secs = duration_to_secs(item.duration_ms);
    if item.file_size > 0 && dur_secs > 1.0 {
        let bps = ((item.file_size as f64) * 8.0 / dur_secs) as i64;
        if bps > 100_000 {
            return bps.min(200_000_000);
        }
    }
    let h = probed
        .and_then(|ps| ps.iter().find(|s| s.codec_type == "video").and_then(|s| s.height))
        .or(item.video_height)
        .unwrap_or(1080);
    if h >= 2160 {
        25_000_000
    } else if h >= 1440 {
        14_000_000
    } else if h >= 1080 {
        8_000_000
    } else if h >= 720 {
        4_000_000
    } else {
        1_800_000
    }
}

/// Estimate bitrate (bps) for a Quark cloud transcode stream.
pub fn estimate_quark_bitrate(tc: &crate::quark::TranscodeStream, duration_secs: f64) -> i64 {
    if tc.size > 0 && duration_secs > 1.0 {
        let bps = ((tc.size as f64) * 8.0 / duration_secs) as i64;
        if bps > 100_000 {
            return bps.min(100_000_000);
        }
    }
    match tc.resolution.as_str() {
        "4k" => 16_000_000,
        "2k" => 10_000_000,
        "super" => 5_000_000,
        "high" => 2_500_000,
        "normal" => 1_200_000,
        _ => 650_000,
    }
}

pub fn user_data_dto(
    ud: Option<&UserDataRow>,
    unplayed_count: Option<i64>,
    item_id: &str,
) -> Value {
    let mut map = Map::new();
    match ud {
        Some(u) => {
            map.insert("PlaybackPositionTicks".into(), json!(u.playback_position_ticks));
            map.insert("PlayCount".into(), json!(u.play_count));
            map.insert("IsFavorite".into(), json!(u.is_favorite != 0));
            map.insert("Played".into(), json!(u.played != 0));
            if let Some(lp) = u.last_played_at {
                map.insert("LastPlayedDate".into(), json!(unix_to_rfc3339(lp)));
            }
        }
        None => {
            map.insert("PlaybackPositionTicks".into(), json!(0));
            map.insert("PlayCount".into(), json!(0));
            map.insert("IsFavorite".into(), json!(false));
            map.insert("Played".into(), json!(false));
        }
    }
    if let Some(cnt) = unplayed_count {
        map.insert("UnplayedItemCount".into(), json!(cnt));
    }
    map.insert("Key".into(), json!(item_id));
    map.insert("ItemId".into(), json!(item_id));
    Value::Object(map)
}

pub fn media_source_dto(
    item: &MediaItemRow,
    subtitles: &[MediaSubtitleRow],
    token: Option<&str>,
) -> Value {
    media_source_dto_with_probe(item, subtitles, token, None)
}

fn normalize_media_streams(streams: &mut [Value]) {
    for s in streams {
        if let Some(obj) = s.as_object_mut() {
            obj.entry("IsInterlaced".to_string()).or_insert_with(|| json!(false));
            obj.entry("IsForced".to_string()).or_insert_with(|| json!(false));
            obj.entry("IsHearingImpaired".to_string()).or_insert_with(|| json!(false));
            obj.entry("IsOriginal".to_string()).or_insert_with(|| json!(false));
            obj.entry("IsExternal".to_string()).or_insert_with(|| json!(false));
            obj.entry("IsDefault".to_string()).or_insert_with(|| json!(false));
            obj.entry("SupportsExternalStream".to_string()).or_insert_with(|| json!(false));
            let is_text_sub = obj.get("Type").and_then(Value::as_str) == Some("Subtitle")
                && !matches!(
                    obj.get("Codec").and_then(Value::as_str).unwrap_or(""),
                    "pgs" | "pgssub" | "hdmv_pgs_subtitle" | "dvdsub" | "dvd_subtitle"
                );
            obj.entry("IsTextSubtitleStream".to_string())
                .or_insert_with(|| json!(is_text_sub));
        }
    }
}

pub fn media_source_dto_with_probe(
    item: &MediaItemRow,
    subtitles: &[MediaSubtitleRow],
    token: Option<&str>,
    probed: Option<&[crate::streaming::probe::ProbedStream]>,
) -> Value {
    let container = item
        .container
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("mp4");
    let mut direct_url = format!(
        "/Videos/{}/stream.{}?static=true&mediaSourceId={}",
        item.id, container, item.id
    );
    if let Some(t) = token {
        direct_url.push_str(&format!("&api_key={t}"));
    }

    let mut streams: Vec<Value> = Vec::new();
    let default_audio_index: Option<i64>;
    let mut next_ext_sub_idx: i64 = 0;

    if let Some(pstreams) = probed.filter(|ps| !ps.is_empty()) {
        default_audio_index = crate::streaming::probe::preferred_audio_stream_index(pstreams);
        for ps in pstreams {
            next_ext_sub_idx = next_ext_sub_idx.max(ps.index + 1);
            match ps.codec_type.as_str() {
                "video" => {
                    let h = ps.height.or(item.video_height).unwrap_or(1080);
                    let w = ps.width.or(item.video_width).unwrap_or(1920);
                    streams.push(json!({
                        "Type": "Video",
                        "Index": ps.index,
                        "Codec": ps.codec_name,
                        "Width": w,
                        "Height": h,
                        "IsDefault": true,
                        "IsExternal": false,
                        "DisplayTitle": format!("{h}p ({})", ps.codec_name.to_uppercase())
                    }));
                }
                "audio" => {
                    let is_def = default_audio_index == Some(ps.index);
                    let ch = ps.channels.unwrap_or(2);
                    let sr = ps.sample_rate.as_deref().unwrap_or("");
                    let ch_label = match ch {
                        1 => "1.0",
                        2 => "2.0",
                        6 => "5.1",
                        8 => "7.1",
                        _ => "",
                    };
                    let mut parts = vec![ps.codec_name.to_uppercase()];
                    if !ch_label.is_empty() {
                        parts.push(ch_label.to_string());
                    } else if ch > 0 {
                        parts.push(format!("{ch}ch"));
                    }
                    if !sr.is_empty() {
                        parts.push(format!("{sr}Hz"));
                    }
                    let mut aobj = serde_json::Map::new();
                    aobj.insert("Type".into(), json!("Audio"));
                    aobj.insert("Index".into(), json!(ps.index));
                    aobj.insert("Codec".into(), json!(ps.codec_name));
                    aobj.insert("Channels".into(), json!(ch));
                    if let Ok(sr_num) = sr.parse::<i64>() {
                        aobj.insert("SampleRate".into(), json!(sr_num));
                    }
                    if let Some(br) = ps.bit_rate {
                        aobj.insert("BitRate".into(), json!(br));
                    }
                    if let Some(ref lang) = ps.language {
                        aobj.insert("Language".into(), json!(lang));
                    }
                    let display = ps
                        .title
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .map(|t| format!("{t} · {}", parts.join(" ")))
                        .unwrap_or_else(|| parts.join(" "));
                    aobj.insert("Title".into(), json!(ps.title.clone().unwrap_or_else(|| display.clone())));
                    aobj.insert("DisplayTitle".into(), json!(display));
                    aobj.insert("IsDefault".into(), json!(is_def));
                    aobj.insert("IsExternal".into(), json!(false));
                    streams.push(Value::Object(aobj));
                }
                "subtitle" => {
                    let lang = ps.language.clone().unwrap_or_else(|| "und".to_string());
                    let display = ps
                        .title
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .map(|t| t.to_string())
                        .unwrap_or_else(|| format!("{} ({})", lang.to_uppercase(), ps.codec_name.to_uppercase()));
                    streams.push(json!({
                        "Type": "Subtitle",
                        "Index": ps.index,
                        "Codec": ps.codec_name,
                        "Language": lang,
                        "Title": display,
                        "DisplayTitle": display,
                        "IsExternal": false,
                        "IsDefault": ps.is_default,
                        "DeliveryMethod": "Embed"
                    }));
                }
                _ => {}
            }
        }
    } else {
        // Fallback synthetic video + audio streams when ffprobe is unavailable or hasn't run yet
        next_ext_sub_idx = 2;
        streams.push(json!({
            "Type": "Video",
            "Index": 0,
            "Codec": if container == "mkv" { "hevc" } else { "h264" },
            "Width": item.video_width.unwrap_or(1920),
            "Height": item.video_height.unwrap_or(1080),
            "IsDefault": true,
            "IsExternal": false,
            "DisplayTitle": format!("{}p", item.video_height.unwrap_or(1080))
        }));
        streams.push(json!({
            "Type": "Audio",
            "Index": 1,
            "Codec": "aac",
            "Channels": 2,
            "SampleRate": 48000,
            "IsDefault": true,
            "IsExternal": false,
            "DisplayTitle": "AAC 2.0"
        }));
        default_audio_index = Some(1);
    }

    for sub in subtitles {
        let mut sub_url = format!(
            "/Videos/{}/{}/Subtitles/{}/Stream.{}",
            item.id, item.id, sub.stream_index, sub.codec
        );
        if let Some(t) = token {
            sub_url.push_str(&format!("?api_key={t}"));
        }
        streams.push(json!({
            "Type": "Subtitle",
            "Index": next_ext_sub_idx.max(sub.stream_index),
            "Codec": sub.codec,
            "Language": sub.language.clone().unwrap_or_else(|| "und".to_string()),
            "Title": sub.title.clone().unwrap_or_else(|| sub.file_name.clone()),
            "DisplayTitle": sub.title.clone().unwrap_or_else(|| sub.file_name.clone()),
            "IsExternal": true,
            "IsDefault": sub.is_default != 0,
            "DeliveryMethod": "External",
            "DeliveryUrl": sub_url,
            "SupportsExternalStream": true
        }));
        next_ext_sub_idx = next_ext_sub_idx.max(sub.stream_index) + 1;
    }

    normalize_media_streams(&mut streams);
    let runtime_ticks = duration_to_ticks(item.duration_ms);
    let est_bitrate = estimate_source_bitrate(item, probed);
    let mut map = Map::new();
    map.insert("Id".into(), json!(item.id));
    map.insert("Name".into(), json!(item.name));
    map.insert("Type".into(), json!("Default"));
    map.insert("Protocol".into(), json!("File"));
    map.insert("Path".into(), json!(item.virtual_path));
    map.insert("Container".into(), json!(container));
    map.insert("Size".into(), json!(item.file_size));
    map.insert("Bitrate".into(), json!(est_bitrate));
    if runtime_ticks > 0 {
        map.insert("RunTimeTicks".into(), json!(runtime_ticks));
    }
    if let Some(aidx) = default_audio_index {
        map.insert("DefaultAudioStreamIndex".into(), json!(aidx));
    }
    map.insert("SupportsDirectPlay".into(), json!(true));
    map.insert("SupportsDirectStream".into(), json!(true));
    map.insert("SupportsTranscoding".into(), json!(false));
    map.insert("SupportsProbing".into(), json!(true));
    map.insert("ReadAtNativeFramerate".into(), json!(false));
    map.insert("IgnoreDts".into(), json!(false));
    map.insert("IgnoreIndex".into(), json!(false));
    map.insert("GenPtsInput".into(), json!(false));
    map.insert("TranscodingSubProtocol".into(), json!("http"));
    map.insert("HasSegments".into(), json!(false));
    map.insert("IsRemote".into(), json!(false));
    map.insert("IsInfiniteStream".into(), json!(false));
    map.insert("RequiresOpening".into(), json!(false));
    map.insert("RequiresClosing".into(), json!(false));
    map.insert("RequiresLooping".into(), json!(false));
    map.insert("AddApiKeyToDirectStreamUrl".into(), json!(false));
    map.insert("DirectStreamUrl".into(), json!(direct_url));
    map.insert("MediaStreams".into(), json!(streams));
    map.insert("MediaAttachments".into(), json!([]));
    map.insert("Formats".into(), json!([]));
    map.insert("RequiredHttpHeaders".into(), json!({}));
    map.insert("ETag".into(), json!(item.id));
    Value::Object(map)
}

pub fn transcode_media_source_dto(
    item: &MediaItemRow,
    subtitles: &[MediaSubtitleRow],
    tc: &crate::quark::TranscodeStream,
    token: Option<&str>,
) -> Value {
    let source_id = format!("{}__tc_{}", item.id, tc.resolution);
    let is_hls = tc
        .url
        .split('?')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .ends_with(".m3u8");
    let container = if is_hls { "m3u8" } else { "mp4" };
    let mut direct_url = format!(
        "/Videos/{}/stream.{}?static=true&mediaSourceId={}",
        item.id, container, source_id
    );
    if let Some(t) = token {
        direct_url.push_str(&format!("&api_key={t}"));
    }

    let height = tc.height.unwrap_or(match tc.resolution.as_str() {
        "4k" => 2160,
        "2k" => 1440,
        "super" => 1080,
        "high" => 720,
        "normal" => 480,
        _ => 360,
    });
    let width = tc.width.unwrap_or(height * 16 / 9);

    let mut streams: Vec<Value> = Vec::new();
    streams.push(json!({
        "Type": "Video",
        "Index": 0,
        "Codec": "h264",
        "Width": width,
        "Height": height,
        "IsDefault": true,
        "IsExternal": false,
        "DisplayTitle": format!("{} ({})", tc.label, format!("{height}p"))
    }));

    for sub in subtitles {
        let mut sub_url = format!(
            "/Videos/{}/{}/Subtitles/{}/Stream.{}",
            item.id, source_id, sub.stream_index, sub.codec
        );
        if let Some(t) = token {
            sub_url.push_str(&format!("?api_key={t}"));
        }
        streams.push(json!({
            "Type": "Subtitle",
            "Index": sub.stream_index,
            "Codec": sub.codec,
            "Language": sub.language.clone().unwrap_or_else(|| "und".to_string()),
            "Title": sub.title.clone().unwrap_or_else(|| sub.file_name.clone()),
            "DisplayTitle": sub.title.clone().unwrap_or_else(|| sub.file_name.clone()),
            "IsExternal": true,
            "IsDefault": sub.is_default != 0,
            "DeliveryMethod": "External",
            "DeliveryUrl": sub_url,
            "SupportsExternalStream": true
        }));
    }

    normalize_media_streams(&mut streams);
    let runtime_ticks = duration_to_ticks(item.duration_ms);
    let tc_bitrate = estimate_quark_bitrate(tc, duration_to_secs(item.duration_ms));
    let mut map = Map::new();
    map.insert("Id".into(), json!(source_id));
    map.insert("Name".into(), json!(format!("转码 · {} - {}", tc.label, item.name)));
    map.insert("Type".into(), json!("Default"));
    map.insert("Protocol".into(), json!("File"));
    map.insert("Path".into(), json!(item.virtual_path));
    map.insert("Container".into(), json!(container));
    map.insert("Bitrate".into(), json!(tc_bitrate));
    if tc.size > 0 {
        map.insert("Size".into(), json!(tc.size));
    }
    if runtime_ticks > 0 {
        map.insert("RunTimeTicks".into(), json!(runtime_ticks));
    }
    map.insert("SupportsDirectPlay".into(), json!(true));
    map.insert("SupportsDirectStream".into(), json!(true));
    map.insert("SupportsTranscoding".into(), json!(false));
    map.insert("SupportsProbing".into(), json!(true));
    map.insert("ReadAtNativeFramerate".into(), json!(false));
    map.insert("IgnoreDts".into(), json!(false));
    map.insert("IgnoreIndex".into(), json!(false));
    map.insert("GenPtsInput".into(), json!(false));
    map.insert("TranscodingSubProtocol".into(), json!("http"));
    map.insert("HasSegments".into(), json!(false));
    map.insert("IsRemote".into(), json!(false));
    map.insert("IsInfiniteStream".into(), json!(false));
    map.insert("RequiresOpening".into(), json!(false));
    map.insert("RequiresClosing".into(), json!(false));
    map.insert("RequiresLooping".into(), json!(false));
    map.insert("AddApiKeyToDirectStreamUrl".into(), json!(false));
    map.insert("DirectStreamUrl".into(), json!(direct_url));
    map.insert("MediaStreams".into(), json!(streams));
    map.insert("MediaAttachments".into(), json!([]));
    map.insert("Formats".into(), json!([]));
    map.insert("RequiredHttpHeaders".into(), json!({}));
    map.insert("ETag".into(), json!(source_id));
    Value::Object(map)
}

pub fn audio_transcode_media_source_dto(
    item: &MediaItemRow,
    subtitles: &[MediaSubtitleRow],
    token: Option<&str>,
) -> Value {
    let source_id = format!("{}__aac", item.id);
    let container = "mkv";
    let mut direct_url = format!(
        "/Videos/{}/stream.{}?static=true&mediaSourceId={}",
        item.id, container, source_id
    );
    if let Some(t) = token {
        direct_url.push_str(&format!("&api_key={t}"));
    }

    let mut streams: Vec<Value> = Vec::new();
    streams.push(json!({
        "Type": "Video",
        "Index": 0,
        "Codec": if item.container.as_deref() == Some("mkv") { "hevc" } else { "h264" },
        "Width": item.video_width.unwrap_or(1920),
        "Height": item.video_height.unwrap_or(1080),
        "IsDefault": true,
        "IsExternal": false,
        "DisplayTitle": format!("{}p (视频直拷)", item.video_height.unwrap_or(1080))
    }));
    streams.push(json!({
        "Type": "Audio",
        "Index": 1,
        "Codec": "aac",
        "Channels": 2,
        "SampleRate": 48000,
        "IsDefault": true,
        "IsExternal": false,
        "DisplayTitle": "AAC 2.0 (服务端转码)"
    }));

    for sub in subtitles {
        let mut sub_url = format!(
            "/Videos/{}/{}/Subtitles/{}/Stream.{}",
            item.id, source_id, sub.stream_index, sub.codec
        );
        if let Some(t) = token {
            sub_url.push_str(&format!("?api_key={t}"));
        }
        streams.push(json!({
            "Type": "Subtitle",
            "Index": sub.stream_index,
            "Codec": sub.codec,
            "Language": sub.language.clone().unwrap_or_else(|| "und".to_string()),
            "Title": sub.title.clone().unwrap_or_else(|| sub.file_name.clone()),
            "DisplayTitle": sub.title.clone().unwrap_or_else(|| sub.file_name.clone()),
            "IsExternal": true,
            "IsDefault": sub.is_default != 0,
            "DeliveryMethod": "External",
            "DeliveryUrl": sub_url,
            "SupportsExternalStream": true
        }));
    }

    normalize_media_streams(&mut streams);
    let runtime_ticks = duration_to_ticks(item.duration_ms);
    let est_bitrate = estimate_source_bitrate(item, None);
    let mut map = Map::new();
    map.insert("Id".into(), json!(source_id));
    map.insert("Name".into(), json!(format!("原画 · AAC 兼容 - {}", item.name)));
    map.insert("Type".into(), json!("Default"));
    map.insert("Protocol".into(), json!("File"));
    map.insert("Path".into(), json!(item.virtual_path));
    map.insert("Container".into(), json!(container));
    map.insert("Bitrate".into(), json!(est_bitrate));
    if item.file_size > 0 {
        map.insert("Size".into(), json!(item.file_size));
    }
    if runtime_ticks > 0 {
        map.insert("RunTimeTicks".into(), json!(runtime_ticks));
    }
    map.insert("SupportsDirectPlay".into(), json!(true));
    map.insert("SupportsDirectStream".into(), json!(true));
    map.insert("SupportsTranscoding".into(), json!(false));
    map.insert("SupportsProbing".into(), json!(true));
    map.insert("ReadAtNativeFramerate".into(), json!(false));
    map.insert("IgnoreDts".into(), json!(false));
    map.insert("IgnoreIndex".into(), json!(false));
    map.insert("GenPtsInput".into(), json!(false));
    map.insert("TranscodingSubProtocol".into(), json!("http"));
    map.insert("HasSegments".into(), json!(false));
    map.insert("IsRemote".into(), json!(false));
    map.insert("IsInfiniteStream".into(), json!(false));
    map.insert("RequiresOpening".into(), json!(false));
    map.insert("RequiresClosing".into(), json!(false));
    map.insert("RequiresLooping".into(), json!(false));
    map.insert("AddApiKeyToDirectStreamUrl".into(), json!(false));
    map.insert("DirectStreamUrl".into(), json!(direct_url));
    map.insert("MediaStreams".into(), json!(streams));
    map.insert("MediaAttachments".into(), json!([]));
    map.insert("Formats".into(), json!([]));
    map.insert("RequiredHttpHeaders".into(), json!({}));
    map.insert("ETag".into(), json!(source_id));
    Value::Object(map)
}

#[allow(clippy::too_many_arguments)]
pub fn item_dto(
    item: &MediaItemRow,
    server_id: &str,
    ud: Option<&UserDataRow>,
    series_name: Option<&str>,
    season_name: Option<&str>,
    subtitles: Option<&[MediaSubtitleRow]>,
    token: Option<&str>,
    child_count: Option<i64>,
    unplayed_count: Option<i64>,
) -> Value {
    let is_folder = matches!(item.item_type.as_str(), "Folder" | "Series" | "Season");
    let mut map = Map::new();
    map.insert("Id".into(), json!(item.id));
    map.insert("Name".into(), json!(item.name));
    map.insert("SortName".into(), json!(item.sort_name));
    map.insert("ServerId".into(), json!(server_id));
    map.insert("Type".into(), json!(item.item_type));
    map.insert("IsFolder".into(), json!(is_folder));
    map.insert("Path".into(), json!(item.virtual_path));
    map.insert("LocationType".into(), json!("FileSystem"));
    map.insert("DateCreated".into(), json!(unix_to_rfc3339(item.created_at)));

    if let Some(pid) = &item.parent_id {
        map.insert("ParentId".into(), json!(pid));
    }
    if let Some(orig) = &item.original_title {
        map.insert("OriginalTitle".into(), json!(orig));
    }
    if let Some(ov) = &item.overview {
        map.insert("Overview".into(), json!(ov));
    }
    if let Some(y) = item.year {
        map.insert("ProductionYear".into(), json!(y));
    }
    if let Some(pd) = item.premiere_date.as_deref().and_then(normalize_jellyfin_date) {
        map.insert("PremiereDate".into(), json!(pd));
    }
    if !is_folder {
        map.insert("MediaType".into(), json!("Video"));
        map.insert("VideoType".into(), json!("VideoFile"));
        if let Some(c) = &item.container {
            map.insert("Container".into(), json!(c));
        }
        if item.duration_ms > 0 {
            map.insert("RunTimeTicks".into(), json!(duration_to_ticks(item.duration_ms)));
        }
        map.insert("CanDownload".into(), json!(true));
        map.insert("CanDelete".into(), json!(false));
    }

    if item.item_type == "Episode" {
        if let Some(sn) = item.season_number {
            map.insert("ParentIndexNumber".into(), json!(sn));
        }
        if let Some(en) = item.episode_number {
            map.insert("IndexNumber".into(), json!(en));
        }
        if let Some(ee) = item.episode_end_number {
            map.insert("IndexNumberEnd".into(), json!(ee));
        }
        if let Some(sid) = &item.series_id {
            map.insert("SeriesId".into(), json!(sid));
        }
        if let Some(seid) = &item.season_id {
            map.insert("SeasonId".into(), json!(seid));
        }
        if let Some(sname) = series_name {
            map.insert("SeriesName".into(), json!(sname));
        }
        if let Some(sename) = season_name {
            map.insert("SeasonName".into(), json!(sename));
        }
    } else if item.item_type == "Season" {
        if let Some(sn) = item.season_number {
            map.insert("IndexNumber".into(), json!(sn));
        }
        if let Some(sid) = &item.series_id {
            map.insert("SeriesId".into(), json!(sid));
        }
        if let Some(sname) = series_name {
            map.insert("SeriesName".into(), json!(sname));
        }
    }

    if let Some(cc) = child_count {
        map.insert("ChildCount".into(), json!(cc));
        map.insert("RecursiveItemCount".into(), json!(cc));
    }

    let mut image_tags = Map::new();
    if item.poster_source.is_some() {
        image_tags.insert("Primary".into(), json!(format!("p-{}", item.updated_at)));
    }
    map.insert("ImageTags".into(), Value::Object(image_tags));

    let backdrop_tags: Vec<Value> = if item.backdrop_source.is_some() {
        vec![json!(format!("b-{}", item.updated_at))]
    } else {
        vec![]
    };
    map.insert("BackdropImageTags".into(), Value::Array(backdrop_tags));

    let mut provider_ids = Map::new();
    if let Some(t) = &item.tmdb_id {
        provider_ids.insert("Tmdb".into(), json!(t));
    }
    if let Some(i) = &item.imdb_id {
        provider_ids.insert("Imdb".into(), json!(i));
    }
    map.insert("ProviderIds".into(), Value::Object(provider_ids));

    map.insert("UserData".into(), user_data_dto(ud, unplayed_count, &item.id));

    if !is_folder {
        let subs = subtitles.unwrap_or(&[]);
        let ms = media_source_dto(item, subs, token);
        if let Some(mstreams) = ms.get("MediaStreams") {
            map.insert("MediaStreams".into(), mstreams.clone());
        }
        map.insert("MediaSources".into(), json!([ms]));
    }

    Value::Object(map)
}
