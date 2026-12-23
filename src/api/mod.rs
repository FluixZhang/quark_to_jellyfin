pub mod auth;
pub mod dto;
pub mod images;
pub mod items;
pub mod playback;
pub mod system;

use std::sync::Arc;

use axum::routing::{delete, get, post};
use axum::Router;

use crate::state::AppState;

/// Canonical lowercase Jellyfin/Emby routes.
/// Incoming non-`/admin` request paths are lowercased by `LowercaseJellyfinService` before routing.
pub fn jellyfin_routes() -> Router<Arc<AppState>> {
    Router::new()
        // System & public
        .route("/system/info/public", get(system::info_public))
        .route("/system/info", get(system::info))
        .route("/system/info/storage", get(system::storage_info))
        .route("/system/ping", get(system::ping).post(system::ping))
        .route("/getutctime", get(system::utc_time))
        .route("/system/endpoint", get(system::endpoint))
        .route("/branding/configuration", get(system::branding))
        .route("/branding/css", get(system::branding_css))
        .route("/branding/css.css", get(system::branding_css))
        .route("/quickconnect/enabled", get(system::quick_connect_enabled))
        .route("/localization/options", get(system::empty_array))
        .route("/localization/countries", get(system::empty_array))
        .route("/localization/cultures", get(system::empty_array))
        .route("/localization/parentalratings", get(system::empty_array))
        .route(
            "/displaypreferences/{id}",
            get(system::display_prefs).post(system::ok_empty),
        )
        // Auth & Users
        .route("/users", get(auth::get_users))
        .route("/users/public", get(auth::public_users))
        .route("/users/authenticatebyname", post(auth::authenticate_by_name))
        .route("/users/me", get(auth::get_me))
        .route("/users/configuration", post(system::ok_empty))
        .route("/users/{user_id}", get(auth::get_user))
        .route("/users/{user_id}/configuration", post(system::ok_empty))
        .route("/users/{user_id}/views", get(items::user_views))
        .route("/userviews", get(items::user_views_no_id))
        .route("/library/mediafolders", get(items::user_views_no_id))
        .route("/users/{user_id}/groupingoptions", get(system::empty_array))
        .route("/userviews/groupingoptions", get(system::empty_array))
        // Items & Browsing
        .route("/users/{user_id}/items", get(items::user_items))
        .route("/items", get(items::items_no_user))
        .route("/items/root", get(items::root_folder))
        .route("/users/{user_id}/items/latest", get(items::latest_items))
        .route("/items/latest", get(items::latest_items_no_user))
        .route("/items/suggestions", get(items::items_suggestions))
        .route(
            "/users/{user_id}/items/suggestions",
            get(items::items_suggestions_for_user),
        )
        .route("/users/{user_id}/items/resume", get(items::resume_items))
        .route("/useritems/resume", get(items::resume_items_no_user))
        .route("/users/{user_id}/items/{item_id}", get(items::get_item_for_user))
        .route("/items/{item_id}", get(items::get_item))
        .route(
            "/users/{user_id}/items/{item_id}/specialfeatures",
            get(system::empty_array),
        )
        .route("/items/{item_id}/specialfeatures", get(system::empty_array))
        .route("/items/{item_id}/localtrailers", get(system::empty_array))
        .route("/items/{item_id}/ancestors", get(system::empty_array))
        .route("/items/{item_id}/intros", get(items::empty_query_result))
        .route("/items/{item_id}/collections", get(items::empty_query_result))
        .route("/items/{item_id}/similar", get(items::empty_query_result))
        .route("/movies/{item_id}/similar", get(items::empty_query_result))
        .route("/shows/{item_id}/similar", get(items::empty_query_result))
        .route("/trailers/{item_id}/similar", get(items::empty_query_result))
        .route("/albums/{item_id}/similar", get(items::empty_query_result))
        .route("/artists/{item_id}/similar", get(items::empty_query_result))
        .route("/movies/recommendations", get(system::empty_array))
        .route("/items/{item_id}/thememedia", get(items::empty_theme_media))
        .route("/items/{item_id}/themesongs", get(items::empty_theme_media_single))
        .route("/items/{item_id}/themevideos", get(items::empty_theme_media_single))
        .route("/mediasegments/{item_id}", get(items::empty_query_result))
        .route("/items/counts", get(items::item_counts))
        .route("/items/filters", get(items::empty_filters))
        .route("/items/filters2", get(items::empty_filters2))
        .route("/search/hints", get(items::search_hints))
        .route("/genres", get(items::empty_query_result))
        .route("/studios", get(items::empty_query_result))
        .route("/persons", get(items::empty_query_result))
        // TV Shows
        .route("/shows/{series_id}/seasons", get(items::show_seasons))
        .route("/shows/{series_id}/episodes", get(items::show_episodes))
        .route("/shows/nextup", get(items::next_up))
        .route("/shows/upcoming", get(items::empty_query_result))
        // Playback & Streaming
        .route("/playback/bitratetest", get(system::bitrate_test))
        .route(
            "/items/{item_id}/playbackinfo",
            get(playback::playback_info).post(playback::playback_info),
        )
        .route(
            "/videos/{item_id}/stream",
            get(playback::stream_video).head(playback::stream_video_head),
        )
        .route(
            "/videos/{item_id}/stream.{container}",
            get(playback::stream_video_container).head(playback::stream_video_container_head),
        )
        .route(
            "/videos/{item_id}/{source_id}/stream",
            get(playback::stream_video_source).head(playback::stream_video_source_head),
        )
        .route(
            "/videos/{item_id}/{source_id}/stream.{container}",
            get(playback::stream_video_source_container)
                .head(playback::stream_video_source_container_head),
        )
        .route(
            "/videos/{item_id}/original",
            get(playback::stream_video).head(playback::stream_video_head),
        )
        .route(
            "/videos/{item_id}/original.{container}",
            get(playback::stream_video_container).head(playback::stream_video_container_head),
        )
        .route(
            "/videos/{item_id}/{source_id}/original",
            get(playback::stream_video_source).head(playback::stream_video_source_head),
        )
        .route(
            "/videos/{item_id}/{source_id}/original.{container}",
            get(playback::stream_video_source_container)
                .head(playback::stream_video_source_container_head),
        )
        .route(
            "/videos/{item_id}/tc_seg/{resolution}",
            get(playback::stream_transcode_segment).head(playback::stream_transcode_segment_head),
        )
        .route(
            "/videos/{item_id}/tc_hls/{resolution}",
            get(playback::stream_quark_hls_master).head(playback::stream_quark_hls_master_head),
        )
        .route(
            "/videos/{item_id}/master.m3u8",
            get(playback::stream_local_hls_master).head(playback::stream_local_hls_master_head),
        )
        .route(
            "/videos/{item_id}/main.m3u8",
            get(playback::stream_local_hls_media).head(playback::stream_local_hls_media_head),
        )
        .route(
            "/videos/{item_id}/hls_seg/{segment}",
            get(playback::stream_local_hls_segment).head(playback::stream_local_hls_segment_head),
        )
        .route("/videos/activeencodings", delete(playback::stop_active_encodings))
        .route(
            "/videos/{item_id}/subtitles/{index}/stream.{format}",
            get(playback::stream_subtitle_no_source).head(playback::stream_subtitle_no_source_head),
        )
        .route(
            "/videos/{item_id}/{source_id}/subtitles/{index}/stream.{format}",
            get(playback::stream_subtitle).head(playback::stream_subtitle_head),
        )
        .route(
            "/videos/{item_id}/{source_id}/subtitles/{index}/{ticks}/stream.{format}",
            get(playback::stream_subtitle_ticks).head(playback::stream_subtitle_ticks_head),
        )
        .route(
            "/items/{item_id}/download",
            get(playback::stream_video).head(playback::stream_video_head),
        )
        .route(
            "/items/{item_id}/file",
            get(playback::stream_video).head(playback::stream_video_head),
        )
        // Sessions & Progress
        .route("/sessions", get(auth::get_sessions))
        .route("/sessions/capabilities", post(system::ok_empty))
        .route("/sessions/capabilities/full", post(system::ok_empty))
        .route("/sessions/playing", post(playback::playing_start))
        .route("/sessions/playing/ping", post(system::ok_empty))
        .route("/sessions/playing/progress", post(playback::playing_progress))
        .route("/sessions/playing/stopped", post(playback::playing_stopped))
        .route("/sessions/viewing", post(system::ok_empty))
        .route("/sessions/logout", post(system::ok_empty))
        // UserData (Played / Favorite / Direct UserData)
        .route(
            "/useritems/{item_id}/userdata",
            get(playback::get_item_user_data).post(playback::update_item_user_data),
        )
        .route(
            "/useritems/{item_id}/rating",
            post(playback::get_item_user_data).delete(playback::get_item_user_data),
        )
        .route(
            "/users/{user_id}/playeditems/{item_id}",
            post(playback::mark_played).delete(playback::mark_unplayed),
        )
        .route(
            "/userplayeditems/{item_id}",
            post(playback::mark_played_no_user).delete(playback::mark_unplayed_no_user),
        )
        .route(
            "/users/{user_id}/favoriteitems/{item_id}",
            post(playback::mark_favorite).delete(playback::unmark_favorite),
        )
        .route(
            "/userfavoriteitems/{item_id}",
            post(playback::mark_favorite_no_user).delete(playback::unmark_favorite_no_user),
        )
        // Images
        .route(
            "/items/{item_id}/images/{image_type}",
            get(images::get_image).head(images::get_image_head),
        )
        .route(
            "/items/{item_id}/images/{image_type}/{index}",
            get(images::get_image_indexed).head(images::get_image_indexed_head),
        )
        // Jellyfin-compatible Library refresh endpoints
        .route("/library/refresh", post(crate::admin::jellyfin_library_refresh))
        .route("/library/media/updated", post(crate::admin::jellyfin_media_updated))
}
