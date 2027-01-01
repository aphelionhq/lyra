//! Player state as the rest of the app sees it, and the mapping from YouTube Music's own shapes.
use serde::{Serialize, Serializer};

macro_rules! numeric_enum {
    ($name:ident { $($variant:ident = $value:expr),* $(,)? }) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        #[repr(i8)]
        pub enum $name { #[default] Unknown = -1, $($variant = $value),* }
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> { s.serialize_i8(*self as i8) }
        }
    };
}
numeric_enum!(VideoState { Paused = 0, Playing = 1, Buffering = 2 });
numeric_enum!(RepeatMode { None = 0, All = 1, One = 2 });
numeric_enum!(LikeStatus { Dislike = 0, Indifferent = 1, Like = 2 });
numeric_enum!(VideoType { MusicAudio = 0, MusicVideo = 1, MusicUploaded = 2, PodcastEpisode = 3 });

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Thumbnail {
    pub url: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoDetails {
    pub author: String,
    pub channel_id: String,
    pub title: String,
    pub album: Option<String>,
    pub album_id: Option<String>,
    pub like_status: LikeStatus,
    pub thumbnails: Vec<Thumbnail>,
    pub duration_seconds: u32,
    pub id: String,
    pub is_live: bool,
    pub video_type: VideoType,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueItem {
    pub thumbnails: Vec<Thumbnail>,
    pub title: String,
    pub author: String,
    pub duration: String,
    pub selected: bool,
    pub video_id: String,
    pub counterparts: Option<Vec<QueueItem>>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Queue {
    pub autoplay: bool,
    pub items: Vec<Option<QueueItem>>,
    pub automix_items: Vec<Option<QueueItem>>,
    pub is_generating: bool,
    pub is_infinite: bool,
    pub repeat_mode: RepeatMode,
    /// -1 when nothing is selected.
    pub selected_item_index: i32,
    pub shuffle_enabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerState {
    pub video_details: Option<VideoDetails>,
    pub playlist_id: Option<String>,
    pub track_state: VideoState,
    pub queue: Option<Queue>,
    pub video_progress: f64,
    pub volume: u8,
    pub muted: bool,
    pub ad_playing: bool,
    pub has_full_metadata: bool,
}

use serde_json::Value;

pub(crate) fn text(value: &Value, max: usize) -> Option<&str> {
    value.as_str().filter(|s| s.len() <= max && !s.contains('\0'))
}

pub(crate) fn id(value: &Value) -> Option<&str> {
    text(value, 256).filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
}

pub(crate) fn video_state(value: &Value) -> Option<VideoState> {
    Some(match value.as_i64()? {
        1 => VideoState::Playing,
        2 => VideoState::Paused,
        3 => VideoState::Buffering,
        _ => VideoState::Unknown,
    })
}

fn like_status(value: &Value) -> LikeStatus {
    match value.as_str() {
        Some("LIKE") => LikeStatus::Like,
        Some("DISLIKE") => LikeStatus::Dislike,
        Some("INDIFFERENT") => LikeStatus::Indifferent,
        _ => LikeStatus::Unknown,
    }
}

fn thumbnails(value: &Value) -> Vec<Thumbnail> {
    value["thumbnail"]["thumbnails"]
        .as_array()
        .into_iter()
        .flatten()
        .take(32)
        .filter_map(|thumbnail| {
            let url = text(&thumbnail["url"], 256 * 1024)?;
            if !(url.starts_with("https://")
                || matches!(
                    url.split_once(',').map(|(kind, _)| kind),
                    Some("data:image/jpeg;base64" | "data:image/png;base64" | "data:image/webp;base64")
                ))
            {
                return None;
            }
            Some(Thumbnail {
                url: url.into(),
                width: thumbnail["width"].as_u64().and_then(|n| n.try_into().ok()).unwrap_or_default(),
                height: thumbnail["height"].as_u64().and_then(|n| n.try_into().ok()).unwrap_or_default(),
            })
        })
        .collect()
}

fn runs(value: &Value) -> String {
    value["runs"].as_array().into_iter().flatten().take(64).filter_map(|run| text(&run["text"], 4096)).collect()
}

fn queue_renderer(value: &Value, counterparts: Option<Vec<QueueItem>>) -> Option<QueueItem> {
    Some(QueueItem {
        thumbnails: thumbnails(value),
        title: runs(&value["title"]),
        author: runs(&value["shortBylineText"]),
        duration: runs(&value["lengthText"]),
        selected: value["selected"].as_bool().unwrap_or(false),
        video_id: id(&value["videoId"])?.into(),
        counterparts,
    })
}

fn queue_item(value: &Value) -> Option<QueueItem> {
    if value["playlistPanelVideoRenderer"].is_object() {
        return queue_renderer(&value["playlistPanelVideoRenderer"], None);
    }
    let wrapper = &value["playlistPanelVideoWrapperRenderer"];
    let counterparts = wrapper["counterpart"].as_array().map(|items| {
        items.iter().take(32).filter_map(|item| queue_renderer(&item["counterpartRenderer"]["playlistPanelVideoRenderer"], None)).collect()
    });
    queue_renderer(&wrapper["primaryRenderer"]["playlistPanelVideoRenderer"], counterparts)
}

pub(crate) fn queue(value: &Value) -> Option<Queue> {
    value.as_object()?;
    let items = |key: &str| value[key].as_array().into_iter().flatten().take(2048).map(queue_item).collect::<Vec<_>>();
    let flag = |key: &str| value[key].as_bool().unwrap_or(false);
    let main = items("items");
    let selected_item_index = main.iter().position(|item| item.as_ref().is_some_and(|item| item.selected)).map_or(-1, |index| index as i32);
    Some(Queue {
        autoplay: flag("autoplay"),
        items: main,
        automix_items: items("automixItems"),
        is_generating: flag("isGenerating"),
        is_infinite: flag("isInfinite"),
        repeat_mode: match value["repeatMode"].as_str() {
            Some("NONE") => RepeatMode::None,
            Some("ALL") => RepeatMode::All,
            Some("ONE") => RepeatMode::One,
            _ => RepeatMode::Unknown,
        },
        selected_item_index,
        shuffle_enabled: flag("shuffleEnabled"),
    })
}

pub(crate) fn video_details(value: &Value, album: &Value, like: &Value) -> Option<VideoDetails> {
    let string = |key: &str| text(&value[key], 4096).unwrap_or_default().to_owned();
    let length = &value["lengthSeconds"];
    let duration_seconds =
        length.as_str().and_then(|s| s.parse().ok()).or_else(|| length.as_u64().and_then(|n| n.try_into().ok())).unwrap_or_default();
    Some(VideoDetails {
        author: string("author"),
        channel_id: string("channelId"),
        title: string("title"),
        album: text(&album["text"], 4096).map(str::to_owned),
        album_id: id(&album["id"]).map(str::to_owned),
        like_status: like_status(like),
        thumbnails: thumbnails(value),
        duration_seconds,
        id: id(&value["videoId"])?.into(),
        is_live: value["isLive"].as_bool().unwrap_or(false),
        video_type: match value["musicVideoType"].as_str() {
            Some("MUSIC_VIDEO_TYPE_ATV") => VideoType::MusicAudio,
            Some("MUSIC_VIDEO_TYPE_OMV" | "MUSIC_VIDEO_TYPE_UGC") => VideoType::MusicVideo,
            Some("MUSIC_VIDEO_TYPE_PRIVATELY_OWNED_TRACK") => VideoType::MusicUploaded,
            Some("MUSIC_VIDEO_TYPE_PODCAST_EPISODE") => VideoType::PodcastEpisode,
            _ => VideoType::Unknown,
        },
    })
}

pub(crate) fn apply_store(state: &mut PlayerState, queue: Option<Queue>, like: &Value, volume: Option<u8>, muted: bool, ad: bool) -> bool {
    let like = if like.is_null() { LikeStatus::Indifferent } else { like_status(like) };
    let volume = volume.unwrap_or(state.volume);
    let like_changed = state.video_details.as_ref().is_some_and(|video| video.like_status != like);
    if state.queue == queue && !like_changed && state.volume == volume && state.muted == muted && state.ad_playing == ad {
        return false;
    }
    state.queue = queue;
    if let Some(video) = &mut state.video_details {
        video.like_status = like;
    }
    state.volume = volume;
    state.muted = muted;
    state.ad_playing = ad;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maps_wrappers_counterparts_and_keeps_queue_indices() {
        let value = json!({"repeatMode":"ONE","autoplay":true,"selectedItemIndex":0,"items":[
            {"automixPreviewVideoRenderer": {}},
            {"playlistPanelVideoWrapperRenderer": {
                "primaryRenderer": {"playlistPanelVideoRenderer": {
                    "videoId":"audio_1","selected":true,"title":{"runs":[{"text":"Title"},{"text":" (feat. A)"}]},
                    "shortBylineText":{"runs":[{"text":"Artist"}]},"lengthText":{"runs":[{"text":"3:42"}]},
                    "thumbnail":{"thumbnails":[{"url":"https://i.ytimg.com/vi/audio_1/default.jpg","width":120,"height":90}]}
                }},"counterpart":[{"counterpartRenderer":{"playlistPanelVideoRenderer":{"videoId":"video_1"}}}]
            }}
        ],"automixItems":[{"playlistPanelVideoRenderer":{"videoId":"auto_1"}}]});
        let mapped = serde_json::to_value(queue(&value)).expect("serialize queue");
        assert_eq!(mapped["selectedItemIndex"], 1);
        assert_eq!(mapped["repeatMode"], 2);
        assert!(mapped["items"][0].is_null());
        let item = &mapped["items"][1];
        assert_eq!(item["title"], "Title (feat. A)");
        assert_eq!(item["thumbnails"][0]["width"], 120);
        assert_eq!(item["duration"], "3:42");
        assert_eq!(item["counterparts"][0]["videoId"], "video_1");
        assert_eq!(item["counterparts"][0]["thumbnails"], json!([]));
        assert!(mapped["automixItems"][0]["counterparts"].is_null());
    }

    #[test]
    fn maps_podcast_without_thumbnails_and_string_duration() {
        let raw = json!({"author":"Example","channelId":"UC123","title":"Episode","lengthSeconds":"781","videoId":"ep_2","musicVideoType":"MUSIC_VIDEO_TYPE_PODCAST_EPISODE"});
        let mapped =
            serde_json::to_value(video_details(&raw, &json!({"id":"MPRE123","text":"Series"}), &json!("LIKE"))).expect("serialize details");
        assert_eq!(mapped["durationSeconds"], 781);
        assert_eq!(mapped["videoType"], 3);
        assert_eq!(mapped["likeStatus"], 2);
        assert_eq!(mapped["albumId"], "MPRE123");
        assert_eq!(mapped["thumbnails"], json!([]));
    }

    #[test]
    fn repeated_store_update_does_not_notify() {
        let mut state = PlayerState::default();
        assert!(apply_store(&mut state, None, &Value::Null, Some(90), false, true));
        assert!(!apply_store(&mut state, None, &Value::Null, None, false, true));
        assert_eq!(state.volume, 90);
    }
}
