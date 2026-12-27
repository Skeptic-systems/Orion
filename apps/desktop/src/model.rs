//! Tracks, playlists and profiles, in the shape every provider is brought into.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[default]
    Spotify,
    Youtube,
    Soundcloud,
    Jellyfin,
}

impl Provider {
    /// Played by Orion's own audio engine rather than handed to Spotify. When
    /// their material runs out, the Spotify radio continues from there.
    pub fn is_self_played(self) -> bool {
        self != Provider::Spotify
    }

    pub fn id(self) -> &'static str {
        match self {
            Provider::Spotify => "spotify",
            Provider::Youtube => "youtube",
            Provider::Soundcloud => "soundcloud",
            Provider::Jellyfin => "jellyfin",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Provider::Spotify => "Spotify",
            Provider::Youtube => "YouTube",
            Provider::Soundcloud => "SoundCloud",
            Provider::Jellyfin => "Jellyfin",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Artist {
    #[serde(deserialize_with = "or_default")]
    pub id: String,
    #[serde(deserialize_with = "or_default")]
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Image {
    pub url: String,
    #[serde(deserialize_with = "or_default")]
    pub height: u32,
    #[serde(deserialize_with = "or_default")]
    pub width: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Album {
    #[serde(deserialize_with = "or_default")]
    pub id: String,
    #[serde(deserialize_with = "or_default")]
    pub name: String,
    #[serde(deserialize_with = "or_default")]
    pub images: Vec<Image>,
}

/// Spotify answers `null` where a field is missing on local files and the like.
fn or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playlist_key: Option<String>,
    pub id: String,
    pub name: String,
    #[serde(deserialize_with = "whole_ms")]
    pub duration_ms: u64,
    pub artists: Vec<Artist>,
    pub album: Album,
    pub uri: String,
    pub provider: Provider,
}

fn whole_ms<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    Ok(f64::deserialize(deserializer)?.max(0.0) as u64)
}

impl Track {
    pub fn artist_line(&self) -> String {
        self.artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The track as Spotify's Web API describes it.
    pub fn from_spotify(value: &Value) -> Option<Self> {
        let id = value["id"].as_str().unwrap_or_default().to_string();
        let artists = value["artists"].as_array()?;
        Some(Self {
            playlist_key: None,
            uri: format!("spotify:track:{id}"),
            id,
            name: value["name"].as_str().unwrap_or_default().into(),
            duration_ms: value["duration_ms"].as_f64().unwrap_or(0.0) as u64,
            artists: artists
                .iter()
                .filter_map(|artist| Artist::deserialize(artist).ok())
                .collect(),
            album: Album::deserialize(&value["album"]).ok()?,
            provider: Provider::Spotify,
        })
    }

    /// The cover to show at about `size` pixels.
    pub fn cover(&self, size: u32) -> Option<&str> {
        best_image(&self.album.images, size)
    }

    /// `"<source>:<id>"` for the audio resolver. Jellyfin's server hands out a
    /// stream URL directly, so it has none.
    pub fn resolver_ref(&self) -> Option<String> {
        matches!(self.provider, Provider::Youtube | Provider::Soundcloud)
            .then(|| format!("{}:{}", self.provider.id(), self.id))
    }
}

/// The smallest image at least `size` wide, or else the largest there is.
pub fn best_image(images: &[Image], size: u32) -> Option<&str> {
    images
        .iter()
        .filter(|image| image.width >= size)
        .min_by_key(|image| image.width)
        .or_else(|| images.iter().max_by_key(|image| image.width))
        .map(|image| image.url.as_str())
        .filter(|url| !url.is_empty())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Playback {
    pub is_playing: bool,
    pub progress_ms: u64,
    pub track: Option<Track>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub images: Vec<Image>,
    pub track_count: usize,
    pub owner_id: String,
    pub owner_name: String,
    /// The user may add songs to it.
    pub writable: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub image_url: Option<String>,
    pub subtitle: String,
}

/// `m:ss`
pub fn clock(ms: u64) -> String {
    let seconds = ms / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

pub fn shuffled<T>(mut items: Vec<T>) -> Vec<T> {
    use rand::seq::SliceRandom;
    items.shuffle(&mut rand::rng());
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_spotify_track_is_brought_into_shape() {
        let track = Track::from_spotify(&json!({
            "id": "abc", "name": "Song", "duration_ms": 1234,
            "artists": [{ "id": "a", "name": "One" }, { "id": null, "name": "Two" }],
            "album": { "id": "al", "name": "Album", "images": [
                { "url": "big", "width": 640, "height": 640 },
                { "url": "small", "width": null, "height": null }] },
        }))
        .unwrap();
        assert_eq!(track.uri, "spotify:track:abc");
        assert_eq!(track.artist_line(), "One, Two");
        assert_eq!(track.cover(300), Some("big"));
    }

    #[test]
    fn a_stored_track_survives_a_round_trip() {
        let value = json!({
            "id": "u/t", "name": "N", "durationMs": 120500, "artists": [],
            "album": { "id": "", "name": "", "images": [] },
            "uri": "soundcloud:track:u/t", "provider": "soundcloud",
        });
        let track: Track = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(track.resolver_ref().as_deref(), Some("soundcloud:u/t"));
        assert_eq!(serde_json::to_value(track).unwrap(), value);
    }

    #[test]
    fn covers_prefer_the_smallest_sufficient_image() {
        let image = |url: &str, width| Image {
            url: url.into(),
            width,
            height: width,
        };
        let images = [image("l", 640), image("m", 300), image("s", 64)];
        assert_eq!(best_image(&images, 100), Some("m"));
        assert_eq!(best_image(&images, 1000), Some("l"));
        assert_eq!(best_image(&[], 100), None);
    }
}
