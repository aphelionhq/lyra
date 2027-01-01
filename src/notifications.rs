//! Desktop notification on song change.
use tauri::{AppHandle, Manager};
use tauri_plugin_notification::NotificationExt;

use crate::{
    player::{PlayerState, VideoDetails, VideoState},
    state::AppState,
};

fn song_to_notify<'a>(state: &'a PlayerState, last_id: &str) -> Option<&'a VideoDetails> {
    let song = state.video_details.as_ref()?;
    (state.has_full_metadata
        && state.track_state == VideoState::Playing
        && !state.ad_playing
        && !song.id.is_empty()
        && song.id != last_id
        && !song.title.trim().is_empty()
        && !song.author.trim().is_empty())
    .then_some(song)
}

pub fn start(app: &AppHandle) {
    let state = app.state::<AppState>();
    let mut config = state.config.subscribe();
    let mut player = state.player.subscribe();
    let mut last_id = {
        let cfg = config.borrow_and_update();
        if cfg.playback.continue_where_you_left_off {
            url::Url::parse(&cfg.state.last_url)
                .ok()
                .filter(|url| url.scheme() == "https" && url.host_str() == Some("music.youtube.com") && url.path() == "/watch")
                .and_then(|url| url.query_pairs().find(|(key, _)| key == "v").map(|(_, id)| id.into_owned()))
                .unwrap_or_else(|| cfg.state.last_video_id.clone())
        } else {
            String::new()
        }
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut enabled = config.borrow().general.show_notification_on_song_change;
        loop {
            tokio::select! {
                biased;
                changed = config.changed() => {
                    if changed.is_err() { return; }
                    let next = config.borrow_and_update().general.show_notification_on_song_change;
                    if !enabled && next {
                        let current = player.borrow_and_update();
                        if let Some(song) = current.video_details.as_ref() { last_id.clone_from(&song.id); }
                    }
                    enabled = next;
                }
                changed = player.changed(), if enabled => {
                    if changed.is_err() { return; }
                    let current = player.borrow_and_update().clone();
                    if let Some(song) = song_to_notify(&current, &last_id) {
                        last_id.clone_from(&song.id);
                        if let Err(error) = app.notification().builder().title(&song.title).body(&song.author).silent().show() {
                            log::warn!("Song notification failed: {error}");
                        }
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notifies_only_new_complete_playing_songs() {
        let mut state = PlayerState {
            video_details: Some(VideoDetails { id: "track".into(), title: "Title".into(), author: "Artist".into(), ..Default::default() }),
            track_state: VideoState::Playing,
            ..Default::default()
        };
        assert!(song_to_notify(&state, "").is_none());
        state.has_full_metadata = true;
        assert!(song_to_notify(&state, "track").is_none());
        assert!(song_to_notify(&state, "different").is_some());
        state.ad_playing = true;
        assert!(song_to_notify(&state, "different").is_none());
        state.ad_playing = false;
        state.track_state = VideoState::Paused;
        assert!(song_to_notify(&state, "different").is_none());
    }
}
