pub mod auth;
pub mod dto;
pub mod images;
pub mod items;
pub mod playback;
pub mod system;

use std::sync::Arc;

use axum::routing::{get, post};
use axum::Router;

use crate::state::AppState;

pub fn jellyfin_routes() -> Router<Arc<AppState>> {
    Router::new()
        // System & public
        .route("/System/Info/Public", get(system::info_public))
        .route("/system/info/public", get(system::info_public))
        .route("/System/Info", get(system::info))
        .route("/system/info", get(system::info))
        .route("/System/Ping", get(system::ping).post(system::ping))
        .route("/system/ping", get(system::ping).post(system::ping))
        .route("/GetUtcTime", get(system::utc_time))
        .route("/System/Endpoint", get(system::endpoint))
        .route("/Branding/Configuration", get(system::branding))
        .route("/branding/configuration", get(system::branding))
        .route("/QuickConnect/Enabled", get(system::quick_connect_enabled))
        .route("/quickconnect/enabled", get(system::quick_connect_enabled))
        .route("/Localization/Options", get(system::empty_array))
        .route("/DisplayPreferences/{id}", get(system::display_prefs).post(system::ok_empty))
        // Auth & Users
        .route("/Users/Public", get(auth::public_users))
        .route("/users/public", get(auth::public_users))
        .route("/Users/AuthenticateByName", post(auth::authenticate_by_name))
        .route("/Users/authenticatebyname", post(auth::authenticate_by_name))
        .route("/users/authenticatebyname", post(auth::authenticate_by_name))
        .route("/Users/Me", get(auth::get_me))
        .route("/users/me", get(auth::get_me))
        .route("/Users/{user_id}", get(auth::get_user))
        .route("/users/{user_id}", get(auth::get_user))
        .route("/Users/{user_id}/Views", get(items::user_views))
        .route("/users/{user_id}/views", get(items::user_views))
        .route("/UserViews", get(items::user_views_no_id))
        .route("/userviews", get(items::user_views_no_id))
        .route("/Users/{user_id}/GroupingOptions", get(system::empty_array))
        // Items & Browsing
        .route("/Users/{user_id}/Items", get(items::user_items))
        .route("/users/{user_id}/items", get(items::user_items))
        .route("/Items", get(items::items_no_user))
        .route("/items", get(items::items_no_user))
        .route("/Users/{user_id}/Items/Latest", get(items::latest_items))
        .route("/users/{user_id}/items/latest", get(items::latest_items))
        .route("/Items/Latest", get(items::latest_items_no_user))
        .route("/items/latest", get(items::latest_items_no_user))
        .route("/Items/Suggestions", get(items::items_suggestions))
        .route("/items/suggestions", get(items::items_suggestions))
        .route("/Users/{user_id}/Items/Suggestions", get(items::items_suggestions_for_user))
        .route("/users/{user_id}/items/suggestions", get(items::items_suggestions_for_user))
        .route("/Users/{user_id}/Items/Resume", get(items::resume_items))
        .route("/users/{user_id}/items/resume", get(items::resume_items))
        .route("/UserItems/Resume", get(items::resume_items_no_user))
        .route("/useritems/resume", get(items::resume_items_no_user))
        .route("/Users/{user_id}/Items/{item_id}", get(items::get_item_for_user))
        .route("/users/{user_id}/items/{item_id}", get(items::get_item_for_user))
        .route("/Items/{item_id}", get(items::get_item))
        .route("/items/{item_id}", get(items::get_item))
        .route("/Users/{user_id}/Items/{item_id}/SpecialFeatures", get(system::empty_array))
        .route("/Items/{item_id}/Similar", get(items::empty_query_result))
        .route("/Items/{item_id}/ThemeMedia", get(items::empty_theme_media))
        .route("/MediaSegments/{item_id}", get(items::empty_query_result))
        .route("/mediasegments/{item_id}", get(items::empty_query_result))
        .route("/Items/Counts", get(items::item_counts))
        .route("/Items/Filters", get(items::empty_filters))
        .route("/Items/Filters2", get(items::empty_filters))
        .route("/Search/Hints", get(items::search_hints))
        .route("/search/hints", get(items::search_hints))
        .route("/Genres", get(items::empty_query_result))
        .route("/Studios", get(items::empty_query_result))
        .route("/Persons", get(items::empty_query_result))
        // TV Shows
        .route("/Shows/{series_id}/Seasons", get(items::show_seasons))
        .route("/shows/{series_id}/seasons", get(items::show_seasons))
        .route("/Shows/{series_id}/Episodes", get(items::show_episodes))
        .route("/shows/{series_id}/episodes", get(items::show_episodes))
        .route("/Shows/NextUp", get(items::next_up))
        .route("/shows/nextup", get(items::next_up))
        // Playback & Streaming
        .route(
            "/Items/{item_id}/PlaybackInfo",
            get(playback::playback_info).post(playback::playback_info),
        )
        .route(
            "/items/{item_id}/playbackinfo",
            get(playback::playback_info).post(playback::playback_info),
        )
        .route(
            "/Videos/{item_id}/stream",
            get(playback::stream_video).head(playback::stream_video_head),
        )
        .route(
            "/videos/{item_id}/stream",
            get(playback::stream_video).head(playback::stream_video_head),
        )
        .route(
            "/Videos/{item_id}/stream.{container}",
            get(playback::stream_video_container).head(playback::stream_video_container_head),
        )
        .route(
            "/videos/{item_id}/stream.{container}",
            get(playback::stream_video_container).head(playback::stream_video_container_head),
        )
        .route(
            "/Videos/{item_id}/{source_id}/stream",
            get(playback::stream_video_source).head(playback::stream_video_source_head),
        )
        .route(
            "/videos/{item_id}/{source_id}/stream",
            get(playback::stream_video_source).head(playback::stream_video_source_head),
        )
        .route(
            "/Videos/{item_id}/{source_id}/stream.{container}",
            get(playback::stream_video_source_container)
                .head(playback::stream_video_source_container_head),
        )
        .route(
            "/videos/{item_id}/{source_id}/stream.{container}",
            get(playback::stream_video_source_container)
                .head(playback::stream_video_source_container_head),
        )
        .route(
            "/Videos/{item_id}/original",
            get(playback::stream_video).head(playback::stream_video_head),
        )
        .route(
            "/videos/{item_id}/original",
            get(playback::stream_video).head(playback::stream_video_head),
        )
        .route(
            "/Videos/{item_id}/original.{container}",
            get(playback::stream_video_container).head(playback::stream_video_container_head),
        )
        .route(
            "/videos/{item_id}/original.{container}",
            get(playback::stream_video_container).head(playback::stream_video_container_head),
        )
        .route(
            "/Videos/{item_id}/{source_id}/original",
            get(playback::stream_video_source).head(playback::stream_video_source_head),
        )
        .route(
            "/videos/{item_id}/{source_id}/original",
            get(playback::stream_video_source).head(playback::stream_video_source_head),
        )
        .route(
            "/Videos/{item_id}/{source_id}/original.{container}",
            get(playback::stream_video_source_container)
                .head(playback::stream_video_source_container_head),
        )
        .route(
            "/videos/{item_id}/{source_id}/original.{container}",
            get(playback::stream_video_source_container)
                .head(playback::stream_video_source_container_head),
        )
        .route(
            "/Videos/{item_id}/tc_seg/{resolution}",
            get(playback::stream_transcode_segment).head(playback::stream_transcode_segment_head),
        )
        .route(
            "/videos/{item_id}/tc_seg/{resolution}",
            get(playback::stream_transcode_segment).head(playback::stream_transcode_segment_head),
        )
        .route(
            "/Videos/{item_id}/Subtitles/{index}/Stream.{format}",
            get(playback::stream_subtitle_no_source).head(playback::stream_subtitle_no_source_head),
        )
        .route(
            "/videos/{item_id}/Subtitles/{index}/Stream.{format}",
            get(playback::stream_subtitle_no_source).head(playback::stream_subtitle_no_source_head),
        )
        .route(
            "/Videos/{item_id}/{source_id}/Subtitles/{index}/Stream.{format}",
            get(playback::stream_subtitle).head(playback::stream_subtitle_head),
        )
        .route(
            "/videos/{item_id}/{source_id}/Subtitles/{index}/Stream.{format}",
            get(playback::stream_subtitle).head(playback::stream_subtitle_head),
        )
        .route(
            "/Videos/{item_id}/{source_id}/Subtitles/{index}/{ticks}/Stream.{format}",
            get(playback::stream_subtitle_ticks).head(playback::stream_subtitle_ticks_head),
        )
        .route(
            "/videos/{item_id}/{source_id}/Subtitles/{index}/{ticks}/Stream.{format}",
            get(playback::stream_subtitle_ticks).head(playback::stream_subtitle_ticks_head),
        )
        .route(
            "/Items/{item_id}/Download",
            get(playback::stream_video).head(playback::stream_video_head),
        )
        .route(
            "/items/{item_id}/download",
            get(playback::stream_video).head(playback::stream_video_head),
        )
        // Sessions & Progress
        .route("/Sessions/Capabilities", post(system::ok_empty))
        .route("/Sessions/Capabilities/Full", post(system::ok_empty))
        .route("/Sessions/Playing", post(playback::playing_start))
        .route("/Sessions/Playing/Progress", post(playback::playing_progress))
        .route("/Sessions/Playing/Stopped", post(playback::playing_stopped))
        .route("/Sessions/Logout", post(system::ok_empty))
        // UserData (Played / Favorite)
        .route(
            "/Users/{user_id}/PlayedItems/{item_id}",
            post(playback::mark_played).delete(playback::mark_unplayed),
        )
        .route(
            "/UserPlayedItems/{item_id}",
            post(playback::mark_played_no_user).delete(playback::mark_unplayed_no_user),
        )
        .route(
            "/Users/{user_id}/FavoriteItems/{item_id}",
            post(playback::mark_favorite).delete(playback::unmark_favorite),
        )
        .route(
            "/UserFavoriteItems/{item_id}",
            post(playback::mark_favorite_no_user).delete(playback::unmark_favorite_no_user),
        )
        // Images
        .route(
            "/Items/{item_id}/Images/{image_type}",
            get(images::get_image).head(images::get_image_head),
        )
        .route(
            "/items/{item_id}/Images/{image_type}",
            get(images::get_image).head(images::get_image_head),
        )
        .route(
            "/items/{item_id}/images/{image_type}",
            get(images::get_image).head(images::get_image_head),
        )
        .route(
            "/Items/{item_id}/Images/{image_type}/{index}",
            get(images::get_image_indexed).head(images::get_image_indexed_head),
        )
        .route(
            "/items/{item_id}/Images/{image_type}/{index}",
            get(images::get_image_indexed).head(images::get_image_indexed_head),
        )
        .route(
            "/items/{item_id}/images/{image_type}/{index}",
            get(images::get_image_indexed).head(images::get_image_indexed_head),
        )
        // Jellyfin-compatible Library refresh endpoints
        .route("/Library/Refresh", post(crate::admin::jellyfin_library_refresh))
        .route("/Library/Media/Updated", post(crate::admin::jellyfin_media_updated))
}
